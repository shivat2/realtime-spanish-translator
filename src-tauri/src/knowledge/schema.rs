use anyhow::{bail, Result};
use rusqlite::{Connection, TransactionBehavior};

const MIGRATIONS: &[&str] = &[
    r#"
    CREATE TABLE collections (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE COLLATE NOCASE);
    INSERT INTO collections(name) VALUES ('Personal');
    CREATE TABLE documents (
        id INTEGER PRIMARY KEY AUTOINCREMENT, source_key TEXT NOT NULL UNIQUE,
        title TEXT NOT NULL, kind TEXT NOT NULL, path TEXT, repo_root TEXT,
        content_hash TEXT NOT NULL, modified_ms INTEGER, index_status TEXT NOT NULL,
        index_version INTEGER NOT NULL
    );
    CREATE TABLE collection_documents (
        collection_id INTEGER REFERENCES collections ON DELETE CASCADE,
        document_id INTEGER REFERENCES documents ON DELETE CASCADE,
        PRIMARY KEY(collection_id, document_id)
    );
    CREATE TABLE chunks (
        id INTEGER PRIMARY KEY AUTOINCREMENT, document_id INTEGER NOT NULL REFERENCES documents ON DELETE CASCADE,
        ordinal INTEGER NOT NULL, heading TEXT NOT NULL, body TEXT NOT NULL, content_hash TEXT NOT NULL,
        UNIQUE(document_id, ordinal)
    );
    CREATE TABLE source_references (
        chunk_id INTEGER PRIMARY KEY REFERENCES chunks ON DELETE CASCADE,
        locator TEXT NOT NULL
    );
    CREATE VIRTUAL TABLE chunks_fts USING fts5(body, heading, tokenize='porter unicode61');
    CREATE TRIGGER chunks_insert AFTER INSERT ON chunks BEGIN
        INSERT INTO chunks_fts(rowid, body, heading)
            SELECT new.id, new.body, title || ' ' || new.heading FROM documents WHERE id=new.document_id;
    END;
    CREATE TRIGGER chunks_delete AFTER DELETE ON chunks BEGIN
        DELETE FROM chunks_fts WHERE rowid = old.id;
    END;
    "#,
    r#"
    CREATE TABLE embedding_cache (
        model TEXT NOT NULL, content_hash TEXT NOT NULL, vector BLOB NOT NULL,
        PRIMARY KEY(model, content_hash)
    );
    CREATE TABLE embeddings (
        chunk_id INTEGER NOT NULL REFERENCES chunks ON DELETE CASCADE,
        model TEXT NOT NULL, content_hash TEXT NOT NULL,
        PRIMARY KEY(chunk_id, model),
        FOREIGN KEY(model, content_hash) REFERENCES embedding_cache(model, content_hash)
    );
    CREATE INDEX embeddings_lookup ON embeddings(model, content_hash);
    CREATE TABLE query_embeddings (
        id INTEGER PRIMARY KEY AUTOINCREMENT, model TEXT NOT NULL, content_hash TEXT NOT NULL,
        vector BLOB NOT NULL, UNIQUE(model, content_hash)
    );
    CREATE TABLE projects (
        id INTEGER PRIMARY KEY AUTOINCREMENT, collection_id INTEGER NOT NULL REFERENCES collections ON DELETE CASCADE,
        name TEXT NOT NULL, description TEXT NOT NULL, UNIQUE(collection_id, name)
    );
    CREATE TABLE project_facts (
        id INTEGER PRIMARY KEY AUTOINCREMENT, project_id INTEGER NOT NULL REFERENCES projects ON DELETE CASCADE,
        category TEXT NOT NULL, label TEXT NOT NULL, value TEXT NOT NULL, status TEXT NOT NULL,
        verified INTEGER NOT NULL, document_id INTEGER REFERENCES documents ON DELETE SET NULL,
        locator TEXT NOT NULL
    );
    CREATE TABLE session_selections (
        session_id TEXT PRIMARY KEY, selection TEXT NOT NULL, updated_ms INTEGER NOT NULL
    );
    "#,
    r#"
    CREATE TABLE knowledge_settings (
        id INTEGER PRIMARY KEY CHECK(id=1), selection TEXT NOT NULL
    );
    ALTER TABLE documents ADD COLUMN search_title TEXT NOT NULL DEFAULT '';
    DROP TRIGGER chunks_insert;
    DROP TRIGGER chunks_delete;
    DROP TABLE chunks_fts;
    CREATE VIRTUAL TABLE chunks_fts USING fts5(body, heading, title, tokenize='porter unicode61');
    CREATE TRIGGER chunks_insert AFTER INSERT ON chunks BEGIN
        INSERT INTO chunks_fts(rowid, body, heading, title)
            SELECT new.id, new.body, new.heading, search_title FROM documents WHERE id=new.document_id;
    END;
    CREATE TRIGGER chunks_delete AFTER DELETE ON chunks BEGIN
        DELETE FROM chunks_fts WHERE rowid=old.id;
    END;
    "#,
    r#"
    ALTER TABLE documents ADD COLUMN entity_metadata TEXT NOT NULL DEFAULT '{}';
    ALTER TABLE projects ADD COLUMN aliases TEXT NOT NULL DEFAULT '[]';
    "#,
];

pub(super) fn migrate(db: &mut Connection) -> Result<()> {
    let version: usize = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version == MIGRATIONS.len() {
        return Ok(());
    }
    if version > MIGRATIONS.len() {
        bail!("This knowledge database requires a newer application.");
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: usize = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version > MIGRATIONS.len() {
        bail!("This knowledge database requires a newer application.");
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(version) {
        tx.execute_batch(sql)?;
        if index == 2 {
            let mut titles = tx.prepare("SELECT id,title FROM documents")?;
            let rows = titles
                .query_map([], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            for (id, title) in rows {
                tx.execute(
                    "UPDATE documents SET search_title=?1 WHERE id=?2",
                    rusqlite::params![super::retrieve::search_title(&title), id],
                )?;
            }
            tx.execute_batch("INSERT INTO chunks_fts(rowid,body,heading,title)
                SELECT c.id,c.body,c.heading,d.search_title FROM chunks c JOIN documents d ON d.id=c.document_id;")?;
        }
        if index == 3 {
            backfill_entities(&tx)?;
        }
        tx.pragma_update(None, "user_version", index + 1)?;
    }
    tx.commit()?;
    Ok(())
}

fn backfill_entities(db: &Connection) -> Result<()> {
    let mut documents = db.prepare("SELECT id FROM documents WHERE kind='markdown'")?;
    let mut chunks =
        db.prepare("SELECT body FROM chunks WHERE document_id=?1 ORDER BY ordinal LIMIT 8")?;
    let mut save = db.prepare("UPDATE documents SET entity_metadata=?1 WHERE id=?2")?;
    for id in documents.query_map([], |row| row.get::<_, i64>(0))? {
        let id = id?;
        let bodies = chunks
            .query_map([id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let metadata = super::entities::Metadata::from_chunks("markdown", bodies);
        save.execute(rusqlite::params![serde_json::to_string(&metadata)?, id])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_v1_in_place_and_keeps_existing_fts_rows() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(MIGRATIONS[0]).unwrap();
        db.execute_batch(
            "PRAGMA user_version=1;
            INSERT INTO documents VALUES (1,'demo','Demo','text',NULL,NULL,'hash',NULL,'indexed',1);
            INSERT INTO chunks VALUES (1,1,0,'Overview','quorum replication','hash');",
        )
        .unwrap();
        migrate(&mut db).unwrap();
        migrate(&mut db).unwrap();
        let matches: i64 = db
            .query_row(
                "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'quorum'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(matches, 1);
        assert!(db.prepare("SELECT * FROM session_selections").is_ok());
    }

    #[test]
    fn v2_upgrade_makes_existing_camel_case_titles_searchable_without_promoting_old_consent() {
        let mut db = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..2] {
            db.execute_batch(sql).unwrap();
        }
        db.execute_batch("PRAGMA user_version=2;
            INSERT INTO documents VALUES (1,'fixture','ProjectMeridian.md','markdown',NULL,NULL,'hash',NULL,'indexed',1);
            INSERT INTO chunks VALUES (1,1,0,'Overview','A distributed scheduler','hash');
            INSERT INTO session_selections VALUES ('old-scope','{\"collectionIds\":[1],\"shareContext\":true}',0);").unwrap();
        let hits = |db: &Connection| {
            db.query_row(
                "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'meridian'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .unwrap()
        };
        assert_eq!(hits(&db), 0);
        migrate(&mut db).unwrap();
        assert_eq!(hits(&db), 1);
        assert!(super::super::store::selection(&db).unwrap().is_none());
    }

    #[test]
    fn v3_upgrade_extracts_identity_from_existing_chunks_without_reindexing() {
        let mut db = Connection::open_in_memory().unwrap();
        for sql in &MIGRATIONS[..3] {
            db.execute_batch(sql).unwrap();
        }
        db.execute_batch("PRAGMA user_version=3;
            INSERT INTO documents VALUES (4,'fixture','arbitrary.md','markdown',NULL,NULL,'old-hash',NULL,'indexed',1,'arbitrary');
            INSERT INTO chunks VALUES (41,4,0,'','---
document_id: scheduler-14
project_name: Atlas Scheduler
project_aliases: [Waypoint]
---','old-frontmatter-hash');
            INSERT INTO chunks VALUES (42,4,1,'Performance','Atlas throughput was 442 jobs per second.','old-evidence-hash');
            INSERT INTO collection_documents VALUES (1,4);
            INSERT INTO source_references VALUES (42,'Lines 10–12');").unwrap();
        migrate(&mut db).unwrap();
        migrate(&mut db).unwrap();
        let resolution = super::super::entities::resolve(
            &db,
            "What throughput did Waypoint achieve?",
            None,
            "[1]",
            &Default::default(),
            false,
        )
        .unwrap();
        assert_eq!(resolution.entities[0].name, "Atlas Scheduler");
        assert_eq!(resolution.docs(), [4].into());
        let stored: (i64, String) = db
            .query_row(
                "SELECT c.id,c.content_hash FROM chunks_fts
            JOIN chunks c ON c.id=chunks_fts.rowid WHERE chunks_fts MATCH '442'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(stored, (42, "old-evidence-hash".into()));
    }
}

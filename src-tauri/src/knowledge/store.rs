use super::{
    ingest::{looks_sensitive, Chunk, Source, INDEX_VERSION},
    require_active, Selection,
};
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Collection {
    id: i64,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Document {
    id: i64,
    title: String,
    kind: String,
    path: Option<String>,
    content_hash: String,
    modified_ms: Option<i64>,
    index_status: String,
    chunk_count: i64,
    embedding_models: Option<String>,
    collection_ids: Vec<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Inspection {
    heading: String,
    locator: String,
    body: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Project {
    pub id: Option<i64>,
    pub collection_id: i64,
    pub name: String,
    pub description: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Fact {
    pub id: Option<i64>,
    pub project_id: i64,
    pub category: String,
    pub label: String,
    pub value: String,
    pub status: String,
    pub verified: bool,
    pub document_id: Option<i64>,
    pub locator: String,
    #[serde(default)]
    pub conflict: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Library {
    collections: Vec<Collection>,
    documents: Vec<Document>,
    projects: Vec<Project>,
    facts: Vec<Fact>,
    selection: Selection,
    legacy_selection: bool,
}

pub(super) fn selection(db: &Connection) -> Result<Option<Selection>> {
    let row: Option<String> = db
        .query_row(
            "SELECT selection FROM knowledge_settings WHERE id=1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    let Some(row) = row else {
        return Ok(None);
    };
    let mut selection: Selection = serde_json::from_str(&row)?;
    let mut stmt =
        db.prepare("SELECT id FROM collections WHERE id IN (SELECT value FROM json_each(?1))")?;
    selection.collection_ids = stmt
        .query_map([serde_json::to_string(&selection.collection_ids)?], |row| {
            row.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(selection))
}

pub(super) fn set_selection(db: &mut Connection, selected: &Selection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for id in &selected.collection_ids {
        require_collection(&tx, *id)?;
    }
    tx.execute(
        "INSERT INTO knowledge_settings VALUES (1,?1)
        ON CONFLICT(id) DO UPDATE SET selection=excluded.selection",
        [serde_json::to_string(selected)?],
    )?;
    tx.commit()?;
    Ok(())
}

pub(super) fn library(db: &Connection) -> Result<Library> {
    let mut stmt = db.prepare("SELECT id,name FROM collections ORDER BY name")?;
    let collections = stmt
        .query_map([], |r| {
            Ok(Collection {
                id: r.get(0)?,
                name: r.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut stmt = db.prepare("SELECT d.id,title,kind,path,d.content_hash,modified_ms,index_status,
       (SELECT count(*) FROM chunks WHERE document_id=d.id),
       (SELECT group_concat(DISTINCT e.model) FROM chunks c JOIN embeddings e ON e.chunk_id=c.id WHERE c.document_id=d.id),
       (SELECT json_group_array(collection_id) FROM collection_documents WHERE document_id=d.id)
       FROM documents d ORDER BY title,id")?;
    let documents = stmt
        .query_map([], |r| {
            let ids: String = r.get(9)?;
            Ok(Document {
                id: r.get(0)?,
                title: r.get(1)?,
                kind: r.get(2)?,
                path: r.get(3)?,
                content_hash: r.get(4)?,
                modified_ms: r.get(5)?,
                index_status: r.get(6)?,
                chunk_count: r.get(7)?,
                embedding_models: r.get(8)?,
                collection_ids: serde_json::from_str(&ids).unwrap_or_default(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut stmt = db.prepare(
        "SELECT id,collection_id,name,description,aliases FROM projects ORDER BY name,id",
    )?;
    let projects = stmt
        .query_map([], |r| {
            Ok(Project {
                id: r.get(0)?,
                collection_id: r.get(1)?,
                name: r.get(2)?,
                description: r.get(3)?,
                aliases: serde_json::from_str(&r.get::<_, String>(4)?).unwrap_or_default(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let saved = selection(db)?;
    let legacy_selection = saved.is_none()
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM session_selections)",
            [],
            |row| row.get::<_, bool>(0),
        )?;
    Ok(Library {
        collections,
        documents,
        projects,
        facts: facts(db, None)?,
        selection: saved.unwrap_or_default(),
        legacy_selection,
    })
}

pub(super) fn inspect(db: &Connection, id: i64, offset: usize) -> Result<Vec<Inspection>> {
    let mut stmt = db.prepare(
        "SELECT heading,locator,body FROM chunks JOIN source_references ON chunk_id=id
        WHERE document_id=?1 ORDER BY ordinal LIMIT 30 OFFSET ?2",
    )?;
    let rows = stmt
        .query_map(params![id, offset.min(2048)], |r| {
            Ok(Inspection {
                heading: r.get(0)?,
                locator: r.get(1)?,
                body: r.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

pub(super) fn file_source(db: &Connection, id: i64) -> Result<(String, Option<String>)> {
    db.query_row(
        "SELECT path,repo_root FROM documents WHERE id=?1 AND path IS NOT NULL",
        [id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?
    .context("This document has no file to reread.")
}

pub(super) fn was_repository(db: &Connection, key: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM documents WHERE source_key=?1 AND repo_root IS NOT NULL)",
        [key],
        |row| row.get(0),
    )?)
}

pub(super) fn require_collection(db: &Connection, id: i64) -> Result<()> {
    ensure!(
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM collections WHERE id=?1)",
            [id],
            |r| r.get::<_, bool>(0)
        )?,
        "Choose an existing collection."
    );
    Ok(())
}

pub(super) fn save_collection(db: &Connection, id: Option<i64>, name: &str) -> Result<()> {
    let name = name.trim();
    ensure!(
        !name.is_empty() && name.len() <= 120 && !looks_sensitive(name),
        "Enter a collection name of up to 120 bytes."
    );
    if let Some(id) = id {
        ensure!(
            db.execute(
                "UPDATE collections SET name=?1 WHERE id=?2",
                params![name, id]
            )? == 1,
            "Collection no longer exists."
        );
    } else {
        db.execute("INSERT INTO collections(name) VALUES (?1)", [name])?;
    }
    Ok(())
}

pub(super) fn move_document(db: &mut Connection, document: i64, ids: Vec<i64>) -> Result<()> {
    ensure!(ids.len() <= 32, "Select up to 32 collections.");
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute(
        "DELETE FROM collection_documents WHERE document_id=?1",
        [document],
    )?;
    for id in ids {
        attach(&tx, document, id)?;
    }
    tx.commit()?;
    Ok(())
}

fn attach(db: &Connection, document: i64, collection: i64) -> Result<()> {
    db.execute(
        "INSERT INTO collection_documents VALUES (?1,?2) ON CONFLICT DO NOTHING",
        params![collection, document],
    )?;
    Ok(())
}

pub(super) fn attach_unchanged(
    db: &mut Connection,
    source: &Source,
    collection: i64,
    model: Option<&str>,
    cancel: &CancellationToken,
) -> Result<bool> {
    let existing: Option<i64> = db.query_row("SELECT d.id FROM documents d
        WHERE source_key=?1 AND content_hash=?2 AND index_status='indexed' AND index_version=?3
        AND (?4 IS NULL OR NOT EXISTS (SELECT 1 FROM chunks c WHERE c.document_id=d.id AND NOT EXISTS
            (SELECT 1 FROM embeddings e WHERE e.chunk_id=c.id AND e.model=?4)))",
        params![source.key, source.hash, INDEX_VERSION, model], |r| r.get(0)).optional()?;
    let Some(id) = existing else {
        return Ok(false);
    };
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_active(cancel)?;
    let changed = tx.execute(
        "UPDATE documents SET modified_ms=?1,repo_root=coalesce(repo_root,?2)
        WHERE id=?3 AND content_hash=?4",
        params![source.modified_ms, source.root, id, source.hash],
    )?;
    if changed != 1 {
        return Ok(false);
    }
    attach(&tx, id, collection)?;
    tx.commit()?;
    Ok(true)
}

pub(super) fn index(
    db: &mut Connection,
    source: &Source,
    collection: i64,
    chunks: &[Chunk],
    embeddings: Option<(&str, &[Vec<u8>])>,
    cancel: &CancellationToken,
) -> Result<()> {
    ensure!(!chunks.is_empty(), "No chunks to index.");
    ensure!(
        embeddings.is_none_or(|(_, vectors)| chunks.len() == vectors.len()),
        "Embedding count mismatch."
    );
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_active(cancel)?;
    let metadata = super::entities::Metadata::from_chunks(
        &source.kind,
        chunks.iter().map(|chunk| &chunk.body),
    );
    if super::detailed_retrieval() {
        tracing::info!(metadata = ?metadata, "Technical knowledge parsed document identity");
    }
    let id: i64 = tx.query_row("INSERT INTO documents(source_key,title,kind,path,repo_root,
        content_hash,modified_ms,index_status,index_version,search_title,entity_metadata) VALUES (?1,?2,?3,?4,?5,?6,?7,'indexed',?8,?9,?10)
        ON CONFLICT(source_key) DO UPDATE SET title=excluded.title,kind=excluded.kind,
            repo_root=coalesce(documents.repo_root, excluded.repo_root), content_hash=excluded.content_hash,
            modified_ms=excluded.modified_ms,index_status=excluded.index_status,index_version=excluded.index_version,
            search_title=excluded.search_title,entity_metadata=excluded.entity_metadata
        RETURNING id", params![source.key,source.title,source.kind,source.path,
            source.root,source.hash,source.modified_ms,INDEX_VERSION,super::retrieve::search_title(&source.title),serde_json::to_string(&metadata)?], |r| r.get(0))?;
    attach(&tx, id, collection)?;
    tx.execute("DELETE FROM chunks WHERE document_id=?1", [id])?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO chunks(document_id,ordinal,heading,body,content_hash)
            VALUES (?1,?2,?3,?4,?5) RETURNING id",
        )?;
        let mut reference = tx.prepare_cached("INSERT INTO source_references VALUES (?1,?2)")?;
        let mut cache = tx.prepare_cached(
            "INSERT INTO embedding_cache VALUES (?1,?2,?3) ON CONFLICT DO NOTHING",
        )?;
        let mut vector = tx.prepare_cached("INSERT INTO embeddings VALUES (?1,?2,?3)")?;
        for (ordinal, chunk) in chunks.iter().enumerate() {
            require_active(cancel)?;
            let chunk_id: i64 = insert.query_row(
                params![id, ordinal, chunk.heading, chunk.body, chunk.hash],
                |r| r.get(0),
            )?;
            reference.execute(params![chunk_id, chunk.locator])?;
            if let Some((model, vectors)) = embeddings {
                cache.execute(params![model, chunk.hash, vectors[ordinal]])?;
                vector.execute(params![chunk_id, model, chunk.hash])?;
            }
        }
    }
    cleanup_vectors(&tx)?;
    require_active(cancel)?;
    tx.commit()?;
    Ok(())
}

fn cleanup_vectors(db: &Connection) -> Result<()> {
    db.execute("DELETE FROM embedding_cache WHERE NOT EXISTS
        (SELECT 1 FROM embeddings e WHERE e.model=embedding_cache.model AND e.content_hash=embedding_cache.content_hash)", [])?;
    Ok(())
}

pub(super) fn delete_document(db: &mut Connection, id: i64) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute("DELETE FROM documents WHERE id=?1", [id])?;
    cleanup_vectors(&tx)?;
    tx.commit()?;
    Ok(())
}

pub(super) fn save_project(db: &Connection, project: &Project) -> Result<()> {
    let name = project.name.trim();
    ensure!(
        !name.is_empty()
            && name.len() <= 120
            && project.description.len() <= 2_000
            && !looks_sensitive(name)
            && !looks_sensitive(&project.description),
        "Enter a project name and a description under 2,000 bytes."
    );
    require_collection(db, project.collection_id)?;
    let aliases: Vec<_> = project
        .aliases
        .iter()
        .map(|alias| alias.trim())
        .filter(|alias| !alias.is_empty())
        .collect();
    ensure!(
        aliases.len() <= 32
            && aliases
                .iter()
                .all(|alias| alias.len() <= 180 && !looks_sensitive(alias)),
        "Enter up to 32 project aliases, each under 180 bytes."
    );
    let aliases = serde_json::to_string(&aliases)?;
    if let Some(id) = project.id {
        ensure!(
            db.execute(
                "UPDATE projects SET collection_id=?1,name=?2,description=?3,aliases=?4 WHERE id=?5",
                params![project.collection_id, name, project.description, aliases, id]
            )? == 1,
            "Project no longer exists."
        );
    } else {
        db.execute(
            "INSERT INTO projects(collection_id,name,description,aliases) VALUES (?1,?2,?3,?4)",
            params![project.collection_id, name, project.description, aliases],
        )?;
    }
    Ok(())
}

pub(super) fn save_fact(db: &Connection, fact: &Fact) -> Result<()> {
    let label = fact.label.trim();
    let value = fact.value.trim();
    ensure!(
        !label.is_empty()
            && label.len() <= 160
            && !value.is_empty()
            && value.len() <= 2_400
            && fact.locator.len() <= 200
            && ![label, value, &fact.locator]
                .iter()
                .any(|text| looks_sensitive(text)),
        "Enter a short label, source location, and fact under 2,400 bytes."
    );
    ensure!(
        matches!(
            fact.status.as_str(),
            "completed" | "in_progress" | "planned" | "unverified"
        ),
        "Invalid fact status."
    );
    ensure!(
        matches!(
            fact.category.as_str(),
            "technology"
                | "architecture"
                | "implementation"
                | "challenge"
                | "decision"
                | "testing"
                | "result"
                | "status"
        ),
        "Invalid fact category."
    );
    let fields = params![
        fact.project_id,
        fact.category,
        label,
        value,
        fact.status,
        fact.verified,
        fact.document_id,
        fact.locator
    ];
    if let Some(id) = fact.id {
        ensure!(
            db.execute(
                "UPDATE project_facts SET project_id=?1,category=?2,label=?3,value=?4,status=?5,
            verified=?6,document_id=?7,locator=?8 WHERE id=?9",
                params![
                    fact.project_id,
                    fact.category,
                    label,
                    value,
                    fact.status,
                    fact.verified,
                    fact.document_id,
                    fact.locator,
                    id
                ]
            )? == 1,
            "Fact no longer exists."
        );
    } else {
        db.execute("INSERT INTO project_facts(project_id,category,label,value,status,verified,document_id,locator)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8)", fields)?;
    }
    Ok(())
}

pub(super) fn facts(db: &Connection, project: Option<i64>) -> Result<Vec<Fact>> {
    let mut stmt = db.prepare("SELECT f.id,f.project_id,f.category,f.label,f.value,f.status,f.verified,f.document_id,f.locator,
        EXISTS(SELECT 1 FROM project_facts x WHERE x.project_id=f.project_id AND x.category=f.category
            AND x.label=f.label COLLATE NOCASE AND (trim(x.value) != trim(f.value) COLLATE NOCASE OR x.status!=f.status))
        FROM project_facts f WHERE ?1 IS NULL OR f.project_id=?1 ORDER BY f.category,f.label,f.id")?;
    let rows = stmt
        .query_map([project], |r| {
            Ok(Fact {
                id: r.get(0)?,
                project_id: r.get(1)?,
                category: r.get(2)?,
                label: r.get(3)?,
                value: r.get(4)?,
                status: r.get(5)?,
                verified: r.get(6)?,
                document_id: r.get(7)?,
                locator: r.get(8)?,
                conflict: r.get(9)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

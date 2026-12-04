use super::{
    embeddings,
    ingest::{hash, Chunk, IndexResult, Input, Source},
    retrieve::{conversation_query, eligible_question, Filter},
    schema, store, Knowledge, Selection,
};
use rusqlite::{params, Connection};
use serde_json::Value;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

struct Fixture {
    dir: tempfile::TempDir,
    knowledge: Knowledge,
}

pub(crate) async fn import_regression_file(knowledge: &Knowledge, path: &std::path::Path) -> i64 {
    let input = Input::file(path, None)
        .unwrap()
        .expect("selected fixture file");
    let key = input.source.key.clone();
    knowledge
        .index(input, 1, None, &CancellationToken::new())
        .await
        .unwrap();
    knowledge
        .db(move |db| {
            Ok(db.query_row(
                "SELECT id FROM documents WHERE source_key=?1",
                [key],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap()
}

pub(crate) async fn save_regression_selection(
    knowledge: &Knowledge,
    collection_ids: Vec<i64>,
    share_context: bool,
) {
    knowledge
        .db(|db| {
            db.execute(
                "INSERT INTO collections(id,name) VALUES (2,'Other') ON CONFLICT DO NOTHING",
                [],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    super::commands::write_selection(
        knowledge,
        Selection {
            collection_ids,
            share_context,
            similarity: 0.95,
            ..Selection::default()
        },
    )
    .await
    .unwrap();
}

pub(crate) async fn delete_regression_document(knowledge: &Knowledge, id: i64) {
    knowledge
        .db(move |db| store::delete_document(db, id))
        .await
        .unwrap();
}

pub(crate) async fn set_regression_top_k(knowledge: &Knowledge, top_k: usize) {
    set_regression_context_limits(knowledge, top_k, Selection::default().budget).await;
}

pub(crate) async fn evaluation_keyword_selection(knowledge: &Knowledge) {
    let selected = knowledge
        .db(|db| Ok(store::selection(db)?.unwrap()))
        .await
        .unwrap();
    super::commands::write_selection(
        knowledge,
        Selection {
            semantic: false,
            ..selected
        },
    )
    .await
    .unwrap();
}

pub(crate) async fn evaluation_sections(knowledge: &Knowledge, chunk_ids: Vec<i64>) -> Vec<String> {
    knowledge
        .db(move |db| {
            let mut headings = db.prepare("SELECT heading FROM chunks WHERE id=?1")?;
            chunk_ids
                .iter()
                .map(|id| Ok(headings.query_row([id], |row| row.get(0))?))
                .collect()
        })
        .await
        .unwrap()
}

pub(crate) async fn set_regression_project_alias(knowledge: &Knowledge, name: &str, alias: &str) {
    let project = store::Project {
        id: None,
        collection_id: 1,
        name: name.into(),
        description: String::new(),
        aliases: vec![alias.into()],
    };
    knowledge
        .db(move |db| store::save_project(db, &project))
        .await
        .unwrap();
}

pub(crate) async fn set_regression_context_limits(
    knowledge: &Knowledge,
    top_k: usize,
    budget: usize,
) {
    let selected = knowledge
        .db(|db| Ok(store::selection(db)?.unwrap()))
        .await
        .unwrap();
    super::commands::write_selection(
        knowledge,
        Selection {
            top_k,
            budget,
            ..selected
        },
    )
    .await
    .unwrap();
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let knowledge = Knowledge::new(dir.path().join("knowledge.sqlite3"));
    Fixture { dir, knowledge }
}

fn db() -> Connection {
    let mut db = Connection::open_in_memory().unwrap();
    db.pragma_update(None, "foreign_keys", true).unwrap();
    schema::migrate(&mut db).unwrap();
    db
}

fn document(title: &str, body: &str) -> (Source, Vec<Chunk>) {
    Input::paste(title.into(), body.into(), "markdown".into())
        .unwrap()
        .parse()
        .unwrap()
}

fn indexed(
    db: &mut Connection,
    title: &str,
    body: &str,
    collection: i64,
    vector: Option<[f32; 3]>,
) -> i64 {
    let (source, chunks) = document(title, body);
    assert_eq!(chunks.len(), 1, "fixture should have one section");
    let model = embeddings::model();
    let encoded = vector.map(|v| vec![test_vector(v).unwrap()]);
    store::index(
        db,
        &source,
        collection,
        &chunks,
        encoded.as_deref().map(|v| (model.as_str(), v)),
        &CancellationToken::new(),
    )
    .unwrap();
    db.query_row(
        "SELECT id FROM documents WHERE source_key=?1",
        [source.key],
        |r| r.get(0),
    )
    .unwrap()
}

fn chosen() -> Selection {
    Selection {
        collection_ids: vec![1],
        share_context: true,
        ..Selection::default()
    }
}

fn test_vector(v: [f32; 3]) -> anyhow::Result<Vec<u8>> {
    // Use the default provider model's vector width without a provider call.
    embeddings::encode(&v.repeat(512))
}

fn titles(result: &Value) -> Vec<&str> {
    result["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["source"]["title"].as_str().unwrap())
        .collect()
}

#[tokio::test]
async fn unchanged_import_preserves_chunk_ids_and_persists_across_connections() {
    let Fixture { dir, knowledge } = fixture();
    let make = || {
        Input::paste(
            "Flux notes".into(),
            "# Design\nFlux replicates its transaction log.".into(),
            "markdown".into(),
        )
        .unwrap()
    };
    assert_eq!(
        make().source.hash,
        hash(b"# Design\nFlux replicates its transaction log.")
    );
    assert_ne!(make().source.hash, hash(b"# Design\nChanged"));
    let cancel = CancellationToken::new();
    assert_eq!(
        knowledge.index(make(), 1, None, &cancel).await.unwrap(),
        IndexResult::Indexed {
            embedding_fallback: false
        }
    );
    let reopened = Knowledge::new(dir.path().join("knowledge.sqlite3"));
    let chunk_id = |db: &mut Connection| {
        Ok(db.query_row("SELECT id FROM chunks", [], |r| r.get::<_, i64>(0))?)
    };
    let original = reopened.db(chunk_id).await.unwrap();
    assert_eq!(
        reopened.index(make(), 1, None, &cancel).await.unwrap(),
        IndexResult::Unchanged
    );
    assert_eq!(reopened.db(chunk_id).await.unwrap(), original);
}

#[test]
fn transactional_reindex_preserves_the_prior_index_after_a_write_failure() {
    let mut db = db();
    let (source, chunks) = document(
        "Flux architecture",
        "# Architecture\nOriginal quorum protocol.",
    );
    let cancel = CancellationToken::new();
    store::index(&mut db, &source, 1, &chunks, None, &cancel).unwrap();
    db.execute_batch("CREATE TRIGGER simulated_disk_error BEFORE INSERT ON chunks
        WHEN NEW.body LIKE '%injected failure%' BEGIN SELECT RAISE(ABORT,'simulated failure'); END;").unwrap();
    let (mut updated, changed) = document("Flux architecture", "# Architecture\ninjected failure");
    updated.key = source.key.clone();
    assert!(store::index(&mut db, &updated, 1, &changed, None, &cancel).is_err());
    let (old_hash, body): (String, String) = db
        .query_row(
            "SELECT d.content_hash,c.body FROM documents d
        JOIN chunks c ON c.document_id=d.id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(old_hash, source.hash);
    assert!(body.contains("Original quorum"));
    let (_, repaired) = document(
        "Flux architecture",
        "# Architecture\nNew replicated state machine.",
    );
    store::index(&mut db, &updated, 1, &repaired, None, &cancel).unwrap();
    let body: String = db
        .query_row("SELECT body FROM chunks", [], |r| r.get(0))
        .unwrap();
    assert!(body.contains("New replicated state machine"));
}

#[test]
fn deletion_removes_fts_vectors_and_membership() {
    let mut db = db();
    let id = indexed(
        &mut db,
        "Flux",
        "# Replication\nHybrid quorum log.",
        1,
        Some([1.0, 0.0, 0.0]),
    );
    store::delete_document(&mut db, id).unwrap();
    for table in [
        "documents",
        "chunks",
        "chunks_fts",
        "source_references",
        "embeddings",
        "embedding_cache",
        "collection_documents",
    ] {
        let count: i64 = db
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 0, "{table}");
    }
}

#[tokio::test]
async fn hybrid_search_fuses_keyword_and_cosine_with_scoped_attribution_and_fallback() {
    let Fixture {
        knowledge,
        dir: _dir,
    } = fixture();
    let docs = knowledge
        .db(|db| {
            store::save_collection(db, None, "Private")?;
            let id = indexed(
                db,
                "Flux Store",
                "# Quorum\nFlux uses quorum replication for partition tolerance.",
                1,
                Some([1.0, 0.0, 0.0]),
            );
            indexed(
                db,
                "Keyword decoy",
                "# Quorum\nQuorum replication quorum replication quorum replication questions.",
                1,
                Some([0.0, 1.0, 0.0]),
            );
            indexed(
                db,
                "Vector only",
                "# Consistency\nMajority voting after a network split.",
                1,
                Some([0.9, 0.1, 0.0]),
            );
            indexed(
                db,
                "Private document",
                "# Quorum\nQuorum replication with private details.",
                2,
                Some([1.0, 0.0, 0.0]),
            );
            Ok(id)
        })
        .await
        .unwrap();
    let select = Selection {
        semantic: true,
        ..chosen()
    };
    let question = "quorum replication".to_owned();
    let cancel = CancellationToken::new();
    let result = knowledge
        .search_using(
            question.clone(),
            select.clone(),
            Filter::default(),
            &cancel,
            async |_, _, _| test_vector([1.0, 0.0, 0.0]),
        )
        .await
        .unwrap();
    let result = serde_json::to_value(result).unwrap();
    assert_eq!(result["mode"], "hybrid");
    assert_eq!(titles(&result)[0], "Flux Store");
    assert!(titles(&result).contains(&"Vector only"));
    assert!(!titles(&result).contains(&"Private document"));
    assert_eq!(result["evidence"][0]["source"]["id"], "S1");
    assert_eq!(result["evidence"][0]["source"]["documentId"], docs);
    assert_eq!(result["evidence"][0]["source"]["locator"], "Lines 1–2");
    let only_doc = Filter {
        document_id: Some(docs),
        kind: Some("markdown".into()),
    };
    let result = knowledge
        .search_using(question, select, only_doc, &cancel, async |_, _, _| {
            Err(anyhow::anyhow!("simulated outage"))
        })
        .await
        .unwrap();
    let result = serde_json::to_value(result).unwrap();
    assert_eq!(result["mode"], "keyword_fallback");
    assert_eq!(titles(&result), ["Flux Store"]);
}

#[tokio::test]
async fn caches_use_model_and_hash_and_cancellation_discards_retrieval() {
    let Fixture {
        knowledge,
        dir: _dir,
    } = fixture();
    let (source, chunks) = document(
        "Cached resume",
        "# Summary\nFlux maintains the response cache.",
    );
    let query = "response cache";
    let expected = embeddings::encode(&[1.0, 0.0, 0.0]).unwrap();
    let stored = expected.clone();
    knowledge
        .db(move |db| {
            store::index(
                db,
                &source,
                1,
                &chunks,
                Some(("fixture-model", std::slice::from_ref(&stored))),
                &CancellationToken::new(),
            )?;
            db.execute(
                "INSERT INTO query_embeddings(model,content_hash,vector) VALUES (?1,?2,?3)",
                params!["fixture-model", hash(query.as_bytes()), stored],
            )?;
            indexed(
                db,
                "Rankable",
                "# Cache\nResponse cache key semantics.",
                1,
                Some([1.0, 0.0, 0.0]),
            );
            Ok(())
        })
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    assert_eq!(
        knowledge
            .embed_query("fixture-model", query, &cancel)
            .await
            .unwrap(),
        expected
    );
    let (_, chunks) = document(
        "Another source",
        "# Summary\nFlux maintains the response cache.",
    );
    assert_eq!(
        knowledge
            .embed_chunks("fixture-model", &chunks, &cancel)
            .await
            .unwrap(),
        vec![expected]
    );
    let selected = Selection {
        semantic: true,
        ..chosen()
    };
    let fire = cancel.clone();
    let pending = knowledge
        .search_using(
            query.to_owned(),
            selected,
            Filter::default(),
            &cancel,
            async move |_, _, _| {
                fire.cancel();
                embeddings::encode(&[1.0, 0.0, 0.0])
            },
        )
        .await;
    assert!(pending.is_err());
}

#[tokio::test]
async fn saved_selection_and_unrelated_questions_respect_sharing_and_relevance() {
    let Fixture {
        knowledge,
        dir: _dir,
    } = fixture();
    knowledge
        .db(move |db| {
            let project = store::Project {
                id: None,
                collection_id: 1,
                name: "Flux Store".into(),
                description: String::new(),
                aliases: Vec::new(),
            };
            store::save_project(db, &project)?;
            indexed(
                db,
                "Flux Store",
                "# Quorum\nFlux Store uses quorum replication.",
                1,
                None,
            );
            Ok(())
        })
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    assert!(knowledge
        .generation_grounding("How does Flux Store handle quorum?", None, &cancel)
        .await
        .unwrap()
        .is_empty());
    super::commands::write_selection(&knowledge, chosen())
        .await
        .unwrap();
    assert!(knowledge
        .generation_grounding("What is a neural network?", None, &cancel)
        .await
        .unwrap()
        .is_empty());
    let named = knowledge
        .generation_grounding("How does Flux Store handle quorum?", None, &cancel)
        .await
        .unwrap();
    assert!(named
        .evidence
        .iter()
        .any(|item| item.text.contains("quorum replication")));
    assert!(!knowledge
        .generation_grounding(
            "What about its replication strategy?",
            Some("How does Flux Store handle quorum?"),
            &cancel
        )
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        conversation_query(
            "What about its storage?",
            Some("Describe our project Flux.")
        ),
        "What about its storage?\nPrevious question: Describe our project Flux."
    );
    assert!(eligible_question(
        "What part of your project did you implement?",
        None
    ));
    assert!(!eligible_question(
        "Explain the project scheduling algorithm in Java.",
        None
    ));
}

#[tokio::test]
async fn changing_sharing_selection_revokes_the_prior_generation_permission() {
    let Fixture {
        knowledge,
        dir: _dir,
    } = fixture();
    super::commands::write_selection(&knowledge, chosen())
        .await
        .unwrap();
    let stale = knowledge.permit();
    super::commands::write_selection(
        &knowledge,
        Selection {
            share_context: false,
            ..chosen()
        },
    )
    .await
    .unwrap();
    assert!(stale.is_cancelled());
    assert!(!knowledge.permit().is_cancelled());
    let result = knowledge
        .generation_grounding("What is Project Meridian?", None, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(result.report.outcome, "context_excluded_by_permissions");
}

#[tokio::test]
async fn title_discovery_matches_preview_and_reports_rejected_general_candidates() {
    let Fixture { knowledge, dir } = fixture();
    let meridian = dir.path().join("ProjectMeridian.md");
    std::fs::write(
        &meridian,
        "# Overview\nA distributed task scheduler written in Go and Rust.",
    )
    .unwrap();
    let doc = import_regression_file(&knowledge, &meridian).await;
    let private = dir.path().join("Resume.txt");
    std::fs::write(&private, "Private notes about a neural network.").unwrap();
    import_regression_file(&knowledge, &private).await;
    save_regression_selection(&knowledge, vec![1], true).await;
    let token = CancellationToken::new();
    let question = "What is Project Meridian?";
    let preview = knowledge
        .search(
            question.into(),
            Selection {
                share_context: false,
                ..chosen()
            },
            Filter::default(),
            &token,
        )
        .await
        .unwrap();
    let answer = knowledge
        .generation_grounding(question, None, &token)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(preview).unwrap()["evidence"],
        serde_json::to_value(&answer).unwrap()["evidence"]
    );
    assert_eq!(
        serde_json::to_value(answer).unwrap()["evidence"][0]["source"]["documentId"],
        doc
    );
    let general = knowledge
        .generation_grounding("What is a neural network?", None, &token)
        .await
        .unwrap();
    assert_eq!(general.report.outcome, "candidates_rejected_by_relevance");
    assert!(general.report.keyword_candidates > 0 && general.report.relevance_rejected > 0);
    assert!(general.is_empty());
}

#[tokio::test]
async fn repository_preview_is_local_and_provider_context_contains_only_an_excerpt() {
    let Fixture {
        knowledge,
        dir: _dir,
    } = fixture();
    let body = "A Flux quorum adopts a majority decision. The example repository has a single small document.";
    knowledge
        .db(move |db| {
            let (mut source, chunks) = document("Flux README", body);
            source.root = Some("synthetic-repository".into());
            store::index(db, &source, 1, &chunks, None, &CancellationToken::new())?;
            Ok(())
        })
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let local = knowledge
        .search(
            "Flux quorum".into(),
            Selection {
                share_context: false,
                ..chosen()
            },
            Filter::default(),
            &cancel,
        )
        .await
        .unwrap();
    let remote = knowledge
        .search("Flux quorum".into(), chosen(), Filter::default(), &cancel)
        .await
        .unwrap();
    assert_eq!(local.evidence[0].text, body);
    assert!(remote.evidence[0].text.starts_with("A Flux quorum"));
    assert!(remote.evidence[0].text.len() < body.len());
    assert!(!remote.evidence[0].text.contains("single small document"));
}

#[tokio::test]
async fn context_deduplicates_chunks_and_marks_conflicting_project_facts_as_unverified() {
    let Fixture {
        knowledge,
        dir: _dir,
    } = fixture();
    knowledge
        .db(|db| {
            let doc = indexed(
                db,
                "Flux notes",
                "# Cache\nFlux stores hot responses in a cache.",
                1,
                None,
            );
            indexed(
                db,
                "Duplicate Flux notes",
                "# Cache\nFlux stores hot responses in a cache.",
                1,
                None,
            );
            indexed(
                db,
                "Large Flux notes",
                &format!("# Cache\nFlux {}\n", "cache ".repeat(330)),
                1,
                None,
            );
            store::save_project(
                db,
                &store::Project {
                    id: None,
                    collection_id: 1,
                    name: "Flux".into(),
                    description: "A cache project.".into(),
                    aliases: Vec::new(),
                },
            )?;
            for value in [
                "Measured cache p95 was 7 ms",
                "Measured cache p95 was 13 ms",
            ] {
                store::save_fact(
                    db,
                    &store::Fact {
                        id: None,
                        project_id: 1,
                        category: "result".into(),
                        label: "Cache p95".into(),
                        value: value.into(),
                        status: "completed".into(),
                        verified: true,
                        document_id: Some(doc),
                        locator: "Lines 1–2".into(),
                        conflict: false,
                    },
                )?;
            }
            assert!(store::facts(db, Some(1))?.iter().all(|fact| fact.conflict));
            Ok(())
        })
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    let result = knowledge
        .search(
            "Flux cache p95".into(),
            Selection {
                budget: 650,
                ..chosen()
            },
            Filter::default(),
            &cancel,
        )
        .await
        .unwrap();
    let result = serde_json::to_value(result).unwrap();
    assert!(result["contextTokens"].as_u64().unwrap() <= 650);
    let evidence = result["evidence"].as_array().unwrap();
    let facts = evidence
        .iter()
        .filter(|row| row["state"]["conflict"] == true)
        .collect::<Vec<_>>();
    assert_eq!(facts.len(), 2);
    assert!(facts.iter().all(|fact| fact["state"]["verified"] == false));
    let snippets = evidence
        .iter()
        .filter(|row| {
            row["text"]
                .as_str()
                .unwrap()
                .contains("stores hot responses")
        })
        .count();
    assert_eq!(snippets, 1);
}

const EVAL: [(&str, &str, [f32; 3]); 3] = [
    (
        "How does my Flux project recover a replicated quorum after a split?",
        "Flux Store",
        [1.0, 0.0, 0.0],
    ),
    (
        "Explain why my Lumen project uses backpressure in its ingestion queue.",
        "Lumen Pipeline",
        [0.0, 1.0, 0.0],
    ),
    (
        "What testing did I use in my Atlas project for spatial indexing?",
        "Atlas Query",
        [0.0, 0.0, 1.0],
    ),
];

fn seed_eval(db: &mut Connection) {
    indexed(
        db,
        "Flux Store",
        "# Retained log\nFlux uses quorum replication and replays its log after a split.",
        1,
        Some([1.0, 0.0, 0.0]),
    );
    indexed(
        db,
        "Lumen Pipeline",
        "# Ingestion\nLumen uses bounded queues and backpressure to handle load.",
        1,
        Some([0.0, 1.0, 0.0]),
    );
    indexed(
        db,
        "Atlas Query",
        "# Testing\nAtlas verifies spatial indexing with randomized bounding boxes.",
        1,
        Some([0.0, 0.0, 1.0]),
    );
    indexed(
        db,
        "Role description",
        "# Job description\nExperience with reliability, queue testing, and distributed designs.",
        1,
        Some([0.2, 0.2, 0.2]),
    );
}

#[tokio::test]
async fn retrieval_fixture_reports_keyword_and_hybrid_recall_and_mrr() {
    let Fixture {
        knowledge,
        dir: _dir,
    } = fixture();
    knowledge
        .db(|db| {
            seed_eval(db);
            Ok(())
        })
        .await
        .unwrap();
    let cancel = CancellationToken::new();
    for semantic in [false, true] {
        let mut recall = 0;
        let mut reciprocal_rank = 0.0;
        for (question, expected, vector) in EVAL {
            assert!(eligible_question(question, None));
            let response = knowledge
                .search_using(
                    question.into(),
                    Selection {
                        semantic,
                        top_k: 3,
                        ..chosen()
                    },
                    Filter::default(),
                    &cancel,
                    async move |_, _, _| test_vector(vector),
                )
                .await
                .unwrap();
            let result = serde_json::to_value(response).unwrap();
            assert_eq!(result["mode"], if semantic { "hybrid" } else { "keyword" });
            if let Some(rank) = titles(&result).iter().position(|title| *title == expected) {
                recall += 1;
                reciprocal_rank += 1.0 / (rank as f64 + 1.0);
            }
        }
        println!(
            "semantic={semantic} recall@3={:.3} MRR@3={:.3}",
            recall as f64 / EVAL.len() as f64,
            reciprocal_rank / EVAL.len() as f64
        );
        assert_eq!(recall, EVAL.len());
        assert!(reciprocal_rank >= 2.0);
    }
    for general in [
        "What is a neural network?",
        "Explain backpropagation.",
        "Implement binary search in Python.",
    ] {
        assert!(!eligible_question(general, None));
    }
}

#[tokio::test]
#[ignore = "local timing sample, run explicitly with --nocapture"]
async fn retrieval_benchmark() {
    let Fixture {
        knowledge,
        dir: _dir,
    } = fixture();
    knowledge.db(|db| {
        seed_eval(db);
        for n in 0..496 {
            indexed(db,&format!("Architecture note {n}"),&format!("# Architecture\nCase {n}. A synthetic service has a queue, integration tests, a cache and replication."),1,Some([0.2,0.2,0.2]));
        }
        Ok(())
    }).await.unwrap();
    let cancel = CancellationToken::new();
    for semantic in [false, true] {
        let mut elapsed = Vec::new();
        for run in 0..45 {
            let (query, _, vector) = EVAL[run % EVAL.len()];
            let started = Instant::now();
            let result = knowledge
                .search_using(
                    query.into(),
                    Selection {
                        semantic,
                        ..chosen()
                    },
                    Filter::default(),
                    &cancel,
                    async move |_, _, _| test_vector(vector),
                )
                .await
                .unwrap();
            let duration = started.elapsed();
            assert!(!result.evidence.is_empty());
            assert_eq!(
                serde_json::to_value(result).unwrap()["mode"],
                if semantic { "hybrid" } else { "keyword" }
            );
            elapsed.push(duration.as_secs_f64() * 1000.0);
        }
        elapsed.sort_by(f64::total_cmp);
        println!(
            "semantic={semantic} documents=500 queries=45 p50={:.2}ms p95={:.2}ms",
            elapsed[22], elapsed[42]
        );
    }
}

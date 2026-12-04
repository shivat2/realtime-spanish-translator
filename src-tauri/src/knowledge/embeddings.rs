use super::{
    ingest::{hash, Chunk},
    require_active, Knowledge,
};
use crate::credentials::Provider;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use std::{
    collections::HashMap,
    sync::OnceLock,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub(super) fn model() -> String {
    std::env::var("OPENAI_KNOWLEDGE_EMBEDDING_MODEL")
        .ok()
        .map(|model| model.trim().to_owned())
        .filter(|model| !model.is_empty())
        .unwrap_or_else(|| "text-embedding-3-small".into())
}

#[derive(Deserialize)]
struct Embedding {
    index: usize,
    embedding: Vec<f32>,
}

#[derive(Deserialize)]
struct Response {
    data: Vec<Embedding>,
}

async fn request(
    model: &str,
    texts: &[String],
    cancel: &CancellationToken,
) -> Result<Vec<Vec<u8>>> {
    let started = Instant::now();
    let fetch = async {
        static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
        let key = tokio::task::spawn_blocking(|| Provider::OpenAi.key()).await??;
        let response = CLIENT
            .get_or_init(reqwest::Client::new)
            .post("https://api.openai.com/v1/embeddings")
            .timeout(Duration::from_secs(15))
            .bearer_auth(key)
            .json(&serde_json::json!({"model":model,"input":texts,"encoding_format":"float"}))
            .send()
            .await?
            .error_for_status()?
            .json::<Response>()
            .await?;
        let mut ordered = response.data;
        ordered.sort_unstable_by_key(|item| item.index);
        ensure!(
            ordered.len() == texts.len()
                && ordered.iter().enumerate().all(|(i, item)| i == item.index),
            "Embedding response did not match the input batch."
        );
        let dimension = ordered
            .first()
            .context("Missing embedding results.")?
            .embedding
            .len();
        ensure!(
            dimension <= 4096 && ordered.iter().all(|item| item.embedding.len() == dimension),
            "Unexpected embedding dimensions."
        );
        ordered
            .into_iter()
            .map(|item| encode(&item.embedding))
            .collect()
    };
    let result = tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(anyhow::anyhow!("Embedding request cancelled.")),
        result = fetch => result,
    };
    tracing::info!(
        texts = texts.len(),
        embedding_ms = started.elapsed().as_secs_f64() * 1000.0,
        succeeded = result.is_ok(),
        "Knowledge embedding request"
    );
    result
}

pub(super) fn encode(vector: &[f32]) -> Result<Vec<u8>> {
    let norm = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    ensure!(norm.is_finite() && norm > 0.0, "Invalid embedding.");
    Ok(vector
        .iter()
        .flat_map(|v| (v / norm).to_le_bytes())
        .collect())
}

pub(super) fn decode_query(bytes: &[u8]) -> Result<Vec<f32>> {
    let (words, tail) = bytes.as_chunks::<4>();
    ensure!(
        tail.is_empty() && !words.is_empty(),
        "Invalid query embedding."
    );
    let vector: Vec<_> = words.iter().map(|word| f32::from_le_bytes(*word)).collect();
    ensure!(
        vector.iter().all(|value| value.is_finite()),
        "Invalid query embedding."
    );
    Ok(vector)
}

pub(super) fn cosine(query: &[f32], bytes: &[u8]) -> Option<f32> {
    let (words, tail) = bytes.as_chunks::<4>();
    if words.len() != query.len() || !tail.is_empty() {
        return None;
    }
    let mut score = 0.0;
    for (component, word) in query.iter().zip(words) {
        score += component * f32::from_le_bytes(*word);
    }
    score.is_finite().then_some(score)
}

impl Knowledge {
    pub(super) async fn embed_chunks(
        &self,
        model: &str,
        chunks: &[Chunk],
        cancel: &CancellationToken,
    ) -> Result<Vec<Vec<u8>>> {
        let keys = chunks
            .iter()
            .map(|chunk| chunk.hash.clone())
            .collect::<Vec<_>>();
        let lookup = model.to_owned();
        let mut cache = self
            .db(move |db| {
                let mut stmt = db.prepare(
                    "SELECT content_hash,vector FROM embedding_cache WHERE model=?1
                AND content_hash IN (SELECT value FROM json_each(?2))",
                )?;
                let rows = stmt
                    .query_map(params![lookup, serde_json::to_string(&keys)?], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
                    })?
                    .collect::<rusqlite::Result<HashMap<_, _>>>()?;
                Ok(rows)
            })
            .await?;
        let mut seen = std::collections::HashSet::new();
        let misses = chunks
            .iter()
            .filter(|chunk| !cache.contains_key(&chunk.hash) && seen.insert(&chunk.hash))
            .collect::<Vec<_>>();
        let hits = chunks
            .iter()
            .filter(|chunk| cache.contains_key(&chunk.hash))
            .count();
        tracing::info!(
            requests = chunks.len(),
            unique_misses = misses.len(),
            cached_chunks = hits,
            cache_hit_rate = hits as f64 / chunks.len().max(1) as f64,
            "Knowledge embedding cache lookup"
        );
        for batch in misses.chunks(16) {
            require_active(cancel)?;
            let texts = batch
                .iter()
                .map(|chunk| format!("{}\n{}", chunk.heading, chunk.body))
                .collect::<Vec<_>>();
            for (chunk, vector) in batch.iter().zip(request(model, &texts, cancel).await?) {
                cache.insert(chunk.hash.clone(), vector);
            }
        }
        chunks
            .iter()
            .map(|chunk| {
                cache
                    .get(&chunk.hash)
                    .cloned()
                    .context("Missing chunk embedding.")
            })
            .collect()
    }

    pub(super) async fn embed_query(
        &self,
        model: &str,
        query: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<u8>> {
        let key = hash(query.as_bytes());
        let lookup = (model.to_owned(), key.clone());
        let hit = self
            .db(move |db| {
                Ok(db
                    .query_row(
                        "SELECT vector FROM query_embeddings WHERE model=?1 AND content_hash=?2",
                        params![lookup.0, lookup.1],
                        |r| r.get::<_, Vec<u8>>(0),
                    )
                    .optional()?)
            })
            .await?;
        tracing::info!(
            cache_hit = hit.is_some(),
            "Knowledge query embedding cache lookup"
        );
        if let Some(hit) = hit {
            return Ok(hit);
        }
        let vector = request(model, &[query.to_owned()], cancel)
            .await?
            .into_iter()
            .next()
            .context("Missing query embedding.")?;
        let model = model.to_owned();
        let stored = vector.clone();
        let check = cancel.clone();
        self.db(move |db| {
            require_active(&check)?;
            let tx = db.transaction()?;
            tx.execute(
                "INSERT INTO query_embeddings(model,content_hash,vector) VALUES (?1,?2,?3)
                ON CONFLICT DO NOTHING",
                params![model, key, stored],
            )?;
            tx.execute(
                "DELETE FROM query_embeddings WHERE id IN
                (SELECT id FROM query_embeddings ORDER BY id DESC LIMIT -1 OFFSET 256)",
                [],
            )?;
            tx.commit()?;
            Ok(())
        })
        .await?;
        Ok(vector)
    }
}

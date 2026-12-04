use anyhow::Result;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio_util::sync::CancellationToken;

mod benchmark;
pub mod commands;
mod embeddings;
mod entities;
mod ingest;
mod retrieve;
mod schema;
mod store;
#[cfg(test)]
pub(crate) mod tests;

pub(crate) use ingest::hash as content_hash;
pub(crate) use retrieve::{
    contextual, detailed_retrieval, error_category, Attribution, RetrievalReport,
};

#[derive(Clone)]
pub(crate) struct Knowledge {
    path: PathBuf,
    job: Arc<Mutex<Option<ingest::Job>>>,
    selection_permit: Arc<Mutex<CancellationToken>>,
    selection_updates: Arc<tokio::sync::Mutex<()>>,
}

impl Knowledge {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            job: Arc::default(),
            selection_permit: Arc::default(),
            selection_updates: Arc::default(),
        }
    }

    fn connection(&self) -> Result<Connection> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut db = Connection::open(&self.path)?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "secure_delete", true)?;
        let mode: String = db.pragma_query_value(None, "journal_mode", |row| row.get(0))?;
        if mode != "wal" {
            db.pragma_update(None, "journal_mode", "WAL")?;
        }
        schema::migrate(&mut db)?;
        Ok(db)
    }

    pub(crate) fn permit(&self) -> CancellationToken {
        self.selection_permit
            .lock()
            .expect("knowledge selection")
            .clone()
    }

    async fn db<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let knowledge = self.clone();
        tokio::task::spawn_blocking(move || work(&mut knowledge.connection()?)).await?
    }
}

fn file_ms(time: SystemTime) -> Option<i64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|time| time.as_millis() as i64)
}

fn require_active(cancel: &CancellationToken) -> Result<()> {
    anyhow::ensure!(
        !cancel.is_cancelled(),
        "Indexing or retrieval was cancelled."
    );
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Selection {
    collection_ids: Vec<i64>,
    share_context: bool,
    semantic: bool,
    top_k: usize,
    similarity: f32,
    budget: usize,
}

impl Default for Selection {
    fn default() -> Self {
        Self {
            collection_ids: Vec::new(),
            share_context: false,
            semantic: false,
            top_k: 5,
            similarity: 0.32,
            budget: 2_000,
        }
    }
}

impl Selection {
    fn normalize(&mut self) {
        self.collection_ids.sort_unstable();
        self.collection_ids.dedup();
        self.collection_ids.truncate(32);
        self.top_k = self.top_k.clamp(1, 12);
        self.similarity = self.similarity.clamp(0.0, 1.0);
        self.budget = self.budget.clamp(256, 6_000);
    }
}

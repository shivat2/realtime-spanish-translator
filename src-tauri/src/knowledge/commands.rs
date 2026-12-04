use super::{
    ingest::Import,
    retrieve::{Filter, Grounding},
    store, Knowledge, Selection,
};
use anyhow::{ensure, Result};
use serde::Deserialize;
use tauri::{AppHandle, Manager, State};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(
    tag = "action",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Mutation {
    ImportFiles {
        collection_id: i64,
        embed: bool,
    },
    ImportFolder {
        collection_id: i64,
    },
    Paste {
        title: String,
        text: String,
        kind: String,
        collection_id: i64,
        embed: bool,
    },
    Reindex {
        document_id: i64,
        collection_id: i64,
        embed: bool,
    },
    Cancel {
        job_id: Uuid,
    },
    SaveCollection {
        id: Option<i64>,
        name: String,
    },
    DeleteCollection {
        id: i64,
    },
    SetDocumentCollections {
        document_id: i64,
        collection_ids: Vec<i64>,
    },
    DeleteDocument {
        id: i64,
    },
    SaveProject {
        project: store::Project,
    },
    DeleteProject {
        id: i64,
    },
    SaveFact {
        fact: store::Fact,
    },
    DeleteFact {
        id: i64,
    },
}

#[tauri::command]
pub(crate) async fn knowledge_library(
    state: State<'_, Knowledge>,
) -> Result<store::Library, String> {
    state
        .db(|db| store::library(db))
        .await
        .map_err(database_error)
}

#[tauri::command]
pub(crate) async fn knowledge_document(
    state: State<'_, Knowledge>,
    document_id: i64,
    offset: usize,
) -> Result<Vec<store::Inspection>, String> {
    state
        .db(move |db| store::inspect(db, document_id, offset))
        .await
        .map_err(database_error)
}

#[tauri::command]
pub(crate) async fn knowledge_search(
    state: State<'_, Knowledge>,
    query: String,
    selection: Selection,
    filter: Filter,
) -> Result<Grounding, String> {
    let mut selection = selection;
    selection.share_context = false;
    state
        .search(query, selection, filter, &CancellationToken::new())
        .await
        .map_err(database_error)
}

#[tauri::command]
pub(crate) async fn knowledge_select(
    state: State<'_, Knowledge>,
    selection: Selection,
) -> Result<(), String> {
    write_selection(&state, selection)
        .await
        .map_err(database_error)
}

pub(super) async fn write_selection(state: &Knowledge, mut selection: Selection) -> Result<()> {
    let _serial = state.selection_updates.lock().await;
    selection.normalize();
    // Revoke the old snapshot before committing a new sharing policy.
    state.permit().cancel();
    state
        .db(move |db| store::set_selection(db, &selection))
        .await?;
    *state.selection_permit.lock().expect("knowledge selection") = CancellationToken::new();
    Ok(())
}

#[tauri::command]
pub(crate) async fn knowledge_mutate(
    app: AppHandle,
    state: State<'_, Knowledge>,
    request: Mutation,
) -> Result<Option<Uuid>, String> {
    apply(app, &state, request).await.map_err(database_error)
}

async fn apply(app: AppHandle, state: &Knowledge, request: Mutation) -> Result<Option<Uuid>> {
    let import = match request {
        Mutation::ImportFiles {
            collection_id,
            embed,
        } => {
            let picker = native_picker(&app).set_title("Import knowledge documents");
            let selected = tokio::task::spawn_blocking(move || picker.pick_files()).await?;
            selected.map(|paths| (Import::Files(paths), collection_id, embed))
        }
        Mutation::ImportFolder { collection_id } => {
            let picker = native_picker(&app).set_title("Import a local repository or folder");
            let selected = tokio::task::spawn_blocking(move || picker.pick_folder()).await?;
            selected.map(|root| (Import::Folder(root), collection_id, false))
        }
        Mutation::Paste {
            title,
            text,
            kind,
            collection_id,
            embed,
        } => {
            ensure!(
                title.len() <= 200 && text.len() <= 200_000,
                "The pasted document is too large."
            );
            Some((Import::Paste { title, text, kind }, collection_id, embed))
        }
        Mutation::Reindex {
            document_id,
            collection_id,
            embed,
        } => Some((Import::Reindex(document_id), collection_id, embed)),
        Mutation::Cancel { job_id } => {
            if let Some(job) = state
                .job
                .lock()
                .expect("knowledge job")
                .as_ref()
                .filter(|job| job.id == job_id)
            {
                job.cancel.cancel();
            }
            None
        }
        update => {
            let knowledge = state.clone();
            state
                .db(move |db| {
                    // Keep a concurrent import from silently recreating a deleted document.
                    let job = knowledge.job.lock().expect("knowledge job");
                    ensure!(
                        job.is_none()
                            || !matches!(
                                update,
                                Mutation::DeleteCollection { .. }
                                    | Mutation::DeleteDocument { .. }
                                    | Mutation::SetDocumentCollections { .. }
                            ),
                        "Wait for indexing to finish or cancel it first."
                    );
                    match update {
                        Mutation::SaveCollection { id, name } => {
                            store::save_collection(db, id, &name)
                        }
                        Mutation::DeleteCollection { id } => {
                            db.execute("DELETE FROM collections WHERE id=?1", [id])?;
                            Ok(())
                        }
                        Mutation::SetDocumentCollections {
                            document_id,
                            collection_ids,
                        } => store::move_document(db, document_id, collection_ids),
                        Mutation::DeleteDocument { id } => store::delete_document(db, id),
                        Mutation::SaveProject { project } => store::save_project(db, &project),
                        Mutation::DeleteProject { id } => {
                            db.execute("DELETE FROM projects WHERE id=?1", [id])?;
                            Ok(())
                        }
                        Mutation::SaveFact { fact } => store::save_fact(db, &fact),
                        Mutation::DeleteFact { id } => {
                            db.execute("DELETE FROM project_facts WHERE id=?1", [id])?;
                            Ok(())
                        }
                        _ => unreachable!(),
                    }
                })
                .await?;
            None
        }
    };
    import
        .map(|(request, collection, embed)| state.start_import(app, request, collection, embed))
        .transpose()
}

fn native_picker(app: &AppHandle) -> rfd::FileDialog {
    let picker = rfd::FileDialog::new();
    match app.get_webview_window("main") {
        Some(window) => picker.set_parent(&window),
        None => picker,
    }
}

fn database_error(error: anyhow::Error) -> String {
    if error.downcast_ref::<rusqlite::Error>().is_some()
        || error.downcast_ref::<std::io::Error>().is_some()
    {
        "The knowledge database could not complete this operation. Check the selected items or retry.".into()
    } else {
        error.to_string()
    }
}

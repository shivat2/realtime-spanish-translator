use super::{embeddings, file_ms, require_active, store, Knowledge};
use anyhow::{anyhow, ensure, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, Metadata},
    io::Read,
    path::{Path, PathBuf},
    time::Instant,
};
use tauri::{AppHandle, Emitter};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(super) const INDEX_VERSION: i64 = 1;
const MAX_FILES: usize = 2_000;
const CHUNK_BYTES: usize = 2_400;
const MAX_BYTES: u64 = 20_000_000;

#[derive(Clone)]
pub(super) struct Job {
    pub id: Uuid,
    pub cancel: CancellationToken,
}

struct ActiveJob(Knowledge);

impl Drop for ActiveJob {
    fn drop(&mut self) {
        self.0.job.lock().expect("knowledge job").take();
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress {
    id: Uuid,
    stage: &'static str,
    total: usize,
    indexed: usize,
    unchanged: usize,
    skipped: usize,
    errors: usize,
    embedding_fallbacks: usize,
}

pub(super) enum Import {
    Files(Vec<PathBuf>),
    Folder(PathBuf),
    Paste {
        title: String,
        text: String,
        kind: String,
    },
    Reindex(i64),
}

#[derive(Clone)]
pub(super) struct Source {
    pub key: String,
    pub title: String,
    pub kind: String,
    pub path: Option<String>,
    pub root: Option<String>,
    pub modified_ms: Option<i64>,
    pub hash: String,
}

pub(super) struct Input {
    pub source: Source,
    bytes: Vec<u8>,
}

#[derive(Debug)]
pub(super) struct Chunk {
    pub heading: String,
    pub locator: String,
    pub body: String,
    pub hash: String,
}

pub(crate) fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

impl Knowledge {
    pub(super) fn start_import(
        &self,
        app: AppHandle,
        request: Import,
        collection: i64,
        embed: bool,
    ) -> Result<Uuid> {
        let mut current = self
            .job
            .lock()
            .map_err(|_| anyhow!("Indexing is unavailable."))?;
        ensure!(current.is_none(), "An indexing job is already running.");
        let job = Job {
            id: Uuid::new_v4(),
            cancel: CancellationToken::new(),
        };
        let id = job.id;
        *current = Some(job.clone());
        let guard = ActiveJob(self.clone());
        tauri::async_runtime::spawn(async move {
            let mut progress = Progress {
                id,
                stage: "scanning",
                ..Progress::default()
            };
            let _ = app.emit("knowledge-progress", &progress);
            let outcome = guard
                .0
                .import(&app, request, collection, embed, &job.cancel, &mut progress)
                .await;
            progress.stage = if job.cancel.is_cancelled() {
                "cancelled"
            } else if outcome.is_err() {
                "failed"
            } else {
                "complete"
            };
            drop(guard);
            let _ = app.emit("knowledge-progress", &progress);
        });
        Ok(id)
    }

    async fn import(
        &self,
        app: &AppHandle,
        request: Import,
        collection: i64,
        embed: bool,
        cancel: &CancellationToken,
        progress: &mut Progress,
    ) -> Result<()> {
        self.db(move |db| store::require_collection(db, collection))
            .await?;
        let selection = match request {
            Import::Reindex(id) => Some(self.db(move |db| store::file_source(db, id)).await?),
            _ => None,
        };
        let check = cancel.clone();
        let files = tokio::task::spawn_blocking(move || match request {
            Import::Folder(root) => scan(&root, &check),
            Import::Files(paths) => Ok(paths
                .into_iter()
                .take(MAX_FILES)
                .map(|path| Entry::File(path, None))
                .collect()),
            Import::Paste { title, text, kind } => Ok(vec![Entry::Paste { title, text, kind }]),
            Import::Reindex(_) => {
                let (path, root) = selection.expect("resolved reindex source");
                let path = PathBuf::from(path);
                if let Some(root) = root {
                    let root = PathBuf::from(root);
                    ensure!(
                        included(&root, &path),
                        "The file is missing or excluded by current repository rules."
                    );
                    Ok(vec![Entry::File(path, Some(root))])
                } else {
                    Ok(vec![Entry::File(path, None)])
                }
            }
        })
        .await??;
        progress.total = files.len();
        progress.stage = "indexing";
        let _ = app.emit("knowledge-progress", &*progress);
        let model = embed.then(embeddings::model);
        for entry in files {
            require_active(cancel)?;
            match tokio::task::spawn_blocking(move || entry.read()).await? {
                Ok(Some(input)) => match self
                    .index(input, collection, model.as_deref(), cancel)
                    .await
                {
                    Ok(IndexResult::Unchanged) => progress.unchanged += 1,
                    Ok(IndexResult::Indexed { embedding_fallback }) => {
                        progress.indexed += 1;
                        progress.embedding_fallbacks += usize::from(embedding_fallback);
                    }
                    Err(_) => progress.errors += 1,
                },
                Ok(None) => progress.skipped += 1,
                Err(_) => progress.errors += 1,
            }
            let _ = app.emit("knowledge-progress", &*progress);
        }
        Ok(())
    }

    pub(super) async fn index(
        &self,
        input: Input,
        collection: i64,
        model: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<IndexResult> {
        require_active(cancel)?;
        let source = input.source.clone();
        // Entire repository scans and source-code imports stay local.
        let model = model
            .filter(|_| source.root.is_none() && source.kind != "code")
            .map(str::to_owned);
        let active = cancel.clone();
        let (unchanged, model) = self
            .db(move |db| {
                let model = if model.is_some() && store::was_repository(db, &source.key)? {
                    None
                } else {
                    model
                };
                let unchanged =
                    store::attach_unchanged(db, &source, collection, model.as_deref(), &active)?;
                Ok((unchanged, model))
            })
            .await?;
        if unchanged {
            return Ok(IndexResult::Unchanged);
        }
        let (source, chunks) = tokio::task::spawn_blocking(move || input.parse()).await??;
        require_active(cancel)?;
        let mut embedding_fallback = false;
        let vectors = if let Some(model) = &model {
            match self.embed_chunks(model, &chunks, cancel).await {
                Ok(vectors) => vectors,
                Err(_) => {
                    embedding_fallback = true;
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        let check = cancel.clone();
        self.db(move |db| {
            let started = Instant::now();
            store::index(
                db,
                &source,
                collection,
                &chunks,
                model
                    .as_deref()
                    .zip((!vectors.is_empty()).then_some(vectors.as_slice())),
                &check,
            )?;
            tracing::info!(
                chunks = chunks.len(),
                indexing_ms = started.elapsed().as_secs_f64() * 1000.0,
                embedding_fallback,
                "Knowledge document indexed"
            );
            Ok(())
        })
        .await?;
        Ok(IndexResult::Indexed { embedding_fallback })
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum IndexResult {
    Unchanged,
    Indexed { embedding_fallback: bool },
}

enum Entry {
    File(PathBuf, Option<PathBuf>),
    Paste {
        title: String,
        text: String,
        kind: String,
    },
}

impl Entry {
    fn read(self) -> Result<Option<Input>> {
        match self {
            Self::File(path, root) => Input::file(&path, root.as_deref()),
            Self::Paste { title, text, kind } => Input::paste(title, text, kind).map(Some),
        }
    }
}

impl Input {
    pub(super) fn file(path: &Path, root: Option<&Path>) -> Result<Option<Self>> {
        let started = Instant::now();
        if !allowed_path(path) || kind(path).is_none() {
            return Ok(None);
        }
        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() || link(&metadata) || metadata.len() > MAX_BYTES {
            return Ok(None);
        }
        let path = path.canonicalize()?;
        if !allowed_path(&path) || root.is_some_and(|root| !path.starts_with(root)) {
            return Ok(None);
        }
        let repository = path
            .ancestors()
            .skip(1)
            .find(|dir| dir.join(".git").exists());
        // Explicit selection inside a repository also honors ignore rules and stays local.
        if root.is_none() && repository.is_some_and(|repo| !included(repo, &path)) {
            return Ok(None);
        }
        let root = root.or(repository);
        let Some(kind) = kind(&path) else {
            return Ok(None);
        };
        let mut bytes = Vec::new();
        File::open(&path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Ok(None);
        }
        let path_string = path.to_string_lossy().into_owned();
        let title = root
            .and_then(|root| path.strip_prefix(root).ok())
            .and_then(Path::to_str)
            .or_else(|| path.file_name().and_then(|part| part.to_str()))
            .unwrap_or("Imported document")
            .to_owned();
        if looks_sensitive(&title) {
            return Ok(None);
        }
        let source = Source {
            key: path_string.clone(),
            title,
            kind: kind.into(),
            path: Some(path_string),
            root: root.map(|path| path.to_string_lossy().into_owned()),
            modified_ms: metadata.modified().ok().and_then(file_ms),
            hash: hash(&bytes),
        };
        tracing::debug!(
            read_hash_ms = started.elapsed().as_secs_f64() * 1000.0,
            "Knowledge source read"
        );
        Ok(Some(Self { source, bytes }))
    }

    pub(super) fn paste(title: String, text: String, kind: String) -> Result<Self> {
        let title = title.trim();
        ensure!(
            !title.is_empty() && title.len() <= 200 && !looks_sensitive(title),
            "Enter a document title of up to 200 bytes."
        );
        ensure!(
            !text.trim().is_empty() && text.len() <= 200_000,
            "Enter up to 200 KB of text."
        );
        ensure!(
            matches!(kind.as_str(), "job" | "markdown" | "text"),
            "Unsupported pasted document type."
        );
        let hash = hash(text.as_bytes());
        let source = Source {
            key: format!("paste:{kind}:{}:{hash}", title.to_lowercase()),
            title: title.into(),
            kind,
            path: None,
            root: None,
            modified_ms: None,
            hash,
        };
        Ok(Self {
            source,
            bytes: text.into_bytes(),
        })
    }

    pub(super) fn parse(self) -> Result<(Source, Vec<Chunk>)> {
        let started = Instant::now();
        let pages = if self.source.kind == "pdf" {
            pdf_extract::extract_text_from_mem_by_pages(&self.bytes)
                .map_err(|_| anyhow!("Could not extract text from this PDF."))?
        } else {
            let raw = String::from_utf8(self.bytes).context("The file is not UTF-8 text.")?;
            ensure!(!raw.contains('\0'), "Binary files are excluded.");
            vec![raw]
        };
        let parsed = started.elapsed();
        let splitting = Instant::now();
        let mut chunks = Vec::new();
        let mut remaining: usize = 4_000_000;
        for (page, text) in pages.iter().enumerate() {
            ensure!(
                !looks_sensitive(text),
                "This source appears to contain credentials."
            );
            remaining = remaining
                .checked_sub(text.len())
                .context("Extracted document exceeds 4 MB.")?;
            split(&mut chunks, text, &self.source.kind, page + 1)?;
        }
        ensure!(!chunks.is_empty(), "No extractable text found.");
        tracing::info!(
            parsing_ms = parsed.as_secs_f64() * 1000.0,
            chunking_ms = splitting.elapsed().as_secs_f64() * 1000.0,
            chunks = chunks.len(),
            "Knowledge document parsed"
        );
        Ok((self.source, chunks))
    }
}

fn link(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

fn allowed_path(path: &Path) -> bool {
    path.components().all(|component| {
        let name = component.as_os_str().to_string_lossy().to_ascii_lowercase();
        !name.starts_with(".env")
            && !name.starts_with(".secret")
            && !name.contains("credential")
            && !name.contains("private_key")
            && !matches!(
                name.as_str(),
                ".git"
                    | ".hg"
                    | ".svn"
                    | ".aws"
                    | ".ssh"
                    | ".gnupg"
                    | ".codex"
                    | ".azure"
                    | ".docker"
                    | ".kube"
                    | "node_modules"
                    | "target"
                    | "dist"
                    | "build"
                    | "out"
                    | "vendor"
                    | "coverage"
                    | ".next"
                    | ".venv"
                    | "venv"
                    | "__pycache__"
                    | "id_rsa"
                    | "id_ed25519"
                    | "package-lock.json"
                    | "cargo.lock"
                    | "yarn.lock"
                    | ".npmrc"
                    | ".netrc"
                    | "secrets"
                    | "secret"
                    | "secrets.json"
                    | "secrets.yaml"
                    | "secrets.yml"
                    | "secrets.toml"
                    | "secrets.txt"
            )
            && ![".pem", ".key", ".pfx", ".p12", ".keystore", ".kdbx"]
                .iter()
                .any(|ext| name.ends_with(ext))
    })
}

fn kind(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "pdf" => Some("pdf"),
        "md" | "markdown" | "rst" | "adoc" => Some("markdown"),
        "txt" => Some("text"),
        "rs" | "js" | "jsx" | "ts" | "tsx" | "py" | "c" | "cpp" | "h" | "hpp" | "cs" | "java"
        | "kt" | "go" | "rb" | "php" | "swift" | "sql" | "scala" | "sh" | "ps1" | "html"
        | "css" | "toml" | "json" | "yaml" | "yml" => Some("code"),
        _ => None,
    }
}

pub(super) fn looks_sensitive(text: &str) -> bool {
    text.lines().any(|line| {
        let lower = line.to_ascii_lowercase();
        lower.contains("-----begin ") && lower.contains("private key-----")
            || line
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
                .any(|word| {
                    (word.starts_with("sk-")
                        || word.starts_with("ghp_")
                        || word.starts_with("github_pat_")
                        || word.starts_with("AKIA"))
                        && word.len() > 18
                })
            || [
                "api_key",
                "api-key",
                "apikey",
                "password",
                "client_secret",
                "access_token",
                "secret_key",
                "authorization",
            ]
            .iter()
            .any(|name| {
                lower.split_once(['=', ':']).is_some_and(|(key, value)| {
                    key.trim_matches(|c: char| c.is_whitespace() || matches!(c, '"' | '\''))
                        .ends_with(name)
                        && value
                            .trim_matches(|c: char| {
                                c.is_whitespace() || matches!(c, '"' | '\'' | ',')
                            })
                            .len()
                            > 5
                })
            })
    })
}

fn scan(root: &Path, cancel: &CancellationToken) -> Result<Vec<Entry>> {
    ensure!(
        !link(&fs::symlink_metadata(root)?),
        "Select a repository or folder directly."
    );
    let root = root.canonicalize()?;
    ensure!(
        root.is_dir() && allowed_path(&root),
        "The selected folder is excluded."
    );
    let mut files = Vec::new();
    for entry in walk(&root, None) {
        require_active(cancel)?;
        let Ok(entry) = entry else {
            continue;
        };
        if entry.file_type().is_some_and(|file| file.is_file()) && kind(entry.path()).is_some() {
            files.push(Entry::File(entry.into_path(), Some(root.clone())));
            if files.len() == MAX_FILES {
                break;
            }
        }
    }
    Ok(files)
}

fn included(root: &Path, path: &Path) -> bool {
    path.starts_with(root)
        && walk(root, Some(path.to_path_buf())).flatten().any(|entry| {
            entry.path() == path && entry.file_type().is_some_and(|file| file.is_file())
        })
}

fn walk(root: &Path, target: Option<PathBuf>) -> ignore::Walk {
    ignore::WalkBuilder::new(root)
        .require_git(false)
        .follow_links(false)
        .max_depth(Some(24))
        .max_filesize(Some(MAX_BYTES))
        .filter_entry(move |entry| {
            target
                .as_ref()
                .is_none_or(|target| target.starts_with(entry.path()))
                && allowed_path(entry.path())
                && entry.metadata().is_ok_and(|metadata| !link(&metadata))
        })
        .build()
}

fn split(chunks: &mut Vec<Chunk>, text: &str, kind: &str, page: usize) -> Result<()> {
    let mut heading = String::new();
    let mut body = String::new();
    let mut first = 1;
    let mut last = 1;
    let mut fenced = false;
    let flush = |chunks: &mut Vec<Chunk>, heading: &str, body: &mut String, first, last| {
        if !body.trim().is_empty() {
            let locator = if kind == "pdf" {
                format!("Page {page}")
            } else {
                format!("Lines {first}–{last}")
            };
            let body = std::mem::take(body).trim().to_owned();
            let hash = hash(format!("{heading}\n{body}").as_bytes());
            chunks.push(Chunk {
                heading: heading.into(),
                locator,
                body,
                hash,
            });
        } else {
            body.clear();
        }
    };
    for (index, line) in text.lines().enumerate() {
        let number = index + 1;
        let trimmed = line.trim();
        if kind == "markdown" && trimmed.starts_with("```") {
            fenced = !fenced;
        }
        let section =
            !fenced && kind == "markdown" && trimmed.starts_with('#') && trimmed.contains(' ')
                || kind == "code"
                    && [
                        "fn ",
                        "pub fn ",
                        "pub async fn ",
                        "function ",
                        "export function ",
                        "async function ",
                        "def ",
                        "async def ",
                        "class ",
                        "func ",
                        "impl ",
                        "struct ",
                    ]
                    .iter()
                    .any(|prefix| trimmed.starts_with(prefix));
        if section {
            flush(chunks, &heading, &mut body, first, last);
            heading = trimmed
                .trim_start_matches('#')
                .trim()
                .chars()
                .take(180)
                .collect();
        }
        let mut rest = line;
        while rest.len() + body.len() + 1 > CHUNK_BYTES {
            if !body.is_empty() {
                flush(chunks, &heading, &mut body, first, last);
                continue;
            }
            let end = rest.floor_char_boundary(CHUNK_BYTES - 1);
            body.push_str(&rest[..end]);
            flush(chunks, &heading, &mut body, number, number);
            rest = &rest[end..];
        }
        if body.is_empty() {
            first = number;
        }
        body.push_str(rest);
        body.push('\n');
        last = number;
        if trimmed.is_empty() && !fenced && body.len() >= CHUNK_BYTES / 2 {
            flush(chunks, &heading, &mut body, first, last);
        }
        ensure!(
            chunks.len() <= 2_048,
            "Document has too many sections to index."
        );
    }
    flush(chunks, &heading, &mut body, first, last);
    ensure!(
        chunks.len() <= 2_048,
        "Document has too many sections to index."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_filters_ignored_generated_secret_and_binary_sources() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        for dir in [".git", "src", "node_modules", "target"] {
            fs::create_dir(root.join(dir)).unwrap();
        }
        for (path, value) in [
            (".gitignore", "ignored.md\n"),
            ("ignored.md", "this was ignored"),
            (
                "src/main.rs",
                "fn receive() {\n  use_bounded_queue();\n}\nfn send() {}",
            ),
            ("src/case.md", "# Design\nA real section."),
            (
                "src/id_rsa.txt",
                "-----BEGIN PRIVATE KEY-----\nsynthetic\n-----END PRIVATE KEY-----",
            ),
            (".env", "PASSWORD=obviously-synthetic"),
            ("node_modules/module.js", "generated dependency"),
            ("target/generated.rs", "generated code"),
            ("src/snapshot.bin", "binary \0 sample"),
        ] {
            fs::write(root.join(path), value).unwrap();
        }
        let files = scan(root, &CancellationToken::new()).unwrap();
        let mut imported = files
            .into_iter()
            .filter_map(|entry| entry.read().unwrap())
            .filter_map(|input| input.parse().ok())
            .collect::<Vec<_>>();
        imported.sort_by(|a, b| a.0.title.cmp(&b.0.title));
        assert_eq!(imported.len(), 2);
        assert_eq!(imported[0].1[0].heading, "Design");
        assert!(imported[1].1[0].heading.starts_with("fn receive"));
        assert!(imported[1].1[1].heading.starts_with("fn send"));
        assert!(Input::file(&root.join("ignored.md"), None)
            .unwrap()
            .is_none());
        assert!(Input::file(&root.join(".env"), None).unwrap().is_none());
        assert!(Input::file(&root.join("src/main.rs"), None)
            .unwrap()
            .unwrap()
            .source
            .root
            .is_some());
        assert!(Input::paste(
            "synthetic fixture".into(),
            "client_secret = 'test-secret-for-exclusion'".into(),
            "text".into()
        )
        .unwrap()
        .parse()
        .is_err());
    }

    #[test]
    fn imports_a_text_pdf_and_preserves_page_provenance() {
        let stream = "BT /F1 12 Tf 20 40 Td (Flux resume) Tj ET";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".to_owned(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{stream}\nendstream",stream.len()),
        ];
        let mut pdf = "%PDF-1.4\n".to_owned();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
        }
        let xref = pdf.len();
        pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
        for offset in offsets {
            pdf.push_str(&format!("{offset:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer\n<< /Root 1 0 R /Size 6 >>\nstartxref\n{xref}\n%%EOF\n"
        ));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fixture.pdf");
        fs::write(&path, &pdf).unwrap();
        let (source, chunks) = Input::file(&path, None).unwrap().unwrap().parse().unwrap();
        assert_eq!(source.hash, hash(pdf.as_bytes()));
        assert_eq!(source.kind, "pdf");
        assert_eq!(chunks[0].locator, "Page 1");
        assert!(chunks[0].body.contains("Flux resume"));
    }
}

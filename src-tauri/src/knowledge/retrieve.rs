use super::{
    benchmark::{MeasurementHint, Metric},
    content_hash, embeddings, entities,
    ingest::looks_sensitive,
    require_active, store, Knowledge, Selection,
};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

const RANK_POOL: usize = 60;
const SEMANTIC_LIMIT: usize = 20_000;
const STOP_WORDS: &[&str] = &[
    "about", "after", "also", "and", "are", "can", "could", "did", "does", "explain", "for",
    "from", "had", "has", "have", "how", "in", "into", "is", "it", "its", "me", "my", "our",
    "please", "previous", "project", "question", "tell", "that", "the", "their", "this", "to",
    "use", "was", "were", "what", "when", "where", "which", "why", "will", "with", "would", "you",
    "your",
];

#[derive(Clone, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Filter {
    pub kind: Option<String>,
    pub document_id: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Attribution {
    pub id: String,
    document_id: Option<i64>,
    chunk_id: Option<i64>,
    title: String,
    locator: String,
    kind: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Evidence {
    pub source: Attribution,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<FactState>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FactState {
    category: String,
    status: String,
    verified: bool,
    conflict: bool,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Grounding {
    pub(super) evidence: Vec<Evidence>,
    pub(super) context_tokens: usize,
    mode: &'static str,
    collection_count: usize,
    duration_ms: f64,
    #[serde(skip)]
    pub(crate) report: RetrievalReport,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RetrievalReport {
    pub outcome: &'static str,
    pub reason: &'static str,
    pub selection_count: usize,
    pub share_context: bool,
    pub embedding_permission: bool,
    pub indexed_documents: usize,
    pub indexed_chunks: usize,
    pub keyword_candidates: usize,
    pub semantic_candidates: usize,
    pub ranked_results: usize,
    pub filtered_results: usize,
    pub relevance_rejected: usize,
    pub budget_rejected: usize,
    pub selected_chunks: usize,
    pub context_tokens: usize,
    pub injected_context_tokens: usize,
    pub source_count: usize,
    pub elapsed_ms: Option<f64>,
    pub failure_category: Option<&'static str>,
    pub resolved_entities: Vec<String>,
}

impl Grounding {
    pub(crate) fn sources(&self) -> Vec<Attribution> {
        self.evidence
            .iter()
            .map(|item| item.source.clone())
            .collect()
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.evidence.is_empty()
    }

    pub(crate) fn measurement(&self, question: &str) -> Option<MeasurementHint<'_>> {
        let metric = Metric::requested(question)?;
        let item = self
            .evidence
            .iter()
            .find(|item| metric.sentence(&item.text).is_some())?;
        Some(MeasurementHint {
            metric,
            source_id: &item.source.id,
        })
    }
}

#[derive(Clone)]
struct RankedChunk {
    id: i64,
    document_id: i64,
    title: String,
    kind: String,
    heading: String,
    locator: String,
    body: String,
    hash: String,
    document_hash: String,
    repository: bool,
    ordinal: usize,
    keyword_score: Option<f64>,
    semantic_score: Option<f32>,
    fusion_score: f64,
}

fn read_chunk(r: &rusqlite::Row<'_>) -> rusqlite::Result<RankedChunk> {
    Ok(RankedChunk {
        id: r.get(0)?,
        document_id: r.get(1)?,
        title: r.get(2)?,
        kind: r.get(3)?,
        heading: r.get(4)?,
        locator: r.get(5)?,
        body: r.get(6)?,
        hash: r.get(7)?,
        repository: r.get(8)?,
        ordinal: r.get(9)?,
        keyword_score: r.get(10)?,
        semantic_score: None,
        fusion_score: 0.0,
        document_hash: r.get(11)?,
    })
}

fn terms(text: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let normalized = normalized_words(text);
    normalized
        .split_whitespace()
        .filter(|term| term.chars().count() > 1 && term.len() <= 64 && !STOP_WORDS.contains(term))
        .filter(|term| seen.insert(*term))
        .take(24)
        .map(str::to_owned)
        .collect()
}

pub(super) fn normalized_words(text: &str) -> String {
    let mut normalized = String::new();
    let mut previous = ' ';
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if !ch.is_alphanumeric() {
            if !normalized.ends_with(' ') {
                normalized.push(' ');
            }
        } else {
            if ch.is_uppercase()
                && (previous.is_lowercase()
                    || previous.is_uppercase()
                        && chars.peek().is_some_and(|next| next.is_lowercase()))
            {
                normalized.push(' ');
            }
            normalized.extend(ch.to_lowercase());
        }
        previous = ch;
    }
    normalized.trim().to_owned()
}

pub(super) fn search_title(title: &str) -> String {
    let leaf = title.rsplit(['/', '\\']).next().unwrap_or(title);
    let stem = leaf
        .rsplit_once('.')
        .filter(|(_, ext)| ext.len() <= 8 && ext.chars().all(char::is_alphanumeric))
        .map_or(leaf, |(stem, _)| stem);
    normalized_words(stem)
}

fn fts_query(text: &str) -> String {
    let mut tokens = terms(text);
    if tokens.iter().any(|term| term == "fast") {
        tokens.extend(["throughput", "performance", "latency"].map(str::to_owned));
    }
    quoted_terms(&tokens)
}

fn quoted_terms(tokens: &[String]) -> String {
    tokens
        .iter()
        .map(|term| format!("\"{term}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

pub(crate) fn detailed_retrieval() -> bool {
    std::env::var("TECHNICAL_KNOWLEDGE_DEBUG").as_deref() == Ok("1")
}

struct RetrievalQuery {
    asked: String,
    resolved: String,
    previous: Option<String>,
}

impl RetrievalQuery {
    fn new(asked: &str, previous: Option<&str>) -> Self {
        Self {
            asked: asked.into(),
            resolved: conversation_query(asked, previous),
            previous: previous.filter(|_| contextual(asked)).map(str::to_owned),
        }
    }
}

struct EvidenceFocus {
    terms: Vec<String>,
    phrase: Option<String>,
}

impl EvidenceFocus {
    fn new(asked: &str, entity_terms: &HashSet<String>) -> Self {
        let mut terms = terms(asked);
        terms.retain(|term| !entity_terms.contains(term) && term != "implement");
        let phrase = (terms.len() >= 2).then(|| terms.join(" "));
        if terms.iter().any(|term| term == "fast") {
            terms.extend(["throughput", "performance"].map(str::to_owned));
        }
        if terms.iter().any(|term| term == "leader")
            && terms.iter().any(|term| {
                matches!(
                    term.as_str(),
                    "recover" | "recovery" | "failure" | "failover"
                )
            })
        {
            terms.extend(["failover", "recovery"].map(str::to_owned));
        }
        if terms.iter().any(|term| term == "database") {
            terms.extend(["storage", "backend", "wal", "snapshot"].map(str::to_owned));
        }
        if terms.iter().any(|term| term == "stale") {
            terms.extend(["fencing", "generation", "results"].map(str::to_owned));
        }
        Self { terms, phrase }
    }

    fn score(&self, hit: &RankedChunk) -> usize {
        let heading = normalized_words(&hit.heading);
        let body = normalized_words(&hit.body);
        let phrase = self.phrase.as_ref().map_or(0, |phrase| {
            if contains_phrase(&heading, phrase) {
                60
            } else if contains_phrase(&body, phrase) {
                30
            } else {
                0
            }
        });
        let matches: usize = self
            .terms
            .iter()
            .map(|term| {
                4 * usize::from(contains_phrase(&heading, term))
                    + 2 * usize::from(contains_phrase(&body, term))
            })
            .sum();
        let metric = if matches == 0 {
            0
        } else if self.terms.iter().any(|word| word == "latency")
            && contains_phrase(&body, "latency")
            && ["p95", "p99", "percentile", "milliseconds", "ms"]
                .iter()
                .any(|word| contains_phrase(&body, word))
            && hit.body.bytes().any(|byte| byte.is_ascii_digit())
        {
            16
        } else if self.terms.iter().any(|word| word == "throughput")
            && contains_phrase(&body, "per second")
            && hit.body.bytes().any(|byte| byte.is_ascii_digit())
        {
            12
        } else {
            0
        };
        phrase + matches + metric
    }

    fn matched_terms<'a>(&'a self, hit: &RankedChunk) -> Vec<&'a str> {
        let text = normalized_words(&format!("{} {}", hit.heading, hit.body));
        self.terms
            .iter()
            .map(String::as_str)
            .filter(|term| contains_phrase(&text, term))
            .collect()
    }
}

pub(crate) fn eligible_question(question: &str, previous: Option<&str>) -> bool {
    fn personal(text: &str) -> bool {
        let text = text.to_lowercase();
        let words = text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>();
        let possessive = words.iter().enumerate().any(|(index, word)| {
            matches!(*word, "my" | "our" | "your")
                && words.iter().skip(index + 1).take(3).any(|noun| {
                    matches!(
                        *noun,
                        "project"
                            | "resume"
                            | "résumé"
                            | "codebase"
                            | "repository"
                            | "implementation"
                            | "experience"
                    )
                })
        });
        possessive
            || [
                "my project",
                "our project",
                "your project",
                "my resume",
                "your resume",
                "my résumé",
                "your résumé",
                "my experience",
                "your experience",
                "my background",
                "your background",
                "tell me about yourself",
                "your skills",
                "my work",
                "your work",
                "our repository",
                "my repository",
                "this repository",
                "this repo",
                "our code",
                "this codebase",
                "this project",
                "job description",
                "this role",
                "the role",
                "the position",
                "you built",
                "you implemented",
                "tell me about a time",
                "have you worked",
                "what did you use",
                "how did you",
                "why did you",
                "did you build",
                "did we implement",
                "where did you",
            ]
            .iter()
            .any(|cue| text.contains(cue))
    }
    personal(question) || contextual(question) && previous.is_some_and(personal)
}

pub(crate) fn contextual(text: &str) -> bool {
    let text = text.to_lowercase();
    let normalized = normalized_words(&text);
    if normalized
        .split_whitespace()
        .collect::<Vec<_>>()
        .windows(2)
        .any(|pair| {
            pair[0] == "project"
                && project_alias(&pair.join(" ")).is_some()
                && ![
                    "was", "were", "has", "had", "did", "uses", "does", "worked", "have", "used",
                ]
                .contains(&pair[1])
        })
    {
        return false;
    }
    [
        "and ",
        "why that ",
        "why did you do that",
        "how did you do that",
        "what were the tradeoffs",
        "why?",
        "how?",
    ]
    .iter()
    .any(|prefix| text.starts_with(prefix))
        || [
            " it ",
            " its ",
            " that decision",
            " that project",
            " the project",
            " this architecture",
        ]
        .iter()
        .any(|cue| text.contains(cue))
        || text.strip_prefix("what about ").is_some_and(|tail| {
            [
                "the latency",
                "the throughput",
                "the performance",
                "the tradeoffs",
                "the bottleneck",
                "that approach",
            ]
            .iter()
            .any(|phrase| tail.starts_with(phrase))
        })
}

fn has_name(text: &str, name: &str) -> bool {
    let name = normalized_words(name);
    !name.is_empty() && contains_phrase(&normalized_words(text), &name)
}

pub(super) fn contains_phrase(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(start, word)| {
        (start == 0 || haystack.as_bytes()[start - 1] == b' ')
            && haystack
                .as_bytes()
                .get(start + word.len())
                .is_none_or(|next| *next == b' ')
    })
}

pub(super) fn project_alias(metadata: &str) -> Option<&str> {
    let alias = metadata
        .strip_prefix("project ")
        .or_else(|| metadata.strip_prefix("repository "))?;
    let name = alias.split_whitespace().next()?;
    (!STOP_WORDS.contains(&name)
        && ![
            "management",
            "scheduling",
            "planning",
            "files",
            "overview",
            "notes",
            "description",
            "documentation",
            "details",
            "architecture",
            "setup",
            "status",
            "requirements",
            "design",
            "testing",
            "structure",
        ]
        .contains(&name))
    .then_some(name)
}

fn unqualified_definition(query: &str) -> bool {
    ["what is a ", "what is an "]
        .iter()
        .any(|head| query.starts_with(head))
        && !contains_phrase(query, "project")
}

fn specified_personal_project(query: &str) -> bool {
    let words = query.split_whitespace().collect::<Vec<_>>();
    words.windows(3).any(|words| {
        matches!(words[0], "my" | "our" | "your")
            && words[2] == "project"
            && !matches!(words[1], "current" | "recent" | "latest" | "own")
    })
}

fn named_document(
    query: &str,
    query_terms: &[String],
    hit: &RankedChunk,
    projects: &[String],
) -> bool {
    let title = search_title(&hit.title);
    let heading = normalized_words(&hit.heading);
    if !projects.is_empty() {
        let body = normalized_words(&hit.body);
        if projects.iter().any(|name| {
            [&title, &heading, &body]
                .into_iter()
                .any(|field| contains_phrase(field, name))
        }) {
            return true;
        }
    }
    if [&title, &heading].into_iter().any(|metadata| {
        project_alias(metadata).is_some_and(|alias| {
            [
                "project",
                "repository",
                "about",
                "previous question",
                "does",
                "did",
                "was",
                "is",
                "can",
                "would",
                "of",
                "by",
            ]
            .iter()
            .any(|cue| contains_phrase(query, &format!("{cue} {alias}")))
                || query_terms.len() == 1 && query_terms[0] == alias
        })
    }) {
        return true;
    }
    // An explicit project name in the question can also be backed by a resume
    // or another filename. Require the phrase in the evidence, not a lone term.
    let words: Vec<_> = query.split_whitespace().collect();
    words
        .windows(2)
        .filter(|pair| pair[0] == "project")
        .any(|pair| {
            let phrase = pair.join(" ");
            project_alias(&phrase).is_some()
                && (title == pair[1]
                    || heading == pair[1]
                    || [&title, &heading, &normalized_words(&hit.body)]
                        .into_iter()
                        .any(|field| contains_phrase(field, &phrase)))
        })
}

impl Knowledge {
    pub(crate) async fn log_configuration(&self, session: Uuid) {
        let permit = self.permit();
        let result = self
            .db(|db| {
                let selected = store::selection(db)?.unwrap_or_default();
                let mut report = selection_report(&selected);
                (report.indexed_documents, report.indexed_chunks) = availability(
                    db,
                    &serde_json::to_string(&selected.collection_ids)?,
                    &Filter::default(),
                )?;
                Ok(report)
            })
            .await;
        match result {
            Ok(report) => {
                tracing::info!(session_id = %session, selected_collection_count = report.selection_count,
                indexed_document_count = report.indexed_documents, indexed_chunk_count = report.indexed_chunks,
                excerpt_permission = report.share_context && !permit.is_cancelled(),
                embedding_permission = report.embedding_permission && !permit.is_cancelled(),
                "Technical knowledge configuration")
            }
            Err(error) => {
                tracing::warn!(session_id = %session, category = error_category(&error), "Technical knowledge configuration unavailable")
            }
        }
    }

    pub(crate) async fn generation_grounding(
        &self,
        question: &str,
        previous: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Grounding> {
        let session = self
            .db(|db| {
                let Some(selected) = store::selection(db)? else {
                    return Ok(Err(RetrievalReport {
                        outcome: "disabled_by_configuration",
                        reason: "sharing_not_configured",
                        ..RetrievalReport::default()
                    }));
                };
                let mut report = selection_report(&selected);
                if selected.collection_ids.is_empty() {
                    report.outcome = "no_selected_collections";
                    report.reason = "no_available_collection_selected";
                } else if !selected.share_context {
                    (report.indexed_documents, report.indexed_chunks) = availability(
                        db,
                        &serde_json::to_string(&selected.collection_ids)?,
                        &Filter::default(),
                    )?;
                    report.outcome = "context_excluded_by_permissions";
                    report.reason = "excerpt_transmission_off";
                } else {
                    return Ok(Ok(selected));
                }
                Ok(Err(report))
            })
            .await?;
        let selected = match session {
            Ok(selected) => selected,
            Err(report) => {
                return Ok(Grounding {
                    report,
                    ..Grounding::default()
                })
            }
        };
        self.search_with_policy(
            RetrievalQuery::new(question, previous),
            selected,
            Filter::default(),
            cancel,
            Some(eligible_question(question, previous)),
            async |model, query, cancel| self.embed_query(model, query, cancel).await,
        )
        .await
    }

    pub(super) async fn search(
        &self,
        query: String,
        selected: Selection,
        filter: Filter,
        cancel: &CancellationToken,
    ) -> Result<Grounding> {
        self.search_using(
            query,
            selected,
            filter,
            cancel,
            async |model, query, cancel| self.embed_query(model, query, cancel).await,
        )
        .await
    }

    pub(super) async fn search_using(
        &self,
        query: String,
        selected: Selection,
        filter: Filter,
        cancel: &CancellationToken,
        embed_query: impl AsyncFnOnce(&str, &str, &CancellationToken) -> Result<Vec<u8>>,
    ) -> Result<Grounding> {
        self.search_with_policy(
            RetrievalQuery::new(&query, None),
            selected,
            filter,
            cancel,
            None,
            embed_query,
        )
        .await
    }

    async fn search_with_policy(
        &self,
        query: RetrievalQuery,
        mut selected: Selection,
        filter: Filter,
        cancel: &CancellationToken,
        answer_personal: Option<bool>,
        embed_query: impl AsyncFnOnce(&str, &str, &CancellationToken) -> Result<Vec<u8>>,
    ) -> Result<Grounding> {
        let started = Instant::now();
        require_active(cancel)?;
        let RetrievalQuery {
            asked,
            resolved: query,
            previous,
        } = query;
        let detailed = detailed_retrieval();
        ensure!(
            !query.trim().is_empty() && query.len() <= 12_000,
            "Enter a search query under 12,000 bytes."
        );
        ensure!(
            !looks_sensitive(&query),
            "Search query appears to contain credentials."
        );
        selected.normalize();
        if selected.collection_ids.is_empty() {
            return Ok(Grounding::default());
        }
        let ids = serde_json::to_string(&selected.collection_ids)?;
        let model = embeddings::model();
        let filters = filter.clone();
        let keyword_ids = ids.clone();
        let model_check = model.clone();
        let text = query.clone();
        let asked_in_db = asked.clone();
        let named_in_question = normalized_words(&asked);
        let general_definition =
            answer_personal == Some(false) && unqualified_definition(&named_in_question);
        let use_semantic = selected.semantic;
        let active = cancel.clone();
        let trace = tracing::Span::current();
        let mut report = selection_report(&selected);
        let (mut keyword, (mut facts, projects), resolved, can_embed, keyword_ms, counts, filtered) = self.db(move |db| {
            let _trace = trace.enter();
            require_active(&active)?;
            let snapshot = db.transaction()?;
            let db = &snapshot;
            let start = Instant::now();
            let counts = availability(db, &keyword_ids, &filters)?;
            let resolved = if general_definition {
                entities::Resolution::default()
            } else {
                entities::resolve(db, &asked_in_db, previous.as_deref(), &keyword_ids, &filters, detailed)?
            };
            let scoped_docs = resolved.docs();
            let (keyword, filtered) = if scoped_docs.is_empty() {
                keyword(db, &text, &keyword_ids, &filters)?
            } else {
                let identity = resolved.aliases.iter().flat_map(|name| terms(name)).collect();
                let focus = EvidenceFocus::new(&asked_in_db, &identity);
                (scoped_keyword(db, &focus, &scoped_docs, &resolved, &active)?, 0)
            };
            let facts = if filters.kind.is_none() && filters.document_id.is_none() {
                relevant_facts(db, &text, &keyword_ids, &resolved)?
            } else { (Vec::new(), Vec::new()) };
            let can_embed = use_semantic && db.query_row("SELECT EXISTS(SELECT 1 FROM embeddings e
                JOIN chunks c ON c.id=e.chunk_id JOIN documents d ON d.id=c.document_id
                WHERE e.model=?1 AND EXISTS (SELECT 1 FROM collection_documents cd
                    WHERE cd.document_id=d.id AND cd.collection_id IN (SELECT value FROM json_each(?2)))
                    AND (?3 IS NULL OR d.kind=?3) AND (?4 IS NULL OR d.id=?4))",
                params![model_check,keyword_ids,filters.kind,filters.document_id], |r| r.get::<_,bool>(0))?;
            Ok((keyword, facts, resolved, can_embed, ms(start), counts, filtered))
        }).await?;
        report.resolved_entities = resolved
            .entities
            .iter()
            .map(|entity| entity.name.clone())
            .collect();
        (report.indexed_documents, report.indexed_chunks) = counts;
        report.filtered_results = filtered;
        report.keyword_candidates = keyword.len();
        let normalized = normalized_words(&query);
        let query_terms = terms(&query);
        let current_terms = terms(&asked);
        let current_projects = projects
            .iter()
            .filter(|name| has_name(&asked, name))
            .cloned()
            .collect::<Vec<_>>();
        let has_scope = !resolved.entities.is_empty();
        let unknown_personal = !has_scope && specified_personal_project(&named_in_question);
        let deny_fallback = answer_personal.is_some() && (resolved.ambiguous || unknown_personal);
        let current_docs = keyword
            .iter()
            .filter(|hit| {
                !has_scope
                    && !deny_fallback
                    && !general_definition
                    && named_document(&named_in_question, &current_terms, hit, &current_projects)
            })
            .map(|hit| hit.document_id)
            .collect::<HashSet<_>>();
        let inherited = !has_scope
            && !deny_fallback
            && current_docs.is_empty()
            && current_projects.is_empty()
            && asked != query;
        let named_docs = if has_scope {
            resolved.docs()
        } else if inherited {
            keyword
                .iter()
                .filter(|hit| {
                    !general_definition && named_document(&normalized, &query_terms, hit, &projects)
                })
                .map(|hit| hit.document_id)
                .collect::<HashSet<_>>()
        } else {
            current_docs
        };
        let projects = if inherited {
            projects
        } else {
            current_projects
        };
        let mut entity_terms: HashSet<String> = projects
            .iter()
            .chain(&resolved.aliases)
            .flat_map(|name| terms(name))
            .collect();
        for hit in keyword
            .iter()
            .filter(|hit| named_docs.contains(&hit.document_id))
        {
            let title = search_title(&hit.title);
            let heading = normalized_words(&hit.heading);
            entity_terms.extend(
                [&title, &heading]
                    .into_iter()
                    .filter_map(|name| project_alias(name))
                    .map(str::to_owned),
            );
        }
        let focus = EvidenceFocus::new(&asked, &entity_terms);
        if detailed {
            tracing::info!(original_query = %asked, resolved_query = %query,
                resolved_document_ids = ?named_docs, resolved_project_names = ?projects,
                resolved_entities = ?report.resolved_entities, inherited_entity_scope = resolved.inherited,
                matched_aliases = ?resolved.aliases, ambiguous_alias = resolved.ambiguous,
                evidence_terms = ?focus.terms, "Technical retrieval query");
            for hit in &keyword {
                tracing::info!(document_id = hit.document_id, chunk_id = hit.id,
                    keyword_score = ?hit.keyword_score, "Technical retrieval keyword candidate");
            }
        }
        if !named_docs.is_empty() {
            let name_only = query_terms.len() == 1;
            keyword.sort_by_key(|hit| {
                let named = named_docs.contains(&hit.document_id);
                (!named, if named && name_only { hit.ordinal } else { 0 })
            });
        }
        let named = has_scope
            || !named_docs.is_empty()
            || !deny_fallback && !general_definition && !projects.is_empty();
        if answer_personal.is_some()
            && (deny_fallback || answer_personal == Some(false) || !named_docs.is_empty())
        {
            let before = keyword.len() + facts.len();
            keyword.retain(|hit| {
                let matches = named_docs.contains(&hit.document_id);
                if detailed && !matches {
                    let reason = if resolved.ambiguous {
                        "ambiguous_named_reference"
                    } else if unknown_personal {
                        "unknown_personal_project"
                    } else if named_docs.is_empty() {
                        "no_personal_or_named_reference"
                    } else {
                        "outside_named_scope"
                    };
                    tracing::info!(chunk_id = hit.id, document_id = hit.document_id, keyword_score = ?hit.keyword_score,
                        reason, "Technical retrieval candidate rejected");
                }
                matches
            });
            facts.retain(|item| {
                has_scope || {
                    !general_definition
                        && !deny_fallback
                        && has_name(if inherited { &query } else { &asked }, &item.source.title)
                }
            });
            report.relevance_rejected = before - keyword.len() - facts.len();
        }
        // A long document can fill the initial search pool with title matches.
        // Recover focus matches from the already-authorized document IDs only.
        if !has_scope
            && !named_docs.is_empty()
            && !focus.terms.is_empty()
            && report.keyword_candidates == RANK_POOL
        {
            let docs = serde_json::to_string(&named_docs)?;
            let query = quoted_terms(&focus.terms);
            let extra_ids = ids.clone();
            let extra = self
                .db(move |db| focused_keyword(db, &query, &docs, Some(&extra_ids)))
                .await?;
            let existing = keyword.iter().map(|hit| hit.id).collect::<HashSet<_>>();
            let before = keyword.len();
            keyword.extend(extra.into_iter().filter(|hit| !existing.contains(&hit.id)));
            report.keyword_candidates += keyword.len() - before;
        }
        let routing_reason = match answer_personal {
            _ if named => "named_reference_match",
            Some(_) if resolved.ambiguous => "ambiguous_named_reference",
            Some(_) if unknown_personal => "unknown_personal_project",
            Some(true) => "personal_question_context",
            Some(false) => "no_personal_or_named_reference",
            None => "local_search_preview",
        };
        report.reason = routing_reason;
        if answer_personal.is_some()
            && keyword.is_empty()
            && facts.is_empty()
            && (!can_embed || deny_fallback || answer_personal == Some(false))
        {
            report.outcome = if report.indexed_documents == 0 {
                "no_indexed_documents"
            } else if query_terms.is_empty() {
                "skipped_by_routing_policy"
            } else if report.relevance_rejected > 0 {
                "candidates_rejected_by_relevance"
            } else {
                "search_completed_no_candidates"
            };
            if report.indexed_documents == 0 {
                report.reason = "selected_collections_have_no_indexed_documents";
            } else if query_terms.is_empty() {
                report.reason = "no_search_terms";
            } else if report.relevance_rejected == 0 && !deny_fallback {
                report.reason = "no_hits_in_selected_scope";
            }
            return Ok(Grounding {
                report,
                mode: "keyword",
                duration_ms: ms(started),
                collection_count: selected.collection_ids.len(),
                ..Grounding::default()
            });
        }
        require_active(cancel)?;
        let semantic_started = Instant::now();
        let mut mode = "keyword";
        let semantic = if can_embed
            && !deny_fallback
            && (answer_personal != Some(false) || !named_docs.is_empty())
        {
            let vector = tokio::time::timeout(
                Duration::from_millis(650),
                embed_query(&model, &query, cancel),
            )
            .await;
            if let Ok(Ok(vector)) = vector {
                let check = cancel.clone();
                let threshold = selected.similarity;
                let result = self
                    .db(move |db| semantic(db, &ids, &filter, &model, &vector, threshold, &check))
                    .await;
                if let Ok((mut result, rejected)) = result {
                    mode = "hybrid";
                    report.semantic_candidates = result.len();
                    report.filtered_results += rejected;
                    if (has_scope || answer_personal.is_some()) && !named_docs.is_empty() {
                        let count = result.len();
                        result.retain(|hit| named_docs.contains(&hit.document_id));
                        report.relevance_rejected += count - result.len();
                    } else if answer_personal == Some(false) {
                        report.relevance_rejected += result.len();
                        result.clear();
                    }
                    result
                } else {
                    mode = "keyword_fallback";
                    report.failure_category = Some("semantic_search");
                    Vec::new()
                }
            } else {
                mode = "keyword_fallback";
                report.failure_category = Some(if vector.is_err() {
                    "embedding_timeout"
                } else {
                    "embedding_provider_or_cache"
                });
                Vec::new()
            }
        } else {
            Vec::new()
        };
        let semantic_ms = (mode != "keyword").then(|| ms(semantic_started));
        require_active(cancel)?;
        let rank_started = Instant::now();
        let mut ranked = fuse(keyword, semantic);
        let metric = Metric::requested(&asked);
        if !named_docs.is_empty() && !focus.terms.is_empty() {
            ranked.sort_by_cached_key(|hit| {
                let score = focus.score(hit);
                let measurement = metric.map_or(0, |metric| metric.strength(&hit.body));
                std::cmp::Reverse((named_docs.contains(&hit.document_id), measurement, score))
            });
        }
        if resolved.entities.len() > 1 {
            prioritize_scopes(&mut ranked, &resolved);
        }
        if detailed {
            for (position, hit) in ranked.iter().enumerate() {
                tracing::info!(rank = position + 1, chunk_id = hit.id, document_id = hit.document_id,
                    keyword_score = ?hit.keyword_score, semantic_score = ?hit.semantic_score,
                    fusion_score = hit.fusion_score, focus_score = focus.score(hit),
                    measurement_strength = metric.map(|metric| metric.strength(&hit.body)),
                    matched_terms = ?focus.matched_terms(hit), "Technical retrieval ranked chunk");
            }
        }
        report.ranked_results = ranked.len() + facts.len();
        let rank_ms = ms(rank_started);
        let ctx_started = Instant::now();
        let (evidence, context_tokens, budget_rejected) = context(
            ranked,
            facts,
            ContextOptions {
                top_k: selected.top_k,
                budget: selected.budget,
                for_provider: selected.share_context,
                named_docs: &named_docs,
                detailed,
                metric,
            },
        );
        report.budget_rejected = budget_rejected;
        report.selected_chunks = evidence.iter().filter(|item| item.state.is_none()).count();
        report.context_tokens = context_tokens;
        report.source_count = evidence.len();
        report.outcome = if !evidence.is_empty() {
            "context_selected"
        } else if budget_rejected > 0 {
            "context_excluded_by_budget"
        } else {
            "search_completed_no_candidates"
        };
        if budget_rejected > 0 && evidence.is_empty() {
            report.reason = "context_budget_too_small";
        } else if mode == "keyword_fallback" && evidence.is_empty() {
            report.reason = "semantic_failed_no_keyword_hits";
        }
        let duration_ms = ms(started);
        tracing::info!(
            keyword_ms,
            ?semantic_ms,
            rank_ms,
            context_ms = ms(ctx_started),
            context_tokens,
            sources = evidence.len(),
            mode,
            retrieval_ms = duration_ms,
            "Knowledge retrieval"
        );
        Ok(Grounding {
            evidence,
            context_tokens,
            mode,
            collection_count: selected.collection_ids.len(),
            duration_ms,
            report,
        })
    }
}

pub(super) fn conversation_query(question: &str, previous: Option<&str>) -> String {
    match previous.filter(|_| contextual(question)) {
        Some(prior) => format!("{question}\nPrevious question: {prior}"),
        None => question.to_owned(),
    }
}

fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1_000.0
}

fn selection_report(selection: &Selection) -> RetrievalReport {
    let share = selection.share_context && !selection.collection_ids.is_empty();
    RetrievalReport {
        selection_count: selection.collection_ids.len(),
        share_context: share,
        embedding_permission: share && selection.semantic,
        ..RetrievalReport::default()
    }
}

pub(crate) fn error_category(error: &anyhow::Error) -> &'static str {
    if error.downcast_ref::<rusqlite::Error>().is_some() {
        "sqlite"
    } else if error.downcast_ref::<std::io::Error>().is_some() {
        "io"
    } else if error.downcast_ref::<serde_json::Error>().is_some() {
        "configuration"
    } else {
        "invalid_or_cancelled_search"
    }
}

fn availability(db: &Connection, ids: &str, filter: &Filter) -> Result<(usize, usize)> {
    Ok(db.query_row(
        "SELECT count(DISTINCT d.id),count(c.id) FROM documents d
        JOIN chunks c ON c.document_id=d.id WHERE d.index_status='indexed'
        AND EXISTS (SELECT 1 FROM collection_documents cd WHERE cd.document_id=d.id
            AND cd.collection_id IN (SELECT value FROM json_each(?1)))
        AND (?2 IS NULL OR d.kind=?2) AND (?3 IS NULL OR d.id=?3)",
        params![ids, filter.kind, filter.document_id],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn keyword(
    db: &Connection,
    query: &str,
    ids: &str,
    filter: &Filter,
) -> Result<(Vec<RankedChunk>, usize)> {
    let query = fts_query(query);
    if query.is_empty() {
        return Ok((Vec::new(), 0));
    }
    let outside: usize = db.query_row(
        "SELECT count(*) FROM chunks_fts
        JOIN chunks c ON c.id=chunks_fts.rowid JOIN documents d ON d.id=c.document_id
        WHERE chunks_fts MATCH ?1 AND NOT (d.index_status='indexed'
            AND EXISTS (SELECT 1 FROM collection_documents cd WHERE cd.document_id=d.id
                AND cd.collection_id IN (SELECT value FROM json_each(?2)))
            AND (?3 IS NULL OR d.kind=?3) AND (?4 IS NULL OR d.id=?4))",
        params![query, ids, filter.kind, filter.document_id],
        |r| r.get(0),
    )?;
    let mut stmt = db.prepare("SELECT c.id,d.id,d.title,d.kind,c.heading,s.locator,c.body,c.content_hash,d.repo_root IS NOT NULL,c.ordinal,
        bm25(chunks_fts,1.0,2.0,4.0) AS score,d.content_hash
        FROM chunks_fts JOIN chunks c ON c.id=chunks_fts.rowid JOIN documents d ON d.id=c.document_id
        JOIN source_references s ON s.chunk_id=c.id
        WHERE chunks_fts MATCH ?1 AND d.index_status='indexed' AND EXISTS (SELECT 1 FROM collection_documents cd
            WHERE cd.document_id=d.id AND cd.collection_id IN (SELECT value FROM json_each(?2)))
            AND (?3 IS NULL OR d.kind=?3) AND (?4 IS NULL OR d.id=?4)
        ORDER BY score,c.id LIMIT ?5")?;
    let rows = stmt
        .query_map(
            params![query, ids, filter.kind, filter.document_id, RANK_POOL],
            read_chunk,
        )?
        .collect::<rusqlite::Result<_>>()?;
    Ok((rows, outside))
}

fn focused_keyword(
    db: &Connection,
    query: &str,
    docs: &str,
    collections: Option<&str>,
) -> Result<Vec<RankedChunk>> {
    let mut stmt = db.prepare("SELECT c.id,d.id,d.title,d.kind,c.heading,s.locator,c.body,c.content_hash,d.repo_root IS NOT NULL,c.ordinal,
        bm25(chunks_fts,1.0,2.0,4.0) AS score,d.content_hash
        FROM chunks_fts JOIN chunks c ON c.id=chunks_fts.rowid JOIN documents d ON d.id=c.document_id
        JOIN source_references s ON s.chunk_id=c.id
        WHERE chunks_fts MATCH ?1 AND c.document_id IN (SELECT value FROM json_each(?2))
        AND d.index_status='indexed' AND (?3 IS NULL OR EXISTS(SELECT 1 FROM collection_documents cd
            WHERE cd.document_id=d.id AND cd.collection_id IN (SELECT value FROM json_each(?3))))
        ORDER BY score,c.id LIMIT ?4")?;
    let hits = stmt
        .query_map(params![query, docs, collections, RANK_POOL], read_chunk)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(hits)
}

fn scoped_keyword(
    db: &Connection,
    focus: &EvidenceFocus,
    docs: &HashSet<i64>,
    resolved: &entities::Resolution,
    cancel: &CancellationToken,
) -> Result<Vec<RankedChunk>> {
    let query = quoted_terms(&focus.terms);
    let groups: Vec<_> = if resolved.entities.len() > 1 {
        resolved
            .entities
            .iter()
            .map(|entity| &entity.docs)
            .collect()
    } else {
        vec![docs]
    };
    let mut keyword = Vec::new();
    let mut seen = HashSet::new();
    let mut overview = db.prepare_cached("SELECT c.id,d.id,d.title,d.kind,c.heading,s.locator,c.body,c.content_hash,d.repo_root IS NOT NULL,c.ordinal,NULL,d.content_hash
        FROM chunks c JOIN documents d ON d.id=c.document_id JOIN source_references s ON s.chunk_id=c.id
        WHERE c.document_id IN (SELECT value FROM json_each(?1)) AND substr(c.body,1,4) <> ('---'||char(10))
        ORDER BY c.ordinal,c.id LIMIT ?2")?;
    for group in groups {
        require_active(cancel)?;
        let ids = serde_json::to_string(group)?;
        let hits = if query.is_empty() {
            Vec::new()
        } else {
            focused_keyword(db, &query, &ids, None)?
        };
        keyword.extend(hits.into_iter().filter(|hit| seen.insert(hit.id)));
        // Keep a small overview available when the requested fact has no lexical hits.
        let entries = overview.query_map(
            params![ids, if query.is_empty() { RANK_POOL } else { 4 }],
            read_chunk,
        )?;
        for hit in entries {
            let hit = hit?;
            if seen.insert(hit.id) {
                keyword.push(hit);
            }
        }
    }
    Ok(keyword)
}

fn prioritize_scopes(ranked: &mut [RankedChunk], resolution: &entities::Resolution) {
    let mut coverage = HashSet::new();
    let mut promote = Vec::new();
    for entity in &resolution.entities {
        if entity.docs.is_disjoint(&coverage) {
            if let Some(index) = ranked
                .iter()
                .position(|hit| entity.docs.contains(&hit.document_id))
            {
                coverage.insert(ranked[index].document_id);
                promote.push(index);
            }
        }
    }
    let mut position = 0;
    ranked.sort_by_cached_key(|_| {
        let priority = promote.iter().position(|candidate| *candidate == position);
        position += 1;
        priority.unwrap_or(usize::MAX)
    });
}

fn semantic(
    db: &Connection,
    ids: &str,
    filter: &Filter,
    model: &str,
    vector: &[u8],
    threshold: f32,
    cancel: &CancellationToken,
) -> Result<(Vec<RankedChunk>, usize)> {
    let query = embeddings::decode_query(vector)?;
    let mut stmt = db.prepare(
        "SELECT c.id,v.vector FROM embeddings e JOIN embedding_cache v
        ON v.model=e.model AND v.content_hash=e.content_hash
        JOIN chunks c ON c.id=e.chunk_id JOIN documents d ON d.id=c.document_id
        WHERE e.model=?1 AND d.index_status='indexed' AND EXISTS (SELECT 1 FROM collection_documents cd
            WHERE cd.document_id=d.id AND cd.collection_id IN (SELECT value FROM json_each(?2)))
            AND (?3 IS NULL OR d.kind=?3) AND (?4 IS NULL OR d.id=?4)
        ORDER BY c.id LIMIT ?5",
    )?;
    let mut rows = stmt.query(params![
        model,
        ids,
        filter.kind,
        filter.document_id,
        SEMANTIC_LIMIT
    ])?;
    let mut scores = Vec::new();
    let mut rejected = 0;
    while let Some(row) = rows.next()? {
        require_active(cancel)?;
        let bytes = row.get_ref(1)?.as_blob()?;
        if let Some(score) = embeddings::cosine(&query, bytes).filter(|score| *score >= threshold) {
            scores.push((row.get::<_, i64>(0)?, score));
        } else {
            rejected += 1;
        }
    }
    scores.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut fetch = db.prepare("SELECT c.id,d.id,d.title,d.kind,c.heading,s.locator,c.body,c.content_hash,d.repo_root IS NOT NULL,c.ordinal,NULL,d.content_hash
        FROM chunks c JOIN documents d ON d.id=c.document_id JOIN source_references s ON s.chunk_id=c.id WHERE c.id=?1")?;
    let hits = scores
        .into_iter()
        .take(RANK_POOL)
        .map(|(id, score)| {
            let mut hit = fetch.query_row([id], read_chunk)?;
            hit.semantic_score = Some(score);
            Ok(hit)
        })
        .collect::<Result<_>>()?;
    Ok((hits, rejected))
}

fn fuse(keyword: Vec<RankedChunk>, semantic: Vec<RankedChunk>) -> Vec<RankedChunk> {
    let mut scores = HashMap::<i64, (RankedChunk, f64)>::new();
    for ranks in [keyword, semantic] {
        for (rank, hit) in ranks.into_iter().enumerate() {
            let semantic = hit.semantic_score;
            let (chunk, score) = scores.entry(hit.id).or_insert((hit, 0.0));
            if semantic.is_some() {
                chunk.semantic_score = semantic;
            }
            *score += 1.0 / (60.0 + rank as f64 + 1.0);
        }
    }
    let mut items = scores.into_values().collect::<Vec<_>>();
    items.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.id.cmp(&b.0.id)));
    items
        .into_iter()
        .map(|(mut hit, score)| {
            hit.fusion_score = score;
            hit
        })
        .collect()
}

fn relevant_facts(
    db: &Connection,
    query: &str,
    ids: &str,
    resolved: &entities::Resolution,
) -> Result<(Vec<Evidence>, Vec<String>)> {
    let mut stmt = db.prepare(
        "SELECT id,name,description FROM projects
        WHERE collection_id IN (SELECT value FROM json_each(?1)) ORDER BY id LIMIT 100",
    )?;
    let projects = stmt
        .query_map([ids], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let selected_projects = resolved.projects();
    let has_scope = !resolved.entities.is_empty();
    let names = projects
        .iter()
        .filter(|(id, _, _)| selected_projects.contains(id))
        .map(|(_, name, _)| normalized_words(name))
        .collect::<Vec<_>>();
    let sole_project = !has_scope && projects.len() == 1 && eligible_question(query, None);
    let tokens = terms(query);
    let mut related = Vec::new();
    for (id, name, description) in projects {
        let named = selected_projects.contains(&id);
        if has_scope && !named {
            continue;
        }
        if (named || sole_project) && !description.trim().is_empty() {
            related.push((
                0,
                Evidence {
                    source: Attribution {
                        id: String::new(),
                        document_id: None,
                        chunk_id: None,
                        title: name.clone(),
                        locator: "Project description".into(),
                        kind: "project".into(),
                    },
                    text: description,
                    state: Some(FactState {
                        category: "description".into(),
                        status: "unverified".into(),
                        verified: false,
                        conflict: false,
                    }),
                },
            ));
        }
        for fact in store::facts(db, Some(id))? {
            let text = format!("{}: {}", fact.label, fact.value);
            let match_text = format!("{text} {}", fact.category).to_lowercase();
            let overlap = tokens
                .iter()
                .filter(|term| match_text.contains(term.as_str()))
                .count();
            if !named && !sole_project && overlap == 0 {
                continue;
            }
            let document_id = if let Some(doc) = fact.document_id {
                db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM collection_documents WHERE document_id=?1
                    AND collection_id IN (SELECT value FROM json_each(?2)))",
                    params![doc, ids],
                    |r| r.get::<_, bool>(0),
                )?
                .then_some(doc)
            } else {
                None
            };
            related.push((
                overlap + 1,
                Evidence {
                    source: Attribution {
                        id: String::new(),
                        document_id,
                        chunk_id: None,
                        title: name.clone(),
                        locator: if document_id.is_some() && !fact.locator.is_empty() {
                            fact.locator
                        } else {
                            "Project fact".into()
                        },
                        kind: "project_fact".into(),
                    },
                    text,
                    state: Some(FactState {
                        category: fact.category,
                        status: fact.status,
                        verified: fact.verified && !fact.conflict,
                        conflict: fact.conflict,
                    }),
                },
            ));
        }
    }
    related.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
    Ok((related.into_iter().map(|(_, fact)| fact).collect(), names))
}

struct ContextOptions<'a> {
    top_k: usize,
    budget: usize,
    for_provider: bool,
    named_docs: &'a HashSet<i64>,
    detailed: bool,
    metric: Option<Metric>,
}

fn context(
    ranks: Vec<RankedChunk>,
    facts: Vec<Evidence>,
    options: ContextOptions<'_>,
) -> (Vec<Evidence>, usize, usize) {
    let ContextOptions {
        top_k,
        budget,
        for_provider,
        named_docs,
        detailed,
        metric,
    } = options;
    let mut seen = HashSet::new();
    let mut per_doc = HashMap::<i64, usize>::new();
    let mut result = Vec::new();
    // Allocate a share to project facts, leaving room for documentary evidence.
    let facts = facts.into_iter().take(if ranks.is_empty() {
        top_k
    } else {
        top_k.div_ceil(2)
    });
    let chunks = ranks
        .into_iter()
        .filter(|hit| {
            let count = per_doc.entry(hit.document_id).or_default();
            let limit =
                if named_docs.contains(&hit.document_id) && !hit.repository && hit.kind != "code" {
                    top_k
                } else {
                    2
                };
            let rejected = if *count >= limit {
                Some("per_document_limit")
            } else if !seen.insert(hit.hash.clone()) {
                Some("duplicate_chunk")
            } else {
                None
            };
            if let Some(reason) = rejected {
                if detailed {
                    tracing::info!(
                        chunk_id = hit.id,
                        document_id = hit.document_id,
                        limit,
                        reason,
                        "Technical retrieval context candidate rejected"
                    );
                }
                return false;
            }
            *count += 1;
            true
        })
        .filter_map(|hit| {
            let restricted = for_provider && (hit.repository || hit.kind == "code");
            let (text, excerpt_policy, omitted) = if restricted {
                let measurement = metric.filter(|_| hit.kind != "code" && named_docs.contains(&hit.document_id))
                    .and_then(|metric| metric.excerpt(&hit.body));
                if let Some(sentence) = measurement {
                    // Export only the requested sentence. Keep the existing absolute cap and
                    // preserve an omission even when it is the entire substantive section.
                    if sentence.len() > 900 || sentence.len() == hit.body.len() {
                        if detailed {
                            tracing::info!(chunk_id = hit.id, document_id = hit.document_id,
                                sentence_bytes = sentence.len(), source_bytes = hit.body.len(),
                                reason = "complete_measurement_exceeds_repository_excerpt_scope",
                                "Technical retrieval context candidate rejected");
                        }
                        return None;
                    }
                    (sentence.to_owned(), "repository_measurement_sentence", hit.body.len() - sentence.len())
                } else {
                    let end = hit.body.floor_char_boundary((hit.body.len() * 2 / 3).min(900));
                    (format!("{} …", &hit.body[..end]), "repository_prefix", hit.body.len() - end)
                }
            } else if hit.heading.is_empty() {
                (hit.body.clone(), "full_chunk", 0)
            } else {
                (format!("{}\n{}", hit.heading, hit.body), "full_chunk_with_heading", 0)
            };
            if detailed {
                tracing::info!(document_id = hit.document_id, chunk_id = hit.id,
                    document_sha256 = %hit.document_hash, indexed_chunk_sha256 = %hit.hash,
                    retrieved_body_bytes = hit.body.len(), retrieved_body_sha256 = %content_hash(hit.body.as_bytes()),
                    retrieved_heading_bytes = hit.heading.len(),
                    retrieved_chunk_sha256 = %content_hash(format!("{}\n{}", hit.heading, hit.body).as_bytes()),
                    excerpt_bytes = text.len(), excerpt_sha256 = %content_hash(text.as_bytes()),
                    omitted_body_bytes = omitted, excerpt_policy, "Technical evidence extracted");
            }
            Some(Evidence {
                source: Attribution {
                    id: String::new(),
                    document_id: Some(hit.document_id),
                    chunk_id: Some(hit.id),
                    title: hit.title,
                    locator: hit.locator,
                    kind: hit.kind,
                },
                text,
                state: None,
            })
        });
    let mut used = 0;
    let mut rejected = 0;
    for mut item in facts.chain(chunks) {
        if result.len() == top_k {
            break;
        }
        item.source.id = format!("S{}", result.len() + 1);
        let before_bytes = item.text.len();
        let before_hash = detailed.then(|| content_hash(item.text.as_bytes()));
        // Conservative byte-based estimate, including JSON field names and escaped text.
        let estimate = |evidence: &Evidence| {
            serde_json::to_vec(evidence)
                .map_or(usize::MAX, |serialized| serialized.len().div_ceil(2) + 8)
        };
        let mut cost = estimate(&item);
        let remaining = budget.saturating_sub(used);
        let mut budget_policy = "unchanged";
        if remaining < cost && item.state.is_none() {
            if let Some(sentence) = metric.and_then(|metric| metric.excerpt(&item.text)) {
                item.text = sentence.to_owned();
                cost = estimate(&item);
                budget_policy = "complete_measurement_sentence";
            } else {
                while remaining < cost && item.text.len() > 100 {
                    let end = item.text.floor_char_boundary(item.text.len() / 2);
                    item.text.truncate(end);
                    item.text.push_str(" …");
                    cost = estimate(&item);
                    budget_policy = "shortened_prefix";
                }
            }
        }
        if budget.saturating_sub(used) < cost {
            rejected += 1;
            if detailed {
                tracing::info!(source = ?item.source, context_tokens_estimate = cost, remaining,
                    before_bytes, before_sha256 = ?before_hash, after_bytes = item.text.len(),
                    after_sha256 = %content_hash(item.text.as_bytes()), budget_policy,
                    "Technical retrieval context budget rejected source");
            }
            continue;
        }
        used += cost;
        if detailed {
            tracing::info!(source = ?item.source, context_tokens_estimate = cost, used,
                before_bytes, before_sha256 = ?before_hash, after_bytes = item.text.len(),
                after_sha256 = %content_hash(item.text.as_bytes()), omitted_excerpt_bytes = before_bytes.saturating_sub(item.text.len()), budget_policy,
                "Technical retrieval selected source");
        }
        result.push(item);
    }
    (result, used, rejected)
}

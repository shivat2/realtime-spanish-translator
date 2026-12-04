use super::{
    ingest::looks_sensitive,
    retrieve::{contains_phrase, normalized_words, search_title, Filter},
};
use anyhow::Result;
use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Default, Debug, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Metadata {
    document_id: String,
    project_name: String,
    project_aliases: Vec<String>,
    company_name: String,
    company_aliases: Vec<String>,
    title: String,
    heading: String,
}

impl Metadata {
    pub(super) fn from_chunks(
        kind: &str,
        bodies: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Self {
        if kind != "markdown" {
            return Self::default();
        }
        let head = bodies
            .into_iter()
            .take(8)
            .map(|body| body.as_ref().to_owned())
            .collect::<Vec<_>>()
            .join("\n");
        let mut metadata = Self::default();
        let mut content = head.trim_start_matches('\u{feff}').lines();
        if content.clone().next().map(str::trim_end) == Some("---") {
            content.next();
            let mut header = Vec::new();
            let mut closed = false;
            for line in content.by_ref().take(128) {
                if matches!(line.trim_end(), "---" | "...") {
                    closed = true;
                    break;
                }
                header.push(line);
            }
            if closed {
                metadata.read_header(&header);
            }
        }
        let mut fence = None;
        for line in content {
            let marker = ["```", "~~~"]
                .into_iter()
                .find(|marker| line.trim_start().starts_with(marker));
            match (fence, marker) {
                (None, Some(marker)) => fence = Some(marker),
                (Some(open), Some(marker)) if open == marker => fence = None,
                (None, None) => {
                    if let Some(heading) = line.strip_prefix("# ").and_then(clean) {
                        metadata.heading = heading;
                        break;
                    }
                }
                _ => {}
            }
        }
        metadata
    }

    // Read only the top-level identity fields, with scalar, block list and flow
    // list values. The remaining front matter stays ordinary source text.
    fn read_header(&mut self, header: &[&str]) {
        let mut lines = header.iter().copied().peekable();
        while let Some(line) = lines.next() {
            if line.starts_with(char::is_whitespace) {
                continue;
            }
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase().replace('-', "_");
            match key.as_str() {
                "document_id" | "id" => self.document_id = clean(value).unwrap_or_default(),
                "project_name" | "project" => self.project_name = clean(value).unwrap_or_default(),
                "company_name" | "company" => self.company_name = clean(value).unwrap_or_default(),
                "title" | "document_title" => self.title = clean(value).unwrap_or_default(),
                "project_aliases" | "aliases" | "company_aliases" => {
                    let target = if key == "company_aliases" {
                        &mut self.company_aliases
                    } else {
                        &mut self.project_aliases
                    };
                    let value = value.trim();
                    if value.is_empty() || value.starts_with('#') {
                        while let Some(item) = lines
                            .peek()
                            .and_then(|line| line.trim_start().strip_prefix("- "))
                        {
                            target.extend(clean(item));
                            lines.next();
                        }
                    } else {
                        target.extend(list(value));
                    }
                    target.truncate(32);
                }
                _ => {}
            }
        }
    }
}

fn list(value: &str) -> Vec<String> {
    let Some(value) = value.strip_prefix('[') else {
        return clean(value).into_iter().collect();
    };
    let (mut start, mut quote, mut escaped) = (0, None, false);
    let mut result = Vec::new();
    for (i, ch) in value.char_indices() {
        if escaped {
            escaped = false;
        } else if quote == Some(ch) {
            quote = None;
        } else if quote == Some('"') && ch == '\\' {
            escaped = true;
        } else if quote.is_none() {
            match ch {
                '"' | '\'' if value[start..i].trim().is_empty() => quote = Some(ch),
                ',' | ']' => {
                    result.extend(clean(&value[start..i]));
                    if ch == ']' {
                        return result;
                    }
                    start = i + 1;
                }
                _ => {}
            }
        }
    }
    Vec::new()
}

fn clean(value: &str) -> Option<String> {
    let value = value.trim();
    let value = if value.starts_with('"') {
        // JSON quotes are compatible with the quoted strings used in front matter.
        let mut values = serde_json::Deserializer::from_str(value).into_iter::<String>();
        let text = values.next()?.ok()?;
        let tail = value.get(values.byte_offset()..)?.trim();
        if !tail.is_empty() && !tail.starts_with('#') {
            return None;
        }
        text
    } else if let Some(quoted) = value.strip_prefix('\'') {
        let end = quoted.rfind('\'')?;
        let tail = quoted[end + 1..].trim();
        if !tail.is_empty() && !tail.starts_with('#') {
            return None;
        }
        quoted[..end].replace("''", "'")
    } else {
        value
            .split_once(" #")
            .map_or(value, |(text, _)| text)
            .trim()
            .to_owned()
    };
    (!value.is_empty()
        && value.len() <= 180
        && !value.chars().any(char::is_control)
        && !matches!(value.as_str(), "null" | "~" | "|" | ">")
        && !value.starts_with(['[', '{', '&', '*', '!', '#'])
        && !looks_sensitive(&value))
    .then_some(value)
}

fn file_fallback(title: &str) -> String {
    let title = search_title(title);
    for suffix in [
        " rag knowledge base",
        " knowledge base",
        " rag",
        " technical reference",
        " documentation",
    ] {
        if let Some(stem) = title.strip_suffix(suffix) {
            return stem.to_owned();
        }
    }
    title
}

fn descriptive(name: &str) -> bool {
    !name.is_empty()
        && !matches!(
            name,
            "overview"
                | "introduction"
                | "readme"
                | "resume"
                | "cv"
                | "notes"
                | "summary"
                | "technical notes"
                | "job description"
                | "documentation"
                | "project overview"
        )
}

#[derive(Default, Debug)]
pub(super) struct Entity {
    pub name: String,
    pub docs: HashSet<i64>,
    pub projects: HashSet<i64>,
    aliases: BTreeMap<String, bool>,
}

#[derive(Default, Debug)]
pub(super) struct Resolution {
    pub entities: Vec<Entity>,
    pub aliases: HashSet<String>,
    pub ambiguous: bool,
    pub inherited: bool,
}

impl Resolution {
    pub fn docs(&self) -> HashSet<i64> {
        self.entities
            .iter()
            .flat_map(|entity| entity.docs.iter().copied())
            .collect()
    }

    pub fn projects(&self) -> HashSet<i64> {
        self.entities
            .iter()
            .flat_map(|entity| entity.projects.iter().copied())
            .collect()
    }
}

fn entity_key(kind: &str, name: &str) -> String {
    format!("{kind}:{}", normalized_words(name))
}

fn register(
    catalog: &mut BTreeMap<String, Entity>,
    kind: &str,
    name: &str,
    aliases: &[&str],
    doc: i64,
    declared: bool,
) {
    let key = entity_key(kind, name);
    let entry = catalog.entry(key).or_insert_with(|| Entity {
        name: name.to_owned(),
        ..Entity::default()
    });
    entry.docs.insert(doc);
    for alias in std::iter::once(name).chain(aliases.iter().copied()) {
        add_alias(entry, alias, declared);
    }
    if declared && kind == "project" {
        for name in std::iter::once(name).chain(aliases.iter().copied()) {
            let mut words = name.split_whitespace();
            let Some(acronym) = words.next().filter(|word| {
                (2..=8).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_uppercase())
            }) else {
                continue;
            };
            add_alias(entry, acronym, true);
            if let Some(noun) = words.next_back().filter(|word| {
                matches!(
                    word.to_ascii_lowercase().as_str(),
                    "model"
                        | "engine"
                        | "framework"
                        | "platform"
                        | "service"
                        | "system"
                        | "scheduler"
                        | "tool"
                )
            }) {
                add_alias(entry, &format!("{acronym} {noun}"), true);
            }
        }
    }
}

fn add_alias(entry: &mut Entity, alias: &str, declared: bool) {
    let alias = normalized_words(alias);
    if descriptive(&alias) {
        *entry.aliases.entry(alias).or_default() |= declared;
    }
}

pub(super) fn resolve(
    db: &Connection,
    question: &str,
    prior: Option<&str>,
    collections: &str,
    filter: &Filter,
    detailed: bool,
) -> Result<Resolution> {
    let mut catalog = BTreeMap::new();
    let mut docs = db.prepare_cached(
        "SELECT d.id,d.title,d.entity_metadata FROM documents d
        WHERE d.index_status='indexed' AND EXISTS (SELECT 1 FROM collection_documents cd
            WHERE cd.document_id=d.id AND cd.collection_id IN (SELECT value FROM json_each(?1)))
        AND (?2 IS NULL OR d.kind=?2) AND (?3 IS NULL OR d.id=?3) ORDER BY d.id",
    )?;
    let question = normalized_words(question);
    let prior = prior.map(normalized_words);
    let mut allowed = HashSet::new();
    for row in docs.query_map(params![collections, filter.kind, filter.document_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })? {
        let (doc, title, raw) = row?;
        allowed.insert(doc);
        let data: Metadata = serde_json::from_str(&raw)?;
        let file = file_fallback(&title);
        let name = [&data.project_name, &data.title, &data.heading, &file]
            .into_iter()
            .find(|value| descriptive(&normalized_words(value)));
        if let Some(name) =
            name.filter(|_| data.company_name.is_empty() || !data.project_name.is_empty())
        {
            let mut aliases = vec![data.document_id.as_str()];
            aliases.extend(data.project_aliases.iter().map(String::as_str));
            if data.project_name.is_empty() {
                aliases.extend([data.title.as_str(), data.heading.as_str(), file.as_str()]);
                aliases.extend(super::retrieve::project_alias(&file));
            }
            register(
                &mut catalog,
                "project",
                name,
                &aliases,
                doc,
                !data.project_name.is_empty()
                    || !data.project_aliases.is_empty()
                    || !data.title.is_empty(),
            );
        }
        if !data.company_name.is_empty() {
            let mut aliases = data
                .company_aliases
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>();
            if data.project_name.is_empty() {
                aliases.extend(data.project_aliases.iter().map(String::as_str));
                aliases.push(data.document_id.as_str());
            }
            register(
                &mut catalog,
                "company",
                &data.company_name,
                &aliases,
                doc,
                true,
            );
        }
        if detailed {
            tracing::info!(document_id = doc, metadata = ?data, filename_fallback = %file,
                "Technical knowledge registered document identities");
        }
    }
    if filter.kind.is_none() && filter.document_id.is_none() {
        let mut projects = db.prepare_cached("SELECT p.id,p.name,p.aliases,
            coalesce((SELECT json_group_array(DISTINCT pf.document_id) FROM project_facts pf
                WHERE pf.project_id=p.id AND pf.document_id IS NOT NULL),'[]')
            FROM projects p WHERE p.collection_id IN (SELECT value FROM json_each(?1)) ORDER BY p.id")?;
        for row in projects.query_map([collections], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })? {
            let (id, name, aliases, docs) = row?;
            let normalized = normalized_words(&name);
            let mut matching = catalog
                .iter()
                .filter(|(key, entry)| {
                    key.starts_with("project:") && entry.aliases.contains_key(&normalized)
                })
                .map(|(key, _)| key);
            let key = match (matching.next(), matching.next()) {
                (Some(key), None) => key.clone(),
                _ => entity_key("project", &name),
            };
            let entry = catalog.entry(key).or_insert_with(|| Entity {
                name,
                ..Entity::default()
            });
            entry.projects.insert(id);
            entry.aliases.insert(normalized, true);
            for alias in serde_json::from_str::<Vec<String>>(&aliases)? {
                add_alias(entry, &alias, true);
            }
            entry.docs.extend(
                serde_json::from_str::<Vec<i64>>(&docs)?
                    .into_iter()
                    .filter(|doc| allowed.contains(doc)),
            );
        }
    }
    let mut resolution = resolve_query(&catalog, &question, detailed);
    if resolution.entities.is_empty() && !resolution.ambiguous {
        if let Some(prior) = prior.as_deref() {
            resolution = resolve_query(&catalog, prior, detailed);
            resolution.inherited = true;
            if resolution.entities.len() > 1 {
                resolution.entities.clear();
                resolution.aliases.clear();
                resolution.ambiguous = true;
                if detailed {
                    tracing::info!("Technical knowledge follow-up has multiple prior entities");
                }
            }
        }
    }
    Ok(resolution)
}

fn resolve_query(catalog: &BTreeMap<String, Entity>, query: &str, detailed: bool) -> Resolution {
    let mut matches = Vec::new();
    for (key, entity) in catalog {
        for (alias, declared) in &entity.aliases {
            if alias.is_empty() || !contains_phrase(query, alias) {
                continue;
            }
            for (start, _) in query.match_indices(alias) {
                let end = start + alias.len();
                if (start != 0 && query.as_bytes()[start - 1] != b' ')
                    || (end < query.len() && query.as_bytes()[end] != b' ')
                {
                    continue;
                }
                if (*declared && alias.contains(' '))
                    || alias.starts_with("project ")
                    || alias.starts_with("repository ")
                    || short_reference(query, start, end)
                {
                    matches.push((start, end, key, alias));
                } else if detailed {
                    tracing::info!(%alias, entity = %entity.name, reason = "short_alias_without_named_context", "Technical knowledge rejected alias");
                }
            }
        }
    }
    // A full name disambiguates aliases contained in the same mention.
    matches.sort_unstable_by_key(|(start, end, key, _)| {
        (std::cmp::Reverse(end - start), *start, *end, *key)
    });
    let mut consumed = Vec::<(usize, usize)>::new();
    let mut accepted = BTreeMap::new();
    let mut resolution = Resolution::default();
    for (start, end, key, alias) in &matches {
        if consumed
            .iter()
            .any(|(left, right)| start < right && end > left)
        {
            continue;
        }
        consumed.push((*start, *end));
        if matches
            .iter()
            .any(|(left, right, other, _)| left == start && right == end && other != key)
        {
            resolution.ambiguous = true;
            if detailed {
                tracing::info!(%alias, "Technical knowledge ambiguous alias");
            }
            continue;
        }
        accepted.insert(*key, *start);
        resolution.aliases.insert((*alias).clone());
        if detailed {
            tracing::info!(%alias, entity = %catalog[*key].name, "Technical knowledge matched alias");
        }
    }
    let mut accepted = accepted.into_iter().collect::<Vec<_>>();
    accepted.sort_by_key(|(key, position)| (*position, *key));
    for (key, _) in accepted {
        let entry = &catalog[key];
        resolution.entities.push(Entity {
            name: entry.name.clone(),
            docs: entry.docs.clone(),
            projects: entry.projects.clone(),
            aliases: BTreeMap::new(),
        });
    }
    resolution
}

fn short_reference(query: &str, start: usize, end: usize) -> bool {
    let before = query[..start].split_whitespace().next_back().unwrap_or("");
    let after = query[end..].split_whitespace().next().unwrap_or("");
    if matches!(before, "a" | "an") {
        return false;
    }
    query.len() == end - start
        || matches!(after, "s" | "project" | "company" | "repository" | "model")
        || matches!(
            before,
            "about"
                | "compare"
                | "between"
                | "project"
                | "company"
                | "repository"
                | "of"
                | "for"
                | "by"
                | "did"
                | "does"
                | "was"
                | "versus"
                | "vs"
        )
        || matches!(after, "versus" | "vs")
        || before == "is" && after.is_empty()
        || (matches!(before, "and" | "or") || matches!(after, "and" | "or"))
            && ["compare", "between"]
                .iter()
                .any(|word| contains_phrase(query, word))
}

use anyhow::{Result, ensure};
use globset::{Glob, GlobSet, GlobSetBuilder};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::{
    Symbol,
    store::{self, Chunk},
};

const CANDIDATES: usize = 48;
const MAX_QUERY_BYTES: usize = 1_024;
const MAX_TERMS: usize = 24;
const MAX_DEFINITION_TERMS: usize = 8;
const MAX_PATH_FILTERS: usize = 16;
const OUTLINE_DEPTH: usize = 2;
pub const MAX_BUDGET: usize = 16_384;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    Keyword,
    Semantic,
    #[default]
    Hybrid,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum Tokenizer {
    #[default]
    O200k,
    Cl100k,
    Utf8Bytes,
}

impl Tokenizer {
    pub fn count(self, text: &str) -> usize {
        match self {
            Self::O200k => tiktoken_rs::o200k_base_singleton()
                .encode_ordinary(text)
                .len(),
            Self::Cl100k => tiktoken_rs::cl100k_base_singleton()
                .encode_ordinary(text)
                .len(),
            Self::Utf8Bytes => text.len(),
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Citation {
    pub path: String,
    pub first_line: usize,
    pub last_line: usize,
}

#[derive(Debug, Serialize)]
pub struct ContextPack {
    pub text: String,
    pub tokens: usize,
    pub budget: usize,
    pub tokenizer: Tokenizer,
    pub citations: Vec<Citation>,
}

/// Restricts results to repository-relative path prefixes or glob patterns.
/// A glob without a slash matches at any depth, like an ignore pattern.
pub(crate) struct PathFilter {
    prefixes: Vec<String>,
    globs: Option<GlobSet>,
}

impl PathFilter {
    pub(crate) fn new(patterns: &[String]) -> Result<Self> {
        ensure!(
            patterns.len() <= MAX_PATH_FILTERS,
            "at most {MAX_PATH_FILTERS} path filters"
        );
        let mut prefixes = Vec::new();
        let mut globs = GlobSetBuilder::new();
        let mut has_globs = false;
        for pattern in patterns {
            let pattern = pattern.trim();
            let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
            let pattern = pattern.trim_end_matches('/');
            ensure!(
                !pattern.is_empty()
                    && pattern.len() <= 256
                    && !pattern.starts_with('/')
                    && !pattern.contains('\\')
                    && !pattern.split('/').any(|part| part == ".."),
                "path filters must be repository-relative"
            );
            if pattern.contains(['*', '?', '[', '{']) {
                let pattern = if pattern.contains('/') {
                    pattern.to_owned()
                } else {
                    format!("**/{pattern}")
                };
                globs.add(Glob::new(&pattern)?);
                has_globs = true;
            } else {
                prefixes.push(pattern.to_owned());
            }
        }
        Ok(Self {
            prefixes,
            globs: has_globs.then(|| globs.build()).transpose()?,
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.prefixes.is_empty() && self.globs.is_none()
    }

    pub(crate) fn matches(&self, path: &str) -> bool {
        self.is_empty()
            || self.prefixes.iter().any(|prefix| {
                path.strip_prefix(prefix.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
            || self
                .globs
                .as_ref()
                .is_some_and(|globs| globs.is_match(path))
    }
}

#[derive(Debug, Serialize)]
pub struct Outline {
    pub text: String,
    pub tokens: usize,
    pub budget: usize,
    pub tokenizer: Tokenizer,
    pub files: usize,
    pub truncated: bool,
}

pub(crate) struct OutlineBuilder {
    lines: Vec<(String, bool)>,
    estimate: usize,
    budget: usize,
    tokenizer: Tokenizer,
    truncated: bool,
}

impl OutlineBuilder {
    pub(crate) fn new(budget: usize, tokenizer: Tokenizer) -> Self {
        Self {
            lines: Vec::new(),
            estimate: 0,
            budget,
            tokenizer,
            truncated: false,
        }
    }

    pub(crate) fn is_full(&self) -> bool {
        self.truncated
    }

    /// Add a file header and its declarations, nested by line containment.
    pub(crate) fn add_file(&mut self, path: &str, symbols: &[Symbol]) {
        let mut block = vec![format!("{path}\n")];
        let mut parents: Vec<(usize, usize)> = Vec::new();
        for symbol in symbols {
            let span = (symbol.first_line, symbol.last_line);
            // A parent strictly encloses the declaration; equal spans are siblings.
            while parents.last().is_some_and(|&(first, last)| {
                !(first <= span.0 && span.1 <= last && (first, last) != span)
            }) {
                parents.pop();
            }
            let depth = parents.len();
            parents.push(span);
            if depth < OUTLINE_DEPTH {
                block.push(format!(
                    "{}{} {} {}-{}\n",
                    "  ".repeat(depth + 1),
                    symbol.kind,
                    symbol.name,
                    symbol.first_line,
                    symbol.last_line
                ));
            }
        }
        for (index, line) in block.into_iter().enumerate() {
            let cost = self.tokenizer.count(&line);
            if self.estimate + cost > self.budget {
                self.truncated = true;
                if index == 1 {
                    self.lines.pop();
                }
                return;
            }
            self.estimate += cost;
            self.lines.push((line, index == 0));
        }
    }

    pub(crate) fn finish(mut self) -> Outline {
        let mut text = self
            .lines
            .iter()
            .map(|(line, _)| line.as_str())
            .collect::<String>();
        let mut tokens = self.tokenizer.count(&text);
        while tokens > self.budget {
            self.lines.pop();
            while self.lines.last().is_some_and(|(_, header)| *header) {
                self.lines.pop();
            }
            self.truncated = true;
            text = self.lines.iter().map(|(line, _)| line.as_str()).collect();
            tokens = self.tokenizer.count(&text);
        }
        Outline {
            files: self.lines.iter().filter(|(_, header)| *header).count(),
            text,
            tokens,
            budget: self.budget,
            tokenizer: self.tokenizer,
            truncated: self.truncated,
        }
    }
}

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
}

fn identifier_parts(text: &str) -> BTreeSet<String> {
    let mut separated = String::with_capacity(text.len());
    let mut previous = ' ';
    for ch in text.chars() {
        if (previous.is_lowercase() || previous.is_numeric()) && ch.is_uppercase() {
            separated.push(' ');
        }
        separated.push(ch);
        previous = ch;
    }
    words(&separated).filter(|word| word.len() >= 2).collect()
}

fn fts(
    conn: &Connection,
    terms: impl IntoIterator<Item = String>,
    limit: usize,
    keep: Keep<'_>,
) -> Result<Vec<Chunk>> {
    // Only strings produced by words() or fixed dictionary entries enter FTS syntax.
    let expression = terms
        .into_iter()
        .take(MAX_TERMS)
        .map(|term| format!("\"{term}\""))
        .collect::<Vec<_>>()
        .join(" OR ");
    if expression.is_empty() {
        return Ok(Vec::new());
    }
    store::chunks(conn, &expression, limit, keep)
}

const CONCEPTS: &[&[&str]] = &[
    &[
        "auth",
        "authenticate",
        "authentication",
        "login",
        "signin",
        "credentials",
    ],
    &[
        "authorize",
        "authorization",
        "permission",
        "policy",
        "access",
        "acl",
    ],
    &[
        "persist",
        "persistence",
        "storage",
        "repository",
        "database",
        "sqlite",
    ],
    &[
        "watch",
        "watcher",
        "notify",
        "notification",
        "subscribe",
        "subscription",
    ],
    &["retry", "backoff", "retries", "recover", "recovery"],
    &["cache", "memoize", "memoization", "cached"],
    &["remove", "delete", "purge", "evict", "unlink"],
    &["index", "indexing", "catalog", "inventory"],
    &["parse", "parser", "parsing", "syntax", "grammar", "ast"],
    &["encrypt", "cipher", "cryptography", "encryption", "decrypt"],
    &[
        "shutdown",
        "terminate",
        "stop",
        "exit",
        "cancel",
        "cancellation",
    ],
];

const STOP: &[&str] = &[
    "and", "are", "as", "bool", "const", "def", "else", "false", "fn", "for", "from", "get",
    "impl", "in", "is", "let", "mod", "mut", "new", "none", "of", "ok", "pub", "ref", "result",
    "return", "self", "some", "str", "string", "struct", "that", "the", "this", "to", "true",
    "use", "var", "void", "where", "with",
];

fn query_features(query: &str, expand: bool) -> HashMap<String, f64> {
    let mut features: HashMap<String, f64> = identifier_parts(query)
        .into_iter()
        .filter(|term| !STOP.contains(&term.as_str()))
        .map(|term| (term, 1.0))
        .collect();
    if expand {
        for concept in CONCEPTS {
            if concept.iter().any(|term| features.get(*term) == Some(&1.0)) {
                for &term in *concept {
                    features.entry(term.into()).or_insert(0.65);
                }
            }
        }
    }
    features
}

fn semantic(
    conn: &Connection,
    query: &str,
    exact: &[Chunk],
    limit: usize,
    keep: Keep<'_>,
) -> Result<Vec<Chunk>> {
    let mut features = query_features(query, true);
    // Learn associations from repeated terms in keyword hits in this worktree.
    let mut frequencies = HashMap::new();
    let mut paths = HashSet::new();
    for chunk in exact
        .iter()
        .filter(|chunk| paths.insert(&chunk.path))
        .take(8)
    {
        for term in identifier_parts(&chunk.body) {
            if term.len() >= 4 && term.len() <= 48 && !STOP.contains(&term.as_str()) {
                *frequencies.entry(term).or_insert(0usize) += 1;
            }
        }
    }
    let mut associations = frequencies
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .collect::<Vec<_>>();
    associations.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    for (term, _) in associations.into_iter().take(8) {
        features.entry(term).or_insert(0.25);
    }
    let mut expanded = features.iter().collect::<Vec<_>>();
    expanded.sort_unstable_by(|a, b| b.1.total_cmp(a.1).then_with(|| a.0.cmp(b.0)));
    let mut hits = fts(
        conn,
        expanded.into_iter().map(|(term, _)| term.clone()),
        limit,
        keep,
    )?
    .into_iter()
    .enumerate()
    .map(|(rank, chunk)| {
        let terms = identifier_parts(&format!("{} {}", chunk.path, chunk.body));
        let score: f64 = terms
            .iter()
            .map(|term| features.get(term).copied().unwrap_or_default())
            .sum();
        (
            score / (terms.len().max(1) as f64).powf(0.25) + 0.1 / (rank + 1) as f64,
            chunk,
        )
    })
    .collect::<Vec<_>>();
    hits.sort_by(|a, b| b.0.total_cmp(&a.0));
    Ok(hits.into_iter().map(|(_, chunk)| chunk).collect())
}

/// Identifier-like query words that may name a declaration.
fn definition_terms(query: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    query
        .split(|ch: char| !(ch.is_alphanumeric() || ch == '_' || ch == '$'))
        .filter(|term| term.len() >= 2 && term.len() <= 256)
        .filter(|term| !STOP.contains(&term.to_lowercase().as_str()))
        .filter(|term| seen.insert(term.to_lowercase()))
        .take(MAX_DEFINITION_TERMS)
        .map(str::to_owned)
        .collect()
}

pub(crate) type Keep<'a> = Option<&'a dyn Fn(&str) -> bool>;

pub(crate) fn retrieve(
    conn: &Connection,
    query: &str,
    mode: SearchMode,
    keep: Keep<'_>,
) -> Result<Vec<Chunk>> {
    let limit = CANDIDATES;
    ensure!(
        !query.trim().is_empty() && query.len() <= MAX_QUERY_BYTES,
        "query must contain 1 to 1024 bytes"
    );
    let ranked = rank(conn, query, mode, limit, keep)?;
    // Declarations named in the query lead, so a tight budget includes the definition.
    let mut definitions = store::definitions(conn, &definition_terms(query), MAX_DEFINITION_TERMS)?;
    definitions.retain(|chunk| keep.is_none_or(|keep| keep(&chunk.path)));
    if definitions.is_empty() {
        return Ok(ranked);
    }
    let mut seen = HashSet::new();
    Ok(definitions
        .into_iter()
        .chain(ranked)
        .filter(|chunk| seen.insert((chunk.path.clone(), chunk.first_line)))
        .take(limit)
        .collect())
}

fn rank(
    conn: &Connection,
    query: &str,
    mode: SearchMode,
    limit: usize,
    keep: Keep<'_>,
) -> Result<Vec<Chunk>> {
    let mut seen = HashSet::new();
    let exact = fts(
        conn,
        words(query).filter(|term| seen.insert(term.clone())),
        limit,
        keep,
    )?;
    if matches!(mode, SearchMode::Keyword) {
        return Ok(exact);
    }
    let semantic = semantic(conn, query, &exact, limit, keep)?;
    if matches!(mode, SearchMode::Semantic) {
        return Ok(semantic);
    }
    let mut fused = HashMap::new();
    for ranking in [exact, semantic] {
        for (rank, chunk) in ranking.into_iter().enumerate() {
            let (score, _) = fused
                .entry((chunk.path.clone(), chunk.first_line))
                .or_insert((0.0, chunk));
            *score += 1.0 / (20 + rank) as f64;
        }
    }
    let mut hits = fused.into_values().collect::<Vec<_>>();
    hits.sort_unstable_by(|(a, left), (b, right)| {
        b.total_cmp(a)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.first_line.cmp(&right.first_line))
    });
    Ok(hits
        .into_iter()
        .map(|(_, chunk)| chunk)
        .take(limit)
        .collect())
}

pub(crate) fn validate_budget(budget: usize) -> Result<()> {
    ensure!(
        (1..=MAX_BUDGET).contains(&budget),
        "token budget must be 1 to {MAX_BUDGET}"
    );
    Ok(())
}

pub(crate) fn compile(
    chunks: Vec<Chunk>,
    query: &str,
    mode: SearchMode,
    budget: usize,
    tokenizer: Tokenizer,
) -> Result<ContextPack> {
    validate_budget(budget)?;
    let mut text = String::new();
    let mut citations = Vec::new();
    let mut tokens = 0;
    let features = query_features(query, !matches!(mode, SearchMode::Keyword));
    for chunk in chunks {
        if tokens >= budget {
            break;
        }
        let lines = chunk.body.lines().collect::<Vec<_>>();
        let anchor = lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let score: f64 = identifier_parts(line)
                    .iter()
                    .filter_map(|term| features.get(term))
                    .sum();
                (index, score)
            })
            .max_by(|(left, a), (right, b)| a.total_cmp(b).then_with(|| right.cmp(left)))
            .map_or(0, |(index, _)| index);
        let checkpoint = text.len();
        for count in (1..=lines.len()).rev() {
            let offset = anchor.saturating_sub(count / 2).min(lines.len() - count);
            let first = chunk.first_line + offset;
            let last = (first + count - 1).min(chunk.last_line);
            if checkpoint != 0 {
                text.push('\n');
            }
            use std::fmt::Write;
            writeln!(&mut text, "{}:{first}-{last}", chunk.path)?;
            for line in &lines[offset..offset + count] {
                writeln!(&mut text, "{line}")?;
            }
            let measured = tokenizer.count(&text);
            if measured <= budget {
                citations.push(Citation {
                    path: chunk.path,
                    first_line: first,
                    last_line: last,
                });
                tokens = measured;
                break;
            }
            text.truncate(checkpoint);
        }
    }
    Ok(ContextPack {
        text,
        tokens,
        budget,
        tokenizer,
        citations,
    })
}

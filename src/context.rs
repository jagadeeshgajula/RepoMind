use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

use crate::store::{self, Chunk};

const CANDIDATES: usize = 48;
const MAX_QUERY_BYTES: usize = 1_024;
const MAX_TERMS: usize = 24;
pub const MAX_BUDGET: usize = 16_384;

#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SearchScope {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

impl SearchScope {
    fn filters(&self) -> Result<(String, String)> {
        for patterns in [&self.include, &self.exclude] {
            ensure!(
                patterns.len() <= 16,
                "use at most 16 include or exclude patterns"
            );
            for pattern in patterns {
                ensure!(
                    !pattern.is_empty()
                        && pattern.len() <= 256
                        && !pattern.starts_with('/')
                        && !pattern.contains(['\\', ':', '\0', '\r', '\n'])
                        && !pattern.split('/').any(|part| matches!(part, "." | "..")),
                    "invalid repository path pattern"
                );
            }
        }
        Ok((
            serde_json::to_string(&self.include)?,
            serde_json::to_string(&self.exclude)?,
        ))
    }
}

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

fn words(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
}

pub(crate) fn identifier_parts(text: &str) -> BTreeSet<String> {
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
    filters: &(String, String),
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
    store::chunks(conn, &expression, limit, filters)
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
    filters: &(String, String),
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
        CANDIDATES,
        filters,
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

pub(crate) fn retrieve(
    conn: &Connection,
    query: &str,
    mode: SearchMode,
    scope: &SearchScope,
) -> Result<Vec<Chunk>> {
    ensure!(
        !query.trim().is_empty() && query.len() <= MAX_QUERY_BYTES,
        "query must contain 1 to 1024 bytes"
    );
    let filters = scope.filters()?;
    let mut seen = HashSet::new();
    let exact = fts(
        conn,
        words(query).filter(|term| seen.insert(term.clone())),
        CANDIDATES,
        &filters,
    )?;
    if matches!(mode, SearchMode::Keyword) {
        return Ok(exact);
    }
    let semantic = semantic(conn, query, &exact, &filters)?;
    if matches!(mode, SearchMode::Semantic) {
        return Ok(semantic);
    }
    let mut fused = HashMap::new();
    for ranking in [exact, semantic] {
        for (rank, chunk) in ranking.into_iter().enumerate() {
            let (score, _) = fused.entry(chunk.id).or_insert((0.0, chunk));
            *score += 1.0 / (20 + rank) as f64;
        }
    }
    let mut hits = fused.into_values().collect::<Vec<_>>();
    hits.sort_unstable_by(|(a, left), (b, right)| {
        b.total_cmp(a)
            .then_with(|| left.path.cmp(&right.path))
            .then_with(|| left.first_line.cmp(&right.first_line))
    });
    let mut definitions = if query.trim().chars().all(identifier_char) {
        store::definitions(conn, query.trim(), 8, &filters)?
    } else {
        Vec::new()
    };
    definitions.retain_mut(|chunk| {
        // Locate the spelling in the declaration range, including multiline signatures.
        let start = chunk
            .anchor
            .unwrap_or(chunk.first_line)
            .saturating_sub(chunk.first_line);
        if let Some(offset) = chunk
            .body
            .lines()
            .enumerate()
            .skip(start)
            .find_map(|(offset, line)| literal_match(line, query.trim()).then_some(offset))
        {
            chunk.anchor = Some(chunk.first_line + offset);
            true
        } else {
            false
        }
    });
    let mut seen = HashSet::new();
    Ok(definitions
        .into_iter()
        .chain(hits.into_iter().map(|(_, chunk)| chunk))
        .filter(|chunk| seen.insert(chunk.id))
        .take(CANDIDATES)
        .collect())
}

fn identifier_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_' || ch == '$'
}

fn literal_match(line: &str, query: &str) -> bool {
    literal_offset(line, query).is_some()
}

fn literal_offset(line: &str, query: &str) -> Option<usize> {
    line.match_indices(query).find_map(|(offset, _)| {
        let before = line[..offset].chars().next_back();
        let after = line[offset + query.len()..].chars().next();
        (!before.is_some_and(identifier_char) && !after.is_some_and(identifier_char))
            .then_some(offset)
    })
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
    'candidate: for chunk in chunks {
        if tokens >= budget {
            break;
        }
        let lines = chunk.body.lines().collect::<Vec<_>>();
        let preferred = chunk
            .anchor
            .map(|line| line.saturating_sub(chunk.first_line))
            .or_else(|| {
                lines
                    .iter()
                    .position(|line| literal_match(line, query.trim()))
            });
        let anchor = preferred.unwrap_or_else(|| {
            lines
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
                .map_or(0, |(index, _)| index)
        });
        let checkpoint = text.len();
        // Exact BPE counts are not monotone across excerpt boundaries.
        // Geometrically shrink the window and verify the complete output each time.
        let mut windows = std::iter::successors(Some(lines.len()), |&count| {
            (count > 1).then_some(count.div_ceil(2))
        });
        for count in windows.by_ref() {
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
                continue 'candidate;
            }
            text.truncate(checkpoint);
        }
        if lines[anchor].len() > 512
            && let Some(offset) = literal_offset(lines[anchor], query.trim())
        {
            use std::fmt::Write;
            let line = lines[anchor];
            let first = chunk.first_line + anchor;
            for margin in [256_usize, 64, 16, 0] {
                let from = crate::source::char_boundary(line, offset.saturating_sub(margin));
                let to = crate::source::char_boundary(line, offset + query.trim().len() + margin);
                if checkpoint != 0 {
                    text.push('\n');
                }
                writeln!(
                    &mut text,
                    "{}:{first}-{first}\n{}",
                    chunk.path,
                    &line[from..to]
                )?;
                let measured = tokenizer.count(&text);
                if measured <= budget {
                    citations.push(Citation {
                        path: chunk.path,
                        first_line: first,
                        last_line: first,
                    });
                    tokens = measured;
                    break;
                }
                text.truncate(checkpoint);
            }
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

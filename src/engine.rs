use anyhow::{Context, Result, ensure};
use directories::ProjectDirs;
use rusqlite::{Connection, Transaction};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};

use crate::{context, source, store, syntax};

pub struct Engine {
    root: PathBuf,
    identity: String,
    database: PathBuf,
    conn: Connection,
}

pub const SYMBOL_KINDS: &[&str] = &[
    "function",
    "method",
    "struct",
    "enum",
    "interface",
    "type",
    "module",
    "constant",
    "class",
    "macro",
];

#[derive(Debug, Serialize)]
pub struct SymbolMatch {
    pub path: String,
    pub name: String,
    pub kind: String,
    pub first_line: usize,
    pub last_line: usize,
}

#[derive(Debug, Serialize)]
pub struct Dependent {
    pub path: String,
    pub line: usize,
    pub target: String,
    pub kind: String,
}

#[derive(Debug, Default, Serialize)]
pub struct IndexStatus {
    pub root: String,
    pub database: String,
    pub schema_version: i64,
    pub files: usize,
    pub chunks: usize,
    pub symbols: usize,
    pub dependencies: usize,
    pub shared_notes: usize,
    pub last_full_refresh: Option<i64>,
    pub last_refresh: Option<i64>,
}

#[derive(Debug, Default, Serialize)]
pub struct IndexReport {
    pub changed: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub skipped: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct FileFacts {
    pub symbols: Vec<Symbol>,
    pub dependencies: Vec<Edge>,
}

#[derive(Debug, Serialize)]
pub struct Symbol {
    pub name: String,
    pub kind: String,
    pub first_line: usize,
    pub last_line: usize,
}

#[derive(Debug, Serialize)]
pub struct Edge {
    pub target: String,
    pub kind: String,
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, clap::ValueEnum)]
#[serde(rename_all = "snake_case")]
pub enum MemoryKind {
    Session,
    Architecture,
    Decision,
    Error,
}

impl MemoryKind {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Architecture => "architecture",
            Self::Decision => "decision",
            Self::Error => "error",
        }
    }

    pub(crate) fn from_db(value: &str) -> Option<Self> {
        Some(match value {
            "session" => Self::Session,
            "architecture" => Self::Architecture,
            "decision" => Self::Decision,
            "error" => Self::Error,
            _ => return None,
        })
    }
}

#[derive(Debug, Serialize)]
pub struct Memory {
    pub id: i64,
    pub kind: MemoryKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub title: String,
    pub body: String,
    pub created_at: i64,
}

impl Engine {
    /// Open a persistent database for an explicit worktree root.
    /// Call refresh before serving queries in a newly opened process.
    pub fn open(root: &Path, database: Option<&Path>) -> Result<Self> {
        let root = root.canonicalize().context("resolve worktree root")?;
        ensure!(root.is_dir(), "worktree root must be a directory");
        let root_id = root
            .to_str()
            .context("worktree root must be valid Unicode")?;
        let identity = worktree_identity(&root)?;
        let scope = format!("{identity}\n{root_id}");
        let mut database = match database {
            Some(path) if path.is_absolute() => path.to_owned(),
            Some(path) => std::env::current_dir()?.join(path),
            None => {
                let directory = ProjectDirs::from("dev", "RepoMind", "RepoMind")
                    .context("determine user data directory")?;
                directory
                    .data_local_dir()
                    .join("worktrees")
                    .join(format!("{}.sqlite3", blake3::hash(scope.as_bytes())))
            }
        };
        let parent = database.parent().context("database path has no parent")?;
        let ancestor = parent
            .ancestors()
            .find(|path| path.exists())
            .context("no existing database directory ancestor")?;
        ensure!(
            !ancestor.canonicalize()?.starts_with(&root),
            "database must be stored outside the indexed worktree"
        );
        fs::create_dir_all(parent).context("create repository database directory")?;
        let parent = parent
            .canonicalize()
            .context("resolve repository database directory")?;
        ensure!(
            !parent.starts_with(&root),
            "database must be stored outside the indexed worktree"
        );
        database = parent.join(
            database
                .file_name()
                .context("database path has no filename")?,
        );
        if let Ok(metadata) = fs::symlink_metadata(&database) {
            ensure!(
                metadata.is_file() && !metadata.is_symlink(),
                "database must be a regular file"
            );
        }
        let conn = store::open(&database, &scope)?;
        Ok(Self {
            root,
            identity,
            database,
            conn,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn refresh(&mut self) -> Result<IndexReport> {
        self.check_root()?;
        let tx = store::begin(&mut self.conn)?;
        let mut previous: BTreeSet<_> = store::file_paths(&tx)?.into_iter().collect();
        let mut report = IndexReport::default();
        let mut parsers = syntax::Parsers::default();
        for key in source::keys(&self.root)? {
            previous.remove(&key);
            update(&self.root, &tx, &key, &mut parsers, &mut report)?;
        }
        for key in previous {
            report.removed += store::remove(&tx, &key)?;
        }
        store::mark_refreshed(&tx, "last_full_refresh")?;
        store::mark_refreshed(&tx, "last_refresh")?;
        tx.commit()?;
        Ok(report)
    }

    pub(crate) fn refresh_paths(&mut self, paths: &BTreeSet<String>) -> Result<IndexReport> {
        self.check_root()?;
        let tx = store::begin(&mut self.conn)?;
        let mut report = IndexReport::default();
        let mut parsers = syntax::Parsers::default();
        for key in paths {
            if source::visible(&self.root, key)? {
                update(&self.root, &tx, key, &mut parsers, &mut report)?;
            } else {
                report.removed += store::remove(&tx, key)?;
            }
        }
        store::mark_refreshed(&tx, "last_refresh")?;
        tx.commit()?;
        Ok(report)
    }

    pub fn search(
        &self,
        query: &str,
        mode: context::SearchMode,
        budget: usize,
        tokenizer: context::Tokenizer,
    ) -> Result<context::ContextPack> {
        self.search_in(query, mode, budget, tokenizer, &[])
    }

    /// Search only files matching path prefixes or glob patterns.
    pub fn search_in(
        &self,
        query: &str,
        mode: context::SearchMode,
        budget: usize,
        tokenizer: context::Tokenizer,
        paths: &[String],
    ) -> Result<context::ContextPack> {
        self.check_root()?;
        context::validate_budget(budget)?;
        let filter = context::PathFilter::new(paths)?;
        let snapshot = self.conn.unchecked_transaction()?;
        let keep = |path: &str| filter.matches(path);
        let keep: context::Keep<'_> = (!filter.is_empty()).then_some(&keep);
        let ranked = context::retrieve(&snapshot, query, mode, keep)?;
        let mut verified = HashMap::new();
        let mut chunks = Vec::new();
        for chunk in ranked
            .into_iter()
            .filter(|chunk| filter.matches(&chunk.path))
        {
            let fresh = match verified.get(&chunk.path) {
                Some(&fresh) => fresh,
                None => {
                    let fresh = is_fresh(&self.root, &snapshot, &chunk.path)?;
                    verified.insert(chunk.path.clone(), fresh);
                    fresh
                }
            };
            if fresh {
                chunks.push(chunk);
            }
        }
        snapshot.commit()?;
        context::compile(chunks, query, mode, budget, tokenizer)
    }

    pub fn facts(&self, path: &str) -> Result<Option<FileFacts>> {
        self.check_root()?;
        let snapshot = self.conn.unchecked_transaction()?;
        if !is_fresh(&self.root, &snapshot, path)? {
            return Ok(None);
        }
        let mut facts = store::facts(&snapshot, path)?;
        for edge in &mut facts.dependencies {
            edge.resolved_path = resolve(
                syntax::targets(path, &edge.kind, &edge.target)
                    .into_iter()
                    .flatten(),
                &mut |candidate| is_fresh(&self.root, &snapshot, candidate),
            )?;
        }
        snapshot.commit()?;
        Ok(Some(facts))
    }

    /// Find declarations by name across current indexed files.
    pub fn symbols(
        &self,
        name: &str,
        kind: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SymbolMatch>> {
        self.check_root()?;
        ensure!(
            !name.trim().is_empty() && name.len() <= 256,
            "symbol name must contain 1 to 256 bytes"
        );
        ensure!((1..=100).contains(&limit), "symbol limit must be 1 to 100");
        ensure!(
            kind.is_none_or(|kind| SYMBOL_KINDS.contains(&kind)),
            "unknown symbol kind"
        );
        let snapshot = self.conn.unchecked_transaction()?;
        let mut verified = HashMap::new();
        let matches = store::symbols_named(&snapshot, name.trim(), kind, limit, |candidate| {
            is_fresh_cached(&self.root, &snapshot, &mut verified, candidate)
        })?;
        snapshot.commit()?;
        Ok(matches)
    }

    /// List current files whose resolved imports point to a file.
    pub fn dependents(&self, path: &str) -> Result<Option<Vec<Dependent>>> {
        self.check_root()?;
        let snapshot = self.conn.unchecked_transaction()?;
        if !is_fresh(&self.root, &snapshot, path)? {
            return Ok(None);
        }
        let mut verified = HashMap::from([(path.to_owned(), true)]);
        let mut fresh =
            |candidate: &str| is_fresh_cached(&self.root, &snapshot, &mut verified, candidate);
        let mut dependents = Vec::new();
        for (source, edge) in store::all_edges(&snapshot)? {
            if source == path {
                continue;
            }
            for candidates in syntax::targets(&source, &edge.kind, &edge.target) {
                if candidates.iter().any(|candidate| candidate == path)
                    && fresh(&source)?
                    && resolve(candidates, &mut fresh)?.as_deref() == Some(path)
                {
                    dependents.push(Dependent {
                        path: source,
                        line: edge.line,
                        target: edge.target,
                        kind: edge.kind,
                    });
                    break;
                }
            }
        }
        snapshot.commit()?;
        Ok(Some(dependents))
    }

    /// Compile a map of files and their declarations, most imported files first.
    pub fn outline(
        &self,
        paths: &[String],
        budget: usize,
        tokenizer: context::Tokenizer,
    ) -> Result<context::Outline> {
        self.check_root()?;
        context::validate_budget(budget)?;
        let filter = context::PathFilter::new(paths)?;
        let snapshot = self.conn.unchecked_transaction()?;
        let mut verified = HashMap::new();
        let mut fresh =
            |candidate: &str| is_fresh_cached(&self.root, &snapshot, &mut verified, candidate);
        let mut importers: HashMap<String, BTreeSet<String>> = HashMap::new();
        for (source, edge) in store::all_edges(&snapshot)? {
            for candidates in syntax::targets(&source, &edge.kind, &edge.target) {
                if candidates.iter().any(|candidate| filter.matches(candidate))
                    && fresh(&source)?
                    && let Some(target) = resolve(candidates, &mut fresh)?
                    && target != source
                    && filter.matches(&target)
                {
                    importers.entry(target).or_default().insert(source.clone());
                }
            }
        }
        let mut files: Vec<(String, Vec<Symbol>)> = Vec::new();
        for (path, symbol) in store::all_symbols(&snapshot)? {
            if !filter.matches(&path) {
                continue;
            }
            match files.last_mut() {
                Some((last, symbols)) if *last == path => symbols.push(symbol),
                _ => files.push((path, vec![symbol])),
            }
        }
        files.sort_by(|(left, _), (right, _)| {
            let count = |path: &String| importers.get(path).map_or(0, BTreeSet::len);
            count(right).cmp(&count(left)).then_with(|| left.cmp(right))
        });
        let mut outline = context::OutlineBuilder::new(budget, tokenizer);
        for (path, symbols) in files {
            if outline.is_full() {
                break;
            }
            if fresh(&path)? {
                outline.add_file(&path, &symbols);
            }
        }
        snapshot.commit()?;
        Ok(outline.finish())
    }

    pub fn status(&self) -> Result<IndexStatus> {
        self.check_root()?;
        let mut status = store::status(&self.conn)?;
        status.root = self.root.to_string_lossy().into_owned();
        status.database = self.database.to_string_lossy().into_owned();
        Ok(status)
    }

    pub fn remember(
        &mut self,
        kind: MemoryKind,
        session: Option<&str>,
        title: &str,
        body: &str,
    ) -> Result<i64> {
        self.check_root()?;
        ensure!(
            !matches!(kind, MemoryKind::Session) || session.is_some(),
            "session memory needs a session identifier"
        );
        source::valid_memory(title, body, session)?;
        let tx = store::begin(&mut self.conn)?;
        let id = store::remember(
            &tx,
            kind,
            session,
            &source::redact(title),
            &source::redact(body),
        )?;
        tx.commit()?;
        Ok(id)
    }

    pub fn recall(
        &self,
        kind: Option<MemoryKind>,
        session: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Memory>> {
        self.recall_matching(kind, session, None, limit)
    }

    /// Recall notes whose title or body contains every word of the query.
    pub fn recall_matching(
        &self,
        kind: Option<MemoryKind>,
        session: Option<&str>,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Memory>> {
        self.check_root()?;
        ensure!((1..=50).contains(&limit), "memory limit must be 1 to 50");
        let terms = match query {
            Some(query) => {
                ensure!(
                    !query.trim().is_empty() && query.len() <= 1_024,
                    "note query must contain 1 to 1024 bytes"
                );
                query
                    .split_whitespace()
                    .map(str::to_lowercase)
                    .collect::<Vec<_>>()
            }
            None => Vec::new(),
        };
        store::recall(&self.conn, kind, session, &terms, limit)
    }

    /// Delete a shared note, or a session note when its session ID is given.
    pub fn forget(&mut self, id: i64, session: Option<&str>) -> Result<bool> {
        self.check_root()?;
        let tx = store::begin(&mut self.conn)?;
        let deleted = store::forget(&tx, id, session)?;
        tx.commit()?;
        Ok(deleted)
    }

    fn check_root(&self) -> Result<()> {
        ensure!(
            worktree_identity(&self.root)? == self.identity,
            "worktree directory was replaced"
        );
        Ok(())
    }
}

fn worktree_identity(root: &Path) -> Result<String> {
    let metadata = fs::symlink_metadata(root)?;
    ensure!(metadata.is_dir(), "worktree root is no longer a directory");
    let directory = file_identity(root, &metadata)?;
    let marker = root.join(".git");
    let git = match fs::symlink_metadata(&marker) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(directory),
        Err(error) => return Err(error).context("read worktree Git marker"),
    };
    let identity = file_identity(&marker, &git)?;
    let pointer = source::small_text(&marker)
        .map(|text| blake3::hash(text.as_bytes()).to_hex().to_string())
        .unwrap_or_default();
    Ok(format!("{directory}\n{identity}\n{pointer}"))
}

#[cfg(unix)]
fn file_identity(_path: &Path, metadata: &fs::Metadata) -> Result<String> {
    use std::os::unix::fs::MetadataExt;
    let created = metadata
        .created()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_nanos());
    Ok(format!("{}:{}:{created}", metadata.dev(), metadata.ino()))
}

#[cfg(windows)]
fn file_identity(path: &Path, metadata: &fs::Metadata) -> Result<String> {
    use std::os::windows::fs::MetadataExt;
    let info = winapi_util::file::information(winapi_util::Handle::from_path_any(path)?)?;
    Ok(format!(
        "{}:{}:{}",
        info.volume_serial_number(),
        info.file_index(),
        metadata.creation_time()
    ))
}

fn resolve(
    candidates: impl IntoIterator<Item = String>,
    fresh: &mut impl FnMut(&str) -> Result<bool>,
) -> Result<Option<String>> {
    for candidate in candidates {
        if fresh(&candidate)? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

fn is_fresh_cached(
    root: &Path,
    conn: &Connection,
    verified: &mut HashMap<String, bool>,
    key: &str,
) -> Result<bool> {
    if let Some(&fresh) = verified.get(key) {
        return Ok(fresh);
    }
    let fresh = is_fresh(root, conn, key)?;
    verified.insert(key.to_owned(), fresh);
    Ok(fresh)
}

fn is_fresh(root: &Path, conn: &Connection, key: &str) -> Result<bool> {
    let Some(stored) = store::hash(conn, key)? else {
        return Ok(false);
    };
    if !source::visible(root, key)? {
        return Ok(false);
    }
    Ok(source::read(root, key)?.is_some_and(|(current, _)| stored == current.as_bytes()))
}

fn update(
    root: &Path,
    tx: &Transaction<'_>,
    key: &str,
    parsers: &mut syntax::Parsers,
    report: &mut IndexReport,
) -> Result<()> {
    let Some((hash, text)) = source::read(root, key)? else {
        report.skipped += 1;
        report.removed += store::remove(tx, key)?;
        return Ok(());
    };
    if store::hash(tx, key)?.is_some_and(|stored| stored == hash.as_bytes()) {
        report.unchanged += 1;
        return Ok(());
    }
    if source::has_multiline_secret(&text) {
        report.skipped += 1;
        report.removed += store::remove(tx, key)?;
        return Ok(());
    }
    let text = source::redact(&text);
    let facts = parsers.extract(key, &text)?;
    store::replace(tx, key, hash.as_bytes(), &source::chunks(&text), &facts)?;
    report.changed += 1;
    Ok(())
}

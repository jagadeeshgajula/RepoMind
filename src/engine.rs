use anyhow::{Context, Result, ensure};
use directories::ProjectDirs;
use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
};

use crate::{
    context, graph,
    memory::{self, MemoryPage, MemoryQuery, MemoryScope},
    source, store, syntax,
};

pub struct Engine {
    root: PathBuf,
    identity: String,
    conn: Connection,
    database: PathBuf,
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

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FactsCursor {
    version: String,
    symbols: usize,
    dependencies: usize,
}

#[derive(Debug, Serialize)]
pub struct FactsPage {
    pub facts: FileFacts,
    pub truncated: bool,
    pub next_cursor: Option<FactsCursor>,
}

#[derive(Debug, Serialize)]
pub struct SymbolMatch {
    pub path: String,
    pub symbol: Symbol,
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

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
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
            conn,
            database,
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn refresh(&mut self) -> Result<IndexReport> {
        self.refresh_until(|| false)
    }

    pub(crate) fn refresh_until(&mut self, cancelled: impl Fn() -> bool) -> Result<IndexReport> {
        self.check_root()?;
        let tx = store::begin(&mut self.conn)?;
        let mut previous: BTreeSet<_> = store::file_paths(&tx)?.into_iter().collect();
        let mut report = IndexReport::default();
        let mut parsers = syntax::Parsers::default();
        for key in source::keys(&self.root)? {
            ensure!(!cancelled(), "index refresh cancelled");
            previous.remove(&key);
            update(&self.root, &tx, &key, &mut parsers, &mut report)?;
        }
        for key in previous {
            ensure!(!cancelled(), "index refresh cancelled");
            report.removed += store::remove(&tx, &key)?;
        }
        ensure!(!cancelled(), "index refresh cancelled");
        tx.commit()?;
        Ok(report)
    }

    pub(crate) fn separate_connection(&self) -> Result<Self> {
        let reader = Self::open(&self.root, Some(&self.database))?;
        ensure!(
            reader.identity == self.identity,
            "worktree directory was replaced"
        );
        reader
            .conn
            .busy_timeout(std::time::Duration::from_millis(250))?;
        Ok(reader)
    }

    /// Refresh only the requested file and its potential import targets.
    pub fn inspect_current(&mut self, path: &str) -> Result<Option<FileFacts>> {
        ensure!(
            source::path(&self.root, path).is_some(),
            "invalid repository path"
        );
        self.refresh_paths(&BTreeSet::from([path.to_owned()]))?;
        let facts = store::facts(&self.conn, path)?;
        let candidates = facts
            .dependencies
            .iter()
            .flat_map(|edge| syntax::candidates(&self.root, path, &edge.kind, &edge.target))
            .collect::<BTreeSet<_>>();
        if !candidates.is_empty() {
            self.refresh_paths(&candidates)?;
        }
        self.facts(path)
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
        self.search_scoped(
            query,
            mode,
            budget,
            tokenizer,
            &context::SearchScope::default(),
        )
    }

    pub fn search_scoped(
        &self,
        query: &str,
        mode: context::SearchMode,
        budget: usize,
        tokenizer: context::Tokenizer,
        scope: &context::SearchScope,
    ) -> Result<context::ContextPack> {
        self.check_root()?;
        context::validate_budget(budget)?;
        let snapshot = self.conn.unchecked_transaction()?;
        store::check_format(&snapshot)?;
        let ranked = context::retrieve(&snapshot, query, mode, scope)?;
        let mut verified = HashMap::new();
        let mut chunks = Vec::new();
        for chunk in ranked {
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
        store::check_format(&snapshot)?;
        if !is_fresh(&self.root, &snapshot, path)? {
            return Ok(None);
        }
        let mut facts = store::facts(&snapshot, path)?;
        self.resolve_edges(&snapshot, path, &mut facts.dependencies)?;
        snapshot.commit()?;
        Ok(Some(facts))
    }

    fn resolve_edges(&self, snapshot: &Connection, path: &str, edges: &mut [Edge]) -> Result<()> {
        let mut verified = HashMap::new();
        for edge in edges {
            edge.resolved_path = graph::resolve(
                &self.root,
                snapshot,
                &syntax::candidates(&self.root, path, &edge.kind, &edge.target),
                &mut verified,
            )?;
        }
        Ok(())
    }

    pub fn facts_page(
        &self,
        path: &str,
        cursor: Option<&FactsCursor>,
        limit: usize,
    ) -> Result<Option<FactsPage>> {
        self.check_root()?;
        ensure!((1..=100).contains(&limit), "facts limit must be 1 to 100");
        let snapshot = self.conn.unchecked_transaction()?;
        store::check_format(&snapshot)?;
        if !is_fresh(&self.root, &snapshot, path)? {
            ensure!(cursor.is_none(), "file changed; restart facts pagination");
            return Ok(None);
        }
        let mut hash = blake3::Hasher::new();
        hash.update(path.as_bytes());
        hash.update(&store::hash(&snapshot, path)?.context("missing file fingerprint")?);
        let version = hash.finalize().to_hex().to_string();
        ensure!(
            cursor.is_none_or(|cursor| cursor.version == version
                && cursor.symbols <= 524_288
                && cursor.dependencies <= 524_288),
            "invalid cursor or file changed; restart facts pagination"
        );
        let symbol_offset = cursor.map_or(0, |cursor| cursor.symbols);
        let edge_offset = cursor.map_or(0, |cursor| cursor.dependencies);
        let mut facts = store::facts_slice(
            &snapshot,
            path,
            symbol_offset,
            edge_offset,
            limit as i64 + 1,
        )?;
        let truncated = facts.symbols.len() > limit || facts.dependencies.len() > limit;
        facts.symbols.truncate(limit);
        facts.dependencies.truncate(limit);
        self.resolve_edges(&snapshot, path, &mut facts.dependencies)?;
        let next_cursor = truncated.then(|| FactsCursor {
            version,
            symbols: symbol_offset + facts.symbols.len(),
            dependencies: edge_offset + facts.dependencies.len(),
        });
        snapshot.commit()?;
        Ok(Some(FactsPage {
            facts,
            truncated,
            next_cursor,
        }))
    }

    pub fn symbols(&self, name: &str, limit: usize) -> Result<Vec<SymbolMatch>> {
        self.check_root()?;
        ensure!(
            !name.is_empty() && name.len() <= 256,
            "symbol name must contain 1 to 256 bytes"
        );
        ensure!((1..=100).contains(&limit), "symbol limit must be 1 to 100");
        let snapshot = self.conn.unchecked_transaction()?;
        store::check_format(&snapshot)?;
        let mut matches = Vec::new();
        let mut verified = HashMap::new();
        let mut statement = snapshot.prepare_cached(
            "SELECT path, name, kind, first_line, last_line FROM symbols
             WHERE name=?1 ORDER BY path, first_line, last_line, kind, rowid",
        )?;
        let mut rows = statement.query([name])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if graph::fresh(&self.root, &snapshot, &path, &mut verified)? {
                matches.push(SymbolMatch {
                    path,
                    symbol: Symbol {
                        name: row.get(1)?,
                        kind: row.get(2)?,
                        first_line: row.get(3)?,
                        last_line: row.get(4)?,
                    },
                });
                if matches.len() == limit {
                    break;
                }
            }
        }
        Ok(matches)
    }

    pub fn repository_map(
        &self,
        budget: usize,
        tokenizer: context::Tokenizer,
        prefix: Option<&str>,
    ) -> Result<context::ContextPack> {
        self.check_root()?;
        context::validate_budget(budget)?;
        ensure!(
            prefix.is_none_or(
                |prefix| prefix.len() <= 4096 && source::path(&self.root, prefix).is_some()
            ),
            "invalid repository prefix"
        );
        let snapshot = self.conn.unchecked_transaction()?;
        store::check_format(&snapshot)?;
        let mut statement = snapshot.prepare_cached(
            "SELECT path, name, kind, first_line, last_line FROM symbols
             WHERE (?1 IS NULL OR path=?1 OR substr(path,1,length(?1)+1)=?1||'/')
             ORDER BY path, first_line, name, kind, rowid",
        )?;
        let mut rows = statement.query(params![prefix])?;
        let mut pack = context::ContextPack {
            text: String::new(),
            tokens: 0,
            budget,
            tokenizer,
            citations: Vec::new(),
        };
        let mut verified = HashMap::new();
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if !graph::fresh(&self.root, &snapshot, &path, &mut verified)? {
                continue;
            }
            let name: String = row.get(1)?;
            let kind: String = row.get(2)?;
            let first_line = row.get(3)?;
            let last_line = row.get(4)?;
            use std::fmt::Write;
            let checkpoint = pack.text.len();
            writeln!(
                &mut pack.text,
                "{path}:{first_line}-{last_line} {kind} {name}"
            )?;
            let tokens = tokenizer.count(&pack.text);
            if tokens > budget {
                pack.text.truncate(checkpoint);
                break;
            }
            pack.tokens = tokens;
            pack.citations.push(context::Citation {
                path,
                first_line,
                last_line,
            });
        }
        Ok(pack)
    }

    pub fn impact(&self, paths: &[String], depth: usize, limit: usize) -> Result<graph::Impact> {
        self.check_root()?;
        let snapshot = self.conn.unchecked_transaction()?;
        store::check_format(&snapshot)?;
        let impact = graph::impact(&self.root, &snapshot, paths, depth, limit)?;
        snapshot.commit()?;
        Ok(impact)
    }

    pub fn dependents(&self, path: &str, limit: usize) -> Result<graph::Impact> {
        self.impact(&[path.to_owned()], 1, limit)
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
        self.check_root()?;
        ensure!((1..=50).contains(&limit), "memory limit must be 1 to 50");
        store::recall(&self.conn, kind, session, limit)
    }

    pub fn memory_page(&self, query: &MemoryQuery) -> Result<MemoryPage> {
        self.check_root()?;
        memory::page(&self.conn, query)
    }

    pub fn memory_get(&self, id: i64, session: Option<&str>) -> Result<Option<Memory>> {
        self.check_root()?;
        memory::get(&self.conn, id, session)
    }

    pub fn memory_forget(&mut self, id: i64, scope: &MemoryScope) -> Result<bool> {
        self.check_root()?;
        let tx = store::begin(&mut self.conn)?;
        let changed = memory::forget(&tx, id, scope)?;
        tx.commit()?;
        Ok(changed)
    }

    pub fn memory_supersede(
        &mut self,
        id: i64,
        replacement: i64,
        scope: &MemoryScope,
    ) -> Result<bool> {
        self.check_root()?;
        let tx = store::begin(&mut self.conn)?;
        let changed = memory::supersede(&tx, id, replacement, scope)?;
        tx.commit()?;
        Ok(changed)
    }

    pub fn memory_retention(
        &mut self,
        scope: &MemoryScope,
        before: i64,
        apply: bool,
    ) -> Result<usize> {
        self.check_root()?;
        if !apply {
            return memory::retention(&self.conn, scope, before, false);
        }
        let tx = store::begin(&mut self.conn)?;
        let changed = memory::retention(&tx, scope, before, true)?;
        tx.commit()?;
        Ok(changed)
    }

    pub fn handoff(&mut self, title: &str, body: &str) -> Result<i64> {
        self.remember(MemoryKind::Decision, None, title, body)
    }

    fn check_root(&self) -> Result<()> {
        ensure!(
            worktree_identity(&self.root)? == self.identity,
            "worktree directory was replaced"
        );
        store::check_format(&self.conn)?;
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

pub(crate) fn is_fresh(root: &Path, conn: &Connection, key: &str) -> Result<bool> {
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
    let text = source::redact_source(key, &text);
    let facts = parsers.extract(key, &text)?;
    store::replace(
        tx,
        key,
        hash.as_bytes(),
        &source::chunks(&text, &facts),
        &facts,
    )?;
    report.changed += 1;
    Ok(())
}

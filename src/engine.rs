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
    conn: Connection,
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
        self.check_root()?;
        context::validate_budget(budget)?;
        let snapshot = self.conn.unchecked_transaction()?;
        let ranked = context::retrieve(&snapshot, query, mode)?;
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
        if !is_fresh(&self.root, &snapshot, path)? {
            return Ok(None);
        }
        let mut facts = store::facts(&snapshot, path)?;
        for edge in &mut facts.dependencies {
            for candidate in syntax::candidates(path, &edge.kind, &edge.target) {
                if is_fresh(&self.root, &snapshot, &candidate)? {
                    edge.resolved_path = Some(candidate);
                    break;
                }
            }
        }
        snapshot.commit()?;
        Ok(Some(facts))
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

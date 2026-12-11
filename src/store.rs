use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::{path::Path, time::Duration};

use crate::engine::{Edge, FileFacts, Memory, MemoryKind, Symbol};

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS scope (
    id INTEGER PRIMARY KEY CHECK(id = 1),
    root TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS files (
    path TEXT PRIMARY KEY,
    hash BLOB NOT NULL CHECK(length(hash) = 32)
);
CREATE TABLE IF NOT EXISTS chunks (
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    first_line INTEGER NOT NULL,
    last_line INTEGER NOT NULL,
    body TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS chunks_by_path ON chunks(path);
CREATE VIRTUAL TABLE IF NOT EXISTS search USING fts5(path, body, tokenize='unicode61');
INSERT INTO search(search, rank) VALUES('secure-delete', 1);
CREATE TRIGGER IF NOT EXISTS chunks_insert AFTER INSERT ON chunks BEGIN
    INSERT INTO search(rowid, path, body) VALUES (new.id, new.path, new.body);
END;
CREATE TRIGGER IF NOT EXISTS chunks_delete AFTER DELETE ON chunks BEGIN
    DELETE FROM search WHERE rowid = old.id;
END;
CREATE TABLE IF NOT EXISTS symbols (
    path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    first_line INTEGER NOT NULL,
    last_line INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS symbols_by_path ON symbols(path);
CREATE TABLE IF NOT EXISTS edges (
    path TEXT NOT NULL REFERENCES files(path) ON DELETE CASCADE,
    target TEXT NOT NULL,
    kind TEXT NOT NULL,
    line INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS edges_by_path ON edges(path);
CREATE TABLE IF NOT EXISTS memory (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    kind TEXT NOT NULL CHECK(kind IN ('session','architecture','decision','error')),
    session TEXT,
    title TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS memory_by_scope ON memory(kind, session, id);
"#;

pub(crate) struct Chunk {
    pub path: String,
    pub first_line: usize,
    pub last_line: usize,
    pub body: String,
}

pub(crate) fn open(path: &Path, root: &str) -> Result<Connection> {
    #[cfg(unix)]
    {
        use std::{
            fs,
            io::ErrorKind,
            os::unix::fs::{OpenOptionsExt, PermissionsExt},
        };
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error).context("create private repository database"),
        }
        ensure!(
            fs::symlink_metadata(path)?.permissions().mode() & 0o077 == 0,
            "repository database permissions must grant access only to its owner"
        );
    }
    let mut conn = Connection::open(path).context("open repository database")?;
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "secure_delete", "ON")?;
    let tx = begin(&mut conn)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(version <= 1, "database schema is newer than this RepoMind");
    if version == 0 {
        tx.execute_batch(SCHEMA)?;
        tx.execute("INSERT INTO scope (id, root) VALUES (1, ?1)", [root])?;
        tx.pragma_update(None, "user_version", 1)?;
    }
    let owner: String =
        tx.query_row("SELECT root FROM scope WHERE id = 1", [], |row| row.get(0))?;
    ensure!(owner == root, "database belongs to a different worktree");
    tx.commit()?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(conn)
}

pub(crate) fn begin(conn: &mut Connection) -> Result<Transaction<'_>> {
    Ok(conn.transaction_with_behavior(TransactionBehavior::Immediate)?)
}

pub(crate) fn file_paths(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT path FROM files")?;
    Ok(stmt
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn hash(conn: &Connection, path: &str) -> Result<Option<Vec<u8>>> {
    Ok(conn
        .query_row("SELECT hash FROM files WHERE path = ?1", [path], |row| {
            row.get(0)
        })
        .optional()?)
}

pub(crate) fn remove(tx: &Transaction<'_>, path: &str) -> Result<usize> {
    Ok(tx.execute("DELETE FROM files WHERE path = ?1", [path])?)
}

pub(crate) fn replace(
    tx: &Transaction<'_>,
    path: &str,
    hash: &[u8; 32],
    chunks: &[(usize, usize, String)],
    facts: &FileFacts,
) -> Result<()> {
    remove(tx, path)?;
    tx.execute(
        "INSERT INTO files (path, hash) VALUES (?1, ?2)",
        params![path, hash.as_slice()],
    )?;
    let mut chunk = tx.prepare_cached(
        "INSERT INTO chunks (path, first_line, last_line, body) VALUES (?1, ?2, ?3, ?4)",
    )?;
    for (first, last, body) in chunks {
        chunk.execute(params![path, first, last, body])?;
    }
    let mut symbol = tx.prepare_cached(
        "INSERT INTO symbols (path, name, kind, first_line, last_line) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for entry in &facts.symbols {
        symbol.execute(params![
            path,
            entry.name,
            entry.kind,
            entry.first_line,
            entry.last_line
        ])?;
    }
    let mut edge =
        tx.prepare_cached("INSERT INTO edges (path, target, kind, line) VALUES (?1, ?2, ?3, ?4)")?;
    for entry in &facts.dependencies {
        edge.execute(params![path, entry.target, entry.kind, entry.line])?;
    }
    Ok(())
}

pub(crate) fn chunks(conn: &Connection, query: &str, limit: usize) -> Result<Vec<Chunk>> {
    let mut stmt = conn.prepare_cached(
        "SELECT c.path, c.first_line, c.last_line, c.body FROM search
         JOIN chunks c ON c.id = search.rowid
         WHERE search MATCH ?1 ORDER BY bm25(search, 2.0, 1.0), search.rowid LIMIT ?2",
    )?;
    Ok(stmt
        .query_map(params![query, limit], |row| {
            Ok(Chunk {
                path: row.get(0)?,
                first_line: row.get(1)?,
                last_line: row.get(2)?,
                body: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn facts(conn: &Connection, path: &str) -> Result<FileFacts> {
    let mut symbols = conn.prepare_cached(
        "SELECT name, kind, first_line, last_line FROM symbols WHERE path=?1 ORDER BY first_line, name",
    )?;
    let mut edges = conn.prepare_cached(
        "SELECT target, kind, line FROM edges WHERE path=?1 ORDER BY line, target",
    )?;
    Ok(FileFacts {
        symbols: symbols
            .query_map([path], |row| {
                Ok(Symbol {
                    name: row.get(0)?,
                    kind: row.get(1)?,
                    first_line: row.get(2)?,
                    last_line: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?,
        dependencies: edges
            .query_map([path], |row| {
                Ok(Edge {
                    target: row.get(0)?,
                    kind: row.get(1)?,
                    line: row.get(2)?,
                    resolved_path: None,
                })
            })?
            .collect::<rusqlite::Result<_>>()?,
    })
}

pub(crate) fn remember(
    tx: &Transaction<'_>,
    kind: MemoryKind,
    session: Option<&str>,
    title: &str,
    body: &str,
) -> Result<i64> {
    tx.execute(
        "INSERT INTO memory (kind, session, title, body) VALUES (?1, ?2, ?3, ?4)",
        params![kind.as_str(), session, title, body],
    )?;
    Ok(tx.last_insert_rowid())
}

pub(crate) fn recall(
    conn: &Connection,
    kind: Option<MemoryKind>,
    session: Option<&str>,
    limit: usize,
) -> Result<Vec<Memory>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, kind, session, title, body, created_at FROM memory
         WHERE (?1 IS NULL OR kind = ?1)
           AND (session IS NULL OR session = ?2)
         ORDER BY id DESC LIMIT ?3",
    )?;
    Ok(stmt
        .query_map(
            params![kind.map(MemoryKind::as_str), session, limit],
            |row| {
                let kind: String = row.get(1)?;
                let kind = MemoryKind::from_db(&kind).ok_or(rusqlite::Error::InvalidQuery)?;
                Ok(Memory {
                    id: row.get(0)?,
                    kind,
                    session: row.get(2)?,
                    title: row.get(3)?,
                    body: row.get(4)?,
                    created_at: row.get(5)?,
                })
            },
        )?
        .collect::<rusqlite::Result<_>>()?)
}

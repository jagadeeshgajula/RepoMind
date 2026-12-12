use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use std::{path::Path, time::Duration};

use crate::engine::{Edge, FileFacts, IndexStatus, Memory, MemoryKind, Symbol, SymbolMatch};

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

const SCHEMA_V2: &str = r#"
CREATE INDEX IF NOT EXISTS symbols_by_name ON symbols(lower(name));
CREATE TABLE IF NOT EXISTS state (
    key TEXT PRIMARY KEY,
    value INTEGER NOT NULL
);
"#;

const SCHEMA_VERSION: i64 = 2;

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
    ensure!(
        version <= SCHEMA_VERSION,
        "database schema is newer than this RepoMind"
    );
    if version == 0 {
        tx.execute_batch(SCHEMA)?;
        tx.execute("INSERT INTO scope (id, root) VALUES (1, ?1)", [root])?;
    }
    if version < SCHEMA_VERSION {
        tx.execute_batch(SCHEMA_V2)?;
        // v2 extracts multi-line Rust use groups, so existing files are parsed again.
        tx.execute("UPDATE files SET hash = zeroblob(32)", [])?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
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

/// Best-ranked chunks matching an FTS expression whose paths pass `keep`.
/// A filtered query scans past excluded paths instead of spending its limit on them.
pub(crate) fn chunks(
    conn: &Connection,
    query: &str,
    limit: usize,
    keep: Option<&dyn Fn(&str) -> bool>,
) -> Result<Vec<Chunk>> {
    let mut stmt = conn.prepare_cached(
        "SELECT c.path, c.first_line, c.last_line, c.body FROM search
         JOIN chunks c ON c.id = search.rowid
         WHERE search MATCH ?1 ORDER BY bm25(search, 2.0, 1.0), search.rowid LIMIT ?2",
    )?;
    let sql_limit = if keep.is_some() { -1 } else { limit as i64 };
    let mut chunks = Vec::new();
    for chunk in stmt.query_map(params![query, sql_limit], |row| {
        Ok(Chunk {
            path: row.get(0)?,
            first_line: row.get(1)?,
            last_line: row.get(2)?,
            body: row.get(3)?,
        })
    })? {
        let chunk = chunk?;
        if keep.is_none_or(|keep| keep(&chunk.path)) {
            chunks.push(chunk);
            if chunks.len() == limit {
                break;
            }
        }
    }
    Ok(chunks)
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
    terms: &[String],
    limit: usize,
) -> Result<Vec<Memory>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id, kind, session, title, body, created_at FROM memory
         WHERE (?1 IS NULL OR kind = ?1)
           AND (session IS NULL OR session = ?2)
         ORDER BY id DESC",
    )?;
    let rows = stmt.query_map(params![kind.map(MemoryKind::as_str), session], |row| {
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
    })?;
    let mut notes = Vec::new();
    for note in rows {
        let note = note?;
        if !terms.is_empty() {
            let text = format!("{}\n{}", note.title, note.body).to_lowercase();
            if !terms.iter().all(|term| text.contains(term.as_str())) {
                continue;
            }
        }
        notes.push(note);
        if notes.len() == limit {
            break;
        }
    }
    Ok(notes)
}

pub(crate) fn forget(tx: &Transaction<'_>, id: i64, session: Option<&str>) -> Result<bool> {
    Ok(tx.execute(
        "DELETE FROM memory WHERE id = ?1 AND (session IS NULL OR session = ?2)",
        params![id, session],
    )? == 1)
}

pub(crate) fn mark_refreshed(tx: &Transaction<'_>, key: &str) -> Result<()> {
    tx.execute(
        "INSERT INTO state (key, value) VALUES (?1, unixepoch())
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        [key],
    )?;
    Ok(())
}

pub(crate) fn status(conn: &Connection) -> Result<IndexStatus> {
    let state = |key: &str| -> Result<Option<i64>> {
        Ok(conn
            .query_row("SELECT value FROM state WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()?)
    };
    let mut status = conn.query_row(
        "SELECT (SELECT count(*) FROM files), (SELECT count(*) FROM chunks),
                (SELECT count(*) FROM symbols), (SELECT count(*) FROM edges),
                (SELECT count(*) FROM memory WHERE session IS NULL)",
        [],
        |row| {
            Ok(IndexStatus {
                files: row.get(0)?,
                chunks: row.get(1)?,
                symbols: row.get(2)?,
                dependencies: row.get(3)?,
                shared_notes: row.get(4)?,
                ..IndexStatus::default()
            })
        },
    )?;
    status.schema_version = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    status.last_full_refresh = state("last_full_refresh")?;
    status.last_refresh = state("last_refresh")?;
    Ok(status)
}

/// Exact-case matches first, then case-insensitive, prefix, and substring matches.
/// SQLite folds only ASCII case, so both sides are folded in SQL.
pub(crate) fn symbols_named(
    conn: &Connection,
    name: &str,
    kind: Option<&str>,
    limit: usize,
    mut keep: impl FnMut(&str) -> Result<bool>,
) -> Result<Vec<SymbolMatch>> {
    let escaped = name
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let mut stmt = conn.prepare_cached(
        r"SELECT path, name, kind, first_line, last_line,
                CASE WHEN name = ?1 THEN 0
                     WHEN lower(name) = lower(?1) THEN 1
                     WHEN lower(name) LIKE lower(?2) || '%' ESCAPE '\' THEN 2
                     ELSE 3 END AS rank
         FROM symbols
         WHERE lower(name) LIKE '%' || lower(?2) || '%' ESCAPE '\' AND (?3 IS NULL OR kind = ?3)
         ORDER BY rank, length(name), path, first_line",
    )?;
    let mut rows = stmt.query(params![name, escaped, kind])?;
    let mut matches = Vec::new();
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        if keep(&path)? {
            matches.push(SymbolMatch {
                path,
                name: row.get(1)?,
                kind: row.get(2)?,
                first_line: row.get(3)?,
                last_line: row.get(4)?,
            });
            if matches.len() == limit {
                break;
            }
        }
    }
    Ok(matches)
}

/// Chunks containing definitions named by the terms, exact-case matches first.
pub(crate) fn definitions(
    conn: &Connection,
    terms: &[String],
    limit: usize,
    keep: Option<&dyn Fn(&str) -> bool>,
) -> Result<Vec<Chunk>> {
    let mut stmt = conn.prepare_cached(
        "SELECT c.path, c.first_line, c.last_line, c.body
         FROM symbols s JOIN chunks c
           ON c.path = s.path AND c.first_line <= s.first_line AND c.last_line >= s.first_line
         WHERE lower(s.name) = lower(?1)
         ORDER BY s.name = ?1 DESC, c.path, c.first_line LIMIT ?2",
    )?;
    let sql_limit = if keep.is_some() { -1 } else { limit as i64 };
    let mut chunks = Vec::new();
    for term in terms {
        let start = chunks.len();
        let mut rows = stmt.query(params![term, sql_limit])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if keep.is_none_or(|keep| keep(&path)) {
                chunks.push(Chunk {
                    path,
                    first_line: row.get(1)?,
                    last_line: row.get(2)?,
                    body: row.get(3)?,
                });
                if chunks.len() - start == limit {
                    break;
                }
            }
        }
    }
    Ok(chunks)
}

pub(crate) fn all_edges(conn: &Connection) -> Result<Vec<(String, Edge)>> {
    let mut stmt =
        conn.prepare_cached("SELECT path, target, kind, line FROM edges ORDER BY path, line")?;
    Ok(stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                Edge {
                    target: row.get(1)?,
                    kind: row.get(2)?,
                    line: row.get(3)?,
                    resolved_path: None,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn all_symbols(conn: &Connection) -> Result<Vec<(String, Symbol)>> {
    let mut stmt = conn.prepare_cached(
        "SELECT path, name, kind, first_line, last_line FROM symbols
         ORDER BY path, first_line, last_line DESC, name",
    )?;
    Ok(stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                Symbol {
                    name: row.get(1)?,
                    kind: row.get(2)?,
                    first_line: row.get(3)?,
                    last_line: row.get(4)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?)
}

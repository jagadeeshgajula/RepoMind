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

const SCHEMA_VERSION: i64 = 4;
const DERIVED_VERSION: i64 = 4;

pub(crate) fn check_format(conn: &Connection) -> Result<()> {
    let schema: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        schema == SCHEMA_VERSION,
        "repository format changed; restart RepoMind"
    );
    let derived: i64 = conn.query_row(
        "SELECT revision FROM derived_format WHERE id=1",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        derived == DERIVED_VERSION,
        "repository index format changed; restart RepoMind"
    );
    Ok(())
}

pub(crate) struct Chunk {
    pub id: i64,
    pub path: String,
    pub first_line: usize,
    pub last_line: usize,
    pub body: String,
    pub anchor: Option<usize>,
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
    // Old processes cannot execute the migration's write guards because they
    // have never registered this connection-local function.
    conn.create_scalar_function(
        "repomind_writer_revision",
        0,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8,
        |_| Ok(DERIVED_VERSION),
    )?;
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "secure_delete", "ON")?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    ensure!(
        version <= SCHEMA_VERSION,
        "database schema is newer than this RepoMind"
    );
    if version == 0 {
        tx.execute_batch(SCHEMA)?;
        tx.execute("INSERT INTO scope (id, root) VALUES (1, ?1)", [root])?;
        tx.pragma_update(None, "user_version", 1)?;
    }
    let owner: String =
        tx.query_row("SELECT root FROM scope WHERE id = 1", [], |row| row.get(0))?;
    ensure!(owner == root, "database belongs to a different worktree");
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS derived_format (
        id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL);
        INSERT OR IGNORE INTO derived_format VALUES(1, 0);",
    )?;
    let derived: i64 = tx.query_row(
        "SELECT revision FROM derived_format WHERE id=1",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        derived <= DERIVED_VERSION,
        "repository index was created by a newer RepoMind"
    );
    if derived != DERIVED_VERSION {
        tx.execute(
            "UPDATE derived_format SET revision=?1 WHERE id=1",
            [DERIVED_VERSION],
        )?;
        tx.execute("DELETE FROM files", [])?;
    }
    if version < 3 {
        tx.execute_batch(
            "DROP TRIGGER chunks_insert;
             DROP TRIGGER chunks_delete;
             DROP TABLE search;
             ALTER TABLE chunks ADD COLUMN split_terms TEXT NOT NULL DEFAULT '';
             CREATE VIRTUAL TABLE search USING fts5(path, body, split_terms, tokenize='unicode61');
             INSERT INTO search(search, rank) VALUES('secure-delete', 1);
             CREATE TRIGGER chunks_insert AFTER INSERT ON chunks BEGIN
                 INSERT INTO search(rowid, path, body, split_terms)
                 VALUES(new.id, new.path, new.body, new.split_terms);
             END;
             CREATE TRIGGER chunks_delete AFTER DELETE ON chunks BEGIN
                 DELETE FROM search WHERE rowid = old.id;
             END;",
        )?;
    }
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS superseded_notes (
           id INTEGER PRIMARY KEY REFERENCES memory(id) ON DELETE CASCADE,
           replacement INTEGER NOT NULL
         );",
    )?;
    for table in [
        "files",
        "chunks",
        "symbols",
        "edges",
        "memory",
        "superseded_notes",
    ] {
        for operation in ["INSERT", "UPDATE", "DELETE"] {
            tx.execute_batch(&format!(
                "CREATE TRIGGER IF NOT EXISTS guard_{table}_{operation}
                 BEFORE {operation} ON {table} BEGIN
                 SELECT CASE WHEN repomind_writer_revision() !=
                    (SELECT revision FROM derived_format WHERE id=1)
                 THEN RAISE(ABORT, 'repository index format changed') END; END;"
            ))?;
        }
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS symbols_by_name ON symbols(name, path, first_line);",
    )?;
    tx.commit()?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    Ok(conn)
}

pub(crate) fn begin(conn: &mut Connection) -> Result<Transaction<'_>> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    check_format(&tx)?;
    Ok(tx)
}

pub(crate) fn file_paths(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT path FROM files")?;
    Ok(stmt
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn imports(conn: &Connection) -> Result<Vec<(String, Edge)>> {
    let mut statement = conn
        .prepare("SELECT path, target, kind, line FROM edges ORDER BY path, line, target, kind")?;
    Ok(statement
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
        "INSERT INTO chunks (path, first_line, last_line, body, split_terms) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for (first, last, body) in chunks {
        let split_terms = crate::context::identifier_parts(body)
            .into_iter()
            .collect::<Vec<_>>()
            .join(" ");
        chunk.execute(params![path, first, last, body, split_terms])?;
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

const PATH_FILTER: &str =
    "AND (?3 = '[]' OR EXISTS (SELECT 1 FROM json_each(?3) WHERE c.path GLOB value))
     AND NOT EXISTS (SELECT 1 FROM json_each(?4) WHERE c.path GLOB value)";

pub(crate) fn chunks(
    conn: &Connection,
    query: &str,
    limit: usize,
    filters: &(String, String),
) -> Result<Vec<Chunk>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT c.path, c.first_line, c.last_line, c.body, c.id FROM search
         JOIN chunks c ON c.id = search.rowid
         WHERE search MATCH ?1 {PATH_FILTER}
         ORDER BY bm25(search, 2.0, 1.0, 0.4), search.rowid LIMIT ?2",
    ))?;
    Ok(stmt
        .query_map(params![query, limit, filters.0, filters.1], |row| {
            Ok(Chunk {
                path: row.get(0)?,
                first_line: row.get(1)?,
                last_line: row.get(2)?,
                body: row.get(3)?,
                id: row.get(4)?,
                anchor: None,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn definitions(
    conn: &Connection,
    name: &str,
    limit: usize,
    filters: &(String, String),
) -> Result<Vec<Chunk>> {
    let mut statement = conn.prepare_cached(&format!(
        "SELECT c.path, c.first_line, c.last_line, c.body, MIN(s.first_line), c.id
         FROM symbols s JOIN chunks c ON c.path = s.path
         AND c.last_line >= s.first_line AND c.first_line <= s.last_line
         WHERE s.name = ?1 {PATH_FILTER} GROUP BY c.id ORDER BY c.path, c.first_line, c.id LIMIT ?2",
    ))?;
    Ok(statement
        .query_map(params![name, limit, filters.0, filters.1], |row| {
            Ok(Chunk {
                path: row.get(0)?,
                first_line: row.get(1)?,
                last_line: row.get(2)?,
                body: row.get(3)?,
                anchor: Some(row.get(4)?),
                id: row.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

pub(crate) fn facts(conn: &Connection, path: &str) -> Result<FileFacts> {
    facts_slice(conn, path, 0, 0, i64::MAX)
}

pub(crate) fn facts_slice(
    conn: &Connection,
    path: &str,
    symbol_offset: usize,
    edge_offset: usize,
    limit: i64,
) -> Result<FileFacts> {
    let mut symbols = conn.prepare_cached(
        "SELECT name, kind, first_line, last_line FROM symbols WHERE path=?1
         ORDER BY first_line, name, kind, last_line, rowid LIMIT ?2 OFFSET ?3",
    )?;
    let mut edges = conn.prepare_cached(
        "SELECT target, kind, line FROM edges WHERE path=?1
         ORDER BY line, target, kind, rowid LIMIT ?2 OFFSET ?3",
    )?;
    Ok(FileFacts {
        symbols: symbols
            .query_map(params![path, limit, symbol_offset], |row| {
                Ok(Symbol {
                    name: row.get(0)?,
                    kind: row.get(1)?,
                    first_line: row.get(2)?,
                    last_line: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?,
        dependencies: edges
            .query_map(params![path, limit, edge_offset], |row| {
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
           AND NOT EXISTS (SELECT 1 FROM superseded_notes s WHERE s.id=memory.id)
         ORDER BY id DESC LIMIT ?3",
    )?;
    Ok(stmt
        .query_map(
            params![kind.map(MemoryKind::as_str), session, limit],
            crate::memory::decode,
        )?
        .collect::<rusqlite::Result<_>>()?)
}

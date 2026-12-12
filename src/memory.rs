use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::{Memory, MemoryKind, source};

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoryQuery {
    pub kind: Option<MemoryKind>,
    pub session: Option<String>,
    pub query: Option<String>,
    pub before_id: Option<i64>,
    pub limit: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct MemoryPage {
    pub notes: Vec<Memory>,
    pub next_before_id: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryScope {
    Shared,
    Session(String),
}

impl MemoryScope {
    pub(crate) fn session(&self) -> Result<Option<&str>> {
        match self {
            Self::Shared => Ok(None),
            Self::Session(id) => {
                source::valid_session(Some(id))?;
                Ok(Some(id))
            }
        }
    }
}

pub(crate) fn decode(row: &Row<'_>) -> rusqlite::Result<Memory> {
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
}

pub(crate) fn page(conn: &Connection, filter: &MemoryQuery) -> Result<MemoryPage> {
    let limit = filter.limit.unwrap_or(20);
    ensure!((1..=50).contains(&limit), "memory limit must be 1 to 50");
    ensure!(
        filter.before_id.is_none_or(|id| id > 0),
        "invalid note cursor"
    );
    ensure!(
        filter
            .query
            .as_ref()
            .is_none_or(|q| !q.trim().is_empty() && q.len() <= 1024),
        "memory query must contain 1 to 1024 bytes"
    );
    source::valid_session(filter.session.as_deref())?;
    let mut statement = conn.prepare_cached(
        "SELECT id, kind, session, title, body, created_at FROM memory
         WHERE (?1 IS NULL OR kind=?1) AND (session IS NULL OR session=?2)
           AND (?3 IS NULL OR id < ?3)
           AND (?4 IS NULL OR instr(lower(title),lower(?4))>0 OR instr(lower(body),lower(?4))>0)
           AND NOT EXISTS (SELECT 1 FROM superseded_notes s WHERE s.id=memory.id)
         ORDER BY id DESC LIMIT ?5",
    )?;
    let rows = statement.query_map(
        params![
            filter.kind.map(MemoryKind::as_str),
            filter.session,
            filter.before_id,
            filter.query.as_deref().map(str::trim),
            limit + 1
        ],
        decode,
    )?;
    let mut page = MemoryPage {
        notes: Vec::new(),
        next_before_id: None,
    };
    // Reserve room for the cursor and JSON delimiters in addition to escaped note text.
    let mut bytes = 128;
    for row in rows {
        let mut note = row?;
        note.body.truncate(source::char_boundary(&note.body, 256));
        bytes += serde_json::to_vec(&note)?.len() + 1;
        if page.notes.len() == limit || bytes > 16_384 {
            page.next_before_id = page.notes.last().map(|last| last.id);
            break;
        }
        page.notes.push(note);
    }
    Ok(page)
}

pub(crate) fn get(conn: &Connection, id: i64, session: Option<&str>) -> Result<Option<Memory>> {
    source::valid_session(session)?;
    Ok(conn
        .query_row(
            "SELECT id, kind, session, title, body, created_at FROM memory
         WHERE id=?1 AND (session IS NULL OR session=?2)",
            params![id, session],
            decode,
        )
        .optional()?)
}

pub(crate) fn forget(tx: &Transaction<'_>, id: i64, scope: &MemoryScope) -> Result<bool> {
    Ok(tx.execute(
        "DELETE FROM memory WHERE id=?1 AND session IS ?2",
        params![id, scope.session()?],
    )? != 0)
}

pub(crate) fn supersede(
    tx: &Transaction<'_>,
    id: i64,
    newer_id: i64,
    scope: &MemoryScope,
) -> Result<bool> {
    ensure!(
        id > 0 && newer_id > id,
        "replacement note must have a newer ID"
    );
    Ok(tx.execute(
        "INSERT OR IGNORE INTO superseded_notes (id, replacement)
         SELECT earlier.id, later.id FROM memory earlier JOIN memory later ON later.id=?2
         WHERE earlier.id=?1 AND earlier.session IS ?3 AND later.session IS ?3
           AND earlier.kind=later.kind",
        params![id, newer_id, scope.session()?],
    )? != 0)
}

pub(crate) fn retention(
    conn: &Connection,
    scope: &MemoryScope,
    before: i64,
    apply: bool,
) -> Result<usize> {
    ensure!(
        before > 0,
        "retention cutoff must be a positive Unix timestamp"
    );
    let session = scope.session()?;
    if apply {
        Ok(conn.execute(
            "DELETE FROM memory WHERE session IS ?1 AND created_at < ?2",
            params![session, before],
        )?)
    } else {
        Ok(conn.query_row(
            "SELECT count(*) FROM memory WHERE session IS ?1 AND created_at < ?2",
            params![session, before],
            |row| row.get(0),
        )?)
    }
}

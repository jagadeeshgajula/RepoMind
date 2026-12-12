use anyhow::{Result, ensure};
use rusqlite::Connection;
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    path::Path,
};

use crate::{engine::is_fresh, source, store, syntax};

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct Import {
    pub importer: String,
    pub target: String,
    pub line: usize,
    pub kind: String,
}

#[derive(Debug, Serialize)]
pub struct AffectedFile {
    pub path: String,
    pub depth: usize,
    pub witness: Vec<Import>,
}

#[derive(Debug, Serialize)]
pub struct Impact {
    pub affected: Vec<AffectedFile>,
    pub unavailable_inputs: Vec<String>,
    pub truncated: bool,
}

pub(crate) fn resolve(
    root: &Path,
    conn: &Connection,
    paths: &[String],
    verified: &mut HashMap<String, bool>,
) -> Result<Option<String>> {
    for path in paths {
        if fresh(root, conn, path, verified)? {
            return Ok(Some(path.clone()));
        }
    }
    Ok(None)
}

pub(crate) fn fresh(
    root: &Path,
    conn: &Connection,
    path: &str,
    verified: &mut HashMap<String, bool>,
) -> Result<bool> {
    if let Some(value) = verified.get(path) {
        return Ok(*value);
    }
    let value = is_fresh(root, conn, path)?;
    verified.insert(path.to_owned(), value);
    Ok(value)
}

pub(crate) fn impact(
    root: &Path,
    conn: &Connection,
    inputs: &[String],
    depth: usize,
    limit: usize,
) -> Result<Impact> {
    ensure!((1..=8).contains(&depth), "depth must be 1 to 8");
    ensure!((1..=200).contains(&limit), "limit must be 1 to 200");
    ensure!((1..=64).contains(&inputs.len()), "provide 1 to 64 paths");
    let mut verified = HashMap::new();
    let mut visited = BTreeSet::new();
    let mut pending = VecDeque::new();
    let mut result = Impact {
        affected: Vec::new(),
        unavailable_inputs: Vec::new(),
        truncated: false,
    };
    for path in inputs.iter().collect::<BTreeSet<_>>() {
        ensure!(
            path.len() <= 4096 && source::path(root, path).is_some(),
            "invalid repository path"
        );
        if fresh(root, conn, path, &mut verified)? {
            visited.insert(path.clone());
            pending.push_back((path.clone(), Vec::new()));
        } else {
            result.unavailable_inputs.push(path.clone());
        }
    }
    if pending.is_empty() {
        return Ok(result);
    }
    // An edge can resolve differently after a target is added or ignored even when
    // the importer has not changed. Index candidate paths for this read snapshot.
    let mut by_candidate: HashMap<String, Vec<usize>> = HashMap::new();
    let mut imports = Vec::new();
    for (importer, edge) in store::imports(conn)? {
        let paths = syntax::candidates(root, &importer, &edge.kind, &edge.target);
        if paths.is_empty() {
            continue;
        }
        for path in &paths {
            by_candidate
                .entry(path.clone())
                .or_default()
                .push(imports.len());
        }
        imports.push((importer, edge, paths));
    }
    while let Some((target, witness)) = pending.pop_front() {
        for index in by_candidate.get(&target).into_iter().flatten() {
            let (importer, edge, paths) = &imports[*index];
            if visited.contains(importer)
                || !fresh(root, conn, importer, &mut verified)?
                || resolve(root, conn, paths, &mut verified)?.as_deref() != Some(target.as_str())
            {
                continue;
            }
            if result.affected.len() == limit {
                result.truncated = true;
                return Ok(result);
            }
            visited.insert(importer.clone());
            let mut chain = witness.clone();
            chain.push(Import {
                importer: importer.clone(),
                target: target.clone(),
                line: edge.line,
                kind: edge.kind.clone(),
            });
            if chain.len() < depth {
                pending.push_back((importer.clone(), chain.clone()));
            }
            result.affected.push(AffectedFile {
                path: importer.clone(),
                depth: chain.len(),
                witness: chain,
            });
        }
    }
    Ok(result)
}

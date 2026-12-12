use crate::engine::FileFacts;
use anyhow::{Context, Result, ensure};
use ignore::WalkBuilder;
use regex::{Regex, RegexSet};
use std::{
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

const MAX_SOURCE_BYTES: u64 = 512 * 1024;
const MAX_LINE_BYTES: usize = 2_048;
const MAX_CHUNK_BYTES: usize = 4_096;
const MAX_CHUNK_LINES: usize = 24;

static GENERIC_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:[a-z0-9_-]*[_-])?(?:api[_-]?key|access[_-]?key(?:[_-]?id)?|private[_-]?key|client[_-]?secret|secret|password|passwd|auth[_-]?token|access[_-]?token|refresh[_-]?token|token)(?:[_-][a-z0-9_-]+)?\x22?\x27?\s*[:=]\s*\S").expect("valid assignment pattern")
});
static SECRET_LINES: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"(?i)\b(?:authorization\s*:\s*)?(?:bearer|basic)\s+[a-z0-9+/._=-]{12,}",
        r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
        r"\b(?:gh[pousr]_[A-Za-z0-9]{16,}|github_pat_[A-Za-z0-9_]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|sk-(?:proj-)?[A-Za-z0-9_-]{12,}|npm_[A-Za-z0-9]{20,}|AIza[A-Za-z0-9_-]{30,})\b",
        r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b",
        r"(?i)\b[a-z][a-z0-9+.-]*://[^/\s:@]+:[^/\s@]+@",
    ]).expect("valid redaction patterns")
});
static CODE_TYPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?P<name>\b[A-Za-z_][A-Za-z0-9_]*):\s*(?:&(?:mut\s+)?str|String|bool|usize|u32|u64|i32|i64)\s*[,)}]").expect("valid type annotation pattern")
});
static PRIVATE_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"-----BEGIN [A-Z0-9 ]{0,48}PRIVATE KEY(?:-----|[ \t]*$)")
        .expect("valid private key header")
});

fn secret_line(line: &str, typed_source: bool) -> bool {
    SECRET_LINES.is_match(line)
        || GENERIC_SECRET.find_iter(line).any(|secret| {
            !typed_source
                || !CODE_TYPE
                    .captures_at(line, secret.start())
                    .is_some_and(|annotation| {
                        annotation
                            .name("name")
                            .is_some_and(|name| name.start() == secret.start())
                    })
        })
}
static MULTILINE_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:[a-z0-9_-]*[_-])?(?:api[_-]?key|private[_-]?key|client[_-]?secret|secret|password|auth[_-]?token|access[_-]?token|refresh[_-]?token|token)["']?\s*[:=]\s*(?:"""|'''|\x60[^\x60]*$|[>|][+\-]?\s*$)"#)
        .expect("valid multiline redaction pattern")
});

pub(crate) fn blocked_name(name: &str) -> bool {
    let carries_secret = secret_line(name, false);
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        ".git"
            | ".hg"
            | ".svn"
            | ".ssh"
            | ".aws"
            | ".gnupg"
            | ".config"
            | ".cargo-cache"
            | ".repomind"
            | ".codex"
            | ".claude"
            | ".cursor"
            | ".mcp.json"
            | "mcp.json"
            | "node_modules"
            | "target"
            | ".venv"
            | "__pycache__"
            | ".npmrc"
            | ".pypirc"
            | ".netrc"
            | "_netrc"
            | ".git-credentials"
            | ".envrc"
            | "credentials"
            | "secrets"
            | "id_rsa"
            | "id_dsa"
            | "id_ed25519"
            | "id_ecdsa"
    ) || name.starts_with(".env")
        || name
            .split('.')
            .next()
            .is_some_and(|stem| matches!(stem, "secret" | "secrets" | "credentials"))
        || [
            ".pem",
            ".key",
            ".p12",
            ".pfx",
            ".jks",
            ".keystore",
            ".kdbx",
            ".sqlite",
            ".sqlite3",
            ".db",
        ]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || carries_secret
}

pub(crate) fn marker_present(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn redirects(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Windows junctions and symlinks are both reparse points.
        metadata.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
}

pub(crate) fn small_text(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || redirects(&meta) || meta.len() > 8_192 {
        return None;
    }
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(8_193)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() <= 8_192).then_some(text)
}

fn walk(root: &Path, target: Option<PathBuf>) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .hidden(false)
        .follow_links(false)
        .require_git(false)
        .add_custom_ignore_filename(".repomindignore");
    builder.filter_entry({
        let root = root.to_owned();
        move |entry| {
            entry.path() == root
                || (entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| !blocked_name(name))
                    && target
                        .as_ref()
                        .is_none_or(|target| target.starts_with(entry.path()))
                    && !(entry.file_type().is_some_and(|kind| kind.is_dir())
                        && (marker_present(&entry.path().join(".git"))
                            || (cfg!(windows)
                                && entry.metadata().is_ok_and(|metadata| redirects(&metadata))))))
        }
    });
    builder
}

pub(crate) fn keys(root: &Path) -> Result<Vec<String>> {
    let mut keys = Vec::new();
    for entry in walk(root, None).build() {
        let entry = entry.context("walk worktree")?;
        if let Some(key) =
            key(root, entry.path()).filter(|_| entry.file_type().is_some_and(|kind| kind.is_file()))
        {
            keys.push(key);
        }
    }
    keys.sort_unstable();
    Ok(keys)
}

pub(crate) fn visible(root: &Path, key: &str) -> Result<bool> {
    let Some(target) = path(root, key) else {
        return Ok(false);
    };
    for entry in walk(root, Some(target.clone())).build() {
        let entry = entry.context("evaluate source visibility")?;
        if entry.path() == target {
            return Ok(entry.file_type().is_some_and(|kind| kind.is_file()));
        }
    }
    Ok(false)
}

pub(crate) fn key(root: &Path, path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for part in path.strip_prefix(root).ok()?.components() {
        let Component::Normal(name) = part else {
            return None;
        };
        let name = name.to_str()?;
        if blocked_name(name) || name.contains(['\\', ':', '\r', '\n']) {
            return None;
        }
        parts.push(name);
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

pub(crate) fn path(root: &Path, key: &str) -> Option<PathBuf> {
    if key.is_empty()
        || key.split('/').any(|part| {
            matches!(part, "" | "." | "..")
                || part.contains(['\\', ':', '\r', '\n'])
                || blocked_name(part)
        })
    {
        return None;
    }
    Some(
        key.split('/')
            .fold(root.to_owned(), |base, part| base.join(part)),
    )
}

pub(crate) fn read(root: &Path, key: &str) -> Result<Option<(blake3::Hash, String)>> {
    let Some(path) = path(root, key) else {
        return Ok(None);
    };
    let mut current = path.as_path();
    while current != root {
        let Some(metadata) = absent_at(fs::symlink_metadata(current))? else {
            return Ok(None);
        };
        if redirects(&metadata) || (current != path && marker_present(&current.join(".git"))) {
            return Ok(None);
        }
        if current == path && (!metadata.is_file() || metadata.len() > MAX_SOURCE_BYTES) {
            return Ok(None);
        }
        current = current.parent().context("invalid source path")?;
    }
    let Some(canonical) = absent_at(path.canonicalize())? else {
        return Ok(None);
    };
    if !canonical.starts_with(root) {
        return Ok(None);
    }
    let Some(file) = absent_at(File::open(&canonical))? else {
        return Ok(None);
    };
    let mut bytes = Vec::new();
    file.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_SOURCE_BYTES || bytes.contains(&0) {
        return Ok(None);
    }
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(None);
    };
    Ok(Some((blake3::hash(text.as_bytes()), text)))
}

fn absent_at<T>(result: io::Result<T>) -> Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn has_multiline_secret(text: &str) -> bool {
    text.lines()
        .any(|line| PRIVATE_KEY.is_match(line) || MULTILINE_SECRET.is_match(line))
}

pub(crate) fn redact(text: &str) -> String {
    redact_lines(text, false)
}

pub(crate) fn redact_source(path: &str, text: &str) -> String {
    redact_lines(text, path.ends_with(".rs"))
}

fn redact_lines(text: &str, typed_source: bool) -> String {
    let mut sanitized = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        if secret_line(line, typed_source) {
            sanitized.push_str("[REDACTED]");
            if line.ends_with('\n') {
                sanitized.push('\n');
            }
        } else {
            sanitized.push_str(line);
        }
    }
    sanitized
}

pub(crate) fn chunks(text: &str, facts: &FileFacts) -> Vec<(usize, usize, String)> {
    let mut chunks = Vec::new();
    let mut boundaries = std::collections::BTreeSet::new();
    let mut covered_through = 0;
    let mut symbols: Vec<_> = facts.symbols.iter().collect();
    symbols.sort_unstable_by_key(|symbol| (symbol.first_line, std::cmp::Reverse(symbol.last_line)));
    for symbol in symbols {
        if symbol.first_line > covered_through {
            boundaries.insert(symbol.first_line);
            boundaries.insert(symbol.last_line + 1);
            covered_through = symbol.last_line;
        }
    }
    let mut body = String::new();
    let mut first = 1;
    let mut last = 0;
    for (index, line) in text.lines().enumerate() {
        let line_number = index + 1;
        if !body.is_empty()
            && (body.len() + line.len() + 1 > MAX_CHUNK_BYTES
                || line_number - first >= MAX_CHUNK_LINES
                || boundaries.contains(&line_number))
        {
            chunks.push((first, last, std::mem::take(&mut body)));
        }
        if line.len() > MAX_LINE_BYTES {
            let mut remaining = line;
            while remaining.len() > MAX_LINE_BYTES {
                let end = char_boundary(remaining, MAX_LINE_BYTES);
                chunks.push((line_number, line_number, remaining[..end].to_owned() + "\n"));
                // Overlap retains a complete searchable spelling at fragment boundaries.
                remaining = &remaining[char_boundary(remaining, end - 256)..];
            }
            chunks.push((line_number, line_number, remaining.to_owned() + "\n"));
            continue;
        }
        if body.is_empty() {
            first = line_number;
        }
        body.push_str(line);
        body.push('\n');
        last = line_number;
    }
    if !body.is_empty() {
        chunks.push((first, last, body));
    }
    chunks
}

pub(crate) fn char_boundary(text: &str, limit: usize) -> usize {
    let mut end = text.len().min(limit);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

pub(crate) fn valid_memory(title: &str, body: &str, session: Option<&str>) -> Result<()> {
    ensure!(
        !title.trim().is_empty() && title.len() <= 256,
        "title must contain 1 to 256 bytes"
    );
    ensure!(
        !body.trim().is_empty() && body.len() <= 16_384,
        "body must contain 1 to 16384 bytes"
    );
    valid_session(session)?;
    ensure!(
        !has_multiline_secret(title) && !has_multiline_secret(body),
        "memory contains a sensitive multiline block"
    );
    Ok(())
}

pub(crate) fn valid_session(session: Option<&str>) -> Result<()> {
    if let Some(session) = session {
        ensure!(
            !session.is_empty()
                && session.len() <= 128
                && session
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
                && !secret_line(session, false),
            "invalid session identifier"
        );
    }
    Ok(())
}

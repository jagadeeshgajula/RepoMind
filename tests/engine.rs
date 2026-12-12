use anyhow::Result;
use repomind::{
    Engine, MemoryKind,
    context::{SearchMode, Tokenizer},
};
use std::{fs, path::Path};

#[test]
fn definitions_survive_reference_crowding_and_small_budgets() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir_all(root.join("src"))?;
    fs::create_dir_all(root.join("tests"))?;
    fs::write(
        root.join("src/pay.ts"),
        "export function settleInvoice() {\n".to_owned()
            + &"  // accounting detail\n".repeat(21)
            + "  return 1;\n}\n",
    )?;
    for number in 0..60 {
        fs::write(
            root.join(format!("tests/case{number}.test.ts")),
            "settleInvoice();\n".repeat(6),
        )?;
    }
    index.refresh()?;
    for budget in [450, 1200] {
        let pack = index.search(
            "settleInvoice",
            SearchMode::Hybrid,
            budget,
            Tokenizer::O200k,
        )?;
        assert_eq!(pack.citations[0].path, "src/pay.ts");
        assert_eq!(pack.citations[0].first_line, 1);
        assert!(pack.text.contains("export function settleInvoice"));
        assert_eq!(
            pack.tokens,
            tiktoken_rs::o200k_base_singleton()
                .encode_ordinary(&pack.text)
                .len()
        );
        assert!(pack.tokens <= budget);
    }
    fs::write(root.join("src/pay.ts"), "export function replaced() {}")?;
    assert!(
        !index
            .search("settleInvoice", SearchMode::Hybrid, 450, Tokenizer::O200k)?
            .citations
            .iter()
            .any(|c| c.path == "src/pay.ts")
    );
    Ok(())
}

#[test]
fn short_literal_queries_keep_the_evidence_in_all_budget_modes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(
        root.join("guide.txt"),
        "unrelated preamble\n".repeat(12) + "get\n" + &"unrelated afterword\n".repeat(10),
    )?;
    index.refresh()?;
    for (tokenizer, budget) in [
        (Tokenizer::O200k, 18),
        (Tokenizer::Cl100k, 18),
        (Tokenizer::Utf8Bytes, 24),
    ] {
        let pack = index.search("get", SearchMode::Hybrid, budget, tokenizer)?;
        assert!(pack.text.lines().any(|line| line == "get"));
        assert!(pack.citations[0].first_line <= 13 && pack.citations[0].last_line >= 13);
        let measured = match tokenizer {
            Tokenizer::O200k => tiktoken_rs::o200k_base_singleton()
                .encode_ordinary(&pack.text)
                .len(),
            Tokenizer::Cl100k => tiktoken_rs::cl100k_base_singleton()
                .encode_ordinary(&pack.text)
                .len(),
            Tokenizer::Utf8Bytes => pack.text.len(),
        };
        assert_eq!(pack.tokens, measured);
        assert!(measured <= budget);
    }
    assert!(
        index
            .search("get", SearchMode::Hybrid, 1, Tokenizer::O200k)?
            .text
            .is_empty()
    );
    Ok(())
}

fn engine(parent: &Path) -> Result<(Engine, std::path::PathBuf)> {
    let root = parent.join("repo");
    fs::create_dir_all(&root)?;
    Ok((
        Engine::open(&root, Some(&parent.join("index.sqlite3")))?,
        root,
    ))
}

#[test]
fn replaced_worktree_cannot_read_existing_memory() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    index.remember(
        MemoryKind::Decision,
        None,
        "Previous repo",
        "Isolated content",
    )?;
    fs::rename(&root, temp.path().join("original_worktree"))?;
    fs::create_dir(&root)?;
    assert!(index.recall(None, None, 10).is_err());
    assert!(Engine::open(&root, Some(&temp.path().join("index.sqlite3"))).is_err());
    Ok(())
}

#[test]
fn replacing_git_metadata_inside_the_same_worktree_invalidates_memory() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("repo");
    let marker = root.join(".git");
    fs::create_dir_all(&marker)?;
    let database = temp.path().join("index.sqlite3");
    let mut index = Engine::open(&root, Some(&database))?;
    index.remember(
        MemoryKind::Decision,
        None,
        "Previous repo",
        "Isolated content",
    )?;
    fs::rename(&marker, temp.path().join("old_git_metadata"))?;
    fs::create_dir(&marker)?;
    assert!(index.recall(None, None, 10).is_err());
    assert!(Engine::open(&root, Some(&database)).is_err());
    Ok(())
}

#[test]
fn tight_context_budget_keeps_the_matching_line_and_citation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    let filler = "Unrelated material that consumes the small budget.\n";
    let text = filler.repeat(14) + "the evidence marker\n" + &filler.repeat(6);
    fs::write(root.join("context.txt"), text)?;
    index.refresh()?;
    let result = index.search("evidence", SearchMode::Keyword, 44, Tokenizer::Utf8Bytes)?;
    assert_eq!(result.text, "context.txt:15-15\nthe evidence marker\n");
    assert!(result.tokens <= 44);
    assert_eq!(result.citations[0].first_line, 15);
    Ok(())
}

#[test]
fn incremental_refresh_and_freshness() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(root.join("lib.rs"), "pub fn alpha_marker() {}")?;
    fs::write(root.join("unused.md"), "stable file")?;
    assert_eq!(index.refresh()?.changed, 2);
    assert_eq!(index.refresh()?.unchanged, 2);
    let search =
        |index: &Engine, term| index.search(term, SearchMode::Keyword, 100, Tokenizer::O200k);
    assert!(search(&index, "alpha")?.text.contains("alpha_marker"));

    fs::write(root.join("lib.rs"), "pub fn beta_marker() {}")?;
    assert!(search(&index, "alpha")?.text.is_empty());
    let report = index.refresh()?;
    assert_eq!((report.changed, report.unchanged), (1, 1));
    assert!(search(&index, "beta")?.text.contains("beta_marker"));

    fs::rename(root.join("lib.rs"), root.join("renamed.rs"))?;
    let report = index.refresh()?;
    assert_eq!((report.changed, report.removed), (1, 1));
    assert_eq!(search(&index, "beta")?.citations[0].path, "renamed.rs");
    fs::write(root.join(".gitignore"), "renamed.rs\n")?;
    assert!(search(&index, "beta")?.text.is_empty());
    assert!(index.facts("renamed.rs")?.is_none());
    assert_eq!(index.refresh()?.removed, 1);
    fs::remove_file(root.join("unused.md"))?;
    assert_eq!(index.refresh()?.removed, 1);
    Ok(())
}

#[test]
fn excludes_sensitive_sources_and_scopes_memory() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(root.join(".env"), "environmentonly")?;
    fs::write(root.join(".mcp.json"), "projectmcponly")?;
    fs::create_dir(root.join(".vscode"))?;
    fs::write(root.join(".vscode/mcp.json"), "editormcponly")?;
    fs::write(
        root.join("ordinary.txt"),
        "password = assignmentonly\nvisibleword\n",
    )?;
    fs::write(root.join("block.yml"), "private_key: |\n  blockonly\n")?;
    fs::create_dir(root.join("nested"))?;
    fs::write(root.join("nested/.git"), "gitdir: somewhere")?;
    fs::write(root.join("nested/data"), "nestedonly")?;
    index.refresh()?;
    for query in [
        "environmentonly",
        "projectmcponly",
        "editormcponly",
        "assignmentonly",
        "blockonly",
        "nestedonly",
    ] {
        assert!(
            index
                .search(query, SearchMode::Keyword, 100, Tokenizer::Utf8Bytes)?
                .text
                .is_empty()
        );
    }
    assert!(
        index
            .search(
                "visibleword",
                SearchMode::Keyword,
                100,
                Tokenizer::Utf8Bytes
            )?
            .text
            .contains("[REDACTED]")
    );

    index.remember(
        MemoryKind::Session,
        Some("one"),
        "Note",
        "password = privatevalue\nkeep me",
    )?;
    index.remember(
        MemoryKind::Decision,
        None,
        "Decision",
        "For the entire worktree",
    )?;
    drop(index);
    let (index, _) = engine(temp.path())?;
    let recall = index.recall(None, Some("one"), 20)?;
    assert_eq!(recall.len(), 2);
    assert!(recall[1].body.contains("[REDACTED]"));
    assert_eq!(index.recall(None, Some("two"), 20)?.len(), 1);
    assert_eq!(index.recall(None, None, 20)?.len(), 1);
    let second = temp.path().join("other");
    fs::create_dir(&second)?;
    assert!(Engine::open(&second, Some(&temp.path().join("index.sqlite3"))).is_err());
    let independent = Engine::open(&second, Some(&temp.path().join("other.sqlite3")))?;
    assert!(independent.recall(None, None, 20)?.is_empty());
    Ok(())
}

#[test]
fn finds_symbols_dependencies_and_local_concepts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir(root.join("src"))?;
    fs::write(
        root.join("src/lib.rs"),
        "mod storage;\nuse crate::storage::persist;\npub struct Project;\n",
    )?;
    fs::write(root.join("src/storage.rs"), "pub fn persist() {}\n")?;
    fs::write(
        root.join("feature.py"),
        "import helper as util\nclass Widget:\n    def render(self):\n        pass\n",
    )?;
    fs::write(root.join("helper.py"), "def helper():\n    pass\n")?;
    fs::write(
        root.join("consumer.ts"),
        "import { model } from './model.js';\nexport const view = () => model();\n",
    )?;
    fs::write(root.join("model.ts"), "export function model() {}\n")?;
    fs::write(
        root.join("signin.md"),
        "Authentication requires a verified device.\n",
    )?;
    index.refresh()?;
    let rust = index.facts("src/lib.rs")?.unwrap();
    assert!(rust.symbols.iter().any(|symbol| symbol.name == "Project"));
    assert_eq!(rust.dependencies.len(), 2);
    assert!(
        rust.dependencies
            .iter()
            .all(|edge| edge.resolved_path.as_deref() == Some("src/storage.rs"))
    );
    let python = index.facts("feature.py")?.unwrap();
    assert!(python.symbols.iter().any(|symbol| symbol.name == "render"));
    assert_eq!(
        python.dependencies[0].resolved_path.as_deref(),
        Some("helper.py")
    );
    let typescript = index.facts("consumer.ts")?.unwrap();
    assert!(
        typescript
            .symbols
            .iter()
            .any(|symbol| symbol.name == "view")
    );
    assert_eq!(
        typescript.dependencies[0].resolved_path.as_deref(),
        Some("model.ts")
    );

    let result = index.search("login", SearchMode::Semantic, 100, Tokenizer::Cl100k)?;
    assert!(result.text.contains("Authentication"));
    assert_eq!(result.tokens, Tokenizer::Cl100k.count(&result.text));
    assert!(
        index
            .search("login", SearchMode::Semantic, 4, Tokenizer::Cl100k)?
            .text
            .is_empty()
    );
    assert!(
        index
            .search("\" OR : ( *", SearchMode::Keyword, 50, Tokenizer::O200k)?
            .text
            .is_empty()
    );
    Ok(())
}

#[test]
fn definition_lookup_preserves_case_duplicates_and_upgrades_existing_indexes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(
        root.join("a.rs"),
        "pub struct IndexReport {}\npub fn get() {}\n",
    )?;
    fs::create_dir(root.join("tests"))?;
    fs::write(
        root.join("tests/definitions.rs"),
        "pub struct IndexReport {}\n",
    )?;
    index.refresh()?;
    let note = index.remember(
        MemoryKind::Decision,
        None,
        "Saved note",
        "Keep through upgrade",
    )?;
    drop(index);
    let db = temp.path().join("index.sqlite3");
    rusqlite::Connection::open(&db)?.execute_batch("DROP INDEX symbols_by_name;")?;
    for _ in 0..2 {
        let index = Engine::open(&root, Some(&db))?;
        let pack = index.search("IndexReport", SearchMode::Hybrid, 450, Tokenizer::O200k)?;
        assert_eq!(pack.citations[0].path, "a.rs");
        assert!(pack.text.contains("pub struct IndexReport"));
        assert!(
            pack.citations
                .iter()
                .any(|c| c.path == "tests/definitions.rs")
        );
        assert_eq!(index.recall(None, None, 1)?[0].id, note);
    }
    let index = Engine::open(&root, Some(&db))?;
    assert!(
        index
            .search(
                "missing_identifier",
                SearchMode::Hybrid,
                450,
                Tokenizer::O200k
            )?
            .text
            .is_empty()
    );
    fs::write(root.join(".repomindignore"), "a.rs\n")?;
    assert!(
        !index
            .search("IndexReport", SearchMode::Hybrid, 450, Tokenizer::O200k)?
            .citations
            .iter()
            .any(|c| c.path == "a.rs")
    );
    Ok(())
}

#[test]
fn definition_priority_uses_exact_case_and_keeps_single_character_names() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(root.join("a.rs"), "pub fn process() {}\n")?;
    fs::write(root.join("z.rs"), "pub fn Process() {}\npub fn x() {}\n")?;
    index.refresh()?;
    let pack = index.search("Process", SearchMode::Hybrid, 40, Tokenizer::O200k)?;
    assert_eq!(pack.citations[0].path, "z.rs");
    assert!(pack.text.contains("pub fn Process"));
    let pack = index.search("x", SearchMode::Hybrid, 24, Tokenizer::O200k)?;
    assert!(pack.text.contains("pub fn x"));
    Ok(())
}

#[test]
fn multiline_definition_name_at_chunk_boundary_is_the_anchor() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(
        root.join("lib.rs"),
        "\n".repeat(22) + "pub fn\nboundary_name() {}\n",
    )?;
    index.refresh()?;
    let pack = index.search("boundary_name", SearchMode::Hybrid, 40, Tokenizer::O200k)?;
    assert!(pack.text.contains("boundary_name"));
    assert!(
        pack.citations
            .iter()
            .any(|c| c.first_line <= 24 && c.last_line >= 24)
    );
    Ok(())
}

#[test]
fn derived_index_upgrade_is_atomic_preserves_memory_and_blocks_old_writers() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(root.join("lib.rs"), "pub fn migrated() {}\n")?;
    index.refresh()?;
    let id = index.remember(MemoryKind::Decision, None, "Persist", "Durable note")?;
    let db = temp.path().join("index.sqlite3");
    let legacy = rusqlite::Connection::open(&db)?;
    // Model a v1 connection opened before upgrade. It lacks the new guard function.
    let trigger_names: Vec<String> = legacy
        .prepare("SELECT name FROM sqlite_master WHERE type='trigger' AND name LIKE 'guard_%'")?
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for name in trigger_names {
        legacy.execute_batch(&format!("DROP TRIGGER \"{name}\";"))?;
    }
    legacy.execute_batch(
        "DROP TRIGGER chunks_insert;
         ALTER TABLE chunks DROP COLUMN split_terms;
         CREATE TRIGGER chunks_insert AFTER INSERT ON chunks BEGIN
             INSERT INTO search(rowid, path, body) VALUES(new.id, new.path, new.body);
         END;
         DROP TABLE derived_format; PRAGMA user_version=1;",
    )?;
    drop(index);
    // A failed deletion must roll back metadata changes as well as source changes.
    legacy.execute_batch("CREATE TRIGGER fail_migration BEFORE DELETE ON files BEGIN SELECT RAISE(ABORT, 'test failure'); END;")?;
    assert!(Engine::open(&root, Some(&db)).is_err());
    assert_eq!(
        legacy.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
        1
    );
    assert_eq!(
        legacy.query_row("SELECT count(*) FROM files", [], |r| r.get::<_, i64>(0))?,
        1
    );
    legacy.execute_batch("DROP TRIGGER fail_migration;")?;
    let mut upgraded = Engine::open(&root, Some(&db))?;
    assert!(
        upgraded
            .search("migrated", SearchMode::Hybrid, 450, Tokenizer::O200k)?
            .text
            .is_empty()
    );
    assert_eq!(upgraded.recall(None, None, 10)?[0].id, id);
    assert_eq!(upgraded.refresh()?.changed, 1);
    assert!(legacy.execute("DELETE FROM files", []).is_err());
    drop(upgraded);
    let mut reopened = Engine::open(&root, Some(&db))?;
    assert_eq!(reopened.refresh()?.unchanged, 1);
    assert_eq!(reopened.recall(None, None, 10)?[0].body, "Durable note");
    legacy.execute("UPDATE derived_format SET revision=999", [])?;
    assert!(
        reopened
            .search("migrated", SearchMode::Hybrid, 450, Tokenizer::O200k)
            .is_err()
    );
    assert!(reopened.refresh().is_err());
    assert!(Engine::open(&root, Some(&db)).is_err());
    Ok(())
}

#[test]
fn concurrent_rebuilds_share_one_committed_generation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(root.join("lib.rs"), "pub fn shared() {}\n")?;
    index.refresh()?;
    let database = temp.path().join("index.sqlite3");
    drop(index);
    let connection = rusqlite::Connection::open(&database)?;
    connection.execute("UPDATE derived_format SET revision=0", [])?;
    drop(connection);
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles = (0..2)
        .map(|_| {
            let barrier = barrier.clone();
            let root = root.clone();
            let database = database.clone();
            std::thread::spawn(move || -> Result<usize> {
                barrier.wait();
                let mut index = Engine::open(&root, Some(&database))?;
                Ok(index.refresh()?.changed)
            })
        })
        .collect::<Vec<_>>();
    let mut changed = 0;
    for handle in handles {
        changed += handle.join().expect("migration worker panicked")?;
    }
    assert_eq!(changed, 1);
    let clean_db = temp.path().join("clean.sqlite3");
    let mut clean = Engine::open(&root, Some(&clean_db))?;
    clean.refresh()?;
    let upgraded = Engine::open(&root, Some(&database))?;
    assert_eq!(
        upgraded
            .search("shared", SearchMode::Hybrid, 450, Tokenizer::O200k)?
            .text,
        clean
            .search("shared", SearchMode::Hybrid, 450, Tokenizer::O200k)?
            .text
    );
    Ok(())
}

#[test]
fn typed_source_marker_and_long_lines_remain_searchable_without_secrets() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    let secret = "synthetic_".to_owned() + "credential_value";
    fs::write(
        root.join("lib.rs"),
        format!(
            "const MARKER: &str = \"-----BEGIN \";\npub fn verify(token: &str) -> bool {{ !token.is_empty() }}\nconst password: &str = \"{secret}\";\n"
        ),
    )?;
    fs::write(
        root.join("login.ts"),
        "export function startLoginFlow() { return true; }\n",
    )?;
    fs::write(
        root.join("long.txt"),
        "é".repeat(1021) + " boundaryIdentifier " + &"z".repeat(2100) + " tailmarker\n",
    )?;
    fs::write(
        root.join("hidden.txt"),
        ["-----BEGIN ", "PRIVATE KEY-----\n", &secret].concat(),
    )?;
    fs::write(
        root.join("incomplete.txt"),
        ["-----BEGIN ", "OPENSSH PRIVATE KEY\n", &secret].concat(),
    )?;
    index.refresh()?;
    assert!(
        index
            .facts("lib.rs")?
            .unwrap()
            .symbols
            .iter()
            .any(|s| s.name == "verify")
    );
    assert!(index.facts("hidden.txt")?.is_none());
    assert!(index.facts("incomplete.txt")?.is_none());
    for query in ["boundaryIdentifier", "tailmarker"] {
        let pack = index.search(query, SearchMode::Keyword, 450, Tokenizer::O200k)?;
        assert!(pack.text.contains(query), "{query}: {}", pack.text);
        assert_eq!(pack.citations[0].first_line, 1);
    }
    let pack = index.search("login flow", SearchMode::Keyword, 450, Tokenizer::O200k)?;
    assert!(pack.text.contains("startLoginFlow"));
    let db = rusqlite::Connection::open(temp.path().join("index.sqlite3"))?;
    for table in ["chunks", "search"] {
        let count: usize = db.query_row(
            &format!("SELECT count(*) FROM {table} WHERE instr(body, ?1) > 0"),
            [&secret],
            |row| row.get(0),
        )?;
        assert_eq!(count, 0);
    }
    Ok(())
}

#[test]
fn relative_imports_and_impact_keep_fresh_witnesses() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir_all(root.join("src/model"))?;
    fs::write(
        root.join("src/api.py"),
        "from . import helper as h, second\n",
    )?;
    fs::write(root.join("src/helper.py"), "from . import api\n")?;
    fs::write(root.join("src/second.py"), "def second(): pass\n")?;
    fs::write(root.join("src/model.rs"), "use super::storage::save;\n")?;
    fs::write(
        root.join("src/model/nested.rs"),
        "use super::super::storage::save;\n",
    )?;
    fs::write(root.join("src/storage.rs"), "pub fn save() {}\n")?;
    fs::write(root.join("src/extra.py"), "from . import api\n")?;
    index.refresh()?;
    let facts = index.facts("src/api.py")?.unwrap();
    assert!(
        facts
            .dependencies
            .iter()
            .any(|e| e.resolved_path.as_deref() == Some("src/helper.py"))
    );
    assert!(
        facts
            .dependencies
            .iter()
            .any(|e| e.resolved_path.as_deref() == Some("src/second.py"))
    );
    let rust = index.dependents("src/storage.rs", 2)?;
    assert_eq!(rust.affected.len(), 2);
    assert!(rust.affected.iter().all(|entry| entry.witness[0].line == 1));
    let direct = index.dependents("src/helper.py", 5)?;
    assert_eq!(direct.affected[0].path, "src/api.py");
    let impact = index.impact(&["src/helper.py".into()], 2, 5)?;
    assert_eq!(impact.affected.len(), 2);
    assert_eq!(impact.affected[1].path, "src/extra.py");
    assert_eq!(impact.affected[1].witness.len(), 2);
    assert!(index.impact(&["src/helper.py".into()], 2, 1)?.truncated);
    fs::write(root.join(".repomindignore"), "src/api.py\n")?;
    assert!(index.dependents("src/helper.py", 5)?.affected.is_empty());
    fs::remove_file(root.join("src/helper.py"))?;
    assert_eq!(
        index.dependents("src/helper.py", 5)?.unavailable_inputs,
        ["src/helper.py"]
    );
    Ok(())
}

#[test]
fn persistent_memory_pages_and_mutations_respect_scope() -> Result<()> {
    use repomind::memory::{MemoryQuery, MemoryScope};
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    let body = "🦀 topic ".repeat(1_000);
    let mut ids = Vec::new();
    for n in 0..51 {
        ids.push(index.handoff(&format!("Decision {n}"), &body)?);
    }
    let private = index.remember(
        MemoryKind::Session,
        Some("private"),
        "Secret context",
        "private session",
    )?;
    let mut query = MemoryQuery {
        query: Some("topic".into()),
        limit: Some(7),
        ..MemoryQuery::default()
    };
    let mut seen = Vec::new();
    loop {
        let page = index.memory_page(&query)?;
        assert!(serde_json::to_vec(&page)?.len() <= 16_384);
        seen.extend(page.notes.iter().map(|note| note.id));
        let Some(cursor) = page.next_before_id else {
            break;
        };
        if query.before_id.is_none() {
            index.handoff("Concurrent later note", &body)?;
        }
        query.before_id = Some(cursor);
    }
    assert_eq!(seen, ids.iter().rev().copied().collect::<Vec<_>>());
    assert_eq!(index.memory_get(ids[0], None)?.unwrap().body, body);
    assert!(index.memory_get(private, Some("wrong"))?.is_none());
    assert!(!index.memory_forget(private, &MemoryScope::Shared)?);
    assert!(index.memory_supersede(ids[0], ids[1], &MemoryScope::Shared)?);
    assert!(!index.memory_supersede(ids[1], private, &MemoryScope::Shared)?);
    assert_eq!(
        index.memory_retention(&MemoryScope::Shared, i64::MAX, false)?,
        52
    );
    assert!(index.memory_get(ids[0], None)?.is_some());
    drop(index);
    let mut index = Engine::open(&root, Some(&temp.path().join("index.sqlite3")))?;
    assert!(index.memory_forget(private, &MemoryScope::Session("private".into()))?);
    assert!(!index.memory_forget(private, &MemoryScope::Session("private".into()))?);
    assert_eq!(
        index.memory_retention(&MemoryScope::Shared, i64::MAX, true)?,
        52
    );
    assert!(index.memory_get(ids[0], None)?.is_none());
    Ok(())
}

#[test]
fn targeted_inspection_discovers_new_targets_without_refreshing_unrelated_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(root.join("a.py"), "from . import b\n")?;
    fs::write(root.join("unrelated.rs"), "pub fn unchanged() {}\n")?;
    index.refresh()?;
    fs::write(root.join("b.py"), "def b(): pass\n")?;
    fs::write(root.join("unrelated.rs"), "pub fn replacement() {}\n")?;
    let facts = index.inspect_current("a.py")?.unwrap();
    assert_eq!(facts.dependencies[0].resolved_path.as_deref(), Some("b.py"));
    assert!(index.facts("unrelated.rs")?.is_none());
    assert!(
        index
            .search("replacement", SearchMode::Hybrid, 450, Tokenizer::O200k)?
            .text
            .is_empty()
    );
    fs::remove_file(root.join("b.py"))?;
    assert!(
        index.inspect_current("a.py")?.unwrap().dependencies[0]
            .resolved_path
            .is_none()
    );
    assert_eq!(index.refresh()?.changed, 1);
    Ok(())
}

#[test]
fn freshness_detects_a_same_size_edit_with_restored_mtime() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    let path = root.join("lib.rs");
    fs::write(&path, "fn original() {}\n")?;
    let time = fs::metadata(&path)?.modified()?;
    index.refresh()?;
    fs::write(&path, "fn modified() {}\n")?;
    fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_times(fs::FileTimes::new().set_modified(time))?;
    assert!(
        index
            .search("original", SearchMode::Hybrid, 100, Tokenizer::O200k)?
            .text
            .is_empty()
    );
    Ok(())
}

#[test]
fn interfaces_page_facts_filter_crowded_search_and_budget_the_map() -> Result<()> {
    use repomind::context::SearchScope;
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir(root.join("tests"))?;
    fs::create_dir(root.join("pkg"))?;
    for n in 0..60 {
        fs::write(root.join(format!("tests/t{n}.rs")), "pub fn shared() {}\n")?;
    }
    fs::write(root.join("pkg/current.rs"), "pub fn shared() {}\n")?;
    let file = (0..101)
        .map(|n| format!("pub fn item_{n}() {{}}\nuse crate::module_{n}::run;\n"))
        .collect::<String>();
    fs::write(root.join("pkg/many.rs"), &file)?;
    index.refresh()?;
    for mode in [
        SearchMode::Keyword,
        SearchMode::Semantic,
        SearchMode::Hybrid,
    ] {
        let pack = index.search_scoped(
            "shared",
            mode,
            450,
            Tokenizer::O200k,
            &SearchScope {
                include: vec![],
                exclude: vec!["tests/*".into()],
            },
        )?;
        assert_eq!(pack.citations[0].path, "pkg/current.rs");
        assert!(pack.citations.iter().all(|c| !c.path.starts_with("tests/")));
    }
    let page = index.facts_page("pkg/many.rs", None, 100)?.unwrap();
    assert_eq!(page.facts.symbols.len(), 100);
    assert_eq!(page.facts.dependencies.len(), 100);
    let last = index
        .facts_page("pkg/many.rs", page.next_cursor.as_ref(), 100)?
        .unwrap();
    assert_eq!(last.facts.symbols[0].name, "item_100");
    assert_eq!(last.facts.dependencies[0].line, 202);
    assert!(last.next_cursor.is_none());
    assert_eq!(index.symbols("shared", 100)?.len(), 61);
    let map = index.repository_map(100, Tokenizer::Utf8Bytes, Some("pkg"))?;
    assert!(map.text.contains("pkg/current.rs"));
    assert!(map.citations.iter().all(|c| c.path.starts_with("pkg/")));
    assert_eq!(map.tokens, map.text.len());
    assert!(map.tokens <= 100);
    fs::write(root.join("pkg/many.rs"), file + "fn updated() {}\n")?;
    assert!(
        index
            .facts_page("pkg/many.rs", page.next_cursor.as_ref(), 100)
            .is_err()
    );
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_repomind"))
        .args(["search", "--repo"])
        .arg(&root)
        .arg("--database")
        .arg(temp.path().join("index.sqlite3"))
        .args([
            "--mode",
            "keyword",
            "--tokenizer",
            "utf8-bytes",
            "--include",
            "pkg/*",
            "shared",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cli: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    assert_eq!(cli["citations"][0]["path"], "pkg/current.rs");
    assert_eq!(cli["tokenizer"], "utf8_bytes");
    Ok(())
}

#[test]
fn go_indexes_declarations_and_resolves_only_local_go_module_imports() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir(root.join("worker"))?;
    fs::write(
        root.join("go.mod"),
        "module example.test/project\n\ngo 1.24\n",
    )?;
    fs::write(
        root.join("main.go"),
        "package main\nimport (\n jobs \"example.test/project/worker\"\n \"fmt\"\n)\nfunc start() { jobs.Run(); fmt.Println(\"ready\") }\n",
    )?;
    fs::write(
        root.join("worker/worker.go"),
        "package worker\ntype Job struct{ Name string }\nfunc Run() {}\n",
    )?;
    index.refresh()?;
    let main = index.facts("main.go")?.unwrap();
    assert!(main.symbols.iter().any(|s| s.name == "start"));
    assert!(
        main.dependencies
            .iter()
            .any(|e| e.resolved_path.as_deref() == Some("worker/worker.go") && e.line == 3)
    );
    assert!(
        main.dependencies
            .iter()
            .any(|e| e.target == "fmt" && e.resolved_path.is_none())
    );
    for name in ["Job", "Run"] {
        assert_eq!(index.symbols(name, 10)?[0].path, "worker/worker.go");
    }
    assert_eq!(
        index.dependents("worker/worker.go", 10)?.affected[0].path,
        "main.go"
    );
    fs::write(root.join(".repomindignore"), "worker/\n")?;
    assert!(
        index
            .facts("main.go")?
            .unwrap()
            .dependencies
            .iter()
            .all(|e| e.resolved_path.is_none())
    );
    Ok(())
}

#[test]
fn reverse_resolution_updates_when_a_higher_priority_target_appears() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(root.join("app.ts"), "import { run } from './target.js';\n")?;
    fs::write(root.join("target.ts"), "export function run() {}\n")?;
    index.refresh()?;
    assert_eq!(
        index.dependents("target.ts", 10)?.affected[0].path,
        "app.ts"
    );
    fs::write(root.join("target.js"), "export function run() {}\n")?;
    assert_eq!(index.refresh()?.changed, 1);
    assert!(index.dependents("target.ts", 10)?.affected.is_empty());
    assert_eq!(
        index.dependents("target.js", 10)?.affected[0].witness[0].line,
        1
    );
    assert_eq!(
        index.facts("app.ts")?.unwrap().dependencies[0]
            .resolved_path
            .as_deref(),
        Some("target.js")
    );
    Ok(())
}

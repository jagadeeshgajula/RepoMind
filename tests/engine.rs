use anyhow::Result;
use repomind::{
    Engine, MemoryKind,
    context::{SearchMode, Tokenizer},
};
use std::{fs, path::Path};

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
fn finds_symbols_by_name_and_kind() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(
        root.join("lib.rs"),
        "pub struct Parser;\npub fn parse() {}\npub fn parser_options() {}\nfn reparse() {}\n",
    )?;
    index.refresh()?;
    let names = |matches: Vec<repomind::SymbolMatch>| {
        matches
            .into_iter()
            .map(|symbol| symbol.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(index.symbols("parse", None, 10)?),
        ["parse", "Parser", "parser_options", "reparse"]
    );
    assert_eq!(names(index.symbols("Parser", None, 1)?), ["Parser"]);
    assert_eq!(
        names(index.symbols("parse", Some("struct"), 10)?),
        ["Parser"]
    );
    assert!(index.symbols("parse", Some("unknown"), 10).is_err());
    assert!(index.symbols("%", None, 10)?.is_empty());
    fs::write(root.join("lib.rs"), "fn other() {}\n")?;
    assert!(index.symbols("parse", None, 10)?.is_empty());
    Ok(())
}

#[test]
fn symbol_limits_count_only_fresh_matches() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    for number in 0..5 {
        fs::write(root.join(format!("a{number}.rs")), "pub struct Parser;\n")?;
    }
    fs::write(root.join("z.rs"), "pub struct Parser;\n")?;
    index.refresh()?;
    assert_eq!(index.symbols("Parser", None, 1)?[0].path, "a0.rs");

    fs::write(root.join(".repomindignore"), "a*.rs\n")?;
    let matches = index.symbols("Parser", None, 1)?;
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].path, "z.rs");
    Ok(())
}

#[test]
fn lists_dependents_and_outlines_most_imported_files_first() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir_all(root.join("src/net"))?;
    fs::write(
        root.join("src/lib.rs"),
        "mod config;\nmod net;\nuse crate::{\n    config::Config,\n    net::{self, Client},\n};\n",
    )?;
    fs::write(
        root.join("src/config.rs"),
        "pub struct Config {\n    pub name: String,\n}\nimpl Config {\n    pub fn load() -> Self {\n        todo!()\n    }\n}\n",
    )?;
    fs::write(
        root.join("src/net/mod.rs"),
        "use crate::config::Config;\npub struct Client;\n",
    )?;
    index.refresh()?;
    let mut dependents = index
        .dependents("src/config.rs")?
        .unwrap()
        .into_iter()
        .map(|edge| (edge.path, edge.line))
        .collect::<Vec<_>>();
    dependents.sort();
    assert_eq!(
        dependents,
        [
            ("src/lib.rs".into(), 1),
            ("src/lib.rs".into(), 3),
            ("src/net/mod.rs".into(), 1)
        ]
    );
    assert!(index.dependents("missing.rs")?.is_none());

    let outline = index.outline(&[], 2_000, Tokenizer::O200k)?;
    assert!(
        outline
            .text
            .starts_with("src/config.rs\n  struct Config 1-3\n")
    );
    assert!(outline.text.contains("  function load 5-7\n"));
    assert_eq!(outline.files, 3);
    assert!(!outline.truncated);
    let scoped = index.outline(&["src/net".into()], 2_000, Tokenizer::O200k)?;
    assert_eq!(scoped.text, "src/net/mod.rs\n  struct Client 2-2\n");
    let tight = index.outline(&[], 12, Tokenizer::Utf8Bytes)?;
    assert!(tight.text.is_empty() && tight.truncated && tight.tokens <= 12);
    assert!(
        index
            .outline(&["../outside".into()], 100, Tokenizer::O200k)
            .is_err()
    );
    Ok(())
}

#[test]
fn dependents_resolve_past_stale_targets_like_inspect() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir_all(root.join("config"))?;
    fs::write(root.join("config.ts"), "export const config = 1;\n")?;
    fs::write(root.join("config/index.ts"), "export const config = 2;\n")?;
    fs::write(root.join("app.ts"), "import { config } from './config';\n")?;
    index.refresh()?;
    assert_eq!(index.dependents("config.ts")?.unwrap()[0].path, "app.ts");
    assert!(index.dependents("config/index.ts")?.unwrap().is_empty());

    fs::remove_file(root.join("config.ts"))?;
    assert_eq!(
        index.facts("app.ts")?.unwrap().dependencies[0]
            .resolved_path
            .as_deref(),
        Some("config/index.ts")
    );
    let dependents = index.dependents("config/index.ts")?.unwrap();
    assert_eq!(dependents.len(), 1);
    assert_eq!(dependents[0].path, "app.ts");
    Ok(())
}

#[test]
fn outline_ignores_imports_from_stale_sources() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(root.join("a.ts"), "export function first() {}\n")?;
    fs::write(root.join("z.ts"), "export function last() {}\n")?;
    fs::write(root.join("importer.ts"), "import { last } from './z';\n")?;
    index.refresh()?;
    let outline = || index.outline(&[], 1_000, Tokenizer::Utf8Bytes);
    assert!(outline()?.text.starts_with("z.ts\n"));

    fs::write(root.join("importer.ts"), "import { first } from './a';\n")?;
    assert!(outline()?.text.starts_with("a.ts\n"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn scoped_outline_ignores_unreadable_unrelated_importers() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(root.join("visible.ts"), "export function visible() {}\n")?;
    fs::write(root.join("other.ts"), "export function other() {}\n")?;
    let importer = root.join("importer.ts");
    fs::write(&importer, "import { other } from './other';\n")?;
    index.refresh()?;
    fs::set_permissions(&importer, fs::Permissions::from_mode(0o000))?;
    match fs::File::open(&importer) {
        Ok(_) => return Ok(()),
        Err(error) => assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied),
    }
    assert!(index.refresh().is_err());
    assert_eq!(index.status()?.dependencies, 1);

    let outline = index.outline(&["visible.ts".into()], 1_000, Tokenizer::Utf8Bytes)?;
    assert_eq!(outline.text, "visible.ts\n  function visible 1-1\n");
    Ok(())
}

#[test]
fn exact_symbol_queries_return_the_definition_before_test_references() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir_all(root.join("src"))?;
    fs::create_dir_all(root.join("tests"))?;
    fs::write(
        root.join("src/config.ts"),
        "export interface Options {\n  strict: boolean;\n}\n\nexport function parseConfig(text: string): Options {\n  return JSON.parse(text);\n}\n",
    )?;
    let calls = "  expect(parseConfig('{}')).toBeTruthy();\n".repeat(6);
    for name in ["a", "b", "c", "d"] {
        fs::write(
            root.join(format!("tests/{name}.test.ts")),
            format!(
                "import {{ parseConfig }} from '../src/config';\ntest('parseConfig', () => {{\n{calls}}});\n"
            ),
        )?;
    }
    index.refresh()?;
    for mode in [
        SearchMode::Keyword,
        SearchMode::Semantic,
        SearchMode::Hybrid,
    ] {
        let result = index.search("parseConfig", mode, 80, Tokenizer::O200k)?;
        assert_eq!(result.citations[0].path, "src/config.ts", "{mode:?}");
    }
    Ok(())
}

#[test]
fn scoped_search_prioritizes_definitions_inside_the_scope() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir_all(root.join("src"))?;
    fs::create_dir_all(root.join("outside"))?;
    for number in 0..8 {
        fs::write(
            root.join(format!("outside/def{number}.rs")),
            "pub struct Widget;\n",
        )?;
    }
    fs::write(root.join("src/a.txt"), "Widget Widget Widget Widget\n")?;
    fs::write(root.join("src/z.rs"), "pub struct Widget;\n")?;
    index.refresh()?;
    let result = index.search_in(
        "Widget",
        SearchMode::Keyword,
        46,
        Tokenizer::Utf8Bytes,
        &["src".into()],
    )?;
    assert_eq!(result.citations[0].path, "src/z.rs");
    Ok(())
}

#[test]
fn path_filters_limit_search_results() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir_all(root.join("server/api"))?;
    fs::create_dir_all(root.join("client"))?;
    fs::create_dir_all(root.join("serverless"))?;
    fs::write(root.join("server/api/routes.py"), "retry_budget = 3\n")?;
    fs::write(root.join("client/retry.ts"), "const retry_budget = 4;\n")?;
    fs::write(root.join("serverless/handler.py"), "retry_budget = 5\n")?;
    index.refresh()?;
    let paths = |filters: &[&str]| -> Result<Vec<String>> {
        let filters = filters
            .iter()
            .map(|filter| filter.to_string())
            .collect::<Vec<_>>();
        let mut paths = index
            .search_in(
                "retry_budget",
                SearchMode::Keyword,
                2_000,
                Tokenizer::O200k,
                &filters,
            )?
            .citations
            .into_iter()
            .map(|citation| citation.path)
            .collect::<Vec<_>>();
        paths.sort();
        Ok(paths)
    };
    assert_eq!(paths(&["server/"])?, ["server/api/routes.py"]);
    assert_eq!(
        paths(&["*.py"])?,
        ["server/api/routes.py", "serverless/handler.py"]
    );
    assert_eq!(
        paths(&["client", "./server/api/routes.py"])?,
        ["client/retry.ts", "server/api/routes.py"]
    );
    assert_eq!(paths(&[])?.len(), 3);
    assert!(paths(&["/etc"]).is_err());
    assert!(paths(&["src/../.."]).is_err());
    Ok(())
}

#[test]
fn notes_can_be_searched_and_forgotten_within_their_scope() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, _) = engine(temp.path())?;
    let shared = index.remember(
        MemoryKind::Decision,
        None,
        "Use SQLite",
        "WAL mode for readers",
    )?;
    index.remember(MemoryKind::Error, None, "Flaky watcher", "Retry on rename")?;
    let private = index.remember(
        MemoryKind::Session,
        Some("s1"),
        "Next step",
        "Ship the WAL change",
    )?;
    let titles =
        |notes: Vec<repomind::Memory>| notes.into_iter().map(|note| note.title).collect::<Vec<_>>();
    assert_eq!(
        titles(index.recall_matching(None, None, Some("wal"), 10)?),
        ["Use SQLite"]
    );
    assert_eq!(
        titles(index.recall_matching(None, Some("s1"), Some("WAL"), 10)?),
        ["Next step", "Use SQLite"]
    );
    assert!(
        index
            .recall_matching(None, None, Some("wal retry"), 10)?
            .is_empty()
    );
    assert!(index.recall_matching(None, None, Some("  "), 10).is_err());
    assert!(!index.forget(private, None)?);
    assert!(!index.forget(private, Some("s2"))?);
    assert!(index.forget(private, Some("s1"))?);
    assert!(index.forget(shared, None)?);
    assert!(!index.forget(shared, None)?);
    assert_eq!(
        titles(index.recall(None, Some("s1"), 10)?),
        ["Flaky watcher"]
    );
    Ok(())
}

#[test]
fn status_reports_counts_and_v1_databases_migrate() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(root.join("main.py"), "import util\ndef run():\n    pass\n")?;
    fs::write(root.join("util.py"), "def helper():\n    pass\n")?;
    index.remember(MemoryKind::Decision, None, "Shared", "Visible")?;
    index.remember(MemoryKind::Session, Some("s1"), "Private", "Hidden")?;
    let status = index.status()?;
    assert_eq!(
        (status.files, status.schema_version, status.last_refresh),
        (0, 2, None)
    );
    index.refresh()?;
    let status = index.status()?;
    assert_eq!(
        (
            status.files,
            status.symbols,
            status.dependencies,
            status.shared_notes
        ),
        (2, 2, 1, 1)
    );
    assert!(status.last_full_refresh.is_some() && status.last_full_refresh == status.last_refresh);
    drop(index);

    let database = temp.path().join("index.sqlite3");
    let conn = rusqlite::Connection::open(&database)?;
    conn.execute_batch("DROP INDEX symbols_by_name; DROP TABLE state; PRAGMA user_version = 1;")?;
    drop(conn);
    let mut index = Engine::open(&root, Some(&database))?;
    let status = index.status()?;
    assert_eq!(
        (status.schema_version, status.files, status.shared_notes),
        (2, 2, 1)
    );
    assert_eq!(index.refresh()?.changed, 2);
    assert_eq!(index.symbols("helper", None, 5)?[0].path, "util.py");
    assert_eq!(index.recall(None, Some("s1"), 10)?.len(), 2);
    Ok(())
}

#[test]
fn private_key_detection_ignores_source_that_mentions_the_header_prefix() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::write(
        root.join("detector.rs"),
        "fn is_pem(text: &str) -> bool {\n    text.contains(\"-----BEGIN \")\n}\n",
    )?;
    let key = [
        "-----BEGIN ",
        "RSA PRIVATE KEY-----\nMIIB\n-----END RSA PRIVATE KEY-----\n",
    ]
    .concat();
    fs::write(root.join("notes.txt"), key)?;
    index.refresh()?;
    assert!(index.facts("detector.rs")?.is_some());
    assert!(index.facts("notes.txt")?.is_none());
    Ok(())
}

#[test]
fn review_regressions_for_navigation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let (mut index, root) = engine(temp.path())?;
    fs::create_dir_all(root.join("src/net"))?;
    fs::create_dir_all(root.join("vendor"))?;
    fs::write(
        root.join("src/lib.rs"),
        "mod config;\nmod net;\nuse crate::{config::Config, net::{self, http}};\nstruct A; struct B; struct C;\n",
    )?;
    fs::write(
        root.join("src/config.rs"),
        "pub struct Config;\npub struct État;\n",
    )?;
    fs::write(root.join("src/net/mod.rs"), "pub mod http;\n")?;
    fs::write(root.join("src/net/http.rs"), "pub fn get() {}\n")?;
    for number in 0..400 {
        fs::write(
            root.join(format!("vendor/file{number}.txt")),
            "shared marker shared marker shared marker\n",
        )?;
    }
    fs::write(
        root.join("src/notes.txt"),
        "a long line before the shared marker\n",
    )?;
    index.refresh()?;

    let scoped = index.search_in(
        "shared marker",
        SearchMode::Hybrid,
        2_000,
        Tokenizer::O200k,
        &["src".into()],
    )?;
    assert_eq!(scoped.citations[0].path, "src/notes.txt");

    assert_eq!(index.symbols("État", None, 5)?[0].name, "État");

    let facts = index.facts("src/lib.rs")?.unwrap();
    let grouped = facts
        .dependencies
        .iter()
        .find(|edge| edge.kind == "rust_use")
        .unwrap();
    assert_eq!(grouped.resolved_path.as_deref(), Some("src/config.rs"));
    let dependents = index.dependents("src/net/http.rs")?.unwrap();
    assert!(
        dependents
            .iter()
            .any(|edge| edge.path == "src/lib.rs" && edge.line == 3)
    );

    let outline = index.outline(&["src/lib.rs".into()], 2_000, Tokenizer::O200k)?;
    for name in ["A", "B", "C"] {
        assert!(
            outline.text.contains(&format!("  struct {name} 4-4\n")),
            "{}",
            outline.text
        );
    }
    Ok(())
}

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

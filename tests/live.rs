use anyhow::{Context, Result, ensure};
use repomind::{
    Engine, MemoryKind,
    context::{SearchMode, Tokenizer},
    watch::WatchService,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn git(repo: &Path, args: &[&str]) -> Result<()> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .context("Git in PATH")?;
    ensure!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

fn commit(repo: &Path, message: &str) -> Result<()> {
    git(repo, &["add", "-A"])?;
    git(
        repo,
        &[
            "-c",
            "user.name=RepoMind Test",
            "-c",
            "user.email=repomind@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-m",
            message,
        ],
    )
}

fn wait_for(service: &WatchService, term: &str, path: &str) -> Result<()> {
    let start = Instant::now();
    loop {
        let result =
            service
                .engine()?
                .search(term, SearchMode::Keyword, 256, Tokenizer::Utf8Bytes)?;
        if result
            .citations
            .iter()
            .any(|citation| citation.path == path)
        {
            return Ok(());
        }
        ensure!(
            start.elapsed() < Duration::from_secs(8),
            "watcher did not index {path} for {term}"
        );
        thread::sleep(Duration::from_millis(40));
    }
}

#[test]
fn watches_file_lifecycle_branch_switch_pull_and_linked_worktree() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let origin = temp.path().join("origin");
    let root = temp.path().join("repo");
    let linked = temp.path().join("linked");
    fs::create_dir(&origin)?;
    git(&origin, &["init", "-b", "main"])?;
    fs::write(origin.join("main.txt"), "mainmarker\n")?;
    commit(&origin, "main")?;
    git(
        temp.path(),
        &["clone", origin.to_str().unwrap(), root.to_str().unwrap()],
    )?;
    git(
        &root,
        &["worktree", "add", "-b", "linked", linked.to_str().unwrap()],
    )?;
    let mut replica = Engine::open(&root, Some(&temp.path().join("root.sqlite3")))?;
    replica.remember(MemoryKind::Architecture, None, "Main", "Scoped note")?;
    let main = WatchService::start(replica)?;
    let linked = WatchService::start(Engine::open(
        &linked,
        Some(&temp.path().join("linked.sqlite3")),
    )?)?;
    assert!(linked.engine()?.recall(None, None, 10)?.is_empty());

    fs::write(root.join("live.txt"), "writtenmarker\n")?;
    wait_for(&main, "writtenmarker", "live.txt")?;
    fs::write(root.join("live.txt"), "modifiedmarker\n")?;
    wait_for(&main, "modifiedmarker", "live.txt")?;
    fs::rename(root.join("live.txt"), root.join("renamed.txt"))?;
    wait_for(&main, "modifiedmarker", "renamed.txt")?;
    assert!(main.engine()?.facts("live.txt")?.is_none());
    fs::remove_file(root.join("renamed.txt"))?;
    assert!(
        main.engine()?
            .search(
                "modifiedmarker",
                SearchMode::Keyword,
                100,
                Tokenizer::Utf8Bytes
            )?
            .text
            .is_empty()
    );

    git(&root, &["switch", "-c", "alternative"])?;
    fs::write(root.join("main.txt"), "branchmarker\n")?;
    commit(&root, "branch")?;
    wait_for(&main, "branchmarker", "main.txt")?;
    git(&root, &["switch", "main"])?;
    wait_for(&main, "mainmarker", "main.txt")?;
    assert!(
        main.engine()?
            .search(
                "branchmarker",
                SearchMode::Keyword,
                100,
                Tokenizer::Utf8Bytes
            )?
            .text
            .is_empty()
    );

    fs::write(origin.join("pulled.txt"), "pulledmarker\n")?;
    commit(&origin, "incoming file")?;
    git(&root, &["pull", "--ff-only"])?;
    wait_for(&main, "pulledmarker", "pulled.txt")?;
    let linked_root = linked.engine()?.root().to_owned();
    fs::write(linked_root.join("linked.txt"), "linkedmarker\n")?;
    wait_for(&linked, "linkedmarker", "linked.txt")?;
    assert!(main.engine()?.facts("linked.txt")?.is_none());
    assert!(linked.engine()?.facts("pulled.txt")?.is_none());
    Ok(())
}

#[test]
fn stdio_engine_round_trip() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("repo");
    fs::create_dir(&root)?;
    fs::write(root.join("source.rs"), "fn fixture() {}\n")?;
    let mut child = Command::new(env!("CARGO_BIN_EXE_repomind"))
        .arg("serve")
        .arg("--repo")
        .arg(&root)
        .arg("--database")
        .arg(temp.path().join("index.sqlite3"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    let modern = json!({
        "io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientCapabilities":{}
    });
    let messages = [
        json!({"jsonrpc":"2.0","method":"server/discover","id":"discover","params":{"_meta":modern}}),
        json!({"jsonrpc":"2.0","method":"tools/list","id":"modern-list","params":{"_meta":modern}}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":"modern-call","params":{"_meta":modern,
            "name":"repomind_facts","arguments":{"path":"source.rs"}}}),
        json!({"jsonrpc":"2.0","method":"tools/list","id":"unsupported","params":{
            "_meta":{"io.modelcontextprotocol/protocolVersion":"1900-01-01","io.modelcontextprotocol/clientCapabilities":{}}
        }}),
        json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","method":"tools/list","id":2}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":3,"params":{"name":"repomind_search","arguments":{"query":"fixture","budget":100}}}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":4,"params":{"name":"repomind_remember","arguments":{"kind":"decision","title":"Test note","body":"Stored decision"}}}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":5,"params":{"name":"repomind_recall","arguments":{"kind":"decision"}}}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":6,"params":{"name":"repomind_search","arguments":{"query":"fixture","budget":0}}}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":7,"params":{"name":"repomind_symbols","arguments":{"name":"fixture"}}}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":8,"params":{"name":"repomind_status","arguments":{}}}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":9,"params":{"name":"repomind_recall","arguments":{"query":"stored DECISION"}}}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":10,"params":{"name":"repomind_forget","arguments":{"id":1}}}),
        json!({"jsonrpc":"2.0","method":"tools/call","id":11,"params":{"name":"repomind_recall","arguments":{}}}),
    ];
    for message in messages {
        writeln!(input, "{message}")?;
    }
    drop(input);
    let result = child.wait_with_output()?;
    ensure!(
        result.status.success(),
        "MCP subprocess failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let stdout = String::from_utf8(result.stdout)?;
    let replies = stdout
        .lines()
        .map(serde_json::from_str::<Value>)
        .collect::<serde_json::Result<Vec<_>>>()?;
    assert_eq!(replies.len(), 15);
    assert_eq!(
        replies[0]["result"]["supportedVersions"],
        json!(["2026-07-28"])
    );
    assert_eq!(
        replies[0]["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "repomind"
    );
    assert_eq!(replies[1]["result"]["resultType"], "complete");
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 9);
    assert!(
        replies[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("fixture")
    );
    assert_eq!(replies[3]["error"]["code"], -32022);
    let replies = &replies[4..];
    assert_eq!(replies[0]["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(replies[1]["result"]["tools"].as_array().unwrap().len(), 9);
    assert!(
        replies[2]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("source.rs:1-1\nfn fixture")
    );
    assert!(
        replies[4]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("Stored decision")
    );
    assert_eq!(replies[5]["result"]["isError"], true);
    let text = |index: usize| -> Result<Value> {
        Ok(serde_json::from_str(
            replies[index]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )?)
    };
    assert_eq!(text(6)?["symbols"][0]["path"], "source.rs");
    assert_eq!(text(7)?["files"], 1);
    assert_eq!(text(7)?["schema_version"], 2);
    assert_eq!(text(8)?[0]["title"], "Test note");
    assert_eq!(text(9)?["deleted"], true);
    assert_eq!(text(10)?, json!([]));
    Ok(())
}

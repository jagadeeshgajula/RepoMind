use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use toml_edit::DocumentMut;

fn setup(root: &Path, args: &[&str]) -> Result<Output> {
    Ok(Command::new(env!("CARGO_BIN_EXE_repomind"))
        .arg("setup")
        .arg("--repo")
        .arg(root)
        .args(args)
        .output()?)
}

fn success(result: Output) -> Result<String> {
    ensure!(
        result.status.success(),
        "subprocess failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    Ok(String::from_utf8(result.stdout)?)
}

fn json_file(path: &Path) -> Result<Value> {
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

#[test]
fn all_clients_receive_the_same_launch_command() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("worktree with spaces");
    fs::create_dir(&root)?;
    let preview = success(setup(&root, &["--dry-run"])?)?;
    assert_eq!(preview.lines().count(), 4);
    assert!(fs::read_dir(&root)?.next().is_none());
    success(setup(&root, &[])?)?;
    let shared = json_file(&root.join(".mcp.json"))?;
    let vscode = json_file(&root.join(".vscode/mcp.json"))?;
    let cursor = json_file(&root.join(".cursor/mcp.json"))?;
    let codex = fs::read_to_string(root.join(".codex/config.toml"))?.parse::<DocumentMut>()?;
    let server = &shared["mcpServers"]["repomind"];
    let settings = &codex["mcp_servers"]["repomind"];
    let command = server["command"].as_str().context("expected executable")?;
    let args = server["args"].as_array().context("expected arguments")?;
    assert_eq!(&vscode["servers"]["repomind"], server);
    assert_eq!(&cursor["mcpServers"]["repomind"], server);
    assert_eq!(
        server["args"],
        json!(["serve", "--repo", dunce::canonicalize(&root)?])
    );
    assert_eq!(settings["command"].as_str(), Some(command));
    assert!(
        settings["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|value| value.as_str())
            .eq(args.iter().map(Value::as_str))
    );
    assert_eq!(
        dunce::canonicalize(command)?,
        dunce::canonicalize(env!("CARGO_BIN_EXE_repomind"))?
    );

    let second = success(setup(&root, &[])?)?;
    assert_eq!(second.matches("Already configured").count(), 4);
    assert_eq!(json_file(&root.join(".mcp.json"))?, shared);

    // Start the exact generated executable and arguments, with an isolated test database.
    fs::write(root.join("fixture.rs"), "fn configured_worktree() {}\n")?;
    let mut child = Command::new(command)
        .args(args.iter().map(|arg| arg.as_str().unwrap()))
        .arg("--database")
        .arg(temp.path().join("index.sqlite3"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let mut input = child.stdin.take().unwrap();
    for request in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
            "name":"repomind_facts","arguments":{"path":"fixture.rs"}
        }}),
    ] {
        writeln!(input, "{request}")?;
    }
    drop(input);
    let replies = success(child.wait_with_output()?)?;
    let result: Value =
        serde_json::from_str(replies.lines().nth(1).context("missing tool response")?)?;
    assert!(
        result["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("configured_worktree")
    );
    Ok(())
}

#[test]
fn setup_preserves_other_settings_and_requires_explicit_replacement() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::create_dir(root.join(".vscode"))?;
    fs::create_dir(root.join(".codex"))?;
    let vscode = root.join(".vscode/mcp.json");
    let codex = root.join(".codex/config.toml");
    let original_json = r#"{
  // Keep this comment.
  "inputs": [],
  "servers": {
    "existing": {"type":"http","url":"https://example.invalid"},
  },
}
"#;
    let original_toml = "# Keep this comment.\n[mcp_servers.existing]\ncommand = 'existing'\n\
        \n[mcp_servers.repomind]\ncommand = 'different'\n";
    fs::write(&vscode, original_json)?;
    fs::write(&codex, original_toml)?;
    let conflict = setup(root, &[])?;
    assert!(!conflict.status.success());
    assert!(String::from_utf8(conflict.stderr)?.contains("--replace"));
    assert!(!root.join(".mcp.json").exists());
    assert_eq!(fs::read_to_string(&vscode)?, original_json);
    assert_eq!(fs::read_to_string(&codex)?, original_toml);

    success(setup(root, &["--replace"])?)?;
    let edited_json = fs::read_to_string(&vscode)?;
    assert!(edited_json.contains("// Keep this comment."));
    assert!(edited_json.contains(r#""existing": {"type":"http","url":"https://example.invalid"}"#));
    assert!(edited_json.contains(r#""inputs": []"#));
    let edited_toml = fs::read_to_string(&codex)?;
    assert!(edited_toml.contains("# Keep this comment."));
    assert!(edited_toml.contains("command = 'existing'"));
    assert!(!edited_toml.contains("command = 'different'"));
    success(setup(root, &[])?)?;
    assert_eq!(fs::read_to_string(&vscode)?, edited_json);
    assert_eq!(fs::read_to_string(&codex)?, edited_toml);
    Ok(())
}

#[test]
fn selected_clients_leave_other_files_alone() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    fs::create_dir(root.join(".codex"))?;
    fs::write(
        root.join(".codex/config.toml"),
        "mcp_servers = { existing = { command = 'keep' } }\n",
    )?;
    success(setup(root, &["--client", "codex", "--client", "cursor"])?)?;
    assert!(!root.join(".mcp.json").exists());
    assert!(!root.join(".vscode").exists());
    assert!(root.join(".cursor/mcp.json").is_file());
    let codex = fs::read_to_string(root.join(".codex/config.toml"))?.parse::<DocumentMut>()?;
    assert_eq!(
        codex["mcp_servers"]["existing"]["command"].as_str(),
        Some("keep")
    );
    assert!(
        codex["mcp_servers"]["repomind"]["command"]
            .as_str()
            .is_some()
    );
    Ok(())
}

#[cfg(unix)]
#[test]
fn setup_does_not_follow_linked_config_directories() -> Result<()> {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("repo");
    let outside = temp.path().join("outside");
    fs::create_dir(&root)?;
    fs::create_dir(&outside)?;
    symlink(&outside, root.join(".cursor"))?;
    assert!(!setup(&root, &[])?.status.success());
    assert!(fs::read_dir(&outside)?.next().is_none());
    assert!(!root.join(".mcp.json").exists());
    Ok(())
}

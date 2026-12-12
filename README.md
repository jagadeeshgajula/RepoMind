# RepoMind

RepoMind gives coding agents a local index of your repository. You can ask where a function is defined, what a file imports, or what a previous session decided. Search returns source excerpts with file paths and line numbers, within the token budget you set.

While the MCP server is running, it follows edits, branch switches, and pulls in the worktree. It runs on your machine, stores its data in SQLite, and needs no API key.

## Install

Download the archive for your computer from [GitHub Releases](https://github.com/jagadeeshgajula/RepoMind/releases/latest). Windows uses a ZIP file. macOS and Linux use a `.tar.gz` file. Choose `arm64` for an Apple Silicon Mac or an ARM Linux machine, and `x64` for Intel or AMD.

Extract the archive and move `repomind` (`repomind.exe` on Windows) to a folder on your PATH. You can also run it by its full path. Keep the executable where you put it after running `repomind setup` because the generated configuration points to that location.

```sh
repomind --version
```

## Build from source

Install [Rust](https://rust-lang.org/tools/install/) 1.88 or newer and a native C toolchain for your system.

- **Windows:** Install the Visual Studio C++ build tools with the Desktop development with C++ workload for Rust's MSVC toolchain.
- **macOS:** Run `xcode-select --install` if the Xcode Command Line Tools are missing.
- **Linux:** Install GCC or Clang and the standard build tools for your distribution. On Debian or Ubuntu, run `sudo apt install build-essential`.

From the RepoMind checkout, install it with the same command on all three systems.

```sh
cargo install --path . --locked
```

If your shell cannot find `repomind`, open a new terminal or add Cargo's `bin` directory to your PATH. By default it is `%USERPROFILE%\.cargo\bin` on Windows and `$HOME/.cargo/bin` on macOS and Linux.

## Try it

Try it on the RepoMind checkout before connecting a client.

```sh
repomind index --repo .
repomind search --repo . --budget 450 "IndexReport"
repomind inspect --repo . src/lib.rs
```

Hybrid search puts exact declarations first for single identifiers. Use `--mode` to choose keyword or semantic search and `--tokenizer` to select a token or byte budget. `--include` and `--exclude` accept repeatable repository-relative SQLite globs such as `'src/*'`. An asterisk can match across directories.

Use `repomind symbols --repo . IndexReport` for exact declarations, `repomind dependents --repo . src/lib.rs` for direct importers, and `repomind impact --repo . src/lib.rs --depth 2` to follow imports. `repomind map --repo . --budget 500` returns a budgeted declaration outline. Pass `--limit` to `inspect` for a page and pass the returned `next_cursor` as JSON to `--cursor` for the next page.

## Connect a coding agent

Open a terminal at the root of the project you want to index.

```sh
repomind setup
```

That registers the same local MCP server for VS Code, Cursor, Claude Code, and Codex. Open or reload the project in your client and approve the server if prompted. Codex loads project configuration in trusted workspaces.

If your client starts servers in WSL, a dev container, or an SSH workspace, install RepoMind and run setup in that environment.

Run `repomind setup --dry-run` to see which files would change, or `repomind setup --client cursor` to select one client. You can repeat `--client` and pass `--repo` to set up a different worktree. Setup preserves other server entries and requires `--replace` to overwrite a conflicting RepoMind entry.

If you need to inspect the settings, look in `.mcp.json` for Claude Code and current VS Code, `.vscode/mcp.json` for earlier VS Code versions, `.cursor/mcp.json` for Cursor, and `.codex/config.toml` for Codex. The entries use machine-local paths. Review them before committing shared project settings.

Other local MCP clients can start `repomind serve --repo <worktree>` over stdio.

Once connected, try asking the agent to use `repomind_search` to find where a feature is implemented and cite the relevant lines. Use `repomind_facts` for the declarations and imports in a file. The search tool defaults to 2,000 tokens with the `o200k` tokenizer. It also accepts `cl100k` or a UTF-8 byte budget.

`repomind_remember` and `repomind_recall` save and retrieve notes about sessions, architectural choices, decisions, and errors. Use a session ID for session-specific notes. Omit the ID for architecture, decision, or error notes you want to share within the worktree.

Agents can use `repomind_status` to check indexing, `repomind_symbols` to find definitions, and `repomind_dependents` and `repomind_impact` to follow syntactic imports. Set `structured: true` on `repomind_search` to get citations and the measured budget with the excerpt.

`repomind_memory_search` pages through summaries, `repomind_memory_get` reads a full note, and `repomind_handoff` writes a shared decision note. Note mutations require the explicit `"shared"` scope or a session scope such as `{"session":"session-id"}`. Retention previews a cutoff by default and deletes matching notes only when `apply` is true.

## What gets indexed

RepoMind indexes UTF-8 files up to 512 KiB. It understands declarations and common local imports in Rust, Go, Python, JavaScript, and TypeScript, including JSX and TSX. Go module imports resolve to a representative source file in the local package. Before returning an excerpt, RepoMind checks that the file is still eligible and that its contents match the index.

RepoMind follows `.gitignore` and skips common credential files. List any other sensitive paths in `.repomindignore` before indexing. The SQLite database contains source excerpts and saved notes. It lives in your user data directory by default. If you use `--database`, choose a path outside the indexed worktree.

## Development

The development checkout uses schema version 4. Upgrading rebuilds derived source data and retains saved notes. Restart RepoMind servers after upgrading so each uses the same schema.

The [CI workflow](.github/workflows/ci.yml) checks formatting, runs Clippy, and tests the CLI and MCP transport on Windows, macOS, and Linux. See [development status](DEVELOPMENT_STATUS.md) for completed checks and known limits.

Run `cargo bench --locked --bench indexing` to compare retrieval modes and index updates on the synthetic corpus. Build a release binary and pass its path to `python scripts/bench_runtime.py <binary>` to measure CLI, persistent MCP, and watcher latency locally.

The [contribution guide](CONTRIBUTING.md) has a few places to start, including testing RepoMind on your own project.

Install Git to run the integration tests.

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

See the [architecture notes](ARCHITECTURE.md) for how the index works and the [roadmap](ROADMAP.md) for planned work.

## License

RepoMind is licensed under the [Apache License, Version 2.0](LICENSE).

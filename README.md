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
repomind symbols --repo . refresh
repomind dependents --repo . src/store.rs
repomind outline --repo . --budget 800 --path src
repomind search --repo . --path 'src/*.rs' --mode keyword "symbols_named"
repomind status --repo .
```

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

`repomind_symbols` finds where a function, type, or class is declared by name, exact matches first. `repomind_dependents` lists the files whose local imports resolve to a file, which helps before changing it. `repomind_outline` maps files and their declarations within a token budget, most imported files first, and accepts the same `paths` filter as search. A filter is a folder or file prefix, or a glob such as `*.ts` or `src/**/*.rs`. Exact symbol searches put the defining excerpt first. `repomind_status` reports index counts, the schema version, and the last refresh times.

`repomind_remember` and `repomind_recall` save and retrieve notes about sessions, architectural choices, decisions, and errors. Use a session ID for session-specific notes. Omit the ID for architecture, decision, or error notes you want to share within the worktree. `repomind_recall` accepts a `query` that matches notes containing every word, and `repomind_forget` deletes a note by ID. Deleting a session note requires its session ID. The CLI offers the same `recall` and `forget` commands.

## What gets indexed

RepoMind indexes UTF-8 files up to 512 KiB. It understands declarations and common local imports in Rust, Python, JavaScript, and TypeScript, including JSX and TSX. Before returning an excerpt, it checks that the file is still eligible and that its contents match the index.

RepoMind follows `.gitignore` and skips common credential files. List any other sensitive paths in `.repomindignore` before indexing. The SQLite database contains source excerpts and saved notes. It lives in your user data directory by default. If you use `--database`, choose a path outside the indexed worktree.

## Development

The [CI workflow](.github/workflows/ci.yml) checks formatting, runs Clippy, and tests the CLI and MCP transport on Windows, macOS, and Linux. See [development status](DEVELOPMENT_STATUS.md) for completed checks and known limits.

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

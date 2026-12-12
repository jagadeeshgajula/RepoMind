# Development status

## 2026-12-11

The initial Rust engine is implemented. It exposes a CLI and an MCP stdio server, with no external service in the runtime path. The project started in an empty Windows x64 directory with no Git metadata.

## Implemented

- Worktree-scoped SQLite with bundled FTS5, WAL, transactional index updates, and durable session, architecture, decision, and error notes.
- BLAKE3 incremental indexing, debounced filesystem watching, Git reconciliation, and source revalidation before retrieval.
- Tree-sitter symbols and outgoing dependency edges for Rust, Python, JavaScript, TypeScript, and TSX, with syntactic resolution for common local imports.
- Keyword, concept-based semantic, and hybrid retrieval, with cited context excerpts compiled under a selected token or byte budget.
- Source exclusion and credential redaction before indexing or saving notes. The canonical worktree path, filesystem identity, and Git marker bind the database, including across linked worktrees and directory or Git metadata replacements.
- Legacy MCP initialization and modern MCP discovery, with search, file facts, note write, and note recall tools. One setup command registers the server with local coding agents.

## Verification

- The first offline Windows build passed three engine tests. Later milestones compiled and passed as watcher, CLI, and MCP functionality landed.
- The final debug checks passed `cargo fmt --all --check`, `cargo clippy --all-targets --locked --offline -- -D warnings`, and `cargo test --locked --offline` on Windows x64.
- Nine tests passed, covering incremental refresh and stale-result suppression, credential filtering and scoped notes, worktree and Git metadata replacement, symbol and edge extraction, semantic matches, budgeted excerpts, MCP framing and both protocol versions, and live edits, renames, deletions, branch switching, linked worktrees, and a Git pull against a temporary local origin.
- The final optimized benchmark indexed 500 small Rust files in 180 ms and reconciled them after a one-file edit in 114 ms. Earlier runs measured 168 ms and 109 ms, then 175 ms and 106 ms. These are synthetic Windows measurements.
- `cargo build --release --locked --offline` produced `target/release/repomind.exe`. The binary reported `repomind 0.1.0`.

## Open source preparation

- Added the unmodified Apache License 2.0 text and set the Cargo package license to `Apache-2.0`. Rewrote the README around the Windows quick start, coding agent setup, and index behavior. [Apache license guidance](https://apache.org/legal/apply-license.html)
- Checked the license against the official download and verified the first-commit inventory using a temporary Git directory. It included the source, tests, and documentation. Build outputs, the dependency cache, and local index files are Git-ignored.
- Formatting, strict Clippy, all nine tests, and the release build passed on Windows. The README's index, search, and inspect examples passed with a temporary database. The MCP JSON and TOML examples parsed successfully.
- Added [contribution guidelines](CONTRIBUTING.md) and linked them from the README. The guide points to platform and client testing and a concrete search-ranking case. Verified the documentation links and reran formatting, strict Clippy, and all nine Windows tests.

## Cross-platform setup

- Added `repomind setup` for VS Code, Cursor, Claude Code, and Codex. The command generates one worktree-scoped stdio launch across their configuration formats. It preserves other entries and comments, supports previews and client selection, and requires `--replace` for a conflicting RepoMind entry. The README uses the same install and setup commands for Windows, macOS, and Linux.
- Moved worktree startup off the MCP discovery path. Added polling when a native watcher fails to start. Source indexing excludes MCP configuration files and rejects Windows filesystem redirects.
- Ran `cargo fmt --check`, strict Clippy, all 13 Windows tests, and `cargo install --path . --locked` with a temporary install root. The setup tests verify that all four configs agree, that reruns are safe, and that the generated launch works over stdio. A separate Windows smoke test rejected a redirected configuration directory without writing an entry.
- Claude Code 2.1.280 connected over stdio after approval in an isolated test profile. Codex CLI 0.174.0-alpha.17 loaded the generated registration from the trusted test worktree. The test worktree path contained spaces.
- Two MCP processes launched with generated VS Code and Codex settings shared an isolated worktree database. A note written through one process was recalled through the other.
- Cross-target checks passed for Linux x64 (`x86_64-unknown-linux-gnu`) and Apple Silicon macOS (`aarch64-apple-darwin`). The checks included every Cargo target and compiled the bundled C dependencies, including SQLite and the Tree-sitter grammars. Native macOS and Linux runs remain pending. Added a [GitHub Actions workflow](.github/workflows/ci.yml) to run the test suite on Windows, macOS, and Linux.
- For the cross-target checks, installed the two Rust standard-library targets with `rustup target add x86_64-unknown-linux-gnu aarch64-apple-darwin` and used a checksum-verified Zig 0.15.2 download in a temporary directory. Ran `cargo check --all-targets --locked --offline --target <target>` for each target. The successful invocations used explicit Zig target flags and disabled default flags from the C build wrapper after its generated target spellings failed.

## Smoke tests

- RepoMind indexed 20 files and reported all 20 unchanged on the second pass. A search for `IndexReport` cited `src/engine.rs` in 448 of 450 tokens. The dependency lookup resolved the engine module. The credential filter also revealed a false positive in this run. The marker literal in `src/source.rs` causes that file to be skipped.
- The Windows release passed smoke tests on Rust and TypeScript worktrees. Repeat indexing found zero changes. Search returned relevant citations, dependency lookups resolved local imports, and the default filter excluded environment files.
- A stdio MCP client verified tool discovery, scoped session notes, and live create, edit, and delete behavior.

### Search ranking

A TypeScript symbol query filled a 450-token budget with test references. The implementation appeared at 1,200 tokens, and direct inspection confirmed it was indexed. A small TypeScript fixture with a definition and multiple test references would make a good regression test.

## Remaining work

- Verify the VS Code and Cursor UI flows and in-session Codex tool calls on real worktrees. The stdio subprocess test exercises both protocol versions.
- Profile large repositories, improve full-reconciliation behavior, and add failure, overflow, and multi-process stress tests.
- Expand grammar and dependency resolver coverage and evaluate optional offline embeddings. Current semantic search uses concept expansion and repository term associations.
- Symbol lookup returns declarations only. Resolving references to a symbol needs a resolver beyond syntactic imports.
- Note search is a substring scan over the worktree's notes. Add an index if note volume grows.
- Extend the credential test corpus and ignore policy verification. Redaction is heuristic. Keep project-specific sensitive paths in `.repomindignore` before indexing.

## Navigation and note management

- Added symbol lookup by name and kind, reverse dependencies, a budgeted repository outline, index status, note text search, and note deletion. Each is available as an MCP tool and a CLI command. Search accepts path prefix and glob filters and a CLI mode and tokenizer.
- Exact symbol queries put the declaring chunk first. The TypeScript fixture from the search ranking case now passes in keyword, semantic, and hybrid modes, and fails with the change disabled.
- Rust `use` groups, including multi-line groups, now resolve each member module. Previously, multi-line groups were dropped and grouped imports did not resolve.
- The private key check now requires a PEM header such as `-----BEGIN RSA PRIVATE KEY-----`. `src/source.rs` is indexed again.
- The schema moved to version 2. A test downgrades a database to version 1 and verifies that reopening migrates it, keeps notes, and reparses files.
- On Linux x64 with Rust 1.100.0, `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --locked` passed with 22 tests. A CLI run on this repository indexed 34 files, listed `src/engine.rs` and `src/lib.rs` as dependents of `src/store.rs`, and returned the outline, status, and filtered search.

## Release packaging

- The first GitHub CI run passed on Windows, macOS, and Linux. [CI run](https://github.com/jagadeeshgajula/RepoMind/actions/runs/48759448616)
- The manual release workflow builds Windows x64, macOS x64 and arm64, and Linux x64 and arm64 archives on native runners. It tests each extracted executable. Each package includes the project license and dependency notices. The publication step attaches the tested archives and SHA-256 checksums to the matching Git commit.

## Navigation bug fixes

- Scoped search now applies the path filter before limiting definition matches, and symbol lookup counts only current matches toward its limit.
- Reverse dependencies skip stale resolution candidates, and outlines rank files using only current importers and targets.
- On Linux x64 with Rust 1.100.0, `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --locked` passed (26 tests). The four new cases failed on the original engine and passed with the fixes. Windows and macOS verification remains for CI.

## Installation and command report

Installed the official Rust stable `x86_64-pc-windows-gnu` toolchain, version 1.100.1. The rustup default profile installed Cargo 1.100.1, rustfmt, Clippy, standard libraries, and local Rust documentation. The installer used `--no-modify-path`. No permanent PATH update was made.

Reused Git for Windows 2.33.0.windows.2 and MSYS2 UCRT64 GCC 13.1.0 and its archiver. SQLite, the Tree-sitter grammars, and tokenization data are bundled with the Rust dependencies. Cargo downloaded the lockfile dependencies into the ignored workspace-local `.cargo-cache` directory.

### Environment inspection

- Used `Get-Location`, `Get-ChildItem`, `Get-Content`, `Test-Path`, `Get-Item`, `Get-Command`, and `rg` to inspect the worktree, instructions, tool locations, and relevant downloaded crate APIs. `git status --short --branch` confirmed the project had no Git metadata.
- Used `git --version`, `gcc -dumpmachine`, the MSYS2 compiler's `-dumpmachine` and `--version`, the Visual Studio installer's `vswhere.exe -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath`, and Windows runtime information to check the available host tools. The Visual Studio probe did not find the C++ toolset.
- `rtk --version` reported 0.42.4. `rtk gain` could not open its per-user history database in the sandbox, so build commands used Cargo directly.

### Installer commands

Downloaded from the official Rust host with:

```powershell
$repoMindInstaller = Join-Path ([IO.Path]::GetTempPath()) 'repomind-rustup-init.exe'
Invoke-WebRequest -UseBasicParsing -Uri 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-gnu/rustup-init.exe' -OutFile $repoMindInstaller -ErrorAction Stop
& $repoMindInstaller -y --default-host x86_64-pc-windows-gnu --default-toolchain stable --profile default --no-modify-path
```

The installer uses its filename to select its behavior. The first launch returned an unknown proxy error. The retry moved the same download to its required filename and succeeded:

```powershell
$repoMindTemp = Join-Path ([IO.Path]::GetTempPath()) 'repomind-rust-install'
New-Item -ItemType Directory -Force -Path $repoMindTemp -ErrorAction Stop
$repoMindInstaller = Join-Path $repoMindTemp 'rustup-init.exe'
Move-Item -LiteralPath (Join-Path ([IO.Path]::GetTempPath()) 'repomind-rustup-init.exe') -Destination $repoMindInstaller -Force -ErrorAction Stop
& $repoMindInstaller -y --default-host x86_64-pc-windows-gnu --default-toolchain stable --profile default --no-modify-path
rustc --version
cargo --version
```

### Build commands

The PowerShell build invocations used this process-local setup from the repository root. The initial fetch used only the first two environment variables. The first offline build used automatic linker selection, and the next used the toolchain variables below. The Windows sandbox stopped both linking attempts. The explicit toolchain worked with the approved build invocation outside the sandbox.

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;C:\msys64\ucrt64\bin;" + $env:Path
$env:CARGO_HOME = Join-Path (Get-Location) '.cargo-cache'
$env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER = 'C:\msys64\ucrt64\bin\gcc.exe'
$env:CC_x86_64_pc_windows_gnu = 'C:\msys64\ucrt64\bin\gcc.exe'
$env:AR_x86_64_pc_windows_gnu = 'C:\msys64\ucrt64\bin\ar.exe'
```

```powershell
cargo fetch
cargo generate-lockfile --offline
cargo fmt --all
cargo fmt --all --check
cargo clippy --all-targets --locked --offline -- -D warnings
cargo test --locked --offline
cargo bench --locked --offline --bench indexing
cargo build --release --locked --offline
& '.\target\release\repomind.exe' --version
```

The first fetch could not reach crates.io within the sandbox. The approved retry succeeded. The first strict Clippy run identified three nested conditionals that were simplified before the passing rerun. The integration suite invoked Git `init`, `add`, `commit`, `clone`, `worktree add`, `switch`, and `pull --ff-only` in disposable local directories.

The smoke tests used shallow clones, `git rev-parse HEAD`, `git ls-files`, and `git status --porcelain`, along with the release executable's `index`, `search`, `inspect`, and `serve` subcommands. Each worktree used a separate temporary database.

# Development status

## Remediation execution, 2026-12-12

Task 1 implementation covers RM-01 and RM-02. Independent exact symbol candidates now precede hybrid full-text results. Excerpts prefer the declaration spelling or a literal matching line. Existing databases receive the symbol-name lookup index after ownership verification. Definition candidates still pass source freshness and visibility checks.

Regression reproduced before the fix with one TypeScript definition and 60 reference files. After the fix, both 450 and 1,200 token budgets include the definition first. Tests cover literal `get` under all three budget modes, independently counted output, stale definitions, ignored files, duplicate definitions, multiline signatures, and repeated opening of an existing database without the lookup index.

Windows checks passed with the cached dependencies using `cargo fmt --check`, `cargo clippy --all-targets --locked --offline -- -D warnings`, and `cargo test --locked --offline`. All 17 tests passed. The README query was also checked through the debug CLI using an isolated database. Benchmark expansion and additional protocol-specific assertions remain part of the execution ledger.

Task 2 implementation covers RM-08. Schema version 2 carries a separate derived revision. Migration invalidates source records in one transaction and preserves memory IDs and contents. A connection-local SQL function guards all source and memory writes against processes from v0.1. Snapshot reads and immediate writer transactions verify the revision. Tests inject a migration failure, retry it, exercise a second open and simultaneous rebuilds, compare with a clean build, reject a newer derived revision, and attempt a write through a legacy connection. Existing worktree ownership tests continue to pass.

After Task 2, formatting, strict Clippy and all 20 Windows tests passed with the same locked offline commands. The benchmark includes ten exact-definition questions repeated for 30 searches at each of two budgets. `cargo bench --locked --offline --bench indexing` passed with 30/30 correct first citations at both budgets. On this Windows machine, 500-file cold indexing took 186.9 ms and one-edit reconciliation took 100.6 ms. Retrieval p50/p95 was 99.2/213.5 ms at 450 tokens and 109.3/169.9 ms at 2,000 tokens. These synthetic measurements include the first tokenizer initialization request. Broader concept and graph corpora, resource measurements, native macOS/Linux runs and real-client qualification remain pending.

Task 3 covers RM-05 and RM-07. Credential rules preserve common Rust type annotations and harmless marker prefixes while masking detected values before parsing or indexing. Chunk boundaries follow declarations when possible. Long lines retain UTF-8 fragments with overlap and their original citation line. FTS5 indexes split identifier terms alongside original text. Schema version 3 rebuilds the derived index while preserving notes. Formatting, strict Clippy, and all 21 Windows tests passed. The regressions cover typed credentials, incomplete key headers, indexed content checks, split identifiers, and Unicode across fragment boundaries.

Task 4 covers RM-03, RM-04, F-02 and F-03. Python dot-only imports expand imported names and aliases. Rust import resolution uses logical module parents and bounds traversal at the inferred crate root. Forward inspection and reverse traversal share candidate resolution. Impact returns shortest witnessed import chains, with explicit unavailable inputs and bounded depth and results. Formatting, strict Clippy, and all 22 Windows tests passed. CLI and MCP graph commands are tracked in Task 7.

Task 5 covers RM-06. MCP supports bounded summary pages with text filtering, individual note lookup, shared handoffs, superseding, explicit scoped deletion, and retention preview or apply. Legacy recall remains available and skips superseded notes. Formatting, strict Clippy, and all 23 Windows tests passed. Tests cover 51 notes across pages with a concurrent insert, Unicode response sizes, cross-session permissions, restart, and MCP text search.

Task 6 covers RM-09 and RM-10. Inspect refreshes its file and import candidates. Confirmed file deletions and paired file renames use targeted refresh, while ambiguous events trigger reconciliation. Watcher writes use a separate SQLite connection. MCP exposes starting, ready, refreshing and degraded status, with watcher mode and scan counters when available. Full refresh checks cancellation between files. Formatting, strict Clippy, and all 27 Windows tests passed, including startup status, cancellation rollback, targeted inspection, file event classification, and same-size edits with preserved timestamps. Native overflow and polling fallback still need platform qualification.

Task 7 covers F-01, F-04, F-05 and F-06 and exposes Task 4 through the CLI and MCP. Search supports path globs before the candidate cutoff and structured results on request. Facts pagination binds cursors to file content and keeps declaration and import offsets. Symbol lookup, direct dependents, witnessed impact and a budgeted declaration map are available. Excerpt packing uses fewer exact token counts with geometrically smaller windows. Formatting, strict Clippy, and all 28 Windows tests passed. The fixtures cover the 101st declaration and import, stale cursors, filters with 60 competing paths, and legacy and modern MCP calls.

Task 8 covers F-07 and F-08. The Go grammar extracts functions, methods and types. Local imports use the nearest visible `go.mod` and a representative source file in the package. The benchmark has ten definition, ten concept and ten import cases. It records first citation accuracy, evidence recall, latency, response size and stale results. The runtime script measures a cold index, full reconciliation, a targeted inspection, separate CLI launches, persistent MCP requests, peak memory and time to visible edits.

Final Windows qualification passed formatting, strict Clippy, and all 31 tests, including the polling backend, a rescan signal, Go symbol and import queries, and a change in import precedence after a new file appears. The runtime bench used Windows 11 x64, a synthetic 500-file workspace, the optimized build and o200k. CLI search p50/p95 was 302.6/333.1 ms, targeted inspect 27.3/31.5 ms, and persistent MCP search 70.8/80.1 ms. MCP peak RSS was 59,704 KiB. The edit became visible in 194.5 ms. The Rust corpus returned the expected first citation for 30/30 hybrid definition queries and 30/30 hybrid concept queries at each budget, and witnessed 30/30 direct import queries. The watcher recorded zero stale citations in its edit scenario.

Cross-target checks for every Cargo target passed for Linux x64 and Apple Silicon macOS. The release notice bundler included the Go grammar license. The installed VS Code 1.150.0 and Cursor 3.22.7 reported their versions, and Windows tests verified their generated launch settings and the shared subprocess. Claude Code 2.1.280 recognized the generated project config and connected using the same launch settings in a temporary local config. Codex CLI 0.174.0-alpha.17 loaded the generated project registration when trust for the temporary worktree was supplied through a one-command override. The native macOS and Linux test suites and direct in-session queries in the four clients remain release qualification items. The existing three-platform CI workflow is ready to run on a remote branch when authorized.

The final `cargo build --release --locked --offline` passed. The release CLI returned `pub struct IndexReport` as its first citation at the README's 450-token budget.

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
- Improve source ranking for exact symbol queries so a tight context budget can include the definition alongside tests and references. Cover the case with a self-contained TypeScript fixture.
- Extend the credential test corpus and ignore policy verification. Redaction is heuristic. Keep project-specific sensitive paths in `.repomindignore` before indexing.
- Refine multiline credential detection so the source file containing the detector can be indexed.

## Release packaging

- The first GitHub CI run passed on Windows, macOS, and Linux. [CI run](https://github.com/jagadeeshgajula/RepoMind/actions/runs/48759448616)
- The manual release workflow builds Windows x64, macOS x64 and arm64, and Linux x64 and arm64 archives on native runners. It tests each extracted executable. Each package includes the project license and dependency notices. The publication step attaches the tested archives and SHA-256 checksums to the matching Git commit.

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

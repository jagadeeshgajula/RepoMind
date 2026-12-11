# RepoMind roadmap

## Initial engine

- Persist and incrementally update worktree-scoped source and memory in SQLite with FTS5.
- Watch file and Git changes, support source visibility checks, and expose Tree-sitter facts to MCP clients.
- Support keyword, concept-based semantic, and hybrid search with cited, budgeted context packs.
- Verify the engine with local Git operations, a stdio subprocess, and a repeatable indexing benchmark.

## Release hardening

- Verify Linux and macOS builds and filesystem watching, including case-only renames and external Git paths. Smoke-test all four MCP hosts.
- Measure cold start, retrieval latency, memory use, and event convergence on large monorepos. Profile Git-triggered and recovery scans, then reduce scan scope where reliable.
- Add cancellable background indexing, structured index health and progress, and recovery tests for overflow, interrupted transactions, and concurrent processes.
- Broaden the secret test corpus and detection patterns. Add explicit note deletion and retention controls.
- Expand module resolution and grammar coverage. Add reverse dependency queries and symbol-aware ranking.
- Evaluate an optional offline embedding model alongside the current semantic ranking. Keep the default self-contained.

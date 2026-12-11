# RepoMind development guidance

Read `RTK.md`, then `ARCHITECTURE.md` and `DEVELOPMENT_STATUS.md` before resuming development.

- Keep the engine in Rust and the default operation local and offline.
- Preserve worktree isolation, source freshness checks, and the redaction boundary when changing storage or retrieval.
- Keep MCP standard output reserved for protocol messages. Send diagnostics to standard error without source or memory text.
- Use `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`, and `cargo test --locked` before handing off a change. Update `DEVELOPMENT_STATUS.md` with the actual results and remaining work.
- Keep external writes, publication, and deployment subject to the user's explicit approval.

# RepoMind architecture

Each coding agent starts the same local Rust executable as an MCP subprocess for its worktree and exchanges newline-delimited JSON-RPC over stdio. Processes running as the same user against the same worktree share the default database. The server supports legacy initialization and modern request metadata and discovery. [MCP stdio specification](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)

The CLI's `setup` command records one executable and worktree in each client's project configuration. Claude Code and current VS Code can share `.mcp.json`. Setup also writes the settings used by earlier VS Code versions, Cursor, and Codex. It validates the selected files before editing, preserves unrelated settings, and applies each changed file by atomic replacement. MCP initialization and tool discovery run while the worktree opens in the background. Tool calls wait for the initial index.

## Storage and identity

SQLite stores file fingerprints, source chunks, symbols, outgoing dependencies, and durable notes. FTS5 indexes repository-relative paths and chunk contents. Insert and delete triggers maintain the FTS index in the same transaction as the source records. Unchanged BLAKE3 fingerprints skip parsing and database writes. WAL lets independent readers use coherent snapshots. An immediate write transaction serializes changes across processes targeting the same database.

The default location is a platform user-data directory. The database name and stored owner bind it to the canonical worktree path, the filesystem directory identity, and the Git marker when present. An open engine rechecks that identity before accessing its index or memory. Moving a worktree or replacing its Git metadata selects a new default database. Branches share worktree memory. Notes with a session ID are returned only for that ID, which serves as a lookup scope for trusted local callers.

## Indexing and freshness

A `notify` watcher starts before the initial scan. RepoMind uses the native watcher when available and falls back to polling every two seconds if it cannot start. Ordinary edits are coalesced and processed by path. Git metadata, renames, deletions, ignore changes, queue overflow, and periodic recovery trigger worktree reconciliation. Reconciliation reads eligible files to compare their fingerprints, reparses changed files, and removes absent or excluded records. External Git directories and shared refs are watched for linked worktrees. Git history, command output, and remote operations are outside the engine.

Each source retrieval uses one SQLite snapshot and verifies that each candidate is still visible under the active ignore rules and has the indexed BLAKE3 digest. Missing, modified, and newly ignored sources are omitted even when a watcher event is pending. A result can omit newly changed source until indexing catches up. Freshness is verified per file at retrieval time, and files can continue changing after the response.

## Source boundaries

RepoMind honors Git and repository ignore files, including `.repomindignore`. It prunes nested repositories, common credential and build directories, credential files, database files, and symlinks. Source must be regular UTF-8 text up to 512 KiB. Credential patterns redact entire matching lines before parsing and storage. A detected private-key or multiline credential block excludes the file, and explicit memory writes apply the same checks. The policy is heuristic and cannot identify every secret. Sensitive paths should be listed in `.repomindignore` before initial indexing. Runtime logs omit source and note contents.

## Retrieval and graph

Tree-sitter extracts named declarations and import or module edges for Rust, Python, JavaScript, TypeScript, and TSX. Edges are persisted with their source lines. Retrieval resolves common intra-worktree module paths and returns unresolved external or dynamic references as text. The graph is syntactic and has no compiler or package resolver. Rust `use` groups resolve each member to its module. Reverse dependencies and the outline's import counts are computed from the same resolver over current indexed files. Symbol lookup uses a lowercase name index and revalidates each file before returning it.

Search places chunks that declare an identifier named in the query ahead of the ranked results, so a tight budget includes the definition before references. Path filters restrict both the ranked pool and the returned excerpts, and filtered searches rank a deeper candidate pool.

Schema version 2 adds the symbol name index and refresh timestamps. Opening a version 1 database migrates it in place, keeps notes, and marks indexed files for reparsing on the next refresh.

Keyword ranking uses SQLite BM25. The local semantic mode expands common coding concepts and learns term associations from matching chunks in the current worktree. Hybrid search combines both rankings. The compiler deduplicates ranked chunks, preserves path and line citations, and measures the complete returned text with a locally bundled BPE tokenizer or a UTF-8 byte budget. Clients choose an encoding appropriate to their model. MCP framing and host prompts have their own budgets.

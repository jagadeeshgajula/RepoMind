# RepoMind architecture

Each coding agent starts the same local Rust executable as an MCP subprocess for its worktree and exchanges newline-delimited JSON-RPC over stdio. Processes running as the same user against the same worktree share the default database. The server supports legacy initialization and modern request metadata and discovery. [MCP stdio specification](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)

The CLI's `setup` command records one executable and worktree in each client's project configuration. Claude Code and current VS Code can share `.mcp.json`. Setup also writes the settings used by earlier VS Code versions, Cursor, and Codex. It validates the selected files before editing, preserves unrelated settings, and applies each changed file by atomic replacement. MCP initialization, discovery and status can respond while the worktree opens. Other calls can retry after the index is ready.

## Storage and identity

SQLite stores file fingerprints, source chunks, symbols, outgoing dependencies, and durable notes. FTS5 indexes repository-relative paths and chunk contents. Insert and delete triggers maintain the FTS index in the same transaction as the source records. Unchanged BLAKE3 fingerprints skip parsing and database writes. WAL lets independent readers use coherent snapshots. An immediate write transaction serializes changes across processes targeting the same database.

Schema version 4 tracks the derived-index revision independently. Opening an older index verifies ownership and transactionally invalidates source data while preserving notes and their IDs. A subsequent refresh rebuilds source data. Source readers validate the revision inside their snapshot. Writers validate it inside their immediate transaction, and table triggers require a connection-local writer function so a process from v0.1 cannot write after migration. Interrupted migration rolls back both metadata and source changes.

The default location is a platform user-data directory. The database name and stored owner bind it to the canonical worktree path, the filesystem directory identity, and the Git marker when present. An open engine rechecks that identity before accessing its index or memory. Moving a worktree or replacing its Git metadata selects a new default database. Branches share worktree memory. Notes with a session ID are returned only for that ID, which serves as a lookup scope for trusted local callers.

## Indexing and freshness

A `notify` watcher starts before the initial scan. RepoMind uses the native watcher when available and falls back to polling every two seconds. It batches ordinary edits, confirmed file deletions and paired file renames by path. Git metadata, ambiguous events, folder operations, ignore changes, queue overflow, and periodic recovery trigger worktree reconciliation. The watcher writes through a separate connection, and tool reads use SQLite snapshots. Reconciliation reads eligible files to compare their fingerprints, reparses changed files, and removes absent or excluded records. External Git directories and shared refs are watched for linked worktrees. Git history, command output, and remote operations are outside the engine.

Each source retrieval uses one SQLite snapshot and verifies that each candidate is still visible under the active ignore rules and has the indexed BLAKE3 digest. Missing, modified, and newly ignored sources are omitted even when a watcher event is pending. A result can omit newly changed source until indexing catches up. Freshness is verified per file at retrieval time, and files can continue changing after the response.

## Source boundaries

RepoMind honors Git and repository ignore files, including `.repomindignore`. It prunes nested repositories, common credential and build directories, credential files, database files, and symlinks. Source must be regular UTF-8 text up to 512 KiB. Credential patterns redact entire matching lines before parsing and storage. A detected private-key or multiline credential block excludes the file, and explicit memory writes apply the same checks. The policy is heuristic and cannot identify every secret. Sensitive paths should be listed in `.repomindignore` before initial indexing. Runtime logs omit source and note contents.

## Retrieval and graph

Tree-sitter extracts named declarations and import or module edges for Rust, Go, Python, JavaScript, TypeScript, and TSX. Edges are persisted with their source lines. Local Go module imports select a representative source file in the package. Direct dependents and bounded impact use the same resolver as file facts and cite import lines in their results. The graph describes syntactic imports.

Keyword ranking uses SQLite BM25. The local semantic mode expands common coding concepts and learns term associations from matching chunks in the current worktree. Hybrid search combines both rankings. The compiler deduplicates ranked chunks, preserves path and line citations, and measures the complete returned text with a locally bundled BPE tokenizer or a UTF-8 byte budget. Clients choose an encoding appropriate to their model. MCP framing and host prompts have their own budgets.

For a single identifier, hybrid search also retrieves exact case-sensitive definitions independently of full-text ranking. These candidates take precedence and carry a preferred evidence line through freshness verification. Literal matches take precedence over conceptual scores when choosing a short excerpt. The symbol-name index is installed on existing databases after the worktree ownership check.

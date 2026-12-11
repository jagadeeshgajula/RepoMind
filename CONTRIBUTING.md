# Contributing to RepoMind

Trying RepoMind on your own repository is a contribution. If something breaks or search misses the file you expected, a clear report helps.

## Where to start

- **Test on macOS or Linux.** Follow the [quick start](README.md#try-it), run the test suite, and report your OS, Rust version, and any step that failed.
- **Try an MCP client.** Follow the [client setup](README.md#connect-a-coding-agent). Check that the tools appear, a search cites the right file, and an edit becomes searchable. Include the client version in your report.
- **Improve a search result.** Try reproducing the [search ranking issue](DEVELOPMENT_STATUS.md#search-ranking) with a small fixture that defines a symbol and references it in tests.

Check the open issues before starting a pull request. If you have a larger change in mind, an issue is a good place to discuss the approach.

## Reporting a problem

Include your OS, the RepoMind version or commit, the command or MCP tool call, and what you expected to see. For a search issue, include the query, token budget, and the file you expected it to find. Use a public repository or a small fixture you can share. Leave credentials, private source, and local databases out of the report.

## Sending a pull request

Fork the repository, create a branch, and keep the pull request focused on one change. Describe what changed and how you checked it. Link the issue if there is one.

Install Rust, a native C compiler, and Git, then run these from the RepoMind root.

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

The [architecture notes](ARCHITECTURE.md) explain how the index is stored, refreshed, and checked before returning a result.

RepoMind uses the [Apache License, Version 2.0](LICENSE). Contribute only material you have permission to share under those terms.

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use repomind::{
    Engine, MemoryKind,
    context::{SearchMode, Tokenizer},
    mcp,
    watch::WatchService,
};
use std::{io, path::PathBuf};
use tracing_subscriber::EnvFilter;

mod setup;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Args)]
struct Repo {
    /// Absolute or working-directory-relative repository or worktree root.
    #[arg(long)]
    repo: PathBuf,
    /// Override the per-worktree database location.
    #[arg(long)]
    database: Option<PathBuf>,
}

impl Repo {
    fn open(&self) -> Result<Engine> {
        Engine::open(&self.repo, self.database.as_deref())
    }

    /// Open and reconcile the index before a source query.
    fn current(&self) -> Result<Engine> {
        let mut engine = self.open()?;
        engine.refresh()?;
        Ok(engine)
    }
}

fn print(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}

#[derive(Subcommand)]
enum Command {
    /// Register the same local MCP server with coding clients for a worktree.
    Setup {
        /// Worktree to configure. Defaults to the current directory.
        #[arg(long, default_value = ".")]
        repo: PathBuf,
        /// Configure selected clients. Repeat this option to choose more than one.
        #[arg(long, value_enum)]
        client: Vec<setup::Client>,
        /// Replace a conflicting RepoMind entry.
        #[arg(long)]
        replace: bool,
        /// Show which configuration files would change.
        #[arg(long)]
        dry_run: bool,
    },
    /// Keep the index current and serve MCP over standard input/output.
    Serve(Repo),
    /// Reconcile the worktree with its persistent index.
    Index(Repo),
    /// Query the index and print a JSON context pack.
    Search {
        #[command(flatten)]
        repo: Repo,
        #[arg(long, default_value_t = 2_000)]
        budget: usize,
        #[arg(long, value_enum, default_value_t = SearchMode::Hybrid)]
        mode: SearchMode,
        #[arg(long, value_enum, default_value_t = Tokenizer::O200k)]
        tokenizer: Tokenizer,
        /// Limit results to a path prefix or glob. Repeat for more than one.
        #[arg(long = "path")]
        paths: Vec<String>,
        query: String,
    },
    /// Find declarations by name.
    Symbols {
        #[command(flatten)]
        repo: Repo,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        name: String,
    },
    /// List files whose local imports resolve to a repository-relative file.
    Dependents {
        #[command(flatten)]
        repo: Repo,
        path: String,
    },
    /// Print a budgeted map of files and declarations.
    Outline {
        #[command(flatten)]
        repo: Repo,
        #[arg(long, default_value_t = 2_000)]
        budget: usize,
        #[arg(long, value_enum, default_value_t = Tokenizer::O200k)]
        tokenizer: Tokenizer,
        /// Limit the map to a path prefix or glob. Repeat for more than one.
        #[arg(long = "path")]
        paths: Vec<String>,
    },
    /// Print index counts and refresh times.
    Status(Repo),
    /// Print worktree notes, newest first.
    Recall {
        #[command(flatten)]
        repo: Repo,
        #[arg(long, value_enum)]
        kind: Option<MemoryKind>,
        #[arg(long)]
        session: Option<String>,
        /// Only notes containing every word.
        #[arg(long)]
        query: Option<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Delete a note by ID.
    Forget {
        #[command(flatten)]
        repo: Repo,
        #[arg(long)]
        session: Option<String>,
        id: i64,
    },
    /// Print symbols and dependency edges for a repository-relative file.
    Inspect {
        #[command(flatten)]
        repo: Repo,
        path: String,
    },
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .init();
    match Cli::parse().command {
        Command::Setup {
            repo,
            client,
            replace,
            dry_run,
        } => setup::run(&repo, &client, replace, dry_run),
        Command::Serve(repo) => mcp::run_background(
            move || repo.open().and_then(WatchService::start),
            io::stdin().lock(),
            io::stdout().lock(),
        ),
        Command::Index(repo) => {
            println!("{}", serde_json::to_string(&repo.open()?.refresh()?)?);
            Ok(())
        }
        Command::Search {
            repo,
            budget,
            mode,
            tokenizer,
            paths,
            query,
        } => {
            let engine = repo.current()?;
            print(&engine.search_in(&query, mode, budget, tokenizer, &paths)?)
        }
        Command::Inspect { repo, path } => print(&repo.current()?.facts(&path)?),
        Command::Symbols {
            repo,
            kind,
            limit,
            name,
        } => print(&repo.current()?.symbols(&name, kind.as_deref(), limit)?),
        Command::Dependents { repo, path } => print(&repo.current()?.dependents(&path)?),
        Command::Outline {
            repo,
            budget,
            tokenizer,
            paths,
        } => {
            let outline = repo.current()?.outline(&paths, budget, tokenizer)?;
            print!("{}", outline.text);
            Ok(())
        }
        Command::Status(repo) => print(&repo.open()?.status()?),
        Command::Recall {
            repo,
            kind,
            session,
            query,
            limit,
        } => print(&repo.open()?.recall_matching(
            kind,
            session.as_deref(),
            query.as_deref(),
            limit,
        )?),
        Command::Forget { repo, session, id } => {
            let deleted = repo.open()?.forget(id, session.as_deref())?;
            print(&serde_json::json!({ "deleted": deleted }))
        }
    }
}

use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use repomind::{
    Engine,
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
        query: String,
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
            query,
        } => {
            let mut engine = repo.open()?;
            engine.refresh()?;
            println!(
                "{}",
                serde_json::to_string(&engine.search(
                    &query,
                    SearchMode::Hybrid,
                    budget,
                    Tokenizer::O200k
                )?)?
            );
            Ok(())
        }
        Command::Inspect { repo, path } => {
            let mut engine = repo.open()?;
            engine.refresh()?;
            println!("{}", serde_json::to_string(&engine.facts(&path)?)?);
            Ok(())
        }
    }
}

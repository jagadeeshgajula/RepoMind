use anyhow::Result;
use clap::{Args, Parser, Subcommand};
use repomind::{
    Engine,
    context::{SearchMode, SearchScope, Tokenizer},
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
        #[arg(long, value_enum, default_value = "hybrid")]
        mode: SearchMode,
        #[arg(long, value_enum, default_value = "o200k")]
        tokenizer: Tokenizer,
        #[arg(long)]
        include: Vec<String>,
        #[arg(long)]
        exclude: Vec<String>,
        query: String,
    },
    /// Print symbols and dependency edges for a repository-relative file.
    Inspect {
        #[command(flatten)]
        repo: Repo,
        path: String,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Find exact declarations by name.
    Symbols {
        #[command(flatten)]
        repo: Repo,
        name: String,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Find files that directly import a repository path.
    Dependents {
        #[command(flatten)]
        repo: Repo,
        path: String,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Follow imports up to a specified depth.
    Impact {
        #[command(flatten)]
        repo: Repo,
        #[arg(required = true)]
        paths: Vec<String>,
        #[arg(long, default_value_t = 2)]
        depth: usize,
        #[arg(long, default_value_t = 50)]
        limit: usize,
    },
    /// Return a budgeted declaration map.
    Map {
        #[command(flatten)]
        repo: Repo,
        #[arg(long, default_value_t = 2000)]
        budget: usize,
        #[arg(long, value_enum, default_value = "o200k")]
        tokenizer: Tokenizer,
        #[arg(long)]
        prefix: Option<String>,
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
            include,
            exclude,
            query,
        } => {
            let mut engine = repo.open()?;
            engine.refresh()?;
            println!(
                "{}",
                serde_json::to_string(&engine.search_scoped(
                    &query,
                    mode,
                    budget,
                    tokenizer,
                    &SearchScope { include, exclude },
                )?)?
            );
            Ok(())
        }
        Command::Inspect {
            repo,
            path,
            limit,
            cursor,
        } => {
            let mut engine = repo.open()?;
            let facts = engine.inspect_current(&path)?;
            if limit.is_some() || cursor.is_some() {
                let cursor = cursor.as_deref().map(serde_json::from_str).transpose()?;
                print_json(&engine.facts_page(&path, cursor.as_ref(), limit.unwrap_or(100))?)
            } else {
                print_json(&facts)
            }
        }
        Command::Symbols { repo, name, limit } => {
            let mut engine = repo.open()?;
            engine.refresh()?;
            print_json(&engine.symbols(&name, limit)?)
        }
        Command::Dependents { repo, path, limit } => {
            let mut engine = repo.open()?;
            engine.refresh()?;
            print_json(&engine.dependents(&path, limit)?)
        }
        Command::Impact {
            repo,
            paths,
            depth,
            limit,
        } => {
            let mut engine = repo.open()?;
            engine.refresh()?;
            print_json(&engine.impact(&paths, depth, limit)?)
        }
        Command::Map {
            repo,
            budget,
            tokenizer,
            prefix,
        } => {
            let mut engine = repo.open()?;
            engine.refresh()?;
            print_json(&engine.repository_map(budget, tokenizer, prefix.as_deref())?)
        }
    }
}

fn print_json(value: &impl serde::Serialize) -> Result<()> {
    println!("{}", serde_json::to_string(value)?);
    Ok(())
}

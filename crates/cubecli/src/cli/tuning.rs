use std::path::PathBuf;

use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum TuneCommand {
    /// Browse, search or inspect the current project catalog
    Inspect {
        /// Inspect one stable catalog ID or a unique recipe ID
        id: Option<String>,
        #[arg(short, long, default_value = "")]
        query: String,
        /// Scope the catalog by repeating this flag for each path component
        #[arg(long)]
        path: Vec<String>,
        #[arg(long, default_value_t = 0)]
        offset: usize,
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        json: bool,
    },
    /// Compare catalog entries or scenario variants
    Compare {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Validate an entry, plan or scenario
    Validate {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Preview a typed change request without writing to the project
    Plan {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(long)]
        json: bool,
    },
    /// Apply a reviewed change request to a stopped server
    Apply {
        #[arg(short, long)]
        input: PathBuf,
        #[arg(long)]
        plan_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Roll back an applied tuning commit on a stopped server
    Rollback {
        commit_id: String,
        #[arg(long)]
        json: bool,
    },
    /// Request datapack activation for a reviewed tuning commit
    Activate {
        commit_id: String,
        #[arg(long)]
        json: bool,
    },
}

//! Admin CLI (Phase 0 skeleton; real commands land with scanner/storage).

use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "libris", about = "LibrisGratiaLibris admin CLI")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Validate server config.
    ConfigCheck {
        #[arg(long)]
        config: Option<String>,
    },
    /// Placeholder: add a collection (Phase 1+).
    CollectionAdd { path: String },
    /// Placeholder: scan a collection (Phase 1+).
    Scan { collection: String },
    /// Placeholder: inspect a file's metadata (Phase 1+).
    Inspect { file: String },
    /// Placeholder: rebuild the search index (Phase 2+).
    Reindex,
    /// Placeholder: consistent backup (Phase 3+).
    Backup { out: String },
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::ConfigCheck { .. } => {
            println!("config check: wire to libris-server --check-config in Phase 1");
        }
        _ => println!("not yet implemented in Phase 0 (see docs/implementation-plan.md)"),
    }
    Ok(())
}

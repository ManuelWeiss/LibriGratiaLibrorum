//! Admin CLI: collections, scans, inspection, integrity, backup.

// S3 storage backend (ADR-0004 D6): the `s3` feature links `lgl-s3`.
// `collection-add --backend s3` is registration-only (no S3 I/O), so
// it needs no client; the client is consumed by the scanner through
// `cmd_helpers::s3_store_for`. This import proves linkage for the
// cargo unused-dependency lint and links nothing at runtime.
#[cfg(feature = "s3")]
#[allow(unused_imports)]
use lgl_s3 as _s3_linked;

mod backend;
mod cmd_helpers;
mod commands;
mod commands_admin;
mod shares;
mod tokens;
mod users;
mod watch;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "lgl", about = "Libri gratia librorum admin CLI")]
pub(crate) struct Cli {
    /// Data directory (db.sqlite, cache/). Env LGL_DATA_DIR, default ./data.
    #[arg(long, global = true)]
    pub(crate) data_dir: Option<PathBuf>,
    #[command(subcommand)]
    pub(crate) cmd: Cmd,
}

#[derive(Debug, Subcommand)]
pub(crate) enum Cmd {
    /// Validate server config (delegates to lgl-server).
    ConfigCheck {
        #[arg(long)]
        config: Option<String>,
    },
    /// Register a collection. Local (default): `PATH` is the
    /// collection directory. With `--backend s3`, the collection
    /// lives in a bucket prefix instead and `PATH` is omitted.
    #[command(alias = "collection-create")]
    CollectionAdd {
        /// Local collection directory (required unless `--backend s3`).
        path: Option<String>,
        /// Collection name (local: defaults to the directory basename;
        /// s3: explicit `--name` is required).
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "readonly")]
        mode: String,
        /// Storage backend: `local` (default) or `s3`.
        #[arg(long, default_value = "local")]
        backend: String,
        /// S3 bucket (required for `--backend s3`).
        #[arg(long)]
        bucket: Option<String>,
        /// S3 key prefix (required for `--backend s3`).
        #[arg(long)]
        prefix: Option<String>,
        /// S3 region override (e.g. AWS region; Cloudflare R2 uses `auto`).
        #[arg(long)]
        region: Option<String>,
        /// S3 endpoint URL override (default: AWS; R2/SeaweedFS set this).
        #[arg(long)]
        endpoint: Option<String>,
    },
    /// List collections.
    CollectionList,
    /// Scan a collection by name.
    Scan {
        collection: String,
        #[arg(long, default_value_t = false)]
        deep: bool,
        #[arg(long, default_value_t = false)]
        enqueue: bool,
        /// Break a held scan lock before scanning (inline scans only).
        #[arg(long, default_value_t = false)]
        force: bool,
    },
    /// Watch a collection and rescan it when files change.
    Watch {
        collection: String,
        #[arg(long = "settle-secs", default_value_t = 5)]
        settle_secs: u64,
        #[arg(long = "rescan-every-hours")]
        rescan_every_hours: Option<u64>,
    },
    /// Probe and parse a single file, printing metadata as JSON.
    Inspect { file: String },
    /// Integrity check of the library database.
    Reindex,
    /// Consistent backup: checkpoint, quiesce, copy the database file.
    Backup { out: String },
    /// Manage users.
    User {
        #[command(subcommand)]
        cmd: UserCmd,
    },
    /// Manage API tokens.
    Token {
        #[command(subcommand)]
        cmd: TokenCmd,
    },
    /// Manage collection sharing.
    Share {
        #[command(subcommand)]
        cmd: ShareCmd,
    },
    /// Run job worker.
    Worker {
        #[command(subcommand)]
        cmd: WorkerCmd,
    },
    /// Search books.
    Search {
        query: String,
        #[arg(long)]
        collection: Vec<String>,
        #[arg(long, default_value_t = 10)]
        limit: i64,
    },
    /// (Re)build the full-text chunk index for present EPUB files
    /// (Phase A backfill; skips unchanged fingerprints; MOBI/AZW3 are
    /// explicitly NOT indexed). With --embed-model, also embeds chunk
    /// vectors (local model, e.g. nomic-embed-text-v1.5; needs the model
    /// cache under <data_dir>/fastembed_cache, first run downloads).
    Index {
        /// Limit to one collection by name (default: all collections).
        #[arg(long)]
        collection: Option<String>,
        /// Opt into semantic vectors with this model selector
        /// (nomic-embed-text-v1.5, nomic-embed-text-v1.5-quantized).
        #[arg(long = "embed-model")]
        embed_model: Option<String>,
        /// Embedding dimension (64..=768, default 512).
        #[arg(long = "embed-dims", default_value_t = 512)]
        embed_dims: usize,
    },
    /// Import Calibre metadata (read-only) into a scanned collection.
    Calibre {
        #[command(subcommand)]
        cmd: CalibreCmd,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum UserCmd {
    /// Add a user.
    Add {
        username: String,
        #[arg(long)]
        admin: bool,
        #[arg(long = "display-name")]
        display_name: Option<String>,
        #[arg(long = "password-stdin")]
        password_stdin: bool,
    },
    /// List users.
    List,
    /// Disable a user.
    Disable { username: String },
    /// Enable a user.
    Enable { username: String },
}

#[derive(Debug, Subcommand)]
pub(crate) enum TokenCmd {
    /// Mint a token.
    Mint {
        username: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        scopes: Option<String>,
        #[arg(long = "expires-days")]
        expires_days: Option<i64>,
    },
    /// List tokens.
    List { username: String },
    /// Revoke a token.
    Revoke { id: i64 },
}

#[derive(Debug, Subcommand)]
pub(crate) enum ShareCmd {
    /// Grant access.
    Add {
        #[arg(long)]
        collection: String,
        #[arg(long)]
        user: String,
        #[arg(long, default_value = "read")]
        level: String,
    },
    /// Revoke access (idempotent).
    Remove {
        #[arg(long)]
        collection: String,
        #[arg(long)]
        user: String,
    },
    /// List members.
    List {
        #[arg(long)]
        collection: String,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum WorkerCmd {
    /// Run the worker.
    Run {
        #[arg(long, conflicts_with = "until_idle")]
        once: bool,
        #[arg(long, conflicts_with = "once")]
        until_idle: bool,
        #[arg(long)]
        kinds: Option<String>,
        #[arg(long = "lease-secs", default_value_t = 300)]
        lease_secs: i64,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum CalibreCmd {
    /// Import Calibre metadata into a collection of already-scanned books.
    Import {
        #[arg(long)]
        collection: String,
        #[arg(long = "calibre-db")]
        calibre_db: String,
        #[arg(long = "dry-run", default_value_t = false)]
        dry_run: bool,
    },
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();
    let cli = Cli::parse();
    commands::run(cli)
}

#[cfg(test)]
mod cli_test_support;
#[cfg(test)]
mod cli_tests;
#[cfg(test)]
mod cli_tests2;
#[cfg(test)]
mod collection_tests;
#[cfg(test)]
mod index_cmd_tests;

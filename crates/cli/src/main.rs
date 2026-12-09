//! Admin CLI: collections, scans, inspection, integrity, backup.

use clap::{Parser, Subcommand};
use libris_core::CollectionMode;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(name = "libris", about = "LibrisGratiaLibris admin CLI")]
struct Cli {
    /// Data directory (db.sqlite, cache/). Env LIBRIS_DATA_DIR, default ./data.
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Debug, Subcommand)]
enum Cmd {
    /// Validate server config (delegates to libris-server).
    ConfigCheck {
        #[arg(long)]
        config: Option<String>,
    },
    /// Register a directory as a collection (never writes into it unless managed).
    CollectionAdd {
        path: String,
        #[arg(long)]
        name: Option<String>,
        #[arg(long, default_value = "readonly")]
        mode: String,
    },
    /// List collections.
    CollectionList,
    /// Scan a collection by name.
    Scan {
        collection: String,
        #[arg(long, default_value_t = false)]
        deep: bool,
    },
    /// Probe and parse a single file, printing metadata as JSON.
    Inspect { file: String },
    /// Integrity check of the library database.
    Reindex,
    /// Consistent backup: checkpoint, quiesce, copy the database file.
    Backup { out: String },
}

fn data_dir(cli: &Cli) -> PathBuf {
    if let Some(d) = &cli.data_dir {
        return d.clone();
    }
    if let Ok(v) = std::env::var("LIBRIS_DATA_DIR") {
        return PathBuf::from(v);
    }
    PathBuf::from("./data")
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio runtime")
}

fn open_db(dir: &PathBuf) -> anyhow::Result<libris_storage::Db> {
    if let Some(parent) = dir.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::create_dir_all(dir)?;
    Ok(rt().block_on(libris_storage::Db::open(&dir.join("db.sqlite")))?)
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();
    let cli = Cli::parse();
    let dir = data_dir(&cli);
    match cli.cmd {
        Cmd::ConfigCheck { .. } => {
            println!("use `libris-server --check-config [--config FILE]` to validate config");
        }
        Cmd::CollectionAdd { path, name, mode } => {
            let mode = match mode.as_str() {
                "readonly" => CollectionMode::Readonly,
                "managed" => CollectionMode::Managed,
                other => anyhow::bail!("invalid mode {other:?}: use readonly|managed"),
            };
            let canon = PathBuf::from(&path)
                .canonicalize()
                .map_err(|e| anyhow::anyhow!("bad collection path {path:?}: {e}"))?;
            if !canon.is_dir() {
                anyhow::bail!("not a directory: {}", canon.display());
            }
            let name = name.unwrap_or_else(|| {
                canon
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "library".to_string())
            });
            let root = canon
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("collection path is not valid UTF-8"))?;
            let db = open_db(&dir)?;
            let row = rt().block_on(db.create_collection(&name, root, mode, false, None))?;
            println!("added collection {} ({})", row.name, row.uuid);
        }
        Cmd::CollectionList => {
            let db = open_db(&dir)?;
            for c in rt().block_on(db.list_collections())? {
                println!("{}  {}  {}  {}", c.uuid, c.name, c.mode, c.root_path);
            }
        }
        Cmd::Scan { collection, deep } => {
            let db = open_db(&dir)?;
            let opts = libris_scanner::ScanOptions {
                deep,
                cache_dir: dir.join("cache"),
                ..Default::default()
            };
            let rep = rt().block_on(libris_scanner::scan_collection(&db, &collection, &opts))?;
            println!(
                "scan {collection}: {:?} gen={} added={} updated={} moved={} restored={} missing={}",
                rep.outcome,
                rep.generation,
                rep.added,
                rep.updated,
                rep.moved,
                rep.restored,
                rep.missing
            );
            for w in &rep.warnings {
                println!("warning: {w}");
            }
            if matches!(
                rep.outcome,
                libris_scanner::ScanOutcome::Aborted | libris_scanner::ScanOutcome::Failed
            ) {
                anyhow::bail!("scan did not complete: {:?}", rep.outcome);
            }
        }
        Cmd::Inspect { file } => {
            use libris_formats::{FormatHandler, ParseLimits};
            use std::io::Read as _;
            let path = PathBuf::from(&file);
            let mut f = std::fs::File::open(&path)?;
            let mut head = [0u8; 4096];
            let mut n = 0;
            while n < head.len() {
                match f.read(&mut head[n..]) {
                    Ok(0) => break,
                    Ok(k) => n += k,
                    Err(e) => anyhow::bail!("read failed: {e}"),
                }
            }
            let limits = ParseLimits::default();
            let epub = libris_formats::epub::EpubHandler::new(limits.clone());
            let mobi = libris_formats::mobi::MobiHandler::new(limits.clone());
            let (kind, md, cover, toc) = if epub.probe(&head[..n]) {
                let md = epub.extract_metadata(&mut f)?;
                let cover = epub.extract_cover(&mut f)?.map(|c| c.mime);
                let toc = epub.read_toc(&mut f)?;
                ("epub", md, cover, toc.len())
            } else if mobi.probe(&head[..n]) {
                let md = mobi.extract_metadata(&mut f)?;
                ("mobi", md, None, 0)
            } else {
                anyhow::bail!("unrecognized format (not EPUB/MOBI)");
            };
            let out = serde_json::json!({
                "file": file,
                "kind": kind,
                "metadata": md,
                "cover": cover,
                "toc_entries": toc,
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        Cmd::Reindex => {
            let db = open_db(&dir)?;
            let res = rt().block_on(db.integrity_check())?;
            println!("integrity_check: {res}");
            if res != "ok" {
                anyhow::bail!("integrity check failed");
            }
        }
        Cmd::Backup { out } => {
            let db = open_db(&dir)?;
            rt().block_on(db.checkpoint())
                .map_err(|e| anyhow::anyhow!("checkpoint failed: {e}"))?;
            rt().block_on(db.pool().close());
            let src = dir.join("db.sqlite");
            let dst = PathBuf::from(&out);
            std::fs::copy(&src, &dst)?;
            for suffix in ["-wal", "-shm"] {
                let s = PathBuf::from(format!("{}{suffix}", src.display()));
                if s.exists() {
                    let d = PathBuf::from(format!("{}{suffix}", dst.display()));
                    std::fs::copy(&s, &d)?;
                }
            }
            println!("backup written to {out}");
        }
    }
    Ok(())
}

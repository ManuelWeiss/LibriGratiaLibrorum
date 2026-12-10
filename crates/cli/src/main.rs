//! Admin CLI: collections, scans, inspection, integrity, backup.

use clap::{Parser, Subcommand};
use libris_core::CollectionMode;
use libris_jobs::{HandlerError, JobHandler, JobKind, JobOutcome, Worker, idempotency_key};
use libris_scanner::watch::{WatchOptions, Watcher};
use libris_scanner::{ScanOutcome, ScanReport};
use libris_storage::{Db, JobRow, MemberRow, SearchHit, TokenRow, UserRow};
use std::path::{Path, PathBuf};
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
        #[arg(long, default_value_t = false)]
        enqueue: bool,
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
    /// Import Calibre metadata (read-only) into a scanned collection.
    Calibre {
        #[command(subcommand)]
        cmd: CalibreCmd,
    },
}

#[derive(Debug, Subcommand)]
enum UserCmd {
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
enum TokenCmd {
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
enum ShareCmd {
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
enum WorkerCmd {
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
enum CalibreCmd {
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

#[derive(Debug)]
struct CliHandler {
    db: Db,
    data_dir: PathBuf,
}

impl JobHandler for CliHandler {
    async fn handle(&self, job: &JobRow) -> Result<JobOutcome, HandlerError> {
        match job.kind.as_str() {
            "scan_collection" => {
                let v: serde_json::Value = serde_json::from_str(&job.payload_json)
                    .map_err(|e| HandlerError::permanent(format!("bad payload: {e}")))?;
                let collection = v
                    .get("collection")
                    .and_then(|c| c.as_str())
                    .ok_or_else(|| HandlerError::permanent("missing collection"))?
                    .to_string();
                let deep = v.get("deep").and_then(|d| d.as_bool()).unwrap_or(false);
                let opts = libris_scanner::ScanOptions {
                    deep,
                    cache_dir: self.data_dir.join("cache"),
                    ..Default::default()
                };
                let rep = libris_scanner::scan_collection(&self.db, &collection, &opts)
                    .await
                    .map_err(|e| HandlerError::retry(e.to_string()))?;
                if matches!(rep.outcome, ScanOutcome::Aborted | ScanOutcome::Failed) {
                    Err(HandlerError::retry(format!(
                        "scan did not complete: {:?}",
                        rep.outcome
                    )))
                } else {
                    Ok(JobOutcome::Done)
                }
            }
            "reindex" => {
                self.db
                    .reindex_fts()
                    .await
                    .map_err(|e| HandlerError::retry(e.to_string()))?;
                Ok(JobOutcome::Done)
            }
            other => Err(HandlerError::permanent(format!(
                "unsupported kind: {other}"
            ))),
        }
    }
}

async fn user_add(
    db: &Db,
    data_dir: &Path,
    username: &str,
    admin: bool,
    display_name: Option<&str>,
    password: &str,
) -> anyhow::Result<UserRow> {
    let _ = data_dir;
    let n = username.chars().count();
    if n == 0 || n > 64 {
        anyhow::bail!("username must be 1-64 characters");
    }
    if password.chars().count() < 12 {
        anyhow::bail!("password must be at least 12 characters");
    }
    let is_first = db.list_users().await?.is_empty();
    let role = if is_first || admin { "admin" } else { "user" };
    if is_first {
        println!("first user: granted admin");
    }
    let hash = libris_auth::hash_password(password)?;
    let row = db.create_user(username, display_name, &hash, role).await?;
    println!(
        "user {} id={} uuid={} role={}",
        row.username, row.id, row.uuid, row.role
    );
    Ok(row)
}

async fn user_list(db: &Db, data_dir: &Path) -> anyhow::Result<Vec<UserRow>> {
    let _ = data_dir;
    let users = db.list_users().await?;
    for u in &users {
        println!("{} {} {} disabled={}", u.id, u.username, u.role, u.disabled);
    }
    Ok(users)
}

async fn user_disable(db: &Db, data_dir: &Path, username: &str) -> anyhow::Result<UserRow> {
    let _ = data_dir;
    let u = db.get_user_by_name(username).await?;
    db.disable_user(u.id, true).await?;
    println!("disabled user {username}");
    Ok(db.get_user(u.id).await?)
}

async fn user_enable(db: &Db, data_dir: &Path, username: &str) -> anyhow::Result<UserRow> {
    let _ = data_dir;
    let u = db.get_user_by_name(username).await?;
    db.disable_user(u.id, false).await?;
    println!("enabled user {username}");
    Ok(db.get_user(u.id).await?)
}

async fn token_mint(
    db: &Db,
    data_dir: &Path,
    username: &str,
    name: &str,
    scopes: &[String],
    expires_days: Option<i64>,
) -> anyhow::Result<(TokenRow, String)> {
    let _ = data_dir;
    let empty;
    let effective: &[String] = if scopes.is_empty() {
        empty = vec!["read".to_string()];
        &empty
    } else {
        scopes
    };
    for s in effective {
        if s != "read" && s != "write" {
            anyhow::bail!("invalid scope {s:?}: use read|write");
        }
    }
    let user = db.get_user_by_name(username).await?;
    let (presented, prefix, token_hash) = libris_auth::mint_token();
    let expires_at = expires_days.map(libris_auth::expiry_after_days);
    let scopes_json = serde_json::to_string(effective)?;
    let row = db
        .create_token(
            user.id,
            name,
            &prefix,
            &token_hash,
            &scopes_json,
            expires_at.as_deref(),
        )
        .await?;
    let prefix_out = row.prefix.as_deref().unwrap_or(&prefix);
    println!(
        "token id={} name={} prefix={}",
        row.id, row.name, prefix_out
    );
    println!("secret: {presented}");
    println!("WARNING: shown once and never stored.");
    Ok((row, presented))
}

async fn token_list(db: &Db, data_dir: &Path, username: &str) -> anyhow::Result<Vec<TokenRow>> {
    let _ = data_dir;
    let user = db.get_user_by_name(username).await?;
    let toks = db.list_user_tokens(user.id).await?;
    for t in &toks {
        let prefix = t.prefix.as_deref().unwrap_or("");
        let expires = t.expires_at.as_deref().unwrap_or("never");
        let last_used = t.last_used_at.as_deref().unwrap_or("-");
        println!(
            "id={} name={} prefix={} scopes={} expires={} last_used={}",
            t.id, t.name, prefix, t.scopes, expires, last_used
        );
    }
    Ok(toks)
}

async fn token_revoke(db: &Db, data_dir: &Path, id: i64) -> anyhow::Result<()> {
    let _ = data_dir;
    db.revoke_token(id).await?;
    println!("ok");
    Ok(())
}

async fn share_add(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    user: &str,
    level: &str,
) -> anyhow::Result<()> {
    let _ = data_dir;
    if level != "read" && level != "write" {
        anyhow::bail!("invalid level {level:?}: use read|write");
    }
    let coll = db.get_collection_by_name(collection).await?;
    let u = db.get_user_by_name(user).await?;
    db.grant_access(coll.id, u.id, level, Some("cli")).await?;
    println!("granted {level} on {collection} to {user}");
    Ok(())
}

async fn share_remove(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    user: &str,
) -> anyhow::Result<()> {
    let _ = data_dir;
    let coll = db.get_collection_by_name(collection).await?;
    let u = db.get_user_by_name(user).await?;
    db.revoke_access(coll.id, u.id).await?;
    println!("ok");
    Ok(())
}

async fn share_list(db: &Db, data_dir: &Path, collection: &str) -> anyhow::Result<Vec<MemberRow>> {
    let _ = data_dir;
    let coll = db.get_collection_by_name(collection).await?;
    let members = db.list_members(coll.id).await?;
    for m in &members {
        println!("{} {} {}", m.username, m.level, m.granted_at);
    }
    Ok(members)
}

async fn watch_cmd(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    settle_secs: u64,
    rescan_every_hours: Option<u64>,
) -> anyhow::Result<()> {
    if !(1..=300).contains(&settle_secs) {
        anyhow::bail!("--settle-secs must be between 1 and 300, got {settle_secs}");
    }
    let rescan = match rescan_every_hours {
        Some(0) | None => None,
        Some(h) if h <= 168 => Some(h),
        Some(h) => anyhow::bail!("--rescan-every-hours must be between 1 and 168, got {h}"),
    };
    let opts = WatchOptions {
        settle_secs,
        rescan_every_hours: rescan,
        cache_dir: data_dir.join("cache"),
    };
    let (tx, rx) = tokio::sync::watch::channel(false);
    let mut handle = tokio::spawn(Watcher::run(db.clone(), collection.to_string(), opts, rx));
    tokio::select! {
        _ = wait_for_shutdown_signal() => {
            let _ = tx.send(true);
            handle.await??;
            println!("watch stopped");
        }
        res = &mut handle => {
            // The watcher finished before any signal (e.g. an unknown
            // collection): propagate its error instead of waiting for a
            // shutdown that will never arrive.
            res??;
        }
    }
    Ok(())
}

async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(s) => s,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

async fn scan_inline(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    deep: bool,
) -> anyhow::Result<ScanReport> {
    let opts = libris_scanner::ScanOptions {
        deep,
        cache_dir: data_dir.join("cache"),
        ..Default::default()
    };
    let rep = libris_scanner::scan_collection(db, collection, &opts).await?;
    println!(
        "scan {collection}: {:?} gen={} added={} updated={} moved={} restored={} missing={}",
        rep.outcome, rep.generation, rep.added, rep.updated, rep.moved, rep.restored, rep.missing
    );
    for w in &rep.warnings {
        println!("warning: {w}");
    }
    if matches!(rep.outcome, ScanOutcome::Aborted | ScanOutcome::Failed) {
        anyhow::bail!("scan did not complete: {:?}", rep.outcome);
    }
    Ok(rep)
}

async fn scan_enqueue(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    deep: bool,
) -> anyhow::Result<JobRow> {
    let _ = data_dir;
    let key = idempotency_key(JobKind::ScanCollection, collection);
    let payload = serde_json::json!({"collection": collection, "deep": deep}).to_string();
    let job = db
        .enqueue_job("scan_collection", &key, &payload, 0, 3, 0)
        .await?;
    println!("enqueued job id={} key={}", job.id, job.idempotency_key);
    Ok(job)
}

async fn worker_run(
    db: &Db,
    data_dir: &Path,
    once: bool,
    until_idle: bool,
    kinds: Vec<String>,
    lease_secs: i64,
) -> anyhow::Result<usize> {
    let _ = until_idle;
    for k in &kinds {
        if k != "scan_collection" && k != "reindex" {
            anyhow::bail!("unsupported kind: {k}");
        }
    }
    let recovered = db.recover_crashed().await?;
    println!("recovered {recovered} stale jobs");
    let handler = CliHandler {
        db: db.clone(),
        data_dir: data_dir.to_path_buf(),
    };
    let worker = Worker::new(db.clone(), kinds, lease_secs, handler);
    if once {
        let did = worker.run_once().await?;
        Ok(if did { 1 } else { 0 })
    } else {
        let n = worker.run_until_idle().await?;
        Ok(n)
    }
}

async fn search_cmd(
    db: &Db,
    data_dir: &Path,
    query: &str,
    collections: &[String],
    limit: i64,
) -> anyhow::Result<Vec<SearchHit>> {
    let _ = data_dir;
    let ids: Vec<i64> = if collections.is_empty() {
        db.list_collections()
            .await?
            .into_iter()
            .map(|c| c.id)
            .collect()
    } else {
        let mut out = Vec::new();
        for name in collections {
            let c = db.get_collection_by_name(name).await?;
            out.push(c.id);
        }
        out
    };
    let hits = db.search_books(&ids, query, limit).await?;
    for h in &hits {
        println!("{} {}", h.book_id, h.title);
        println!("  {}", h.snippet);
    }
    Ok(hits)
}

async fn calibre_import(
    db: &Db,
    data_dir: &Path,
    collection: &str,
    calibre_db: &Path,
    dry_run: bool,
) -> anyhow::Result<libris_calibre::CalibreReport> {
    let _ = data_dir;
    let coll = match db.get_collection_by_name(collection).await {
        Ok(c) => c,
        Err(_) => {
            if let Ok(id) = collection.parse::<i64>() {
                db.get_collection(id).await?
            } else {
                db.get_collection_by_name(collection).await?
            }
        }
    };
    let opts = libris_calibre::CalibreImportOptions { dry_run };
    let rep = libris_calibre::import_collection(db, coll.id, calibre_db, &opts).await?;
    println!(
        "calibre import {}: seen={} matched={} filled={} skipped={}",
        if dry_run { "(dry-run)" } else { "" },
        rep.books_seen,
        rep.books_matched,
        rep.fields_filled,
        rep.books_skipped
    );
    for w in &rep.warnings {
        println!("warning: {w}");
    }
    if dry_run {
        println!("dry-run: no changes written");
    }
    Ok(rep)
}

fn read_password_stdin() -> anyhow::Result<String> {
    use std::io::BufRead as _;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    Ok(line)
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
        Cmd::Scan {
            collection,
            deep,
            enqueue,
        } => {
            let db = open_db(&dir)?;
            if enqueue {
                rt().block_on(scan_enqueue(&db, dir.as_path(), &collection, deep))?;
            } else {
                rt().block_on(scan_inline(&db, dir.as_path(), &collection, deep))?;
            }
        }
        Cmd::Watch {
            collection,
            settle_secs,
            rescan_every_hours,
        } => {
            let db = open_db(&dir)?;
            rt().block_on(watch_cmd(
                &db,
                dir.as_path(),
                &collection,
                settle_secs,
                rescan_every_hours,
            ))?;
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
            if let Some(parent) = dst.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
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
        Cmd::User { cmd: user_cmd } => match user_cmd {
            UserCmd::Add {
                username,
                admin,
                display_name,
                password_stdin,
            } => {
                if !password_stdin {
                    anyhow::bail!("--password-stdin is required");
                }
                let password = read_password_stdin()?;
                let db = open_db(&dir)?;
                rt().block_on(user_add(
                    &db,
                    dir.as_path(),
                    &username,
                    admin,
                    display_name.as_deref(),
                    &password,
                ))?;
            }
            UserCmd::List => {
                let db = open_db(&dir)?;
                rt().block_on(user_list(&db, dir.as_path()))?;
            }
            UserCmd::Disable { username } => {
                let db = open_db(&dir)?;
                rt().block_on(user_disable(&db, dir.as_path(), &username))?;
            }
            UserCmd::Enable { username } => {
                let db = open_db(&dir)?;
                rt().block_on(user_enable(&db, dir.as_path(), &username))?;
            }
        },
        Cmd::Token { cmd: token_cmd } => match token_cmd {
            TokenCmd::Mint {
                username,
                name,
                scopes,
                expires_days,
            } => {
                let db = open_db(&dir)?;
                let scopes_vec: Vec<String> = match scopes {
                    Some(s) => s
                        .split(',')
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect(),
                    None => vec!["read".to_string()],
                };
                rt().block_on(token_mint(
                    &db,
                    dir.as_path(),
                    &username,
                    &name,
                    &scopes_vec,
                    expires_days,
                ))?;
            }
            TokenCmd::List { username } => {
                let db = open_db(&dir)?;
                rt().block_on(token_list(&db, dir.as_path(), &username))?;
            }
            TokenCmd::Revoke { id } => {
                let db = open_db(&dir)?;
                rt().block_on(token_revoke(&db, dir.as_path(), id))?;
            }
        },
        Cmd::Share { cmd: share_cmd } => match share_cmd {
            ShareCmd::Add {
                collection,
                user,
                level,
            } => {
                let db = open_db(&dir)?;
                rt().block_on(share_add(&db, dir.as_path(), &collection, &user, &level))?;
            }
            ShareCmd::Remove { collection, user } => {
                let db = open_db(&dir)?;
                rt().block_on(share_remove(&db, dir.as_path(), &collection, &user))?;
            }
            ShareCmd::List { collection } => {
                let db = open_db(&dir)?;
                rt().block_on(share_list(&db, dir.as_path(), &collection))?;
            }
        },
        Cmd::Worker { cmd } => match cmd {
            WorkerCmd::Run {
                once,
                until_idle,
                kinds,
                lease_secs,
            } => {
                if once && until_idle {
                    anyhow::bail!("--once and --until-idle are mutually exclusive");
                }
                let db = open_db(&dir)?;
                let kinds_vec: Vec<String> = match kinds {
                    Some(s) => s
                        .split(',')
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect(),
                    None => vec!["scan_collection".to_string(), "reindex".to_string()],
                };
                rt().block_on(worker_run(
                    &db,
                    dir.as_path(),
                    once,
                    until_idle,
                    kinds_vec,
                    lease_secs,
                ))?;
            }
        },
        Cmd::Search {
            query,
            collection,
            limit,
        } => {
            let db = open_db(&dir)?;
            rt().block_on(search_cmd(&db, dir.as_path(), &query, &collection, limit))?;
        }
        Cmd::Calibre { cmd } => match cmd {
            CalibreCmd::Import {
                collection,
                calibre_db,
                dry_run,
            } => {
                let db = open_db(&dir)?;
                rt().block_on(calibre_import(
                    &db,
                    dir.as_path(),
                    &collection,
                    Path::new(&calibre_db),
                    dry_run,
                ))?;
            }
        },
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use libris_core::CollectionMode;

    async fn test_db() -> (tempfile::TempDir, Db, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("db.sqlite")).await.unwrap();
        let data_dir = dir.path().to_path_buf();
        (dir, db, data_dir)
    }

    #[tokio::test]
    async fn user_add_list_disable_roundtrip() {
        let (_dir, db, data_dir) = test_db().await;
        let u1 = user_add(&db, &data_dir, "alice", false, None, "longpassword123")
            .await
            .unwrap();
        assert_eq!(u1.username, "alice");
        assert_eq!(u1.role, "admin");
        let u2 = user_add(&db, &data_dir, "bob", true, Some("Bob"), "longpassword456")
            .await
            .unwrap();
        assert_eq!(u2.role, "admin");
        let u3 = user_add(&db, &data_dir, "carol", false, None, "longpassword789")
            .await
            .unwrap();
        assert_eq!(u3.role, "user");
        let list = user_list(&db, &data_dir).await.unwrap();
        assert_eq!(list.len(), 3);
        user_disable(&db, &data_dir, "carol").await.unwrap();
        assert!(db.get_user_by_name("carol").await.unwrap().disabled);
        user_enable(&db, &data_dir, "carol").await.unwrap();
        assert!(!db.get_user_by_name("carol").await.unwrap().disabled);
        assert!(user_disable(&db, &data_dir, "ghost").await.is_err());
        assert!(
            user_add(&db, &data_dir, "", false, None, "longpassword123")
                .await
                .is_err()
        );
        assert!(
            user_add(&db, &data_dir, "dave", false, None, "short")
                .await
                .is_err()
        );
        let long_name = "x".repeat(65);
        assert!(
            user_add(&db, &data_dir, &long_name, false, None, "longpassword123")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn token_mint_list_revoke_roundtrip() {
        let (_dir, db, data_dir) = test_db().await;
        user_add(&db, &data_dir, "alice", true, None, "longpassword123")
            .await
            .unwrap();
        let (row, presented) = token_mint(
            &db,
            &data_dir,
            "alice",
            "my-token",
            &["read".to_string(), "write".to_string()],
            None,
        )
        .await
        .unwrap();
        assert_eq!(row.name, "my-token");
        let prefix = row.prefix.clone().unwrap();
        let stored = db.get_token_by_prefix(&prefix).await.unwrap().unwrap();
        assert_eq!(stored.id, row.id);
        let body = presented.strip_prefix("libris_").unwrap();
        assert!(libris_auth::secret_matches(body, &stored.token_hash));
        let toks = token_list(&db, &data_dir, "alice").await.unwrap();
        assert_eq!(toks.len(), 1);
        assert_eq!(toks[0].name, "my-token");
        token_revoke(&db, &data_dir, row.id).await.unwrap();
        assert!(db.get_token_by_prefix(&prefix).await.unwrap().is_none());
        assert!(
            token_mint(&db, &data_dir, "alice", "bad", &["admin".to_string()], None)
                .await
                .is_err()
        );
        assert!(
            token_mint(&db, &data_dir, "ghost", "x", &["read".to_string()], None)
                .await
                .is_err()
        );
        let (row2, _) = token_mint(
            &db,
            &data_dir,
            "alice",
            "expiring",
            &["read".to_string()],
            Some(7),
        )
        .await
        .unwrap();
        assert!(row2.expires_at.is_some());
        let (row3, _) = token_mint(
            &db,
            &data_dir,
            "alice",
            "forever",
            &["read".to_string()],
            None,
        )
        .await
        .unwrap();
        assert!(row3.expires_at.is_none());
        let defaulted = token_mint(&db, &data_dir, "alice", "defaulted", &[], None)
            .await
            .unwrap();
        assert!(defaulted.0.scopes.contains("read"));
    }

    #[tokio::test]
    async fn share_add_list_remove() {
        let (_dir, db, data_dir) = test_db().await;
        user_add(&db, &data_dir, "alice", true, None, "longpassword123")
            .await
            .unwrap();
        user_add(&db, &data_dir, "bob", false, None, "longpassword456")
            .await
            .unwrap();
        let root = data_dir.join("lib");
        std::fs::create_dir_all(&root).unwrap();
        db.create_collection(
            "main",
            root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
        share_add(&db, &data_dir, "main", "bob", "read")
            .await
            .unwrap();
        let members = share_list(&db, &data_dir, "main").await.unwrap();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].username, "bob");
        assert_eq!(members[0].level, "read");
        share_add(&db, &data_dir, "main", "bob", "write")
            .await
            .unwrap();
        let members = share_list(&db, &data_dir, "main").await.unwrap();
        assert_eq!(members[0].level, "write");
        share_remove(&db, &data_dir, "main", "bob").await.unwrap();
        let members = share_list(&db, &data_dir, "main").await.unwrap();
        assert!(members.is_empty());
        share_remove(&db, &data_dir, "main", "bob").await.unwrap();
        assert!(
            share_add(&db, &data_dir, "main", "bob", "admin")
                .await
                .is_err()
        );
        assert!(
            share_add(&db, &data_dir, "nope", "bob", "read")
                .await
                .is_err()
        );
        assert!(
            share_add(&db, &data_dir, "main", "ghost", "read")
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn scan_enqueue_and_worker_reindex_drains() {
        let (_dir, db, data_dir) = test_db().await;
        let root = data_dir.join("lib");
        std::fs::create_dir_all(&root).unwrap();
        db.create_collection(
            "main",
            root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
        let job = scan_enqueue(&db, &data_dir, "main", false).await.unwrap();
        assert_eq!(job.kind, "scan_collection");
        assert_eq!(job.state, "queued");
        assert_eq!(job.idempotency_key, "scan_collection:main");
        let reindex_job = db
            .enqueue_job("reindex", "reindex:main", "{}", 0, 3, 0)
            .await
            .unwrap();
        assert_eq!(reindex_job.state, "queued");
        let n = worker_run(
            &db,
            &data_dir,
            false,
            true,
            vec!["reindex".to_string()],
            300,
        )
        .await
        .unwrap();
        assert_eq!(n, 1);
        assert_eq!(db.get_job(reindex_job.id).await.unwrap().state, "done");
        assert_eq!(db.get_job(job.id).await.unwrap().state, "queued");
        let n2 = worker_run(
            &db,
            &data_dir,
            false,
            true,
            vec!["scan_collection".to_string()],
            300,
        )
        .await
        .unwrap();
        assert_eq!(n2, 1);
        assert_eq!(db.get_job(job.id).await.unwrap().state, "done");
        assert!(
            worker_run(
                &db,
                &data_dir,
                false,
                true,
                vec!["unknown".to_string()],
                300
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn search_roundtrip() {
        let (_dir, db, data_dir) = test_db().await;
        let root = data_dir.join("lib");
        std::fs::create_dir_all(&root).unwrap();
        let coll = db
            .create_collection(
                "main",
                root.to_str().unwrap(),
                CollectionMode::Readonly,
                false,
                None,
            )
            .await
            .unwrap();
        let book = db
            .insert_book("Zebra Tales", "zebra tales", None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(
            book.id, coll.id, "a.epub", "a.epub", "epub", 1, 1, "fp", None,
        )
        .await
        .unwrap();
        db.reindex_fts().await.unwrap();
        let hits = search_cmd(&db, &data_dir, "Zebra", &[], 10).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].book_id, book.id);
        let hits2 = search_cmd(&db, &data_dir, "Zebra", &["main".to_string()], 10)
            .await
            .unwrap();
        assert_eq!(hits2.len(), 1);
        assert!(
            search_cmd(&db, &data_dir, "Zebra", &["nope".to_string()], 10)
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn watch_cmd_validates_bounds() {
        let (_dir, db, data_dir) = test_db().await;
        assert!(watch_cmd(&db, &data_dir, "main", 0, None).await.is_err());
        assert!(watch_cmd(&db, &data_dir, "main", 301, None).await.is_err());
        assert!(
            watch_cmd(&db, &data_dir, "main", 5, Some(169))
                .await
                .is_err()
        );
        // Valid bounds reach run(), which fails fast on the unknown
        // collection instead of blocking on a signal.
        assert!(watch_cmd(&db, &data_dir, "ghost", 5, None).await.is_err());
    }

    #[test]
    fn expiry_after_days_is_future() {
        let e = libris_auth::expiry_after_days(7);
        assert_eq!(e.len(), 19);
        let e_now = libris_auth::expiry_after_days(0);
        assert_eq!(e_now.len(), 19);
        assert!(e > e_now);
    }

    #[tokio::test]
    async fn calibre_import_dry_run_then_real() {
        use sqlx::SqlitePool;
        use sqlx::sqlite::SqliteConnectOptions;
        let (_dir, db, data_dir) = test_db().await;
        let root = data_dir.join("lib");
        std::fs::create_dir_all(&root).unwrap();
        let coll = db
            .create_collection(
                "main",
                root.to_str().unwrap(),
                CollectionMode::Readonly,
                false,
                None,
            )
            .await
            .unwrap();
        let book = db
            .insert_book("", "", None, None, None, None, None)
            .await
            .unwrap();
        db.insert_file(
            book.id,
            coll.id,
            "Author/Title (1)/book.epub",
            "Author/Title (1)/book.epub",
            "epub",
            1,
            1,
            "fp",
            None,
        )
        .await
        .unwrap();
        let calibre = data_dir.join("metadata.db");
        {
            let opts = SqliteConnectOptions::new()
                .filename(&calibre)
                .create_if_missing(true);
            let pool = SqlitePool::connect_with(opts).await.unwrap();
            for ddl in [
                "CREATE TABLE books (id INTEGER PRIMARY KEY, title TEXT, sort TEXT, pubdate TEXT, series_index REAL, path TEXT, languages TEXT, rating INTEGER, metadata_locked_json TEXT)",
                "CREATE TABLE authors (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
                "CREATE TABLE books_authors_link (id INTEGER PRIMARY KEY, book INTEGER, author INTEGER)",
                "CREATE TABLE tags (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
                "CREATE TABLE books_tags_link (id INTEGER PRIMARY KEY, book INTEGER, tag INTEGER)",
                "CREATE TABLE series (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
                "CREATE TABLE books_series_link (id INTEGER PRIMARY KEY, book INTEGER, series INTEGER)",
                "CREATE TABLE publishers (id INTEGER PRIMARY KEY, name TEXT, sort TEXT)",
                "CREATE TABLE books_publishers_link (id INTEGER PRIMARY KEY, book INTEGER, publisher INTEGER)",
                "CREATE TABLE identifiers (id INTEGER PRIMARY KEY, book INTEGER, type TEXT, val TEXT)",
                "CREATE TABLE comments (id INTEGER PRIMARY KEY, book INTEGER, text TEXT)",
                "CREATE TABLE custom_columns (id INTEGER PRIMARY KEY, num INTEGER, name TEXT, label TEXT, datatype TEXT, is_multiple INTEGER)",
                "CREATE TABLE custom_column_1 (id INTEGER PRIMARY KEY, book INTEGER, val TEXT)",
            ] {
                sqlx::query(ddl).execute(&pool).await.unwrap();
            }
            sqlx::query("INSERT INTO books (id, title, sort, path, languages, rating, metadata_locked_json) VALUES (1, 'T', 't', 'Author/Title (1)', 'en', 8, '{}')")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO authors (id, name, sort) VALUES (1, 'A', 'A')")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO books_authors_link (book, author) VALUES (1, 1)")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO custom_columns (num, name, label, datatype, is_multiple) VALUES (1, 'Notes', 'notes', 'text', 0)")
                .execute(&pool)
                .await
                .unwrap();
            sqlx::query("INSERT INTO custom_column_1 (book, val) VALUES (1, 'v')")
                .execute(&pool)
                .await
                .unwrap();
            pool.close().await;
        }
        let dry = calibre_import(&db, &data_dir, "main", &calibre, true)
            .await
            .unwrap();
        assert_eq!(dry.books_matched, 1);
        assert_eq!(db.get_book(book.id).await.unwrap().title, "");
        let real = calibre_import(&db, &data_dir, "main", &calibre, false)
            .await
            .unwrap();
        assert_eq!(real.books_matched, 1);
        assert_eq!(db.get_book(book.id).await.unwrap().title, "T");
        assert!(
            calibre_import(&db, &data_dir, "nope", &calibre, false)
                .await
                .is_err()
        );
    }
}

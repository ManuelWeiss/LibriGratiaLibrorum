//! Top-level command dispatch.

use crate::backend::{data_dir, open_db, rt};
use crate::cmd_helpers::{calibre_import, index_cmd, scan_enqueue, scan_inline, search_cmd};
use crate::watch::watch_cmd;
use crate::{CalibreCmd, Cli, Cmd, commands_admin};
use lgl_core::CollectionMode;
use lgl_storage::{CollectionRow, Db};
use std::path::{Path, PathBuf};

fn parse_mode(mode: &str) -> anyhow::Result<CollectionMode> {
    match mode {
        "readonly" => Ok(CollectionMode::Readonly),
        "managed" => Ok(CollectionMode::Managed),
        other => anyhow::bail!("invalid mode {other:?}: use readonly|managed"),
    }
}

/// Human location label for one collection row (same rendering the
/// list command prints): the local root path, or `s3://bucket/prefix`
/// for s3 rows. The stored `root_path` stays NULL for s3 rows — this
/// label is display only, never a DB value.
pub(crate) fn collection_location(c: &CollectionRow) -> String {
    match c.root_path.as_deref() {
        Some(p) => p.to_string(),
        None => format!(
            "s3://{}/{}",
            c.s3_bucket.as_deref().unwrap_or("-"),
            c.s3_prefix.as_deref().unwrap_or("-")
        ),
    }
}

/// The local collection layout (mode, name, normalized root str) —
/// canonicalize + is-dir happens before any database is opened, so a
/// bad path never creates a DB file.
pub(crate) fn local_collection_layout(
    path: &str,
    name: Option<String>,
    mode: &str,
) -> anyhow::Result<(CollectionMode, String, String)> {
    let mode = parse_mode(mode)?;
    let canon = PathBuf::from(path)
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
    Ok((mode, name, root.to_string()))
}

/// Register an s3-backed collection (Slice 6; mirrors the HTTP
/// `POST /api/v1/collections` rules for s3, ADR-0004 D3/D4).
/// Registration-only: bucket/prefix/region/endpoint are validated
/// by the Slice 1 storage validators inside
/// `Db::create_s3_collection`, no S3 I/O happens here, and a
/// duplicate `(bucket, prefix)` surfaces as the storage conflict.
/// The caller holds a local database context — the same posture as
/// local `collection-add` today (no new auth model, no
/// `allowed_roots`: that is filesystem-only and never applies here).
pub(crate) async fn collection_add_s3(
    db: &Db,
    name: &str,
    bucket: &str,
    prefix: &str,
    region: Option<&str>,
    endpoint: Option<&str>,
    mode: &str,
) -> anyhow::Result<CollectionRow> {
    let mode = parse_mode(mode)?;
    if name.trim().is_empty() {
        anyhow::bail!("--name is required for s3 collections");
    }
    let row = db
        .create_s3_collection(name, bucket, prefix, region, endpoint, mode, false, None)
        .await?;
    println!(
        "added collection {} ({}) s3://{}/{}",
        row.name,
        row.uuid,
        row.s3_bucket.as_deref().unwrap_or("-"),
        row.s3_prefix.as_deref().unwrap_or("-")
    );
    Ok(row)
}

pub(crate) fn run(cli: Cli) -> anyhow::Result<()> {
    let dir = data_dir(&cli);
    match cli.cmd {
        Cmd::ConfigCheck { .. } => {
            println!("use `lgl-server --check-config [--config FILE]` to validate config");
        }
        Cmd::CollectionAdd {
            path,
            name,
            mode,
            backend,
            bucket,
            prefix,
            region,
            endpoint,
        } => match backend.as_str() {
            "local" => {
                if bucket.is_some() || prefix.is_some() || region.is_some() || endpoint.is_some() {
                    anyhow::bail!(
                        "s3 flags (--bucket/--prefix/--region/--endpoint) require --backend s3"
                    );
                }
                let Some(path) = path else {
                    anyhow::bail!("collection path is required for local collections");
                };
                let (mode, name, root) = local_collection_layout(&path, name, &mode)?;
                let db = open_db(&dir)?;
                let row = rt().block_on(db.create_collection(&name, &root, mode, false, None))?;
                println!("added collection {} ({})", row.name, row.uuid);
            }
            "s3" => {
                if let Some(p) = path.as_deref()
                    && !p.trim().is_empty()
                {
                    anyhow::bail!("path must be empty for s3 collections");
                }
                let Some(bucket) = bucket else {
                    anyhow::bail!("--bucket is required for s3 collections");
                };
                let Some(prefix) = prefix else {
                    anyhow::bail!("--prefix is required for s3 collections");
                };
                let Some(name) = name.filter(|n| !n.trim().is_empty()) else {
                    anyhow::bail!("--name is required for s3 collections");
                };
                let db = open_db(&dir)?;
                rt().block_on(collection_add_s3(
                    &db,
                    &name,
                    &bucket,
                    &prefix,
                    region.as_deref(),
                    endpoint.as_deref(),
                    &mode,
                ))?;
            }
            other => anyhow::bail!("invalid backend {other:?}: use local|s3"),
        },
        Cmd::CollectionList => {
            let db = open_db(&dir)?;
            for c in rt().block_on(db.list_collections())? {
                let location = collection_location(&c);
                println!("{}  {}  {}  {}", c.uuid, c.name, c.mode, location);
            }
        }
        Cmd::Scan {
            collection,
            deep,
            enqueue,
            force,
        } => {
            if force && enqueue {
                anyhow::bail!("error: --force applies to inline scans only");
            }
            let db = open_db(&dir)?;
            if enqueue {
                rt().block_on(scan_enqueue(&db, dir.as_path(), &collection, deep))?;
            } else {
                rt().block_on(scan_inline(&db, dir.as_path(), &collection, deep, force))?;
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
            use lgl_formats::{FormatHandler, ParseLimits};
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
            let epub = lgl_formats::epub::EpubHandler::new(limits.clone());
            let mobi = lgl_formats::mobi::MobiHandler::new(limits.clone());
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
        Cmd::User { cmd } => {
            commands_admin::user(cmd, &dir)?;
        }
        Cmd::Token { cmd } => {
            commands_admin::token(cmd, &dir)?;
        }
        Cmd::Share { cmd } => {
            commands_admin::share(cmd, &dir)?;
        }
        Cmd::Worker { cmd } => {
            commands_admin::worker(cmd, &dir)?;
        }
        Cmd::Search {
            query,
            collection,
            limit,
        } => {
            let db = open_db(&dir)?;
            rt().block_on(search_cmd(&db, dir.as_path(), &query, &collection, limit))?;
        }
        Cmd::Index {
            collection,
            embed_model,
            embed_dims,
        } => {
            let db = open_db(&dir)?;
            let embedder = match embed_model.as_deref() {
                Some(model) => {
                    if !lgl_embed::FEATURE_ENABLED {
                        println!(
                            "warning: this binary was built without --features fastembed; embeddings unavailable"
                        );
                    }
                    let cache = dir.join("fastembed_cache");
                    Some(
                        lgl_embed::FastEmbedProvider::new(model, embed_dims, Some(cache))
                            .map_err(|e| anyhow::anyhow!("embedding provider: {e}"))?,
                    )
                }
                None => None,
            };
            let as_dyn: Option<&dyn lgl_embed::EmbeddingProvider> = embedder
                .as_ref()
                .map(|e| e as &dyn lgl_embed::EmbeddingProvider);
            rt().block_on(index_cmd(&db, &collection, as_dyn))?;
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

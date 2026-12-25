//! Top-level command dispatch.

use crate::backend::{data_dir, open_db, rt};
use crate::cmd_helpers::{calibre_import, index_cmd, scan_enqueue, scan_inline, search_cmd};
use crate::watch::watch_cmd;
use crate::{CalibreCmd, Cli, Cmd, commands_admin};
use lgl_core::CollectionMode;
use std::path::{Path, PathBuf};

pub(crate) fn run(cli: Cli) -> anyhow::Result<()> {
    let dir = data_dir(&cli);
    match cli.cmd {
        Cmd::ConfigCheck { .. } => {
            println!("use `lgl-server --check-config [--config FILE]` to validate config");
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
                // Human label only: the stored `root_path` stays NULL
                // for s3 rows (never a display string in the DB).
                let location = match c.root_path.as_deref() {
                    Some(p) => p.to_string(),
                    None => format!(
                        "s3://{}/{}",
                        c.s3_bucket.as_deref().unwrap_or("-"),
                        c.s3_prefix.as_deref().unwrap_or("-")
                    ),
                };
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

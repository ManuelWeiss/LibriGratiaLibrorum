mod app;
mod auth;
mod book_detail;
mod book_move;
mod books;
mod bulk_edit;
mod channel_stream;
mod collections;
mod config;
mod content;
mod cover;
mod doc;
mod download;
mod dto_auth;
mod dto_books;
mod dto_collections;
mod dto_edit;
mod dto_jobs;
mod dto_progress;
mod dto_providers;
mod dto_reader;
mod dto_reading;
mod dto_scan;
mod dto_search;
mod dto_shelves;
mod dto_suggestions;
mod dto_tokens;
mod dto_uploads;
mod dto_users;
mod edit;
mod edit_model;
mod edit_validate;
mod egress;
mod errors;
mod events;
mod events_filter;
mod frontend;
mod health;
mod jobs;
mod listings;
mod merge;
mod merge_exec;
mod merge_load;
mod merge_relations;
mod merge_resolve;
#[cfg(feature = "s3")]
mod object_store;
mod opds;
mod opds_acquisition;
mod opds_feeds;
mod physical;
mod progress;
mod provider_candidates;
mod providers;
mod reader;
mod reader_origin;
mod reading;
#[cfg(feature = "s3")]
mod s3_write;
mod scan;
mod scan_admin;
mod search;
mod search_text;
mod session;
mod shelf_books;
mod shelves;
mod split;
mod startup;
mod state;
mod suggestions;
mod tokens;
mod transfer;
mod upload_import;
mod upload_validate;
mod uploads;
mod users;
mod watched;
mod worker;

#[cfg(test)]
mod search_text_vec_tests;
#[cfg(test)]
mod test_build;
#[cfg(test)]
mod test_extra;
#[cfg(test)]
mod test_files;
#[cfg(test)]
mod test_library;
#[cfg(test)]
mod test_matrix;
#[cfg(test)]
mod test_support;

#[cfg(test)]
mod auth_tests;
#[cfg(test)]
mod bearer_tests;
#[cfg(test)]
mod bulk_edit_tests;
#[cfg(test)]
mod catalog_tests;
#[cfg(test)]
mod config_tests;
#[cfg(test)]
mod content_range_tests;
#[cfg(test)]
mod content_tests;
#[cfg(test)]
mod contract_admin_tests;
#[cfg(test)]
mod contract_auth_tests;
#[cfg(test)]
mod contract_authz_tests;
#[cfg(test)]
mod contract_batch_tests;
#[cfg(test)]
mod contract_books_tests;
#[cfg(test)]
mod contract_bulk_tests;
#[cfg(test)]
mod contract_cases;
#[cfg(test)]
mod contract_client;
#[cfg(test)]
mod contract_collections_delete_tests;
#[cfg(test)]
mod contract_collections_tests;
#[cfg(test)]
mod contract_counts_tests;
#[cfg(test)]
mod contract_edit_tests;
#[cfg(test)]
mod contract_events_tests;
#[cfg(test)]
mod contract_export_tests;
#[cfg(test)]
mod contract_files_tests;
#[cfg(test)]
mod contract_fixtures;
#[cfg(test)]
mod contract_health_tests;
#[cfg(test)]
mod contract_http;
#[cfg(test)]
mod contract_jobs_tests;
#[cfg(test)]
mod contract_map;
#[cfg(test)]
mod contract_media_tests;
#[cfg(test)]
mod contract_merge_tests;
#[cfg(test)]
mod contract_move_tests;
#[cfg(test)]
mod contract_negative_tests;
#[cfg(test)]
mod contract_notfound_tests;
#[cfg(test)]
mod contract_opds_tests;
#[cfg(test)]
mod contract_progress_tests;
#[cfg(test)]
mod contract_provider_tests;
#[cfg(test)]
mod contract_reader_tests;
#[cfg(test)]
mod contract_reading_tests;
#[cfg(test)]
mod contract_scan_tests;
#[cfg(test)]
mod contract_schemathesis_tests;
#[cfg(test)]
mod contract_search_tests;
#[cfg(test)]
mod contract_search_text_tests;
#[cfg(test)]
mod contract_shelves_tests;
#[cfg(test)]
mod contract_spec;
#[cfg(test)]
mod contract_spec_tests;
#[cfg(test)]
mod contract_split_tests;
#[cfg(test)]
mod contract_suggestions_tests;
#[cfg(test)]
mod contract_tokens_tests;
#[cfg(test)]
mod contract_uploads_tests;
#[cfg(test)]
mod cover_tests;
#[cfg(test)]
mod detail_tests;
#[cfg(test)]
mod download_tests;
#[cfg(test)]
mod dto_edit_tests;
#[cfg(test)]
mod edit_tests;
#[cfg(test)]
mod egress_tests;
#[cfg(test)]
mod events_tests;
#[cfg(test)]
mod file_name_tests;
#[cfg(test)]
mod frontend_tests;
#[cfg(test)]
mod fuzz_api_tests;
#[cfg(test)]
mod health_tests;
#[cfg(test)]
mod merge_authz_tests;
#[cfg(test)]
mod merge_tests;
#[cfg(test)]
mod opds_audit_tests;
#[cfg(test)]
mod opds_extra_tests;
#[cfg(test)]
mod opds_feed_tests;
#[cfg(test)]
mod opds_tests;
#[cfg(test)]
mod physical_tests;
#[cfg(test)]
mod progress_tests;
#[cfg(test)]
mod providers_tests;
#[cfg(test)]
mod reader_origin_tests;
#[cfg(test)]
mod reader_tests;
#[cfg(test)]
mod reading_tests;
#[cfg(all(test, feature = "s3"))]
mod s3_presigned_tests;
#[cfg(all(test, feature = "s3"))]
mod s3_read_tests;
#[cfg(all(test, feature = "s3"))]
mod s3_write_tests;
#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod shelf_sse_tests;
#[cfg(test)]
mod shelves_tests;
#[cfg(test)]
mod split_authz_tests;
#[cfg(test)]
mod split_tests;
#[cfg(test)]
mod sse_caps_tests;
#[cfg(test)]
mod sse_tests;
#[cfg(test)]
mod startup_tests;
#[cfg(test)]
mod suggestions_tests;
#[cfg(test)]
mod tokens_tests;
#[cfg(test)]
mod transfer_tests;
#[cfg(test)]
mod uploads_tests;
#[cfg(test)]
mod users_tests;
#[cfg(test)]
mod watched_tests;
#[cfg(test)]
mod worker_tests;

use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "lgl-server",
    about = "Libri gratia librorum server (Phase 3: health, auth sessions, authz-filtered reads)"
)]
struct Args {
    /// Path to TOML config file.
    #[arg(long)]
    config: Option<String>,
    /// Validate config and exit (used by CI / Docker entrypoint).
    #[arg(long, default_value_t = false)]
    check_config: bool,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::from_default_env())
        .init();
    let args = Args::parse();
    let cfg = config::AppConfig::from_file(args.config.as_deref())?;
    cfg.validate()?;
    tracing::info!(bind = %cfg.bind_addr, data_dir = %cfg.data_dir.display(), "config ok");
    if args.check_config {
        println!(
            "config ok: bind={} data_dir={}",
            cfg.bind_addr,
            cfg.data_dir.display()
        );
        return Ok(());
    }

    std::fs::create_dir_all(&cfg.data_dir)?;
    let db = lgl_storage::Db::open(&cfg.data_dir.join("db.sqlite")).await?;
    // D4 fail-closed at startup (Slice 3, `s3` feature only): with
    // any s3 collection in the DB, the AWS credential chain must
    // resolve or the server refuses to start (storage is not
    // optional). `--check-config` returned above and never reaches
    // this: it stays I/O-free, shape only (see `config::validate`).
    #[cfg(feature = "s3")]
    crate::object_store::ensure_s3_credentials(&db).await?;
    // Local embeddings (Phase B; OFF by default). Construction never
    // touches the network (lazy model init on first use); an
    // unusable provider degrades to FTS-only with a warning, never an
    // error — the server must always start.
    let embedder: Option<std::sync::Arc<dyn lgl_embed::EmbeddingProvider>> = if cfg
        .embeddings
        .enabled
    {
        if !lgl_embed::FEATURE_ENABLED {
            tracing::warn!(
                "embeddings enabled but this binary was built without --features fastembed; FTS-only search"
            );
        }
        match lgl_embed::FastEmbedProvider::new(
            &cfg.embeddings.model,
            cfg.embeddings.dims,
            Some(cfg.data_dir.join("fastembed_cache")),
        ) {
            Ok(p) => Some(std::sync::Arc::new(p)),
            Err(e) => {
                tracing::warn!(error = %e, "embeddings disabled (provider rejected); FTS-only search");
                None
            }
        }
    } else {
        None
    };
    let state = state::AppState::with_db_roots_and_basic(
        cfg.data_dir.clone(),
        db.clone(),
        cfg.https_enforced,
        cfg.allow_basic_over_http_lan,
        cfg.allowed_roots.clone(),
    )
    .with_sse_caps(cfg.sse_max_connections, cfg.sse_max_connections_per_user)
    .with_reader_base_url(cfg.reader_base_url.clone())
    .with_base_url(cfg.base_url.clone())
    .with_upload_limits(cfg.max_upload_bytes, cfg.uploads_collection.clone())
    .with_presigned_settings(cfg.s3.presigned_downloads, cfg.s3.presigned_ttl_secs)
    .with_embedder(embedder.clone());
    #[cfg(feature = "s3")]
    let state = state.with_s3_config(&cfg.s3);
    // Background worker (scan_collection + reindex + move_files). Spawned only
    // here, at real server startup — not in `AppState` construction,
    // so in-process test fixtures never run a claim loop against
    // their scratch DB. No graceful-shutdown wiring (see
    // `crate::worker`): the task runs until process exit.
    #[cfg(feature = "s3")]
    let factory_arg = state.object_store_factory.clone();
    #[cfg(not(feature = "s3"))]
    let factory_arg = ();
    #[cfg(feature = "s3")]
    let factory_arg_watched = factory_arg.clone();
    #[allow(clippy::let_unit_value)]
    #[cfg(not(feature = "s3"))]
    let factory_arg_watched = factory_arg;
    let _worker = worker::spawn_worker(
        db.clone(),
        cfg.data_dir.clone(),
        cfg.outbox_retention_days,
        embedder.clone(),
        factory_arg,
    );
    // Watched import folder (optional, off by default). Spawned
    // only here at real startup, like the worker — test fixtures
    // drive `watched::poll_once` directly. `None` when disabled.
    let _watched = cfg.watched_dir.clone().map(|dir| {
        watched::spawn_watched(
            db.clone(),
            watched::WatchedConfig {
                watched_dir: dir,
                data_dir: cfg.data_dir.clone(),
                uploads_collection: cfg.uploads_collection.clone(),
                delete_on_import: cfg.watched_delete_on_import,
                poll_secs: cfg.watched_poll_secs,
                max_upload_bytes: cfg.max_upload_bytes,
                object_store_factory: factory_arg_watched,
            },
        )
    });
    let router = app::build_router(state);
    let listener = tokio::net::TcpListener::bind(&cfg.bind_addr).await?;
    println!(
        "LibriGratiaLibrorum: {}",
        startup::startup_url(cfg.base_url.as_deref(), listener.local_addr()?)
    );
    tracing::info!(addr = %listener.local_addr()?, "listening");
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}

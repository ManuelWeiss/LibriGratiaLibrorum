mod app;
mod config;
// API contract tests over the served OpenAPI spec (see `contract.rs`).
#[cfg(test)]
mod contract;
mod events;
mod frontend;
mod opds;

use clap::Parser;
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "libris-server",
    about = "LibrisGratiaLibris server (Phase 3: health, auth sessions, authz-filtered reads)"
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
    let db = libris_storage::Db::open(&cfg.data_dir.join("db.sqlite")).await?;
    let state = app::AppState::with_db_and_basic(
        cfg.data_dir.clone(),
        db,
        cfg.https_enforced,
        cfg.allow_basic_over_http_lan,
    );
    let router = app::build_router(state);
    let listener = tokio::net::TcpListener::bind(&cfg.bind_addr).await?;
    tracing::info!(addr = %listener.local_addr()?, "listening");
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}

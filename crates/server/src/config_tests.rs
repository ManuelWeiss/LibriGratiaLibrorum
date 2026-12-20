//! Config tests.

use crate::config::AppConfig;

#[test]
fn defaults_are_loopback() {
    let c = AppConfig::default();
    assert_eq!(c.bind_addr, "127.0.0.1:8080");
    assert!(c.trusted_proxies.is_empty());
    assert!(!c.allow_basic_over_http_lan);
}

#[test]
fn outbox_retention_defaults_to_thirty_days() {
    assert_eq!(AppConfig::default().outbox_retention_days, 30);
}

#[test]
fn outbox_retention_is_configurable_in_toml() {
    let cfg: AppConfig = toml::from_str("outbox_retention_days = 7").unwrap();
    assert_eq!(cfg.outbox_retention_days, 7);
}

#[test]
fn sse_caps_default_to_64_and_8() {
    let c = AppConfig::default();
    assert_eq!(c.sse_max_connections, 64);
    assert_eq!(c.sse_max_connections_per_user, 8);
}

#[test]
fn sse_caps_are_configurable_in_toml() {
    let cfg: AppConfig =
        toml::from_str("sse_max_connections = 128\nsse_max_connections_per_user = 4").unwrap();
    assert_eq!(cfg.sse_max_connections, 128);
    assert_eq!(cfg.sse_max_connections_per_user, 4);
}

#[test]
fn uploads_default_to_half_gib_and_off() {
    let c = AppConfig::default();
    assert_eq!(c.max_upload_bytes, 500 * 1024 * 1024);
    assert_eq!(c.uploads_collection, None);
    assert_eq!(c.watched_dir, None);
    assert!(!c.watched_delete_on_import);
    assert_eq!(c.watched_poll_secs, 60);
}

#[test]
fn uploads_are_configurable_in_toml() {
    let cfg: AppConfig = toml::from_str(
        "max_upload_bytes = 1048576\nuploads_collection = \"my-main\"\nwatched_dir = \"/tmp/inbox\"\nwatched_delete_on_import = true\nwatched_poll_secs = 5",
    )
    .unwrap();
    assert_eq!(cfg.max_upload_bytes, 1_048_576);
    assert_eq!(cfg.uploads_collection.as_deref(), Some("my-main"));
    assert_eq!(
        cfg.watched_dir.as_deref(),
        Some(std::path::Path::new("/tmp/inbox"))
    );
    assert!(cfg.watched_delete_on_import);
    assert_eq!(cfg.watched_poll_secs, 5);
}

#[test]
fn uploads_validate_rejects_bad_caps() {
    assert!(
        AppConfig {
            max_upload_bytes: 0,
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        AppConfig {
            max_upload_bytes: 3_000_000_000,
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        AppConfig {
            max_upload_bytes: 1024,
            watched_poll_secs: 0,
            ..Default::default()
        }
        .validate()
        .is_err()
    );
}

#[test]
fn embeddings_defaults_off() {
    let c = AppConfig::default();
    assert!(!c.embeddings.enabled);
    assert_eq!(c.embeddings.model, "nomic-embed-text-v1.5");
    assert_eq!(c.embeddings.dims, 512);
    assert!(c.validate().is_ok());
}

#[test]
fn embeddings_validate_rejects_bad_dims_and_model() {
    assert!(
        AppConfig {
            embeddings: crate::config::EmbeddingsConfig {
                enabled: true,
                model: "nomic-embed-text-v1.5".to_string(),
                dims: 32,
            },
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        AppConfig {
            embeddings: crate::config::EmbeddingsConfig {
                enabled: true,
                model: "nomic-embed-text-v1.5".to_string(),
                dims: 1000,
            },
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    assert!(
        AppConfig {
            embeddings: crate::config::EmbeddingsConfig {
                enabled: true,
                model: "some-other-model".to_string(),
                dims: 512,
            },
            ..Default::default()
        }
        .validate()
        .is_err()
    );
    // A valid enabled config validates (even with a feature-less build:
    // validate checks the SELECTOR, not the linked session).
    assert!(
        AppConfig {
            embeddings: crate::config::EmbeddingsConfig {
                enabled: true,
                model: "nomic-embed-text-v1.5".to_string(),
                dims: 512,
            },
            ..Default::default()
        }
        .validate()
        .is_ok()
    );
}

#[test]
fn embeddings_file_parses() {
    let text =
        "[embeddings]\nenabled = true\nmodel = \"nomic-embed-text-v1.5-quantized\"\ndims = 384\n";
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("config.toml");
    std::fs::write(&path, text).unwrap();
    let cfg = AppConfig::from_file(Some(path.to_str().unwrap())).unwrap();
    assert!(cfg.embeddings.enabled);
    assert_eq!(cfg.embeddings.model, "nomic-embed-text-v1.5-quantized");
    assert_eq!(cfg.embeddings.dims, 384);
    assert!(cfg.validate().is_ok());
}

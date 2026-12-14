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

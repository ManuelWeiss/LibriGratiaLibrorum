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

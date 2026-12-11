//! Config tests.

use crate::config::AppConfig;

#[test]
fn defaults_are_loopback() {
    let c = AppConfig::default();
    assert_eq!(c.bind_addr, "127.0.0.1:8080");
    assert!(c.trusted_proxies.is_empty());
    assert!(!c.allow_basic_over_http_lan);
}

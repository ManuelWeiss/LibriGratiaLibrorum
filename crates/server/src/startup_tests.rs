//! Tests for [`crate::startup::startup_url`].

use crate::startup::startup_url;
use std::net::SocketAddr;

fn addr(s: &str) -> SocketAddr {
    s.parse().unwrap()
}

#[test]
fn unspecified_ipv4_maps_to_loopback() {
    assert_eq!(
        startup_url(None, addr("0.0.0.0:8080")),
        "http://127.0.0.1:8080/"
    );
}

#[test]
fn unspecified_ipv6_maps_to_loopback() {
    assert_eq!(
        startup_url(None, addr("[::]:8080")),
        "http://127.0.0.1:8080/"
    );
}

#[test]
fn loopback_ipv4_passes_through() {
    assert_eq!(
        startup_url(None, addr("127.0.0.1:8080")),
        "http://127.0.0.1:8080/"
    );
}

#[test]
fn loopback_ipv6_is_bracketed() {
    assert_eq!(startup_url(None, addr("[::1]:8080")), "http://[::1]:8080/");
}

#[test]
fn specific_ipv4_passes_through() {
    assert_eq!(
        startup_url(None, addr("192.168.1.5:9000")),
        "http://192.168.1.5:9000/"
    );
}

#[test]
fn base_url_set_wins_and_trims_trailing_slash() {
    assert_eq!(
        startup_url(Some("https://example.com/"), addr("127.0.0.1:8080")),
        "https://example.com"
    );
    assert_eq!(
        startup_url(Some("https://example.com"), addr("0.0.0.0:8080")),
        "https://example.com"
    );
    assert_eq!(
        startup_url(Some("https://example.com/books/"), addr("[::1]:8080")),
        "https://example.com/books"
    );
}

#[test]
fn empty_base_url_falls_back_to_bind() {
    assert_eq!(
        startup_url(Some(""), addr("0.0.0.0:8080")),
        "http://127.0.0.1:8080/"
    );
    assert_eq!(
        startup_url(Some("   "), addr("127.0.0.1:9090")),
        "http://127.0.0.1:9090/"
    );
}

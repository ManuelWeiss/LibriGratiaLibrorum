//! Egress guard tests. Scripted check: the tests ARE the check — they spin
//! real `TcpListener` sockets and a hand-rolled HTTP/1.1 responder, and
//! exercise every guard rule (loopback allow in tests, refused targets,
//! over-cap, redirect refusal + hop re-validation, timeout, non-2xx).

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::egress::{EgressError, FetchLimits, fetch};

fn limits_loopback(timeout: Duration, max_bytes: usize) -> FetchLimits {
    let mut limits = FetchLimits::new(timeout, max_bytes);
    limits.allow_loopback = true;
    limits
}

async fn spawn_once(response: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}/");
    let handle = tokio::spawn(async move {
        if let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let _ = sock.write_all(&response).await;
            let _ = sock.flush().await;
        }
    });
    (url, handle)
}

async fn assert_refused(url: &str) {
    let err = fetch(url, FetchLimits::new(Duration::from_secs(2), 1024))
        .await
        .expect_err("refused target must error");
    assert!(
        matches!(err, EgressError::RefusedTarget),
        "expected RefusedTarget for {url}, got {err:?} ({err})"
    );
    assert_eq!(format!("{err}"), "egress: target address refused");
}

#[tokio::test]
async fn happy_path_loopback_allowed_returns_body() {
    let (url, handle) = spawn_once(
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec(),
    )
    .await;
    let body = fetch(&url, limits_loopback(Duration::from_secs(5), 1024))
        .await
        .expect("happy path fetch");
    assert_eq!(body, b"hello");
    let _ = handle.await;
}

#[tokio::test]
async fn happy_path_chunked_body_decoded() {
    let (url, handle) = spawn_once(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n0\r\n\r\n"
            .to_vec(),
    )
    .await;
    let body = fetch(&url, limits_loopback(Duration::from_secs(5), 1024))
        .await
        .expect("chunked fetch");
    assert_eq!(body, b"hello");
    let _ = handle.await;
}

#[tokio::test]
async fn refused_literal_ipv4_loopback() {
    assert_refused("http://127.0.0.1/").await;
}

#[tokio::test]
async fn refused_private_10() {
    assert_refused("http://10.0.0.1/").await;
}

#[tokio::test]
async fn refused_cloud_metadata_169_254() {
    assert_refused("http://169.254.169.254/latest/meta-data/").await;
}

#[tokio::test]
async fn refused_cloud_metadata_100_100() {
    assert_refused("http://100.100.100.100/").await;
}

#[tokio::test]
async fn refused_ipv6_loopback() {
    assert_refused("http://[::1]/").await;
}

#[tokio::test]
async fn refused_cloud_metadata_fd00() {
    assert_refused("http://[fd00:ec2::254]/").await;
}

#[tokio::test]
async fn refused_ipv4_mapped_loopback() {
    assert_refused("http://[::ffff:127.0.0.1]/").await;
}

#[tokio::test]
async fn refused_multicast_224() {
    assert_refused("http://224.0.0.1/").await;
}

#[tokio::test]
async fn refused_reserved_test_net_192_0_2() {
    assert_refused("http://192.0.2.1/").await;
}

#[tokio::test]
async fn refused_unspecified_0_0_0_0() {
    assert_refused("http://0.0.0.0/").await;
}

#[tokio::test]
async fn refused_ipv6_link_local_fe80() {
    assert_refused("http://[fe80::1]/").await;
}

#[tokio::test]
async fn refused_hostname_localhost_resolves_to_loopback() {
    // Skip gracefully if the test-env resolver does not map `localhost`
    // to loopback; never fail on resolver differences.
    let resolved = tokio::net::lookup_host(("localhost", 80u16)).await;
    let addrs: Vec<_> = match resolved {
        Ok(it) => it.collect(),
        Err(_) => return,
    };
    if addrs.is_empty() {
        return;
    }
    if !addrs.iter().any(|a| a.ip().is_loopback()) {
        return;
    }
    assert_refused("http://localhost/").await;
}

#[tokio::test]
async fn over_cap_errors_without_body() {
    let (url, handle) = spawn_once(
        b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\n0123456789ABCDEF"
            .to_vec(),
    )
    .await;
    let err = fetch(&url, limits_loopback(Duration::from_secs(5), 8))
        .await
        .expect_err("over-cap must error");
    assert!(
        matches!(err, EgressError::OverCap { limit: 8 }),
        "expected OverCap, got {err:?} ({err})"
    );
    assert!(!format!("{err}").contains("0123456789ABCDEF"));
    let _ = handle.await;
}

#[tokio::test]
async fn redirect_refused_by_default_names_location() {
    let (url, handle) = spawn_once(
        b"HTTP/1.1 302 Found\r\nLocation: http://10.0.0.1/should-not-be-followed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_vec(),
    )
    .await;
    let err = fetch(&url, limits_loopback(Duration::from_secs(5), 1024))
        .await
        .expect_err("redirect must be refused by default");
    match err {
        EgressError::RedirectRefused { location } => {
            assert_eq!(location, "http://10.0.0.1/should-not-be-followed");
        }
        other => panic!("expected RedirectRefused, got {other:?} ({other})"),
    }
    let _ = handle.await;
}

#[tokio::test]
async fn redirect_hop_revalidated_private_refused() {
    let (url, handle) = spawn_once(
        b"HTTP/1.1 302 Found\r\nLocation: http://10.0.0.1/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_vec(),
    )
    .await;
    let mut limits = limits_loopback(Duration::from_secs(5), 1024);
    limits.allow_redirects = true;
    let err = fetch(&url, limits)
        .await
        .expect_err("private hop must be re-validated and refused");
    assert!(
        matches!(err, EgressError::RefusedTarget),
        "expected RefusedTarget on hop, got {err:?} ({err})"
    );
    let _ = handle.await;
}

#[tokio::test]
async fn timeout_when_server_never_replies() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}/");
    let handle = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = sock.read(&mut buf).await;
        tokio::time::sleep(Duration::from_secs(3)).await;
        let _ = sock
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi")
            .await;
    });
    let err = fetch(&url, limits_loopback(Duration::from_millis(250), 1024))
        .await
        .expect_err("silent server must time out");
    assert!(
        matches!(err, EgressError::Timeout),
        "expected Timeout, got {err:?} ({err})"
    );
    handle.abort();
}

#[tokio::test]
async fn non_2xx_errors_without_body() {
    let (url, handle) = spawn_once(
        b"HTTP/1.1 404 Not Found\r\nContent-Length: 8\r\nConnection: close\r\n\r\nnot here"
            .to_vec(),
    )
    .await;
    let err = fetch(&url, limits_loopback(Duration::from_secs(5), 1024))
        .await
        .expect_err("404 must error");
    assert!(
        matches!(err, EgressError::Non2xx { status: 404 }),
        "expected Non2xx 404, got {err:?} ({err})"
    );
    assert!(!format!("{err}").contains("not here"));
    let _ = handle.await;
}

#[tokio::test]
async fn unsupported_https_rejected() {
    let err = fetch(
        "https://example.com/",
        FetchLimits::new(Duration::from_secs(2), 1024),
    )
    .await
    .expect_err("https must be rejected in this slice");
    assert!(
        matches!(err, EgressError::UnsupportedScheme),
        "expected UnsupportedScheme, got {err:?} ({err})"
    );
}

#[tokio::test]
async fn invalid_url_missing_scheme_rejected() {
    let err = fetch(
        "localhost/path",
        FetchLimits::new(Duration::from_secs(2), 1024),
    )
    .await
    .expect_err("missing scheme must be rejected");
    assert!(
        matches!(err, EgressError::InvalidUrl(_)),
        "expected InvalidUrl, got {err:?} ({err})"
    );
}

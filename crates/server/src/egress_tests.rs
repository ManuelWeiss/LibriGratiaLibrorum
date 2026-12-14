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
async fn unsupported_ftp_scheme_rejected() {
    let err = fetch(
        "ftp://example.com/",
        FetchLimits::new(Duration::from_secs(2), 1024),
    )
    .await
    .expect_err("ftp must be rejected (only http and https are supported)");
    assert!(
        matches!(err, EgressError::InvalidUrl(_)),
        "expected InvalidUrl, got {err:?} ({err})"
    );
}

// ---- TLS rig -------------------------------------------------------
// `rcgen` (dev-only) mints a self-signed CA + a CA-signed leaf for
// `localhost` + `127.0.0.1` on every run; the test trusts only that CA
// (via `FetchLimits::test_tls_roots`, `#[cfg(test)]` so production
// cannot inject it). The server runs `tokio-rustls`' acceptor and
// serves one hand-rolled HTTP/1.1 response. This proves the secure
// combination: SNI = original hostname, certificate verified against
// that hostname, TCP connected to the guard's DNS-validated pinned IP.

fn tls_rig() -> (rustls::RootCertStore, std::sync::Arc<rustls::ServerConfig>) {
    use rcgen::{
        BasicConstraints, CertificateParams, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
        KeyUsagePurpose,
    };
    let now = time::OffsetDateTime::now_utc();
    let mut ca_params = CertificateParams::default();
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
    ];
    ca_params.not_before = now - time::Duration::days(1);
    ca_params.not_after = now + time::Duration::days(365);
    let ca_key = KeyPair::generate().unwrap();
    let ca_cert = ca_params.self_signed(&ca_key).unwrap();
    let issuer = Issuer::new(ca_params, ca_key);

    let mut leaf_params =
        CertificateParams::new(vec!["localhost".to_string(), "127.0.0.1".to_string()])
            .expect("san names are valid");
    leaf_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    leaf_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    leaf_params.not_before = now - time::Duration::days(1);
    leaf_params.not_after = now + time::Duration::days(365);
    let leaf_key = KeyPair::generate().unwrap();
    let leaf_cert = leaf_params.signed_by(&leaf_key, &issuer).unwrap();

    let cert_chain = vec![rustls::pki_types::CertificateDer::from(
        leaf_cert.der().to_vec(),
    )];
    let key_der = rustls::pki_types::PrivateKeyDer::from(leaf_key);
    let server_config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .expect("aws-lc-rs supports default versions")
    .with_no_client_auth()
    .with_single_cert(cert_chain, key_der)
    .expect("leaf cert + key must build");
    let mut roots = rustls::RootCertStore::empty();
    roots
        .add(rustls::pki_types::CertificateDer::from(
            ca_cert.der().to_vec(),
        ))
        .expect("CA cert must add");
    (roots, std::sync::Arc::new(server_config))
}

fn limits_tls(roots: rustls::RootCertStore, timeout: Duration, max_bytes: usize) -> FetchLimits {
    let mut limits = limits_loopback(timeout, max_bytes);
    limits.test_tls_roots = Some(roots);
    limits
}

async fn spawn_tls_once(
    response: Vec<u8>,
) -> (
    String,
    String,
    rustls::RootCertStore,
    tokio::task::JoinHandle<()>,
) {
    let (roots, server_config) = tls_rig();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ip_url = format!("https://{addr}/");
    let localhost_url = format!("https://localhost:{}/", addr.port());
    // `localhost` may resolve to `[::1, 127.0.0.1]` (v6 first) and the
    // guard connects to the first validated address, so listen on the
    // same port on both loopback families (best effort: boxes without
    // v6 loopback keep v4 only, where resolution order is irrelevant).
    let listener_v6 = TcpListener::bind(("::1", addr.port())).await.ok();
    let acceptor = tokio_rustls::server::TlsAcceptor::from(server_config);
    let handle = tokio::spawn(async move {
        let accepted = match listener_v6 {
            Some(v6) => {
                tokio::select! {
                    a = listener.accept() => a,
                    b = v6.accept() => b,
                }
            }
            None => listener.accept().await,
        };
        if let Ok((tcp, _)) = accepted
            && let Ok(mut tls) = acceptor.accept(tcp).await
        {
            let mut buf = [0u8; 4096];
            let _ = tls.read(&mut buf).await;
            let _ = tls.write_all(&response).await;
            let _ = tls.flush().await;
        }
    });
    (ip_url, localhost_url, roots, handle)
}

#[tokio::test]
async fn https_happy_path_ip_san_returns_body() {
    let (ip_url, _localhost_url, roots, handle) = spawn_tls_once(
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".to_vec(),
    )
    .await;
    let body = fetch(&ip_url, limits_tls(roots, Duration::from_secs(5), 1024))
        .await
        .expect("https IP-SAN fetch");
    assert_eq!(body, b"hello");
    let _ = handle.await;
}

#[tokio::test]
async fn https_happy_path_hostname_sni_and_pinned_ip() {
    // SNI = `localhost` (the URL hostname), certificate verified
    // against `localhost`'s SAN, TCP connected to the DNS-validated
    // pinned loopback IP. If SNI were the IP or verification were
    // skipped, this would not prove the hostname pinning rule.
    let (_ip_url, localhost_url, roots, handle) = spawn_tls_once(
        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nworld".to_vec(),
    )
    .await;
    let body = fetch(
        &localhost_url,
        limits_tls(roots, Duration::from_secs(5), 1024),
    )
    .await
    .expect("https localhost SNI fetch");
    assert_eq!(body, b"world");
    let _ = handle.await;
}

#[tokio::test]
async fn https_refused_target_no_clienthello() {
    // Without `allow_loopback`, `https://127.0.0.1:…` must fail
    // `RefusedTarget` BEFORE any TCP connect / TLS ClientHello: the
    // listening socket must observe zero connections. This binds a
    // real listener on the refused address so a connect-before-check
    // regression would be visible as an accept.
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicBool::new(false));
    let accepted_server = Arc::clone(&accepted);
    let handle = tokio::spawn(async move {
        if listener.accept().await.is_ok() {
            accepted_server.store(true, Ordering::SeqCst);
        }
    });
    let url = format!("https://{addr}/");
    let err = fetch(&url, FetchLimits::new(Duration::from_secs(2), 1024))
        .await
        .expect_err("refused https target must error before handshake");
    assert!(
        matches!(err, EgressError::RefusedTarget),
        "expected RefusedTarget (not TlsFailed/ConnectFailed) to prove refusal precedes handshake, got {err:?} ({err})"
    );
    // Give a buggy connect-before-check a chance to arrive, then assert
    // the server saw nothing (no TCP, hence no ClientHello).
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !accepted.load(Ordering::SeqCst),
        "refused target must receive no connection (no ClientHello)"
    );
    handle.abort();
}

#[tokio::test]
async fn https_over_cap_errors_without_body() {
    // The byte cap applies to the TLS stream identically to plain HTTP
    // (same `fetch_over` path; only the transport differs).
    let (ip_url, _localhost_url, roots, handle) = spawn_tls_once(
        b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\n0123456789ABCDEF"
            .to_vec(),
    )
    .await;
    let err = fetch(&ip_url, limits_tls(roots, Duration::from_secs(5), 8))
        .await
        .expect_err("over-cap must error over TLS too");
    assert!(
        matches!(err, EgressError::OverCap { limit: 8 }),
        "expected OverCap, got {err:?} ({err})"
    );
    assert!(!format!("{err}").contains("0123456789ABCDEF"));
    let _ = handle.await;
}

#[tokio::test]
async fn https_redirect_hop_revalidated_private_refused() {
    // An http → https redirect to a private address is re-validated
    // before the TLS handshake on that hop (no ClientHello to the
    // private IP): the error is RefusedTarget, not TlsFailed.
    let (url, handle) = spawn_once(
        b"HTTP/1.1 302 Found\r\nLocation: https://10.0.0.1/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            .to_vec(),
    )
    .await;
    let mut limits = limits_loopback(Duration::from_secs(5), 1024);
    limits.allow_redirects = true;
    let err = fetch(&url, limits)
        .await
        .expect_err("private https hop must be re-validated and refused");
    assert!(
        matches!(err, EgressError::RefusedTarget),
        "expected RefusedTarget on https hop, got {err:?} ({err})"
    );
    let _ = handle.await;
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

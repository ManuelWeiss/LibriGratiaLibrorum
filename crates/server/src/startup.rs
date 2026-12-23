//! Startup URL derivation for the plain clickable stdout line.

use std::net::SocketAddr;

/// Derive the clickable URL printed on server start.
///
/// If `base_url` is `Some` and non-empty (after trimming whitespace),
/// it is returned with trailing `/` removed (reverse-proxy deployments).
/// Otherwise the host is derived from `local_addr`: unspecified
/// (`0.0.0.0` / `::` / `[::]`) maps to `127.0.0.1`, loopback and
/// specific IPs pass through unchanged, IPv6 hosts are bracketed as
/// `[::1]`-form. The result always ends with `/`.
pub(crate) fn startup_url(base_url: Option<&str>, local_addr: SocketAddr) -> String {
    if let Some(url) = base_url {
        let trimmed = url.trim();
        if !trimmed.is_empty() {
            return trimmed.trim_end_matches('/').to_string();
        }
    }
    let host = local_addr.ip();
    let host_str = if host.is_unspecified() {
        "127.0.0.1".to_string()
    } else if host.is_ipv6() {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    format!("http://{}:{}/", host_str, local_addr.port())
}

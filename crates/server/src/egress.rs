//! SSRF-safe outbound HTTP fetch (plan §1.5 + Phase 4 provider/webhook egress).
//!
//! This guard lives in the server crate, not a new crate for ~200 lines of
//! shared fetch logic, and it holds no secrets/config. One crate-local
//! enforcement point is reusable by the upcoming metadata providers and
//! webhook delivery, which both run as server jobs: resolve every A/AAAA,
//! refuse if ANY address is loopback/private/link-local/reserved/multicast/
//! unspecified or a cloud-metadata address, connect to the pinned validated
//! IP, re-validate redirect hops, enforce timeouts and a body-size cap.
#![expect(dead_code)]

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const HEADER_LIMIT: usize = 16 * 1024;
const MAX_REDIRECTS: usize = 5;
/// Cloud-metadata addresses, refused explicitly in addition to the
/// loopback/private/link-local/reserved rules below:
/// - `169.254.169.254` (AWS/GCP/Azure IMDS; also link-local)
/// - `100.100.100.100` (Alibaba Cloud metadata; in 100.64.0.0/10)
/// - `fd00:ec2::254` (AWS IMDS over IPv6; also unique-local)
const CLOUD_METADATA_V4: [Ipv4Addr; 2] = [
    Ipv4Addr::new(169, 254, 169, 254),
    Ipv4Addr::new(100, 100, 100, 100),
];
const CLOUD_METADATA_V6: [std::net::Ipv6Addr; 1] = [std::net::Ipv6Addr::new(
    0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x254,
)];

#[derive(Debug, Clone, Copy)]
pub(crate) struct FetchLimits {
    pub(crate) timeout: Duration,
    pub(crate) max_bytes: usize,
    pub(crate) allow_redirects: bool,
    /// Test-only loopback bypass. The field is `#[cfg(test)]`, so production
    /// builds have no such field and cannot set it; config has no knob.
    #[cfg(test)]
    pub(crate) allow_loopback: bool,
}

impl FetchLimits {
    /// Caller-passed limits; defaults live at future call sites, not here.
    pub(crate) fn new(timeout: Duration, max_bytes: usize) -> Self {
        Self {
            timeout,
            max_bytes,
            allow_redirects: false,
            #[cfg(test)]
            allow_loopback: false,
        }
    }
}

#[cfg(test)]
impl FetchLimits {
    fn allows_loopback(&self) -> bool {
        self.allow_loopback
    }
}

#[cfg(not(test))]
impl FetchLimits {
    fn allows_loopback(&self) -> bool {
        false
    }
}

#[derive(Debug)]
pub(crate) enum EgressError {
    InvalidUrl(&'static str),
    UnsupportedScheme,
    RefusedTarget,
    DnsFailed,
    ConnectFailed,
    Timeout,
    OverCap { limit: usize },
    RedirectRefused { location: String },
    TooManyRedirects,
    Non2xx { status: u16 },
    InvalidResponse(&'static str),
}

impl fmt::Display for EgressError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUrl(reason) => write!(f, "egress: invalid URL ({reason})"),
            Self::UnsupportedScheme => {
                write!(f, "egress: unsupported scheme (only http supported)")
            }
            Self::RefusedTarget => write!(f, "egress: target address refused"),
            Self::DnsFailed => write!(f, "egress: DNS resolution failed"),
            Self::ConnectFailed => write!(f, "egress: connection failed"),
            Self::Timeout => write!(f, "egress: timeout"),
            Self::OverCap { limit } => write!(f, "egress: response exceeded {limit} byte cap"),
            Self::RedirectRefused { location } => {
                write!(f, "egress: redirect refused ({location})")
            }
            Self::TooManyRedirects => write!(f, "egress: too many redirects"),
            Self::Non2xx { status } => write!(f, "egress: unexpected status {status}"),
            Self::InvalidResponse(reason) => {
                write!(f, "egress: invalid response ({reason})")
            }
        }
    }
}

impl std::error::Error for EgressError {}

#[derive(Debug, Clone)]
struct ParsedUrl {
    host_header: String,
    dns_name: String,
    literal_ip: Option<IpAddr>,
    port: u16,
    path: String,
}

enum OnceOutcome {
    Body(Vec<u8>),
    Redirect { location: String },
}

struct ResponseHeaders {
    content_length: Option<usize>,
    chunked: bool,
    location: Option<String>,
}

/// Fetch with caller-passed limits; the guard enforces them. The `timeout`
/// is a single total deadline for DNS + connect + read across all hops.
pub(crate) async fn fetch(url: &str, limits: FetchLimits) -> Result<Vec<u8>, EgressError> {
    tokio::time::timeout(limits.timeout, fetch_with_redirects(url, limits))
        .await
        .map_err(|_| EgressError::Timeout)?
}

async fn fetch_with_redirects(url: &str, limits: FetchLimits) -> Result<Vec<u8>, EgressError> {
    let mut current = url.to_string();
    let mut hops = 0;
    loop {
        let parsed = parse_url(&current)?;
        match fetch_once(&parsed, limits).await? {
            OnceOutcome::Body(body) => return Ok(body),
            OnceOutcome::Redirect { location } => {
                if !limits.allow_redirects {
                    return Err(EgressError::RedirectRefused { location });
                }
                if hops >= MAX_REDIRECTS {
                    return Err(EgressError::TooManyRedirects);
                }
                hops += 1;
                current = join_location(&parsed, &location)?;
            }
        }
    }
}

async fn fetch_once(parsed: &ParsedUrl, limits: FetchLimits) -> Result<OnceOutcome, EgressError> {
    let connect_addr = resolve_and_validate(parsed, limits.allows_loopback()).await?;
    let request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nUser-Agent: lgl-egress/0.1\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        parsed.path, parsed.host_header
    );
    let mut stream = TcpStream::connect(connect_addr)
        .await
        .map_err(|_| EgressError::ConnectFailed)?;
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|_| EgressError::ConnectFailed)?;
    let (status, headers, leftover) = read_headers(&mut stream).await?;
    if (300..400).contains(&status) {
        if let Some(location) = headers.location {
            return Ok(OnceOutcome::Redirect { location });
        }
        return Err(EgressError::Non2xx { status });
    }
    if !(200..300).contains(&status) {
        return Err(EgressError::Non2xx { status });
    }
    if status == 204 {
        return Ok(OnceOutcome::Body(Vec::new()));
    }
    let body = read_body(&mut stream, headers, leftover, limits.max_bytes).await?;
    Ok(OnceOutcome::Body(body))
}

async fn resolve_and_validate(
    parsed: &ParsedUrl,
    allow_loopback: bool,
) -> Result<SocketAddr, EgressError> {
    let addrs: Vec<SocketAddr> = if let Some(ip) = parsed.literal_ip {
        vec![SocketAddr::new(ip, parsed.port)]
    } else {
        let found = tokio::net::lookup_host((parsed.dns_name.as_str(), parsed.port))
            .await
            .map_err(|_| EgressError::DnsFailed)?;
        let addrs: Vec<SocketAddr> = found.collect();
        if addrs.is_empty() {
            return Err(EgressError::DnsFailed);
        }
        addrs
    };
    validate_resolved_addrs(&addrs, allow_loopback)?;
    // Pinned validation: connect to the validated IP, never re-resolve by name.
    Ok(addrs[0])
}

/// Re-validation hook: rejects if ANY resolved address is refused. Called
/// for the initial URL and for every redirect hop, so a redirect cannot
/// smuggle the client to a private/metadata target. Refused errors carry
/// no resolved address and no body.
fn validate_resolved_addrs(addrs: &[SocketAddr], allow_loopback: bool) -> Result<(), EgressError> {
    for addr in addrs {
        if is_refused_address(addr.ip(), allow_loopback) {
            return Err(EgressError::RefusedTarget);
        }
    }
    Ok(())
}

fn is_refused_address(ip: IpAddr, allow_loopback: bool) -> bool {
    // Unwrap IPv4-mapped IPv6 so `::ffff:127.0.0.1` cannot bypass v4 rules.
    if let IpAddr::V6(v6) = ip
        && let Some(v4) = v6.to_ipv4_mapped()
    {
        return is_refused_address(IpAddr::V4(v4), allow_loopback);
    }
    if allow_loopback && ip.is_loopback() {
        return false;
    }
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() {
        return true;
    }
    match ip {
        IpAddr::V4(v4) => {
            if v4.is_private() || v4.is_link_local() {
                return true;
            }
            if CLOUD_METADATA_V4.contains(&v4) {
                return true;
            }
            // Shared address space 100.64.0.0/10 (covers 100.100.100.100).
            if v4.octets()[0] == 100 && (v4.octets()[1] & 0b1100_0000) == 64 {
                return true;
            }
            // Reserved / not-globally-routable ranges.
            if v4.octets()[0] == 0 {
                return true; // 0.0.0.0/8
            }
            if v4.octets()[0] >= 240 {
                return true; // 240.0.0.0/4 + 255.255.255.255
            }
            if v4.octets()[0] == 192 && v4.octets()[1] == 0 && v4.octets()[2] == 0 {
                return true; // 192.0.0.0/24 IANA special
            }
            if v4.octets()[0] == 192 && v4.octets()[1] == 88 && v4.octets()[2] == 99 {
                return true; // 192.88.99.0/24 deprecated
            }
            if v4.octets()[0] == 192 && v4.octets()[1] == 0 && v4.octets()[2] == 2 {
                return true; // 192.0.2.0/24 TEST-NET-1
            }
            if v4.octets()[0] == 198 && (v4.octets()[1] & 0b1111_1110) == 18 {
                return true; // 198.18.0.0/15 benchmarking
            }
            if v4.octets()[0] == 198 && v4.octets()[1] == 51 && v4.octets()[2] == 100 {
                return true; // 198.51.100.0/24 TEST-NET-2
            }
            if v4.octets()[0] == 203 && v4.octets()[1] == 0 && v4.octets()[2] == 113 {
                return true; // 203.0.113.0/24 TEST-NET-3
            }
            false
        }
        IpAddr::V6(v6) => {
            if v6.is_unique_local() || v6.is_unicast_link_local() {
                return true;
            }
            if CLOUD_METADATA_V6.contains(&v6) {
                return true;
            }
            if (v6.segments()[0] & 0xffc0) == 0xfe80 {
                return true; // fe80::/10 link-local (belt-and-braces)
            }
            if (v6.segments()[0] & 0xffc0) == 0xfec0 {
                return true; // fec0::/10 site-local (deprecated)
            }
            if v6.segments()[0] == 0x2001 && v6.segments()[1] == 0xdb8 {
                return true; // 2001:db8::/32 documentation
            }
            if v6.segments()[0] == 0x2001 && v6.segments()[1] == 0 {
                return true; // 2001::/32 Teredo (embeds IPv4)
            }
            if v6.segments()[0] == 0x2002 {
                return true; // 2002::/16 6to4 (embeds IPv4)
            }
            if v6.segments()[0] == 0x0064 && v6.segments()[1] == 0xff9b {
                return true; // 64:ff9b::/96 NAT64 well-known prefix
            }
            if v6.segments()[0] == 0x0100 {
                return true; // 100::/64 discard-only
            }
            false
        }
    }
}

fn parse_url(raw: &str) -> Result<ParsedUrl, EgressError> {
    if raw.contains('#') {
        return Err(EgressError::InvalidUrl("fragment not allowed"));
    }
    let (scheme, rest) = raw
        .split_once("://")
        .ok_or(EgressError::InvalidUrl("missing scheme"))?;
    if scheme.is_empty() {
        return Err(EgressError::InvalidUrl("missing scheme"));
    }
    if !scheme.eq_ignore_ascii_case("http") {
        if scheme.eq_ignore_ascii_case("https") {
            return Err(EgressError::UnsupportedScheme);
        }
        return Err(EgressError::InvalidUrl("unsupported scheme"));
    }
    if rest.is_empty() {
        return Err(EgressError::InvalidUrl("empty host"));
    }
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let remainder = &rest[authority_end..];
    if authority.is_empty() {
        return Err(EgressError::InvalidUrl("empty host"));
    }
    if authority.contains('@') {
        return Err(EgressError::InvalidUrl("userinfo not allowed"));
    }
    let (host_raw, port, is_v6_literal) = parse_authority(authority)?;
    let path = if remainder.is_empty() {
        "/".to_string()
    } else if remainder.starts_with('/') {
        remainder.to_string()
    } else if remainder.starts_with('?') {
        format!("/{remainder}")
    } else {
        return Err(EgressError::InvalidUrl("invalid path"));
    };
    if !path.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(EgressError::InvalidUrl(
            "path contains forbidden characters",
        ));
    }
    let literal_ip = if is_v6_literal {
        match host_raw.parse::<std::net::Ipv6Addr>() {
            Ok(v6) => Some(IpAddr::V6(v6)),
            Err(_) => return Err(EgressError::InvalidUrl("invalid IPv6 literal")),
        }
    } else if let Ok(v4) = host_raw.parse::<Ipv4Addr>() {
        Some(IpAddr::V4(v4))
    } else {
        None
    };
    let port_suffix = if port == 80 {
        String::new()
    } else {
        format!(":{port}")
    };
    let (host_header, dns_name) = if is_v6_literal {
        (format!("[{host_raw}]{port_suffix}"), host_raw.clone())
    } else {
        (format!("{host_raw}{port_suffix}"), host_raw.clone())
    };
    Ok(ParsedUrl {
        host_header,
        dns_name,
        literal_ip,
        port,
        path,
    })
}

fn parse_authority(authority: &str) -> Result<(String, u16, bool), EgressError> {
    if authority.starts_with('[') {
        let close = authority
            .find(']')
            .ok_or(EgressError::InvalidUrl("invalid IPv6 literal"))?;
        let host = authority[1..close].to_string();
        let tail = &authority[close + 1..];
        let port = if tail.is_empty() {
            80
        } else if let Some(num) = tail.strip_prefix(':') {
            parse_port(num)?
        } else {
            return Err(EgressError::InvalidUrl("invalid authority"));
        };
        if host.is_empty() {
            return Err(EgressError::InvalidUrl("empty host"));
        }
        return Ok((host, port, true));
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => {
            if p.contains(':') {
                return Err(EgressError::InvalidUrl("invalid authority"));
            }
            (h.to_string(), parse_port(p)?)
        }
        None => (authority.to_string(), 80),
    };
    if host.is_empty() {
        return Err(EgressError::InvalidUrl("empty host"));
    }
    if host.len() > 253 {
        return Err(EgressError::InvalidUrl("host too long"));
    }
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
    {
        return Err(EgressError::InvalidUrl("invalid host"));
    }
    Ok((host, port, false))
}

fn parse_port(num: &str) -> Result<u16, EgressError> {
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EgressError::InvalidUrl("invalid port"));
    }
    let port: u32 = num
        .parse()
        .map_err(|_| EgressError::InvalidUrl("invalid port"))?;
    if port == 0 || port > 65535 {
        return Err(EgressError::InvalidUrl("invalid port"));
    }
    Ok(port as u16)
}

fn join_location(base: &ParsedUrl, location: &str) -> Result<String, EgressError> {
    if location.is_empty() {
        return Err(EgressError::InvalidUrl("empty redirect location"));
    }
    if !location.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(EgressError::InvalidUrl(
            "redirect location contains forbidden characters",
        ));
    }
    if location.contains("://") {
        return Ok(location.to_string());
    }
    if let Some(rest) = location.strip_prefix("//") {
        // Scheme-relative: base scheme is http in this slice.
        return Ok(format!("http://{rest}"));
    }
    let origin = format!("http://{}", base.host_header);
    if let Some(absolute) = location.strip_prefix('/') {
        return Ok(format!("{origin}/{absolute}"));
    }
    // Relative: merge against the directory of the current path.
    let base_path = base.path.split('?').next().unwrap_or("/");
    let dir = match base_path.rfind('/') {
        Some(i) => &base_path[..=i],
        None => "/",
    };
    Ok(format!("{origin}{dir}{location}"))
}

async fn read_headers(
    stream: &mut TcpStream,
) -> Result<(u16, ResponseHeaders, Vec<u8>), EgressError> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| EgressError::InvalidResponse("read failed"))?;
        if n == 0 {
            return Err(EgressError::InvalidResponse(
                "connection closed before headers",
            ));
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > HEADER_LIMIT {
            return Err(EgressError::InvalidResponse("response headers too large"));
        }
        if let Some(pos) = find_double_crlf(&buf) {
            let header_end = pos + 4;
            let header_bytes = buf[..header_end].to_vec();
            let leftover = buf[header_end..].to_vec();
            let (status, headers) = parse_header_bytes(&header_bytes)?;
            return Ok((status, headers, leftover));
        }
    }
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn parse_header_bytes(header_bytes: &[u8]) -> Result<(u16, ResponseHeaders), EgressError> {
    let text = std::str::from_utf8(header_bytes)
        .map_err(|_| EgressError::InvalidResponse("non-utf8 headers"))?;
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let (_version, status) = parse_status_line(status_line)?;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    let mut te_present = false;
    let mut location: Option<String> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or(EgressError::InvalidResponse("malformed header"))?;
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() {
            return Err(EgressError::InvalidResponse("malformed header"));
        }
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(
                value
                    .parse()
                    .map_err(|_| EgressError::InvalidResponse("invalid content-length"))?,
            );
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            te_present = true;
            for token in value.split(',') {
                if token.trim().eq_ignore_ascii_case("chunked") {
                    chunked = true;
                }
            }
        } else if name.eq_ignore_ascii_case("location") && location.is_none() {
            location = Some(value.to_string());
        }
    }
    if te_present && !chunked {
        return Err(EgressError::InvalidResponse(
            "unsupported transfer encoding",
        ));
    }
    Ok((
        status,
        ResponseHeaders {
            content_length,
            chunked,
            location,
        },
    ))
}

fn parse_status_line(line: &str) -> Result<(&str, u16), EgressError> {
    if !line.starts_with("HTTP/") {
        return Err(EgressError::InvalidResponse("malformed status line"));
    }
    let mut parts = line.split_whitespace();
    let version = parts
        .next()
        .ok_or(EgressError::InvalidResponse("malformed status line"))?;
    if version != "HTTP/1.0" && version != "HTTP/1.1" {
        return Err(EgressError::InvalidResponse("unsupported HTTP version"));
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(EgressError::InvalidResponse("malformed status code"))?;
    if status < 200 {
        return Err(EgressError::InvalidResponse(
            "unexpected informational status",
        ));
    }
    Ok((version, status))
}

async fn read_body(
    stream: &mut TcpStream,
    headers: ResponseHeaders,
    leftover: Vec<u8>,
    max_bytes: usize,
) -> Result<Vec<u8>, EgressError> {
    if headers.chunked {
        return decode_chunked(stream, leftover, max_bytes).await;
    }
    if let Some(cl) = headers.content_length {
        if cl > max_bytes {
            return Err(EgressError::OverCap { limit: max_bytes });
        }
        let mut body = Vec::with_capacity(cl);
        let take = leftover.len().min(cl);
        body.extend_from_slice(&leftover[..take]);
        let mut remaining = cl - take;
        let mut chunk = [0u8; 4096];
        while remaining > 0 {
            let want = remaining.min(chunk.len());
            let n = stream
                .read(&mut chunk[..want])
                .await
                .map_err(|_| EgressError::InvalidResponse("read failed"))?;
            if n == 0 {
                return Err(EgressError::InvalidResponse("truncated body"));
            }
            body.extend_from_slice(&chunk[..n]);
            remaining -= n;
        }
        return Ok(body);
    }
    let mut body = leftover;
    if body.len() > max_bytes {
        return Err(EgressError::OverCap { limit: max_bytes });
    }
    let mut chunk = [0u8; 4096];
    loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|_| EgressError::InvalidResponse("read failed"))?;
        if n == 0 {
            break;
        }
        if n > max_bytes.saturating_sub(body.len()) {
            return Err(EgressError::OverCap { limit: max_bytes });
        }
        body.extend_from_slice(&chunk[..n]);
    }
    Ok(body)
}

async fn decode_chunked(
    stream: &mut TcpStream,
    leftover: Vec<u8>,
    max_bytes: usize,
) -> Result<Vec<u8>, EgressError> {
    let mut buf = leftover;
    let mut body: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        // Read one CRLF-terminated size line.
        let line_end = loop {
            if let Some(pos) = find_crlf(&buf) {
                break pos;
            }
            if buf.len() > 1024 {
                return Err(EgressError::InvalidResponse("chunk size line too large"));
            }
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|_| EgressError::InvalidResponse("read failed"))?;
            if n == 0 {
                return Err(EgressError::InvalidResponse("truncated chunked body"));
            }
            buf.extend_from_slice(&chunk[..n]);
        };
        let size_line = std::str::from_utf8(&buf[..line_end])
            .map_err(|_| EgressError::InvalidResponse("non-utf8 chunk size"))?
            .to_string();
        let size_str = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16)
            .map_err(|_| EgressError::InvalidResponse("malformed chunk size"))?;
        buf.drain(..line_end + 2);
        if size == 0 {
            // Consume trailers until the empty line.
            loop {
                let end = loop {
                    if let Some(pos) = find_crlf(&buf) {
                        break pos;
                    }
                    if buf.len() > 8192 {
                        return Err(EgressError::InvalidResponse("chunk trailers too large"));
                    }
                    let n = stream
                        .read(&mut chunk)
                        .await
                        .map_err(|_| EgressError::InvalidResponse("read failed"))?;
                    if n == 0 {
                        return Err(EgressError::InvalidResponse("truncated chunked trailers"));
                    }
                    buf.extend_from_slice(&chunk[..n]);
                };
                if end == 0 {
                    return Ok(body);
                }
                buf.drain(..end + 2);
            }
        }
        if size > max_bytes.saturating_sub(body.len()) {
            return Err(EgressError::OverCap { limit: max_bytes });
        }
        let need = size
            .checked_add(2)
            .ok_or(EgressError::InvalidResponse("chunk size too large"))?;
        while buf.len() < need {
            let n = stream
                .read(&mut chunk)
                .await
                .map_err(|_| EgressError::InvalidResponse("read failed"))?;
            if n == 0 {
                return Err(EgressError::InvalidResponse("truncated chunked body"));
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        if &buf[size..need] != b"\r\n" {
            return Err(EgressError::InvalidResponse("malformed chunk terminator"));
        }
        body.extend_from_slice(&buf[..size]);
        buf.drain(..need);
    }
}

fn find_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(2).position(|w| w == b"\r\n")
}

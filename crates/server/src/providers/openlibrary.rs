//! Open Library candidate search (book suggestions via `EgressGuard`).
//!
//! Location: `providers/openlibrary.rs` groups every metadata provider
//! under `providers/` (plan §12 item 3) so a future provider is a sibling
//! module, not a new top-level domain file; the guard stays provider-
//! agnostic in `egress.rs` and this module owns only Open Library URL
//! building + defensive parsing. All network traffic goes through
//! [`crate::egress::fetch`] with caller-passed limits; nothing is
//! written to the database (candidates only).
//!
//! Endpoints (free, no key, HTTPS-only `https://openlibrary.org`):
//!
//! - ISBN present → `GET /isbn/{isbn}.json` (a single edition; Open
//!   Library 302-redirects it to the edition, which the guard follows
//!   with every hop re-validated).
//! - Otherwise → `GET /search.json?q={title author}&limit={n}` (work
//!   search).
//!
//! Parsing is defensive like the format parsers: unknown fields are
//! ignored, missing fields become `None`/empty, and one bad record never
//! fails the whole list (bad records are skipped).

use crate::egress::{EgressError, FetchLimits, fetch};
use crate::providers::ProviderCandidate;

/// Default Open Library origin. Tests override the origin (and the
/// transport) to a local mirror via `AppState`; production always uses
/// this HTTPS origin.
pub(crate) const OPENLIBRARY_BASE: &str = "https://openlibrary.org";

/// Normalize an identifier value for the `/isbn/{…}` lookup: trim,
/// drop hyphens/whitespace, upper-case (ISBN-10 check digit `X`).
/// `None` means "not usable as an ISBN" (empty or control-bearing) and
/// the caller falls back to title/author search.
pub(crate) fn normalize_isbn(raw: &str) -> Option<String> {
    if raw.chars().any(char::is_control) {
        return None;
    }
    let cleaned: String = raw
        .chars()
        .filter(|c| *c != '-' && !c.is_whitespace())
        .map(|c| c.to_ascii_uppercase())
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Percent-encode one query/path component (unreserved
/// `A-Za-z0-9-_.~` pass through; everything else becomes `%XX` over
/// the UTF-8 bytes). Small local encoder so the guard gains no new
/// dependency just to build provider URLs.
pub(crate) fn percent_encode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// `GET {base}/isbn/{isbn}.json` with the normalized ISBN.
pub(crate) fn isbn_url(base: &str, isbn: &str) -> String {
    let base = base.trim_end_matches('/');
    format!("{base}/isbn/{}.json", percent_encode(isbn))
}

/// `GET {base}/search.json?q=…&limit=…&fields=…` where `q` is the
/// non-empty title/author parts joined by a space. `title`/`author`
/// are pre-trimmed by the caller; empty parts are dropped so the query
/// never starts/ends with a space.
pub(crate) fn search_url(base: &str, title: &str, author: &str, limit: usize) -> String {
    let base = base.trim_end_matches('/');
    let q = [title, author]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let fields = "key,title,author_name,first_publish_year,cover_i,isbn";
    format!(
        "{base}/search.json?q={}&limit={}&fields={}",
        percent_encode(&q),
        limit,
        percent_encode(fields)
    )
}

/// Candidate search: ISBN lookup when `isbn` is usable, title/author
/// search otherwise. `limits` are the caller's (the HTTP layer passes
/// ~10s + ~1MiB); redirects are always allowed here because Open
/// Library's `/isbn/{…}` 302-redirects to the edition — every hop is
/// re-validated by the guard, so allowing redirects does not widen
/// the SSRF surface. An ISBN the provider does not know answers with
/// an empty list (the guard's `Non2xx 404`), never an error.
pub(crate) async fn search_candidates(
    isbn: Option<&str>,
    title: Option<&str>,
    author: Option<&str>,
    limit: usize,
    limits: FetchLimits,
    base: &str,
) -> Result<Vec<ProviderCandidate>, EgressError> {
    let mut limits = limits;
    limits.allow_redirects = true;
    if let Some(normalized) = isbn.and_then(normalize_isbn) {
        let url = isbn_url(base, &normalized);
        match fetch(&url, limits).await {
            Ok(bytes) => Ok(parse_isbn_edition(&bytes, &normalized)),
            Err(EgressError::Non2xx { status: 404 }) => Ok(Vec::new()),
            Err(other) => Err(other),
        }
    } else {
        let title = title.unwrap_or("");
        let author = author.unwrap_or("");
        let url = search_url(base, title, author, limit.max(1));
        let bytes = fetch(&url, limits).await?;
        Ok(parse_search_docs(&bytes, limit))
    }
}

/// Parse `{docs: […]}` defensively: one bad record is skipped, never
/// fails the list; a payload without a usable `docs` array (including
/// non-JSON bytes, e.g. a provider HTML error page served as 200) is
/// an empty list — a suggestion lookup never hard-fails on provider
/// payload shape.
pub(crate) fn parse_search_docs(bytes: &[u8], limit: usize) -> Vec<ProviderCandidate> {
    let value: serde_json::Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    let docs = value.get("docs").and_then(|d| d.as_array());
    let docs = match docs {
        Some(d) => d,
        None => return Vec::new(),
    };
    let limit = limit.max(1);
    let mut out = Vec::new();
    for doc in docs {
        if out.len() >= limit {
            break;
        }
        if let Some(candidate) = parse_search_doc(doc) {
            out.push(candidate);
        }
    }
    out
}

fn parse_search_doc(doc: &serde_json::Value) -> Option<ProviderCandidate> {
    let ol_key = doc.get("key")?.as_str()?.trim();
    if ol_key.is_empty() {
        return None;
    }
    let title = doc.get("title")?.as_str()?.trim();
    if title.is_empty() {
        return None;
    }
    Some(ProviderCandidate {
        ol_key: ol_key.to_string(),
        title: title.to_string(),
        authors: string_array(doc.get("author_name")),
        first_publish_year: int_field(doc.get("first_publish_year")),
        isbn: string_or_first(doc.get("isbn")),
        cover_id: int_field(doc.get("cover_i")),
    })
}

/// Parse one `/isbn/{…}` edition defensively: missing key/title means
/// "no candidate" (empty list upstream), never a hard failure.
pub(crate) fn parse_isbn_edition(bytes: &[u8], queried_isbn: &str) -> Vec<ProviderCandidate> {
    let value: serde_json::Value = match serde_json::from_slice(bytes) {
        Ok(v) => v,
        Err(_) => return Vec::new(),
    };
    if !value.is_object() {
        return Vec::new();
    }
    let ol_key = value.get("key").and_then(|v| v.as_str()).unwrap_or("");
    let title = value.get("title").and_then(|v| v.as_str()).unwrap_or("");
    if ol_key.trim().is_empty() || title.trim().is_empty() {
        return Vec::new();
    }
    let year = int_field(value.get("first_publish_year"))
        .or_else(|| year_from_publish_date(value.get("publish_date")));
    let cover_id = match value.get("covers").and_then(|c| c.as_array()) {
        Some(covers) => covers.iter().find_map(|v| v.as_i64()),
        None => int_field(value.get("cover_i")),
    };
    vec![ProviderCandidate {
        ol_key: ol_key.trim().to_string(),
        title: title.trim().to_string(),
        authors: string_array(value.get("authors")),
        first_publish_year: year,
        isbn: Some(queried_isbn.to_string()),
        cover_id,
    }]
}

fn string_array(value: Option<&serde_json::Value>) -> Vec<String> {
    match value.and_then(|v| v.as_array()) {
        Some(items) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::trim))
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        None => Vec::new(),
    }
}

fn string_or_first(value: Option<&serde_json::Value>) -> Option<String> {
    match value {
        Some(serde_json::Value::String(s)) => {
            let s = s.trim();
            (!s.is_empty()).then(|| s.to_string())
        }
        Some(serde_json::Value::Array(items)) => items.iter().find_map(|v| {
            v.as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        }),
        _ => None,
    }
}

fn int_field(value: Option<&serde_json::Value>) -> Option<i64> {
    match value {
        Some(serde_json::Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_u64().and_then(|u| i64::try_from(u).ok())),
        Some(serde_json::Value::String(s)) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Extract a 4-digit year from `publish_date` (`"July 2008"` → `2008`).
/// Returns `None` when no plausible year is present.
fn year_from_publish_date(value: Option<&serde_json::Value>) -> Option<i64> {
    let text = value?.as_str()?;
    let digits: String = text.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 4 {
        return None;
    }
    for window in digits.as_bytes().windows(4) {
        let window = std::str::from_utf8(window).ok()?;
        if let Ok(year) = window.parse::<i64>()
            && (1000..=3000).contains(&year)
        {
            return Some(year);
        }
    }
    None
}

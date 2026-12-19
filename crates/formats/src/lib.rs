//! `FormatHandler` port plus normative hostile-file parse limits.
//!
//! Limits are enforced *while streaming* decompressed data, never from ZIP
//! metadata alone. Nothing is ever extracted to disk.
//!
//! Phase 1: EPUB (own `zip` + `quick-xml` parser) and MOBI/AZW3 (own bounded
//! PalmDB/MOBI/EXTH parser). DRM is detected and flagged, never stripped.
//! MOBI cover extraction is deferred (returns `None`, documented in code).

use serde::{Deserialize, Serialize};
use std::io::{Read, Seek};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Epub,
    Mobi,
    Azw3,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RawMetadata {
    pub title: Option<String>,
    pub creators: Vec<String>,
    pub language: Option<String>,
    pub publisher: Option<String>,
    pub description: Option<String>,
    pub identifiers: Vec<(String, String)>,
    pub subjects: Vec<String>,
    pub series: Option<String>,
    pub series_index: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct Cover {
    pub bytes: Vec<u8>,
    pub mime: String,
}

#[derive(Debug, Clone)]
pub struct TocEntry {
    pub label: String,
    pub href: String,
}

/// Normative limits (plan section 5). Tunable via config with safe ceilings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParseLimits {
    pub max_compressed_bytes: u64,
    pub max_decompressed_bytes: u64,
    pub max_compression_ratio: u32,
    pub max_single_entry_bytes: u64,
    pub max_path_len: usize,
    pub max_xml_bytes: u64,
    pub max_xml_depth: u32,
    pub max_image_pixels: u64,
    pub max_image_edge: u32,
    pub max_field_len: usize,
    /// Sanitized HTML descriptions are exempt from the tightened
    /// plain-text cap: blurbs are a different shape (allowlisted
    /// markup) and legitimately run longer than titles/authors.
    /// All other fields use `max_field_len` (8192).
    pub max_description_len: usize,
    pub max_buffered_bytes: u64,
    pub per_file_timeout_secs: u64,
    pub max_entries: u32,
    /// Cap on total extracted full-text kept per file (Phase A). The
    /// per-entry XML caps bound each spine document, but a book with
    /// many documents could still keep unbounded text overall; this
    /// bounds the retained text that chunking will index.
    pub max_extracted_text_bytes: u64,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            max_compressed_bytes: 2_000_000_000,
            max_decompressed_bytes: 5_000_000_000,
            max_compression_ratio: 1000,
            max_single_entry_bytes: 500_000_000,
            max_path_len: 1024,
            max_xml_bytes: 10_000_000,
            max_xml_depth: 100,
            max_image_pixels: 50_000_000,
            max_image_edge: 20_000,
            max_field_len: 8_192,
            max_description_len: 65_536,
            max_buffered_bytes: 256_000_000,
            per_file_timeout_secs: 30,
            max_entries: 10_000,
            max_extracted_text_bytes: 20_000_000,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FormatError {
    #[error("unsupported or unrecognized format")]
    Unsupported,
    #[error("limit exceeded: {0}")]
    LimitExceeded(&'static str),
    #[error("malformed file: {0}")]
    Malformed(String),
    #[error("DRM-protected file (flagged, not processed)")]
    Drm,
    #[error("parse timed out")]
    Timeout,
    #[error("I/O error: {0}")]
    Io(String),
}

fn io_err(e: std::io::Error) -> FormatError {
    FormatError::Io(e.to_string())
}

fn malformed(msg: impl Into<String>) -> FormatError {
    let m = msg.into();
    FormatError::Malformed(m.chars().take(300).collect())
}

/// Object-safety is deliberately sacrificed for streaming: methods are
/// generic over the reader so a real seekable file flows straight into the
/// ZIP parser with no buffering. Call sites name concrete handler types;
/// a registry enum can wrap them if Phase 5 needs one.
pub trait FormatHandler: Send + Sync {
    fn format(&self) -> Format;
    /// Magic-byte sniffing on the head of the stream; never the extension.
    fn probe(&self, head: &[u8]) -> bool;
    fn extract_metadata<R: Read + Seek>(&self, src: &mut R) -> Result<RawMetadata, FormatError>;
    fn extract_cover<R: Read + Seek>(&self, src: &mut R) -> Result<Option<Cover>, FormatError>;
    fn read_toc<R: Read + Seek>(&self, src: &mut R) -> Result<Vec<TocEntry>, FormatError>;
}

/// "The Hobbit" -> "hobbit, the". Used for `title_sort` and later grouping.
pub fn sort_key(title: &str) -> String {
    let t = title.trim().to_lowercase();
    for art in ["the ", "an ", "a "] {
        if let Some(rest) = t.strip_prefix(art)
            && !rest.trim().is_empty()
        {
            return format!("{}, {}", rest.trim(), art.trim_end());
        }
    }
    t
}

/// Truncate to a byte cap on a char boundary.
pub fn truncate_field(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max.min(s.len());
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Drop control chars, then trim. Blank, whitespace-only and
/// control-only input becomes `None`, so a truthy control string can
/// never reach `RawMetadata`, the database, or scanner filename
/// fallbacks.
/// This is the single normalization helper for extracted plain-text
/// fields (MOBI fields, EPUB OPF fields, TOC labels/hrefs) and,
/// since fuzz-scanner-3, for scanner filename-stem title fallbacks
/// (`books.rs` / `parse.rs`). Never add a second copy of this rule.
pub fn clean_text_field(raw: &str, max: usize) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        None
    } else {
        Some(truncate_field(cleaned, max))
    }
}

/// Binary-decode soup detector for extracted text fields.
///
/// `clean_text_field` keeps printable fragments of binary bytes, so an
/// extracted title/author can still be replacement-char soup ("DH�n"
/// from a PalmDOC header read as the record title). Soup must never be
/// stored as a book title/author: callers fall back to the filename
/// (title) or drop the field (creators) when this returns true.
///
/// Garbage = any U+FFFD with >=30% replacement ratio, or any U+FFFD in a
/// short field (<=4 chars, where even one replacement char means the
/// decode failed wholesale). Long clean titles are never flagged, and
/// legitimately short titles without U+FFFD ("It", "Us") stay valid.
pub fn is_garbage_field(s: &str) -> bool {
    let n = s.chars().count();
    if n == 0 {
        return true;
    }
    let bad = s.chars().filter(|&c| c == '\u{FFFD}').count();
    if bad == 0 {
        return false;
    }
    bad * 10 >= n * 3 || n <= 4
}

/// Entity unescaper for XML text/attributes. Unknown entities are kept
/// literally (fail-open on display; output is sanitized downstream anyway).
pub fn unescape_xml(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    // Copy non-entity spans as slices: `&`/`;` are ASCII, so byte
    // offsets are char boundaries and multibyte text is preserved.
    // (Pushing bytes as chars would mangle non-ASCII whenever the
    // string also contains an entity.)
    let mut out = String::with_capacity(s.len());
    let mut start = 0usize;
    let mut i = 0usize;
    while i < s.len() {
        if s.as_bytes()[i] != b'&' {
            i += 1;
            continue;
        }
        let Some(semi) = s[i..].find(';') else {
            i += 1;
            continue;
        };
        out.push_str(&s[start..i]);
        let entity = &s[i + 1..i + semi];
        let decoded = match entity {
            "amp" => Some("&".to_string()),
            "lt" => Some("<".to_string()),
            "gt" => Some(">".to_string()),
            "quot" => Some("\"".to_string()),
            "apos" => Some("'".to_string()),
            _ if entity.starts_with('#') => parse_char_ref(entity),
            _ => None,
        };
        match decoded {
            Some(d) => out.push_str(&d),
            None => {
                out.push('&');
                out.push_str(entity);
                out.push(';');
            }
        }
        i += semi + 1;
        start = i;
    }
    out.push_str(&s[start..]);
    out
}

fn parse_char_ref(entity: &str) -> Option<String> {
    let digits = entity.strip_prefix('#')?;
    let code = if let Some(hex) = digits
        .strip_prefix('x')
        .or_else(|| digits.strip_prefix('X'))
    {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        digits.parse::<u32>().ok()?
    };
    if code == 0 || code > 0x10FFFF {
        return None;
    }
    char::from_u32(code).map(|c| c.to_string())
}

/// Descriptions arrive as untrusted HTML. Allowlist tags, no images
/// (remote tracking pixels), no style, safe link schemes only.
pub mod epub;
pub mod mobi;
pub mod text;
mod xml;

pub use epub::EpubHandler;
pub use mobi::MobiHandler;
pub use text::{ExtractedSection, TextChunk, chunk_sections, extract_epub_text};
pub use xml::clean_description;
pub(crate) use xml::{Deadline, check_xml_bytes};

#[cfg(test)]
mod epub_tests;
#[cfg(test)]
mod formats_test_support;
#[cfg(test)]
mod formats_tests;
#[cfg(test)]
mod fuzz_tests;
#[cfg(test)]
mod mobi_tests;
#[cfg(test)]
mod text_tests;

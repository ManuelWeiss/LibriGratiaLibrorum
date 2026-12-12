//! XML-side helpers for the EPUB parser.
use crate::FormatError;

use std::time::{Duration, Instant};

pub(crate) fn sanitize_description(raw: &str) -> String {
    use std::collections::{HashMap, HashSet};
    let tags: HashSet<&str> = [
        "p",
        "br",
        "em",
        "strong",
        "b",
        "i",
        "u",
        "ul",
        "ol",
        "li",
        "blockquote",
        "h1",
        "h2",
        "h3",
        "h4",
        "a",
        "code",
        "pre",
        "hr",
    ]
    .into_iter()
    .collect();
    let mut attrs: HashMap<&str, HashSet<&str>> = HashMap::new();
    attrs.insert("a", ["href", "title"].into_iter().collect());
    ammonia::Builder::default()
        .tags(tags)
        .tag_attributes(attrs)
        .url_schemes(["http", "https", "mailto"].into_iter().collect())
        .link_rel(Some("noopener noreferrer"))
        .clean(raw)
        .to_string()
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Deadline {
    end: Instant,
}

impl Deadline {
    pub(crate) fn new(secs: u64) -> Self {
        Self {
            end: Instant::now() + Duration::from_secs(secs.max(1)),
        }
    }

    pub(crate) fn check(&self) -> Result<(), FormatError> {
        if Instant::now() > self.end {
            Err(FormatError::Timeout)
        } else {
            Ok(())
        }
    }
}

/// Reject DTDs/entity declarations outright (XXE/entity-expansion), and
/// non-UTF-8 encodings we do not support. quick-xml itself never resolves
/// external entities; this is belt and braces at the byte level.
pub(crate) fn check_xml_bytes(bytes: &[u8]) -> Result<&[u8], FormatError> {
    fn contains(hay: &[u8], needle: &[u8]) -> bool {
        hay.len() >= needle.len() && hay.windows(needle.len()).any(|w| w == needle)
    }
    if contains(bytes, b"<!DOCTYPE") || contains(bytes, b"<!ENTITY") {
        return Err(FormatError::Malformed(
            "DTD/entity declarations are rejected".to_string(),
        ));
    }
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return Err(FormatError::Malformed(
            "UTF-16 encoded XML is not supported".to_string(),
        ));
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return Ok(&bytes[3..]);
    }
    Ok(bytes)
}

// ---------------------------------------------------------------------------
// EPUB
// ---------------------------------------------------------------------------

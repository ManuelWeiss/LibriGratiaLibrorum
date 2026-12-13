//! XML-side helpers for the EPUB parser.
use crate::{FormatError, clean_text_field, truncate_field};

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

/// Sanitize a description, then apply the plain-field blank rule:
/// control chars are dropped and markup whose text content is blank
/// (whitespace/control-only, or tags with no text) becomes `None`.
/// Public since fuzz-leftovers so the Calibre importer reuses the
/// single EPUB boundary (never a second copy of this rule).
pub fn clean_description(raw: &str, max: usize) -> Option<String> {
    let sanitized = sanitize_description(raw);
    let no_controls: String = sanitized.chars().filter(|c| !c.is_control()).collect();
    let mut text_only = String::new();
    let mut in_tag = false;
    for c in no_controls.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text_only.push(c),
            _ => {}
        }
    }
    clean_text_field(&text_only, max)?;
    Some(truncate_field(&no_controls, max))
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

    #[cfg(test)]
    pub(crate) fn expired() -> Self {
        Self {
            end: Instant::now()
                .checked_sub(Duration::from_secs(1))
                .unwrap_or_else(Instant::now),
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
    // XML 1.0 forbids U+0000 anywhere, so a NUL byte means an
    // unsupported encoding (e.g. UTF-16 without a BOM, which the
    // BOM checks below cannot see) rather than valid XML.
    if bytes.contains(&0) {
        return Err(FormatError::Malformed(
            "XML contains a NUL byte".to_string(),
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

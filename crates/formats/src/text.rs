//! Full-text extraction (Phase A): EPUB spine text + deterministic chunking.
//!
//! Format-neutral types (`ExtractedSection`, `TextChunk`) and the chunker
//! live here so both the scanner hook and the `libris index` backfill share
//! exactly one implementation. EPUB-only: MOBI/AZW3 are explicitly NOT
//! indexed (no stub, no error — callers skip non-EPUB files).

use crate::FormatError;
use crate::{Deadline, ParseLimits, check_xml_bytes, clean_text_field, unescape_xml};
use quick_xml::{Reader, events::Event};
use std::io::{Read, Seek};

/// One spine document's extracted plain text, already tag-stripped with
/// paragraph/heading boundaries preserved as newlines.
#[derive(Debug, Clone)]
pub struct ExtractedSection {
    pub chapter_title: Option<String>,
    pub location: String,
    pub text: String,
}

/// One indexable chunk: a deterministic window over [`ExtractedSection`]
/// text, carrying its section's chapter/location.
#[derive(Debug, Clone)]
pub struct TextChunk {
    pub chapter_title: Option<String>,
    pub location: String,
    pub chunk_index: i64,
    pub content: String,
}

pub(crate) const CHUNK_TARGET_CHARS: usize = 1500;
pub(crate) const CHUNK_OVERLAP_CHARS: usize = 200;

/// Strip XHTML/XML markup, keeping paragraph/heading boundaries as `\n`.
/// Reuses the package guards: `check_xml_bytes` (DTD/entity rejection),
/// `max_xml_depth`, and the per-file deadline. Returns plain text with one
/// heading candidate exposed via `first_heading`.
pub(crate) fn xhtml_to_text(
    bytes: &[u8],
    limits: &ParseLimits,
    deadline: &Deadline,
) -> Result<(String, Option<String>), FormatError> {
    let xml = check_xml_bytes(bytes)?;
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut first_heading: Option<String> = None;
    let mut heading_buf: Option<String> = None;
    let mut depth: u32 = 0;
    let mut events: u64 = 0;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                depth = depth.saturating_add(1);
                if depth > limits.max_xml_depth {
                    return Err(FormatError::LimitExceeded("xml depth"));
                }
                let name = super::epub::local(e.name().into_inner());
                if is_boundary(name) && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if is_heading(name) && heading_buf.is_none() {
                    heading_buf = Some(String::new());
                }
            }
            Ok(Event::Empty(ref e)) => {
                let name = super::epub::local(e.name().into_inner());
                if matches!(name, "br" | "hr") && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
            }
            Ok(Event::Text(ref e)) => {
                let s = e.xml10_content();
                let d = unescape_xml(&s);
                if let Some(h) = heading_buf.as_mut() {
                    h.push_str(d.trim());
                } else {
                    out.push_str(&d);
                }
            }
            Ok(Event::CData(ref e)) => {
                let s: &str = e;
                let d = unescape_xml(s);
                if let Some(h) = heading_buf.as_mut() {
                    h.push_str(d.trim());
                } else {
                    out.push_str(&d);
                }
            }
            Ok(Event::End(ref e)) => {
                depth = depth.saturating_sub(1);
                let name = super::epub::local(e.name().into_inner());
                if is_boundary(name) && !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                if is_heading(name)
                    && let Some(h) = heading_buf.take()
                {
                    let t = h.split_whitespace().collect::<Vec<_>>().join(" ");
                    if first_heading.is_none()
                        && clean_text_field(&t, limits.max_field_len).is_some()
                    {
                        first_heading = Some(t);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(crate::malformed(format!("spine doc: {e}"))),
            _ => {}
        }
        buf.clear();
        events += 1;
        if events.is_multiple_of(512) {
            deadline.check()?;
        }
    }
    Ok((out.trim().to_string(), first_heading))
}

fn is_boundary(name: &str) -> bool {
    matches!(
        name,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "div"
            | "li"
            | "blockquote"
            | "section"
            | "article"
            | "tr"
            | "pre"
    )
}

fn is_heading(name: &str) -> bool {
    matches!(name, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// Deterministically chunk extracted sections: ~1500-char windows with
/// ~13% (200-char) overlap, preferring paragraph/sentence boundaries.
/// Same input always yields the same chunks (`chunk_index` stable).
pub fn chunk_sections(sections: &[ExtractedSection]) -> Vec<TextChunk> {
    let mut out = Vec::new();
    for s in sections {
        let text = s.text.trim();
        if text.is_empty() {
            continue;
        }
        let chars: Vec<char> = text.chars().collect();
        let n = chars.len();
        let mut start = 0usize;
        let mut idx: i64 = 0;
        while start < n {
            let mut end = (start + CHUNK_TARGET_CHARS).min(n);
            if end < n {
                end = prefer_break(&chars, start, end);
            }
            let content: String = chars[start..end].iter().collect();
            let content = content.trim().to_string();
            if !content.is_empty() {
                out.push(TextChunk {
                    chapter_title: s.chapter_title.clone(),
                    location: s.location.clone(),
                    chunk_index: idx,
                    content,
                });
                idx += 1;
            }
            if end >= n {
                break;
            }
            start = end.saturating_sub(CHUNK_OVERLAP_CHARS);
            if start <= (end - CHUNK_OVERLAP_CHARS) {
                start = end;
            }
        }
    }
    out
}

/// Prefer a paragraph (`\n`) then sentence (`. `, `! `, `? `) break after
/// the minimum window; fall back to the hard `end` cut.
fn prefer_break(chars: &[char], start: usize, end: usize) -> usize {
    let min = start + 1200;
    for i in (min..end).rev() {
        if chars[i] == '\n' {
            return i + 1;
        }
    }
    for i in (min..end.saturating_sub(1)).rev() {
        if matches!(chars[i], '.' | '!' | '?') && chars[i + 1] == ' ' {
            return i + 2;
        }
    }
    end
}

/// Streaming EPUB text extraction: walk the spine in reading order,
/// tag-strip each document. Bounded by `ParseLimits`: per-entry caps
/// (`max_xml_bytes`) plus `max_extracted_text_bytes` on total text kept.
/// EPUB only; MOBI/AZW3 are skipped by callers, not here.
pub fn extract_epub_text<R: Read + Seek>(
    src: &mut R,
    limits: &ParseLimits,
) -> Result<Vec<ExtractedSection>, FormatError> {
    let mut pkg = super::epub::package::read_package(src, limits)?;
    let docs = pkg.spine_docs();
    let mut sections = Vec::new();
    let mut total: u64 = 0;
    for (path, href) in docs {
        let bytes = pkg.read_named_pub(&path, limits.max_xml_bytes)?;
        let (text, heading) = xhtml_to_text(&bytes, limits, &pkg.deadline_pub())?;
        if text.trim().is_empty() {
            continue;
        }
        total = total.saturating_add(text.len() as u64);
        if total > limits.max_extracted_text_bytes {
            return Err(FormatError::LimitExceeded("extracted text size"));
        }
        let chapter_title = pkg
            .toc_label_for(&path)
            .or_else(|| heading.filter(|h| !h.trim().is_empty()));
        sections.push(ExtractedSection {
            chapter_title,
            location: href,
            text,
        });
    }
    Ok(sections)
}

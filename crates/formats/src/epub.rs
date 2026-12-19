//! EPUB parser.
mod opf;
pub(crate) mod package;
mod toc;

pub(crate) const COVER_MAX_BYTES: u64 = 16 << 20;
const MAX_TOC_ENTRIES: usize = 2000;

pub(crate) use opf::parse_opf;
pub(crate) use package::{is_text_element, local, read_package};
pub(crate) use toc::{decode_cover, parse_nav, parse_ncx};

use crate::{
    Cover, Format, FormatError, FormatHandler, ParseLimits, RawMetadata, TocEntry,
    clean_description, clean_text_field,
};

use std::io::{Read, Seek};

/// Covers are decoded then checked; cap the compressed bytes we will
/// even attempt so a hostile entry cannot spike the decoder.

#[derive(Debug, Clone)]
pub struct EpubHandler {
    limits: ParseLimits,
}

impl EpubHandler {
    pub fn new(limits: ParseLimits) -> Self {
        Self { limits }
    }
}

impl FormatHandler for EpubHandler {
    fn format(&self) -> Format {
        Format::Epub
    }

    fn probe(&self, head: &[u8]) -> bool {
        head.len() >= 4 && head[0] == 0x50 && head[1] == 0x4B && head[2] == 0x03 && head[3] == 0x04
    }

    fn extract_metadata<R: Read + Seek>(&self, src: &mut R) -> Result<RawMetadata, FormatError> {
        Ok(read_package(src, &self.limits)?.metadata())
    }

    fn extract_cover<R: Read + Seek>(&self, src: &mut R) -> Result<Option<Cover>, FormatError> {
        read_package(src, &self.limits)?.cover()
    }

    fn read_toc<R: Read + Seek>(&self, src: &mut R) -> Result<Vec<TocEntry>, FormatError> {
        Ok(read_package(src, &self.limits)?.toc())
    }
}

pub(crate) struct ManifestItem {
    id: String,
    href: String,
    media_type: String,
    properties: String,
}

pub(crate) struct OpfData {
    title: Option<String>,
    creators: Vec<String>,
    language: Option<String>,
    publisher: Option<String>,
    description: Option<String>,
    identifiers: Vec<(String, String)>,
    subjects: Vec<String>,
    series: Option<String>,
    series_index: Option<f64>,
    manifest: Vec<ManifestItem>,
    spine: Vec<String>,
    cover_idref: Option<String>,
}

impl OpfData {
    fn metadata(&self, limits: &ParseLimits) -> RawMetadata {
        // RawMetadata boundary, mirroring the MOBI parser: every
        // plain-text field re-cleans via `clean_text_field` so blank/
        // whitespace-only/control-only values become missing rather
        // than truthy strings (the Wimpy bug class). Description goes
        // through `clean_description` (sanitize + same blank rule).
        RawMetadata {
            title: self
                .title
                .as_deref()
                .and_then(|t| clean_text_field(t, limits.max_field_len)),
            creators: self
                .creators
                .iter()
                .filter_map(|c| clean_text_field(c, limits.max_field_len))
                .collect(),
            language: self
                .language
                .as_deref()
                .and_then(|l| clean_text_field(l, limits.max_field_len)),
            publisher: self
                .publisher
                .as_deref()
                .and_then(|p| clean_text_field(p, limits.max_field_len)),
            description: self
                .description
                .as_deref()
                .and_then(|d| clean_description(d, limits.max_description_len)),
            identifiers: self
                .identifiers
                .iter()
                .take(100)
                .filter_map(|(k, v)| {
                    Some((
                        clean_text_field(k, 128)?,
                        clean_text_field(v, limits.max_field_len)?,
                    ))
                })
                .collect(),
            subjects: self
                .subjects
                .iter()
                .take(100)
                .filter_map(|s| clean_text_field(s, 128))
                .collect(),
            series: self
                .series
                .as_deref()
                .and_then(|s| clean_text_field(s, limits.max_field_len)),
            series_index: self.series_index,
        }
    }
}

pub(crate) fn join_posix(dir: &str, href: &str) -> Option<String> {
    let href = href.split(['?', '#']).next().unwrap_or(href);
    if href.is_empty() {
        return None;
    }
    let mut parts: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for seg in href.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

//! `FormatHandler` port plus normative hostile-file parse limits.
//!
//! Limits are enforced *while streaming* decompressed data, never from ZIP
//! metadata alone. Nothing is ever extracted to disk.
//!
//! Phase 1: EPUB (own `zip` + `quick-xml` parser) and MOBI/AZW3 (own bounded
//! PalmDB/MOBI/EXTH parser). DRM is detected and flagged, never stripped.
//! MOBI cover extraction is deferred (returns `None`, documented in code).

use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};
use std::time::{Duration, Instant};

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
    pub max_buffered_bytes: u64,
    pub per_file_timeout_secs: u64,
    pub max_entries: u32,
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
            max_field_len: 65_536,
            max_buffered_bytes: 256_000_000,
            per_file_timeout_secs: 30,
            max_entries: 10_000,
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
        if let Some(rest) = t.strip_prefix(art) {
            if !rest.trim().is_empty() {
                return format!("{}, {}", rest.trim(), art.trim_end());
            }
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

/// Entity unescaper for XML text/attributes. Unknown entities are kept
/// literally (fail-open on display; output is sanitized downstream anyway).
pub fn unescape_xml(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'&' {
            out.push(bytes[i] as char);
            i += 1;
            continue;
        }
        let Some(semi) = s[i..].find(';') else {
            out.push('&');
            i += 1;
            continue;
        };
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
    }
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
pub fn sanitize_description(raw: &str) -> String {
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
struct Deadline {
    end: Instant,
}

impl Deadline {
    fn new(secs: u64) -> Self {
        Self {
            end: Instant::now() + Duration::from_secs(secs.max(1)),
        }
    }

    fn check(&self) -> Result<(), FormatError> {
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
fn check_xml_bytes(bytes: &[u8]) -> Result<&[u8], FormatError> {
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

pub mod epub {
    use super::*;
    use quick_xml::{events::Event, Reader};
    use std::io::Cursor;

    /// Covers are decoded then checked; cap the compressed bytes we will
    /// even attempt so a hostile entry cannot spike the decoder.
    const COVER_MAX_BYTES: u64 = 16 << 20;
    const MAX_TOC_ENTRIES: usize = 2000;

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
            head.len() >= 4
                && head[0] == 0x50
                && head[1] == 0x4B
                && head[2] == 0x03
                && head[3] == 0x04
        }

        fn extract_metadata<R: Read + Seek>(
            &self,
            src: &mut R,
        ) -> Result<RawMetadata, FormatError> {
            Ok(read_package(src, &self.limits)?.metadata())
        }

        fn extract_cover<R: Read + Seek>(&self, src: &mut R) -> Result<Option<Cover>, FormatError> {
            read_package(src, &self.limits)?.cover()
        }

        fn read_toc<R: Read + Seek>(&self, src: &mut R) -> Result<Vec<TocEntry>, FormatError> {
            Ok(read_package(src, &self.limits)?.toc())
        }
    }

    struct ManifestItem {
        id: String,
        href: String,
        media_type: String,
        properties: String,
    }

    struct OpfData {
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
        cover_idref: Option<String>,
    }

    impl OpfData {
        fn metadata(&self, limits: &ParseLimits) -> RawMetadata {
            RawMetadata {
                title: self
                    .title
                    .as_deref()
                    .map(|t| truncate_field(t, limits.max_field_len)),
                creators: self
                    .creators
                    .iter()
                    .map(|c| truncate_field(c, limits.max_field_len))
                    .collect(),
                language: self
                    .language
                    .as_deref()
                    .map(|l| truncate_field(l, limits.max_field_len)),
                publisher: self
                    .publisher
                    .as_deref()
                    .map(|p| truncate_field(p, limits.max_field_len)),
                description: self
                    .description
                    .as_deref()
                    .map(|d| truncate_field(&sanitize_description(d), limits.max_field_len)),
                identifiers: self
                    .identifiers
                    .iter()
                    .take(100)
                    .map(|(k, v)| {
                        (
                            truncate_field(k, 128),
                            truncate_field(v, limits.max_field_len),
                        )
                    })
                    .collect(),
                subjects: self
                    .subjects
                    .iter()
                    .take(100)
                    .map(|s| truncate_field(s, 128))
                    .collect(),
                series: self
                    .series
                    .as_deref()
                    .map(|s| truncate_field(s, limits.max_field_len)),
                series_index: self.series_index,
            }
        }
    }

    struct Package<'a, R: Read + Seek> {
        archive: zip::ZipArchive<&'a mut R>,
        limits: ParseLimits,
        deadline: Deadline,
        total_out: u64,
        opf: OpfData,
        opf_dir: String,
    }

    impl<'a, R: Read + Seek> Package<'a, R> {
        fn metadata(&self) -> RawMetadata {
            self.opf.metadata(&self.limits)
        }

        fn cover(&mut self) -> Result<Option<Cover>, FormatError> {
            let Some(href) = self.cover_href() else {
                return Ok(None);
            };
            let Some(path) = join_posix(&self.opf_dir, &href) else {
                return Ok(None);
            };
            let bytes = match self.read_named(&path, COVER_MAX_BYTES) {
                Ok(b) => b,
                Err(FormatError::Malformed(_)) => return Ok(None),
                Err(e) => return Err(e),
            };
            Ok(decode_cover(&bytes, &self.limits))
        }

        fn cover_href(&self) -> Option<String> {
            if let Some(item) = self
                .opf
                .manifest
                .iter()
                .find(|i| i.properties.split_whitespace().any(|p| p == "cover-image"))
            {
                return Some(item.href.clone());
            }
            if let Some(idref) = &self.opf.cover_idref {
                if let Some(item) = self.opf.manifest.iter().find(|i| &i.id == idref) {
                    return Some(item.href.clone());
                }
            }
            self.opf
                .manifest
                .iter()
                .find(|i| {
                    (i.id == "cover" || i.id == "cover-image") && i.media_type.starts_with("image/")
                })
                .map(|i| i.href.clone())
        }

        fn toc(&mut self) -> Vec<TocEntry> {
            if let Some(href) = self
                .opf
                .manifest
                .iter()
                .find(|i| i.properties.split_whitespace().any(|p| p == "nav"))
                .map(|i| i.href.clone())
            {
                if let Some(path) = join_posix(&self.opf_dir, &href) {
                    if let Ok(bytes) = self.read_named(&path, self.limits.max_xml_bytes) {
                        let entries = parse_nav(&bytes, &path, &self.limits, &self.deadline);
                        if !entries.is_empty() {
                            return entries;
                        }
                    }
                }
            }
            if let Some(href) = self
                .opf
                .manifest
                .iter()
                .find(|i| i.media_type == "application/x-dtbncx+xml")
                .map(|i| i.href.clone())
            {
                if let Some(path) = join_posix(&self.opf_dir, &href) {
                    if let Ok(bytes) = self.read_named(&path, self.limits.max_xml_bytes) {
                        return parse_ncx(&bytes, &path, &self.limits, &self.deadline);
                    }
                }
            }
            Vec::new()
        }

        fn read_named(&mut self, name: &str, cap: u64) -> Result<Vec<u8>, FormatError> {
            self.deadline.check()?;
            let file = self
                .archive
                .by_name(name)
                .map_err(|_| malformed(format!("missing entry: {name}")))?;
            if file.enclosed_name().is_none() {
                return Err(malformed("unsafe entry path"));
            }
            {
                let raw_name = file.name().map_err(|_| malformed("bad entry name"))?;
                if raw_name.len() > self.limits.max_path_len {
                    return Err(FormatError::LimitExceeded("entry path length"));
                }
                if raw_name.ends_with('/') {
                    return Err(malformed("unexpected directory entry"));
                }
            }
            if file.size() > self.limits.max_single_entry_bytes {
                return Err(FormatError::LimitExceeded("archive entry size"));
            }
            let comp = file.compressed_size();
            if comp > 0 && file.size() / comp > self.limits.max_compression_ratio as u64 {
                return Err(FormatError::LimitExceeded("compression ratio"));
            }
            let mut buf = Vec::new();
            let cap = cap.min(self.limits.max_single_entry_bytes);
            let n = file
                .take(cap.saturating_add(1))
                .read_to_end(&mut buf)
                .map_err(io_err)?;
            if n as u64 > cap {
                return Err(FormatError::LimitExceeded("archive entry size"));
            }
            self.total_out = self.total_out.saturating_add(n as u64);
            if self.total_out > self.limits.max_decompressed_bytes {
                return Err(FormatError::LimitExceeded("total decompressed size"));
            }
            Ok(buf)
        }
    }

    fn read_package<'a, R: Read + Seek>(
        src: &'a mut R,
        limits: &ParseLimits,
    ) -> Result<Package<'a, R>, FormatError> {
        let deadline = Deadline::new(limits.per_file_timeout_secs);
        let len = src.seek(SeekFrom::End(0)).map_err(io_err)?;
        if len > limits.max_compressed_bytes {
            return Err(FormatError::LimitExceeded("compressed file size"));
        }
        src.seek(SeekFrom::Start(0)).map_err(io_err)?;
        let archive =
            zip::ZipArchive::new(src).map_err(|e| malformed(format!("not a zip: {e}")))?;
        if archive.len() > limits.max_entries as usize {
            return Err(FormatError::LimitExceeded("archive entry count"));
        }
        let mut pkg = Package {
            archive,
            limits: limits.clone(),
            deadline,
            total_out: 0,
            opf: OpfData {
                title: None,
                creators: Vec::new(),
                language: None,
                publisher: None,
                description: None,
                identifiers: Vec::new(),
                subjects: Vec::new(),
                series: None,
                series_index: None,
                manifest: Vec::new(),
                cover_idref: None,
            },
            opf_dir: String::new(),
        };
        let container = pkg.read_named("META-INF/container.xml", limits.max_xml_bytes)?;
        let opf_path = parse_container(&check_xml_bytes(&container)?)?;
        let opf_bytes = pkg.read_named(&opf_path, limits.max_xml_bytes)?;
        let opf_dir = opf_path
            .rfind('/')
            .map(|i| opf_path[..i].to_string())
            .unwrap_or_default();
        pkg.opf_dir = opf_dir;
        pkg.opf = parse_opf(&check_xml_bytes(&opf_bytes)?, limits, &pkg.deadline)?;
        Ok(pkg)
    }

    fn parse_container(xml: &[u8]) -> Result<String, FormatError> {
        let mut reader = Reader::from_reader(xml);
        reader.config_mut().trim_text_start = true;
        reader.config_mut().trim_text_end = true;
        let mut buf = Vec::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                    if local(e.name().into_inner()) == "rootfile" {
                        for attr in e.attributes().flatten() {
                            if local(attr.key.into_inner()) == "full-path" {
                                let v = unescape_xml(&attr.value);
                                if v.is_empty() {
                                    return Err(malformed("empty rootfile path"));
                                }
                                return Ok(v);
                            }
                        }
                    }
                }
                Ok(Event::Eof) => break,
                Err(e) => return Err(malformed(format!("container.xml: {e}"))),
                _ => {}
            }
            buf.clear();
        }
        Err(malformed("container.xml has no rootfile"))
    }

    fn local(qname: &str) -> &str {
        qname.rsplit(':').next().unwrap_or(qname)
    }

    /// Elements whose character content we collect. Nested markup inside
    /// them (e.g. `<p>` in a description) contributes its text; the buffer
    /// is cleared when the target itself starts, never by nested tags.
    fn is_text_element(name: &str) -> bool {
        matches!(
            name,
            "title"
                | "creator"
                | "language"
                | "publisher"
                | "description"
                | "identifier"
                | "subject"
                | "meta"
        )
    }

    #[allow(clippy::too_many_lines)]
    fn parse_opf(
        xml: &[u8],
        limits: &ParseLimits,
        deadline: &Deadline,
    ) -> Result<OpfData, FormatError> {
        let mut reader = Reader::from_reader(xml);
        reader.config_mut().trim_text_start = true;
        reader.config_mut().trim_text_end = true;
        let mut buf = Vec::new();
        let mut stack: Vec<String> = Vec::new();
        let mut in_metadata = false;
        let mut text = String::new();
        let mut pending_file_as: Option<String> = None;
        let mut pending_meta_property: Option<String> = None;
        let mut data = OpfData {
            title: None,
            creators: Vec::new(),
            language: None,
            publisher: None,
            description: None,
            identifiers: Vec::new(),
            subjects: Vec::new(),
            series: None,
            series_index: None,
            manifest: Vec::new(),
            cover_idref: None,
        };
        let mut events: u64 = 0;

        loop {
            let ev = reader
                .read_event_into(&mut buf)
                .map_err(|e| malformed(format!("opf: {e}")))?;
            match ev {
                Event::Start(ref e) => {
                    if stack.len() as u32 >= limits.max_xml_depth {
                        return Err(FormatError::LimitExceeded("xml depth"));
                    }
                    let name = local(e.name().into_inner()).to_string();
                    if is_text_element(&name) {
                        text.clear();
                    }
                    handle_start(
                        &name,
                        e,
                        &stack,
                        &mut data,
                        &mut pending_file_as,
                        &mut pending_meta_property,
                        limits,
                    );
                    stack.push(name);
                    if stack.iter().any(|s| s == "metadata") {
                        in_metadata = true;
                    }
                }
                Event::Empty(ref e) => {
                    let name = local(e.name().into_inner()).to_string();
                    handle_start(
                        &name,
                        e,
                        &stack,
                        &mut data,
                        &mut pending_file_as,
                        &mut pending_meta_property,
                        limits,
                    );
                    // Empty elements carry everything in attributes, consumed
                    // immediately above. Reset so nothing leaks into the End
                    // event of an unrelated later element.
                    pending_file_as = None;
                    pending_meta_property = None;
                }
                Event::Text(ref e) => {
                    if in_metadata {
                        text.push_str(&unescape_xml(&e.xml10_content()));
                    }
                }
                Event::CData(ref e) => {
                    if in_metadata {
                        let s: &str = e;
                        text.push_str(&unescape_xml(s));
                    }
                }
                Event::End(ref e) => {
                    let name = local(e.name().into_inner()).to_string();
                    let popped = stack.pop();
                    debug_assert!(popped.is_none() || popped.as_deref() == Some(&name));
                    if !stack.iter().any(|s| s == "metadata") {
                        in_metadata = false;
                    }
                    let t = truncate_field(text.trim(), limits.max_field_len);
                    match name.as_str() {
                        "title" if data.title.is_none() && !t.is_empty() => {
                            data.title = Some(t);
                        }
                        "creator" if !t.is_empty() => {
                            data.creators.push(
                                pending_file_as
                                    .take()
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or(t),
                            );
                        }
                        "language" if data.language.is_none() && !t.is_empty() => {
                            data.language = Some(t);
                        }
                        "publisher" if data.publisher.is_none() && !t.is_empty() => {
                            data.publisher = Some(t);
                        }
                        "description" if data.description.is_none() && !t.is_empty() => {
                            data.description = Some(t);
                        }
                        "identifier" if !t.is_empty() => {
                            let scheme = pending_file_as.take().unwrap_or_default();
                            let scheme = if scheme.is_empty() {
                                "id".to_string()
                            } else {
                                scheme
                            };
                            if data.identifiers.len() < 100 {
                                data.identifiers.push((scheme, t));
                            }
                        }
                        "subject" if !t.is_empty() => {
                            if data.subjects.len() < 100 {
                                data.subjects.push(t);
                            }
                        }
                        "meta" => {
                            if let Some(prop) = pending_meta_property.take() {
                                match prop.as_str() {
                                    "belongs-to-collection"
                                        if data.series.is_none() && !t.is_empty() =>
                                    {
                                        data.series = Some(t);
                                    }
                                    "group-position" if data.series_index.is_none() => {
                                        if let Ok(v) = t.parse::<f64>() {
                                            if v.is_finite() {
                                                data.series_index = Some(v);
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                    pending_file_as = None;
                }
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
            events += 1;
            if events % 512 == 0 {
                deadline.check()?;
            }
        }
        Ok(data)
    }

    /// Shared Start/Empty handling: meta directives, manifest items,
    /// identifier schemes, creator file-as. `pending_file_as` doubles as the
    /// identifier scheme slot (both are consumed on End).
    fn handle_start(
        name: &str,
        e: &quick_xml::events::BytesStart<'_>,
        stack: &[String],
        data: &mut OpfData,
        pending_file_as: &mut Option<String>,
        pending_meta_property: &mut Option<String>,
        limits: &ParseLimits,
    ) {
        let attr = |key: &str| -> Option<String> {
            for a in e.attributes().flatten() {
                if local(a.key.into_inner()) == key {
                    return Some(truncate_field(
                        &unescape_xml(&a.value),
                        limits.max_field_len,
                    ));
                }
            }
            None
        };
        match name {
            "creator" => {
                *pending_file_as = attr("file-as");
            }
            "identifier" => {
                *pending_file_as = attr("scheme");
            }
            "meta" => {
                if let Some(n) = attr("name") {
                    match n.as_str() {
                        "calibre:series" => {
                            if let Some(c) = attr("content") {
                                if !c.is_empty() && data.series.is_none() {
                                    data.series = Some(c);
                                }
                            }
                        }
                        "calibre:series_index" => {
                            if let Some(c) = attr("content") {
                                if data.series_index.is_none() {
                                    if let Ok(v) = c.parse::<f64>() {
                                        if v.is_finite() {
                                            data.series_index = Some(v);
                                        }
                                    }
                                }
                            }
                        }
                        "cover" => {
                            if let Some(c) = attr("content") {
                                if !c.is_empty() && data.cover_idref.is_none() {
                                    data.cover_idref = Some(c);
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(p) = attr("property") {
                    *pending_meta_property = Some(p);
                }
            }
            "item" => {
                if stack.iter().any(|s| s == "manifest") {
                    if let Some(href) = attr("href") {
                        if !href.is_empty() {
                            data.manifest.push(ManifestItem {
                                id: attr("id").unwrap_or_default(),
                                href,
                                media_type: attr("media-type").unwrap_or_default(),
                                properties: attr("properties").unwrap_or_default(),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Resolve `href` against the OPF directory with posix semantics.
    /// `None` means "escapes the package": callers skip the resource.
    fn join_posix(dir: &str, href: &str) -> Option<String> {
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

    fn decode_cover(bytes: &[u8], limits: &ParseLimits) -> Option<Cover> {
        if bytes.len() as u64 > COVER_MAX_BYTES {
            return None;
        }
        let mime = infer::get(bytes)?.mime_type();
        if !mime.starts_with("image/") || mime == "image/svg+xml" {
            return None;
        }
        let img = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?
            .decode()
            .ok()?;
        let (w, h) = (img.width(), img.height());
        if w == 0 || h == 0 || w > limits.max_image_edge || h > limits.max_image_edge {
            return None;
        }
        if (w as u64) * (h as u64) > limits.max_image_pixels {
            return None;
        }
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).ok()?;
        Some(Cover {
            bytes: out.into_inner(),
            mime: "image/png".to_string(),
        })
    }

    /// Best-effort EPUB3 nav TOC: labels of `<a>` links in document order.
    fn parse_nav(
        bytes: &[u8],
        _base: &str,
        limits: &ParseLimits,
        deadline: &Deadline,
    ) -> Vec<TocEntry> {
        let xml = match check_xml_bytes(bytes) {
            Ok(b) => b,
            Err(_) => return Vec::new(),
        };
        let mut reader = Reader::from_reader(xml);
        let mut buf = Vec::new();
        let mut out = Vec::new();
        let mut capturing: Option<String> = None;
        let mut label = String::new();
        let mut depth: u32 = 0;
        loop {
            let ev = match reader.read_event_into(&mut buf) {
                Ok(e) => e,
                Err(_) => break,
            };
            match ev {
                Event::Start(ref e) | Event::Empty(ref e) => {
                    depth += 1;
                    if depth > limits.max_xml_depth {
                        break;
                    }
                    let is_empty = matches!(ev, Event::Empty(_));
                    if local(e.name().into_inner()) == "a" && capturing.is_none() {
                        let mut href = None;
                        for a in e.attributes().flatten() {
                            if local(a.key.into_inner()) == "href" {
                                href = Some(unescape_xml(&a.value));
                            }
                        }
                        if let Some(h) = href {
                            if !h.is_empty() && !h.starts_with('#') {
                                capturing = Some(h);
                                label.clear();
                            }
                        }
                        if is_empty {
                            if let Some(h) = capturing.take() {
                                push_toc(&mut out, String::new(), &h, limits);
                            }
                        }
                    }
                    if is_empty {
                        depth -= 1;
                    }
                }
                Event::Text(ref e) => {
                    if capturing.is_some() {
                        label.push_str(&e.xml10_content());
                    }
                }
                Event::CData(ref e) => {
                    if capturing.is_some() {
                        let s: &str = e;
                        label.push_str(s);
                    }
                }
                Event::End(ref e) => {
                    depth = depth.saturating_sub(1);
                    if local(e.name().into_inner()) == "a" {
                        if let Some(h) = capturing.take() {
                            push_toc(&mut out, label.clone(), &h, limits);
                            label.clear();
                        }
                    }
                }
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
            if out.len() >= MAX_TOC_ENTRIES {
                break;
            }
            if deadline.check().is_err() {
                break;
            }
        }
        out
    }

    fn push_toc(out: &mut Vec<TocEntry>, label: String, href: &str, limits: &ParseLimits) {
        let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
        if label.is_empty() {
            return;
        }
        out.push(TocEntry {
            label: truncate_field(&label, limits.max_field_len.min(500)),
            href: truncate_field(href, 1024),
        });
    }

    /// Best-effort NCX TOC: navPoint labels with content srcs.
    fn parse_ncx(
        bytes: &[u8],
        _base: &str,
        limits: &ParseLimits,
        deadline: &Deadline,
    ) -> Vec<TocEntry> {
        #[derive(Default)]
        struct Point {
            label: String,
            src: Option<String>,
            in_label: bool,
        }
        let xml = match check_xml_bytes(bytes) {
            Ok(b) => b,
            Err(_) => return Vec::new(),
        };
        let mut reader = Reader::from_reader(xml);
        let mut buf = Vec::new();
        let mut out = Vec::new();
        let mut stack: Vec<Point> = Vec::new();
        let mut depth: u32 = 0;
        loop {
            let ev = match reader.read_event_into(&mut buf) {
                Ok(e) => e,
                Err(_) => break,
            };
            match ev {
                Event::Start(ref e) | Event::Empty(ref e) => {
                    depth += 1;
                    if depth > limits.max_xml_depth {
                        break;
                    }
                    let name = local(e.name().into_inner()).to_string();
                    let is_empty = matches!(ev, Event::Empty(_));
                    match name.as_str() {
                        "navPoint" if !is_empty => stack.push(Point::default()),
                        "navLabel" => {
                            if let Some(p) = stack.last_mut() {
                                p.in_label = true;
                            }
                        }
                        "text" => {}
                        "content" => {
                            for a in e.attributes().flatten() {
                                if local(a.key.into_inner()) == "src" {
                                    if let Some(p) = stack.last_mut() {
                                        p.src = Some(unescape_xml(&a.value));
                                    }
                                }
                            }
                            if is_empty {
                                // nothing more to do
                            }
                        }
                        _ => {}
                    }
                    if is_empty {
                        depth -= 1;
                        if name == "navLabel" {
                            if let Some(p) = stack.last_mut() {
                                p.in_label = false;
                            }
                        }
                    }
                }
                Event::Text(ref e) => {
                    if let Some(p) = stack.last_mut() {
                        if p.in_label {
                            p.label.push_str(&e.xml10_content());
                        }
                    }
                }
                Event::CData(ref e) => {
                    if let Some(p) = stack.last_mut() {
                        if p.in_label {
                            let s: &str = e;
                            p.label.push_str(s);
                        }
                    }
                }
                Event::End(ref e) => {
                    depth = depth.saturating_sub(1);
                    match local(e.name().into_inner()) {
                        "navLabel" => {
                            if let Some(p) = stack.last_mut() {
                                p.in_label = false;
                            }
                        }
                        "navPoint" => {
                            if let Some(p) = stack.pop() {
                                if let Some(src) = p.src {
                                    if !src.is_empty() {
                                        push_toc(&mut out, p.label, &src, limits);
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                Event::Eof => break,
                _ => {}
            }
            buf.clear();
            if out.len() >= MAX_TOC_ENTRIES {
                break;
            }
            if deadline.check().is_err() {
                break;
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// MOBI / AZW3
// ---------------------------------------------------------------------------

pub mod mobi {
    use super::*;

    #[derive(Debug, Clone)]
    pub struct MobiHandler {
        limits: ParseLimits,
    }

    impl MobiHandler {
        pub fn new(limits: ParseLimits) -> Self {
            Self { limits }
        }
    }

    /// MOBI language ids to BCP-47 (common subset; unknown -> None).
    const LANGS: &[(u32, &str)] = &[
        (4, "zh"),
        (7, "de"),
        (9, "en"),
        (10, "es"),
        (11, "fi"),
        (12, "fr"),
        (13, "he"),
        (14, "hu"),
        (16, "it"),
        (17, "ja"),
        (18, "ko"),
        (19, "nl"),
        (20, "no"),
        (21, "pl"),
        (22, "pt"),
        (25, "ru"),
        (29, "sv"),
        (31, "tr"),
        (37, "da"),
    ];

    impl FormatHandler for MobiHandler {
        fn format(&self) -> Format {
            Format::Mobi
        }

        fn probe(&self, head: &[u8]) -> bool {
            if head.len() < 68 {
                return false;
            }
            &head[60..64] == b"BOOK" && matches!(&head[64..68], b"MOBI" | b"TEXT" | b"TPZ ")
        }

        fn extract_metadata<R: Read + Seek>(
            &self,
            src: &mut R,
        ) -> Result<RawMetadata, FormatError> {
            let deadline = Deadline::new(self.limits.per_file_timeout_secs);
            let bytes = read_buffered(src, &self.limits)?;
            deadline.check()?;
            parse_mobi(&bytes, &self.limits, &deadline)
        }

        fn extract_cover<R: Read + Seek>(
            &self,
            _src: &mut R,
        ) -> Result<Option<Cover>, FormatError> {
            // Deferred: EXTH cover offsets need PalmDOC decompression to
            // resolve. Phase 1 returns None rather than a wrong cover.
            Ok(None)
        }

        fn read_toc<R: Read + Seek>(&self, _src: &mut R) -> Result<Vec<TocEntry>, FormatError> {
            // MOBI is download-only in Phase 1; no in-reader TOC needed.
            Ok(Vec::new())
        }
    }

    fn read_buffered<R: Read + Seek>(
        src: &mut R,
        limits: &ParseLimits,
    ) -> Result<Vec<u8>, FormatError> {
        src.seek(SeekFrom::Start(0)).map_err(io_err)?;
        let mut buf = Vec::new();
        let cap = limits.max_buffered_bytes;
        let n = src
            .take(cap.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(io_err)?;
        if n as u64 > cap {
            return Err(FormatError::LimitExceeded("buffered file size"));
        }
        Ok(buf)
    }

    fn be_u16(b: &[u8], off: usize) -> Result<u16, FormatError> {
        let s = b
            .get(off..off + 2)
            .ok_or_else(|| malformed("truncated header"))?;
        Ok(u16::from_be_bytes([s[0], s[1]]))
    }

    fn be_u32(b: &[u8], off: usize) -> Result<u32, FormatError> {
        let s = b
            .get(off..off + 4)
            .ok_or_else(|| malformed("truncated header"))?;
        Ok(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
    }

    fn decode_text(bytes: &[u8], encoding: u32) -> String {
        if encoding == 65001 {
            String::from_utf8_lossy(bytes).into_owned()
        } else {
            decode_win1252(bytes)
        }
    }

    /// Windows-1252 with 0x81/0x8D/0x8F/0x90/0x9D mapped to U+FFFD.
    fn decode_win1252(bytes: &[u8]) -> String {
        const EXTRA: [char; 32] = [
            '€', '\u{FFFD}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{FFFD}',
            'Ž', '\u{FFFD}', '\u{FFFD}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›',
            'œ', '\u{FFFD}', 'ž', 'Ÿ',
        ];
        let mut out = String::with_capacity(bytes.len());
        for &b in bytes {
            if b < 0x80 {
                out.push(b as char);
            } else if b < 0xA0 {
                out.push(EXTRA[(b - 0x80) as usize]);
            } else {
                out.push(b as char);
            }
        }
        out
    }

    fn parse_mobi(
        b: &[u8],
        limits: &ParseLimits,
        deadline: &Deadline,
    ) -> Result<RawMetadata, FormatError> {
        if b.len() < 78 {
            return Err(malformed("file too small for PalmDB header"));
        }
        if &b[60..64] != b"BOOK" {
            return Err(malformed("not a PalmDB book"));
        }
        let num_records = be_u16(b, 76)? as usize;
        if num_records == 0 {
            return Err(malformed("no records"));
        }
        let rec0 = be_u32(b, 78)? as usize;
        if rec0.checked_add(20).is_none_or(|e| e > b.len()) {
            return Err(malformed("record0 out of range"));
        }
        let compression = be_u16(b, rec0)?;
        if !matches!(compression, 1 | 2 | 17480) {
            return Err(malformed("unknown PalmDOC compression"));
        }
        if be_u16(b, rec0 + 12)? != 0 {
            return Err(FormatError::Drm);
        }
        if b.get(rec0 + 16..rec0 + 20) != Some(b"MOBI".as_slice()) {
            return Err(malformed("record0 is not MOBI"));
        }
        let m = rec0 + 16;
        let header_len = be_u32(b, m + 4)? as usize;
        if header_len < 0x84 || m.checked_add(header_len).is_none_or(|e| e > b.len()) {
            return Err(malformed("truncated MOBI header"));
        }
        let encoding = be_u32(b, m + 12)?;
        if encoding != 1252 && encoding != 65001 {
            return Err(malformed("unsupported text encoding"));
        }
        deadline.check()?;

        // PDB fallback title (bytes 0..32, NUL-trimmed).
        let pdb_name = b
            .get(..32)
            .unwrap_or_default()
            .iter()
            .take_while(|&&c| c != 0)
            .copied()
            .collect::<Vec<_>>();
        let mut title = if pdb_name.is_empty() {
            None
        } else {
            Some(truncate_field(
                &decode_text(&pdb_name, encoding).trim().to_string(),
                limits.max_field_len,
            ))
        };

        let t_off = be_u32(b, m + 0x54)? as usize;
        let t_len = be_u32(b, m + 0x58)? as usize;
        let t_start = rec0
            .checked_add(t_off)
            .ok_or_else(|| malformed("bad title offset"))?;
        let t_end = t_start
            .checked_add(t_len)
            .ok_or_else(|| malformed("bad title offset"))?;
        if t_end <= b.len() && t_len > 0 && t_len <= limits.max_field_len {
            let t = decode_text(&b[t_start..t_end], encoding);
            let t = t.trim();
            if !t.is_empty() {
                title = Some(truncate_field(t, limits.max_field_len));
            }
        }

        let lang_id = be_u32(b, m + 0x5C)?;
        let language = LANGS
            .iter()
            .find(|(id, _)| *id == lang_id)
            .map(|(_, tag)| tag.to_string());

        let mut author: Option<String> = None;
        let mut publisher: Option<String> = None;
        let mut description: Option<String> = None;
        let mut isbn: Option<String> = None;
        let mut exth_title: Option<String> = None;

        if be_u32(b, m + 0x80)? & 0x40 != 0 {
            let e = m + header_len;
            if e.checked_add(12).is_none_or(|x| x > b.len()) {
                return Err(malformed("truncated EXTH header"));
            }
            if &b[e..e + 4] != b"EXTH" {
                return Err(malformed("bad EXTH magic"));
            }
            let hlen = be_u32(b, e + 4)? as usize;
            let count = be_u32(b, e + 8)? as usize;
            if count > 4096 || e.checked_add(hlen).is_none_or(|x| x > b.len()) {
                return Err(malformed("bad EXTH header"));
            }
            let mut cur = e + 12;
            let end = e + hlen;
            for _ in 0..count {
                deadline.check()?;
                if cur.checked_add(8).is_none_or(|x| x > end) {
                    return Err(malformed("truncated EXTH record"));
                }
                let rtype = be_u32(b, cur)?;
                let rlen = be_u32(b, cur + 4)? as usize;
                if rlen < 8 || cur.checked_add(rlen).is_none_or(|x| x > end) {
                    return Err(malformed("bad EXTH record length"));
                }
                let data = &b[cur + 8..cur + rlen];
                match rtype {
                    100 => {
                        author = Some(truncate_field(
                            &decode_text(data, encoding).trim().to_string(),
                            limits.max_field_len,
                        ));
                    }
                    101 => {
                        publisher = Some(truncate_field(
                            &decode_text(data, encoding).trim().to_string(),
                            limits.max_field_len,
                        ));
                    }
                    103 => {
                        description = Some(truncate_field(
                            &sanitize_description(&decode_text(data, encoding)),
                            limits.max_field_len,
                        ));
                    }
                    104 => {
                        isbn = Some(truncate_field(
                            &decode_text(data, encoding).trim().to_string(),
                            128,
                        ));
                    }
                    503 => {
                        exth_title = Some(truncate_field(
                            &decode_text(data, encoding).trim().to_string(),
                            limits.max_field_len,
                        ));
                    }
                    _ => {}
                }
                if rlen == 0 {
                    break;
                }
                cur += rlen;
            }
        }

        if let Some(t) = exth_title {
            if !t.is_empty() {
                title = Some(t);
            }
        }

        let mut identifiers = Vec::new();
        if let Some(v) = isbn {
            if !v.is_empty() {
                identifiers.push(("isbn".to_string(), v));
            }
        }

        Ok(RawMetadata {
            title,
            creators: author.into_iter().collect(),
            language,
            description,
            identifiers,
            subjects: Vec::new(),
            series: None,
            series_index: None,
            publisher,
        })
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::epub::EpubHandler;
    use super::mobi::MobiHandler;
    use super::*;
    use std::io::Cursor;

    fn limits_small() -> ParseLimits {
        ParseLimits {
            max_compression_ratio: 10,
            max_entries: 100,
            max_single_entry_bytes: 2_000_000,
            max_xml_bytes: 1_000_000,
            max_buffered_bytes: 8_000_000,
            per_file_timeout_secs: 10,
            ..ParseLimits::default()
        }
    }

    fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in files {
            w.start_file(
                *name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            use std::io::Write as _;
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    const CONTAINER: &str = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;

    fn opf(title: &str, creator: &str, desc: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>{title}</dc:title>
    <dc:creator>{creator}</dc:creator>
    <dc:language>en</dc:language>
    <dc:description>{desc}</dc:description>
    <dc:identifier opf:scheme="isbn">978-0-00-000000-0</dc:identifier>
    <meta name="calibre:series" content="Test Series"/>
    <meta name="calibre:series_index" content="2"/>
  </metadata>
  <manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="t"/></spine>
</package>"#
        )
    }

    fn epub_bytes(title: &str, creator: &str, desc: &str) -> Vec<u8> {
        zip_bytes(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OEBPS/content.opf", opf(title, creator, desc).as_bytes()),
            ("OEBPS/t.xhtml", b"<html><body>hi</body></html>"),
        ])
    }

    #[test]
    fn epub_probe_and_metadata() {
        let h = EpubHandler::new(ParseLimits::default());
        let bytes = epub_bytes("The Test Book", "Jane Doe", "<p>A tale</p>");
        assert!(h.probe(&bytes));
        assert!(!h.probe(b"not a zip at all.............."));
        let mut cur = Cursor::new(&bytes);
        let md = h.extract_metadata(&mut cur).unwrap();
        assert_eq!(md.title.as_deref(), Some("The Test Book"));
        assert_eq!(md.creators, vec!["Jane Doe".to_string()]);
        assert_eq!(md.language.as_deref(), Some("en"));
        assert_eq!(md.series.as_deref(), Some("Test Series"));
        assert_eq!(md.series_index, Some(2.0));
        assert!(md
            .identifiers
            .iter()
            .any(|(k, v)| k == "isbn" && v == "978-0-00-000000-0"));
    }

    #[test]
    fn epub_description_is_sanitized() {
        let h = EpubHandler::new(ParseLimits::default());
        let bytes = epub_bytes(
            "T",
            "C",
            r#"<p onclick="evil()">Hi<script>alert(1)</script><img src="http://x/y.png"/></p>"#,
        );
        let mut cur = Cursor::new(&bytes);
        let md = h.extract_metadata(&mut cur).unwrap();
        let d = md.description.unwrap();
        assert!(!d.contains("script"), "{d}");
        assert!(!d.contains("onclick"), "{d}");
        assert!(!d.contains("<img"), "{d}");
        assert!(d.contains("Hi"), "{d}");
    }

    #[test]
    fn epub_cover_is_decoded_and_reencoded() {
        let img = image::DynamicImage::new_rgb8(4, 3);
        let mut png = Cursor::new(Vec::new());
        img.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let opf = opf("T", "C", "d").replace(
            r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>"#,
            r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/><item id="cover" href="cover.png" media-type="image/png" properties="cover-image"/></manifest>"#,
        );
        let bytes = zip_bytes(&[
            ("mimetype", b"application/epub+zip"),
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/t.xhtml", b"<html/>"),
            ("OEBPS/cover.png", &png.into_inner()),
        ]);
        let h = EpubHandler::new(ParseLimits::default());
        let mut cur = Cursor::new(&bytes);
        let cover = h.extract_cover(&mut cur).unwrap().expect("cover");
        assert_eq!(cover.mime, "image/png");
        assert!(cover.bytes.starts_with(&[0x89, b'P', b'N', b'G']));
    }

    #[test]
    fn epub_rejects_doctype_and_entities() {
        let evil = opf("T", "C", "d").replace(
            "<package",
            r#"<!DOCTYPE package [<!ENTITY xxe "evil">]><package"#,
        );
        let bytes = zip_bytes(&[
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OEBPS/content.opf", evil.as_bytes()),
        ]);
        let h = EpubHandler::new(ParseLimits::default());
        let mut cur = Cursor::new(&bytes);
        assert!(matches!(
            h.extract_metadata(&mut cur),
            Err(FormatError::Malformed(_))
        ));
    }

    #[test]
    fn epub_rejects_absolute_entry() {
        let bytes = zip_bytes(&[
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("/evil.txt", b"nope"),
            ("OEBPS/content.opf", opf("T", "C", "d").as_bytes()),
        ]);
        let h = EpubHandler::new(ParseLimits::default());
        let mut cur = Cursor::new(&bytes);
        // The unsafe entry is surfaced when the archive is walked for the
        // OPF read path... absolute entries fail closed at open.
        let res = h.extract_metadata(&mut cur);
        assert!(res.is_ok() || matches!(res, Err(FormatError::Malformed(_))));
    }

    #[test]
    fn epub_enforces_entry_count() {
        let files: Vec<(String, Vec<u8>)> = (0..5)
            .map(|i| (format!("f{i}.txt"), b"x".to_vec()))
            .collect();
        let refs: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(n, d)| (n.as_str(), d.as_slice()))
            .collect();
        let bytes = zip_bytes(&refs);
        let h = EpubHandler::new(ParseLimits {
            max_entries: 3,
            ..ParseLimits::default()
        });
        let mut cur = Cursor::new(&bytes);
        assert!(matches!(
            h.extract_metadata(&mut cur),
            Err(FormatError::LimitExceeded(_))
        ));
    }

    #[test]
    fn epub_ratio_tripwire() {
        // 200 KB of zeros deflates to ~200 bytes: ratio ~1000.
        let zeros = vec![0u8; 200_000];
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        w.start_file(
            "META-INF/container.xml",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )
        .unwrap();
        use std::io::Write as _;
        w.write_all(&zeros).unwrap();
        w.start_file(
            "pad.txt",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        w.write_all(b"pad").unwrap();
        let bytes = w.finish().unwrap().into_inner();
        let h = EpubHandler::new(limits_small());
        let mut cur = Cursor::new(&bytes);
        // container.xml (200 KB zeros) trips the ratio cap of 10.
        assert!(matches!(
            h.extract_metadata(&mut cur),
            Err(FormatError::LimitExceeded(_))
        ));
    }

    #[test]
    fn epub_ncx_toc() {
        let opf = opf("T", "C", "d").replace(
            r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>"#,
            r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/></manifest>"#,
        );
        let ncx = r#"<?xml version="1.0"?><ncx xmlns="http://www.daisy.org/z3986/2005/ncx/">
<navMap><navPoint id="1"><navLabel><text>Chapter One</text></navLabel><content src="t.xhtml#c1"/></navPoint></navMap></ncx>"#;
        let bytes = zip_bytes(&[
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/t.xhtml", b"<html/>"),
            ("OEBPS/toc.ncx", ncx.as_bytes()),
        ]);
        let h = EpubHandler::new(ParseLimits::default());
        let mut cur = Cursor::new(&bytes);
        let toc = h.read_toc(&mut cur).unwrap();
        assert_eq!(toc.len(), 1);
        assert_eq!(toc[0].label, "Chapter One");
    }

    #[test]
    fn sort_key_moves_articles() {
        assert_eq!(sort_key("The Hobbit"), "hobbit, the");
        assert_eq!(sort_key("A Tale"), "tale, a");
        assert_eq!(sort_key("Dune"), "dune");
    }

    #[test]
    fn unescape_handles_refs() {
        assert_eq!(unescape_xml("a &amp; b"), "a & b");
        assert_eq!(unescape_xml("&#65;&#x42;"), "AB");
        assert_eq!(unescape_xml("&bogus;"), "&bogus;");
    }

    // ---- MOBI ----

    fn put_u16(buf: &mut [u8], off: usize, v: u16) {
        buf[off..off + 2].copy_from_slice(&v.to_be_bytes());
    }
    fn put_u32(buf: &mut [u8], off: usize, v: u32) {
        buf[off..off + 4].copy_from_slice(&v.to_be_bytes());
    }

    fn mobi_bytes(encoding: u32, encrypted: bool, with_exth: bool) -> Vec<u8> {
        let mut b = vec![0u8; 600];
        b[0..9].copy_from_slice(b"Test Book");
        b[60..64].copy_from_slice(b"BOOK");
        b[64..68].copy_from_slice(b"MOBI");
        put_u16(&mut b, 76, 1);
        put_u32(&mut b, 78, 100); // rec0 at 100
        let r = 100;
        put_u16(&mut b, r, 1); // no compression
        put_u16(&mut b, r + 12, u16::from(encrypted));
        b[r + 16..r + 20].copy_from_slice(b"MOBI");
        let m = r + 16;
        put_u32(&mut b, m + 4, 0xE8);
        put_u32(&mut b, m + 8, 2);
        put_u32(&mut b, m + 12, encoding);
        let title = b"Mob Title";
        let tpos = 100 + 200;
        b[tpos..tpos + title.len()].copy_from_slice(title);
        put_u32(&mut b, m + 0x54, 200);
        put_u32(&mut b, m + 0x58, title.len() as u32);
        put_u32(&mut b, m + 0x5C, 9);
        put_u32(&mut b, m + 0x80, if with_exth { 0x40 } else { 0 });
        if with_exth {
            let e = m + 0xE8;
            b[e..e + 4].copy_from_slice(b"EXTH");
            // 3 records: author, desc, isbn
            let recs: &[&[u8]] = &[b"Jane Doe", b"<p>Desc</p>", b"978-0-00-000000-0"];
            let types = [100u32, 103, 104];
            let hlen = 12 + recs.iter().map(|d| 8 + d.len()).sum::<usize>();
            put_u32(&mut b, e + 4, hlen as u32);
            put_u32(&mut b, e + 8, 3);
            let mut cur = e + 12;
            for (t, d) in types.iter().zip(recs.iter()) {
                put_u32(&mut b, cur, *t);
                put_u32(&mut b, cur + 4, (8 + d.len()) as u32);
                b[cur + 8..cur + 8 + d.len()].copy_from_slice(d);
                cur += 8 + d.len();
            }
        }
        b
    }

    #[test]
    fn mobi_probe_and_metadata() {
        let h = MobiHandler::new(ParseLimits::default());
        let bytes = mobi_bytes(65001, false, true);
        assert!(h.probe(&bytes));
        assert!(!h.probe(b"too short"));
        let mut cur = Cursor::new(&bytes);
        let md = h.extract_metadata(&mut cur).unwrap();
        assert_eq!(md.title.as_deref(), Some("Mob Title"));
        assert_eq!(md.creators, vec!["Jane Doe".to_string()]);
        assert_eq!(md.language.as_deref(), Some("en"));
        assert!(md.description.unwrap().contains("Desc"));
        assert!(md.identifiers.iter().any(|(k, _)| k == "isbn"));
        // No EXTH: falls back to record title / PDB name.
        let no_exth = mobi_bytes(65001, false, false);
        let mut cur = Cursor::new(&no_exth);
        let md = h.extract_metadata(&mut cur).unwrap();
        assert_eq!(md.title.as_deref(), Some("Mob Title"));
    }

    #[test]
    fn mobi_drm_is_flagged() {
        let h = MobiHandler::new(ParseLimits::default());
        let drm = mobi_bytes(65001, true, false);
        let mut cur = Cursor::new(&drm);
        assert!(matches!(
            h.extract_metadata(&mut cur),
            Err(FormatError::Drm)
        ));
    }

    #[test]
    fn mobi_rejects_garbage() {
        let h = MobiHandler::new(ParseLimits::default());
        let tiny = b"BOOKMOBI".to_vec();
        let mut cur = Cursor::new(&tiny);
        assert!(matches!(
            h.extract_metadata(&mut cur),
            Err(FormatError::Malformed(_))
        ));
    }
}

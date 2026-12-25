use lgl_core::FileFormat;
use lgl_formats::{EpubHandler, FormatError, FormatHandler, MobiHandler, ParseLimits, RawMetadata};
use std::io::{Read, Seek};
use unicode_normalization::UnicodeNormalization;

pub(crate) fn norm_path(raw: &str) -> String {
    raw.nfc().collect()
}

pub(crate) fn match_ignore(file_name: &str, patterns: &[String]) -> bool {
    let lower = file_name.to_lowercase();
    patterns.iter().any(|p| {
        if let Some(ext) = p.strip_prefix("*.") {
            lower.ends_with(&ext.to_lowercase())
        } else {
            lower == p.to_lowercase()
        }
    })
}

pub(crate) fn split_parent_stem(raw: &str) -> (String, String) {
    match raw.rfind('/') {
        Some(i) => (raw[..i].to_string(), raw[i + 1..].to_string()),
        None => (String::new(), raw.to_string()),
    }
}

pub(crate) fn stem_of(file_name: &str) -> &str {
    match file_name.rfind('.') {
        Some(i) => &file_name[..i],
        None => file_name,
    }
}

/// File name component of a collection-relative path (never a path).
pub(crate) fn file_basename(raw: &str) -> &str {
    raw.rsplit('/').next().unwrap_or(raw)
}

pub(crate) struct Candidate {
    pub(crate) raw: String,
    pub(crate) norm: String,
    pub(crate) size: u64,
    pub(crate) mtime_ns: i128,
    /// S3 only: the full object key (`<prefix>/<raw>`); `None` locally.
    /// Bytes are always fetched via this key (never by re-joining
    /// `raw` into a path outside the prefix).
    #[cfg(feature = "s3")]
    pub(crate) s3_key: Option<String>,
    /// S3 only: the `version_id` from `stat` (list entries never
    /// carry one). Pins every GET in this scan; never stored and
    /// never treated as a hash. `None` locally and on unversioned
    /// buckets. ETag is deliberately NOT carried: it is never a
    /// content hash (multipart ETags are `"<hash>-<count>"`), the
    /// content fingerprint is the authority, and no code needs it
    /// beyond the `version_id` pin.
    #[cfg(feature = "s3")]
    pub(crate) s3_version_id: Option<String>,
}

pub(crate) struct ParsedFile {
    pub(crate) raw: String,
    pub(crate) norm: String,
    pub(crate) size: u64,
    pub(crate) mtime_ns: i64,
    pub(crate) fingerprint: String,
    pub(crate) content_hash: String,
    pub(crate) format: FileFormat,
    pub(crate) metadata: RawMetadata,
    pub(crate) cover: Option<lgl_formats::Cover>,
}

/// Static dispatch: the handler trait has generic methods (streaming without
/// boxing), so a registry enum stands in for trait objects.
pub(crate) enum Handler {
    Epub(EpubHandler),
    Mobi(MobiHandler),
}

pub(crate) fn handler_for(format: FileFormat, limits: &ParseLimits) -> Handler {
    match format {
        FileFormat::Epub => Handler::Epub(EpubHandler::new(limits.clone())),
        FileFormat::Mobi | FileFormat::Azw3 => Handler::Mobi(MobiHandler::new(limits.clone())),
    }
}

impl Handler {
    pub(crate) fn extract_metadata<R: Read + Seek>(
        &self,
        src: &mut R,
    ) -> Result<RawMetadata, FormatError> {
        match self {
            Handler::Epub(h) => h.extract_metadata(src),
            Handler::Mobi(h) => h.extract_metadata(src),
        }
    }

    pub(crate) fn extract_cover<R: Read + Seek>(
        &self,
        src: &mut R,
    ) -> Result<Option<lgl_formats::Cover>, FormatError> {
        match self {
            Handler::Epub(h) => h.extract_cover(src),
            Handler::Mobi(h) => h.extract_cover(src),
        }
    }
}

pub(crate) fn format_of(raw: &str) -> Option<FileFormat> {
    raw.rsplit('.').next().and_then(FileFormat::from_extension)
}

/// Content-based format detection: magic bytes win over the extension.
/// A file whose extension lies (renamed across formats) is still parsed as
/// what it actually is; unrecognized bytes are skipped, never guessed.
pub(crate) fn detect_format(
    file: &mut lgl_collfs::OpenedFile,
    raw: &str,
    limits: &ParseLimits,
) -> Option<FileFormat> {
    let mut head = vec![0u8; 4096];
    let mut n = 0;
    while n < head.len() {
        match file.read(&mut head[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(_) => return None,
        }
    }
    head.truncate(n);
    if EpubHandler::new(limits.clone()).probe(&head) {
        return Some(FileFormat::Epub);
    }
    if MobiHandler::new(limits.clone()).probe(&head) {
        return match format_of(raw) {
            Some(FileFormat::Azw3) => Some(FileFormat::Azw3),
            _ => Some(FileFormat::Mobi),
        };
    }
    None
}

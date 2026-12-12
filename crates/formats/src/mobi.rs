//! MOBI/AZW3 parser.
mod parse;
use crate::{
    Cover, Format, FormatError, FormatHandler, ParseLimits, RawMetadata, TocEntry, io_err,
    malformed,
};
pub(crate) use parse::parse_mobi;
use std::io::{Read, Seek, SeekFrom};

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

    fn extract_metadata<R: Read + Seek>(&self, src: &mut R) -> Result<RawMetadata, FormatError> {
        let deadline = Deadline::new(self.limits.per_file_timeout_secs);
        let bytes = read_buffered(src, &self.limits)?;
        deadline.check()?;
        parse_mobi(&bytes, &self.limits, &deadline)
    }

    fn extract_cover<R: Read + Seek>(&self, _src: &mut R) -> Result<Option<Cover>, FormatError> {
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

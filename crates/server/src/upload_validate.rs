//! Upload validation: quarantine I/O, sniff, parse, hashes + names.
//!
//! The single validation path for both HTTP uploads
//! (`crate::uploads`) and watched-folder imports
//! (`crate::watched`): quarantine file → magic-byte sniff (never
//! extension / MIME header) → scanner-parity parse (metadata +
//! cover under `ParseLimits`, so zip-bomb / XXE / image-bomb caps
//! apply) → blake3 full hash + scanner fingerprint. Nothing here
//! touches the database or the collections; the caller decides
//! dedupe + placement (`crate::upload_import`).
//!
//! Format policy: `epub` + MOBI/AZW3 bytes (MOBI probe) are
//! accepted. PDF is deliberately NOT accepted: there is no PDF
//! `FormatHandler` in `lgl-formats`, so PDF bytes are unknown
//! (400), never guessed. MOBI/AZW3 uploads are always stored as
//! `mobi` (the extension is untrusted, and the scanner picks
//! `azw3` only from the extension, which uploads never trust).
//! DRM-locked MOBI is rejected (400): the scanner keeps a stub
//! row for DRM files found on disk so they are not re-parsed, but
//! an explicit upload of unreadable bytes is a caller error.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use lgl_core::FileFormat;
use lgl_formats::{EpubHandler, FormatError, FormatHandler, MobiHandler, ParseLimits, RawMetadata};
use unicode_normalization::UnicodeNormalization;

pub(crate) const HEAD_PROBE_BYTES: usize = 4096;
const HASH_CHUNK: usize = 1024 * 1024;
const HEAD_TAIL_PROBE: u64 = 65_536;

/// One validated quarantine file, ready to import.
pub(crate) struct ValidatedUpload {
    pub quarantine_path: PathBuf,
    pub size: u64,
    pub format: FileFormat,
    pub content_hash: String,
    pub fingerprint: String,
    pub metadata: RawMetadata,
    pub cover: Option<lgl_formats::Cover>,
}

#[derive(Debug)]
pub(crate) enum ValidateError {
    UnknownFormat,
    Invalid(String),
    Io(String),
}

pub(crate) fn quarantine_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("quarantine")
}

pub(crate) fn ensure_quarantine_dir(data_dir: &Path) -> std::io::Result<PathBuf> {
    let dir = quarantine_dir(data_dir);
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755));
    }
    Ok(dir)
}

/// Create `<quarantine>/<uuid>.bin` with `O_EXCL` (retry on the
/// vanishingly unlikely uuid collision). Never overwrites.
pub(crate) fn create_quarantine_file(dir: &Path) -> std::io::Result<(PathBuf, File)> {
    for _ in 0..8 {
        let id = lgl_storage::new_uuid();
        let path = dir.join(format!("{id}.bin"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => return Ok((path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "quarantine uuid collision",
    ))
}

/// Magic-byte sniff. The same probes the scanner's
/// `detect_format` uses, so an uploaded file is parsed as exactly
/// what it is, never as what its name claims. For EPUB the
/// `infer` crate's zip detection corroborates the PK probe
/// (MOBI has no `infer` type, so the MOBI probe is the only
/// gate there — documented, not a gap).
pub(crate) fn sniff_format(head: &[u8], limits: &ParseLimits) -> Option<FileFormat> {
    if EpubHandler::new(limits.clone()).probe(head) {
        infer::get(head)?;
        return Some(FileFormat::Epub);
    }
    if MobiHandler::new(limits.clone()).probe(head) {
        return Some(FileFormat::Mobi);
    }
    None
}

/// Validate one quarantine file: sniff + parse + hash in place.
/// The caller deletes the file on every error path.
pub(crate) fn validate_quarantine(
    path: &Path,
    size: u64,
    limits: &ParseLimits,
) -> Result<ValidatedUpload, ValidateError> {
    let mut file = File::open(path).map_err(|e| ValidateError::Io(e.to_string()))?;
    let mut head = vec![0u8; HEAD_PROBE_BYTES];
    let n = {
        let mut got = 0;
        while got < head.len() {
            match file.read(&mut head[got..]) {
                Ok(0) => break,
                Ok(k) => got += k,
                Err(e) => return Err(ValidateError::Io(e.to_string())),
            }
        }
        got
    };
    head.truncate(n);
    let format = sniff_format(&head, limits).ok_or(ValidateError::UnknownFormat)?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| ValidateError::Io(e.to_string()))?;
    let (metadata, cover) = match format {
        FileFormat::Epub => {
            let epub = EpubHandler::new(limits.clone());
            let md = match epub.extract_metadata(&mut file) {
                Ok(md) => md,
                Err(FormatError::Drm) => {
                    return Err(ValidateError::Invalid("drm".to_string()));
                }
                Err(e) => return Err(ValidateError::Invalid(e.to_string())),
            };
            file.seek(SeekFrom::Start(0))
                .map_err(|e| ValidateError::Io(e.to_string()))?;
            // Cover failures are warnings in the scanner (book
            // still imports); mirror that here.
            let cv = epub.extract_cover(&mut file).unwrap_or_default();
            (md, cv)
        }
        FileFormat::Mobi | FileFormat::Azw3 => {
            let mobi = MobiHandler::new(limits.clone());
            let md = match mobi.extract_metadata(&mut file) {
                Ok(md) => md,
                Err(FormatError::Drm) => {
                    return Err(ValidateError::Invalid("drm".to_string()));
                }
                Err(e) => return Err(ValidateError::Invalid(e.to_string())),
            };
            let cv = mobi.extract_cover(&mut file).unwrap_or_default();
            (md, cv)
        }
    };
    let content_hash = hash_file(path)?;
    let fingerprint = fingerprint_file(path, size)?;
    Ok(ValidatedUpload {
        quarantine_path: path.to_path_buf(),
        size,
        format,
        content_hash,
        fingerprint,
        metadata,
        cover,
    })
}

/// Full blake3 content hash, streamed in 1 MB chunks (same chunk
/// size as the scanner's `full_hash`).
pub(crate) fn hash_file(path: &Path) -> Result<String, ValidateError> {
    hash_reader(&mut File::open(path).map_err(|e| ValidateError::Io(e.to_string()))?)
}

/// Full hash of an opened file (the watched path already holds
/// a descriptor-relative handle; the quarantine path re-opens).
pub(crate) fn hash_reader(file: &mut File) -> Result<String, ValidateError> {
    file.seek(SeekFrom::Start(0))
        .map_err(|e| ValidateError::Io(e.to_string()))?;
    let mut h = blake3::Hasher::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| ValidateError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().to_hex().to_string())
}

/// Scanner fingerprint: `size + blake3(first/last 64 KB)` in the
/// scanner's exact `{size:x}:{hex}` shape, so an uploaded row
/// and a scanned row are interchangeable.
pub(crate) fn fingerprint_file(path: &Path, size: u64) -> Result<String, ValidateError> {
    let mut file = File::open(path).map_err(|e| ValidateError::Io(e.to_string()))?;
    fingerprint_reader(&mut file, size)
}

pub(crate) fn fingerprint_reader(file: &mut File, size: u64) -> Result<String, ValidateError> {
    let mut h = blake3::Hasher::new();
    h.update(&size.to_le_bytes());
    let head = size.min(HEAD_TAIL_PROBE);
    let mut buf = vec![0u8; head as usize];
    file.seek(SeekFrom::Start(0))
        .map_err(|e| ValidateError::Io(e.to_string()))?;
    file.read_exact(&mut buf)
        .map_err(|e| ValidateError::Io(e.to_string()))?;
    h.update(&buf);
    if size > HEAD_TAIL_PROBE {
        file.seek(SeekFrom::Start(size - HEAD_TAIL_PROBE))
            .map_err(|e| ValidateError::Io(e.to_string()))?;
        buf.resize(HEAD_TAIL_PROBE as usize, 0);
        file.read_exact(&mut buf)
            .map_err(|e| ValidateError::Io(e.to_string()))?;
        h.update(&buf);
    }
    Ok(format!("{size:x}:{}", h.finalize().to_hex()))
}

/// Sanitized display stem (never a filesystem path): the client
/// name's last component with both `/` and `\` separators
/// stripped, control chars removed, and Windows-invalid chars
/// replaced. The caller appends the sniffed-format extension;
/// the client extension is discarded.
pub(crate) fn sanitize_stem(client_filename: Option<&str>, fallback_hash: &str) -> String {
    let raw = client_filename.unwrap_or("");
    let base = raw
        .split(['/', '\\'])
        .rev()
        .find(|p| !p.trim().is_empty())
        .unwrap_or("");
    let trimmed = base.trim();
    // Strip a client extension (never trusted) for the stem.
    let no_ext = match trimmed.rfind('.') {
        Some(0) => "", // dotfile like ".epub": no stem
        Some(i) => &trimmed[..i],
        None => trimmed,
    };
    let cleaned: String = no_ext
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim();
    // NFC-normalize (the norm key the scanner uses).
    let nfc: String = cleaned.nfc().collect();
    let truncated: String = nfc.chars().take(100).collect();
    let truncated = truncated.trim().trim_matches('.').trim();
    if truncated.is_empty() {
        let short = fallback_hash.chars().take(12).collect::<String>();
        format!("upload-{short}")
    } else {
        truncated.to_string()
    }
}

pub(crate) fn dest_rel_path(stem: &str, format: FileFormat) -> String {
    format!("{stem}.{}", format.as_str())
}

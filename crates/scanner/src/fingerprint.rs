use crate::types::ScanError;
use blake3::Hasher;
use std::io::{Read, Seek, SeekFrom};

const HEAD_TAIL_PROBE: u64 = 65536;
const HASH_CHUNK: usize = 1024 * 1024;

/// The single fingerprint construction: `blake3(size_le ||
/// head || tail?)`, rendered `"{size:x}:{hex}"`. `tail` is `None`
/// when `size <= 64 KB`. Public so the S3 scan's ranged probes and
/// the server's S3 write path (Slice 5 destination verify) reuse
/// this exact Hasher sequence instead of re-implementing it —
/// move detection compares fingerprints across backends, so the
/// construction must not fork.
pub fn fingerprint_hash(size: u64, head: &[u8], tail: Option<&[u8]>) -> String {
    let mut h = Hasher::new();
    h.update(&size.to_le_bytes());
    h.update(head);
    if let Some(t) = tail {
        h.update(t);
    }
    format!("{size:x}:{}", h.finalize().to_hex())
}

/// Cheap change-detection fingerprint: size + blake3(first/last 64 KB).
/// Public for the move/copy pipeline, which reuses the scanner's own
/// fingerprint + hash functions instead of re-implementing them.
pub fn fingerprint(file: &mut lgl_collfs::OpenedFile, size: u64) -> Result<String, ScanError> {
    let mut head = vec![0u8; size.min(HEAD_TAIL_PROBE) as usize];
    file.seek(SeekFrom::Start(0))
        .map_err(|e| ScanError::Io(e.to_string()))?;
    file.read_exact(&mut head)
        .map_err(|e| ScanError::Io(e.to_string()))?;
    if size > HEAD_TAIL_PROBE {
        let mut tail = vec![0u8; HEAD_TAIL_PROBE as usize];
        file.seek(SeekFrom::Start(size - HEAD_TAIL_PROBE))
            .map_err(|e| ScanError::Io(e.to_string()))?;
        file.read_exact(&mut tail)
            .map_err(|e| ScanError::Io(e.to_string()))?;
        Ok(fingerprint_hash(size, &head, Some(&tail)))
    } else {
        Ok(fingerprint_hash(size, &head, None))
    }
}

/// Full cryptographic content identity, streamed in 1 MB chunks.
/// Public for the move/copy pipeline (source hash + destination
/// re-hash after the copy); the callers map its errors instead of
/// writing a second hash implementation.
pub fn full_hash(file: &mut lgl_collfs::OpenedFile) -> Result<String, ScanError> {
    file.seek(SeekFrom::Start(0))
        .map_err(|e| ScanError::Io(e.to_string()))?;
    let mut h = Hasher::new();
    let mut buf = vec![0u8; HASH_CHUNK];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| ScanError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().to_hex().to_string())
}

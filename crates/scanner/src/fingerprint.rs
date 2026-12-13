use crate::types::ScanError;
use blake3::Hasher;
use std::io::{Read, Seek, SeekFrom};

const HEAD_TAIL_PROBE: u64 = 65536;
const HASH_CHUNK: usize = 1024 * 1024;

/// Cheap change-detection fingerprint: size + blake3(first/last 64 KB).
/// Public for the move/copy pipeline, which reuses the scanner's own
/// fingerprint + hash functions instead of re-implementing them.
pub fn fingerprint(file: &mut lgl_collfs::OpenedFile, size: u64) -> Result<String, ScanError> {
    let mut h = Hasher::new();
    h.update(&size.to_le_bytes());
    let head = size.min(HEAD_TAIL_PROBE);
    let mut buf = vec![0u8; head as usize];
    file.seek(SeekFrom::Start(0))
        .map_err(|e| ScanError::Io(e.to_string()))?;
    file.read_exact(&mut buf)
        .map_err(|e| ScanError::Io(e.to_string()))?;
    h.update(&buf);
    if size > HEAD_TAIL_PROBE {
        file.seek(SeekFrom::Start(size - HEAD_TAIL_PROBE))
            .map_err(|e| ScanError::Io(e.to_string()))?;
        buf.resize(HEAD_TAIL_PROBE as usize, 0);
        file.read_exact(&mut buf)
            .map_err(|e| ScanError::Io(e.to_string()))?;
        h.update(&buf);
    }
    Ok(format!("{size:x}:{}", h.finalize().to_hex()))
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

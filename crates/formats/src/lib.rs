//! `FormatHandler` port plus normative hostile-file parse limits.
//!
//! Limits are enforced *while streaming* decompressed data, never from ZIP
//! metadata alone. Nothing is ever extracted to disk.

use serde::{Deserialize, Serialize};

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
    pub description: Option<String>,
    pub identifiers: Vec<(String, String)>,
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
    pub max_entries: u32,
    pub max_single_entry_bytes: u64,
    pub max_path_len: usize,
    pub max_xml_bytes: u64,
    pub max_xml_depth: u32,
    pub max_image_pixels: u64,
    pub max_image_edge: u32,
    pub max_field_len: usize,
    pub per_file_timeout_secs: u64,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self {
            max_compressed_bytes: 2_000_000_000,
            max_decompressed_bytes: 5_000_000_000,
            max_compression_ratio: 1000,
            max_entries: 10_000,
            max_single_entry_bytes: 500_000_000,
            max_path_len: 1024,
            max_xml_bytes: 10_000_000,
            max_xml_depth: 100,
            max_image_pixels: 50_000_000,
            max_image_edge: 20_000,
            max_field_len: 65_536,
            per_file_timeout_secs: 30,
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
}

pub trait FormatHandler: Send + Sync {
    fn format(&self) -> Format;
    /// Magic-byte sniffing on the head of the stream; never the extension.
    fn probe(&self, head: &[u8]) -> bool;
    fn extract_metadata(&self, src: &mut dyn std::io::Read) -> Result<RawMetadata, FormatError>;
}

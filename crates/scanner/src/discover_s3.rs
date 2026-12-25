//! List-based S3 enumeration (ADR-0004 D2-A, Slice 4).
//!
//! Mirrors [`crate::discover::discover`] rule-for-rule, with
//! `ListObjectsV2` pagination (hidden inside
//! [`lgl_s3::ObjectStore::list`]) replacing `WalkBuilder`:
//!
//! - The collection prefix is the root; keys map to
//!   collection-relative paths by stripping it. The prefix
//!   boundary is a slash (`<prefix>/...`): an object at exactly
//!   the prefix (or at `<prefix>2/...` from an over-broad S3
//!   prefix query) is skipped, never stored.
//! - Key rules reuse Slice 1 (`lgl_collfs::check_components`):
//!   no empty / `.` / `..` / absolute / NUL segments. A store
//!   containing such a key logs + skips it (without echoing the
//!   raw key, so hostile keys cannot inject log lines) and
//!   never joins it into a path — bytes are fetched only via
//!   the full key the store listed.
//! - Depth, control-char, ignore-pattern, extension, and
//!   unicode-collision handling are byte-parity with the local
//!   walk (same warning shapes where the local walk warns).
//! - After the cheap filters, one `stat` per key supplies the
//!   fresh size, `last_modified` → `mtime_ns` (second
//!   precision), and the `version_id` pin (list entries never
//!   carry a version id). ETag is never carried (never a hash).
//! - Fail-closed parity: ANY enumeration error (`list`
//!   fails — pagination/transport/missing bucket) sets
//!   `walk_ok = false`, so missing-marking is blocked exactly
//!   like a local whole-walk failure. A missing bucket is a
//!   whole-scan failure, never "everything is missing".
//!   Per-key `stat` failures never set `walk_ok`: the key is
//!   skipped and recorded in `stat_failed` so this scan never
//!   marks it missing (the local `stat`+rescue last resort).

use crate::classify::{Candidate, format_of, match_ignore, norm_path};
use crate::discover::MAX_SCAN_DEPTH;
use crate::types::{ScanOutcome, ScanReport};
use lgl_s3::{ObjectStore, ObjectStoreError};
use std::collections::{HashMap, HashSet};

/// Map one listed key to its collection-relative raw path.
/// `None` means "not a file of this collection" (prefix marker,
/// cross-prefix key) or "unsafe key" (callers push the warning;
/// the raw key is never echoed for unsafe keys).
fn key_to_raw(prefix: &str, key: &str) -> Option<String> {
    let rest = key.strip_prefix(prefix)?;
    let rel = rest.strip_prefix('/')?;
    if rel.is_empty() || lgl_collfs::check_components(rel).is_err() {
        return None;
    }
    Some(rel.to_string())
}

/// Enumerate the collection prefix. Returns candidates,
/// whether the enumeration was clean, and the norms skipped
/// after `stat` failed (never mark those missing).
///
/// `rep` collects skips; `rep.outcome` is downgraded to
/// `CompletedWithWarnings` only on unicode collisions (exactly
/// like the local walk: per-file skips never downgrade, whole
/// failures downgrade in `scan` via `walk_ok`).
pub(crate) async fn discover_s3(
    store: &dyn ObjectStore,
    bucket: &str,
    prefix: &str,
    patterns: &[String],
    rep: &mut ScanReport,
) -> (Vec<Candidate>, bool, HashSet<String>) {
    let mut out = Vec::new();
    let walk_ok = true;
    let mut stat_failed: HashSet<String> = HashSet::new();
    // S3 list order is lexicographic by full key (fake and real
    // store alike), which is lexicographic by relative path
    // under one prefix: sorted output like the local walk.
    let metas = match store.list(bucket, prefix).await {
        Ok(m) => m,
        Err(e) => {
            // Whole-enumeration failure (including NotFound for
            // a missing bucket): fail closed. The error token is
            // already sanitized (`<op>: <code>`); no bucket,
            // key, or credential is ever logged.
            rep.warnings.push(format!("s3 list failed: {e}"));
            return (out, false, stat_failed);
        }
    };
    let mut seen_norms: HashMap<String, String> = HashMap::new();
    for meta in metas {
        let key = meta.key.as_str();
        let raw = match key_to_raw(prefix, key) {
            Some(r) => r,
            None => {
                // Prefix marker (`<prefix>`), cross-prefix key
                // (`<prefix>2/...`), or unsafe key (empty /
                // `.` / `..` segment, absolute, NUL). The raw
                // key is deliberately NOT echoed: it may carry
                // control bytes (log injection). Missing-marking
                // is unaffected (this key was never a file of
                // the collection).
                rep.warnings
                    .push("skipped s3 key (not under prefix or unsafe)".to_string());
                continue;
            }
        };
        let depth = raw.split('/').count();
        if depth > MAX_SCAN_DEPTH {
            rep.warnings
                .push(format!("skipped deep path (depth {depth}): {raw}"));
            continue;
        }
        if raw.chars().any(|c| c.is_control()) {
            rep.warnings
                .push("skipped file with control chars in name".to_string());
            continue;
        }
        let file_name = raw.rsplit('/').next().unwrap_or(&raw);
        if match_ignore(file_name, patterns) {
            continue;
        }
        if format_of(file_name).is_none() {
            continue;
        }
        let norm = norm_path(&raw);
        if let Some(prev) = seen_norms.get(&norm)
            && prev != &raw
        {
            rep.warnings.push(format!(
                "unicode collision, skipping {raw} (collides with {prev})"
            ));
            // Identity is ambiguous: fail closed, do not mark missing.
            rep.outcome = ScanOutcome::CompletedWithWarnings;
            continue;
        }
        seen_norms.insert(norm.clone(), raw.clone());
        // One stat for the fresh size + second-precision
        // last-modified + version/etag pins. `list` entries never
        // carry a version id, so the candidate's pin must come
        // from `stat` (brief: "version_id from stat").
        let stat = match store.stat(bucket, key).await {
            Ok(m) => m,
            Err(ObjectStoreError::NotFound) => continue,
            Err(e) => {
                rep.warnings.push(format!("stat failed for {raw}: {e}"));
                stat_failed.insert(norm.clone());
                continue;
            }
        };
        let mtime_ns = stat
            .last_modified
            .map(|t| t.unix_timestamp_nanos())
            .unwrap_or(0);
        out.push(Candidate {
            raw,
            norm,
            size: stat.size,
            mtime_ns,
            s3_key: Some(key.to_string()),
            s3_version_id: stat.version_id.clone(),
        });
    }
    (out, walk_ok, stat_failed)
}

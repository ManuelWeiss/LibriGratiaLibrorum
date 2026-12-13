use crate::classify::{Candidate, format_of, match_ignore, norm_path};
use crate::types::{ScanOutcome, ScanReport};
use lgl_collfs::{FsError, RelativePath, SecureCollectionFs};
use std::collections::HashMap;
use std::path::Path;

/// Owner-ordered tightening (fuzz-leftovers): subtrees deeper than 32
/// levels are skipped with a warning naming the path. No count cap —
/// a count cap could break legitimate 100k-file libraries.
pub(crate) const MAX_SCAN_DEPTH: usize = 32;

/// Walk the tree. Returns candidates plus whether the walk itself was clean.
/// Enumeration only: every security decision happens in `fs` calls.
pub(crate) fn discover(
    root: &Path,
    fs: &dyn SecureCollectionFs,
    patterns: &[String],
    rep: &mut ScanReport,
) -> (Vec<Candidate>, bool) {
    let mut out = Vec::new();
    let mut walk_ok = true;
    let mut seen_norms: HashMap<String, String> = HashMap::new();
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(false)
        .ignore(false)
        .git_exclude(false)
        .parents(false)
        .follow_links(false)
        .sort_by_file_path(|a, b| a.cmp(b))
        .build();
    for entry in walker {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                rep.warnings.push(format!("walk error: {e}"));
                walk_ok = false;
                continue;
            }
        };
        if entry.depth() == 0 {
            continue;
        }
        if entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            continue;
        }
        if entry.depth() > MAX_SCAN_DEPTH {
            rep.warnings.push(format!(
                "skipped deep path (depth {}): {}",
                entry.depth(),
                entry.path().display()
            ));
            continue;
        }
        let rel = match entry.path().strip_prefix(root) {
            Ok(p) => p,
            Err(_) => {
                rep.warnings
                    .push(format!("path escapes root: {}", entry.path().display()));
                walk_ok = false;
                continue;
            }
        };
        // Build the raw path from components, joining with `/`: on
        // Linux a `\` is a valid filename char (single component),
        // on Windows it is a separator. A blanket `replace` would
        // turn the Linux file `a\b.epub` into the nested path
        // `a/b.epub`, misattributing or crashing on `UNIQUE`
        // collisions with a real `a/b.epub`.
        let raw = match rel.to_str() {
            Some(_) => rel
                .components()
                .map(|c| c.as_os_str().to_str().unwrap_or_default())
                .collect::<Vec<_>>()
                .join("/"),
            None => {
                rep.warnings.push("skipped non-UTF8 file name".to_string());
                continue;
            }
        };
        if raw.is_empty() {
            continue;
        }
        // Hostile names are rejected, never stored truthy: control
        // chars (incl. NUL-adjacent, newline, DEL) cannot be
        // normalized for I/O (the raw must name the disk file), so
        // the file is skipped with a warning that does not echo the
        // raw bytes (log injection). Whitespace-only stems are kept
        // here; their title fallback normalizes via the single
        // `clean_text_field` helper in `books`/`parse`.
        if raw.chars().any(|c| c.is_control()) {
            rep.warnings
                .push("skipped file with control chars in name".to_string());
            continue;
        }
        let file_name = rel.file_name().and_then(|n| n.to_str()).unwrap_or_default();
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
        let relp = RelativePath {
            raw: raw.clone(),
            norm: norm.clone(),
        };
        match fs.stat(&relp) {
            Ok(md) => {
                if md.mtime_ns < 0 {
                    continue;
                }
                out.push(Candidate {
                    raw,
                    norm,
                    size: md.len,
                    mtime_ns: md.mtime_ns,
                });
            }
            Err(FsError::NotFound) => continue,
            Err(FsError::NotRegularFile) => {
                rep.warnings.push(format!("skipped special file: {raw}"));
            }
            Err(e) => {
                rep.warnings.push(format!("stat failed for {raw}: {e}"));
                walk_ok = false;
            }
        }
    }
    (out, walk_ok)
}

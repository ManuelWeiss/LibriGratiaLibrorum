//! Collection scanner: walk, diff, move detection, grouping, commit.
//!
//! Only a fully `Completed` scan may transition present -> missing.
//! Crash recovery is by idempotent re-scan: every committed row is atomic,
//! so a re-run converges without losing book identity.

pub mod watch;

use blake3::Hasher;
use lgl_collfs::{FsError, RelativePath, SecureCollectionFs, open_collection};
use lgl_core::FileFormat;
use lgl_formats::epub::EpubHandler;
use lgl_formats::mobi::MobiHandler;
use lgl_formats::{FormatError, FormatHandler, ParseLimits, RawMetadata, sort_key};
use lgl_storage::{BookFileRow, Db, StorageError, Tx};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ScanOutcome {
    #[default]
    Completed,
    CompletedWithWarnings,
    Incomplete,
    Aborted,
    Failed,
}

impl ScanOutcome {
    pub fn may_mark_missing(self) -> bool {
        matches!(self, ScanOutcome::Completed)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ScanOutcome::Completed => "Completed",
            ScanOutcome::CompletedWithWarnings => "CompletedWithWarnings",
            ScanOutcome::Incomplete => "Incomplete",
            ScanOutcome::Aborted => "Aborted",
            ScanOutcome::Failed => "Failed",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ScanError {
    #[error("storage: {0}")]
    Storage(#[from] StorageError),
    #[error("filesystem: {0}")]
    Fs(#[from] FsError),
    #[error("I/O: {0}")]
    Io(String),
    #[error("scan already in progress")]
    LockHeld,
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub deep: bool,
    pub ignore_patterns: Vec<String>,
    pub cache_dir: PathBuf,
    pub parse_limits: ParseLimits,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            deep: false,
            ignore_patterns: vec![
                "*.tmp".to_string(),
                "*.part".to_string(),
                "*.crdownload".to_string(),
                "*.bak".to_string(),
                "*.swp".to_string(),
                "*.!ut".to_string(),
            ],
            cache_dir: PathBuf::from("./data/cache"),
            parse_limits: ParseLimits::default(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScanReport {
    pub collection: String,
    pub outcome: ScanOutcome,
    pub generation: i64,
    pub added: usize,
    pub updated: usize,
    pub moved: usize,
    pub restored: usize,
    pub missing: usize,
    pub warnings: Vec<String>,
}

const HEAD_TAIL_PROBE: u64 = 65536;
const HASH_CHUNK: usize = 1024 * 1024;

/// Cheap change-detection fingerprint: size + blake3(first/last 64 KB).
fn fingerprint(file: &mut lgl_collfs::OpenedFile, size: u64) -> Result<String, ScanError> {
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
fn full_hash(file: &mut lgl_collfs::OpenedFile) -> Result<String, ScanError> {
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

fn norm_path(raw: &str) -> String {
    raw.nfc().collect()
}

fn match_ignore(file_name: &str, patterns: &[String]) -> bool {
    let lower = file_name.to_lowercase();
    patterns.iter().any(|p| {
        if let Some(ext) = p.strip_prefix("*.") {
            lower.ends_with(&ext.to_lowercase())
        } else {
            lower == p.to_lowercase()
        }
    })
}

fn split_parent_stem(raw: &str) -> (String, String) {
    match raw.rfind('/') {
        Some(i) => (raw[..i].to_string(), raw[i + 1..].to_string()),
        None => (String::new(), raw.to_string()),
    }
}

fn stem_of(file_name: &str) -> &str {
    match file_name.rfind('.') {
        Some(i) => &file_name[..i],
        None => file_name,
    }
}

/// File name component of a collection-relative path (never a path).
fn file_basename(raw: &str) -> &str {
    raw.rsplit('/').next().unwrap_or(raw)
}

struct Candidate {
    raw: String,
    norm: String,
    size: u64,
    mtime_ns: i128,
}

struct ParsedFile {
    raw: String,
    norm: String,
    size: u64,
    mtime_ns: i64,
    fingerprint: String,
    content_hash: String,
    format: FileFormat,
    metadata: RawMetadata,
    cover: Option<lgl_formats::Cover>,
}

/// Static dispatch: the handler trait has generic methods (streaming without
/// boxing), so a registry enum stands in for trait objects.
enum Handler {
    Epub(EpubHandler),
    Mobi(MobiHandler),
}

fn handler_for(format: FileFormat, limits: &ParseLimits) -> Handler {
    match format {
        FileFormat::Epub => Handler::Epub(EpubHandler::new(limits.clone())),
        FileFormat::Mobi | FileFormat::Azw3 => Handler::Mobi(MobiHandler::new(limits.clone())),
    }
}

impl Handler {
    fn extract_metadata<R: Read + Seek>(&self, src: &mut R) -> Result<RawMetadata, FormatError> {
        match self {
            Handler::Epub(h) => h.extract_metadata(src),
            Handler::Mobi(h) => h.extract_metadata(src),
        }
    }

    fn extract_cover<R: Read + Seek>(
        &self,
        src: &mut R,
    ) -> Result<Option<lgl_formats::Cover>, FormatError> {
        match self {
            Handler::Epub(h) => h.extract_cover(src),
            Handler::Mobi(h) => h.extract_cover(src),
        }
    }
}

fn format_of(raw: &str) -> Option<FileFormat> {
    raw.rsplit('.').next().and_then(FileFormat::from_extension)
}

/// Content-based format detection: magic bytes win over the extension.
/// A file whose extension lies (renamed across formats) is still parsed as
/// what it actually is; unrecognized bytes are skipped, never guessed.
fn detect_format(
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

/// Walk the tree. Returns candidates plus whether the walk itself was clean.
/// Enumeration only: every security decision happens in `fs` calls.
fn discover(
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
        let rel = match entry.path().strip_prefix(root) {
            Ok(p) => p,
            Err(_) => {
                rep.warnings
                    .push(format!("path escapes root: {}", entry.path().display()));
                walk_ok = false;
                continue;
            }
        };
        let raw = match rel.to_str() {
            Some(s) => s.replace('\\', "/"),
            None => {
                rep.warnings.push("skipped non-UTF8 file name".to_string());
                continue;
            }
        };
        if raw.is_empty() {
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

pub async fn scan_collection(
    db: &Db,
    collection_name: &str,
    opts: &ScanOptions,
) -> Result<ScanReport, ScanError> {
    let coll = db.get_collection_by_name(collection_name).await?;
    let root = PathBuf::from(&coll.root_path);
    if !root.is_dir() {
        return Ok(ScanReport {
            collection: coll.name,
            outcome: ScanOutcome::Aborted,
            generation: 0,
            warnings: vec![format!(
                "collection root {} is missing or not a directory; nothing marked missing",
                root.display()
            )],
            ..Default::default()
        });
    }
    let fs =
        open_collection(&root, coll.follow_symlinks).map_err(|e| ScanError::Io(e.to_string()))?;
    let generation = match db.claim_scan(coll.id).await {
        Err(StorageError::Conflict(_)) => return Err(ScanError::LockHeld),
        r => r?,
    };
    let rep = run_scan(db, &coll, &*fs, opts, generation).await;
    match rep {
        Ok(mut rep) => {
            if !(rep.outcome.may_mark_missing() || rep.warnings.is_empty()) {
                rep.outcome = ScanOutcome::CompletedWithWarnings;
            }
            db.release_scan(coll.id, rep.outcome.as_str()).await?;
            Ok(rep)
        }
        Err(e) => {
            db.release_scan(coll.id, ScanOutcome::Failed.as_str())
                .await
                .ok();
            Err(e)
        }
    }
}

struct ExistingMaps {
    by_raw: HashMap<String, BookFileRow>,
    by_norm: HashMap<String, i64>,
}

async fn run_scan(
    db: &Db,
    coll: &lgl_storage::CollectionRow,
    fs: &dyn SecureCollectionFs,
    opts: &ScanOptions,
    generation: i64,
) -> Result<ScanReport, ScanError> {
    let mut rep = ScanReport {
        collection: coll.name.clone(),
        outcome: ScanOutcome::Completed,
        generation,
        ..Default::default()
    };
    let (candidates, walk_ok) = discover(
        Path::new(&coll.root_path),
        fs,
        &opts.ignore_patterns,
        &mut rep,
    );
    if !walk_ok {
        rep.outcome = ScanOutcome::CompletedWithWarnings;
    }

    let rows = db.list_files_by_collection(coll.id).await?;
    let mut existing = ExistingMaps {
        by_raw: HashMap::new(),
        by_norm: HashMap::new(),
    };
    for row in rows {
        existing.by_norm.insert(row.rel_path_norm.clone(), row.id);
        existing.by_raw.insert(row.rel_path_raw.clone(), row);
    }

    // Every persist below lands in one transaction together with its
    // outbox events; a crash before commit leaves no partial state.
    let mut tx = db.transaction().await?;
    tx.outbox_emit(
        "scan.started",
        &format!(
            "{{\"collection_id\":{},\"generation\":{generation}}}",
            coll.id
        ),
    )
    .await?;

    // (raw, row) for files whose content changed or which reappeared.
    let mut seen: HashSet<String> = HashSet::new();
    // New files needing books, with parsed metadata.
    let mut fresh: Vec<ParsedFile> = Vec::new();

    for cand in &candidates {
        // Collision against a *different* stored path with the same norm.
        if let Some(other_id) = existing.by_norm.get(&cand.norm) {
            let other = existing.by_raw.values().find(|r| r.id == *other_id);
            if other.map(|r| r.rel_path_raw.as_str()) != Some(cand.raw.as_str()) {
                rep.warnings.push(format!(
                    "unicode collision, skipping {} (collides with stored path)",
                    cand.raw
                ));
                rep.outcome = ScanOutcome::CompletedWithWarnings;
                continue;
            }
        }
        match existing.by_raw.get(&cand.raw) {
            None => {
                // New file: fingerprint first.
                let mut opened = match fs.open_read(&RelativePath {
                    raw: cand.raw.clone(),
                    norm: cand.norm.clone(),
                }) {
                    Ok(o) => o,
                    Err(FsError::NotFound) => continue,
                    Err(e) => {
                        rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
                        rep.outcome = ScanOutcome::CompletedWithWarnings;
                        continue;
                    }
                };
                let fp = match fingerprint(&mut opened, cand.size) {
                    Ok(f) => f,
                    Err(e) => {
                        rep.warnings
                            .push(format!("cannot fingerprint {}: {e}", cand.raw));
                        rep.outcome = ScanOutcome::CompletedWithWarnings;
                        continue;
                    }
                };
                match parse_new(fs, cand, &fp, opts, &mut rep).await? {
                    Some(p) => fresh.push(p),
                    None => {
                        // Parse failed or deferred: leave untracked so the
                        // next scan retries. Not counted as seen.
                    }
                }
            }
            Some(row) => {
                seen.insert(cand.raw.clone());
                if row.status == "missing" {
                    // Reappeared: treat as changed.
                    refresh_changed(&mut tx, fs, row, cand, opts, &mut rep, true).await?;
                } else if opts.deep
                    || row.size != cand.size as i64
                    || row.mtime_ns != cand.mtime_ns as i64
                {
                    refresh_changed(&mut tx, fs, row, cand, opts, &mut rep, false).await?;
                } else {
                    tx.touch_file(row.id).await?;
                }
            }
        }
    }

    // Move detection: vanished present files vs fresh files by fingerprint.
    let vanished: Vec<BookFileRow> = existing
        .by_raw
        .values()
        .filter(|r| r.status == "present" && !seen.contains(&r.rel_path_raw))
        .cloned()
        .collect();
    let mut vanished_by_fp: HashMap<String, Vec<BookFileRow>> = HashMap::new();
    for row in vanished {
        vanished_by_fp
            .entry(row.fingerprint.clone())
            .or_default()
            .push(row);
    }
    let mut still_fresh = Vec::new();
    let mut moved_ids: HashSet<i64> = HashSet::new();
    for p in fresh {
        // A vanished row with the same fingerprint is a move candidate.
        // parse_new already hashed the new bytes, so confirmation against
        // a stored hash is a pure comparison: no extra I/O. (Rows without
        // a stored hash match on the fingerprint alone; the fresh full
        // hash is stored below so the *next* move confirms against it.)
        let mut moved = false;
        if let Some(cands) = vanished_by_fp.get_mut(&p.fingerprint)
            && let Some(pos) = cands
                .iter()
                .position(|v| v.content_hash.as_ref().is_none_or(|h| h == &p.content_hash))
        {
            let v = cands.remove(pos);
            tx.update_file_paths(v.id, &p.raw, &p.norm).await?;
            tx.refresh_file(v.id, p.size as i64, p.mtime_ns, &p.fingerprint)
                .await?;
            tx.set_file_hash(v.id, &p.content_hash).await?;
            tx.outbox_emit(
                "file.moved",
                &format!(
                    "{{\"file_id\":{},\"book_id\":{},\"from\":{:?},\"to\":{:?}}}",
                    v.id, v.book_id, v.rel_path_raw, p.raw
                ),
            )
            .await?;
            rep.moved += 1;
            moved_ids.insert(v.id);
            seen.insert(p.raw.clone());
            moved = true;
        }
        if !moved {
            still_fresh.push(p);
        }
    }

    // Group truly-new files. Exact-hash duplicates (same scan batch or
    // already stored) join the existing book; sibling files (same dir +
    // stem) share one new book.
    let mut batch_books: HashMap<String, i64> = HashMap::new();
    let mut groups: HashMap<(String, String), Vec<ParsedFile>> = HashMap::new();
    for p in still_fresh {
        if let Some(&bid) = batch_books.get(&p.content_hash) {
            let row = tx
                .insert_file(
                    bid,
                    coll.id,
                    &p.raw,
                    &p.norm,
                    p.format.as_str(),
                    p.size as i64,
                    p.mtime_ns,
                    &p.fingerprint,
                    Some(&p.content_hash),
                )
                .await?;
            rep.added += 1;
            tx.outbox_emit("file.added", &file_payload(row.id, bid))
                .await?;
            continue;
        }
        if let Some(d) = tx
            .find_present_by_hash(coll.id, &p.content_hash)
            .await?
            .first()
        {
            let bid = d.book_id;
            let row = tx
                .insert_file(
                    bid,
                    coll.id,
                    &p.raw,
                    &p.norm,
                    p.format.as_str(),
                    p.size as i64,
                    p.mtime_ns,
                    &p.fingerprint,
                    Some(&p.content_hash),
                )
                .await?;
            batch_books.insert(p.content_hash.clone(), bid);
            rep.added += 1;
            tx.outbox_emit("file.added", &file_payload(row.id, bid))
                .await?;
            continue;
        }
        let (parent, file) = split_parent_stem(&p.raw);
        let key = (
            norm_path(&parent).to_lowercase(),
            norm_path(stem_of(&file)).to_lowercase(),
        );
        groups.entry(key).or_default().push(p);
    }
    for files in groups.into_values() {
        // Prefer EPUB metadata, then MOBI, then AZW3.
        let mut files = files;
        files.sort_by_key(|f| match f.format {
            lgl_core::FileFormat::Epub => 0,
            lgl_core::FileFormat::Mobi => 1,
            lgl_core::FileFormat::Azw3 => 2,
        });
        // Recheck: an identical file may have been committed earlier in this
        // same scan (different sibling group, same bytes).
        let mut new_files = Vec::new();
        for f in files {
            if let Some(&bid) = batch_books.get(&f.content_hash) {
                let row = tx
                    .insert_file(
                        bid,
                        coll.id,
                        &f.raw,
                        &f.norm,
                        f.format.as_str(),
                        f.size as i64,
                        f.mtime_ns,
                        &f.fingerprint,
                        Some(&f.content_hash),
                    )
                    .await?;
                rep.added += 1;
                tx.outbox_emit("file.added", &file_payload(row.id, bid))
                    .await?;
            } else if let Some(d) = tx
                .find_present_by_hash(coll.id, &f.content_hash)
                .await?
                .first()
            {
                let bid = d.book_id;
                let row = tx
                    .insert_file(
                        bid,
                        coll.id,
                        &f.raw,
                        &f.norm,
                        f.format.as_str(),
                        f.size as i64,
                        f.mtime_ns,
                        &f.fingerprint,
                        Some(&f.content_hash),
                    )
                    .await?;
                batch_books.insert(f.content_hash.clone(), bid);
                rep.added += 1;
                tx.outbox_emit("file.added", &file_payload(row.id, bid))
                    .await?;
            } else {
                new_files.push(f);
            }
        }
        if new_files.is_empty() {
            continue;
        }
        let book_id = create_book_with_files(&mut tx, coll.id, &new_files, opts, &mut rep).await?;
        for f in &new_files {
            batch_books.insert(f.content_hash.clone(), book_id);
        }
    }

    // Missing: only on a fully clean scan.
    if rep.outcome.may_mark_missing() {
        let missing_ids: Vec<i64> = existing
            .by_raw
            .values()
            .filter(|r| r.status == "present" && !seen.contains(&r.rel_path_raw))
            .filter(|r| !moved_ids.contains(&r.id))
            .map(|r| r.id)
            .collect();
        rep.missing = tx.mark_missing(&missing_ids).await? as usize;
        for id in &missing_ids {
            let book_id = existing
                .by_raw
                .values()
                .find(|r| r.id == *id)
                .map(|r| r.book_id)
                .unwrap_or(0);
            tx.outbox_emit("file.missing", &file_payload(*id, book_id))
                .await?;
        }
    }

    tx.outbox_emit(
        "scan.finished",
        &format!(
            "{{\"collection_id\":{},\"generation\":{},\"outcome\":{:?},\"added\":{},\"updated\":{},\"moved\":{},\"missing\":{},\"restored\":{}}}",
            coll.id, generation, rep.outcome.as_str(), rep.added, rep.updated, rep.moved, rep.missing, rep.restored
        ),
    )
    .await?;
    tx.commit().await?;

    Ok(rep)
}

/// Parse a brand-new file. Returns None when the file must be retried later
/// (parse failure). DRM files get a stub entry so they are not retried.
async fn parse_new(
    fs: &dyn SecureCollectionFs,
    cand: &Candidate,
    fp: &str,
    opts: &ScanOptions,
    rep: &mut ScanReport,
) -> Result<Option<ParsedFile>, ScanError> {
    let mut opened = fs
        .open_read(&RelativePath {
            raw: cand.raw.clone(),
            norm: cand.norm.clone(),
        })
        .map_err(ScanError::from)?;
    let format = match detect_format(&mut opened, &cand.raw, &opts.parse_limits) {
        Some(f) => f,
        None => {
            rep.warnings
                .push(format!("unrecognized file format: {}", cand.raw));
            return Ok(None);
        }
    };
    let handler = handler_for(format, &opts.parse_limits);
    let parsed = match handler.extract_metadata(&mut opened) {
        Ok(md) => md,
        Err(FormatError::Drm) => {
            rep.warnings
                .push(format!("DRM-protected, metadata skipped: {}", cand.raw));
            RawMetadata {
                title: None,
                creators: Vec::new(),
                language: None,
                publisher: None,
                description: None,
                identifiers: Vec::new(),
                subjects: Vec::new(),
                series: None,
                series_index: None,
            }
        }
        Err(e) => {
            rep.warnings.push(format!("cannot parse {}: {e}", cand.raw));
            return Ok(None);
        }
    };
    let cover = match handler.extract_cover(&mut opened) {
        Ok(c) => c,
        Err(e) => {
            rep.warnings
                .push(format!("cover failed for {}: {e}", cand.raw));
            None
        }
    };
    // Fresh handle for hashing (parse consumed the stream position).
    let mut opened = fs
        .open_read(&RelativePath {
            raw: cand.raw.clone(),
            norm: cand.norm.clone(),
        })
        .map_err(ScanError::from)?;
    let hash = full_hash(&mut opened)?;
    Ok(Some(ParsedFile {
        raw: cand.raw.clone(),
        norm: cand.norm.clone(),
        size: cand.size,
        mtime_ns: cand.mtime_ns as i64,
        fingerprint: fp.to_string(),
        content_hash: hash,
        format,
        metadata: parsed,
        cover,
    }))
}

/// Minimal event payload: globally unique file id plus its book.
/// Subscribers resolve collections through the file row.
fn file_payload(file_id: i64, book_id: i64) -> String {
    format!("{{\"file_id\":{file_id},\"book_id\":{book_id}}}")
}

/// Re-parse a changed or reappeared file and update its book.
#[allow(clippy::too_many_arguments)]
async fn refresh_changed(
    tx: &mut Tx<'_>,
    fs: &dyn SecureCollectionFs,
    row: &BookFileRow,
    cand: &Candidate,
    opts: &ScanOptions,
    rep: &mut ScanReport,
    restored: bool,
) -> Result<(), ScanError> {
    let mut opened = match fs.open_read(&RelativePath {
        raw: cand.raw.clone(),
        norm: cand.norm.clone(),
    }) {
        Ok(o) => o,
        Err(FsError::NotFound) => return Ok(()),
        Err(e) => {
            rep.warnings.push(format!("cannot open {}: {e}", cand.raw));
            rep.outcome = ScanOutcome::CompletedWithWarnings;
            return Ok(());
        }
    };
    let format = match detect_format(&mut opened, &cand.raw, &opts.parse_limits) {
        Some(f) => f,
        None => {
            rep.warnings
                .push(format!("unrecognized file format: {}", cand.raw));
            return Ok(());
        }
    };
    let handler = handler_for(format, &opts.parse_limits);
    let fp = fingerprint(&mut opened, cand.size)?;
    let parsed = match handler.extract_metadata(&mut opened) {
        Ok(md) => md,
        Err(FormatError::Drm) => {
            rep.warnings
                .push(format!("DRM-protected, metadata skipped: {}", cand.raw));
            return Ok(());
        }
        Err(e) => {
            rep.warnings.push(format!("cannot parse {}: {e}", cand.raw));
            return Ok(());
        }
    };
    // Hash the fresh bytes for future move/duplicate confirmation.
    let mut opened = fs
        .open_read(&RelativePath {
            raw: cand.raw.clone(),
            norm: cand.norm.clone(),
        })
        .map_err(ScanError::from)?;
    let hash = full_hash(&mut opened)?;
    let book = tx.get_book(row.book_id).await?;
    let title = parsed
        .title
        .clone()
        .unwrap_or_else(|| stem_of(file_basename(&cand.raw)).to_string());
    tx.update_book_metadata(
        book.id,
        &title,
        &sort_key(&title),
        parsed.series.as_deref(),
        parsed.series_index,
        parsed.publisher.as_deref(),
        parsed.language.as_deref(),
        parsed.description.as_deref(),
    )
    .await?;
    link_metadata(&mut *tx, book.id, &parsed).await?;
    tx.refresh_file(row.id, cand.size as i64, cand.mtime_ns as i64, &fp)
        .await?;
    if row.format != format.as_str() {
        tx.update_file_format(row.id, format.as_str()).await?;
    }
    tx.set_file_hash(row.id, &hash).await?;
    if restored {
        tx.set_file_present(row.id).await?;
        tx.outbox_emit("file.restored", &file_payload(row.id, book.id))
            .await?;
        rep.restored += 1;
    } else {
        tx.outbox_emit("file.changed", &file_payload(row.id, book.id))
            .await?;
        rep.updated += 1;
    }
    if let Ok(Some(cover)) = handler.extract_cover(&mut opened) {
        let _ = store_cover(&mut *tx, &opts.cache_dir, book.id, row.id, &cover, rep).await;
    }
    Ok(())
}

async fn link_metadata(tx: &mut Tx<'_>, book_id: i64, md: &RawMetadata) -> Result<(), ScanError> {
    for (pos, creator) in md.creators.iter().enumerate() {
        if creator.trim().is_empty() {
            continue;
        }
        let aid = tx.ensure_author(creator.trim()).await?;
        tx.link_author(book_id, aid, pos as i64).await?;
    }
    for (scheme, value) in &md.identifiers {
        if !value.trim().is_empty() {
            tx.insert_identifier(book_id, scheme.trim(), value.trim())
                .await?;
        }
    }
    for tag in &md.subjects {
        if tag.trim().is_empty() {
            continue;
        }
        let tid = tx.ensure_tag(tag.trim()).await?;
        tx.link_tag(book_id, tid).await?;
    }
    Ok(())
}

async fn store_cover(
    tx: &mut Tx<'_>,
    cache_dir: &Path,
    book_id: i64,
    file_id: i64,
    cover: &lgl_formats::Cover,
    rep: &mut ScanReport,
) -> Result<(), ScanError> {
    let hex = blake3::hash(&cover.bytes).to_hex().to_string();
    let name = format!("{hex}.png");
    if let Err(e) = std::fs::create_dir_all(cache_dir) {
        rep.warnings.push(format!("cover cache unavailable: {e}"));
        return Ok(());
    }
    let path = cache_dir.join(&name);
    if let Err(e) = std::fs::write(&path, &cover.bytes) {
        rep.warnings.push(format!("cover write failed: {e}"));
        return Ok(());
    }
    tx.upsert_asset(book_id, "cover", "orig", &name, Some(file_id))
        .await?;
    Ok(())
}

async fn create_book_with_files(
    tx: &mut Tx<'_>,
    collection_id: i64,
    files: &[ParsedFile],
    opts: &ScanOptions,
    rep: &mut ScanReport,
) -> Result<i64, ScanError> {
    let best = &files[0];
    let title = best
        .metadata
        .title
        .clone()
        .unwrap_or_else(|| stem_of(file_basename(&best.raw)).to_string());
    let book = tx
        .insert_book(
            &title,
            &sort_key(&title),
            best.metadata.series.as_deref(),
            best.metadata.series_index,
            best.metadata.publisher.as_deref(),
            best.metadata.language.as_deref(),
            best.metadata.description.as_deref(),
        )
        .await?;
    link_metadata(&mut *tx, book.id, &best.metadata).await?;
    tx.outbox_emit("book.created", &format!("{{\"book_id\":{}}}", book.id))
        .await?;
    for f in files {
        let row = tx
            .insert_file(
                book.id,
                collection_id,
                &f.raw,
                &f.norm,
                f.format.as_str(),
                f.size as i64,
                f.mtime_ns,
                &f.fingerprint,
                Some(&f.content_hash),
            )
            .await?;
        tx.outbox_emit("file.added", &file_payload(row.id, book.id))
            .await?;
        if let Some(cover) = &f.cover {
            let _ = store_cover(&mut *tx, &opts.cache_dir, book.id, row.id, cover, rep).await;
        }
        link_metadata(&mut *tx, book.id, &f.metadata).await?;
        rep.added += 1;
    }
    Ok(book.id)
}

// Re-exported for the CLI.
pub use lgl_storage::CollectionRow;

#[cfg(test)]
mod tests {
    use super::*;
    use lgl_core::CollectionMode;

    fn test_opts(cache: &Path) -> ScanOptions {
        ScanOptions {
            deep: false,
            ignore_patterns: Vec::new(),
            cache_dir: cache.to_path_buf(),
            parse_limits: ParseLimits::default(),
        }
    }

    async fn test_setup() -> (tempfile::TempDir, Db, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        let cache = dir.path().join("cache");
        let db = Db::open(&dir.path().join("lib.sqlite")).await.unwrap();
        db.create_collection(
            "main",
            root.to_str().unwrap(),
            CollectionMode::Readonly,
            false,
            None,
        )
        .await
        .unwrap();
        (dir, db, root, cache)
    }

    fn sample_epub(title: &str, creator: &str, marker: &str) -> Vec<u8> {
        let container = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;
        let opf = format!(
            r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>{title}</dc:title>
    <dc:creator>{creator}</dc:creator>
    <dc:language>en</dc:language>
    <dc:subject>Adventure</dc:subject>
  </metadata>
  <manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="t"/></spine>
</package>"#
        );
        let xhtml = format!("<html><body>{marker}</body></html>");
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        for (name, data) in [
            ("mimetype", "application/epub+zip".as_bytes()),
            ("META-INF/container.xml", container.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/t.xhtml", xhtml.as_bytes()),
        ] {
            w.start_file(
                name,
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
            use std::io::Write as _;
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn sample_mobi(title: &str, marker: &str) -> Vec<u8> {
        // Minimal valid PDB+MOBI. Title carries the seed so contents differ.
        let mut b = vec![0u8; 512];
        let name = format!("{title} {marker}");
        let nb = name.as_bytes();
        let n = nb.len().min(31);
        b[0..n].copy_from_slice(&nb[..n]);
        b[60..64].copy_from_slice(b"BOOK");
        b[64..68].copy_from_slice(b"MOBI");
        b[76..78].copy_from_slice(&1u16.to_be_bytes());
        b[78..82].copy_from_slice(&128u32.to_be_bytes());
        let r = 128;
        b[r..r + 2].copy_from_slice(&1u16.to_be_bytes());
        b[r + 16..r + 20].copy_from_slice(b"MOBI");
        let m = r + 16;
        b[m + 4..m + 8].copy_from_slice(&0xE8u32.to_be_bytes());
        b[m + 8..m + 12].copy_from_slice(&2u32.to_be_bytes());
        b[m + 12..m + 16].copy_from_slice(&65001u32.to_be_bytes());
        let title_b = format!("{title}-{marker}");
        let tb = title_b.as_bytes();
        let tpos = 200;
        b[tpos..tpos + tb.len()].copy_from_slice(tb);
        b[m + 0x54..m + 0x58].copy_from_slice(&72u32.to_be_bytes());
        b[m + 0x58..m + 0x5C].copy_from_slice(&(tb.len() as u32).to_be_bytes());
        b[m + 0x5C..m + 0x60].copy_from_slice(&9u32.to_be_bytes());
        b
    }

    fn sample_file(name: &str, title: &str, creator: &str, marker: &str) -> Vec<u8> {
        if name.ends_with(".epub") {
            sample_epub(title, creator, marker)
        } else {
            sample_mobi(title, marker)
        }
    }

    fn write(root: &Path, rel: &str, bytes: &[u8]) {
        let p = root.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(p, bytes).unwrap();
    }

    async fn scan(db: &Db, cache: &Path) -> ScanReport {
        let mut opts = test_opts(cache);
        opts.cache_dir = cache.to_path_buf();
        scan_collection(db, "main", &opts).await.unwrap()
    }

    #[tokio::test]
    async fn only_completed_marks_missing() {
        assert!(ScanOutcome::Completed.may_mark_missing());
        assert!(!ScanOutcome::CompletedWithWarnings.may_mark_missing());
    }

    #[tokio::test]
    async fn scan_emits_outbox_events_atomically() {
        let (_d, db, root, cache) = test_setup().await;
        write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
        let r1 = scan(&db, &cache).await;
        assert_eq!(r1.outcome, ScanOutcome::Completed);
        let events = db.outbox_claim(100, 60, "test").await.unwrap();
        let topics: Vec<&str> = events.iter().map(|e| e.topic.as_str()).collect();
        assert!(topics.contains(&"scan.started"), "{topics:?}");
        assert!(topics.contains(&"scan.finished"), "{topics:?}");
        assert!(topics.contains(&"book.created"), "{topics:?}");
        assert!(topics.contains(&"file.added"), "{topics:?}");
        for e in &events {
            db.outbox_ack(e.id).await.unwrap();
        }
        // Second scan: no changes, but lifecycle events still bracket it.
        let r2 = scan(&db, &cache).await;
        assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
        let events = db.outbox_claim(100, 60, "test").await.unwrap();
        let topics: Vec<&str> = events.iter().map(|e| e.topic.as_str()).collect();
        assert_eq!(topics, vec!["scan.started", "scan.finished"]);
    }

    #[tokio::test]
    async fn scan_adds_and_converges() {
        let (_d, db, root, cache) = test_setup().await;
        write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
        write(&root, "sub/b.epub", &sample_epub("B", "Auth", "two"));
        let r1 = scan(&db, &cache).await;
        assert_eq!(r1.outcome, ScanOutcome::Completed);
        assert_eq!(r1.added, 2);
        let r2 = scan(&db, &cache).await;
        assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
    }

    #[tokio::test]
    async fn metadata_less_file_in_subdirectory_stores_bare_stem_title() {
        let (_d, db, root, cache) = test_setup().await;
        write(
            &root,
            "sub/no-metadata.epub",
            &sample_epub("", "Auth", "nomd"),
        );
        let r1 = scan(&db, &cache).await;
        assert_eq!(r1.added, 1);
        let rows = db.list_files_by_collection(1).await.unwrap();
        assert_eq!(rows.len(), 1);
        let book = db.get_book(rows[0].book_id).await.unwrap();
        assert_eq!(book.title, "no-metadata");
    }

    #[tokio::test]
    async fn rename_preserves_book_identity() {
        let (_d, db, root, cache) = test_setup().await;
        write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
        scan(&db, &cache).await;
        let before = db.list_files_by_collection(1).await.unwrap();
        assert_eq!(before.len(), 1);
        let book_id = before[0].book_id;
        std::fs::rename(root.join("a.epub"), root.join("renamed.epub")).unwrap();
        let r = scan(&db, &cache).await;
        assert_eq!(r.moved, 1);
        assert_eq!(r.added, 0);
        let after = db.list_files_by_collection(1).await.unwrap();
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].book_id, book_id);
        assert_eq!(after[0].rel_path_raw, "renamed.epub");
        // The moved row must not be marked missing in the same scan.
        assert_eq!(after[0].status, "present");
    }

    #[tokio::test]
    async fn exact_duplicate_links_same_book() {
        let (_d, db, root, cache) = test_setup().await;
        let bytes = sample_epub("A", "Auth", "one");
        write(&root, "a.epub", &bytes);
        write(&root, "sub/copy.epub", &bytes);
        let r = scan(&db, &cache).await;
        assert_eq!(r.added, 2);
        let rows = db.list_files_by_collection(1).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].book_id, rows[1].book_id);
    }

    #[tokio::test]
    async fn missing_marked_only_when_completed() {
        let (_d, db, root, cache) = test_setup().await;
        write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
        write(&root, "gone.epub", &sample_epub("G", "Auth", "two"));
        scan(&db, &cache).await;
        // Clean delete -> Completed -> marked missing.
        std::fs::remove_file(root.join("gone.epub")).unwrap();
        let r = scan(&db, &cache).await;
        assert_eq!(r.outcome, ScanOutcome::Completed);
        assert_eq!(r.missing, 1);
        // Now introduce a unicode collision (warning) and delete another file:
        // the scan warns and must NOT mark missing.
        std::fs::remove_file(root.join("a.epub")).unwrap();
        write(&root, "a.epub", &sample_epub("A2", "Auth", "three"));
        write(&root, "sub/b.epub", &sample_epub("B", "Auth", "four"));
        let r = scan(&db, &cache).await;
        // a.epub changed content (update), sub/b.epub is new (add).
        assert_eq!(r.added, 1);
        assert_eq!(r.updated, 1);
        std::fs::write(root.join("caf\u{e9}.epub"), sample_epub("C", "A", "x")).unwrap();
        std::fs::write(root.join("cafe\u{301}.epub"), sample_epub("C", "A", "x")).unwrap();
        std::fs::remove_file(root.join("sub/b.epub")).unwrap();
        let r = scan(&db, &cache).await;
        assert_eq!(r.outcome, ScanOutcome::CompletedWithWarnings);
        assert!(!r.warnings.is_empty());
        let rows = db.list_files_by_collection(1).await.unwrap();
        let b = rows
            .iter()
            .find(|x| x.rel_path_raw == "sub/b.epub")
            .unwrap();
        assert_eq!(b.status, "present", "must not mark missing on warning scan");
    }

    #[tokio::test]
    async fn restored_file_is_reindexed() {
        let (_d, db, root, cache) = test_setup().await;
        write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
        scan(&db, &cache).await;
        std::fs::remove_file(root.join("a.epub")).unwrap();
        assert_eq!(scan(&db, &cache).await.missing, 1);
        write(&root, "a.epub", &sample_epub("A2", "Auth", "changed"));
        let r = scan(&db, &cache).await;
        assert_eq!(r.restored, 1);
        let rows = db.list_files_by_collection(1).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, "present");
    }

    #[tokio::test]
    async fn symlink_is_skipped() {
        let (_d, db, root, cache) = test_setup().await;
        write(&root, "a.epub", &sample_epub("A", "Auth", "one"));
        #[cfg(unix)]
        std::os::unix::fs::symlink("a.epub", root.join("link.epub")).unwrap();
        let r = scan(&db, &cache).await;
        assert_eq!(r.added, 1);
        assert!(r.warnings.iter().any(|w| w.contains("link.epub")));
    }

    #[cfg(test)]
    mod property_tests {
        use super::*;
        use proptest::prelude::*;

        const NAMES: &[&str] = &[
            "a.epub",
            "b.epub",
            "c.mobi",
            "sub/d.epub",
            "sub/e.epub",
            "f.azw3",
            "g.epub",
            "sub/h.mobi",
        ];

        #[derive(Debug, Clone)]
        enum Op {
            Create { name_idx: usize, seed: u64 },
            Delete { name_idx: usize },
            Rename { from_idx: usize, to_idx: usize },
        }

        fn op_strategy() -> impl Strategy<Value = Op> {
            prop_oneof![
                (0..NAMES.len(), any::<u64>()).prop_map(|(n, s)| Op::Create {
                    name_idx: n,
                    seed: s
                }),
                (0..NAMES.len()).prop_map(|n| Op::Delete { name_idx: n }),
                (0..NAMES.len(), 0..NAMES.len()).prop_map(|(a, b)| Op::Rename {
                    from_idx: a,
                    to_idx: b
                }),
            ]
        }

        fn apply_op(root: &Path, op: &Op) {
            match op {
                Op::Create { name_idx, seed } => {
                    let name = NAMES[name_idx % NAMES.len()];
                    let bytes =
                        sample_file(name, &format!("T{seed}"), "Auth", &format!("body-{seed}"));
                    write(root, name, &bytes);
                }
                Op::Delete { name_idx } => {
                    let _ = std::fs::remove_file(root.join(NAMES[name_idx % NAMES.len()]));
                }
                Op::Rename { from_idx, to_idx } => {
                    let _ = std::fs::rename(
                        root.join(NAMES[from_idx % NAMES.len()]),
                        root.join(NAMES[to_idx % NAMES.len()]),
                    );
                }
            }
        }

        fn fs_norms(root: &Path) -> HashSet<String> {
            let mut out = HashSet::new();
            let walker = ignore::WalkBuilder::new(root)
                .hidden(false)
                .git_ignore(false)
                .ignore(false)
                .git_exclude(false)
                .parents(false)
                .follow_links(false)
                .build();
            for e in walker.flatten() {
                if e.depth() == 0 || e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    continue;
                }
                let rel = e.path().strip_prefix(root).unwrap();
                let raw = match rel.to_str() {
                    Some(s) => s.replace('\\', "/"),
                    None => continue,
                };
                if format_of(&raw).is_some() {
                    out.insert(norm_path(&raw));
                }
            }
            out
        }

        proptest! {
            #![proptest_config(ProptestConfig::with_cases(48))]
            #[test]
            fn scan_converges(ops in prop::collection::vec(op_strategy(), 0..10)) {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async {
                    let (_d, db, root, cache) = test_setup().await;
                    for op in &ops {
                        apply_op(&root, op);
                    }
                    let opts = test_opts(&cache);
                    let r1 = scan_collection(&db, "main", &opts).await.unwrap();
                    assert_eq!(r1.outcome, ScanOutcome::Completed, "warnings: {:?}", r1.warnings);
                    let r2 = scan_collection(&db, "main", &opts).await.unwrap();
                    assert_eq!((r2.added, r2.updated, r2.moved, r2.missing), (0, 0, 0, 0));
                    // DB present set matches the filesystem.
                    let rows = db.list_files_by_collection(1).await.unwrap();
                    let db_set: HashSet<String> = rows
                        .iter()
                        .filter(|r| r.status == "present")
                        .map(|r| r.rel_path_norm.clone())
                        .collect();
                    assert_eq!(db_set, fs_norms(&root));
                    // Same content lives in one book.
                    let mut by_hash: HashMap<String, i64> = HashMap::new();
                    for r in rows.iter().filter(|r| r.status == "present") {
                        if let Some(h) = &r.content_hash
                            && let Some(prev) = by_hash.insert(h.clone(), r.book_id) {
                                assert_eq!(prev, r.book_id, "hash {h} split across books");
                            }
                    }
                });
            }
        }
    }
}

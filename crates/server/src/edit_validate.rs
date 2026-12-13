//! Patch validation + Calibre-lock guards + edit-time loads.

use axum::http::StatusCode;
use axum::response::Response;

use crate::dto_edit::BookPatch;
use crate::errors::{internal_error, locked_field_response, problem};

/// Fields the patch touches. `is_some()` counts both Set
/// (`Some(Some(v))`) and Clear (`Some(None)`, JSON `null`) as present;
/// only `None` (key absent) counts as untouched. This is the
/// empty-patch rule: `{}` is empty, `{"publisher": null}` is not.
pub(crate) fn patched_field_names(patch: &BookPatch) -> Vec<&'static str> {
    let mut out = Vec::new();
    if patch.title.is_some() {
        out.push("title");
    }
    if patch.series.is_some() {
        out.push("series");
    }
    if patch.series_index.is_some() {
        out.push("series_index");
    }
    if patch.publisher.is_some() {
        out.push("publisher");
    }
    if patch.pubdate.is_some() {
        out.push("pubdate");
    }
    if patch.language.is_some() {
        out.push("language");
    }
    if patch.description.is_some() {
        out.push("description");
    }
    if patch.source_rating.is_some() {
        out.push("source_rating");
    }
    if patch.authors.is_some() {
        out.push("authors");
    }
    if patch.tags.is_some() {
        out.push("tags");
    }
    if patch.identifiers.is_some() {
        out.push("identifiers");
    }
    out
}

pub(crate) fn validate_patch(patch: &BookPatch) -> Result<(), Response> {
    let invalid = || {
        problem(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "invalid metadata patch",
        )
    };
    // Empty-patch rule: an explicit-null patch is real intent, NOT
    // empty. `patched_field_names` uses `is_some()`, so `Some(None)`
    // (JSON `null` = clear, see `dto_edit::deserialize_opt_opt`)
    // counts as present; only a patch with every field `== None`
    // (no key present, e.g. `{}`) is empty and 400s. `{"publisher": null}`
    // clears and returns 200.
    if patched_field_names(patch).is_empty() {
        return Err(invalid());
    }
    let max = lgl_formats::ParseLimits::default().max_field_len;
    // Descriptions are exempt from the tightened plain-text cap (see
    // `ParseLimits::max_description_len`): sanitized HTML blurbs are a
    // different shape than titles/authors.
    let max_desc = lgl_formats::ParseLimits::default().max_description_len;
    // Wimpy bug class (fuzz-api-2): blank, whitespace-only and
    // control-only values must never become truthy stored text.
    // This closure is the single server-side text check for the
    // nullable scalars (title/relations/identifiers below use the
    // same control rule inline); it mirrors
    // `lgl_formats::clean_text_field`'s blank/control rule as a
    // rejection, matching the pre-existing title/authors policy.
    let check_str = |v: &str| -> Result<(), Response> {
        if v.len() > max || v.trim().is_empty() || v.chars().any(char::is_control) {
            Err(invalid())
        } else {
            Ok(())
        }
    };
    if let Some(title) = &patch.title {
        let title = title.trim();
        if title.is_empty() || title.len() > max || title.chars().any(char::is_control) {
            return Err(invalid());
        }
    }
    for value in [
        &patch.series,
        &patch.publisher,
        &patch.pubdate,
        &patch.language,
    ] {
        if let Some(Some(s)) = value {
            check_str(s)?;
        }
    }
    if let Some(Some(s)) = &patch.description
        && (s.len() > max_desc || s.trim().is_empty() || s.chars().any(char::is_control))
    {
        return Err(invalid());
    }
    if let Some(Some(idx)) = patch.series_index
        && !idx.is_finite()
    {
        return Err(invalid());
    }
    if let Some(Some(rating)) = patch.source_rating
        && !(0..=10).contains(&rating)
    {
        return Err(invalid());
    }
    // Relation fields: cap entry count (mirrors the formats layer's
    // per-field caps) and size per entry (same `max_field_len` as
    // scalars; identifier schemes use the parser's 128-byte cap).
    const MAX_RELATION_ENTRIES: usize = 100;
    for list in [&patch.authors, &patch.tags] {
        if let Some(Some(list)) = list {
            if list.len() > MAX_RELATION_ENTRIES {
                return Err(invalid());
            }
            for name in list {
                let name = name.trim();
                if name.is_empty() || name.len() > max || name.chars().any(char::is_control) {
                    return Err(invalid());
                }
            }
        }
    }
    if let Some(Some(map)) = &patch.identifiers {
        if map.len() > MAX_RELATION_ENTRIES {
            return Err(invalid());
        }
        for (scheme, value) in map {
            let scheme = scheme.trim();
            let value = value.trim();
            if scheme.is_empty()
                || scheme.len() > 128
                || scheme.chars().any(char::is_control)
                || value.is_empty()
                || value.len() > max
                || value.chars().any(char::is_control)
            {
                return Err(invalid());
            }
        }
    }
    Ok(())
}

/// Whether the patch touches any Calibre-locked field. Aliases mirror
/// the importer exactly (e.g. `series_index` is also locked by `series`,
/// and editing `title` also rewrites the derived `title_sort`).
fn patch_touches_locked(patch: &BookPatch, locked: &std::collections::HashSet<String>) -> bool {
    use lgl_calibre::is_locked_field;
    if patch.title.is_some()
        && (is_locked_field(locked, &["title"]) || is_locked_field(locked, &["title_sort", "sort"]))
    {
        return true;
    }
    if patch.series.is_some() && is_locked_field(locked, &["series", "series_id"]) {
        return true;
    }
    if patch.series_index.is_some() && is_locked_field(locked, &["series_index", "series"]) {
        return true;
    }
    if patch.publisher.is_some() && is_locked_field(locked, &["publisher", "publisher_id"]) {
        return true;
    }
    if patch.pubdate.is_some() && is_locked_field(locked, &["pubdate", "pub_date", "date"]) {
        return true;
    }
    if patch.language.is_some() && is_locked_field(locked, &["language", "lang", "languages"]) {
        return true;
    }
    if patch.description.is_some()
        && is_locked_field(locked, &["description", "comments", "comment"])
    {
        return true;
    }
    if patch.source_rating.is_some() && is_locked_field(locked, &["rating", "source_rating"]) {
        return true;
    }
    if patch.authors.is_some() && is_locked_field(locked, &["authors", "author", "author_sort"]) {
        return true;
    }
    if patch.tags.is_some() && is_locked_field(locked, &["tags", "tag"]) {
        return true;
    }
    if patch.identifiers.is_some() {
        if is_locked_field(locked, &["identifiers", "identifier"]) {
            return true;
        }
        // The importer also skips `isbn`-scheme values when `isbn` is
        // locked; an HTTP identifiers edit that carries an isbn scheme
        // is therefore locked as well (mirror, do not widen).
        let carries_isbn = match &patch.identifiers {
            Some(Some(map)) => map.keys().any(|k| k.trim().eq_ignore_ascii_case("isbn")),
            _ => false,
        };
        if carries_isbn && is_locked_field(locked, &["isbn"]) {
            return true;
        }
    }
    false
}

/// Locked check, failing closed on a corrupt lock shape: an unreadable
/// lock list must never widen what an edit may overwrite. The importer
/// skips such books; edits refuse them.
pub(crate) fn locked_check(patch: &BookPatch, raw: &lgl_storage::BookRow) -> Result<(), Response> {
    let locked = match lgl_calibre::locked_field_names(&raw.metadata_locked_json) {
        Ok(set) => set,
        Err(e) => {
            tracing::warn!(error = %e, book_id = raw.id, "unreadable metadata lock; edit refused");
            return Err(locked_field_response());
        }
    };
    if patch_touches_locked(patch, &locked) {
        return Err(locked_field_response());
    }
    Ok(())
}

/// Load a book for editing: `None` means invisible/nonexistent/hidden
/// (callers answer 404 single / 422 bulk); `writable=false` means
/// visible but read-only (403 single / 422 bulk).
pub(crate) async fn load_for_edit(
    db: &lgl_storage::Db,
    user_id: i64,
    is_admin: bool,
    book_uuid: &str,
) -> Result<Option<(lgl_storage::VisibleBookRow, lgl_storage::BookRow, bool)>, Response> {
    let detail = match db.visible_book_detail(user_id, is_admin, book_uuid).await {
        Ok(Some(d)) => d,
        Ok(None) => return Ok(None),
        Err(e) => {
            tracing::warn!(error = %e, "edit visibility check failed");
            return Err(internal_error());
        }
    };
    let writable = match db.book_is_writable(user_id, is_admin, book_uuid).await {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(error = %e, "edit write check failed");
            return Err(internal_error());
        }
    };
    let raw = match db.get_book_by_uuid(book_uuid).await {
        Ok(r) => r,
        Err(_) => return Ok(None),
    };
    Ok(Some((detail, raw, writable)))
}

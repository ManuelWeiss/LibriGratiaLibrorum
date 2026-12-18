//! Shared SQL fragments for the visible-book queries.
//!
//! Every visible-book SELECT composes the same correlated subqueries: the
//! author `GROUP_CONCAT`, the first present file the caller may read, the
//! present-file visibility `EXISTS`, and the series/publisher joins. They
//! live here once (previously copy-pasted into all 10 list/detail/search/
//! shelf queries and the facet CTEs). Fragments are the byte-equivalent
//! modulo whitespace — same tables, columns, `?` order, and query plans.

/// Author aggregation correlated to the book row `b`.
pub(crate) const BOOK_AUTHORS_AGG: &str = "(SELECT GROUP_CONCAT(a.name, ', ')
           FROM book_authors ba JOIN authors a ON a.id = ba.author_id
          WHERE ba.book_id = b.id)";

/// Series/publisher metadata joins for the book row `b`.
pub(crate) const BOOK_META_JOINS: &str = "LEFT JOIN series s ON s.id = b.series_id
                 LEFT JOIN publishers p ON p.id = b.publisher_id";

/// Present-file visibility (admin: any present file).
pub(crate) const VIS_ADMIN: &str = "EXISTS (SELECT 1 FROM book_files bf
                        WHERE bf.book_id = b.id AND bf.status = 'present')";

/// Present-file visibility (readable collection in `collection_access`).
pub(crate) const VIS_NONADMIN: &str = "EXISTS (SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))";

/// Present-file visibility narrowed to one collection (admin).
pub(crate) const VIS_COLL_ADMIN: &str = "EXISTS (SELECT 1 FROM book_files bf
                        WHERE bf.book_id = b.id AND bf.collection_id = ?
                          AND bf.status = 'present')";

/// Present-file visibility narrowed to one collection (readable).
pub(crate) const VIS_COLL_NONADMIN: &str = "EXISTS (SELECT 1 FROM book_files bf
                         JOIN collection_access ca ON ca.collection_id = bf.collection_id
                        WHERE bf.book_id = b.id AND bf.collection_id = ?
                          AND bf.status = 'present'
                          AND ca.user_id = ? AND ca.level IN ('read', 'write'))";

/// First present file the admin may read, by file id.
pub(crate) const FIRST_FILE_ADMIN: &str = "(SELECT bf2.rel_path_raw FROM book_files bf2
                          WHERE bf2.book_id = b.id AND bf2.status = 'present'
                          ORDER BY bf2.id LIMIT 1)";

/// First present file the caller may read (readable collection).
pub(crate) const FIRST_FILE_NONADMIN: &str = "(SELECT bf2.rel_path_raw FROM book_files bf2
                           JOIN collection_access ca2 ON ca2.collection_id = bf2.collection_id
                          WHERE bf2.book_id = b.id AND bf2.status = 'present'
                            AND ca2.user_id = ? AND ca2.level IN ('read', 'write')
                          ORDER BY bf2.id LIMIT 1)";

/// First present file in one collection (admin).
pub(crate) const FIRST_FILE_COLL_ADMIN: &str = "(SELECT bf2.rel_path_raw FROM book_files bf2
                          WHERE bf2.book_id = b.id AND bf2.collection_id = ?
                            AND bf2.status = 'present'
                          ORDER BY bf2.id LIMIT 1)";

/// First present file in one collection the caller may read.
pub(crate) const FIRST_FILE_COLL_NONADMIN: &str = "(SELECT bf2.rel_path_raw FROM book_files bf2
                           JOIN collection_access ca2 ON ca2.collection_id = bf2.collection_id
                          WHERE bf2.book_id = b.id AND bf2.collection_id = ?
                            AND bf2.status = 'present'
                            AND ca2.user_id = ? AND ca2.level IN ('read', 'write')
                          ORDER BY bf2.id LIMIT 1)";

/// Collection narrowing for the FTS "matched" CTE (both roles, Phase
/// 6 `?collection=` filter): the matched book must have a `present`
/// file IN collection `?` (the caller resolves the name only among
/// readable collections, so the narrow EXISTS needs no access check —
/// for non-admins the base visibility EXISTS still enforces
/// readability of at least one present file). The `narrow` slot is
/// filled with this fragment only when a collection filter is active;
/// un-narrowed queries emit the pre-Phase-6 bytes.
pub(crate) const MATCH_NARROW: &str = "AND EXISTS (SELECT 1 FROM book_files bfn
                           WHERE bfn.book_id = b.id AND bfn.collection_id = ?
                             AND bfn.status = 'present')";

fn narrow_slot(narrowed: bool) -> &'static str {
    if narrowed { MATCH_NARROW } else { "" }
}

/// FTS "matched" CTE (admin): rows + visible-side of the search rule.
pub(crate) fn matched_admin(narrowed: bool) -> String {
    format!(
        "WITH matched AS (
                     SELECT b.id AS book_id
                     FROM books_fts
                     JOIN books b ON b.id = books_fts.rowid
                     WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                           SELECT 1 FROM book_files bf
                            WHERE bf.book_id = b.id AND bf.status = 'present')
                     {narrow})",
        narrow = narrow_slot(narrowed)
    )
}

/// FTS "matched" CTE (readable collection).
pub(crate) fn matched_user(narrowed: bool) -> String {
    format!(
        "WITH matched AS (
                     SELECT b.id AS book_id
                     FROM books_fts
                     JOIN books b ON b.id = books_fts.rowid
                     WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                           SELECT 1 FROM book_files bf
                             JOIN collection_access ca ON ca.collection_id = bf.collection_id
                            WHERE bf.book_id = b.id AND bf.status = 'present'
                              AND ca.user_id = ? AND ca.level IN ('read', 'write'))
                     {narrow})",
        narrow = narrow_slot(narrowed)
    )
}

/// FTS "matched" CTE with rank/snippet (admin).
pub(crate) fn matched_rank_admin(narrowed: bool) -> String {
    format!(
        "WITH matched AS (
                     SELECT b.id AS book_id, bm25(books_fts) AS rank,
                            snippet(books_fts, 4, '', '', ' … ', 24) AS snippet
                     FROM books_fts
                     JOIN books b ON b.id = books_fts.rowid
                     WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                           SELECT 1 FROM book_files bf
                            WHERE bf.book_id = b.id AND bf.status = 'present')
                     {narrow})",
        narrow = narrow_slot(narrowed)
    )
}

/// FTS "matched" CTE with rank/snippet (readable).
pub(crate) fn matched_rank_user(narrowed: bool) -> String {
    format!(
        "WITH matched AS (
                     SELECT b.id AS book_id, bm25(books_fts) AS rank,
                            snippet(books_fts, 4, '', '', ' … ', 24) AS snippet
                     FROM books_fts
                     JOIN books b ON b.id = books_fts.rowid
                     WHERE books_fts MATCH ? AND b.hidden = 0 AND EXISTS (
                           SELECT 1 FROM book_files bf
                             JOIN collection_access ca ON ca.collection_id = bf.collection_id
                            WHERE bf.book_id = b.id AND bf.status = 'present'
                              AND ca.user_id = ? AND ca.level IN ('read', 'write'))
                     {narrow})",
        narrow = narrow_slot(narrowed)
    )
}

/// The shared SELECT head used by the book-list / detail / in-collection
/// views: metadata columns + author aggregation + first readable file +
/// series/publisher joins, ending at the visibility filter. `order` is the
/// caller's ORDER BY / pagination suffix (empty for detail).
pub(crate) fn visible_book_rows_sql(
    ff: &str,
    vis: &str,
    where_prefix: &str,
    order: &str,
) -> String {
    format!(
        "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        {BOOK_AUTHORS_AGG} AS authors,
                        {ff} AS first_file_rel_path_raw
                 FROM books b
                 {BOOK_META_JOINS}
                 WHERE {where_prefix} {vis}{order}"
    )
}

/// The shelf-view SELECT head (books joined through `shelf_books`).
pub(crate) fn visible_shelf_book_rows_sql(ff: &str, vis: &str, order: &str) -> String {
    format!(
        "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        {BOOK_AUTHORS_AGG} AS authors,
                        {ff} AS first_file_rel_path_raw
                 FROM shelf_books sb
                 JOIN books b ON b.id = sb.book_id
                 {BOOK_META_JOINS}
                 WHERE sb.shelf_id = ? AND b.hidden = 0 AND {vis}{order}"
    )
}

/// The Continue Reading SELECT head (Phase 6): the shared visible-book
/// columns plus the caller's `user_book_state` blob + timestamp,
/// joined INNER to the caller's state rows. Callers add the
/// in-progress filter (`percent` present, not finished) + `ORDER BY
/// ubs.updated_at DESC, b.id LIMIT ? OFFSET ?` via `order`.
pub(crate) fn reading_rows_sql(ff: &str, vis: &str, order: &str) -> String {
    format!(
        "SELECT b.id, b.uuid, b.title, b.title_sort,
                        s.name AS series_name, b.series_index,
                        p.name AS publisher_name, b.pubdate, b.language,
                        b.source_rating,
                        {BOOK_AUTHORS_AGG} AS authors,
                        {ff} AS first_file_rel_path_raw,
                        ubs.progress_json, ubs.updated_at AS progress_updated_at,
                        ubs.rating
                 FROM books b
                 JOIN user_book_state ubs ON ubs.book_id = b.id AND ubs.user_id = ?
                 {BOOK_META_JOINS}
                 WHERE b.hidden = 0 AND {vis}{order}"
    )
}

/// In-progress filter for the Continue Reading listing: the caller's
/// stored position has a percent, and the book is not finished (100).
/// Percent parses from the `progress_json` envelope in SQL
/// (`json_extract`, JSON1 is already used for `json_each` in the
/// display merge) so it is graded the same fail-closed way as
/// `parse_progress` (corrupt blobs yield NULL → excluded).
pub(crate) const READING_IN_PROGRESS: &str =
    "AND json_extract(ubs.progress_json, '$.percent') IS NOT NULL
                               AND json_extract(ubs.progress_json, '$.percent') < 100";

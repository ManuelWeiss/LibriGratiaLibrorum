//! Merge-suggestion generation + visibility-filtered listing.
//!
//! The generator is library-wide (non-hidden books with a present file)
//! and deterministic: two passes (identifiers, then title+first-author)
//! over normalized keys in Rust, one transaction to persist. The
//! listing is strictly per-caller: a group is returned only when *every*
//! stored member is visible to the caller under the list rule (≥1
//! `present` file in a readable collection; hidden excluded), mirroring
//! the exact-duplicate listing — a cross-collection group therefore
//! hides from both sides instead of leaking through a partial group.
//! No fuzzy matching exists (see the migration header): exact
//! normalized equality is the whole heuristic.

use std::collections::{BTreeMap, HashMap};

use crate::Db;
use crate::db_err;
use crate::sql_fragments::{
    FIRST_FILE_ADMIN, FIRST_FILE_NONADMIN, VIS_ADMIN, VIS_NONADMIN, visible_book_rows_sql,
};
use crate::{StorageError, SuggestionGroup, SuggestionRow, VisibleBookRow};

/// Confidence for a same-(scheme, normalized-value) identifier match.
pub const IDENTIFIER_SCORE: f64 = 1.0;
/// Confidence for a same-(normalized title-sort, first-author-sort)
/// match. Exact equality, but title+author is weaker evidence than a
/// shared identifier, so it scores lower.
pub const TITLE_AUTHOR_SCORE: f64 = 0.9;

/// Lowercase, single-space the text. Punctuation is kept (identifier
/// values like `details/x` stay distinct); callers that need a
/// punctuation-free key ([`normalize_title`]) strip it.
fn collapse_ws(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Punctuation becomes a separator (not nothing), so `"J.R.R."`
/// and `"J R R"` both yield `"j r r"`, and the article-move comma
/// (`"hobbit, the"`) becomes `"hobbit the"`.
fn spaced_alphanumerics(raw: &str) -> String {
    let mapped: String = collapse_ws(raw)
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c.is_whitespace() {
                c
            } else {
                ' '
            }
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Title key from the stored `title_sort` (already the
/// `lgl-formats::sort_key` article-move at ingest): lowercase,
/// punctuation-free, single-space. Every book written through the
/// same `sort_key` path converges.
fn normalize_title(title_sort: &str) -> String {
    spaced_alphanumerics(title_sort)
}

/// Author key from an author sort/name (same rule, without the
/// article-move: authors have none).
fn normalize_author(sort: &str) -> String {
    spaced_alphanumerics(sort)
}

/// Identifier scheme key (all schemes, not just ISBN/OCAID).
fn normalize_scheme(scheme: &str) -> String {
    collapse_ws(scheme)
}

/// Identifier value key. ISBN-family schemes (`isbn*`) compare on
/// alphanumerics only, so `978-0-13` == `978013`; every other scheme
/// compares case-insensitively with internal whitespace collapsed
/// (so an OCAID or `urn:` value keeps its punctuation and stays
/// distinct from lookalikes).
fn normalize_identifier_value(scheme_norm: &str, value: &str) -> String {
    if scheme_norm.starts_with("isbn") {
        value
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
            .to_lowercase()
    } else {
        collapse_ws(value)
    }
}

fn identifier_group_key(scheme: &str, norm_value: &str) -> String {
    format!("id:{scheme}:{norm_value}")
}

fn title_author_group_key(title_norm: &str, author_norm: &str) -> String {
    let material = format!("{title_norm}\u{1f}{author_norm}");
    format!("ta:{}", blake3::hash(material.as_bytes()).to_hex())
}

fn truncate_detail(detail: &str, max_chars: usize) -> String {
    detail.chars().take(max_chars).collect()
}

#[derive(Debug)]
struct Desired {
    reason: &'static str,
    score: f64,
    detail: String,
    members: Vec<i64>,
}

impl Db {
    /// Generate (or refresh) library-wide merge suggestions. Idempotent:
    /// re-running neither duplicates pending groups (the
    /// `group_key` unique) nor resurrects dismissed ones (dismissed
    /// rows are never touched), and prunes pending rows whose key is
    /// no longer desired (edited/merged/deleted books). Returns the
    /// number of desired groups.
    pub async fn generate_merge_suggestions(&self) -> Result<usize, StorageError> {
        // Candidate books: non-hidden, >= 1 present file (any
        // collection — caller visibility filters at read time).
        let books: Vec<(i64, String)> = sqlx::query_as(
            "SELECT b.id, b.title_sort FROM books b
             WHERE b.hidden = 0 AND EXISTS (SELECT 1 FROM book_files bf
                                             WHERE bf.book_id = b.id AND bf.status = 'present')
             ORDER BY b.title_sort, b.id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let title_sort: HashMap<i64, String> = books.into_iter().collect();

        // First author per book (earliest position, name tiebreak).
        let first_authors: Vec<(i64, String)> = sqlx::query_as(
            "SELECT ba.book_id, a.name FROM book_authors ba
             JOIN authors a ON a.id = ba.author_id
             ORDER BY ba.book_id, ba.position, a.name",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let mut first_author: HashMap<i64, String> = HashMap::new();
        for (book_id, name) in first_authors {
            first_author.entry(book_id).or_insert(name);
        }

        // Identifier map: normalized (scheme, value) -> books.
        let identifiers: Vec<(i64, String, String)> = sqlx::query_as(
            "SELECT i.book_id, i.scheme, i.value FROM identifiers i
             JOIN books b ON b.id = i.book_id
             WHERE b.hidden = 0 AND EXISTS (SELECT 1 FROM book_files bf
                                             WHERE bf.book_id = i.book_id AND bf.status = 'present')
             ORDER BY i.book_id, i.scheme, i.value",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let mut by_identifier: BTreeMap<(String, String), Vec<i64>> = BTreeMap::new();
        for (book_id, scheme, value) in identifiers {
            let scheme_norm = normalize_scheme(&scheme);
            let value_norm = normalize_identifier_value(&scheme_norm, &value);
            if scheme_norm.is_empty() || value_norm.is_empty() {
                continue;
            }
            by_identifier
                .entry((scheme_norm, value_norm))
                .or_default()
                .push(book_id);
        }

        let mut desired: BTreeMap<String, Desired> = BTreeMap::new();
        let mut identifier_memberships: Vec<Vec<i64>> = Vec::new();
        for ((scheme_norm, value_norm), members) in &by_identifier {
            let mut members = members.clone();
            members
                .sort_unstable_by_key(|id| (title_sort.get(id).cloned().unwrap_or_default(), *id));
            members.dedup();
            if members.len() < 2 {
                continue;
            }
            identifier_memberships.push(members.clone());
            let detail = truncate_detail(&format!("{scheme_norm} {value_norm}"), 300);
            desired.insert(
                identifier_group_key(scheme_norm, value_norm),
                Desired {
                    reason: "identifier",
                    score: IDENTIFIER_SCORE,
                    detail,
                    members,
                },
            );
        }

        // Title+author map: normalized (title-sort, first-author) -> books.
        let mut by_title_author: BTreeMap<(String, String), Vec<i64>> = BTreeMap::new();
        for (book_id, sort) in &title_sort {
            let Some(author) = first_author.get(book_id) else {
                continue;
            };
            let title_norm = normalize_title(sort);
            let author_norm = normalize_author(author);
            if title_norm.is_empty() || author_norm.is_empty() {
                continue;
            }
            by_title_author
                .entry((title_norm, author_norm))
                .or_default()
                .push(*book_id);
        }
        for ((title_norm, author_norm), members) in &by_title_author {
            let mut members = members.clone();
            members
                .sort_unstable_by_key(|id| (title_sort.get(id).cloned().unwrap_or_default(), *id));
            members.dedup();
            if members.len() < 2 {
                continue;
            }
            // Same member set as an identifier group: keep the stronger
            // `identifier` reason, never a second suggestion for it.
            if identifier_memberships.contains(&members) {
                continue;
            }
            let detail =
                truncate_detail(&format!("title+author: {title_norm} / {author_norm}"), 300);
            desired.insert(
                title_author_group_key(title_norm, author_norm),
                Desired {
                    reason: "title_author",
                    score: TITLE_AUTHOR_SCORE,
                    detail,
                    members,
                },
            );
        }

        let count = desired.len();
        let mut tx = self.transaction().await?;
        for (group_key, want) in &desired {
            sqlx::query(
                "INSERT INTO merge_suggestions (group_key, reason, score, detail)
                 VALUES (?, ?, ?, ?) ON CONFLICT (group_key) DO NOTHING",
            )
            .bind(group_key)
            .bind(want.reason)
            .bind(want.score)
            .bind(&want.detail)
            .execute(&mut *tx.tx)
            .await
            .map_err(db_err)?;
            let state: String =
                sqlx::query_scalar("SELECT state FROM merge_suggestions WHERE group_key = ?")
                    .bind(group_key)
                    .fetch_one(&mut *tx.tx)
                    .await
                    .map_err(db_err)?;
            if state != "pending" {
                continue; // Dismissed tombstones are frozen.
            }
            let sugg_id: i64 =
                sqlx::query_scalar("SELECT id FROM merge_suggestions WHERE group_key = ?")
                    .bind(group_key)
                    .fetch_one(&mut *tx.tx)
                    .await
                    .map_err(db_err)?;
            let members_json =
                serde_json::to_string(&want.members).unwrap_or_else(|_| "[]".to_string());
            sqlx::query(
                "DELETE FROM merge_suggestion_members WHERE suggestion_id = ?
                 AND book_id NOT IN (SELECT value FROM json_each(?))",
            )
            .bind(sugg_id)
            .bind(&members_json)
            .execute(&mut *tx.tx)
            .await
            .map_err(db_err)?;
            for book_id in &want.members {
                sqlx::query(
                    "INSERT OR IGNORE INTO merge_suggestion_members (suggestion_id, book_id)
                     VALUES (?, ?)",
                )
                .bind(sugg_id)
                .bind(book_id)
                .execute(&mut *tx.tx)
                .await
                .map_err(db_err)?;
            }
        }
        // Prune stale pending rows (desired keys survive, nothing else).
        if desired.is_empty() {
            sqlx::query("DELETE FROM merge_suggestions WHERE state = 'pending'")
                .execute(&mut *tx.tx)
                .await
                .map_err(db_err)?;
        } else {
            let keys_json = serde_json::to_string(&desired.keys().collect::<Vec<_>>())
                .unwrap_or_else(|_| "[]".to_string());
            sqlx::query(
                "DELETE FROM merge_suggestions WHERE state = 'pending'
                 AND group_key NOT IN (SELECT value FROM json_each(?))",
            )
            .bind(keys_json)
            .execute(&mut *tx.tx)
            .await
            .map_err(db_err)?;
        }
        tx.commit().await?;
        Ok(count)
    }

    async fn suggestion_visible_members(
        &self,
        user_id: i64,
        is_admin: bool,
        suggestion_id: i64,
    ) -> Result<Vec<VisibleBookRow>, StorageError> {
        // Bind-order note: the shared SELECT head puts the `?`s in
        // textual order (first-file subquery, membership `?`,
        // visibility `?`s) — bound below in that order.
        let mut rows: Vec<VisibleBookRow> = if is_admin {
            sqlx::query_as(sqlx::AssertSqlSafe(visible_book_rows_sql(
                FIRST_FILE_ADMIN,
                VIS_ADMIN,
                "b.hidden = 0 AND EXISTS (SELECT 1 FROM merge_suggestion_members m
                                           WHERE m.suggestion_id = ? AND m.book_id = b.id) AND",
                "\n     ORDER BY b.title_sort, b.id",
            )))
            .bind(suggestion_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?
        } else {
            sqlx::query_as(sqlx::AssertSqlSafe(visible_book_rows_sql(
                FIRST_FILE_NONADMIN,
                VIS_NONADMIN,
                "b.hidden = 0 AND EXISTS (SELECT 1 FROM merge_suggestion_members m
                                           WHERE m.suggestion_id = ? AND m.book_id = b.id) AND",
                "\n     ORDER BY b.title_sort, b.id",
            )))
            .bind(user_id)
            .bind(suggestion_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await
            .map_err(db_err)?
        };
        self.attach_authors_visible(&mut rows).await?;
        Ok(rows)
    }

    /// Pending suggestions the caller may see, strictly filtered:
    /// every stored member must be visible (see module docs). Returns
    /// the page plus the post-filter group total. Order is
    /// `score DESC, group_key` (identifier matches first, then a
    /// stable key order).
    pub async fn list_visible_suggestions(
        &self,
        user_id: i64,
        is_admin: bool,
        limit: i64,
        offset: i64,
    ) -> Result<(Vec<SuggestionGroup>, i64), StorageError> {
        let rows: Vec<SuggestionRow> = sqlx::query_as(
            "SELECT id, group_key, reason, score, detail, state, created_at
             FROM merge_suggestions WHERE state = 'pending'
             ORDER BY score DESC, group_key",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)?;
        let mut groups = Vec::new();
        for row in rows {
            let total: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM merge_suggestion_members WHERE suggestion_id = ?",
            )
            .bind(row.id)
            .fetch_one(&self.pool)
            .await
            .map_err(db_err)?;
            let books = self
                .suggestion_visible_members(user_id, is_admin, row.id)
                .await?;
            if total < 2 || books.len() as i64 != total {
                continue; // An invisible member hides the whole group.
            }
            groups.push(SuggestionGroup {
                suggestion: row,
                books,
            });
        }
        let total = groups.len() as i64;
        let start = offset.max(0) as usize;
        let page = groups
            .into_iter()
            .skip(start)
            .take(limit.max(0) as usize)
            .collect();
        Ok((page, total))
    }

    /// One pending suggestion the caller may see (strict like the
    /// list). `None` means invisible *or* nonexistent *or* dismissed:
    /// accept/dismiss answer both identically (404, never 403).
    pub async fn get_visible_suggestion(
        &self,
        user_id: i64,
        is_admin: bool,
        suggestion_id: i64,
    ) -> Result<Option<SuggestionGroup>, StorageError> {
        let row: Option<SuggestionRow> = sqlx::query_as(
            "SELECT id, group_key, reason, score, detail, state, created_at
             FROM merge_suggestions WHERE id = ? AND state = 'pending'",
        )
        .bind(suggestion_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db_err)?;
        let Some(row) = row else { return Ok(None) };
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM merge_suggestion_members WHERE suggestion_id = ?",
        )
        .bind(row.id)
        .fetch_one(&self.pool)
        .await
        .map_err(db_err)?;
        let books = self
            .suggestion_visible_members(user_id, is_admin, row.id)
            .await?;
        if total < 2 || books.len() as i64 != total {
            return Ok(None);
        }
        Ok(Some(SuggestionGroup {
            suggestion: row,
            books,
        }))
    }

    /// All stored member book ids of one suggestion (accept defaults to
    /// this order: `title_sort, id`, same as the member rows).
    pub async fn suggestion_member_ids(
        &self,
        suggestion_id: i64,
    ) -> Result<Vec<i64>, StorageError> {
        sqlx::query_scalar(
            "SELECT m.book_id FROM merge_suggestion_members m
             JOIN books b ON b.id = m.book_id
             WHERE m.suggestion_id = ? ORDER BY b.title_sort, b.id",
        )
        .bind(suggestion_id)
        .fetch_all(&self.pool)
        .await
        .map_err(db_err)
    }

    /// Tombstone a suggestion: `pending` → `dismissed`. The row stays so
    /// a later generation never resurrects it (see the migration).
    /// Callers check visibility first; this method is unguarded.
    pub async fn dismiss_suggestion(&self, suggestion_id: i64) -> Result<bool, StorageError> {
        let r = sqlx::query(
            "UPDATE merge_suggestions SET state = 'dismissed', updated_at = datetime('now')
             WHERE id = ? AND state = 'pending'",
        )
        .bind(suggestion_id)
        .execute(&self.pool)
        .await
        .map_err(db_err)?;
        Ok(r.rows_affected() == 1)
    }

    /// Hard-delete a suggestion after a successful accept-merge (the
    /// merge hid the losers, so the group cannot qualify again).
    pub async fn delete_suggestion(&self, suggestion_id: i64) -> Result<(), StorageError> {
        sqlx::query("DELETE FROM merge_suggestions WHERE id = ?")
            .bind(suggestion_id)
            .execute(&self.pool)
            .await
            .map_err(db_err)?;
        Ok(())
    }
}

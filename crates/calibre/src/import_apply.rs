use super::load::{first_language, value_to_json};
use super::locks::is_locked;
use super::norms::{CalibreBook, CalibreData};
use crate::CalibreReport;
use std::collections::HashSet;

pub(crate) async fn fill_book(
    tx: &mut lgl_storage::Tx<'_>,
    book_id: i64,
    book_row: lgl_storage::BookRow,
    b: &CalibreBook,
    locked: HashSet<String>,
    data: &CalibreData,
    report: &mut CalibreReport,
) -> anyhow::Result<()> {
    report.books_matched += 1;

    if !is_locked(&locked, &["title"])
        && book_row.title.trim().is_empty()
        && let Some(title) = b.title.as_deref().filter(|t| !t.trim().is_empty())
        && tx.fill_title_if_empty(book_id, title).await?
    {
        report.fields_filled += 1;
    }
    if !is_locked(&locked, &["title_sort", "sort"]) && book_row.title_sort.trim().is_empty() {
        let sort_val = b
            .sort
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| b.title.as_deref().filter(|t| !t.trim().is_empty()));
        if let Some(sv) = sort_val
            && tx.fill_title_sort_if_empty(book_id, sv).await?
        {
            report.fields_filled += 1;
        }
    }
    if !is_locked(&locked, &["series", "series_id"])
        && book_row.series_id.is_none()
        && let Some(names) = data.series.get(&b.id)
        && let Some(name) = names.first()
        && tx.fill_series_if_empty(book_id, name).await?
    {
        report.fields_filled += 1;
    }
    if !is_locked(&locked, &["series_index", "series"])
        && book_row.series_index.is_none()
        && let Some(idx) = b.series_index
        && idx.is_finite()
        && tx.fill_series_index_if_empty(book_id, idx).await?
    {
        report.fields_filled += 1;
    }
    if !is_locked(&locked, &["publisher", "publisher_id"])
        && book_row.publisher_id.is_none()
        && let Some(names) = data.publishers.get(&b.id)
        && let Some(name) = names.first()
        && tx.fill_publisher_if_empty(book_id, name).await?
    {
        report.fields_filled += 1;
    }
    if !is_locked(&locked, &["language", "lang", "languages"])
        && book_row
            .language
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        && let Some(raw) = b.languages.as_deref()
        && let Some(lang) = first_language(raw)
        && tx.fill_language_if_empty(book_id, &lang).await?
    {
        report.fields_filled += 1;
    }
    if !is_locked(&locked, &["pubdate", "pub_date", "date"])
        && book_row
            .pubdate
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        && let Some(pd) = b.pubdate.as_deref().filter(|s| !s.trim().is_empty())
        && tx.fill_pubdate_if_empty(book_id, pd).await?
    {
        report.fields_filled += 1;
    }
    if !is_locked(&locked, &["description", "comments", "comment"])
        && book_row
            .description
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
        && let Some(desc) = data.comments.get(&b.id)
        && tx.fill_description_if_empty(book_id, desc).await?
    {
        report.fields_filled += 1;
    }
    if book_row.source_rating.is_none()
        && !is_locked(&locked, &["rating", "source_rating"])
        && let Some(r) = b.rating_raw
    {
        if r <= 0.0 {
            // 0 means unrated in Calibre: nothing to map.
        } else if r > 10.0 || !r.is_finite() {
            report.warnings.push(format!(
                "calibre book {} has out-of-range rating {r}; rating skipped",
                b.id
            ));
        } else {
            let mapped = (r / 2.0).round() as i64;
            if tx.fill_source_rating_if_null(book_id, mapped).await? {
                report.fields_filled += 1;
            }
        }
    }

    if !is_locked(&locked, &["identifiers", "identifier"])
        && let Some(ids) = data.identifiers.get(&b.id)
    {
        for (scheme, value) in ids {
            if is_locked(&locked, &["isbn"]) && scheme.trim().eq_ignore_ascii_case("isbn") {
                continue;
            }
            if !tx.identifier_exists(book_id, scheme, value).await? {
                tx.insert_identifier(book_id, scheme, value).await?;
                report.fields_filled += 1;
            }
        }
    }

    if !is_locked(&locked, &["authors", "author", "author_sort"])
        && tx.count_book_authors(book_id).await? == 0
        && let Some(names) = data.authors.get(&b.id)
    {
        for (pos, name) in names.iter().enumerate() {
            let aid = tx.ensure_author(name).await?;
            tx.link_author(book_id, aid, pos as i64).await?;
            report.fields_filled += 1;
        }
    }
    if !is_locked(&locked, &["tags", "tag"])
        && tx.count_book_tags(book_id).await? == 0
        && let Some(names) = data.tags.get(&b.id)
    {
        for name in names {
            let tid = tx.ensure_tag(name).await?;
            tx.link_tag(book_id, tid).await?;
            report.fields_filled += 1;
        }
    }

    for col in &data.customs {
        let Some(field_id) = col.field_id else {
            continue;
        };
        let key_lower = col.key.to_lowercase();
        let slug_lower = col
            .key
            .strip_prefix("calibre:")
            .unwrap_or(&col.key)
            .to_lowercase();
        if locked.contains(&key_lower) || locked.contains(&slug_lower) {
            continue;
        }
        if tx.has_field_value(book_id, field_id).await? {
            continue;
        }
        let Some(raws) = col.values.get(&b.id) else {
            continue;
        };
        for raw in raws {
            match value_to_json(&col.mapped_type, raw) {
                Ok(Some(json)) => {
                    if tx.insert_field_value(book_id, field_id, &json).await? {
                        report.fields_filled += 1;
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    report.warnings.push(format!(
                        "book {book_id} custom column {}: {e}; value skipped",
                        col.key
                    ));
                }
            }
        }
    }
    Ok(())
}

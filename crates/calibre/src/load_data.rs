use super::load::load_linked_names;
use super::load_custom::load_custom_columns;
use super::norms::{CalibreBook, CalibreData, nfc, table_columns, table_exists};
use lgl_formats::{ParseLimits, clean_description, clean_text_field};
use sqlx::{Row, SqlitePool};

pub(crate) async fn load_calibre_data(
    pool: &SqlitePool,
    warnings: &mut Vec<String>,
) -> anyhow::Result<CalibreData> {
    let mut data = CalibreData::default();
    let books_cols = table_columns(pool, "books").await?;

    // Load books with whatever columns exist.
    let mut cols: Vec<String> = vec!["id".to_string()];
    for c in [
        "title",
        "sort",
        "pubdate",
        "series_index",
        "languages",
        "language",
        "rating",
        "path",
        "metadata_locked_json",
    ] {
        if books_cols.contains(c) {
            if c == "rating" || c == "series_index" {
                cols.push(format!("CAST({c} AS REAL) AS {c}"));
            } else {
                cols.push(c.to_string());
            }
        }
    }
    for c in ["title", "sort", "pubdate", "series_index", "rating", "path"] {
        if !books_cols.contains(c) {
            warnings.push(format!(
                "books table has no '{c}' column; that field will be skipped"
            ));
        }
    }
    if !books_cols.contains("languages") && !books_cols.contains("language") {
        warnings.push(
            "books table has no languages/language column; language will be skipped".to_string(),
        );
    }
    if !books_cols.contains("metadata_locked_json") {
        warnings.push(
            "books table has no metadata_locked_json column; Calibre locks ignored".to_string(),
        );
    }
    let books_sql = format!("SELECT {} FROM books ORDER BY id", cols.join(", "));
    let book_rows = sqlx::query(sqlx::AssertSqlSafe(books_sql))
        .fetch_all(pool)
        .await
        .map_err(|e| anyhow::anyhow!("reading calibre books: {e}"))?;
    for r in &book_rows {
        let id: i64 = r
            .try_get("id")
            .map_err(|e| anyhow::anyhow!("calibre book missing id: {e}"))?;
        let get_str = |name: &str| -> Option<String> {
            if books_cols.contains(name) {
                r.try_get::<Option<String>, _>(name).ok().flatten()
            } else {
                None
            }
        };
        let get_num = |name: &str| -> Option<f64> {
            if books_cols.contains(name) {
                r.try_get::<Option<f64>, _>(name).ok().flatten()
            } else {
                None
            }
        };
        let limits = ParseLimits::default();
        // Single EPUB boundary (fuzz-leftovers S1): title/sort/pubdate/
        // language go through `clean_text_field` (strip controls +
        // truncate), never stored raw. `path`/`locked_json` stay raw:
        // they are matching/lock keys, not stored metadata.
        let clean_field = |v: Option<String>| {
            v.as_deref()
                .and_then(|s| clean_text_field(s, limits.max_field_len))
        };
        let languages = clean_field(get_str("languages").or_else(|| get_str("language")));
        data.books.push(CalibreBook {
            id,
            title: clean_field(get_str("title")),
            sort: clean_field(get_str("sort")),
            pubdate: clean_field(get_str("pubdate")),
            series_index: get_num("series_index"),
            languages,
            rating_raw: get_num("rating"),
            path: get_str("path"),
            locked_json: get_str("metadata_locked_json"),
        });
    }

    data.authors =
        load_linked_names(pool, "authors", "books_authors_link", "author", warnings).await?;
    data.tags = load_linked_names(pool, "tags", "books_tags_link", "tag", warnings).await?;
    data.series =
        load_linked_names(pool, "series", "books_series_link", "series", warnings).await?;
    data.publishers = load_linked_names(
        pool,
        "publishers",
        "books_publishers_link",
        "publisher",
        warnings,
    )
    .await?;

    // Identifiers: (book, type, val).
    if !table_exists(pool, "identifiers").await? {
        warnings
            .push("calibre database missing table 'identifiers'; skipping identifiers".to_string());
    } else {
        let cols = table_columns(pool, "identifiers").await?;
        if !cols.contains("book") || !cols.contains("type") || !cols.contains("val") {
            warnings.push(
                "identifiers table lacks book/type/val columns; skipping identifiers".to_string(),
            );
        } else {
            let rows = sqlx::query("SELECT book, type, val FROM identifiers")
                .fetch_all(pool)
                .await
                .map_err(|e| anyhow::anyhow!("reading calibre identifiers: {e}"))?;
            let limits = ParseLimits::default();
            for r in &rows {
                let book: Option<i64> = r.try_get("book").ok();
                let scheme: Option<String> = r.try_get("type").ok();
                let value: Option<String> = r.try_get("val").ok();
                if let (Some(book), Some(scheme), Some(value)) = (book, scheme, value)
                    && let Some(scheme) = clean_text_field(&scheme, 128)
                    && let Some(value) = clean_text_field(&value, limits.max_field_len)
                {
                    data.identifiers
                        .entry(book)
                        .or_default()
                        .push((scheme, value));
                }
            }
        }
    }

    // Comments: first non-empty text per book.
    if !table_exists(pool, "comments").await? {
        warnings
            .push("calibre database missing table 'comments'; skipping descriptions".to_string());
    } else {
        let cols = table_columns(pool, "comments").await?;
        if !cols.contains("book") || !cols.contains("text") {
            warnings
                .push("comments table lacks book/text columns; skipping descriptions".to_string());
        } else {
            let rows = sqlx::query("SELECT book, text FROM comments")
                .fetch_all(pool)
                .await
                .map_err(|e| anyhow::anyhow!("reading calibre comments: {e}"))?;
            let limits = ParseLimits::default();
            for r in &rows {
                let book: Option<i64> = r.try_get("book").ok();
                let text: Option<String> = r.try_get("text").ok();
                if let (Some(book), Some(text)) = (book, text)
                    && !data.comments.contains_key(&book)
                    && let Some(cleaned) = clean_description(&text, limits.max_description_len)
                {
                    data.comments.insert(book, cleaned);
                }
            }
        }
    }

    // Optional data table for file-stem matching (present in real libraries,
    // absent in the minimal fixture): file stems per book.
    if table_exists(pool, "data").await? {
        let cols = table_columns(pool, "data").await?;
        if cols.contains("book") && cols.contains("name") {
            let rows = sqlx::query("SELECT book, name FROM data")
                .fetch_all(pool)
                .await
                .map_err(|e| anyhow::anyhow!("reading calibre data: {e}"))?;
            for r in &rows {
                let book: Option<i64> = r.try_get("book").ok();
                let name: Option<String> = r.try_get("name").ok();
                if let (Some(book), Some(name)) = (book, name)
                    && !name.trim().is_empty()
                {
                    data.stems
                        .entry(book)
                        .or_default()
                        .push(nfc(name.trim()).to_lowercase());
                }
            }
        }
    }
    load_custom_columns(pool, warnings, &mut data).await?;
    Ok(data)
}

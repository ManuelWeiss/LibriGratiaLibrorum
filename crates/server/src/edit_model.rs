//! Merged-patch model: what an edit would write.

use crate::dto_edit::BookPatch;

pub(crate) struct MergedBook {
    pub(crate) id: i64,
    pub(crate) title: String,
    pub(crate) title_sort: String,
    pub(crate) series: Option<String>,
    pub(crate) series_index: Option<f64>,
    pub(crate) publisher: Option<String>,
    pub(crate) pubdate: Option<String>,
    pub(crate) language: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) source_rating: Option<i64>,
    pub(crate) authors: Option<Vec<String>>,
    pub(crate) tags: Option<Vec<String>>,
    pub(crate) identifiers: Option<Vec<(String, String)>>,
}

pub(crate) fn non_empty(s: &str) -> Option<String> {
    if s.is_empty() {
        None
    } else {
        Some(s.to_string())
    }
}

/// Relation normalization: trim each name, drop duplicates (first
/// occurrence wins), preserving order. Inputs are already validated,
/// so no entry is empty here.
pub(crate) fn normalize_name_list(raw: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for name in raw {
        let name = name.trim().to_string();
        if !name.is_empty() && seen.insert(name.clone()) {
            out.push(name);
        }
    }
    out
}

/// Identifier normalization: trim scheme/value, de-duplicate by
/// scheme (first wins), sorted by scheme for deterministic writes.
pub(crate) fn normalize_identifiers(
    map: &std::collections::BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for (scheme, value) in map {
        let scheme = scheme.trim().to_string();
        let value = value.trim().to_string();
        if scheme.is_empty() || value.is_empty() || !seen.insert(scheme.clone()) {
            continue;
        }
        out.push((scheme, value));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Merge a patch into the visible row. Tri-state per field:
/// `None` = keep, `Some(None)` = clear (scalar `null` clears just as
/// relation `[]`/null clears below), `Some(Some(v))` = set.
pub(crate) fn merged_patch(
    detail: &lgl_storage::VisibleBookRow,
    raw: &lgl_storage::BookRow,
    patch: &BookPatch,
) -> MergedBook {
    let title = match &patch.title {
        Some(t) => t.trim().to_string(),
        None => detail.title.clone(),
    };
    let title_sort = if patch.title.is_some() {
        lgl_formats::sort_key(&title)
    } else {
        detail.title_sort.clone()
    };
    let series = match &patch.series {
        Some(inner) => inner.as_deref().and_then(non_empty),
        None => detail.series_name.clone(),
    };
    let publisher = match &patch.publisher {
        Some(inner) => inner.as_deref().and_then(non_empty),
        None => detail.publisher_name.clone(),
    };
    MergedBook {
        id: detail.id,
        title,
        title_sort,
        series,
        series_index: match patch.series_index {
            Some(inner) => inner,
            None => detail.series_index,
        },
        publisher,
        pubdate: match &patch.pubdate {
            Some(inner) => inner.clone(),
            None => detail.pubdate.clone(),
        },
        language: match &patch.language {
            Some(inner) => inner.clone(),
            None => detail.language.clone(),
        },
        description: match &patch.description {
            Some(inner) => inner.clone(),
            None => raw.description.clone(),
        },
        source_rating: match patch.source_rating {
            Some(inner) => inner,
            None => detail.source_rating,
        },
        authors: match &patch.authors {
            None => None,
            Some(None) => Some(Vec::new()),
            Some(Some(list)) => Some(normalize_name_list(list)),
        },
        tags: match &patch.tags {
            None => None,
            Some(None) => Some(Vec::new()),
            Some(Some(list)) => Some(normalize_name_list(list)),
        },
        identifiers: match &patch.identifiers {
            None => None,
            Some(None) => Some(Vec::new()),
            Some(Some(map)) => Some(normalize_identifiers(map)),
        },
    }
}

impl MergedBook {
    pub(crate) async fn apply(
        &self,
        tx: &mut lgl_storage::Tx<'_>,
    ) -> Result<(), lgl_storage::StorageError> {
        tx.patch_book_metadata(
            self.id,
            &self.title,
            &self.title_sort,
            self.series.as_deref(),
            self.series_index,
            self.publisher.as_deref(),
            self.pubdate.as_deref(),
            self.language.as_deref(),
            self.description.as_deref(),
            self.source_rating,
        )
        .await?;
        if let Some(authors) = &self.authors {
            tx.replace_book_authors(self.id, authors).await?;
        }
        if let Some(tags) = &self.tags {
            tx.replace_book_tags(self.id, tags).await?;
        }
        if let Some(identifiers) = &self.identifiers {
            tx.replace_book_identifiers(self.id, identifiers).await?;
        }
        Ok(())
    }
}

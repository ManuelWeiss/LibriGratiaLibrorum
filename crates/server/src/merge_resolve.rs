//! Merge scalar conflict resolution (locked-then-most-recent per field).

use crate::merge_load::MergeCandidate;

pub(crate) fn merge_str_present(value: Option<&str>) -> bool {
    value.is_some_and(|v| !v.trim().is_empty())
}

/// Pick the winning candidate for one single-value field: locked
/// holders first, then most-recently-updated, with ties going to the
/// survivor (then to the earliest listed). Only candidates whose value
/// is present (non-empty / `Some`) compete — an empty value never beats
/// a non-empty one, locked or not (the importer's fill-empty rule).
/// `value_present`/`value_locked` are indexed by candidate position.
pub(crate) fn merge_pick_winner(
    cands: &[MergeCandidate],
    survivor_idx: usize,
    value_present: &[bool],
    value_locked: &[bool],
) -> Option<usize> {
    // Locked holders first, then most-recent, ties to the survivor,
    // then earliest listed. Single pass: `value_present` already
    // excludes empties, so an empty never wins even when locked.
    let mut order: Vec<usize> = (0..cands.len()).filter(|&i| value_present[i]).collect();
    order.sort_by(|&a, &b| {
        value_locked[b]
            .cmp(&value_locked[a])
            .then_with(|| cands[b].raw.updated_at.cmp(&cands[a].raw.updated_at))
            .then_with(|| (b == survivor_idx).cmp(&(a == survivor_idx)))
            .then_with(|| a.cmp(&b))
    });
    order.first().copied()
}

pub(crate) fn merge_pick_option(
    cands: &[MergeCandidate],
    survivor_idx: usize,
    values: &[Option<String>],
    locked: &[bool],
) -> Option<String> {
    let present: Vec<bool> = values
        .iter()
        .map(|v| merge_str_present(v.as_deref()))
        .collect();
    merge_pick_winner(cands, survivor_idx, &present, locked).map(|i| values[i].clone().unwrap())
}

pub(crate) struct ResolvedScalars {
    pub(crate) title: String,
    pub(crate) title_sort: String,
    pub(crate) series: Option<String>,
    pub(crate) series_index: Option<f64>,
    pub(crate) publisher: Option<String>,
    pub(crate) pubdate: Option<String>,
    pub(crate) language: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) source_rating: Option<i64>,
}

pub(crate) fn resolve_scalars(cands: &[MergeCandidate], survivor_idx: usize) -> ResolvedScalars {
    // Lock predicates (same aliases as the importer / single edit).
    let is_locked = |cand: &MergeCandidate, aliases: &[&str]| -> bool {
        lgl_calibre::is_locked_field(&cand.locked, aliases)
    };
    // Scalars (per-field, locked-then-recent; title + title_sort pair).
    let titles: Vec<Option<String>> = cands
        .iter()
        .map(|c| {
            let t = c.detail.title.trim();
            if t.is_empty() {
                None
            } else {
                Some(c.detail.title.clone())
            }
        })
        .collect();
    let title_locked: Vec<bool> = cands
        .iter()
        .map(|c| is_locked(c, &["title"]) || is_locked(c, &["title_sort", "sort"]))
        .collect();
    let title_present: Vec<bool> = titles.iter().map(|t| t.is_some()).collect();
    let title = merge_pick_winner(cands, survivor_idx, &title_present, &title_locked)
        .map(|i| titles[i].clone().unwrap())
        .unwrap_or_else(|| cands[survivor_idx].detail.title.clone());
    let title_sort = lgl_formats::sort_key(&title);
    // Series pair: one winner supplies (name, index).
    let series_locked: Vec<bool> = cands
        .iter()
        .map(|c| {
            is_locked(c, &["series", "series_id"]) || is_locked(c, &["series_index", "series"])
        })
        .collect();
    let series_present: Vec<bool> = cands
        .iter()
        .map(|c| {
            merge_str_present(c.detail.series_name.as_deref()) || c.detail.series_index.is_some()
        })
        .collect();
    let series_winner = merge_pick_winner(cands, survivor_idx, &series_present, &series_locked);
    let (series, series_index) = match series_winner {
        Some(i) => (
            cands[i]
                .detail
                .series_name
                .clone()
                .filter(|s| !s.trim().is_empty()),
            cands[i].detail.series_index,
        ),
        None => (None, None),
    };
    let pickup = |values: &[Option<String>], locked: &[bool]| -> Option<String> {
        merge_pick_option(cands, survivor_idx, values, locked)
    };
    let publisher = pickup(
        &cands
            .iter()
            .map(|c| c.detail.publisher_name.clone())
            .collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["publisher", "publisher_id"]))
            .collect::<Vec<_>>(),
    );
    let pubdate = pickup(
        &cands
            .iter()
            .map(|c| c.detail.pubdate.clone())
            .collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["pubdate", "pub_date", "date"]))
            .collect::<Vec<_>>(),
    );
    let language = pickup(
        &cands
            .iter()
            .map(|c| c.detail.language.clone())
            .collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["language", "lang", "languages"]))
            .collect::<Vec<_>>(),
    );
    let description = pickup(
        &cands
            .iter()
            .map(|c| c.raw.description.clone())
            .collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["description", "comments", "comment"]))
            .collect::<Vec<_>>(),
    );
    let source_rating = {
        let values: Vec<Option<i64>> = cands.iter().map(|c| c.detail.source_rating).collect();
        let present: Vec<bool> = values.iter().map(|v| v.is_some()).collect();
        let locked: Vec<bool> = cands
            .iter()
            .map(|c| is_locked(c, &["rating", "source_rating"]))
            .collect();
        merge_pick_winner(cands, survivor_idx, &present, &locked).map(|i| values[i].unwrap())
    };
    ResolvedScalars {
        title,
        title_sort,
        series,
        series_index,
        publisher,
        pubdate,
        language,
        description,
        source_rating,
    }
}

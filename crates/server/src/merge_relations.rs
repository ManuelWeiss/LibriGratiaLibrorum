//! Merge relation resolution (union, or locked-holder authoritative).

use crate::merge_load::MergeCandidate;
use crate::merge_resolve::merge_pick_winner;

pub(crate) struct ResolvedRelations {
    pub(crate) authors: Vec<String>,
    pub(crate) tags: Vec<String>,
    pub(crate) identifiers: Vec<(String, String)>,
    pub(crate) locked_json: String,
}

pub(crate) fn resolve_relations(
    cands: &[MergeCandidate],
    survivor_idx: usize,
) -> ResolvedRelations {
    // Lock predicates (same aliases as the importer / single edit).
    let is_locked = |cand: &MergeCandidate, aliases: &[&str]| -> bool {
        lgl_calibre::is_locked_field(&cand.locked, aliases)
    };
    // Relations: locked holder authoritative, else union.
    let resolve_name_list = |lists: &[Vec<String>], locked: &[bool]| -> Vec<String> {
        let present: Vec<bool> = lists.iter().map(|l| !l.is_empty()).collect();
        // A locked holder's list is authoritative (most-recent locked
        // holder wins); unlocked lists are unioned below, never
        // winner-takes-all.
        if let Some(winner) = merge_pick_winner(cands, survivor_idx, &present, locked)
            && locked[winner]
        {
            return lists[winner].clone();
        }
        let mut out: Vec<String> = Vec::new();
        let mut seen_names = std::collections::HashSet::new();
        // Survivor first, then losers in listed order.
        let order: Vec<usize> = {
            let mut v = vec![survivor_idx];
            for i in 0..cands.len() {
                if i != survivor_idx {
                    v.push(i);
                }
            }
            v
        };
        for &i in &order {
            for name in &lists[i] {
                if seen_names.insert(name.clone()) {
                    out.push(name.clone());
                }
            }
        }
        out
    };
    let authors = resolve_name_list(
        &cands.iter().map(|c| c.authors.clone()).collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["authors", "author", "author_sort"]))
            .collect::<Vec<_>>(),
    );
    let tags = resolve_name_list(
        &cands.iter().map(|c| c.tags.clone()).collect::<Vec<_>>(),
        &cands
            .iter()
            .map(|c| is_locked(c, &["tags", "tag"]))
            .collect::<Vec<_>>(),
    );
    let identifiers = {
        let maps: Vec<Vec<(String, String)>> =
            cands.iter().map(|c| c.identifiers.clone()).collect();
        let locked: Vec<bool> = cands
            .iter()
            .map(|c| {
                is_locked(c, &["identifiers", "identifier"])
                    || (is_locked(c, &["isbn"])
                        && c.identifiers
                            .iter()
                            .any(|(s, _)| s.trim().eq_ignore_ascii_case("isbn")))
            })
            .collect();
        let present: Vec<bool> = maps.iter().map(|m| !m.is_empty()).collect();
        // A locked holder's map is authoritative; unlocked maps are
        // unioned by scheme below, never winner-takes-all.
        let locked_winner = merge_pick_winner(cands, survivor_idx, &present, &locked)
            .filter(|&winner| locked[winner]);
        if let Some(winner) = locked_winner {
            maps[winner].clone()
        } else {
            // Union by scheme: most-recent value per scheme wins
            // (ties: the survivor, then earliest listed).
            let mut by_scheme: std::collections::BTreeMap<String, (String, usize)> =
                std::collections::BTreeMap::new();
            for (i, map) in maps.iter().enumerate() {
                for (scheme, value) in map {
                    let key = scheme.clone();
                    let replace = match by_scheme.get(&key) {
                        None => true,
                        Some((_, j)) => {
                            let (cur, best) = (&cands[i].raw.updated_at, &cands[*j].raw.updated_at);
                            cur > best || (cur == best && i == survivor_idx && *j != survivor_idx)
                        }
                    };
                    if replace {
                        by_scheme.insert(key, (value.clone(), i));
                    }
                }
            }
            by_scheme
                .into_iter()
                .map(|(scheme, (value, _))| (scheme, value))
                .collect::<Vec<_>>()
        }
    };
    // Locked fields: union of every holder (never narrowed by a merge).
    let locked_union: std::collections::BTreeSet<String> = cands
        .iter()
        .flat_map(|c| c.locked.iter().cloned())
        .collect();
    let locked_json = serde_json::to_string(&locked_union.iter().collect::<Vec<_>>())
        .unwrap_or_else(|_| "[]".to_string());
    ResolvedRelations {
        authors,
        tags,
        identifiers,
        locked_json,
    }
}

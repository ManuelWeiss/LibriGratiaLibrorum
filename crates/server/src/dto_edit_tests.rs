//! `BookPatch` tri-state deserialization unit tests.
//!
//! The contract: missing key → `None` (keep), explicit `null` →
//! `Some(None)` (clear), value → `Some(Some(v))` (set). Before
//! `deserialize_opt_opt`, plain `Option<Option<T>>` collapsed `null`
//! into `None`, so scalar-only clears arrived empty (400) and mixed
//! clears silently kept the old value. These tests pin the split at
//! the type level; the end-to-end clear behavior is in `edit_tests`
//! and `bulk_edit_tests`.

use crate::dto_edit::BookPatch;
use crate::edit_validate::{patched_field_names, validate_patch};

fn parse(json: &str) -> BookPatch {
    serde_json::from_str(json).unwrap()
}

#[test]
fn missing_key_is_keep() {
    let patch = parse("{}");
    assert_eq!(patch.publisher, None);
    assert_eq!(patch.language, None);
    assert_eq!(patch.authors, None);
    assert_eq!(patch.tags, None);
    assert_eq!(patch.identifiers, None);
    assert_eq!(patch.series, None);
    assert_eq!(patch.series_index, None);
    assert_eq!(patch.pubdate, None);
    assert_eq!(patch.description, None);
    assert_eq!(patch.source_rating, None);
    assert_eq!(patch.title, None);
}

#[test]
fn explicit_null_is_clear() {
    let patch = parse(r#"{"publisher": null}"#);
    assert_eq!(patch.publisher, Some(None));
    // Untouched fields stay keep.
    assert_eq!(patch.language, None);
}

#[test]
fn value_is_set() {
    let patch = parse(r#"{"publisher": "Acme", "language": "it"}"#);
    assert_eq!(patch.publisher, Some(Some("Acme".to_string())),);
    assert_eq!(patch.language, Some(Some("it".to_string())));
}

#[test]
fn mixed_clear_and_set() {
    let patch = parse(r#"{"publisher": null, "language": "it"}"#);
    assert_eq!(patch.publisher, Some(None));
    assert_eq!(patch.language, Some(Some("it".to_string())));
}

#[test]
fn all_nullable_scalars_distinguish_null() {
    let patch = parse(
        r#"{
            "series": null,
            "series_index": null,
            "publisher": null,
            "pubdate": null,
            "language": null,
            "description": null,
            "source_rating": null
        }"#,
    );
    assert_eq!(patch.series, Some(None));
    assert_eq!(patch.series_index, Some(None));
    assert_eq!(patch.publisher, Some(None));
    assert_eq!(patch.pubdate, Some(None));
    assert_eq!(patch.language, Some(None));
    assert_eq!(patch.description, Some(None));
    assert_eq!(patch.source_rating, Some(None));
}

#[test]
fn all_nullable_scalars_set() {
    let patch = parse(
        r#"{
            "series": "Saga",
            "series_index": 2.5,
            "publisher": "Acme",
            "pubdate": "2024-01-01",
            "language": "de",
            "description": "blurb",
            "source_rating": 7
        }"#,
    );
    assert_eq!(patch.series, Some(Some("Saga".to_string())));
    assert_eq!(patch.series_index, Some(Some(2.5)));
    assert_eq!(patch.publisher, Some(Some("Acme".to_string())));
    assert_eq!(patch.pubdate, Some(Some("2024-01-01".to_string())));
    assert_eq!(patch.language, Some(Some("de".to_string())));
    assert_eq!(patch.description, Some(Some("blurb".to_string())));
    assert_eq!(patch.source_rating, Some(Some(7)));
}

#[test]
fn relation_tri_state() {
    // Null clears.
    let patch = parse(r#"{"authors": null, "tags": null, "identifiers": null}"#);
    assert_eq!(patch.authors, Some(None));
    assert_eq!(patch.tags, Some(None));
    assert_eq!(patch.identifiers, Some(None));
    // Empty list/map is a Set-with-empty (also clears downstream, but
    // a distinct armed state from `null`).
    let patch = parse(r#"{"authors": [], "tags": [], "identifiers": {}}"#);
    assert_eq!(patch.authors, Some(Some(vec![])));
    assert_eq!(patch.tags, Some(Some(vec![])));
    assert!(matches!(
        patch.identifiers,
        Some(Some(ref m)) if m.is_empty()
    ));
    // Values set.
    let patch = parse(r#"{"tags": ["a", "b"]}"#);
    assert_eq!(
        patch.tags,
        Some(Some(vec!["a".to_string(), "b".to_string()]))
    );
    // Missing is keep.
    let patch = parse(r#"{"language": "en"}"#);
    assert_eq!(patch.authors, None);
    assert_eq!(patch.tags, None);
}

#[test]
fn null_title_is_absent() {
    // Title cannot be cleared: the server treats a null title like an
    // absent title (the form rejects an empty title instead).
    let patch = parse(r#"{"title": null}"#);
    assert_eq!(patch.title, None);
    let patch = parse(r#"{"title": "New"}"#);
    assert_eq!(patch.title, Some("New".to_string()));
}

#[test]
fn empty_patch_rule() {
    // `{}` has no key present: every field is `None`, so it is empty.
    let empty = parse("{}");
    assert!(patched_field_names(&empty).is_empty());
    assert!(validate_patch(&empty).is_err());
    // `{"publisher": null}` is real intent: `Some(None)` counts as
    // present, so it is not empty and validates.
    let clear = parse(r#"{"publisher": null}"#);
    assert_eq!(patched_field_names(&clear), vec!["publisher"]);
    assert!(validate_patch(&clear).is_ok());
    // Mixed clear+set is also non-empty and valid.
    let mixed = parse(r#"{"publisher": null, "language": "it"}"#);
    assert!(validate_patch(&mixed).is_ok());
    // A relation null is non-empty too.
    let rel = parse(r#"{"tags": null}"#);
    assert_eq!(patched_field_names(&rel), vec!["tags"]);
    assert!(validate_patch(&rel).is_ok());
}

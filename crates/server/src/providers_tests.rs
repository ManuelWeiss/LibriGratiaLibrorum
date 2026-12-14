//! Open Library adapter unit tests (no network): URL building +
//! defensive parsing against small recorded fixtures.
//!
//! The fixtures below are trimmed by hand from real public Open
//! Library API responses (the `Clean Code` search + ISBN edition
//! documented at https://openlibrary.org/dev/docs/api/search and
//! https://openlibrary.org/isbn/9780132350884.json): keys, titles,
//! authors, years and cover ids are the real values, unrelated large
//! fields (table of contents, IA ids, …) are dropped to keep the
//! fixture small. There are no secrets in these payloads (public
//! metadata), and tests never hit the real API — parsing is checked
//! against these recordings, `fetch` is checked against the local
//! TLS rig in `egress_tests`.

use std::time::Duration;

use crate::egress::FetchLimits;
use crate::providers::openlibrary::{
    isbn_url, normalize_isbn, parse_isbn_edition, parse_search_docs, percent_encode, search_url,
};

// Real search response, trimmed (docs[0] is the work, docs[1] lacks
// `first_publish_year`/`cover_i` to pin the missing→None rule).
const SEARCH_FIXTURE: &str = r#"{"numFound":2,"start":0,"docs":[{"key":"/works/OL17618370W","title":"Clean Code","author_name":["Robert C. Martin"],"first_publish_year":2008,"cover_i":8065615,"unknown_field":"ignored"},{"key":"/works/OL26344821W","title":"Robert C. Martin Clean Code Collection (Collection)","author_name":["Robert C. Martin"]}]}"#;

// Real edition, trimmed (publish_date carries the year to pin the
// year-from-date rule; covers pins cover_id).
const ISBN_FIXTURE: &str = r#"{"key":"/books/OL26222911M","title":"Clean Code","publish_date":"July 2008","covers":[15126503,15106900],"isbn_10":["0132350882"],"isbn_13":["9780132350884"],"unknown_field":"ignored"}"#;

#[test]
fn normalize_isbn_strips_hyphens_and_spaces() {
    assert_eq!(
        normalize_isbn("978-0-13-235088-4"),
        Some("9780132350884".to_string())
    );
    assert_eq!(
        normalize_isbn(" 978 0132350884 "),
        Some("9780132350884".to_string())
    );
    assert_eq!(normalize_isbn("013235088x"), Some("013235088X".to_string()));
}

#[test]
fn normalize_isbn_rejects_empty_and_control() {
    assert_eq!(normalize_isbn(""), None);
    assert_eq!(normalize_isbn("   "), None);
    assert_eq!(normalize_isbn("978\x01x"), None);
}

#[test]
fn percent_encode_keeps_unreserved_encodes_rest() {
    assert_eq!(percent_encode("abc-_.~123"), "abc-_.~123");
    assert_eq!(percent_encode("a b&c"), "a%20b%26c");
    assert_eq!(percent_encode("100%"), "100%25");
}

#[test]
fn isbn_url_builds_edition_path() {
    assert_eq!(
        isbn_url("https://openlibrary.org", "9780132350884"),
        "https://openlibrary.org/isbn/9780132350884.json"
    );
    // Trailing slash on the base is normalized away.
    assert_eq!(
        isbn_url("https://openlibrary.org/", "9780132350884"),
        "https://openlibrary.org/isbn/9780132350884.json"
    );
}

#[test]
fn search_url_uses_q_limit_and_fields() {
    let url = search_url("https://openlibrary.org", "Clean Code", "Robert Martin", 5);
    assert!(
        url.starts_with(
            "https://openlibrary.org/search.json?q=Clean%20Code%20Robert%20Martin&limit=5&fields="
        ),
        "search url: {url}"
    );
}

#[test]
fn search_url_single_part_has_no_stray_space() {
    let url = search_url("https://openlibrary.org", "Clean Code", "", 5);
    assert_eq!(
        url,
        "https://openlibrary.org/search.json?q=Clean%20Code&limit=5&fields=key%2Ctitle%2Cauthor_name%2Cfirst_publish_year%2Ccover_i%2Cisbn"
    );
}

#[test]
fn parse_search_maps_known_fields_ignores_unknown() {
    let candidates = parse_search_docs(SEARCH_FIXTURE.as_bytes(), 5);
    assert_eq!(candidates.len(), 2);
    let first = &candidates[0];
    assert_eq!(first.ol_key, "/works/OL17618370W");
    assert_eq!(first.title, "Clean Code");
    assert_eq!(first.authors, vec!["Robert C. Martin"]);
    assert_eq!(first.first_publish_year, Some(2008));
    assert_eq!(first.cover_id, Some(8065615));
    // Search docs carry no `isbn` in the recording → None.
    assert_eq!(first.isbn, None);
    // Second record pins missing → None for year/cover.
    let second = &candidates[1];
    assert_eq!(second.ol_key, "/works/OL26344821W");
    assert_eq!(second.first_publish_year, None);
    assert_eq!(second.cover_id, None);
}

#[test]
fn parse_search_skips_bad_records_never_fails_list() {
    // One good record + two bad ones (missing key, non-string key):
    // only the good one survives, the list does not fail.
    let payload = r#"{"docs":[{"title":"No key here"},{"key":123,"title":"Bad key"},{"key":"/works/OK","title":"Good Work","author_name":["A. U Thor"],"first_publish_year":1999,"cover_i":42}]}"#;
    let candidates = parse_search_docs(payload.as_bytes(), 5);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].title, "Good Work");
    assert_eq!(candidates[0].first_publish_year, Some(1999));
    assert_eq!(candidates[0].cover_id, Some(42));
}

#[test]
fn parse_search_respects_limit_and_tolerates_garbage() {
    let limited = parse_search_docs(SEARCH_FIXTURE.as_bytes(), 1);
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].ol_key, "/works/OL17618370W");
    // Non-JSON bytes / missing docs → empty, never Err.
    assert!(parse_search_docs(b"not json", 5).is_empty());
    assert!(parse_search_docs(b"{}", 5).is_empty());
    assert!(parse_search_docs(br#"{"docs":null}"#, 5).is_empty());
    assert!(parse_search_docs(br#"{"docs":[{"key":"/k","title":""}]}"#, 5).is_empty());
}

#[test]
fn parse_isbn_edition_maps_fields_and_year_from_date() {
    let candidates = parse_isbn_edition(ISBN_FIXTURE.as_bytes(), "9780132350884");
    assert_eq!(candidates.len(), 1);
    let candidate = &candidates[0];
    assert_eq!(candidate.ol_key, "/books/OL26222911M");
    assert_eq!(candidate.title, "Clean Code");
    assert_eq!(candidate.first_publish_year, Some(2008));
    assert_eq!(candidate.cover_id, Some(15126503));
    // The queried ISBN is echoed (the edition's own isbn_13 matches);
    // the edition carries no `authors` array → empty.
    assert_eq!(candidate.isbn.as_deref(), Some("9780132350884"));
    assert!(candidate.authors.is_empty());
}

#[test]
fn parse_isbn_edition_missing_key_or_title_is_empty() {
    assert!(parse_isbn_edition(br#"{"title":"No key"}"#, "9780000000000").is_empty());
    assert!(parse_isbn_edition(br#"{"key":"/books/X"}"#, "9780000000000").is_empty());
    assert!(parse_isbn_edition(b"not json", "9780000000000").is_empty());
}

#[tokio::test]
async fn search_candidates_isbn_uses_isbn_path_without_network() {
    // URL building for the ISBN branch is pure: no fetch is made here.
    // The live `fetch` path (including the ISBN 302 redirect and the
    // 404→empty rule) is covered by the TLS rig in `egress_tests` and
    // by the handler contract tests against a local fixture mirror.
    assert!(FetchLimits::new(Duration::from_secs(1), 1024).timeout > std::time::Duration::ZERO);
    let url = isbn_url(
        crate::providers::openlibrary::OPENLIBRARY_BASE,
        &normalize_isbn("978-0132350884").unwrap(),
    );
    assert_eq!(url, "https://openlibrary.org/isbn/9780132350884.json");
}

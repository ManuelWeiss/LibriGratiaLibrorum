//! Format helper tests.
use crate::{clean_text_field, sort_key, unescape_xml};

#[test]
fn sort_key_moves_articles() {
    assert_eq!(sort_key("The Hobbit"), "hobbit, the");
    assert_eq!(sort_key("A Tale"), "tale, a");
    assert_eq!(sort_key("Dune"), "dune");
}

#[test]
fn unescape_handles_refs() {
    assert_eq!(unescape_xml("a &amp; b"), "a & b");
    assert_eq!(unescape_xml("&#65;&#x42;"), "AB");
    assert_eq!(unescape_xml("&bogus;"), "&bogus;");
}

#[test]
fn unescape_preserves_unicode_with_entities() {
    // Regression: non-ASCII text was mangled (byte-as-char) whenever
    // the string also contained an entity.
    assert_eq!(unescape_xml("café &amp; naïve — 😀"), "café & naïve — 😀");
    assert_eq!(unescape_xml("Renée &lt;3"), "Renée <3");
}

#[test]
fn unescape_is_single_pass_and_bounds_char_refs() {
    // Nested entities decode once, never recursively (no
    // billion-laughs amplification through this helper).
    assert_eq!(unescape_xml("&amp;amp;"), "&amp;");
    assert_eq!(unescape_xml("&amp;lt;"), "&lt;");
    // Out-of-range / NUL / surrogate refs stay literal.
    assert_eq!(unescape_xml("&#0;"), "&#0;");
    assert_eq!(unescape_xml("&#xD800;"), "&#xD800;");
    assert_eq!(unescape_xml("&#x110000;"), "&#x110000;");
    assert_eq!(unescape_xml("&#x1F600;"), "😀");
}

#[test]
fn clean_text_field_normalizes_blank_and_controls() {
    assert_eq!(clean_text_field("  hi  ", 10), Some("hi".to_string()));
    assert_eq!(
        clean_text_field("A\u{1}B\u{7f}", 10),
        Some("AB".to_string())
    );
    assert_eq!(clean_text_field("   ", 10), None);
    assert_eq!(clean_text_field("\u{1}\u{2}\u{7f}", 10), None);
    assert_eq!(clean_text_field("", 10), None);
    // Truncation lands on a char boundary.
    assert_eq!(clean_text_field("héllo", 2), Some("h".to_string()));
    assert_eq!(clean_text_field("héllo", 3), Some("hé".to_string()));
}

#[test]
fn is_garbage_field_flags_decode_soup_only() {
    use crate::is_garbage_field;
    // PalmDOC header bytes read as title: binary soup.
    assert!(is_garbage_field("DH\u{FFFD}n"));
    assert!(is_garbage_field("\u{FFFD}"));
    assert!(is_garbage_field(""));
    // >=30% replacement chars in a longer field.
    assert!(is_garbage_field("ab\u{FFFD}d\u{FFFD}f\u{FFFD}g"));
    assert!(is_garbage_field("abc\u{FFFD}\u{FFFD}\u{FFFD}def"));
    // Clean titles/authors, incl. legitimately short ones, are fine.
    assert!(!is_garbage_field("It"));
    assert!(!is_garbage_field("Dune"));
    assert!(!is_garbage_field("Grisham, John"));
    assert!(!is_garbage_field("Theodore Boone - The Accomplice"));
    // A single stray replacement char in a long title is not soup.
    assert!(!is_garbage_field(
        "A very long title with one \u{FFFD} inside"
    ));
    // ...but any replacement char in a short field is soup.
    assert!(is_garbage_field("ab\u{FFFD}c"));
}

// ---- MOBI ----

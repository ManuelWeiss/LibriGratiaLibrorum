//! Format helper tests.
use crate::{sort_key, unescape_xml};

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

// ---- MOBI ----

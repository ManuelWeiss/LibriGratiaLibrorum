//! EPUB text extraction + chunking tests.

use crate::formats_test_support::{CONTAINER, zip_bytes};
use crate::{ExtractedSection, ParseLimits, chunk_sections, extract_epub_text};
use std::io::Cursor;

fn epub_with_docs(docs: &[(&str, &str)]) -> Vec<u8> {
    let mut files: Vec<(&str, &[u8])> = vec![
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", CONTAINER.as_bytes()),
    ];
    let opf = r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>T</dc:title>
  </metadata>
  <manifest>
    <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
    <item id="t" href="t.xhtml" media-type="application/xhtml+xml"/>
    <item id="s" href="s.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine><itemref idref="t"/><itemref idref="s"/></spine>
</package>"#
        .to_string();
    files.push(("OEBPS/content.opf", opf.as_bytes()));
    let nav = r#"<?xml version="1.0"?>
<html xmlns="http://www.w3.org/1999/xhtml"><body><nav epub:type="toc"><ol><li><a href="t.xhtml">Chapter OneZZZ</a></li></ol></nav></body></html>"#;
    files.push(("OEBPS/nav.xhtml", nav.as_bytes()));
    for (name, body) in docs {
        files.push((name, body.as_bytes()));
    }
    zip_bytes(&files)
}

#[test]
fn strips_tags_keeps_order_and_paragraphs() {
    let bytes = epub_with_docs(&[
        (
            "OEBPS/t.xhtml",
            "<html><body><h1>HeadingOneAAA</h1><p>AlphaAAA bravo.</p><p>SecondAAA para.</p></body></html>",
        ),
        (
            "OEBPS/s.xhtml",
            "<html><body><p>BetaBBB body text here.</p></body></html>",
        ),
    ]);
    let sections = extract_epub_text(&mut Cursor::new(bytes), &ParseLimits::default()).unwrap();
    assert_eq!(sections.len(), 2);
    assert_eq!(sections[0].location, "t.xhtml");
    assert!(sections[0].text.contains("AlphaAAA bravo."));
    assert!(sections[0].chapter_title.as_deref() == Some("Chapter OneZZZ"));
    assert!(!sections[0].text.contains("<p>"));
    assert!(!sections[0].text.contains('<'));
    assert!(sections[0].text.contains('\n'), "paragraph break kept");
    assert_eq!(sections[1].location, "s.xhtml");
    assert!(sections[1].text.contains("BetaBBB"));
}

#[test]
fn chunking_is_deterministic_with_overlap() {
    let long = "word ".repeat(600);
    let sections = vec![ExtractedSection {
        chapter_title: Some("C".to_string()),
        location: "t.xhtml".to_string(),
        text: long,
    }];
    let a = chunk_sections(&sections);
    let b = chunk_sections(&sections);
    assert!(a.len() >= 2);
    assert_eq!(a.len(), b.len());
    for (x, y) in a.iter().zip(&b) {
        assert_eq!(x.chunk_index, y.chunk_index);
        assert_eq!(x.content, y.content);
    }
    assert!(a.iter().all(|c| c.content.chars().count() <= 1600));
}

#[test]
fn hostile_xxe_spine_doc_is_rejected() {
    let bytes = epub_with_docs(&[
        (
            "OEBPS/t.xhtml",
            r#"<!DOCTYPE html [<!ENTITY x SYSTEM "file:///etc/passwd">]><html><body><p>&x;</p></body></html>"#,
        ),
        ("OEBPS/s.xhtml", "<html><body><p>clean</p></body></html>"),
    ]);
    let r = extract_epub_text(&mut Cursor::new(bytes), &ParseLimits::default());
    assert!(r.is_err(), "DTD/entity docs must fail closed");
}

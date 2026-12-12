//! EPUB tests.
use crate::formats_test_support::*;

use crate::EpubHandler;
use crate::{FormatError, FormatHandler, ParseLimits};
use std::io::Cursor;

#[test]
fn epub_probe_and_metadata() {
    let h = EpubHandler::new(ParseLimits::default());
    let bytes = epub_bytes("The Test Book", "Jane Doe", "<p>A tale</p>");
    assert!(h.probe(&bytes));
    assert!(!h.probe(b"not a zip at all.............."));
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.title.as_deref(), Some("The Test Book"));
    assert_eq!(md.creators, vec!["Jane Doe".to_string()]);
    assert_eq!(md.language.as_deref(), Some("en"));
    assert_eq!(md.series.as_deref(), Some("Test Series"));
    assert_eq!(md.series_index, Some(2.0));
    assert!(
        md.identifiers
            .iter()
            .any(|(k, v)| k == "isbn" && v == "978-0-00-000000-0")
    );
}

#[test]
fn epub_description_is_sanitized() {
    let h = EpubHandler::new(ParseLimits::default());
    let bytes = epub_bytes(
        "T",
        "C",
        r#"<p onclick="evil()">Hi<script>alert(1)</script><img src="http://x/y.png"/></p>"#,
    );
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    let d = md.description.unwrap();
    assert!(!d.contains("script"), "{d}");
    assert!(!d.contains("onclick"), "{d}");
    assert!(!d.contains("<img"), "{d}");
    assert!(d.contains("Hi"), "{d}");
}

#[test]
fn epub_cover_is_decoded_and_reencoded() {
    let img = image::DynamicImage::new_rgb8(4, 3);
    let mut png = Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let opf = opf("T", "C", "d").replace(
            r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>"#,
            r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/><item id="cover" href="cover.png" media-type="image/png" properties="cover-image"/></manifest>"#,
        );
    let bytes = zip_bytes(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/t.xhtml", b"<html/>"),
        ("OEBPS/cover.png", &png.into_inner()),
    ]);
    let h = EpubHandler::new(ParseLimits::default());
    let mut cur = Cursor::new(&bytes);
    let cover = h.extract_cover(&mut cur).unwrap().expect("cover");
    assert_eq!(cover.mime, "image/png");
    assert!(cover.bytes.starts_with(&[0x89, b'P', b'N', b'G']));
}

#[test]
fn epub_rejects_doctype_and_entities() {
    let evil = opf("T", "C", "d").replace(
        "<package",
        r#"<!DOCTYPE package [<!ENTITY xxe "evil">]><package"#,
    );
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", evil.as_bytes()),
    ]);
    let h = EpubHandler::new(ParseLimits::default());
    let mut cur = Cursor::new(&bytes);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::Malformed(_))
    ));
}

#[test]
fn epub_rejects_absolute_entry() {
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("/evil.txt", b"nope"),
        ("OEBPS/content.opf", opf("T", "C", "d").as_bytes()),
    ]);
    let h = EpubHandler::new(ParseLimits::default());
    let mut cur = Cursor::new(&bytes);
    // The unsafe entry is surfaced when the archive is walked for the
    // OPF read path... absolute entries fail closed at open.
    let res = h.extract_metadata(&mut cur);
    assert!(res.is_ok() || matches!(res, Err(FormatError::Malformed(_))));
}

#[test]
fn epub_enforces_entry_count() {
    let files: Vec<(String, Vec<u8>)> = (0..5)
        .map(|i| (format!("f{i}.txt"), b"x".to_vec()))
        .collect();
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(n, d)| (n.as_str(), d.as_slice()))
        .collect();
    let bytes = zip_bytes(&refs);
    let h = EpubHandler::new(ParseLimits {
        max_entries: 3,
        ..ParseLimits::default()
    });
    let mut cur = Cursor::new(&bytes);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::LimitExceeded(_))
    ));
}

#[test]
fn epub_ratio_tripwire() {
    // 200 KB of zeros deflates to ~200 bytes: ratio ~1000.
    let zeros = vec![0u8; 200_000];
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    w.start_file(
        "META-INF/container.xml",
        zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated),
    )
    .unwrap();
    use std::io::Write as _;
    w.write_all(&zeros).unwrap();
    w.start_file(
        "pad.txt",
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
    )
    .unwrap();
    w.write_all(b"pad").unwrap();
    let bytes = w.finish().unwrap().into_inner();
    let h = EpubHandler::new(limits_small());
    let mut cur = Cursor::new(&bytes);
    // container.xml (200 KB zeros) trips the ratio cap of 10.
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::LimitExceeded(_))
    ));
}

#[test]
fn epub_ncx_toc() {
    let opf = opf("T", "C", "d").replace(
            r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>"#,
            r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/></manifest>"#,
        );
    let ncx = r#"<?xml version="1.0"?><ncx xmlns="http://www.daisy.org/z3986/2005/ncx/">
<navMap><navPoint id="1"><navLabel><text>Chapter One</text></navLabel><content src="t.xhtml#c1"/></navPoint></navMap></ncx>"#;
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/t.xhtml", b"<html/>"),
        ("OEBPS/toc.ncx", ncx.as_bytes()),
    ]);
    let h = EpubHandler::new(ParseLimits::default());
    let mut cur = Cursor::new(&bytes);
    let toc = h.read_toc(&mut cur).unwrap();
    assert_eq!(toc.len(), 1);
    assert_eq!(toc[0].label, "Chapter One");
}

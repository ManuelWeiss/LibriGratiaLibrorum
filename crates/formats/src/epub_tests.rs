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
    // Plan §5: no absolute entries anywhere in the archive, even
    // ones the metadata path never reads.
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::Malformed(_))
    ));
}

#[test]
fn epub_blank_and_control_fields_normalize_to_missing() {
    let h = EpubHandler::new(ParseLimits::default());
    // Raw control-only title/creator/description (quick-xml accepts
    // the bytes; the RawMetadata boundary must drop them).
    let bytes = epub_bytes("\u{1}\u{2}", "\u{7f}", "\u{1}\u{2}");
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.title, None);
    assert!(md.creators.is_empty());
    assert_eq!(md.description, None);
    // Whitespace-only title/creator.
    let bytes = epub_bytes("   ", " \t ", "   ");
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.title, None);
    assert!(md.creators.is_empty());
    // Embedded controls are stripped, not kept as truthy text.
    let bytes = epub_bytes("A\u{1}B", "C\u{2}D", "E\u{3}F");
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.title.as_deref(), Some("AB"));
    assert_eq!(md.creators, vec!["CD".to_string()]);
    // Language/publisher/subject/identifier control-only fields.
    let custom = format!(
        r#"<?xml version="1.0"?><package xmlns="http://www.idpf.org/2007/opf" version="3.0"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:title>T</dc:title><dc:language>{}</dc:language><dc:publisher>   </dc:publisher><dc:identifier>{}</dc:identifier><dc:subject>{}</dc:subject></metadata><manifest/></package>"#,
        "\u{1}", "\u{2}", "\u{1}"
    );
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", custom.as_bytes()),
    ]);
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.language, None);
    assert_eq!(md.publisher, None);
    assert!(md.identifiers.is_empty());
    assert!(md.subjects.is_empty());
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

#[test]
fn epub_series_index_must_be_finite() {
    let h = EpubHandler::new(ParseLimits::default());
    for (idx, expected) in [
        ("NaN", None),
        ("inf", None),
        ("-inf", None),
        ("1e999", None),
        ("2.5", Some(2.5)),
    ] {
        let opf = format!(
            "<?xml version=\"1.0\"?><package><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>T</dc:title><meta property=\"group-position\">{}</meta></metadata></package>",
            idx
        );
        let bytes = zip_bytes(&[
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
        ]);
        let mut cur = Cursor::new(&bytes);
        assert_eq!(
            h.extract_metadata(&mut cur).unwrap().series_index,
            expected,
            "{idx}"
        );
    }
}

#[test]
fn epub_opf_expired_deadline_is_timeout() {
    use crate::Deadline;
    use crate::epub::parse_opf;
    // >512 events so the periodic deadline check fires.
    let xml = format!(
        "<?xml version=\"1.0\"?><package>{}<metadata/></package>",
        "<x/>".repeat(600)
    );
    let limits = ParseLimits::default();
    assert!(matches!(
        parse_opf(xml.as_bytes(), &limits, &Deadline::expired()),
        Err(FormatError::Timeout)
    ));
}

#[test]
fn epub_utf16_without_bom_yields_error_not_panic() {
    let s = opf("T", "C", "d");
    let mut v = Vec::new();
    for u in s.encode_utf16() {
        v.extend_from_slice(&u.to_le_bytes());
    }
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", &v),
    ]);
    let h = EpubHandler::new(ParseLimits::default());
    let mut cur = Cursor::new(&bytes);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::Malformed(_))
    ));
}

#[test]
fn epub_billion_laughs_and_entity_variants_rejected() {
    let h = EpubHandler::new(ParseLimits::default());
    let lol = concat!(
        "<!DOCTYPE package [",
        r#"<!ENTITY lol "lollollollollollollollollollol">"#,
        r#"<!ENTITY lol2 "&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;&lol;">"#,
        r#"<!ENTITY lol3 "&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;&lol2;">"#,
        "]>",
    );
    // Classic expansion payload in the OPF.
    let opf_lol = format!("<?xml version=\"1.0\"?>{}{}", lol, opf("T", "C", "d"));
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", opf_lol.as_bytes()),
    ]);
    let mut cur = Cursor::new(&bytes);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::Malformed(_))
    ));
    // Same payload in the container document.
    let evil_container = format!(
        "<?xml version=\"1.0\"?>{}<container xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"OEBPS/content.opf\"/></rootfiles></container>",
        lol
    );
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", evil_container.as_bytes()),
        ("OEBPS/content.opf", opf("T", "C", "d").as_bytes()),
    ]);
    let mut cur = Cursor::new(&bytes);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::Malformed(_))
    ));
    // Undefined entity reference with no DTD: never expands.
    let bytes = epub_bytes("&lol3;", "C", "d");
    let mut cur = Cursor::new(&bytes);
    if let Ok(md) = h.extract_metadata(&mut cur) {
        let t = md.title.unwrap_or_default();
        assert!(!t.contains("lollol"), "{t}");
        assert!(t.len() < 100, "{t}");
    }
    // Repeated predefined entities stay linear: quick-xml drops
    // entity-only text runs (title missing), and the helper-level
    // single-pass decode is pinned in `formats_tests`. Either way
    // nothing expands beyond the input size (1000 chars here).
    let bytes = epub_bytes(&"&amp;".repeat(1000), "C", "d");
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    let t = md.title.unwrap_or_default();
    assert!(t.len() <= 1000, "{t:?}");
    assert!(!t.contains("amp;"), "{t:?}");
}

#[test]
fn epub_limits_matrix() {
    let bytes = epub_bytes("The Test Book", "Jane Doe", "desc");
    // Compressed file size.
    let h = EpubHandler::new(ParseLimits {
        max_compressed_bytes: 10,
        ..ParseLimits::default()
    });
    let mut cur = Cursor::new(&bytes);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::LimitExceeded(_))
    ));
    // Single entry / XML doc size (OPF larger than either cap).
    for limits in [
        ParseLimits {
            max_single_entry_bytes: 10,
            ..ParseLimits::default()
        },
        ParseLimits {
            max_xml_bytes: 50,
            ..ParseLimits::default()
        },
        ParseLimits {
            max_decompressed_bytes: 100,
            ..ParseLimits::default()
        },
    ] {
        let h = EpubHandler::new(limits);
        let mut cur = Cursor::new(&bytes);
        assert!(matches!(
            h.extract_metadata(&mut cur),
            Err(FormatError::LimitExceeded(_))
        ));
    }
    // Metadata field length: 70k title truncates to the 8 KiB
    // plain-text cap (owner-ordered tightening; descriptions exempt
    // at 64 KiB).
    let long_title = "x".repeat(70_000);
    let bytes2 = epub_bytes(&long_title, "C", "d");
    let h = EpubHandler::new(ParseLimits::default());
    let mut cur = Cursor::new(&bytes2);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.title.unwrap().len(), 8_192);
    let long_desc = "y".repeat(70_000);
    let bytes_desc = epub_bytes("T", "C", &long_desc);
    let mut cur = Cursor::new(&bytes_desc);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.description.unwrap().len(), 65_536);
    // XML depth in the OPF and in the container document.
    let deep_opf = format!(
        "<?xml version=\"1.0\"?><package>{}<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>T</dc:title></metadata></package>",
        "<a>".repeat(150)
    );
    let bytes3 = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", deep_opf.as_bytes()),
    ]);
    let mut cur = Cursor::new(&bytes3);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::LimitExceeded(_))
    ));
    let deep_container = format!(
        "<?xml version=\"1.0\"?><container>{}<rootfiles><rootfile full-path=\"OEBPS/content.opf\"/></rootfiles></container>",
        "<a>".repeat(150)
    );
    let bytes4 = zip_bytes(&[
        ("META-INF/container.xml", deep_container.as_bytes()),
        ("OEBPS/content.opf", opf("T", "C", "d").as_bytes()),
    ]);
    let mut cur = Cursor::new(&bytes4);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::LimitExceeded(_))
    ));
    // Entry path length: long OPF path via the container, and a
    // long unread entry (archive-wide check).
    let long_opf = format!("{}.opf", "a".repeat(50));
    let container_long = format!(
        "<?xml version=\"1.0\"?><container xmlns=\"urn:oasis:names:tc:opendocument:xmlns:container\"><rootfiles><rootfile full-path=\"{}\"/></rootfiles></container>",
        long_opf
    );
    let h = EpubHandler::new(ParseLimits {
        max_path_len: 10,
        ..ParseLimits::default()
    });
    let bytes5 = zip_bytes(&[
        ("META-INF/container.xml", container_long.as_bytes()),
        (long_opf.as_str(), opf("T", "C", "d").as_bytes()),
    ]);
    let mut cur = Cursor::new(&bytes5);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::LimitExceeded(_))
    ));
    let long_name = "a".repeat(200);
    let bytes6 = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        (long_name.as_str(), b"x"),
        ("OEBPS/content.opf", opf("T", "C", "d").as_bytes()),
    ]);
    let h = EpubHandler::new(ParseLimits {
        max_path_len: 100,
        ..ParseLimits::default()
    });
    let mut cur = Cursor::new(&bytes6);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::LimitExceeded(_))
    ));
    // Traversal entry, even unread, fails closed.
    let bytes7 = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("../evil.txt", b"y"),
        ("OEBPS/content.opf", opf("T", "C", "d").as_bytes()),
    ]);
    let h = EpubHandler::new(ParseLimits::default());
    let mut cur = Cursor::new(&bytes7);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::Malformed(_))
    ));
}

#[test]
fn epub_caps_creators_and_manifest() {
    let h = EpubHandler::new(ParseLimits::default());
    let many_creators = format!(
        "<?xml version=\"1.0\"?><package><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>T</dc:title>{}</metadata></package>",
        "<dc:creator>x</dc:creator>".repeat(1500)
    );
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", many_creators.as_bytes()),
    ]);
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.creators.len(), 1000);
    // A cover item pushed past the manifest cap never resolves.
    let img = image::DynamicImage::new_rgb8(4, 3);
    let mut png = Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = png.into_inner();
    let dummies = (0..10_001)
        .map(|i| format!(r#"<item id="d{i}" href="d{i}.xhtml" media-type="text/html"/>"#))
        .collect::<String>();
    let opf = format!(
        "<?xml version=\"1.0\"?><package><metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>T</dc:title></metadata><manifest>{}<item id=\"cover\" href=\"cover.png\" media-type=\"image/png\" properties=\"cover-image\"/></manifest></package>",
        dummies
    );
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/cover.png", &png),
    ]);
    let mut cur = Cursor::new(&bytes);
    assert!(h.extract_cover(&mut cur).unwrap().is_none());
}

#[test]
fn epub_cover_limits_and_hostiles() {
    // Valid image larger than the (test) pixel/edge caps.
    let img = image::DynamicImage::new_rgb8(10, 10);
    let mut png = Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let png = png.into_inner();
    let cover_opf = opf("T", "C", "d").replace(
        r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>"#,
        r#"<manifest><item id="cover" href="cover.png" media-type="image/png" properties="cover-image"/></manifest>"#,
    );
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", cover_opf.as_bytes()),
        ("OEBPS/cover.png", &png),
    ]);
    for limits in [
        ParseLimits {
            max_image_pixels: 50,
            ..ParseLimits::default()
        },
        ParseLimits {
            max_image_edge: 5,
            ..ParseLimits::default()
        },
    ] {
        let h = EpubHandler::new(limits);
        let mut cur = Cursor::new(&bytes);
        assert!(h.extract_cover(&mut cur).unwrap().is_none());
    }
    // Header claims 20000x20000 but the body is truncated/invalid:
    // rejected from the header, without needing a valid decode.
    let mut huge = png.clone();
    huge[16..20].copy_from_slice(&20_000u32.to_be_bytes());
    huge[20..24].copy_from_slice(&20_000u32.to_be_bytes());
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", cover_opf.as_bytes()),
        ("OEBPS/cover.png", &huge),
    ]);
    let h = EpubHandler::new(ParseLimits::default());
    let mut cur = Cursor::new(&bytes);
    assert!(h.extract_cover(&mut cur).unwrap().is_none());
    // SVG cover is never rasterized/served raw.
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><script>alert(1)</script></svg>"#;
    let svg_opf = opf("T", "C", "d").replace(
        r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>"#,
        r#"<manifest><item id="cover" href="cover.svg" media-type="image/svg+xml" properties="cover-image"/></manifest>"#,
    );
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", svg_opf.as_bytes()),
        ("OEBPS/cover.svg", svg.as_bytes()),
    ]);
    let mut cur = Cursor::new(&bytes);
    assert!(h.extract_cover(&mut cur).unwrap().is_none());
    // Cover href escaping the package resolves to nothing.
    let trav_opf = opf("T", "C", "d").replace(
        r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>"#,
        r#"<manifest><item id="cover" href="../../cover.png" media-type="image/png" properties="cover-image"/></manifest>"#,
    );
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", trav_opf.as_bytes()),
    ]);
    let mut cur = Cursor::new(&bytes);
    assert!(h.extract_cover(&mut cur).unwrap().is_none());
}

#[test]
fn epub_nested_zip_is_not_recursed() {
    let h = EpubHandler::new(ParseLimits::default());
    let inner = zip_bytes(&[("inner.txt", b"hello")]);
    // Nested archive as an ordinary entry: metadata still parses.
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", opf("T", "C", "d").as_bytes()),
        ("OEBPS/nested.zip", &inner),
    ]);
    let mut cur = Cursor::new(&bytes);
    assert_eq!(
        h.extract_metadata(&mut cur).unwrap().title.as_deref(),
        Some("T")
    );
    // Nested archive referenced as the cover: not a valid image.
    let cover_opf = opf("T", "C", "d").replace(
        r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>"#,
        r#"<manifest><item id="cover" href="nested.zip" media-type="application/zip" properties="cover-image"/></manifest>"#,
    );
    let bytes = zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", cover_opf.as_bytes()),
        ("OEBPS/nested.zip", &inner),
    ]);
    let mut cur = Cursor::new(&bytes);
    assert!(h.extract_cover(&mut cur).unwrap().is_none());
}

#[test]
fn epub_toc_hostiles_yield_empty_not_panic() {
    let h = EpubHandler::new(ParseLimits::default());
    let make = |toc_doc: &str, media: &str, href: &str| {
        let props = if href == "nav.xhtml" {
            r#" properties="nav""#
        } else {
            ""
        };
        let opf = opf("T", "C", "d").replace(
            r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>"#,
            &format!(
                r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/><item id="toc" href="{href}" media-type="{media}"{props}/></manifest>"#
            ),
        );
        zip_bytes(&[
            ("META-INF/container.xml", CONTAINER.as_bytes()),
            ("OEBPS/content.opf", opf.as_bytes()),
            ("OEBPS/t.xhtml", b"<html/>"),
            (href, toc_doc.as_bytes()),
        ])
    };
    // DTD payload in nav and in NCX: TOC parser bails, empty result.
    let bytes = make(
        "<!DOCTYPE html [<!ENTITY x \"y\">]><html><body><nav><a href=\"t.xhtml\">Ch</a></nav></body></html>",
        "application/xhtml+xml",
        "nav.xhtml",
    );
    let mut cur = Cursor::new(&bytes);
    assert!(h.read_toc(&mut cur).unwrap().is_empty());
    let bytes = make(
        "<!DOCTYPE ncx [<!ENTITY x \"y\">]><ncx><navMap><navPoint><navLabel><text>Ch</text></navLabel><content src=\"t.xhtml\"/></navPoint></navMap></ncx>",
        "application/x-dtbncx+xml",
        "toc.ncx",
    );
    let mut cur = Cursor::new(&bytes);
    assert!(h.read_toc(&mut cur).unwrap().is_empty());
    // Deeply nested nav markup: depth cap stops the walk.
    let deep = format!(
        "<html><body>{}<a href=\"t.xhtml\">Ch</a></body></html>",
        "<div>".repeat(150)
    );
    let bytes = make(&deep, "application/xhtml+xml", "nav.xhtml");
    let mut cur = Cursor::new(&bytes);
    assert!(h.read_toc(&mut cur).unwrap().is_empty());
}

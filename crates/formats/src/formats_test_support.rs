//! Test fixtures.

use crate::ParseLimits;
use std::io::Cursor;

pub(crate) fn limits_small() -> ParseLimits {
    ParseLimits {
        max_compression_ratio: 10,
        max_entries: 100,
        max_single_entry_bytes: 2_000_000,
        max_xml_bytes: 1_000_000,
        max_buffered_bytes: 8_000_000,
        per_file_timeout_secs: 10,
        ..ParseLimits::default()
    }
}

pub(crate) fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        w.start_file(
            *name,
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored),
        )
        .unwrap();
        use std::io::Write as _;
        w.write_all(data).unwrap();
    }
    w.finish().unwrap().into_inner()
}

pub(crate) const CONTAINER: &str = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#;

pub(crate) fn opf(title: &str, creator: &str, desc: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>{title}</dc:title>
    <dc:creator>{creator}</dc:creator>
    <dc:language>en</dc:language>
    <dc:description>{desc}</dc:description>
    <dc:identifier opf:scheme="isbn">978-0-00-000000-0</dc:identifier>
    <meta name="calibre:series" content="Test Series"/>
    <meta name="calibre:series_index" content="2"/>
  </metadata>
  <manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="t"/></spine>
</package>"#
    )
}

pub(crate) fn epub_bytes(title: &str, creator: &str, desc: &str) -> Vec<u8> {
    zip_bytes(&[
        ("mimetype", b"application/epub+zip"),
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", opf(title, creator, desc).as_bytes()),
        ("OEBPS/t.xhtml", b"<html><body>hi</body></html>"),
    ])
}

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

pub(crate) fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_be_bytes());
}

pub(crate) fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_be_bytes());
}

pub(crate) fn mobi_bytes(encoding: u32, encrypted: bool, with_exth: bool) -> Vec<u8> {
    let mut b = vec![0u8; 700];
    b[0..9].copy_from_slice(b"Test Book");
    b[60..64].copy_from_slice(b"BOOK");
    b[64..68].copy_from_slice(b"MOBI");
    put_u16(&mut b, 76, 1);
    put_u32(&mut b, 78, 100); // rec0 at 100
    let r = 100;
    put_u16(&mut b, r, 1); // no compression
    put_u16(&mut b, r + 12, u16::from(encrypted));
    b[r + 16..r + 20].copy_from_slice(b"MOBI");
    let m = r + 16;
    put_u32(&mut b, m + 4, 0xE8);
    put_u32(&mut b, m + 8, 2);
    put_u32(&mut b, m + 12, encoding);
    // Title/language/EXTH-flag are record-0-relative, title after EXTH.
    let title = b"Mob Title";
    let recs: &[&[u8]] = &[b"Jane Doe", b"Pub Co", b"<p>Desc</p>", b"978-0-00-000000-0"];
    let types = [100u32, 101, 103, 104];
    let exth_hlen = if with_exth {
        12 + recs.iter().map(|d| 8 + d.len()).sum::<usize>()
    } else {
        0
    };
    let e = m + 0xE8;
    let tpos = e + exth_hlen;
    b[tpos..tpos + title.len()].copy_from_slice(title);
    put_u32(&mut b, r + 0x54, (tpos - r) as u32);
    put_u32(&mut b, r + 0x58, title.len() as u32);
    put_u32(&mut b, r + 0x5C, 9);
    put_u32(&mut b, r + 0x80, if with_exth { 0x40 } else { 0 });
    if with_exth {
        b[e..e + 4].copy_from_slice(b"EXTH");
        put_u32(&mut b, e + 4, exth_hlen as u32);
        put_u32(&mut b, e + 8, recs.len() as u32);
        let mut cur = e + 12;
        for (t, d) in types.iter().zip(recs.iter()) {
            put_u32(&mut b, cur, *t);
            put_u32(&mut b, cur + 4, (8 + d.len()) as u32);
            b[cur + 8..cur + 8 + d.len()].copy_from_slice(d);
            cur += 8 + d.len();
        }
    }
    b
}

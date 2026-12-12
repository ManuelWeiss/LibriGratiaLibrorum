//! MOBI tests.
use crate::MobiHandler;
use crate::{FormatError, FormatHandler, ParseLimits};
use std::io::Cursor;

fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_be_bytes());
}
fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_be_bytes());
}

fn mobi_bytes(encoding: u32, encrypted: bool, with_exth: bool) -> Vec<u8> {
    let mut b = vec![0u8; 600];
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
    let title = b"Mob Title";
    let tpos = 100 + 200;
    b[tpos..tpos + title.len()].copy_from_slice(title);
    put_u32(&mut b, m + 0x54, 200);
    put_u32(&mut b, m + 0x58, title.len() as u32);
    put_u32(&mut b, m + 0x5C, 9);
    put_u32(&mut b, m + 0x80, if with_exth { 0x40 } else { 0 });
    if with_exth {
        let e = m + 0xE8;
        b[e..e + 4].copy_from_slice(b"EXTH");
        // 3 records: author, desc, isbn
        let recs: &[&[u8]] = &[b"Jane Doe", b"<p>Desc</p>", b"978-0-00-000000-0"];
        let types = [100u32, 103, 104];
        let hlen = 12 + recs.iter().map(|d| 8 + d.len()).sum::<usize>();
        put_u32(&mut b, e + 4, hlen as u32);
        put_u32(&mut b, e + 8, 3);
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

#[test]
fn mobi_probe_and_metadata() {
    let h = MobiHandler::new(ParseLimits::default());
    let bytes = mobi_bytes(65001, false, true);
    assert!(h.probe(&bytes));
    assert!(!h.probe(b"too short"));
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.title.as_deref(), Some("Mob Title"));
    assert_eq!(md.creators, vec!["Jane Doe".to_string()]);
    assert_eq!(md.language.as_deref(), Some("en"));
    assert!(md.description.unwrap().contains("Desc"));
    assert!(md.identifiers.iter().any(|(k, _)| k == "isbn"));
    // No EXTH: falls back to record title / PDB name.
    let no_exth = mobi_bytes(65001, false, false);
    let mut cur = Cursor::new(&no_exth);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.title.as_deref(), Some("Mob Title"));
}

#[test]
fn mobi_drm_is_flagged() {
    let h = MobiHandler::new(ParseLimits::default());
    let drm = mobi_bytes(65001, true, false);
    let mut cur = Cursor::new(&drm);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::Drm)
    ));
}

#[test]
fn mobi_rejects_garbage() {
    let h = MobiHandler::new(ParseLimits::default());
    let tiny = b"BOOKMOBI".to_vec();
    let mut cur = Cursor::new(&tiny);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::Malformed(_))
    ));
}

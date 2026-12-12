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
fn overwrite(hay: &mut [u8], needle: &[u8], replacement: &[u8]) {
    let pos = hay.windows(needle.len()).position(|w| w == needle).unwrap();
    hay[pos..pos + replacement.len()].copy_from_slice(replacement);
}

fn mobi_bytes(encoding: u32, encrypted: bool, with_exth: bool) -> Vec<u8> {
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

/// Miniaturized wimpy-title trigger: real title/author/publisher
/// live at record-0-relative offsets / in EXTH, while the old
/// MOBI-relative offsets hold the real file's trap values
/// (title 0/6 -> PalmDOC header, language 42, EXTH flag 0).
fn wimpy_like_bytes() -> Vec<u8> {
    let mut b = vec![0u8; 700];
    let name = b"Diary_of_a_Wimpy_Kid_03_-_The_L";
    b[0..name.len()].copy_from_slice(name);
    b[60..64].copy_from_slice(b"BOOK");
    b[64..68].copy_from_slice(b"MOBI");
    put_u16(&mut b, 76, 1);
    put_u32(&mut b, 78, 100);
    let r = 100;
    put_u16(&mut b, r, 1);
    put_u16(&mut b, r + 12, 0);
    b[r + 16..r + 20].copy_from_slice(b"MOBI");
    let m = r + 16;
    put_u32(&mut b, m + 4, 0xE8);
    put_u32(&mut b, m + 8, 2);
    put_u32(&mut b, m + 12, 65001);
    let title = b"Diary of a Wimpy Kid 03 - The Last Straw";
    let recs: &[&[u8]] = &[
        b"Jeff Kinney",
        b"Amulet Books",
        b"Diary of a Wimpy Kid 03 - The Last Straw",
        b"en",
    ];
    let types = [100u32, 101, 503, 524];
    let hlen = 12 + recs.iter().map(|d| 8 + d.len()).sum::<usize>();
    let e = m + 0xE8;
    let tpos = e + hlen;
    b[tpos..tpos + title.len()].copy_from_slice(title);
    put_u32(&mut b, r + 0x54, (tpos - r) as u32);
    put_u32(&mut b, r + 0x58, title.len() as u32);
    put_u32(&mut b, r + 0x5C, 9);
    put_u32(&mut b, r + 0x80, 0x40);
    // Traps at the (wrong) MOBI-relative offsets, as in the real file.
    put_u32(&mut b, m + 0x54, 0);
    put_u32(&mut b, m + 0x58, 6);
    put_u32(&mut b, m + 0x5C, 42);
    put_u32(&mut b, m + 0x80, 0);
    b[e..e + 4].copy_from_slice(b"EXTH");
    put_u32(&mut b, e + 4, hlen as u32);
    put_u32(&mut b, e + 8, recs.len() as u32);
    let mut cur = e + 12;
    for (t, d) in types.iter().zip(recs.iter()) {
        put_u32(&mut b, cur, *t);
        put_u32(&mut b, cur + 4, (8 + d.len()) as u32);
        b[cur + 8..cur + 8 + d.len()].copy_from_slice(d);
        cur += 8 + d.len();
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
    assert_eq!(md.publisher.as_deref(), Some("Pub Co"));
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
fn wimpy_like_record_relative_offsets_and_exth() {
    let h = MobiHandler::new(ParseLimits::default());
    let bytes = wimpy_like_bytes();
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(
        md.title.as_deref(),
        Some("Diary of a Wimpy Kid 03 - The Last Straw")
    );
    assert_eq!(md.creators, vec!["Jeff Kinney".to_string()]);
    assert_eq!(md.publisher.as_deref(), Some("Amulet Books"));
    assert_eq!(md.language.as_deref(), Some("en"));
}

#[test]
fn blank_and_control_only_fields_normalize_to_missing() {
    let h = MobiHandler::new(ParseLimits::default());
    // Control-only record title + author: PDB fallback, no creators.
    let mut bytes = mobi_bytes(65001, false, true);
    overwrite(&mut bytes, b"Mob Title", &[0, 2, 0, 0, 0, 2, 0, 0, 0]);
    overwrite(&mut bytes, b"Jane Doe", &[0, 1, 0, 0, 0, 0, 0, 0]);
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.title.as_deref(), Some("Test Book"));
    assert!(md.creators.is_empty());
    // Whitespace-only title/author/PDB name: all missing.
    let mut bytes = mobi_bytes(65001, false, true);
    overwrite(&mut bytes, b"Mob Title", b"         ");
    overwrite(&mut bytes, b"Jane Doe", b"        ");
    overwrite(&mut bytes, b"Test Book", b"         ");
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.title, None);
    assert!(md.creators.is_empty());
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

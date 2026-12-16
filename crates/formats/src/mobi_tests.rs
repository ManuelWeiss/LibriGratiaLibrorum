//! MOBI tests.
use crate::MobiHandler;
use crate::formats_test_support::*;
use crate::{FormatError, FormatHandler, ParseLimits};
use std::io::Cursor;

fn overwrite(hay: &mut [u8], needle: &[u8], replacement: &[u8]) {
    let pos = hay.windows(needle.len()).position(|w| w == needle).unwrap();
    hay[pos..pos + replacement.len()].copy_from_slice(replacement);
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

/// KF8 (AZW3) record-0 layout, mirrored from the real "Theodore Boone -
/// The Accomplice" file: MOBI version 8, header_len 0x108 (not classic
/// 0xE8), obfuscated PDB name, record title/language/EXTH-flag fields
/// all record-0-relative at 0x54/0x58/0x5C/0x80, EXTH right after the
/// MOBI header. KF8 does NOT shift these fields +16 — reading them at
/// record-0+0x64 (the MOBI-relative trap pair (0,8)) yields PalmDOC
/// header bytes ("DH�n"), not metadata.
fn kf8_like_bytes() -> Vec<u8> {
    let mut b = vec![0u8; 800];
    let name = b"CR!Z0JCWDD9YX5B35T2C6T3G65KYAA0";
    b[0..name.len()].copy_from_slice(name);
    b[60..64].copy_from_slice(b"BOOK");
    b[64..68].copy_from_slice(b"MOBI");
    put_u16(&mut b, 76, 1);
    put_u32(&mut b, 78, 100);
    let r = 100;
    put_u16(&mut b, r, 17480); // PalmDOC HUFF/CDIC compression
    put_u16(&mut b, r + 12, 0);
    b[r + 16..r + 20].copy_from_slice(b"MOBI");
    let m = r + 16;
    put_u32(&mut b, m + 4, 0x108); // KF8 header length
    put_u32(&mut b, m + 8, 2);
    put_u32(&mut b, m + 12, 65001);
    put_u32(&mut b, m + 20, 8); // MOBI version 8 = KF8
    let title = b"Theodore Boone - The Accomplice";
    let recs: &[&[u8]] = &[
        b"Grisham, John",
        b"Hodder & Stoughton",
        b"Theodore Boone: The Accomplice: Theodore Boone 7",
        b"en",
    ];
    let types = [100u32, 101, 503, 524];
    let hlen = 12 + recs.iter().map(|d| 8 + d.len()).sum::<usize>();
    let e = m + 0x108;
    let tpos = e + hlen;
    b[tpos..tpos + title.len()].copy_from_slice(title);
    // Record-0-relative title/language/EXTH-flag fields.
    put_u32(&mut b, r + 0x54, (tpos - r) as u32);
    put_u32(&mut b, r + 0x58, title.len() as u32);
    put_u32(&mut b, r + 0x5C, 9); // English
    put_u32(&mut b, r + 0x80, 0x50); // EXTH present (bit 0x40)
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
fn kf8_record_relative_offsets_and_exth() {
    let h = MobiHandler::new(ParseLimits::default());
    let bytes = kf8_like_bytes();
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    // EXTH 503 wins over the record title; author/publisher from
    // EXTH 100/101; language from EXTH 524 (header language 9 agrees).
    assert_eq!(
        md.title.as_deref(),
        Some("Theodore Boone: The Accomplice: Theodore Boone 7")
    );
    assert_eq!(md.creators, vec!["Grisham, John".to_string()]);
    assert_eq!(md.publisher.as_deref(), Some("Hodder & Stoughton"));
    assert_eq!(md.language.as_deref(), Some("en"));
    // Without EXTH, the record-0-relative record title is used and
    // the PDB fallback ("CR!Z0JCW...") is only used when the record
    // title is missing.
    let mut no_exth = kf8_like_bytes();
    put_u32(&mut no_exth, 100 + 0x80, 0);
    let mut cur = Cursor::new(&no_exth);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.title.as_deref(), Some("Theodore Boone - The Accomplice"));
    assert_eq!(md.language.as_deref(), Some("en"));
    assert!(md.creators.is_empty());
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
fn mobi_hostile_exth_offsets_and_lengths_never_panic() {
    let h = MobiHandler::new(ParseLimits::default());
    // Wrong title offsets/lengths (Wimpy-style traps and extremes):
    // each must be a Result, and any surviving title is normalized.
    for (toff, tlen) in [
        (0u32, 6u32),
        (u32::MAX, 10),
        (0, u32::MAX),
        (u32::MAX, u32::MAX),
        (300, 999_999),
        (100, 70_000),
    ] {
        let mut bytes = mobi_bytes(65001, false, true);
        put_u32(&mut bytes, 100 + 0x54, toff);
        put_u32(&mut bytes, 100 + 0x58, tlen);
        let mut cur = Cursor::new(&bytes);
        if let Ok(md) = h.extract_metadata(&mut cur) {
            assert!(
                md.title
                    .as_ref()
                    .is_none_or(|t| !t.chars().any(|c| c.is_control()))
            );
        }
    }
    // EXTH header/record length and count extremes.
    let e = 116 + 0xE8;
    for (hlen, count) in [
        (0u32, 4u32),
        (11, 4),
        (12, 0),
        (12, 4097),
        (12, u32::MAX),
        (u32::MAX, 4),
        (u32::MAX, u32::MAX),
    ] {
        let mut bytes = mobi_bytes(65001, false, true);
        put_u32(&mut bytes, e + 4, hlen);
        put_u32(&mut bytes, e + 8, count);
        let mut cur = Cursor::new(&bytes);
        let _ = h.extract_metadata(&mut cur); // Result, never panic
    }
    for (rtype, rlen) in [
        (100u32, 0u32),
        (100, 7),
        (100, 8),
        (100, u32::MAX),
        (u32::MAX, 16),
        (0, 16),
    ] {
        let mut bytes = mobi_bytes(65001, false, true);
        put_u32(&mut bytes, e + 12, rtype);
        put_u32(&mut bytes, e + 16, rlen);
        let mut cur = Cursor::new(&bytes);
        let _ = h.extract_metadata(&mut cur);
    }
    // record0 / MOBI header_len extremes.
    for (hlen, rec0) in [
        (0u32, 100u32),
        (0x83, 100),
        (0x84, 100),
        (u32::MAX, 100),
        (0xE8, 0),
        (0xE8, u32::MAX),
        (0xE8, 690),
        (0xE8, 700),
    ] {
        let mut bytes = mobi_bytes(65001, false, true);
        put_u32(&mut bytes, 116 + 4, hlen);
        put_u32(&mut bytes, 78, rec0);
        let mut cur = Cursor::new(&bytes);
        let _ = h.extract_metadata(&mut cur);
    }
}

#[test]
fn mobi_binary_as_text_records_normalize() {
    let h = MobiHandler::new(ParseLimits::default());
    // Binary bytes in the UTF-8 record title: lossy decode keeps
    // printable fragments, drops controls, never panics.
    let mut bytes = mobi_bytes(65001, false, true);
    overwrite(
        &mut bytes,
        b"Mob Title",
        &[0xFF, 0xFE, 0xC3, 0x28, 0xE0, 0x80, 0x80, 0xF0, 0x28],
    );
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    let t = md.title.expect("lossy title");
    assert!(!t.chars().any(|c| c.is_control()), "{t:?}");
    // Win1252: 0x81 maps to U+FFFD, not a control char.
    let mut bytes = mobi_bytes(1252, false, true);
    overwrite(
        &mut bytes,
        b"Mob Title",
        &[0x93, 0x94, 0xE9, 0x81, 0x20, 0x41, 0x42, 0x43, 0x44],
    );
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert!(md.title.unwrap().contains('\u{FFFD}'));
    // Binary author (all byte classes): surviving creators are
    // control-free.
    let mut bytes = mobi_bytes(65001, false, true);
    overwrite(
        &mut bytes,
        b"Jane Doe",
        &[0, 1, 0xFF, 0x41, 0x80, 0x09, 0xFE, 0x42],
    );
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    for c in &md.creators {
        assert!(!c.chars().any(|ch| ch.is_control()), "{c:?}");
    }
}

#[test]
fn mobi_description_control_only_is_missing() {
    let h = MobiHandler::new(ParseLimits::default());
    // EXTH 103 description "<p>Desc</p>" with control-only text.
    let mut bytes = mobi_bytes(65001, false, true);
    overwrite(&mut bytes, b"Desc", &[1, 2, 3, 4]);
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.description, None);
    // Whitespace-only description markup is missing too.
    let mut bytes = mobi_bytes(65001, false, true);
    overwrite(&mut bytes, b"Desc", b"    ");
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert_eq!(md.description, None);
    // A real description is still kept (and sanitized).
    let bytes = mobi_bytes(65001, false, true);
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    assert!(md.description.unwrap().contains("Desc"));
}

#[test]
fn mobi_buffered_size_limit() {
    let bytes = mobi_bytes(65001, false, true);
    let h = MobiHandler::new(ParseLimits {
        max_buffered_bytes: 100,
        ..ParseLimits::default()
    });
    let mut cur = Cursor::new(&bytes);
    assert!(matches!(
        h.extract_metadata(&mut cur),
        Err(FormatError::LimitExceeded(_))
    ));
}

#[test]
fn mobi_field_length_truncates() {
    let bytes = mobi_bytes(65001, false, true);
    let h = MobiHandler::new(ParseLimits {
        max_field_len: 5,
        ..ParseLimits::default()
    });
    let mut cur = Cursor::new(&bytes);
    let md = h.extract_metadata(&mut cur).unwrap();
    // The record title (9 bytes) exceeds the cap, so it is skipped
    // wholesale and the PDB fallback ("Test Book") is used instead,
    // truncated to the cap like every other field.
    assert_eq!(md.title.as_deref(), Some("Test"));
    assert_eq!(md.creators, vec!["Jane".to_string()]);
    for field in [&md.title, &md.publisher] {
        assert!(field.as_ref().is_none_or(|s| s.len() <= 5));
    }
}

#[test]
fn mobi_expired_deadline_is_timeout() {
    use crate::Deadline;
    use crate::mobi::parse_mobi;
    let bytes = mobi_bytes(65001, false, true);
    let limits = ParseLimits::default();
    assert!(matches!(
        parse_mobi(&bytes, &limits, &Deadline::expired()),
        Err(FormatError::Timeout)
    ));
    assert!(Deadline::expired().check().is_err());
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

//! Hostile-input round: proptest properties over arbitrary bytes,
//! mutated valid skeletons and structured MOBI header fields, plus
//! deterministic truncation sweeps. Invariants: never panic, always
//! `Result`, and any extracted string is normalized (no control
//! chars, blank/control-only never present, bounded lengths).
use crate::formats_test_support::*;
use crate::{
    EpubHandler, FormatHandler, MobiHandler, ParseLimits, RawMetadata, TocEntry, unescape_xml,
};
use proptest::prelude::*;
use std::io::Cursor;

fn assert_normalized(md: &RawMetadata, limits: &ParseLimits) {
    for s in [&md.title, &md.language, &md.publisher, &md.series]
        .into_iter()
        .flatten()
    {
        assert!(!s.is_empty(), "empty field present: {s:?}");
        assert!(
            !s.chars().any(|c| c.is_control()),
            "control chars in field: {s:?}"
        );
        assert!(s.len() <= limits.max_field_len, "field too long");
    }
    if let Some(d) = &md.description {
        assert!(!d.is_empty());
        assert!(
            !d.chars().any(|c| c.is_control()),
            "controls in desc: {d:?}"
        );
        assert!(d.len() <= limits.max_description_len);
    }
    for c in &md.creators {
        assert!(!c.is_empty());
        assert!(
            !c.chars().any(|ch| ch.is_control()),
            "controls in creator: {c:?}"
        );
        assert!(c.len() <= limits.max_field_len);
    }
    assert!(md.creators.len() <= 1000);
    assert!(md.identifiers.len() <= 100);
    assert!(md.subjects.len() <= 100);
    for (k, v) in &md.identifiers {
        assert!(!k.is_empty() && k.len() <= 128 && !k.chars().any(|c| c.is_control()));
        assert!(!v.is_empty() && v.len() <= limits.max_field_len);
        assert!(!v.chars().any(|c| c.is_control()));
    }
    for s in &md.subjects {
        assert!(!s.is_empty() && s.len() <= 128 && !s.chars().any(|c| c.is_control()));
    }
    if let Some(v) = md.series_index {
        assert!(v.is_finite(), "non-finite series_index: {v}");
    }
}

fn assert_normalized_toc(entries: &[TocEntry]) {
    assert!(entries.len() <= 2000);
    for e in entries {
        assert!(!e.label.is_empty() && !e.label.chars().any(|c| c.is_control()));
        assert!(e.label.len() <= 500);
        assert!(!e.href.is_empty() && !e.href.chars().any(|c| c.is_control()));
        assert!(e.href.len() <= 1024);
    }
}

fn run_epub(bytes: &[u8]) {
    let limits = ParseLimits::default();
    let h = EpubHandler::new(limits.clone());
    let _ = h.probe(bytes);
    let mut cur = Cursor::new(bytes);
    if let Ok(md) = h.extract_metadata(&mut cur) {
        assert_normalized(&md, &limits);
    }
    let mut cur = Cursor::new(bytes);
    if let Ok(Some(cover)) = h.extract_cover(&mut cur) {
        assert_eq!(cover.mime, "image/png");
        assert!(cover.bytes.starts_with(&[0x89, b'P', b'N', b'G']));
    }
    let mut cur = Cursor::new(bytes);
    if let Ok(toc) = h.read_toc(&mut cur) {
        assert_normalized_toc(&toc);
    }
}

fn run_mobi(bytes: &[u8]) {
    let limits = ParseLimits::default();
    let h = MobiHandler::new(limits.clone());
    let _ = h.probe(bytes);
    let mut cur = Cursor::new(bytes);
    if let Ok(md) = h.extract_metadata(&mut cur) {
        assert_normalized(&md, &limits);
    }
    let mut cur = Cursor::new(bytes);
    assert!(h.extract_cover(&mut cur).is_ok());
    let mut cur = Cursor::new(bytes);
    assert!(h.read_toc(&mut cur).is_ok());
}

fn epub_with_toc() -> Vec<u8> {
    let opf = opf("T", "C", "d").replace(
        r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/></manifest>"#,
        r#"<manifest><item id="t" href="t.xhtml" media-type="application/xhtml+xml"/><item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/><item id="ncx" href="toc.ncx" media-type="application/x-dtbncx+xml"/></manifest>"#,
    );
    let nav = r#"<?xml version="1.0"?><html xmlns="http://www.w3.org/1999/xhtml"><body><nav><ol><li><a href="t.xhtml">Chapter One</a></li></ol></nav></body></html>"#;
    let ncx = r#"<?xml version="1.0"?><ncx xmlns="http://www.daisy.org/z3986/2005/ncx/"><navMap><navPoint id="1"><navLabel><text>Chapter One</text></navLabel><content src="t.xhtml#c1"/></navPoint></navMap></ncx>"#;
    zip_bytes(&[
        ("META-INF/container.xml", CONTAINER.as_bytes()),
        ("OEBPS/content.opf", opf.as_bytes()),
        ("OEBPS/t.xhtml", b"<html/>"),
        ("OEBPS/nav.xhtml", nav.as_bytes()),
        ("OEBPS/toc.ncx", ncx.as_bytes()),
    ])
}

type Mutations = (Vec<(usize, u8)>, usize);

fn apply_mutations(base: &[u8], (mutations, trunc): Mutations) -> Vec<u8> {
    let mut v = base.to_vec();
    for (pos, val) in mutations {
        if pos < v.len() {
            v[pos] = val;
        }
    }
    // `trunc == base+1` encodes "no truncation".
    if trunc <= v.len() {
        v.truncate(trunc);
    }
    v
}

fn mutation_strategy(base_len: usize) -> impl Strategy<Value = Mutations> {
    (
        prop::collection::vec((0usize..2048, any::<u8>()), 0..=8),
        0..=(base_len + 1),
    )
}

fn mutated_epub_strategy() -> impl Strategy<Value = Vec<u8>> {
    let base = epub_with_toc();
    let len = base.len();
    mutation_strategy(len).prop_map(move |m| apply_mutations(&base, m))
}

fn mutated_mobi_strategy() -> impl Strategy<Value = Vec<u8>> {
    let base = mobi_bytes(65001, false, true);
    let len = base.len();
    mutation_strategy(len).prop_map(move |m| apply_mutations(&base, m))
}

fn hostile_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just('a'),
            Just('b'),
            Just(' '),
            Just('\u{1}'),
            Just('\u{7f}'),
            Just('é'),
            Just('😀'),
            Just('—'),
        ],
        0..=24usize,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

fn entity_text() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof![
            Just('&'),
            Just(';'),
            Just('#'),
            Just('a'),
            Just('m'),
            Just('p'),
            Just('l'),
            Just('t'),
            Just('x'),
            Just('0'),
            Just('9'),
            Just('é'),
            Just('😀'),
            Just(' '),
        ],
        0..=32usize,
    )
    .prop_map(|chars| chars.into_iter().collect())
}

fn clean_oracle(raw: &str) -> Option<String> {
    let cleaned: String = raw.chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..=512usize)) {
        run_epub(&bytes);
        run_mobi(&bytes);
    }

    #[test]
    fn mutated_epub_skeleton_never_panics(bytes in mutated_epub_strategy()) {
        run_epub(&bytes);
    }

    #[test]
    fn mutated_mobi_skeleton_never_panics(bytes in mutated_mobi_strategy()) {
        run_mobi(&bytes);
    }

    #[test]
    fn structured_mobi_header_fields_never_panic(
        fields in (
            any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(), any::<u32>(),
            any::<u32>(), any::<u32>(),
            (0..5u32).prop_map(|i| [100u32, 0, 700, u32::MAX, 50][i as usize]),
            (0..4u32).prop_map(|i| [1252u32, 65001, 0, 9999][i as usize]),
            (0..5u32).prop_map(|i| [1u16, 2, 17480, 0, 9999][i as usize]),
        )
    ) {
        let (t_off, t_len, header_len, exth_hlen, exth_count, rtype, rlen, rec0, encoding, compression) = fields;
        let mut b = mobi_bytes(65001, false, true);
        put_u32(&mut b, 78, rec0);
        put_u16(&mut b, 100, compression);
        put_u32(&mut b, 116 + 4, header_len);
        put_u32(&mut b, 116 + 12, encoding);
        put_u32(&mut b, 100 + 0x54, t_off);
        put_u32(&mut b, 100 + 0x58, t_len);
        let e = 116 + 0xE8;
        put_u32(&mut b, e + 4, exth_hlen);
        put_u32(&mut b, e + 8, exth_count);
        put_u32(&mut b, e + 12, rtype);
        put_u32(&mut b, e + 16, rlen);
        run_mobi(&b);
    }

    #[test]
    fn epub_metadata_strings_normalize(
        title in hostile_text(), creator in hostile_text(), desc in hostile_text()
    ) {
        let bytes = epub_bytes(&title, &creator, &desc);
        let limits = ParseLimits::default();
        let h = EpubHandler::new(limits.clone());
        let mut cur = Cursor::new(&bytes);
        if let Ok(md) = h.extract_metadata(&mut cur) {
            assert_normalized(&md, &limits);
            assert_eq!(md.title, clean_oracle(&title), "title {title:?}");
            assert_eq!(md.creators, clean_oracle(&creator).into_iter().collect::<Vec<_>>());
            assert_eq!(md.description.is_some(), clean_oracle(&desc).is_some(), "desc {desc:?}");
        }
    }

    #[test]
    fn unescape_xml_never_expands(s in entity_text()) {
        let out = unescape_xml(&s);
        assert!(out.len() <= s.len(), "expanded: {s:?} -> {out:?}");
        if !s.contains('&') {
            assert_eq!(out, s);
        }
    }
}

#[test]
fn mobi_truncation_sweep_no_panic() {
    let base = mobi_bytes(65001, false, true);
    let limits = ParseLimits::default();
    let h = MobiHandler::new(limits.clone());
    for n in 0..=base.len() {
        let mut cur = Cursor::new(&base[..n]);
        if let Ok(md) = h.extract_metadata(&mut cur) {
            assert_normalized(&md, &limits);
        }
    }
}

#[test]
fn epub_truncation_sweep_no_panic() {
    let base = epub_with_toc();
    let limits = ParseLimits::default();
    let h = EpubHandler::new(limits.clone());
    for n in 0..=base.len() {
        let mut cur = Cursor::new(&base[..n]);
        if let Ok(md) = h.extract_metadata(&mut cur) {
            assert_normalized(&md, &limits);
        }
    }
}

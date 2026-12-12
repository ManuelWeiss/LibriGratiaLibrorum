//! MOBI/AZW3 record parsing.
use super::{LANGS, be_u16, be_u32};
use crate::{
    Deadline, FormatError, ParseLimits, RawMetadata, malformed, sanitize_description,
    truncate_field,
};

pub(crate) fn decode_text(bytes: &[u8], encoding: u32) -> String {
    if encoding == 65001 {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        decode_win1252(bytes)
    }
}

/// Windows-1252 with 0x81/0x8D/0x8F/0x90/0x9D mapped to U+FFFD.
pub(crate) fn decode_win1252(bytes: &[u8]) -> String {
    const EXTRA: [char; 32] = [
        '€', '\u{FFFD}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{FFFD}', 'Ž',
        '\u{FFFD}', '\u{FFFD}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ',
        '\u{FFFD}', 'ž', 'Ÿ',
    ];
    let mut out = String::with_capacity(bytes.len());
    for &b in bytes {
        if b < 0x80 {
            out.push(b as char);
        } else if b < 0xA0 {
            out.push(EXTRA[(b - 0x80) as usize]);
        } else {
            out.push(b as char);
        }
    }
    out
}

pub(crate) fn parse_mobi(
    b: &[u8],
    limits: &ParseLimits,
    deadline: &Deadline,
) -> Result<RawMetadata, FormatError> {
    if b.len() < 78 {
        return Err(malformed("file too small for PalmDB header"));
    }
    if &b[60..64] != b"BOOK" {
        return Err(malformed("not a PalmDB book"));
    }
    let num_records = be_u16(b, 76)? as usize;
    if num_records == 0 {
        return Err(malformed("no records"));
    }
    let rec0 = be_u32(b, 78)? as usize;
    if rec0.checked_add(20).is_none_or(|e| e > b.len()) {
        return Err(malformed("record0 out of range"));
    }
    let compression = be_u16(b, rec0)?;
    if !matches!(compression, 1 | 2 | 17480) {
        return Err(malformed("unknown PalmDOC compression"));
    }
    if be_u16(b, rec0 + 12)? != 0 {
        return Err(FormatError::Drm);
    }
    if b.get(rec0 + 16..rec0 + 20) != Some(b"MOBI".as_slice()) {
        return Err(malformed("record0 is not MOBI"));
    }
    let m = rec0 + 16;
    let header_len = be_u32(b, m + 4)? as usize;
    if header_len < 0x84 || m.checked_add(header_len).is_none_or(|e| e > b.len()) {
        return Err(malformed("truncated MOBI header"));
    }
    let encoding = be_u32(b, m + 12)?;
    if encoding != 1252 && encoding != 65001 {
        return Err(malformed("unsupported text encoding"));
    }
    deadline.check()?;

    // PDB fallback title (bytes 0..32, NUL-trimmed).
    let pdb_name = b
        .get(..32)
        .unwrap_or_default()
        .iter()
        .take_while(|&&c| c != 0)
        .copied()
        .collect::<Vec<_>>();
    let mut title = if pdb_name.is_empty() {
        None
    } else {
        Some(truncate_field(
            decode_text(&pdb_name, encoding).trim(),
            limits.max_field_len,
        ))
    };

    let t_off = be_u32(b, m + 0x54)? as usize;
    let t_len = be_u32(b, m + 0x58)? as usize;
    let t_start = rec0
        .checked_add(t_off)
        .ok_or_else(|| malformed("bad title offset"))?;
    let t_end = t_start
        .checked_add(t_len)
        .ok_or_else(|| malformed("bad title offset"))?;
    if t_end <= b.len() && t_len > 0 && t_len <= limits.max_field_len {
        let t = decode_text(&b[t_start..t_end], encoding);
        let t = t.trim();
        if !t.is_empty() {
            title = Some(truncate_field(t, limits.max_field_len));
        }
    }

    let lang_id = be_u32(b, m + 0x5C)?;
    let language = LANGS
        .iter()
        .find(|(id, _)| *id == lang_id)
        .map(|(_, tag)| tag.to_string());

    let mut author: Option<String> = None;
    let mut publisher: Option<String> = None;
    let mut description: Option<String> = None;
    let mut isbn: Option<String> = None;
    let mut exth_title: Option<String> = None;

    if be_u32(b, m + 0x80)? & 0x40 != 0 {
        let e = m + header_len;
        if e.checked_add(12).is_none_or(|x| x > b.len()) {
            return Err(malformed("truncated EXTH header"));
        }
        if &b[e..e + 4] != b"EXTH" {
            return Err(malformed("bad EXTH magic"));
        }
        let hlen = be_u32(b, e + 4)? as usize;
        let count = be_u32(b, e + 8)? as usize;
        if count > 4096 || e.checked_add(hlen).is_none_or(|x| x > b.len()) {
            return Err(malformed("bad EXTH header"));
        }
        let mut cur = e + 12;
        let end = e + hlen;
        for _ in 0..count {
            deadline.check()?;
            if cur.checked_add(8).is_none_or(|x| x > end) {
                return Err(malformed("truncated EXTH record"));
            }
            let rtype = be_u32(b, cur)?;
            let rlen = be_u32(b, cur + 4)? as usize;
            if rlen < 8 || cur.checked_add(rlen).is_none_or(|x| x > end) {
                return Err(malformed("bad EXTH record length"));
            }
            let data = &b[cur + 8..cur + rlen];
            match rtype {
                100 => {
                    author = Some(truncate_field(
                        decode_text(data, encoding).trim(),
                        limits.max_field_len,
                    ));
                }
                101 => {
                    publisher = Some(truncate_field(
                        decode_text(data, encoding).trim(),
                        limits.max_field_len,
                    ));
                }
                103 => {
                    description = Some(truncate_field(
                        &sanitize_description(&decode_text(data, encoding)),
                        limits.max_field_len,
                    ));
                }
                104 => {
                    isbn = Some(truncate_field(decode_text(data, encoding).trim(), 128));
                }
                503 => {
                    exth_title = Some(truncate_field(
                        decode_text(data, encoding).trim(),
                        limits.max_field_len,
                    ));
                }
                _ => {}
            }
            if rlen == 0 {
                break;
            }
            cur += rlen;
        }
    }

    if let Some(t) = exth_title
        && !t.is_empty()
    {
        title = Some(t);
    }

    let mut identifiers = Vec::new();
    if let Some(v) = isbn
        && !v.is_empty()
    {
        identifiers.push(("isbn".to_string(), v));
    }

    Ok(RawMetadata {
        title,
        creators: author.into_iter().collect(),
        language,
        description,
        identifiers,
        subjects: Vec::new(),
        series: None,
        series_index: None,
        publisher,
    })
}

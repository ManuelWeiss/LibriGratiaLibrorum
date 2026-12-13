//! EPUB cover decode + nav/NCX TOC parsing.
use super::{COVER_MAX_BYTES, MAX_TOC_ENTRIES, local};
use crate::{
    Cover, Deadline, ParseLimits, TocEntry, check_xml_bytes, clean_text_field, unescape_xml,
};
use quick_xml::{Reader, events::Event};
use std::io::Cursor;

pub(crate) fn decode_cover(bytes: &[u8], limits: &ParseLimits) -> Option<Cover> {
    if bytes.len() as u64 > COVER_MAX_BYTES {
        return None;
    }
    let mime = infer::get(bytes)?.mime_type();
    if !mime.starts_with("image/") || mime == "image/svg+xml" {
        return None;
    }
    // Dimensions come from the image header *before* decoding: a
    // post-decode check would only run after the decoder has already
    // allocated the full pixel buffer for a hostile-size image.
    let (w, h) = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    if w == 0 || h == 0 || w > limits.max_image_edge || h > limits.max_image_edge {
        return None;
    }
    if (w as u64) * (h as u64) > limits.max_image_pixels {
        return None;
    }
    let img = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?;
    let mut out = Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).ok()?;
    Some(Cover {
        bytes: out.into_inner(),
        mime: "image/png".to_string(),
    })
}

/// Best-effort EPUB3 nav TOC: labels of `<a>` links in document order.
pub(crate) fn parse_nav(
    bytes: &[u8],
    _base: &str,
    limits: &ParseLimits,
    deadline: &Deadline,
) -> Vec<TocEntry> {
    let xml = match check_xml_bytes(bytes) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut capturing: Option<String> = None;
    let mut label = String::new();
    let mut depth: u32 = 0;
    while let Ok(ev) = reader.read_event_into(&mut buf) {
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    break;
                }
                let is_empty = matches!(ev, Event::Empty(_));
                if local(e.name().into_inner()) == "a" && capturing.is_none() {
                    let mut href = None;
                    for a in e.attributes().flatten() {
                        if local(a.key.into_inner()) == "href" {
                            href = Some(unescape_xml(&a.value));
                        }
                    }
                    if let Some(h) = href
                        && !h.is_empty()
                        && !h.starts_with('#')
                    {
                        capturing = Some(h);
                        label.clear();
                    }
                    if is_empty && let Some(h) = capturing.take() {
                        push_toc(&mut out, String::new(), &h, limits);
                    }
                }
                if is_empty {
                    depth -= 1;
                }
            }
            Event::Text(ref e) => {
                if capturing.is_some() {
                    label.push_str(&e.xml10_content());
                }
            }
            Event::CData(ref e) => {
                if capturing.is_some() {
                    let s: &str = e;
                    label.push_str(s);
                }
            }
            Event::End(ref e) => {
                depth = depth.saturating_sub(1);
                if local(e.name().into_inner()) == "a"
                    && let Some(h) = capturing.take()
                {
                    push_toc(&mut out, label.clone(), &h, limits);
                    label.clear();
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
        if toc_bounds_reached(&out, deadline) {
            break;
        }
    }
    out
}

fn push_toc(out: &mut Vec<TocEntry>, label: String, href: &str, limits: &ParseLimits) {
    let label = label.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some(label) = clean_text_field(&label, limits.max_field_len.min(500)) else {
        return;
    };
    let Some(href) = clean_text_field(href, 1024) else {
        return;
    };
    out.push(TocEntry { label, href });
}

/// Best-effort NCX TOC: navPoint labels with content srcs.
pub(crate) fn parse_ncx(
    bytes: &[u8],
    _base: &str,
    limits: &ParseLimits,
    deadline: &Deadline,
) -> Vec<TocEntry> {
    #[derive(Default)]
    struct Point {
        label: String,
        src: Option<String>,
        in_label: bool,
    }
    let xml = match check_xml_bytes(bytes) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut out = Vec::new();
    let mut stack: Vec<Point> = Vec::new();
    let mut depth: u32 = 0;
    while let Ok(ev) = reader.read_event_into(&mut buf) {
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) => {
                depth += 1;
                if depth > limits.max_xml_depth {
                    break;
                }
                let name = local(e.name().into_inner()).to_string();
                let is_empty = matches!(ev, Event::Empty(_));
                match name.as_str() {
                    "navPoint" if !is_empty => stack.push(Point::default()),
                    "navLabel" => {
                        if let Some(p) = stack.last_mut() {
                            p.in_label = true;
                        }
                    }
                    "text" => {}
                    "content" => {
                        for a in e.attributes().flatten() {
                            if local(a.key.into_inner()) == "src"
                                && let Some(p) = stack.last_mut()
                            {
                                p.src = Some(unescape_xml(&a.value));
                            }
                        }
                        if is_empty {
                            // nothing more to do
                        }
                    }
                    _ => {}
                }
                if is_empty {
                    depth -= 1;
                    if name == "navLabel"
                        && let Some(p) = stack.last_mut()
                    {
                        p.in_label = false;
                    }
                }
            }
            Event::Text(ref e) => {
                if let Some(p) = stack.last_mut()
                    && p.in_label
                {
                    p.label.push_str(&e.xml10_content());
                }
            }
            Event::CData(ref e) => {
                if let Some(p) = stack.last_mut()
                    && p.in_label
                {
                    let s: &str = e;
                    p.label.push_str(s);
                }
            }
            Event::End(ref e) => {
                depth = depth.saturating_sub(1);
                match local(e.name().into_inner()) {
                    "navLabel" => {
                        if let Some(p) = stack.last_mut() {
                            p.in_label = false;
                        }
                    }
                    "navPoint" => {
                        if let Some(p) = stack.pop()
                            && let Some(src) = p.src
                            && !src.is_empty()
                        {
                            push_toc(&mut out, p.label, &src, limits);
                        }
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
        if toc_bounds_reached(&out, deadline) {
            break;
        }
    }
    out
}

/// Shared loop tail for the nav/NCX parsers: capacity + deadline caps.
fn toc_bounds_reached(out: &[TocEntry], deadline: &Deadline) -> bool {
    out.len() >= MAX_TOC_ENTRIES || deadline.check().is_err()
}

//! EPUB OPF metadata parsing.
use super::{ManifestItem, OpfData};
use crate::epub::{is_text_element, local};
use crate::{Deadline, FormatError, ParseLimits, malformed, truncate_field, unescape_xml};
use quick_xml::{Reader, events::Event};

/// Far above any legitimate creator list (anthologies included), so a
/// 10 MB OPF cannot amplify into hundreds of thousands of strings.
const MAX_CREATORS: usize = 1000;

#[allow(clippy::too_many_lines)]
pub(crate) fn parse_opf(
    xml: &[u8],
    limits: &ParseLimits,
    deadline: &Deadline,
) -> Result<OpfData, FormatError> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().trim_text_start = true;
    reader.config_mut().trim_text_end = true;
    let mut buf = Vec::new();
    let mut stack: Vec<String> = Vec::new();
    let mut in_metadata = false;
    let mut text = String::new();
    let mut pending_file_as: Option<String> = None;
    let mut pending_meta_property: Option<String> = None;
    let mut data = OpfData {
        title: None,
        creators: Vec::new(),
        language: None,
        publisher: None,
        description: None,
        identifiers: Vec::new(),
        subjects: Vec::new(),
        series: None,
        series_index: None,
        manifest: Vec::new(),
        spine: Vec::new(),
        cover_idref: None,
    };
    let mut events: u64 = 0;

    loop {
        let ev = reader
            .read_event_into(&mut buf)
            .map_err(|e| malformed(format!("opf: {e}")))?;
        match ev {
            Event::Start(ref e) => {
                if stack.len() as u32 >= limits.max_xml_depth {
                    return Err(FormatError::LimitExceeded("xml depth"));
                }
                let name = local(e.name().into_inner()).to_string();
                if is_text_element(&name) {
                    text.clear();
                }
                handle_start(
                    &name,
                    e,
                    &stack,
                    &mut data,
                    &mut pending_file_as,
                    &mut pending_meta_property,
                    limits,
                );
                stack.push(name);
                if stack.iter().any(|s| s == "metadata") {
                    in_metadata = true;
                }
            }
            Event::Empty(ref e) => {
                let name = local(e.name().into_inner()).to_string();
                handle_start(
                    &name,
                    e,
                    &stack,
                    &mut data,
                    &mut pending_file_as,
                    &mut pending_meta_property,
                    limits,
                );
                // Empty elements carry everything in attributes, consumed
                // immediately above. Reset so nothing leaks into the End
                // event of an unrelated later element.
                pending_file_as = None;
                pending_meta_property = None;
            }
            Event::Text(ref e) => {
                if in_metadata {
                    text.push_str(&unescape_xml(&e.xml10_content()));
                }
            }
            Event::CData(ref e) => {
                if in_metadata {
                    let s: &str = e;
                    text.push_str(&unescape_xml(s));
                }
            }
            Event::End(ref e) => {
                let name = local(e.name().into_inner()).to_string();
                let popped = stack.pop();
                debug_assert!(popped.is_none() || popped.as_deref() == Some(&name));
                if !stack.iter().any(|s| s == "metadata") {
                    in_metadata = false;
                }
                // Descriptions are exempt from the tightened plain-text
                // cap (see `ParseLimits::max_description_len`).
                let cap = if name.as_str() == "description" {
                    limits.max_description_len
                } else {
                    limits.max_field_len
                };
                let t = truncate_field(text.trim(), cap);
                match name.as_str() {
                    "title" if data.title.is_none() && !t.is_empty() => {
                        data.title = Some(t);
                    }
                    "creator" if !t.is_empty() && data.creators.len() < MAX_CREATORS => {
                        data.creators.push(
                            pending_file_as
                                .take()
                                .filter(|s| !s.is_empty())
                                .unwrap_or(t),
                        );
                    }
                    "language" if data.language.is_none() && !t.is_empty() => {
                        data.language = Some(t);
                    }
                    "publisher" if data.publisher.is_none() && !t.is_empty() => {
                        data.publisher = Some(t);
                    }
                    "description" if data.description.is_none() && !t.is_empty() => {
                        data.description = Some(t);
                    }
                    "identifier" if !t.is_empty() => {
                        let scheme = pending_file_as.take().unwrap_or_default();
                        let scheme = if scheme.is_empty() {
                            "id".to_string()
                        } else {
                            scheme
                        };
                        if data.identifiers.len() < 100 {
                            data.identifiers.push((scheme, t));
                        }
                    }
                    "subject" if !t.is_empty() => {
                        if data.subjects.len() < 100 {
                            data.subjects.push(t);
                        }
                    }
                    "meta" => {
                        if let Some(prop) = pending_meta_property.take() {
                            match prop.as_str() {
                                "belongs-to-collection"
                                    if data.series.is_none() && !t.is_empty() =>
                                {
                                    data.series = Some(t);
                                }
                                "group-position" if data.series_index.is_none() => {
                                    if let Ok(v) = t.parse::<f64>()
                                        && v.is_finite()
                                    {
                                        data.series_index = Some(v);
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
                pending_file_as = None;
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
        events += 1;
        if events.is_multiple_of(512) {
            deadline.check()?;
        }
    }
    Ok(data)
}
/// Shared Start/Empty handling: meta directives, manifest items,
/// identifier schemes, creator file-as. `pending_file_as` doubles as the
/// identifier scheme slot (both are consumed on End).
fn handle_start(
    name: &str,
    e: &quick_xml::events::BytesStart<'_>,
    stack: &[String],
    data: &mut OpfData,
    pending_file_as: &mut Option<String>,
    pending_meta_property: &mut Option<String>,
    limits: &ParseLimits,
) {
    let attr = |key: &str| -> Option<String> {
        for a in e.attributes().flatten() {
            if local(a.key.into_inner()) == key {
                return Some(truncate_field(
                    &unescape_xml(&a.value),
                    limits.max_field_len,
                ));
            }
        }
        None
    };
    match name {
        "creator" => {
            *pending_file_as = attr("file-as");
        }
        "identifier" => {
            *pending_file_as = attr("scheme");
        }
        "meta" => {
            if let Some(n) = attr("name") {
                match n.as_str() {
                    "calibre:series" => {
                        if let Some(c) = attr("content")
                            && !c.is_empty()
                            && data.series.is_none()
                        {
                            data.series = Some(c);
                        }
                    }
                    "calibre:series_index" => {
                        if let Some(c) = attr("content")
                            && data.series_index.is_none()
                            && let Ok(v) = c.parse::<f64>()
                            && v.is_finite()
                        {
                            data.series_index = Some(v);
                        }
                    }
                    "cover" => {
                        if let Some(c) = attr("content")
                            && !c.is_empty()
                            && data.cover_idref.is_none()
                        {
                            data.cover_idref = Some(c);
                        }
                    }
                    _ => {}
                }
            }
            if let Some(p) = attr("property") {
                *pending_meta_property = Some(p);
            }
        }
        "item" => {
            if !stack.iter().any(|s| s == "manifest") {
                return;
            }
            // Manifest items beyond the archive-entry cap can never
            // resolve to a real entry; drop them instead of growing
            // an unbounded Vec from XML size alone.
            if data.manifest.len() >= limits.max_entries as usize {
                return;
            }
            if let Some(href) = attr("href").filter(|h| !h.is_empty()) {
                data.manifest.push(ManifestItem {
                    id: attr("id").unwrap_or_default(),
                    href,
                    media_type: attr("media-type").unwrap_or_default(),
                    properties: attr("properties").unwrap_or_default(),
                });
            }
        }
        "itemref" => {
            if !stack.iter().any(|s| s == "spine") {
                return;
            }
            if data.spine.len() >= limits.max_entries as usize {
                return;
            }
            if let Some(idref) = attr("idref").filter(|v| !v.is_empty()) {
                data.spine.push(idref);
            }
        }
        _ => {}
    }
}

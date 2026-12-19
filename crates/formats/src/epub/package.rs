use super::{COVER_MAX_BYTES, OpfData, join_posix};
use crate::epub::{decode_cover, parse_nav, parse_ncx, parse_opf};
use crate::{
    Cover, Deadline, FormatError, ParseLimits, RawMetadata, TocEntry, check_xml_bytes, io_err,
    malformed, unescape_xml,
};
use quick_xml::{Reader, events::Event};
use std::io::{Read, Seek, SeekFrom};

pub(crate) struct Package<'a, R: Read + Seek> {
    archive: zip::ZipArchive<&'a mut R>,
    limits: ParseLimits,
    deadline: Deadline,
    total_out: u64,
    opf: OpfData,
    opf_dir: String,
}

impl<'a, R: Read + Seek> Package<'a, R> {
    pub(crate) fn metadata(&self) -> RawMetadata {
        self.opf.metadata(&self.limits)
    }

    pub(crate) fn cover(&mut self) -> Result<Option<Cover>, FormatError> {
        let Some(href) = self.cover_href() else {
            return Ok(None);
        };
        let Some(path) = join_posix(&self.opf_dir, &href) else {
            return Ok(None);
        };
        let bytes = match self.read_named(&path, COVER_MAX_BYTES) {
            Ok(b) => b,
            Err(FormatError::Malformed(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        Ok(decode_cover(&bytes, &self.limits))
    }

    fn cover_href(&self) -> Option<String> {
        if let Some(item) = self
            .opf
            .manifest
            .iter()
            .find(|i| i.properties.split_whitespace().any(|p| p == "cover-image"))
        {
            return Some(item.href.clone());
        }
        if let Some(idref) = &self.opf.cover_idref
            && let Some(item) = self.opf.manifest.iter().find(|i| &i.id == idref)
        {
            return Some(item.href.clone());
        }
        self.opf
            .manifest
            .iter()
            .find(|i| {
                (i.id == "cover" || i.id == "cover-image") && i.media_type.starts_with("image/")
            })
            .map(|i| i.href.clone())
    }

    pub(crate) fn toc(&mut self) -> Vec<TocEntry> {
        if let Some(href) = self
            .opf
            .manifest
            .iter()
            .find(|i| i.properties.split_whitespace().any(|p| p == "nav"))
            .map(|i| i.href.clone())
            && let Some(path) = join_posix(&self.opf_dir, &href)
            && let Ok(bytes) = self.read_named(&path, self.limits.max_xml_bytes)
        {
            let entries = parse_nav(&bytes, &path, &self.limits, &self.deadline);
            if !entries.is_empty() {
                return entries;
            }
        }
        if let Some(href) = self
            .opf
            .manifest
            .iter()
            .find(|i| i.media_type == "application/x-dtbncx+xml")
            .map(|i| i.href.clone())
            && let Some(path) = join_posix(&self.opf_dir, &href)
            && let Ok(bytes) = self.read_named(&path, self.limits.max_xml_bytes)
        {
            return parse_ncx(&bytes, &path, &self.limits, &self.deadline);
        }
        Vec::new()
    }

    pub(crate) fn toc_label_for(&mut self, path: &str) -> Option<String> {
        for e in self.toc() {
            let href = e.href.split(['?', '#']).next().unwrap_or(&e.href);
            if let Some(joined) = join_posix(&self.opf_dir, href)
                && joined == path
            {
                return Some(e.label);
            }
        }
        None
    }

    /// Spine documents in reading order as `(archive path, spine href)`.
    pub(crate) fn spine_docs(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for idref in &self.opf.spine {
            if let Some(item) = self.opf.manifest.iter().find(|i| &i.id == idref)
                && let Some(path) = join_posix(&self.opf_dir, &item.href)
            {
                out.push((path, item.href.clone()));
            }
        }
        if out.is_empty() {
            // No usable spine: fall back to XHTML manifest items in
            // manifest order so text indexing degrades, not dies.
            for item in &self.opf.manifest {
                if item.media_type == "application/xhtml+xml"
                    && let Some(path) = join_posix(&self.opf_dir, &item.href)
                {
                    out.push((path, item.href.clone()));
                }
            }
        }
        out
    }

    pub(crate) fn read_named_pub(&mut self, name: &str, cap: u64) -> Result<Vec<u8>, FormatError> {
        self.read_named(name, cap)
    }

    pub(crate) fn deadline_pub(&self) -> Deadline {
        self.deadline
    }

    fn read_named(&mut self, name: &str, cap: u64) -> Result<Vec<u8>, FormatError> {
        self.deadline.check()?;
        let file = self
            .archive
            .by_name(name)
            .map_err(|_| malformed(format!("missing entry: {name}")))?;
        if file.enclosed_name().is_none() || entry_name_is_unsafe(file.name_raw()) {
            return Err(malformed("unsafe entry path"));
        }
        {
            let raw_name = file.name().map_err(|_| malformed("bad entry name"))?;
            if raw_name.len() > self.limits.max_path_len {
                return Err(FormatError::LimitExceeded("entry path length"));
            }
            if raw_name.ends_with('/') {
                return Err(malformed("unexpected directory entry"));
            }
        }
        if file.size() > self.limits.max_single_entry_bytes {
            return Err(FormatError::LimitExceeded("archive entry size"));
        }
        let comp = file.compressed_size();
        if comp > 0 && file.size() / comp > self.limits.max_compression_ratio as u64 {
            return Err(FormatError::LimitExceeded("compression ratio"));
        }
        let mut buf = Vec::new();
        let cap = cap.min(self.limits.max_single_entry_bytes);
        let n = file
            .take(cap.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(io_err)?;
        if n as u64 > cap {
            return Err(FormatError::LimitExceeded("archive entry size"));
        }
        self.total_out = self.total_out.saturating_add(n as u64);
        if self.total_out > self.limits.max_decompressed_bytes {
            return Err(FormatError::LimitExceeded("total decompressed size"));
        }
        Ok(buf)
    }
}

pub(crate) fn read_package<'a, R: Read + Seek>(
    src: &'a mut R,
    limits: &ParseLimits,
) -> Result<Package<'a, R>, FormatError> {
    let deadline = Deadline::new(limits.per_file_timeout_secs);
    let len = src.seek(SeekFrom::End(0)).map_err(io_err)?;
    if len > limits.max_compressed_bytes {
        return Err(FormatError::LimitExceeded("compressed file size"));
    }
    src.seek(SeekFrom::Start(0)).map_err(io_err)?;
    let mut archive =
        zip::ZipArchive::new(src).map_err(|e| malformed(format!("not a zip: {e}")))?;
    if archive.len() > limits.max_entries as usize {
        return Err(FormatError::LimitExceeded("archive entry count"));
    }
    // Plan §5: no absolute/`..` entries and path length cap apply to
    // the whole archive, not only to entries we happen to read.
    for i in 0..archive.len() {
        let file = archive
            .by_index(i)
            .map_err(|_| malformed("bad archive entry"))?;
        if file.enclosed_name().is_none() || entry_name_is_unsafe(file.name_raw()) {
            return Err(malformed("unsafe entry path"));
        }
        if file.name_raw().len() > limits.max_path_len {
            return Err(FormatError::LimitExceeded("entry path length"));
        }
    }
    let mut pkg = Package {
        archive,
        limits: limits.clone(),
        deadline,
        total_out: 0,
        opf: OpfData {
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
        },
        opf_dir: String::new(),
    };
    let container = pkg.read_named("META-INF/container.xml", limits.max_xml_bytes)?;
    let deadline = pkg.deadline;
    let opf_path = parse_container(check_xml_bytes(&container)?, limits, &deadline)?;
    let opf_bytes = pkg.read_named(&opf_path, limits.max_xml_bytes)?;
    let opf_dir = opf_path
        .rfind('/')
        .map(|i| opf_path[..i].to_string())
        .unwrap_or_default();
    pkg.opf_dir = opf_dir;
    pkg.opf = parse_opf(check_xml_bytes(&opf_bytes)?, limits, &pkg.deadline)?;
    Ok(pkg)
}

fn parse_container(
    xml: &[u8],
    limits: &ParseLimits,
    deadline: &Deadline,
) -> Result<String, FormatError> {
    let mut reader = Reader::from_reader(xml);
    reader.config_mut().trim_text_start = true;
    reader.config_mut().trim_text_end = true;
    let mut buf = Vec::new();
    let mut depth: u32 = 0;
    let mut events: u64 = 0;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) => {
                depth = depth.saturating_add(1);
                if depth > limits.max_xml_depth {
                    return Err(FormatError::LimitExceeded("xml depth"));
                }
                if let Some(r) = rootfile_path(e) {
                    return r;
                }
            }
            Ok(Event::Empty(ref e)) => {
                if let Some(r) = rootfile_path(e) {
                    return r;
                }
            }
            Ok(Event::End(_)) => {
                depth = depth.saturating_sub(1);
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(malformed(format!("container.xml: {e}"))),
            _ => {}
        }
        buf.clear();
        events += 1;
        if events.is_multiple_of(512) {
            deadline.check()?;
        }
    }
    Err(malformed("container.xml has no rootfile"))
}

fn rootfile_path(e: &quick_xml::events::BytesStart<'_>) -> Option<Result<String, FormatError>> {
    if local(e.name().into_inner()) != "rootfile" {
        return None;
    }
    for attr in e.attributes().flatten() {
        if local(attr.key.into_inner()) == "full-path" {
            let v = unescape_xml(&attr.value);
            if v.is_empty() {
                return Some(Err(malformed("empty rootfile path")));
            }
            return Some(Ok(v));
        }
    }
    None
}

pub(crate) fn local(qname: &str) -> &str {
    qname.rsplit(':').next().unwrap_or(qname)
}

/// Stricter than `enclosed_name` (which re-relativizes a leading
/// `/`): plan §5 forbids absolute entries and any `..` component,
/// byte-wise so encoded names are covered too.
fn entry_name_is_unsafe(raw: &[u8]) -> bool {
    if raw.contains(&0) || raw.first().is_some_and(|b| *b == b'/' || *b == b'\\') {
        return true;
    }
    if raw.len() >= 2 && raw[1] == b':' && raw[0].is_ascii_alphabetic() {
        return true; // Windows drive-absolute, e.g. `C:/...`
    }
    raw.split(|b| *b == b'/' || *b == b'\\')
        .any(|part| part == b"..")
}

/// Elements whose character content we collect. Nested markup inside
/// them (e.g. `<p>` in a description) contributes its text; the buffer
/// is cleared when the target itself starts, never by nested tags.
pub(crate) fn is_text_element(name: &str) -> bool {
    matches!(
        name,
        "title"
            | "creator"
            | "language"
            | "publisher"
            | "description"
            | "identifier"
            | "subject"
            | "meta"
    )
}

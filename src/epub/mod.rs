use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use zip::ZipArchive;

pub const DEFAULT_LIBRARY_INDEX_PATH: &str = "/mnt/us/easydu/library_index.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LibraryIndexEntry {
    size: u64,
    mtime_secs: u64,
    title: String,
    author: String,
}

fn load_library_index(path: &Path) -> HashMap<String, LibraryIndexEntry> {
    let Ok(raw) = fs::read_to_string(path) else {
        return HashMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn save_library_index(path: &Path, index: &HashMap<String, LibraryIndexEntry>) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_vec(index) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, path);
        }
    }
}

#[derive(Debug, Clone)]
pub struct BookEntry {
    pub path: PathBuf,
    pub key: String,
    pub title: String,
    pub author: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paragraph {
    pub text: String,
    pub is_heading: bool,
    /// 0 = body, 1 = major heading (h1 / chapter title), 2 = subheading (h2..h6 / subhead)
    pub heading_level: u8,
    pub anchors: Vec<String>,
    /// Optional resolved ZIP entry path for an inline or SVG image paragraph.
    pub image_path: Option<String>,
}

#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocItem {
    pub title: String,
    pub chapter_idx: usize,
    /// Nesting depth in the EPUB TOC (0 = top-level, 1 = child, 2 = grandchild, ...)
    pub level: u8,
    /// Optional `#fragment` anchor inside the chapter XHTML (percent-decoded)
    pub anchor: Option<String>,
}

#[derive(Debug, Clone)]
pub struct EpubBook {
    pub key: String,
    pub path: PathBuf,
    pub title: String,
    pub author: String,
    pub spine: Vec<String>,
    pub toc: Vec<TocItem>,
}

#[allow(dead_code)]
pub fn scan_books(dirs: &[&str]) -> Vec<BookEntry> {
    scan_books_cached(dirs, None)
}

pub fn scan_books_cached(dirs: &[&str], cache_path: Option<&Path>) -> Vec<BookEntry> {
    let mut seen = HashSet::new();
    // Canonical dirs already walked: nested roots (e.g. documents/books
    // inside documents) and symlink loops are traversed only once.
    let mut visited_dirs = HashSet::new();
    let mut books = Vec::new();
    let mut index = cache_path.map(load_library_index).unwrap_or_default();
    let mut cache_dirty = false;
    let mut live_keys = HashSet::new();

    for dir in dirs {
        let root = Path::new(dir);
        if root.is_dir() {
            scan_dir_recursive(
                root,
                0,
                3,
                &mut seen,
                &mut visited_dirs,
                &mut books,
                &mut index,
                &mut live_keys,
                &mut cache_dirty,
            );
        }
    }

    let prev_len = index.len();
    index.retain(|k, _| live_keys.contains(k));
    if index.len() != prev_len {
        cache_dirty = true;
    }

    if cache_dirty {
        if let Some(path) = cache_path {
            save_library_index(path, &index);
        }
    }

    books.sort_by_cached_key(|b| b.title.to_lowercase());
    books
}

#[allow(clippy::too_many_arguments)]
fn scan_dir_recursive(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    seen: &mut HashSet<PathBuf>,
    visited_dirs: &mut HashSet<PathBuf>,
    books: &mut Vec<BookEntry>,
    index: &mut HashMap<String, LibraryIndexEntry>,
    live_keys: &mut HashSet<String>,
    cache_dirty: &mut bool,
) {
    let canonical_dir = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited_dirs.insert(canonical_dir) {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || name.ends_with(".sdr") {
            continue;
        }
        if path.is_dir() {
            if depth < max_depth {
                scan_dir_recursive(
                    &path,
                    depth + 1,
                    max_depth,
                    seen,
                    visited_dirs,
                    books,
                    index,
                    live_keys,
                    cache_dirty,
                );
            }
            continue;
        }
        let is_epub = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("epub"))
            .unwrap_or(false);
        if !is_epub {
            continue;
        }

        let canonical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.insert(canonical.clone()) {
            continue;
        }

        let key = canonical.to_string_lossy().to_string();
        live_keys.insert(key.clone());

        let (file_size, mtime_secs) = fs::metadata(&path)
            .map(|m| {
                let mt = m
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                (m.len(), mt)
            })
            .unwrap_or((0, 0));

        let (title, author) = if let Some(hit) = index.get(&key) {
            if hit.size == file_size && hit.mtime_secs == mtime_secs && file_size > 0 {
                (hit.title.clone(), hit.author.clone())
            } else {
                let fallback_title = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("未命名书籍")
                    .to_string();
                let parsed = match read_epub_meta_only(&path) {
                    Ok((t, a)) => (
                        if t.trim().is_empty() { fallback_title } else { t },
                        a,
                    ),
                    Err(err) => {
                        eprintln!("[easydu] skip metadata for {}: {err}", path.display());
                        (fallback_title, String::new())
                    }
                };
                index.insert(
                    key.clone(),
                    LibraryIndexEntry {
                        size: file_size,
                        mtime_secs,
                        title: parsed.0.clone(),
                        author: parsed.1.clone(),
                    },
                );
                *cache_dirty = true;
                parsed
            }
        } else {
            let fallback_title = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("未命名书籍")
                .to_string();
            let parsed = match read_epub_meta_only(&path) {
                Ok((t, a)) => (
                    if t.trim().is_empty() { fallback_title } else { t },
                    a,
                ),
                Err(err) => {
                    eprintln!("[easydu] skip metadata for {}: {err}", path.display());
                    (fallback_title, String::new())
                }
            };
            index.insert(
                key.clone(),
                LibraryIndexEntry {
                    size: file_size,
                    mtime_secs,
                    title: parsed.0.clone(),
                    author: parsed.1.clone(),
                },
            );
            *cache_dirty = true;
            parsed
        };

        books.push(BookEntry {
            key,
            path,
            title,
            author,
        });
    }
}

/// Cap for one text entry (container/OPF/nav/NCX/chapter XHTML). Guards
/// against zip bombs exhausting memory on the reader.
const MAX_ZIP_TEXT_BYTES: u64 = 16 * 1024 * 1024;

/// Element-count / nesting-depth caps for every XML loop, so a
/// hostile or corrupt EPUB cannot make the parser spin or grow
/// stacks without bound. Real chapters stay far below these.
const MAX_XML_ELEMENTS: usize = 1_000_000;
const MAX_XML_DEPTH: usize = 256;

struct XmlGuard {
    context: &'static str,
    elements: usize,
    stack: Vec<Vec<u8>>,
}

impl XmlGuard {
    fn new(context: &'static str) -> Self {
        Self {
            context,
            elements: 0,
            stack: Vec::new(),
        }
    }

    /// Returns false when a cap is hit (logged); caller stops.
    /// Void elements (br/img/...) and HTML-style auto-closed tags
    /// (unclosed <p> after <p>) do not count as nesting.
    fn observe(&mut self, event: &Result<Event, quick_xml::Error>) -> bool {
        match event {
            Ok(Event::Start(e)) => {
                self.elements += 1;
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                const VOID: &[&[u8]] = &[
                    b"br", b"hr", b"img", b"meta", b"link", b"input", b"col", b"area",
                    b"base", b"wbr", b"source",
                ];
                const AUTO_CLOSE: &[&[u8]] = &[b"p", b"li", b"tr", b"td", b"th", b"option"];
                if VOID.contains(&tag.as_slice()) {
                    // not nesting
                } else {
                    if AUTO_CLOSE.contains(&tag.as_slice())
                        && self.stack.last().map(|t| t.as_slice()) == Some(tag.as_slice())
                    {
                        self.stack.pop();
                    }
                    self.stack.push(tag);
                }
            }
            Ok(Event::Empty(_)) => {
                self.elements += 1;
            }
            Ok(Event::End(e)) => {
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                // Fast path for well-formed nesting; the rposition
                // scan is only for mismatched end tags.
                if self.stack.last().map(|t| t.as_slice()) == Some(tag.as_slice()) {
                    self.stack.pop();
                } else if let Some(pos) = self.stack.iter().rposition(|t| *t == tag) {
                    self.stack.truncate(pos);
                }
            }
            _ => {}
        }
        if self.elements > MAX_XML_ELEMENTS {
            eprintln!(
                "[easydu-epub] {}: element count exceeds {MAX_XML_ELEMENTS}, stopping parse",
                self.context
            );
            return false;
        }
        if self.stack.len() > MAX_XML_DEPTH {
            eprintln!(
                "[easydu-epub] {}: nesting depth exceeds {MAX_XML_DEPTH}, stopping parse",
                self.context
            );
            return false;
        }
        true
    }
}

fn xml_reader<'a>(xml: &'a str, trim_text: bool) -> Reader<&'a [u8]> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(trim_text);
    // Tolerate HTML-style mismatched end tags in real EPUBs.
    reader.config_mut().check_end_names = false;
    reader
}

fn read_zip_text(archive: &mut ZipArchive<File>, target: &str) -> Result<String, String> {
    read_zip_text_limited(archive, target, MAX_ZIP_TEXT_BYTES)
}

fn read_entry_text_limited<R: Read>(
    entry: &mut R,
    name: &str,
    limit: u64,
) -> Result<String, String> {
    let mut buf = Vec::new();
    // take(limit + 1): one extra byte distinguishes "exactly at limit"
    // from "over limit" without trusting the zip header's declared size.
    entry
        .take(limit.saturating_add(1))
        .read_to_end(&mut buf)
        .map_err(|e| format!("read zip entry {name}: {e}"))?;
    if buf.len() as u64 > limit {
        return Err(format!(
            "zip entry {name} exceeds text size limit {limit} bytes"
        ));
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn read_zip_text_limited(
    archive: &mut ZipArchive<File>,
    target: &str,
    limit: u64,
) -> Result<String, String> {
    let decoded = percent_decode(target);
    let candidates = [target.to_string(), decoded];

    for cand in &candidates {
        if let Ok(mut entry) = archive.by_name(cand) {
            return read_entry_text_limited(&mut entry, cand, limit);
        }
    }

    // Fallback: case-insensitive / backslash-normalized match.
    let needle = candidates[1].replace('\\', "/").to_lowercase();
    let matched_idx = archive.file_names().enumerate().find_map(|(i, name)| {
        let name_norm = name.replace('\\', "/").to_lowercase();
        if name_norm == needle {
            Some(i)
        } else {
            None
        }
    });
    if let Some(i) = matched_idx {
        if let Ok(mut entry) = archive.by_index(i) {
            let name = entry.name().to_string();
            return read_entry_text_limited(&mut entry, &name, limit);
        }
    }

    Err(format!("zip entry not found: {target}"))
}

fn resolve_relative_path(base_dir: &str, href: &str) -> String {
    let href_no_frag = href.split('#').next().unwrap_or(href);
    let decoded = percent_decode(href_no_frag);
    let combined = if decoded.starts_with('/') || base_dir.is_empty() {
        decoded
    } else {
        format!("{base_dir}/{decoded}")
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in combined.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn local_name(raw: &[u8]) -> &[u8] {
    if let Some(pos) = raw.iter().rposition(|&b| b == b':') {
        &raw[pos + 1..]
    } else {
        raw
    }
}

fn parse_container_opf_path(xml: &str) -> Result<String, String> {
    let mut reader = xml_reader(xml, true);
    let mut guard = XmlGuard::new("container.xml");
    loop {
        let event = reader.read_event();
        if !guard.observe(&event) {
            break;
        }
        match event {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                if local_name(e.name().as_ref()).eq_ignore_ascii_case(b"rootfile") {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref().eq_ignore_ascii_case(b"full-path") {
                            let val = attr
                                .unescape_value()
                                .map_err(|err| format!("container attr error: {err}"))?;
                            return Ok(val.into_owned());
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                eprintln!("[easydu-epub] container.xml parse error: {err}");
                return Err(format!("parse container.xml failed: {err}"));
            }
            _ => {}
        }
    }
    Err("rootfile not found in container.xml".to_string())
}

struct OpfData {
    title: String,
    author: String,
    spine: Vec<String>,
    ncx_path: Option<String>,
    nav_path: Option<String>,
    guide_toc_path: Option<String>,
}

fn parse_opf(xml: &str, opf_path: &str) -> Result<OpfData, String> {
    let base_dir = opf_path
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or("");

    let mut reader = xml_reader(xml, true);
    let mut guard = XmlGuard::new("OPF");

    let mut title = String::new();
    let mut author = String::new();
    let mut in_title = false;
    let mut in_creator = false;
    let mut manifest: HashMap<String, String> = HashMap::new();
    let mut spine_ids: Vec<String> = Vec::new();
    let mut toc_ncx_id: Option<String> = None;
    let mut ncx_fallback: Option<String> = None;
    let mut nav_path: Option<String> = None;
    let mut guide_toc_path: Option<String> = None;

    loop {
        let event = reader.read_event();
        if !guard.observe(&event) {
            break;
        }
        match event {
            Ok(Event::Start(ref e)) => {
                let qname = e.name();
                let lname = local_name(qname.as_ref());
                if lname.eq_ignore_ascii_case(b"title") {
                    in_title = true;
                } else if lname.eq_ignore_ascii_case(b"creator") {
                    in_creator = true;
                } else if lname.eq_ignore_ascii_case(b"spine") {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref().eq_ignore_ascii_case(b"toc") {
                            if let Ok(val) = attr.unescape_value() {
                                toc_ncx_id = Some(val.into_owned());
                            }
                        }
                    }
                } else if lname.eq_ignore_ascii_case(b"item") {
                    register_manifest_item(
                        e,
                        base_dir,
                        &mut manifest,
                        &mut ncx_fallback,
                        &mut nav_path,
                    );
                } else if lname.eq_ignore_ascii_case(b"itemref") {
                    register_spine_item(e, &mut spine_ids);
                } else if lname.eq_ignore_ascii_case(b"reference") && guide_toc_path.is_none() {
                    guide_toc_path = extract_guide_toc_href(e, base_dir);
                }
            }
            Ok(Event::Empty(ref e)) => {
                let qname = e.name();
                let lname = local_name(qname.as_ref());
                if lname.eq_ignore_ascii_case(b"item") {
                    register_manifest_item(
                        e,
                        base_dir,
                        &mut manifest,
                        &mut ncx_fallback,
                        &mut nav_path,
                    );
                } else if lname.eq_ignore_ascii_case(b"itemref") {
                    register_spine_item(e, &mut spine_ids);
                } else if lname.eq_ignore_ascii_case(b"reference") && guide_toc_path.is_none() {
                    guide_toc_path = extract_guide_toc_href(e, base_dir);
                }
            }
            Ok(Event::Text(ref e)) => {
                if in_title && title.is_empty() {
                    if let Ok(t) = std::str::from_utf8(e.as_ref()) {
                        let clean = decode_html_entities(t).trim().to_string();
                        if !clean.is_empty() {
                            title = clean;
                        }
                    }
                } else if in_creator && author.is_empty() {
                    if let Ok(t) = std::str::from_utf8(e.as_ref()) {
                        let clean = decode_html_entities(t).trim().to_string();
                        if !clean.is_empty() {
                            author = clean;
                        }
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let qname = e.name();
                let lname = local_name(qname.as_ref());
                if lname.eq_ignore_ascii_case(b"title") {
                    in_title = false;
                } else if lname.eq_ignore_ascii_case(b"creator") {
                    in_creator = false;
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                eprintln!("[easydu-epub] OPF parse error: {err}");
                return Err(format!("parse OPF failed: {err}"));
            }
            _ => {}
        }
    }

    let spine = spine_ids
        .into_iter()
        .filter_map(|id| manifest.get(&id).cloned())
        .collect::<Vec<_>>();

    let ncx_path = toc_ncx_id
        .and_then(|id| manifest.get(&id).cloned())
        .or(ncx_fallback);

    Ok(OpfData {
        title,
        author,
        spine,
        ncx_path,
        nav_path,
        guide_toc_path,
    })
}

fn extract_guide_toc_href(
    e: &quick_xml::events::BytesStart<'_>,
    base_dir: &str,
) -> Option<String> {
    let mut is_toc = false;
    let mut href = None;
    for attr in e.attributes().flatten() {
        let key = attr.key.as_ref();
        let Ok(val) = attr.unescape_value() else {
            continue;
        };
        if key.eq_ignore_ascii_case(b"type") && val.eq_ignore_ascii_case("toc") {
            is_toc = true;
        } else if key.eq_ignore_ascii_case(b"href") {
            href = Some(val.into_owned());
        }
    }
    if is_toc {
        href.map(|h| resolve_relative_path(base_dir, &h))
    } else {
        None
    }
}

fn register_manifest_item(
    e: &quick_xml::events::BytesStart<'_>,
    base_dir: &str,
    manifest: &mut HashMap<String, String>,
    ncx_fallback: &mut Option<String>,
    nav_path: &mut Option<String>,
) {
    let mut id = None;
    let mut href = None;
    let mut media_type = None;
    let mut properties = None;
    for attr in e.attributes().flatten() {
        let key = attr.key.as_ref();
        let Ok(val) = attr.unescape_value() else {
            continue;
        };
        if key.eq_ignore_ascii_case(b"id") {
            id = Some(val.into_owned());
        } else if key.eq_ignore_ascii_case(b"href") {
            href = Some(val.into_owned());
        } else if key.eq_ignore_ascii_case(b"media-type") {
            media_type = Some(val.into_owned());
        } else if key.eq_ignore_ascii_case(b"properties") {
            properties = Some(val.into_owned());
        }
    }
    if let (Some(id), Some(href)) = (id, href) {
        let resolved = resolve_relative_path(base_dir, &href);
        let is_ncx = media_type
            .as_deref()
            .map(|m| m.eq_ignore_ascii_case("application/x-dtbncx+xml"))
            .unwrap_or(false)
            || href.to_ascii_lowercase().ends_with(".ncx");
        if is_ncx && ncx_fallback.is_none() {
            *ncx_fallback = Some(resolved.clone());
        }
        let is_nav = properties
            .as_deref()
            .map(|p| p.split_whitespace().any(|tok| tok.eq_ignore_ascii_case("nav")))
            .unwrap_or(false);
        if is_nav && nav_path.is_none() {
            *nav_path = Some(resolved.clone());
        }
        let is_doc = is_ncx
            || media_type
                .as_deref()
                .map(|m| m.contains("html") || m.contains("xml"))
                .unwrap_or(true);
        if is_doc {
            manifest.insert(id, resolved);
        }
    }
}

fn find_spine_index(spine: &[String], resolved: &str) -> Option<usize> {
    let needle = resolved.replace('\\', "/").to_lowercase();
    spine
        .iter()
        .position(|s| s.replace('\\', "/").to_lowercase() == needle)
}

fn clean_toc_title(raw: &str) -> String {
    let decoded = decode_html_entities(raw);
    let mut out = String::with_capacity(decoded.len());
    let mut prev_ws = false;
    for ch in decoded.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out.trim().to_string()
}

fn extract_fragment(href: &str) -> Option<String> {
    let (_, frag) = href.split_once('#')?;
    let decoded = percent_decode(frag).trim().to_string();
    if decoded.is_empty() {
        None
    } else {
        Some(decoded)
    }
}

fn dedup_toc(items: Vec<TocItem>) -> Vec<TocItem> {
    let mut out: Vec<TocItem> = Vec::with_capacity(items.len());
    for item in items {
        if item.title.is_empty() {
            continue;
        }
        if let Some(last) = out.last() {
            if last.title == item.title
                && last.chapter_idx == item.chapter_idx
                && last.anchor == item.anchor
            {
                continue;
            }
        }
        out.push(item);
    }
    out
}

fn parse_ncx_toc(xml: &str, base_dir: &str, spine: &[String]) -> Vec<TocItem> {
    let mut reader = xml_reader(xml, true);
    let mut guard = XmlGuard::new("NCX toc");

    let mut items = Vec::new();
    let mut in_nav_label = false;
    let mut in_text = false;
    let mut label_stack: Vec<String> = Vec::new();
    let mut href_stack: Vec<Option<String>> = Vec::new();
    let mut nav_depth: usize = 0;

    loop {
        let event = reader.read_event();
        if !guard.observe(&event) {
            break;
        }
        match event {
            Ok(Event::Start(ref e)) => {
                let lname = local_name(e.name().as_ref()).to_ascii_lowercase();
                if lname == b"navpoint" {
                    nav_depth += 1;
                    label_stack.push(String::new());
                    href_stack.push(None);
                } else if lname == b"navlabel" && nav_depth > 0 {
                    in_nav_label = true;
                } else if lname == b"text" && in_nav_label {
                    in_text = true;
                } else if lname == b"content" && nav_depth > 0 {
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref().eq_ignore_ascii_case(b"src") {
                            if let Ok(val) = attr.unescape_value() {
                                if let Some(slot) = href_stack.last_mut() {
                                    if slot.is_none() {
                                        *slot = Some(val.into_owned());
                                    }
                                }
                            }
                        }
                    }
                    // Emit current navPoint once label & content are available.
                    if let (Some(label), Some(Some(src))) = (
                        label_stack.last().cloned(),
                        href_stack.last().cloned(),
                    ) {
                        let resolved = resolve_relative_path(base_dir, &src);
                        if let Some(ch_idx) = find_spine_index(spine, &resolved) {
                            let title = clean_toc_title(&label);
                            if !title.is_empty() {
                                items.push(TocItem {
                                    title,
                                    chapter_idx: ch_idx,
                                    level: nav_depth.saturating_sub(1).min(255) as u8,
                                    anchor: extract_fragment(&src),
                                });
                                if let Some(slot) = href_stack.last_mut() {
                                    *slot = None;
                                }
                            }
                        }
                    }
                }
            }
            Ok(Event::Empty(ref e)) => {
                let lname = local_name(e.name().as_ref()).to_ascii_lowercase();
                if lname == b"content" && nav_depth > 0 {
                    let mut src_val = None;
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref().eq_ignore_ascii_case(b"src") {
                            if let Ok(val) = attr.unescape_value() {
                                src_val = Some(val.into_owned());
                            }
                        }
                    }
                    if let Some(src) = src_val {
                        let emitted = if let Some(label) = label_stack.last() {
                            let title = clean_toc_title(label);
                            if !title.is_empty() {
                                let resolved = resolve_relative_path(base_dir, &src);
                                if let Some(ch_idx) = find_spine_index(spine, &resolved) {
                                    items.push(TocItem {
                                        title,
                                        chapter_idx: ch_idx,
                                        level: nav_depth.saturating_sub(1).min(255) as u8,
                                        anchor: extract_fragment(&src),
                                    });
                                    true
                                } else {
                                    false
                                }
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if !emitted {
                            if let Some(slot) = href_stack.last_mut() {
                                if slot.is_none() {
                                    *slot = Some(src);
                                }
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(ref e)) => {
                if in_text {
                    if let (Ok(raw), Some(label)) =
                        (std::str::from_utf8(e.as_ref()), label_stack.last_mut())
                    {
                        label.push_str(raw);
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let lname = local_name(e.name().as_ref()).to_ascii_lowercase();
                if lname == b"text" {
                    in_text = false;
                } else if lname == b"navlabel" {
                    in_nav_label = false;
                } else if lname == b"navpoint" && nav_depth > 0 {
                    // Also handle <content> appearing before <navLabel>
                    if let (Some(label), Some(Some(src))) = (
                        label_stack.last().cloned(),
                        href_stack.last().cloned(),
                    ) {
                        let resolved = resolve_relative_path(base_dir, &src);
                        if let Some(ch_idx) = find_spine_index(spine, &resolved) {
                            let title = clean_toc_title(&label);
                            if !title.is_empty() {
                                items.push(TocItem {
                                    title,
                                    chapter_idx: ch_idx,
                                    level: nav_depth.saturating_sub(1).min(255) as u8,
                                    anchor: extract_fragment(&src),
                                });
                            }
                        }
                    }
                    nav_depth -= 1;
                    label_stack.pop();
                    href_stack.pop();
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                eprintln!("[easydu-epub] NCX toc parse error: {err}");
                break;
            }
            _ => {}
        }
    }

    dedup_toc(items)
}

fn parse_nav_toc(xhtml: &str, base_dir: &str, spine: &[String]) -> Vec<TocItem> {
    let mut reader = xml_reader(xhtml, false);
    let mut guard = XmlGuard::new("nav toc");

    let mut toc_items = Vec::new();
    let mut fallback_items = Vec::new();
    let mut nav_depth: usize = 0;
    let mut nav_is_toc_stack: Vec<bool> = Vec::new();
    let mut list_depth: usize = 0;
    let mut cur_href: Option<String> = None;
    let mut cur_text = String::new();

    loop {
        let event = reader.read_event();
        if !guard.observe(&event) {
            break;
        }
        match event {
            Ok(Event::Start(ref e)) => {
                let lname = local_name(e.name().as_ref()).to_ascii_lowercase();
                if lname == b"nav" {
                    nav_depth += 1;
                    let mut is_toc = nav_is_toc_stack.last().copied().unwrap_or(false);
                    for attr in e.attributes().flatten() {
                        let key = local_name(attr.key.as_ref()).to_ascii_lowercase();
                        if key == b"type" {
                            if let Ok(val) = attr.unescape_value() {
                                if val.eq_ignore_ascii_case("toc") {
                                    is_toc = true;
                                }
                            }
                        }
                    }
                    nav_is_toc_stack.push(is_toc);
                } else if nav_depth > 0 && (lname == b"ol" || lname == b"ul") {
                    list_depth += 1;
                } else if nav_depth > 0 && lname == b"a" {
                    cur_text.clear();
                    cur_href = None;
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref().eq_ignore_ascii_case(b"href") {
                            if let Ok(val) = attr.unescape_value() {
                                cur_href = Some(val.into_owned());
                            }
                        }
                    }
                }
            }
            Ok(Event::Text(ref e)) => {
                if cur_href.is_some() {
                    if let Ok(raw) = std::str::from_utf8(e.as_ref()) {
                        cur_text.push_str(raw);
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let lname = local_name(e.name().as_ref()).to_ascii_lowercase();
                if lname == b"a" {
                    if let Some(href) = cur_href.take() {
                        let resolved = resolve_relative_path(base_dir, &href);
                        if let Some(ch_idx) = find_spine_index(spine, &resolved) {
                            let title = clean_toc_title(&cur_text);
                            if !title.is_empty() {
                                let entry = TocItem {
                                    title,
                                    chapter_idx: ch_idx,
                                    level: list_depth.saturating_sub(1).min(255) as u8,
                                    anchor: extract_fragment(&href),
                                };
                                if nav_is_toc_stack.last().copied().unwrap_or(false) {
                                    toc_items.push(entry);
                                } else {
                                    fallback_items.push(entry);
                                }
                            }
                        }
                    }
                    cur_text.clear();
                } else if nav_depth > 0 && (lname == b"ol" || lname == b"ul") {
                    list_depth = list_depth.saturating_sub(1);
                } else if lname == b"nav" && nav_depth > 0 {
                    let was_toc = nav_is_toc_stack.pop().unwrap_or(false);
                    nav_depth -= 1;
                    if was_toc && !toc_items.is_empty() && nav_depth == 0 {
                        return dedup_toc(toc_items);
                    }
                    if nav_depth == 0 {
                        list_depth = 0;
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                eprintln!("[easydu-epub] nav toc parse error: {err}");
                break;
            }
            _ => {}
        }
    }

    if !toc_items.is_empty() {
        dedup_toc(toc_items)
    } else {
        dedup_toc(fallback_items)
    }
}

fn strip_suffix_ci<'a>(full: &'a str, suffix: &str) -> Option<&'a str> {
    let mut f_chars = full.char_indices().rev();
    let mut s_chars = suffix.chars().rev();
    while let Some(sc) = s_chars.next() {
        let (_, fc) = f_chars.next()?;
        if !fc.to_lowercase().eq(sc.to_lowercase()) {
            return None;
        }
    }
    match f_chars.next() {
        Some((idx, ch)) => Some(&full[..idx + ch.len_utf8()]),
        None => Some(""),
    }
}

fn enrich_toc_from_guide(
    items: &mut [TocItem],
    guide_xhtml: &str,
    base_dir: &str,
    spine: &[String],
) {
    let mut reader = xml_reader(guide_xhtml, false);
    let mut guard = XmlGuard::new("guide toc");

    let mut prefixes: HashMap<(usize, String), String> = HashMap::new();
    let mut in_block = false;
    let mut a_depth: usize = 0;
    let mut link_count: usize = 0;
    let mut block_text = String::new();
    let mut link_text = String::new();
    let mut link_href: Option<String> = None;

    let finish_block = |block_text: &mut String,
                        link_text: &mut String,
                        link_href: &mut Option<String>,
                        link_count: &mut usize,
                        prefixes: &mut HashMap<(usize, String), String>| {
        if *link_count == 1 {
            if let Some(href) = link_href.take() {
                let full = clean_toc_title(block_text);
                let link = clean_toc_title(link_text);
                if !full.is_empty() && !link.is_empty() && full.len() > link.len() {
                    if let Some(prefix) = strip_suffix_ci(&full, &link) {
                        let p_trim = prefix.trim();
                        if !p_trim.is_empty() && p_trim.chars().count() <= 32 {
                            let resolved = resolve_relative_path(base_dir, &href);
                            if let Some(ch_idx) = find_spine_index(spine, &resolved) {
                                let key = normalize_heading_key(&link);
                                if !key.is_empty() {
                                    prefixes.entry((ch_idx, key)).or_insert(full);
                                }
                            }
                        }
                    }
                }
            }
        }
        block_text.clear();
        link_text.clear();
        *link_href = None;
        *link_count = 0;
    };

    loop {
        let event = reader.read_event();
        if !guard.observe(&event) {
            break;
        }
        match event {
            Ok(Event::Start(ref e)) => {
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                if matches!(tag.as_slice(), b"p" | b"div" | b"li" | b"blockquote" | b"tr") {
                    if in_block {
                        finish_block(
                            &mut block_text,
                            &mut link_text,
                            &mut link_href,
                            &mut link_count,
                            &mut prefixes,
                        );
                    }
                    in_block = true;
                    a_depth = 0;
                } else if in_block && tag == b"a" {
                    a_depth += 1;
                    if a_depth == 1 {
                        let mut href_val = None;
                        for attr in e.attributes().flatten() {
                            if attr.key.as_ref().eq_ignore_ascii_case(b"href") {
                                if let Ok(v) = attr.unescape_value() {
                                    href_val = Some(v.into_owned());
                                }
                            }
                        }
                        if href_val.is_some() {
                            link_count += 1;
                            link_href = href_val;
                            link_text.clear();
                        }
                    }
                }
            }
            Ok(Event::Text(ref e)) => {
                if in_block {
                    if let Ok(raw) = std::str::from_utf8(e.as_ref()) {
                        block_text.push_str(raw);
                        if a_depth > 0 {
                            link_text.push_str(raw);
                        }
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                if tag == b"a" && a_depth > 0 {
                    a_depth -= 1;
                } else if in_block
                    && matches!(tag.as_slice(), b"p" | b"div" | b"li" | b"blockquote" | b"tr")
                {
                    finish_block(
                        &mut block_text,
                        &mut link_text,
                        &mut link_href,
                        &mut link_count,
                        &mut prefixes,
                    );
                    in_block = false;
                    a_depth = 0;
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                eprintln!("[easydu-epub] guide toc parse error: {err}");
                break;
            }
            _ => {}
        }
    }

    if prefixes.is_empty() {
        return;
    }
    for item in items.iter_mut() {
        let key = normalize_heading_key(&item.title);
        if let Some(full) = prefixes.get(&(item.chapter_idx, key)) {
            if full.len() > item.title.len() {
                item.title = full.clone();
            }
        }
    }
}

fn is_part_token(tok: &str) -> bool {
    let t = tok
        .trim_end_matches(|c: char| matches!(c, ':' | '：' | '.' | '-' | '—' | '–' | ','))
        .to_ascii_lowercase();
    if t.is_empty() {
        return false;
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    matches!(
        t.as_str(),
        "i" | "ii"
            | "iii"
            | "iv"
            | "v"
            | "vi"
            | "vii"
            | "viii"
            | "ix"
            | "x"
            | "xi"
            | "xii"
            | "one"
            | "two"
            | "three"
            | "four"
            | "five"
            | "six"
            | "seven"
            | "eight"
            | "nine"
            | "ten"
            | "eleven"
            | "twelve"
            | "first"
            | "second"
            | "third"
            | "fourth"
            | "fifth"
            | "sixth"
            | "seventh"
            | "eighth"
            | "ninth"
            | "tenth"
    )
}

fn is_part_heading(title: &str) -> bool {
    let t = title.trim();
    if t.is_empty() {
        return false;
    }
    let low = t.to_ascii_lowercase();
    for prefix in ["part ", "book "] {
        if let Some(rest) = low.strip_prefix(prefix) {
            if let Some(first_tok) = rest.split_whitespace().next() {
                if is_part_token(first_tok) {
                    return true;
                }
            }
        }
    }
    if let Some(rest) = t.strip_prefix('第') {
        if let Some(idx) = rest.chars().take(5).position(|c| matches!(c, '部' | '篇' | '卷')) {
            return idx > 0;
        }
    }
    if let Some(rest) = t.strip_prefix('卷') {
        if let Some(ch) = rest.chars().next() {
            return ch.is_ascii_digit()
                || "一二三四五六七八九十百".contains(ch);
        }
    }
    false
}

fn is_backmatter_heading(title: &str) -> bool {
    let key = normalize_heading_key(title);
    if key.is_empty() {
        return false;
    }
    const EN_BACK: &[&str] = &[
        "epilogue",
        "afterword",
        "postscript",
        "glossary",
        "appendix",
        "notes",
        "endnotes",
        "bibliography",
        "references",
        "acknowledgments",
        "acknowledgements",
        "index",
        "about the author",
        "colophon",
        "copyright",
    ];
    for kw in EN_BACK {
        if key == *kw
            || key
                .strip_prefix(kw)
                .map(|r| r.starts_with(' ') || r.starts_with(':') || r.starts_with('-'))
                .unwrap_or(false)
        {
            return true;
        }
    }
    const ZH_BACK: &[&str] = &["后记", "跋", "附录", "注释", "参考文献", "致谢", "索引", "版权"];
    ZH_BACK.iter().any(|kw| key.starts_with(kw))
}

fn group_flat_parts_in_toc(items: &mut [TocItem]) {
    let needs_grouping = items.iter().enumerate().any(|(i, it)| {
        it.level == 0
            && is_part_heading(&it.title)
            && items[i + 1..]
                .iter()
                .take_while(|n| {
                    !(n.level == 0
                        && (is_part_heading(&n.title) || is_backmatter_heading(&n.title)))
                })
                .any(|n| n.level == 0)
    });
    if !needs_grouping {
        return;
    }

    let mut in_part = false;
    let mut in_shifted_chapter = false;
    for item in items.iter_mut() {
        if item.level == 0 {
            if is_part_heading(&item.title) {
                in_part = true;
                in_shifted_chapter = false;
            } else if is_backmatter_heading(&item.title) {
                in_part = false;
                in_shifted_chapter = false;
            } else if in_part {
                item.level = item.level.saturating_add(1);
                in_shifted_chapter = true;
            }
        } else if in_part && in_shifted_chapter {
            item.level = item.level.saturating_add(1);
        }
    }
}

fn load_toc(archive: &mut ZipArchive<File>, opf: &OpfData) -> Vec<TocItem> {
    let mut items = Vec::new();
    if let Some(ref nav_path) = opf.nav_path {
        if let Ok(xhtml) = read_zip_text(archive, nav_path) {
            let base = nav_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            items = parse_nav_toc(&xhtml, base, &opf.spine);
        }
    }
    if items.is_empty() {
        if let Some(ref ncx_path) = opf.ncx_path {
            if let Ok(xml) = read_zip_text(archive, ncx_path) {
                let base = ncx_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                items = parse_ncx_toc(&xml, base, &opf.spine);
            }
        }
    }
    if items.is_empty() {
        return (0..opf.spine.len())
            .map(|i| TocItem {
                title: format!("第 {} 章", i + 1),
                chapter_idx: i,
                level: 0,
                anchor: None,
            })
            .collect();
    }

    if let Some(ref guide_path) = opf.guide_toc_path {
        if let Ok(guide_xhtml) = read_zip_text(archive, guide_path) {
            let base = guide_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            enrich_toc_from_guide(&mut items, &guide_xhtml, base, &opf.spine);
        }
    }
    group_flat_parts_in_toc(&mut items);
    items
}

fn register_spine_item(e: &quick_xml::events::BytesStart<'_>, spine_ids: &mut Vec<String>) {
    for attr in e.attributes().flatten() {
        if attr.key.as_ref().eq_ignore_ascii_case(b"idref") {
            if let Ok(val) = attr.unescape_value() {
                spine_ids.push(val.into_owned());
            }
        }
    }
}

fn read_epub_meta_only(path: &Path) -> Result<(String, String), String> {
    let file = File::open(path).map_err(|e| format!("open epub: {e}"))?;
    let mut archive = ZipArchive::new(file).map_err(|e| format!("zip open: {e}"))?;
    let container = read_zip_text(&mut archive, "META-INF/container.xml")?;
    let opf_path = parse_container_opf_path(&container)?;
    let opf_xml = read_zip_text(&mut archive, &opf_path)?;
    let opf = parse_opf(&opf_xml, &opf_path)?;
    Ok((opf.title, opf.author))
}

const MAX_COVER_BYTES: u64 = 10 * 1024 * 1024;

fn read_zip_bytes(archive: &mut ZipArchive<File>, target: &str) -> Option<Vec<u8>> {
    let decoded = percent_decode(target);
    let candidates = [target.to_string(), decoded];
    for cand in &candidates {
        if let Ok(mut entry) = archive.by_name(cand) {
            // Compare in u64 before any usize cast (32-bit target).
            if entry.size() > MAX_COVER_BYTES {
                return None;
            }
            let mut buf = Vec::new();
            if entry
                .by_ref()
                .take(MAX_COVER_BYTES + 1)
                .read_to_end(&mut buf)
                .is_ok()
                && !buf.is_empty()
                && (buf.len() as u64) <= MAX_COVER_BYTES
            {
                return Some(buf);
            }
        }
    }
    let needle = candidates[1].replace('\\', "/").to_lowercase();
    let matched_idx = archive.file_names().enumerate().find_map(|(i, name)| {
        let name_norm = name.replace('\\', "/").to_lowercase();
        if name_norm == needle {
            Some(i)
        } else {
            None
        }
    });
    if let Some(i) = matched_idx {
        if let Ok(mut entry) = archive.by_index(i) {
            if entry.size() > MAX_COVER_BYTES {
                return None;
            }
            let mut buf = Vec::new();
            if entry
                .by_ref()
                .take(MAX_COVER_BYTES + 1)
                .read_to_end(&mut buf)
                .is_ok()
                && !buf.is_empty()
                && (buf.len() as u64) <= MAX_COVER_BYTES
            {
                return Some(buf);
            }
        }
    }
    None
}

fn find_cover_path_in_opf(xml: &str, opf_path: &str) -> Option<String> {
    let base_dir = opf_path
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or("");
    let mut reader = xml_reader(xml, true);
    let mut guard = XmlGuard::new("cover OPF");

    let mut meta_cover_id: Option<String> = None;
    let mut id_to_href: HashMap<String, String> = HashMap::new();
    let mut props_cover_href: Option<String> = None;
    let mut heuristic_cover_href: Option<String> = None;

    loop {
        let event = reader.read_event();
        if !guard.observe(&event) {
            break;
        }
        match event {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                let lname = local_name(e.name().as_ref()).to_ascii_lowercase();
                if lname == b"meta" {
                    let mut name_val = None;
                    let mut content_val = None;
                    for attr in e.attributes().flatten() {
                        let k = attr.key.as_ref();
                        let Ok(v) = attr.unescape_value() else {
                            continue;
                        };
                        if k.eq_ignore_ascii_case(b"name") {
                            name_val = Some(v.into_owned());
                        } else if k.eq_ignore_ascii_case(b"content") {
                            content_val = Some(v.into_owned());
                        }
                    }
                    if name_val
                        .as_deref()
                        .map(|n| n.eq_ignore_ascii_case("cover"))
                        .unwrap_or(false)
                    {
                        if let Some(cid) = content_val {
                            meta_cover_id = Some(cid);
                        }
                    }
                } else if lname == b"item" {
                    let mut id = None;
                    let mut href = None;
                    let mut media_type = None;
                    let mut properties = None;
                    for attr in e.attributes().flatten() {
                        let k = attr.key.as_ref();
                        let Ok(v) = attr.unescape_value() else {
                            continue;
                        };
                        if k.eq_ignore_ascii_case(b"id") {
                            id = Some(v.into_owned());
                        } else if k.eq_ignore_ascii_case(b"href") {
                            href = Some(v.into_owned());
                        } else if k.eq_ignore_ascii_case(b"media-type") {
                            media_type = Some(v.into_owned());
                        } else if k.eq_ignore_ascii_case(b"properties") {
                            properties = Some(v.into_owned());
                        }
                    }
                    if let (Some(id), Some(href)) = (id, href) {
                        let is_img = media_type
                            .as_deref()
                            .map(|m| m.to_ascii_lowercase().starts_with("image/"))
                            .unwrap_or(false)
                            || {
                                let low = href.to_ascii_lowercase();
                                low.ends_with(".jpg")
                                    || low.ends_with(".jpeg")
                                    || low.ends_with(".png")
                            };
                        if is_img {
                            let resolved = resolve_relative_path(base_dir, &href);
                            if properties
                                .as_deref()
                                .map(|p| {
                                    p.split_whitespace()
                                        .any(|t| t.eq_ignore_ascii_case("cover-image"))
                                })
                                .unwrap_or(false)
                            {
                                props_cover_href = Some(resolved.clone());
                            }
                            if heuristic_cover_href.is_none()
                                && (has_cover_token(&id) || has_cover_token(&href))
                            {
                                heuristic_cover_href = Some(resolved.clone());
                            }
                            id_to_href.insert(id, resolved);
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                eprintln!("[easydu-epub] cover OPF parse error: {err}");
                break;
            }
            _ => {}
        }
    }

    if let Some(ref cid) = meta_cover_id {
        if let Some(href) = id_to_href.get(cid) {
            return Some(href.clone());
        }
    }
    props_cover_href.or(heuristic_cover_href)
}

/// True when "cover" appears as a whole token (cover.jpg,
/// front_cover.png, book-cover) — not inside "discovery.jpg".
fn has_cover_token(name: &str) -> bool {
    name.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == "cover" || tok == "covers")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverExtract {
    Bytes(Vec<u8>),
    /// EPUB opened fine and definitively has no cover image.
    NoCover,
    /// EPUB could not be opened/parsed; absence is unconfirmed,
    /// so callers must not write a negative cache entry.
    Failed,
}

pub fn extract_cover_bytes(path: &Path) -> CoverExtract {
    let Ok(file) = File::open(path) else {
        return CoverExtract::Failed;
    };
    let Ok(mut archive) = ZipArchive::new(file) else {
        return CoverExtract::Failed;
    };
    let mut opf_parsed = false;
    if let Ok(container) = read_zip_text(&mut archive, "META-INF/container.xml") {
        if let Ok(opf_path) = parse_container_opf_path(&container) {
            if let Ok(opf_xml) = read_zip_text(&mut archive, &opf_path) {
                opf_parsed = true;
                if let Some(cover_path) = find_cover_path_in_opf(&opf_xml, &opf_path) {
                    if let Some(bytes) = read_zip_bytes(&mut archive, &cover_path) {
                        return CoverExtract::Bytes(bytes);
                    }
                }
            }
        }
    }
    // Fallback: scan archive for any image whose filename contains "cover"
    let cover_idx = archive.file_names().enumerate().find_map(|(i, name)| {
        let base = name.rsplit('/').next().unwrap_or(name).to_ascii_lowercase();
        if has_cover_token(&base)
            && (base.ends_with(".jpg") || base.ends_with(".jpeg") || base.ends_with(".png"))
        {
            Some(i)
        } else {
            None
        }
    });
    if let Some(i) = cover_idx {
        if let Ok(mut entry) = archive.by_index(i) {
            if entry.size() <= MAX_COVER_BYTES {
                let mut buf = Vec::new();
                if entry
                    .by_ref()
                    .take(MAX_COVER_BYTES + 1)
                    .read_to_end(&mut buf)
                    .is_ok()
                    && !buf.is_empty()
                    && (buf.len() as u64) <= MAX_COVER_BYTES
                {
                    return CoverExtract::Bytes(buf);
                }
            }
        }
    }
    if opf_parsed {
        CoverExtract::NoCover
    } else {
        CoverExtract::Failed
    }
}

impl EpubBook {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("open epub: {e}"))?;
        let mut archive = ZipArchive::new(file).map_err(|e| format!("zip open: {e}"))?;
        let container = read_zip_text(&mut archive, "META-INF/container.xml")?;
        let opf_path = parse_container_opf_path(&container)?;
        let opf_xml = read_zip_text(&mut archive, &opf_path)?;
        let opf = parse_opf(&opf_xml, &opf_path)?;
        if opf.spine.is_empty() {
            return Err("EPUB has no readable chapters in spine".to_string());
        }
        let toc = load_toc(&mut archive, &opf);
        let fallback_title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名书籍")
            .to_string();
        let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        Ok(Self {
            key: canonical.to_string_lossy().to_string(),
            path: path.to_path_buf(),
            title: if opf.title.trim().is_empty() {
                fallback_title
            } else {
                opf.title
            },
            author: opf.author,
            spine: opf.spine,
            toc,
        })
    }

    pub fn chapter_count(&self) -> usize {
        self.spine.len()
    }

    pub fn load_chapter(&self, chapter_idx: usize) -> Result<Vec<Paragraph>, String> {
        let entry_path = self
            .spine
            .get(chapter_idx)
            .ok_or_else(|| format!("chapter index out of range: {chapter_idx}"))?;
        let file = File::open(&self.path).map_err(|e| format!("open epub: {e}"))?;
        let mut archive = ZipArchive::new(file).map_err(|e| format!("zip open: {e}"))?;
        let html = read_zip_text(&mut archive, entry_path)?;
        let base_dir = entry_path
            .rsplit_once('/')
            .map(|(d, _)| d)
            .unwrap_or("");
        let mut paras = parse_xhtml_paragraphs_with_base(&html, base_dir);
        apply_toc_headings(&mut paras, &self.toc, chapter_idx);
        if paras.is_empty() {
            Ok(vec![Paragraph {
                text: "（本节为封面或图片页，请继续翻页）".to_string(),
                is_heading: false,
                heading_level: 0,
                anchors: Vec::new(),
                image_path: None,
            }])
        } else {
            Ok(paras)
        }
    }

    pub fn load_chapter_images(
        &self,
        paragraphs: &[Paragraph],
        max_w: i32,
        max_h: i32,
    ) -> std::collections::HashMap<String, DecodedImage> {
        let mut out = std::collections::HashMap::new();
        if max_w <= 0 || max_h <= 0 {
            return out;
        }
        let mut paths = Vec::new();
        let mut seen = HashSet::new();
        for p in paragraphs {
            if let Some(ref img_path) = p.image_path {
                if seen.insert(img_path.as_str()) {
                    paths.push(img_path.as_str());
                    if paths.len() >= 24 {
                        break;
                    }
                }
            }
        }
        if paths.is_empty() {
            return out;
        }
        let Ok(file) = File::open(&self.path) else {
            return out;
        };
        let Ok(mut archive) = ZipArchive::new(file) else {
            return out;
        };
        let mut names_lower: Option<std::collections::HashMap<String, String>> = None;
        for &path in &paths {
            let mut bytes = Vec::new();
            let read_ok = read_zip_bytes_limited(&mut archive, path, 10 * 1024 * 1024, &mut bytes);
            if !read_ok {
                let map = names_lower.get_or_insert_with(|| {
                    let mut m = std::collections::HashMap::new();
                    for i in 0..archive.len() {
                        if let Ok(entry) = archive.by_index(i) {
                            let n = entry.name().to_string();
                            m.insert(n.to_ascii_lowercase(), n);
                        }
                    }
                    m
                });
                if let Some(real) = map.get(&path.to_ascii_lowercase()) {
                    bytes.clear();
                    if !read_zip_bytes_limited(&mut archive, real, 10 * 1024 * 1024, &mut bytes) {
                        continue;
                    }
                } else {
                    continue;
                }
            }
            let Ok(img) = image::load_from_memory(&bytes) else {
                continue;
            };
            let (orig_w, orig_h) = (img.width(), img.height());
            if orig_w == 0 || orig_h == 0 {
                continue;
            }
            let resized = if orig_w > max_w as u32 || orig_h > max_h as u32 {
                let scale = (max_w as f32 / orig_w as f32).min(max_h as f32 / orig_h as f32);
                let nw = ((orig_w as f32 * scale).round() as u32).clamp(1, max_w as u32);
                let nh = ((orig_h as f32 * scale).round() as u32).clamp(1, max_h as u32);
                img.resize_exact(nw, nh, image::imageops::FilterType::Triangle)
            } else {
                img
            };
            let luma = resized.to_luma8();
            let w = luma.width() as i32;
            let h = luma.height() as i32;
            out.insert(
                path.to_string(),
                DecodedImage {
                    width: w,
                    height: h,
                    pixels: luma.into_raw(),
                },
            );
        }
        out
    }
}

fn read_zip_bytes_limited(
    archive: &mut ZipArchive<File>,
    path: &str,
    limit: usize,
    out: &mut Vec<u8>,
) -> bool {
    let Ok(entry) = archive.by_name(path) else {
        return false;
    };
    if entry.size() > limit as u64 {
        return false;
    }
    let mut reader = entry.take((limit + 1) as u64);
    if reader.read_to_end(out).is_err() || out.len() > limit {
        out.clear();
        return false;
    }
    true
}

fn is_skip_tag(tag: &[u8]) -> bool {
    matches!(
        tag,
        b"head" | b"style" | b"script" | b"title" | b"noscript" | b"defs"
    )
}

fn tag_heading_level(tag: &[u8]) -> u8 {
    match tag {
        b"h1" => 1,
        b"h2" | b"h3" | b"h4" | b"h5" | b"h6" => 2,
        _ => 0,
    }
}

fn class_heading_level(tag: &[u8], e: &quick_xml::events::BytesStart<'_>) -> (u8, bool) {
    let tl = tag_heading_level(tag);
    if tl > 0 {
        return (tl, false);
    }
    // Only inspect class heuristic on <p> and <header> so an outer <div class="chapter">
    // wrapper never bleeds heading status into inner body paragraphs.
    if tag != b"p" && tag != b"header" {
        return (0, false);
    }
    for attr in e.attributes().flatten() {
        if !attr.key.as_ref().eq_ignore_ascii_case(b"class") {
            continue;
        }
        let Ok(val) = attr.unescape_value() else {
            continue;
        };
        let low = val.to_ascii_lowercase();
        for tok in low.split_whitespace() {
            if tok.contains("subtitle")
                || tok.contains("subhead")
                || tok.contains("running")
            {
                if !tok.contains("running") {
                    return (2, true);
                }
                continue;
            }
            if tok.contains("chapter")
                || tok.contains("part")
                || tok == "h1"
                || tok == "ct"
                || tok == "cn"
                || tok.contains("title")
            {
                return (1, true);
            }
            if tok.contains("heading")
                || tok.contains("section")
                || tok == "h2"
                || tok == "h3"
                || tok.ends_with("-head")
                || tok == "head"
            {
                return (2, true);
            }
        }
    }
    (0, false)
}

fn is_heading_tag(tag: &[u8]) -> bool {
    tag_heading_level(tag) > 0
}

fn is_block_tag(tag: &[u8]) -> bool {
    is_heading_tag(tag)
        || matches!(
            tag,
            b"p" | b"div" | b"li" | b"blockquote" | b"tr" | b"section" | b"article" | b"header"
        )
}

fn collect_element_anchors(
    tag: &[u8],
    e: &quick_xml::events::BytesStart<'_>,
    out: &mut Vec<String>,
) {
    let is_anchor_tag = tag == b"a";
    for attr in e.attributes().flatten() {
        let key = attr.key.as_ref();
        let is_id = key.eq_ignore_ascii_case(b"id");
        let is_name = is_anchor_tag && key.eq_ignore_ascii_case(b"name");
        if !is_id && !is_name {
            continue;
        }
        if let Ok(val) = attr.unescape_value() {
            let trimmed = val.trim();
            if !trimmed.is_empty() && !out.iter().any(|a| a == trimmed) {
                out.push(trimmed.to_string());
            }
        }
    }
}

fn is_void_html_tag(tag: &[u8]) -> bool {
    matches!(
        tag,
        b"br" | b"hr"
            | b"img"
            | b"meta"
            | b"link"
            | b"input"
            | b"area"
            | b"base"
            | b"col"
            | b"embed"
            | b"param"
            | b"source"
            | b"track"
            | b"wbr"
    )
}

fn is_bold_element(tag: &[u8], e: &quick_xml::events::BytesStart<'_>) -> bool {
    if tag == b"b" || tag == b"strong" {
        return true;
    }
    for attr in e.attributes().flatten() {
        if attr.key.as_ref().eq_ignore_ascii_case(b"class") {
            if let Ok(val) = attr.unescape_value() {
                if val
                    .split_whitespace()
                    .any(|tok| tok.to_ascii_lowercase().contains("bold"))
                {
                    return true;
                }
            }
        }
    }
    false
}

fn ends_like_sentence(s: &str) -> bool {
    matches!(
        s.chars().last(),
        Some('.' | '。' | ',' | '，' | ';' | '；' | ':' | '：')
    )
}

fn normalize_heading_key(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() && !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            prev_ws = false;
        }
    }
    out.trim()
        .trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\'' | '“' | '”' | '‘' | '’' | '.' | ':' | '：' | ';' | '；' | '—' | '–' | '-'
            )
        })
        .trim()
        .to_string()
}

fn apply_toc_headings(paras: &mut [Paragraph], toc: &[TocItem], chapter_idx: usize) {
    let promote = |para: &mut Paragraph, desired_level: u8| {
        if para.heading_level == 0 || desired_level < para.heading_level {
            para.heading_level = desired_level;
            para.is_heading = true;
        }
    };

    for item in toc.iter().filter(|t| t.chapter_idx == chapter_idx) {
        let desired_level: u8 = if item.level == 0 { 1 } else { 2 };
        let mut matched_by_anchor = false;
        if let Some(ref anc) = item.anchor {
            if let Some(para) = paras
                .iter_mut()
                .find(|p| p.anchors.iter().any(|a| a == anc))
            {
                if para.text.chars().count() <= 160 {
                    promote(para, desired_level);
                }
                matched_by_anchor = true;
            }
        }
        if matched_by_anchor {
            continue;
        }
        let key = normalize_heading_key(&item.title);
        if key.is_empty() {
            continue;
        }
        if let Some(para) = paras
            .iter_mut()
            .find(|p| p.text.chars().count() <= 160 && normalize_heading_key(&p.text) == key)
        {
            promote(para, desired_level);
        }
    }
}

fn flush_paragraph(
    buf: &mut String,
    heading_level: u8,
    from_class_heuristic: bool,
    all_bold: bool,
    pending_anchors: &mut Vec<String>,
    out: &mut Vec<Paragraph>,
) {
    let mut normalized = String::with_capacity(buf.len());
    let mut prev_space = false;
    for ch in buf.chars() {
        if ch.is_whitespace() {
            if !normalized.is_empty() && !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        } else {
            normalized.push(ch);
            prev_space = false;
        }
    }
    let trimmed = normalized.trim().to_string();
    buf.clear();
    if !trimmed.is_empty() {
        let mut final_level = if from_class_heuristic && trimmed.chars().count() > 120 {
            0
        } else {
            heading_level
        };
        if final_level == 0
            && all_bold
            && trimmed.chars().count() <= 100
            && !ends_like_sentence(&trimmed)
        {
            final_level = 2;
        }
        out.push(Paragraph {
            text: trimmed,
            is_heading: final_level > 0,
            heading_level: final_level,
            anchors: std::mem::take(pending_anchors),
            image_path: None,
        });
    }
}

fn extract_image_src(
    tag: &[u8],
    e: &quick_xml::events::BytesStart<'_>,
    base_dir: &str,
) -> Option<String> {
    if tag != b"img" && tag != b"image" {
        return None;
    }
    let mut raw: Option<String> = None;
    for attr in e.attributes().flatten() {
        let key = attr.key.as_ref();
        let is_src = if tag == b"img" {
            key.eq_ignore_ascii_case(b"src")
        } else {
            key.eq_ignore_ascii_case(b"href") || key.eq_ignore_ascii_case(b"xlink:href")
        };
        if is_src {
            if let Ok(val) = attr.unescape_value() {
                let s = val.trim();
                if !s.is_empty() {
                    raw = Some(s.to_string());
                    break;
                }
            }
        }
    }
    let raw = raw?;
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("data:")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
    {
        return None;
    }
    let stripped = raw
        .split('#')
        .next()
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("")
        .trim();
    if stripped.is_empty() {
        return None;
    }
    let decoded = percent_decode(stripped);
    let resolved = resolve_relative_path(base_dir, &decoded);
    if resolved.is_empty() {
        None
    } else {
        Some(resolved)
    }
}

#[cfg(test)]
pub fn parse_xhtml_paragraphs(html: &str) -> Vec<Paragraph> {
    parse_xhtml_paragraphs_with_base(html, "")
}

pub fn parse_xhtml_paragraphs_with_base(html: &str, base_dir: &str) -> Vec<Paragraph> {
    let mut reader = xml_reader(html, false);
    let mut guard = XmlGuard::new("chapter XHTML");

    let mut paragraphs = Vec::new();
    let mut current = String::new();
    let mut current_heading_level: u8 = 0;
    let mut current_from_heuristic = false;
    let mut heading_stack: Vec<(Vec<u8>, u8, bool)> = Vec::new();
    let mut pending_anchors: Vec<String> = Vec::new();
    let mut bold_stack: Vec<(Vec<u8>, bool)> = Vec::new();
    let mut saw_any_text = false;
    let mut all_text_bold = true;
    let mut skip_depth: usize = 0;

    loop {
        let event = reader.read_event();
        if !guard.observe(&event) {
            break;
        }
        match event {
            Ok(Event::Start(ref e)) => {
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                if tag == b"body" {
                    // Recover from malformed HTML missing </head>
                    skip_depth = 0;
                }
                if is_skip_tag(&tag) {
                    skip_depth += 1;
                    continue;
                }
                if skip_depth > 0 {
                    continue;
                }
                if is_block_tag(&tag) {
                    flush_paragraph(
                        &mut current,
                        current_heading_level,
                        current_from_heuristic,
                        saw_any_text && all_text_bold,
                        &mut pending_anchors,
                        &mut paragraphs,
                    );
                    saw_any_text = false;
                    all_text_bold = true;
                    let (lvl, heur) = class_heading_level(&tag, e);
                    if lvl > 0 {
                        current_heading_level = lvl;
                        current_from_heuristic = heur;
                        heading_stack.push((tag.clone(), lvl, heur));
                    } else if let Some(&(_, outer_lvl, outer_heur)) = heading_stack.last() {
                        current_heading_level = outer_lvl;
                        current_from_heuristic = outer_heur;
                    } else {
                        current_heading_level = 0;
                        current_from_heuristic = false;
                    }
                    collect_element_anchors(&tag, e, &mut pending_anchors);
                } else if tag == b"br" || tag == b"hr" {
                    flush_paragraph(
                        &mut current,
                        current_heading_level,
                        current_from_heuristic,
                        saw_any_text && all_text_bold,
                        &mut pending_anchors,
                        &mut paragraphs,
                    );
                    saw_any_text = false;
                    all_text_bold = true;
                    if let Some(&(_, outer_lvl, outer_heur)) = heading_stack.last() {
                        current_heading_level = outer_lvl;
                        current_from_heuristic = outer_heur;
                    } else {
                        current_heading_level = 0;
                        current_from_heuristic = false;
                    }
                    collect_element_anchors(&tag, e, &mut pending_anchors);
                } else if tag == b"img" || tag == b"image" {
                    flush_paragraph(
                        &mut current,
                        current_heading_level,
                        current_from_heuristic,
                        saw_any_text && all_text_bold,
                        &mut pending_anchors,
                        &mut paragraphs,
                    );
                    saw_any_text = false;
                    all_text_bold = true;
                    collect_element_anchors(&tag, e, &mut pending_anchors);
                    if let Some(img_path) = extract_image_src(&tag, e, base_dir) {
                        paragraphs.push(Paragraph {
                            text: String::new(),
                            is_heading: false,
                            heading_level: 0,
                            anchors: std::mem::take(&mut pending_anchors),
                            image_path: Some(img_path),
                        });
                    }
                } else {
                    collect_element_anchors(&tag, e, &mut pending_anchors);
                }
                if !is_void_html_tag(&tag) && bold_stack.len() < MAX_XML_DEPTH {
                    let is_b = is_bold_element(&tag, e);
                    bold_stack.push((tag, is_b));
                }
            }
            Ok(Event::Empty(ref e)) => {
                if skip_depth > 0 {
                    continue;
                }
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                if tag == b"br" || tag == b"hr" {
                    flush_paragraph(
                        &mut current,
                        current_heading_level,
                        current_from_heuristic,
                        saw_any_text && all_text_bold,
                        &mut pending_anchors,
                        &mut paragraphs,
                    );
                    saw_any_text = false;
                    all_text_bold = true;
                    if let Some(&(_, outer_lvl, outer_heur)) = heading_stack.last() {
                        current_heading_level = outer_lvl;
                        current_from_heuristic = outer_heur;
                    } else {
                        current_heading_level = 0;
                        current_from_heuristic = false;
                    }
                }
                collect_element_anchors(&tag, e, &mut pending_anchors);
                if tag == b"img" || tag == b"image" {
                    flush_paragraph(
                        &mut current,
                        current_heading_level,
                        current_from_heuristic,
                        saw_any_text && all_text_bold,
                        &mut pending_anchors,
                        &mut paragraphs,
                    );
                    saw_any_text = false;
                    all_text_bold = true;
                    if let Some(img_path) = extract_image_src(&tag, e, base_dir) {
                        paragraphs.push(Paragraph {
                            text: String::new(),
                            is_heading: false,
                            heading_level: 0,
                            anchors: std::mem::take(&mut pending_anchors),
                            image_path: Some(img_path),
                        });
                    }
                }
            }
            Ok(Event::End(ref e)) => {
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                if is_skip_tag(&tag) {
                    skip_depth = skip_depth.saturating_sub(1);
                    continue;
                }
                if skip_depth > 0 {
                    continue;
                }
                if is_block_tag(&tag) {
                    flush_paragraph(
                        &mut current,
                        current_heading_level,
                        current_from_heuristic,
                        saw_any_text && all_text_bold,
                        &mut pending_anchors,
                        &mut paragraphs,
                    );
                    saw_any_text = false;
                    all_text_bold = true;
                    if let Some(pos) = heading_stack.iter().rposition(|(t, _, _)| t == &tag) {
                        heading_stack.truncate(pos);
                    }
                    if let Some(&(_, outer_lvl, outer_heur)) = heading_stack.last() {
                        current_heading_level = outer_lvl;
                        current_from_heuristic = outer_heur;
                    } else {
                        current_heading_level = 0;
                        current_from_heuristic = false;
                    }
                }
                if let Some(pos) = bold_stack.iter().rposition(|(t, _)| t == &tag) {
                    bold_stack.truncate(pos);
                }
            }
            Ok(Event::Text(ref e)) => {
                if skip_depth > 0 {
                    continue;
                }
                if let Ok(raw) = std::str::from_utf8(e.as_ref()) {
                    let decoded = decode_html_entities(raw);
                    if decoded.chars().any(|c| !c.is_whitespace()) {
                        saw_any_text = true;
                        if !bold_stack.iter().any(|&(_, b)| b) {
                            all_text_bold = false;
                        }
                    }
                    current.push_str(&decoded);
                }
            }
            Ok(Event::CData(ref e)) => {
                if skip_depth > 0 {
                    continue;
                }
                if let Ok(raw) = std::str::from_utf8(e.as_ref()) {
                    if raw.chars().any(|c| !c.is_whitespace()) {
                        saw_any_text = true;
                        if !bold_stack.iter().any(|&(_, b)| b) {
                            all_text_bold = false;
                        }
                    }
                    current.push_str(raw);
                }
            }
            Ok(Event::Eof) => break,
            Err(err) => {
                // Tolerate minor HTML5 quirks instead of failing the whole chapter.
                eprintln!("[easydu-epub] chapter XHTML parse error: {err}");
                break;
            }
            _ => {}
        }
    }
    flush_paragraph(
        &mut current,
        current_heading_level,
        current_from_heuristic,
        saw_any_text && all_text_bold,
        &mut pending_anchors,
        &mut paragraphs,
    );
    paragraphs
}

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        // Entity names are short; a far-away ';' is plain text,
        // not an entity (also bounds resolve work per '&').
        if let Some(semi) = after.find(';').filter(|&semi| semi <= 32) {
            let entity = &after[..semi];
            if let Some(ch_str) = resolve_entity(entity) {
                out.push_str(&ch_str);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn resolve_entity(entity: &str) -> Option<String> {
    if let Some(num) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
        let code = u32::from_str_radix(num, 16).ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    if let Some(num) = entity.strip_prefix('#') {
        let code = num.parse::<u32>().ok()?;
        return char::from_u32(code).map(|c| c.to_string());
    }
    let mapped = match entity {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "mdash" => "—",
        "ndash" => "–",
        "hellip" => "…",
        "lsquo" => "‘",
        "rsquo" => "’",
        "ldquo" => "“",
        "rdquo" => "”",
        "middot" => "·",
        "copy" => "©",
        _ => return None,
    };
    Some(mapped.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn create_test_epub(path: &Path) {
        let file = File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/content.opf", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Test Bilingual Book</dc:title>
    <dc:creator>EasyDu Author</dc:creator>
  </metadata>
  <manifest>
    <item id="ch1" href="text/ch%201.xhtml" media-type="application/xhtml+xml"/>
  </manifest>
  <spine>
    <itemref idref="ch1"/>
  </spine>
</package>"#,
        )
        .unwrap();

        zip.start_file("OEBPS/text/ch 1.xhtml", opts).unwrap();
        zip.write_all(
            "<html><head><title>Ignored</title><style>p{color:red}</style></head><body><h1>Chapter One</h1><p>Hello &ldquo;world&rdquo; &mdash; &#20013;&#25991;测试 &amp; more.</p><p>第二段内容。</p></body></html>"
                .as_bytes(),
        )
        .unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn parse_synthetic_epub_and_entities() {
        let path = std::env::temp_dir().join("easydu_test_book.epub");
        create_test_epub(&path);

        let book = EpubBook::open(&path).expect("open epub");
        assert_eq!(book.title, "Test Bilingual Book");
        assert_eq!(book.author, "EasyDu Author");
        assert_eq!(book.chapter_count(), 1);

        let paras = book.load_chapter(0).expect("load chapter 0");
        assert_eq!(paras.len(), 3);
        assert!(paras[0].is_heading);
        assert_eq!(paras[0].text, "Chapter One");
        assert_eq!(paras[1].text, "Hello “world” — 中文测试 & more.");
        assert_eq!(paras[2].text, "第二段内容。");

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn parse_ncx_and_nav_toc() {
        let spine = vec![
            "OEBPS/text/ch1.xhtml".to_string(),
            "OEBPS/text/ch2.xhtml".to_string(),
            "OEBPS/text/ch3.xhtml".to_string(),
        ];
        let ncx = r#"<ncx><navMap>
            <navPoint id="p1"><navLabel><text>Part I</text></navLabel><content src="text/ch1.xhtml#s1"/>
                <navPoint id="p1a"><navLabel><text>Chapter One</text></navLabel><content src="text/ch2.xhtml"/>
                    <navPoint id="p1a1"><navLabel><text>Section 1.1</text></navLabel><content src="text/ch3.xhtml"/></navPoint>
                </navPoint>
            </navPoint>
        </navMap></ncx>"#;
        let items = parse_ncx_toc(ncx, "OEBPS", &spine);
        assert_eq!(items.len(), 3);
        assert_eq!((items[0].title.as_str(), items[0].chapter_idx, items[0].level, items[0].anchor.as_deref()), ("Part I", 0, 0, Some("s1")));
        assert_eq!((items[1].title.as_str(), items[1].chapter_idx, items[1].level, items[1].anchor.as_deref()), ("Chapter One", 1, 1, None));
        assert_eq!((items[2].title.as_str(), items[2].chapter_idx, items[2].level, items[2].anchor.as_deref()), ("Section 1.1", 2, 2, None));

        let nav = r#"<html><body><nav epub:type="toc"><ol>
            <li><a href="text/ch1.xhtml">第一部</a>
                <ol>
                    <li><a href="text/ch2.xhtml#top">第一章</a>
                        <ol>
                            <li><a href="text/ch3.xhtml">1.1 小节</a>
                                <ol>
                                    <li><a href="text/ch3.xhtml#sub%201">1.1.1 深层</a></li>
                                </ol>
                            </li>
                        </ol>
                    </li>
                </ol>
            </li>
        </ol></nav></body></html>"#;
        let nav_items = parse_nav_toc(nav, "OEBPS", &spine);
        assert_eq!(nav_items.len(), 4);
        assert_eq!((nav_items[0].title.as_str(), nav_items[0].level, nav_items[0].anchor.as_deref()), ("第一部", 0, None));
        assert_eq!((nav_items[1].title.as_str(), nav_items[1].level, nav_items[1].anchor.as_deref()), ("第一章", 1, Some("top")));
        assert_eq!((nav_items[2].title.as_str(), nav_items[2].level, nav_items[2].anchor.as_deref()), ("1.1 小节", 2, None));
        assert_eq!((nav_items[3].title.as_str(), nav_items[3].level, nav_items[3].anchor.as_deref()), ("1.1.1 深层", 3, Some("sub 1")));
    }

    #[test]
    fn xhtml_anchors_attach_to_headings_and_following_paragraphs() {
        let html = r#"<html><body>
            <div id="wrap-sec">
                <a id="empty-anchor"></a>
                <blockquote id="filepos52554">Section Heading</blockquote>
            </div>
            <p><a name="named-mark"/>Following body paragraph.</p>
        </body></html>"#;
        let paras = parse_xhtml_paragraphs(html);
        assert_eq!(paras.len(), 2);
        assert_eq!(paras[0].anchors, vec!["wrap-sec", "empty-anchor", "filepos52554"]);
        assert_eq!(paras[1].anchors, vec!["named-mark"]);
    }

    #[test]
    fn heading_detection_handles_tags_and_classes_without_wrapper_bleed() {
        let html = r#"<html><body>
            <div class="chapter">
                <h1>Chapter One</h1>
                <p class="chapter-title">The Black Swan</p>
                <p class="subhead">Prologue</p>
                <h2>1.1 Early Days</h2>
                <p>This is an ordinary body paragraph inside a div with class chapter.</p>
                <p class="chapter-title">This sentence is way too long to possibly be a chapter heading because it contains over one hundred and twenty characters of regular prose text inside a misstyled paragraph.</p>
            </div>
        </body></html>"#;
        let paras = parse_xhtml_paragraphs(html);
        assert_eq!(paras.len(), 6);
        assert_eq!((paras[0].is_heading, paras[0].heading_level), (true, 1));
        assert_eq!((paras[1].is_heading, paras[1].heading_level), (true, 1));
        assert_eq!((paras[2].is_heading, paras[2].heading_level), (true, 2));
        assert_eq!((paras[3].is_heading, paras[3].heading_level), (true, 2));
        assert_eq!((paras[4].is_heading, paras[4].heading_level), (false, 0));
        assert_eq!((paras[5].is_heading, paras[5].heading_level), (false, 0));
    }

    #[test]
    fn calibre_bold_blockquotes_and_toc_promote_headings() {
        let html = r#"<html><body>
            <blockquote id="filepos52453" class="calibre21"><span class="calibre11"><span class="bold">PROLOGUE</span></span></blockquote>
            <blockquote id="filepos52554" class="calibre22"><span class="calibre2"><span class="bold">ON THE PLUMAGE OF BIRDS</span></span></blockquote>
            <p><b>Standalone Subhead</b></p>
            <p>Normal body with an inline <b>bold word</b> inside.</p>
            <p><b>A bold sentence that ends with a period should remain body text.</b></p>
        </body></html>"#;
        let mut paras = parse_xhtml_paragraphs(html);
        let toc = vec![
            TocItem {
                title: "Prologue".to_string(),
                chapter_idx: 0,
                level: 0,
                anchor: Some("filepos52453".to_string()),
            },
            TocItem {
                title: "On the Plumage of Birds".to_string(),
                chapter_idx: 0,
                level: 1,
                anchor: Some("filepos52554".to_string()),
            },
        ];
        apply_toc_headings(&mut paras, &toc, 0);
        assert_eq!(paras.len(), 5);
        assert_eq!((paras[0].is_heading, paras[0].heading_level), (true, 1));
        assert_eq!((paras[1].is_heading, paras[1].heading_level), (true, 2));
        assert_eq!((paras[2].is_heading, paras[2].heading_level), (true, 2));
        assert_eq!((paras[3].is_heading, paras[3].heading_level), (false, 0));
        assert_eq!((paras[4].is_heading, paras[4].heading_level), (false, 0));
    }

    #[test]
    fn guide_toc_restores_prefixes_and_groups_flat_parts() {
        let spine = vec![
            "ch0.html".to_string(),
            "ch1.html".to_string(),
            "ch2.html".to_string(),
            "ch3.html".to_string(),
            "ch4.html".to_string(),
        ];
        let mut items = vec![
            TocItem {
                title: "Prologue".to_string(),
                chapter_idx: 0,
                level: 0,
                anchor: None,
            },
            TocItem {
                title: "UMBERTO ECO'S ANTILIBRARY".to_string(),
                chapter_idx: 1,
                level: 0,
                anchor: None,
            },
            TocItem {
                title: "The Apprenticeship".to_string(),
                chapter_idx: 2,
                level: 0,
                anchor: None,
            },
            TocItem {
                title: "Anatomy of a Black Swan".to_string(),
                chapter_idx: 2,
                level: 1,
                anchor: Some("s1".to_string()),
            },
            TocItem {
                title: "WE JUST CAN'T PREDICT".to_string(),
                chapter_idx: 3,
                level: 0,
                anchor: None,
            },
            TocItem {
                title: "GLOSSARY".to_string(),
                chapter_idx: 4,
                level: 0,
                anchor: None,
            },
        ];
        let guide = r#"<html><body>
            <p><span class="bold">PART ONE:</span> <a href="ch1.html">UMBERTO ECO'S ANTILIBRARY</a></p>
            <p><span class="bold">Chapter 1:</span> <a href="ch2.html">The Apprenticeship</a></p>
            <p><span class="bold">PART TWO:</span> <a href="ch3.html">WE JUST CAN'T PREDICT</a></p>
        </body></html>"#;
        enrich_toc_from_guide(&mut items, guide, "", &spine);
        assert_eq!(items[1].title, "PART ONE: UMBERTO ECO'S ANTILIBRARY");
        assert_eq!(items[2].title, "Chapter 1: The Apprenticeship");
        assert_eq!(items[4].title, "PART TWO: WE JUST CAN'T PREDICT");

        group_flat_parts_in_toc(&mut items);
        let levels: Vec<u8> = items.iter().map(|i| i.level).collect();
        assert_eq!(levels, vec![0, 0, 1, 2, 0, 0]);

        // Already-nested EPUBs must stay untouched
        let mut nested = vec![
            TocItem {
                title: "Part I".to_string(),
                chapter_idx: 0,
                level: 0,
                anchor: None,
            },
            TocItem {
                title: "Chapter 1".to_string(),
                chapter_idx: 1,
                level: 1,
                anchor: None,
            },
            TocItem {
                title: "Section 1.1".to_string(),
                chapter_idx: 1,
                level: 2,
                anchor: None,
            },
        ];
        group_flat_parts_in_toc(&mut nested);
        assert_eq!(
            nested.iter().map(|i| i.level).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }

    #[test]
    fn read_zip_text_enforces_size_limit() {
        let path = std::env::temp_dir().join(format!(
            "easydu_epub_limit_test_{}.epub",
            std::process::id()
        ));
        {
            let file = File::create(&path).unwrap();
            let mut zip = ZipWriter::new(file);
            zip.start_file("big.xhtml", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(&vec![b'a'; 1024]).unwrap();
            zip.start_file("small.xhtml", SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"hello").unwrap();
            zip.finish().unwrap();
        }
        let file = File::open(&path).unwrap();
        let mut archive = ZipArchive::new(file).unwrap();
        // Over the (test) limit: error, not a truncated/huge string.
        assert!(read_zip_text_limited(&mut archive, "big.xhtml", 100).is_err());
        // Exactly at / under the limit still reads.
        assert_eq!(
            read_zip_text_limited(&mut archive, "small.xhtml", 5).unwrap(),
            "hello"
        );
        assert!(read_zip_text_limited(&mut archive, "small.xhtml", 4).is_err());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn xml_guard_caps_depth_and_tolerates_mismatched_ends() {
        // 300-deep nesting: parse stops at the cap instead of
        // growing stacks forever; text before it still returns.
        let mut html = String::from("<html><body><p>before</p>");
        for _ in 0..300 {
            html.push_str("<div>");
        }
        html.push_str("<p>deep</p>");
        let paras = parse_xhtml_paragraphs(&html);
        assert!(paras.iter().any(|p| p.text == "before"));
        // Mismatched end tags (HTML style) do not abort the chapter.
        let paras = parse_xhtml_paragraphs(
            "<html><body><p>one</div><p>two</span><p>three</body></html>",
        );
        let texts: Vec<&str> = paras.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(texts, vec!["one", "two", "three"]);
        // Guard unit behavior.
        let mut guard = XmlGuard::new("test");
        for _ in 0..MAX_XML_DEPTH {
            assert!(guard.observe(&Ok(Event::Start(
                quick_xml::events::BytesStart::new("div")
            ))));
        }
        assert!(!guard.observe(&Ok(Event::Start(
            quick_xml::events::BytesStart::new("div")
        ))));
    }

    #[test]
    fn entity_decode_caps_entity_length() {
        let long = format!("&{}; &amp; ok", "a".repeat(200));
        let decoded = decode_html_entities(&long);
        assert!(decoded.contains("& ok"), "{decoded}");
        assert!(decoded.starts_with('&'));
        assert_eq!(decode_html_entities("a &amp; b &#20013;"), "a & b 中");
    }

    #[test]
    fn cover_token_word_boundary() {
        assert!(has_cover_token("cover.jpg"));
        assert!(has_cover_token("images/front_cover.png"));
        assert!(has_cover_token("book-cover-1.jpg"));
        assert!(!has_cover_token("discovery.jpg"));
        assert!(!has_cover_token("uncovered.jpg"));
        assert!(!has_cover_token("photo.jpg"));
    }

    #[test]
    fn scan_books_nested_roots_not_duplicated() {
        let root = std::env::temp_dir().join(format!(
            "easydu_scan_nested_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let books_dir = root.join("books");
        fs::create_dir_all(&books_dir).unwrap();
        create_test_epub(&books_dir.join("demo.epub"));
        create_test_epub(&root.join("top.epub"));

        // Nested roots like [documents/books, documents]: each book once.
        let books = scan_books(&[
            books_dir.to_str().unwrap(),
            root.to_str().unwrap(),
            books_dir.to_str().unwrap(),
        ]);
        assert_eq!(books.len(), 2, "books: {:?}", books.iter().map(|b| &b.path).collect::<Vec<_>>());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bold_stack_ignores_unclosed_void_tags() {
        let html = "<html><body><p><b>bold text<br>more bold</b></p><p>Short dialogue</p></body></html>";
        let paras = parse_xhtml_paragraphs(html);
        let dialogue = paras
            .iter()
            .find(|p| p.text == "Short dialogue")
            .expect("dialogue paragraph");
        assert!(!dialogue.is_heading, "short paragraph after <b><br></b> must not become heading");
    }

    #[test]
    fn parses_inline_and_svg_images_and_skips_remote_or_data() {
        let html = r#"<html><body>
            <p>Before</p>
            <p><img src="../images/fig1.png?v=1#top" alt="fig"/></p>
            <svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">
                <image xlink:href="cover.jpg"/>
            </svg>
            <img src="data:image/png;base64,AAAA"/>
            <img src="https://example.com/a.png"/>
            <p>After</p>
        </body></html>"#;
        let paras = parse_xhtml_paragraphs_with_base(html, "OEBPS/text");
        let imgs: Vec<&str> = paras
            .iter()
            .filter_map(|p| p.image_path.as_deref())
            .collect();
        assert_eq!(imgs, vec!["OEBPS/images/fig1.png", "OEBPS/text/cover.jpg"]);
        let texts: Vec<&str> = paras
            .iter()
            .filter(|p| p.image_path.is_none())
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(texts, vec!["Before", "After"]);
    }
}

use quick_xml::events::Event;
use quick_xml::Reader;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use zip::ZipArchive;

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TocItem {
    pub title: String,
    pub chapter_idx: usize,
    /// 0 = top/part (总标题), 1 = chapter (大标题), 2 = section (小标题)
    pub level: u8,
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

pub fn scan_books(dirs: &[&str]) -> Vec<BookEntry> {
    let mut seen = HashSet::new();
    let mut books = Vec::new();

    for dir in dirs {
        let root = Path::new(dir);
        if root.is_dir() {
            scan_dir_recursive(root, 0, 3, &mut seen, &mut books);
        }
    }

    books.sort_by(|a, b| a.title.to_lowercase().cmp(&b.title.to_lowercase()));
    books
}

fn scan_dir_recursive(
    dir: &Path,
    depth: usize,
    max_depth: usize,
    seen: &mut HashSet<PathBuf>,
    books: &mut Vec<BookEntry>,
) {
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
                scan_dir_recursive(&path, depth + 1, max_depth, seen, books);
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

        let fallback_title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("未命名书籍")
            .to_string();

        let (title, author) = match read_epub_meta_only(&path) {
            Ok((t, a)) => (
                if t.trim().is_empty() {
                    fallback_title
                } else {
                    t
                },
                a,
            ),
            Err(err) => {
                eprintln!("[easydu] skip metadata for {}: {err}", path.display());
                (fallback_title, String::new())
            }
        };

        books.push(BookEntry {
            key: canonical.to_string_lossy().to_string(),
            path,
            title,
            author,
        });
    }
}

fn read_zip_text(archive: &mut ZipArchive<File>, target: &str) -> Result<String, String> {
    let decoded = percent_decode(target);
    let candidates = [target.to_string(), decoded];

    for cand in &candidates {
        if let Ok(mut entry) = archive.by_name(cand) {
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|e| format!("read zip entry {cand}: {e}"))?;
            return Ok(String::from_utf8_lossy(&buf).into_owned());
        }
    }

    // Fallback: case-insensitive / backslash-normalized match.
    let needle = candidates[1].replace('\\', "/").to_lowercase();
    for i in 0..archive.len() {
        if let Ok(mut entry) = archive.by_index(i) {
            let name_norm = entry.name().replace('\\', "/").to_lowercase();
            if name_norm == needle {
                let mut buf = Vec::new();
                entry
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("read zip entry {}: {e}", entry.name()))?;
                return Ok(String::from_utf8_lossy(&buf).into_owned());
            }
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
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    loop {
        match reader.read_event() {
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
            Err(err) => return Err(format!("parse container.xml failed: {err}")),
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
}

fn parse_opf(xml: &str, opf_path: &str) -> Result<OpfData, String> {
    let base_dir = opf_path
        .rsplit_once('/')
        .map(|(dir, _)| dir)
        .unwrap_or("");

    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut title = String::new();
    let mut author = String::new();
    let mut in_title = false;
    let mut in_creator = false;
    let mut manifest: HashMap<String, String> = HashMap::new();
    let mut spine_ids: Vec<String> = Vec::new();
    let mut toc_ncx_id: Option<String> = None;
    let mut ncx_fallback: Option<String> = None;
    let mut nav_path: Option<String> = None;

    loop {
        match reader.read_event() {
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
            Err(err) => return Err(format!("parse OPF failed: {err}")),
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
    })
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

fn dedup_toc(items: Vec<TocItem>) -> Vec<TocItem> {
    let mut out: Vec<TocItem> = Vec::with_capacity(items.len());
    for item in items {
        if item.title.is_empty() {
            continue;
        }
        if let Some(last) = out.last() {
            if last.title == item.title && last.chapter_idx == item.chapter_idx {
                continue;
            }
        }
        out.push(item);
    }
    out
}

fn parse_ncx_toc(xml: &str, base_dir: &str, spine: &[String]) -> Vec<TocItem> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut items = Vec::new();
    let mut in_nav_label = false;
    let mut in_text = false;
    let mut label_stack: Vec<String> = Vec::new();
    let mut href_stack: Vec<Option<String>> = Vec::new();
    let mut nav_depth: usize = 0;

    loop {
        match reader.read_event() {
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
                                    level: (nav_depth.saturating_sub(1)).min(2) as u8,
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
                    if let (Some(label), Some(src)) = (label_stack.last(), src_val) {
                        let resolved = resolve_relative_path(base_dir, &src);
                        if let Some(ch_idx) = find_spine_index(spine, &resolved) {
                            let title = clean_toc_title(label);
                            if !title.is_empty() {
                                items.push(TocItem {
                                    title,
                                    chapter_idx: ch_idx,
                                    level: (nav_depth.saturating_sub(1)).min(2) as u8,
                                });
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
                    nav_depth -= 1;
                    label_stack.pop();
                    href_stack.pop();
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }

    dedup_toc(items)
}

fn parse_nav_toc(xhtml: &str, base_dir: &str, spine: &[String]) -> Vec<TocItem> {
    let mut reader = Reader::from_str(xhtml);
    reader.config_mut().trim_text(false);

    let mut toc_items = Vec::new();
    let mut fallback_items = Vec::new();
    let mut in_nav = false;
    let mut nav_is_toc = false;
    let mut list_depth: usize = 0;
    let mut cur_href: Option<String> = None;
    let mut cur_text = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let lname = local_name(e.name().as_ref()).to_ascii_lowercase();
                if lname == b"nav" {
                    in_nav = true;
                    nav_is_toc = false;
                    list_depth = 0;
                    for attr in e.attributes().flatten() {
                        let key = local_name(attr.key.as_ref()).to_ascii_lowercase();
                        if key == b"type" {
                            if let Ok(val) = attr.unescape_value() {
                                if val.eq_ignore_ascii_case("toc") {
                                    nav_is_toc = true;
                                }
                            }
                        }
                    }
                } else if in_nav && (lname == b"ol" || lname == b"ul") {
                    list_depth += 1;
                } else if in_nav && lname == b"a" {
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
                                    level: (list_depth.saturating_sub(1)).min(2) as u8,
                                };
                                if nav_is_toc {
                                    toc_items.push(entry);
                                } else {
                                    fallback_items.push(entry);
                                }
                            }
                        }
                    }
                    cur_text.clear();
                } else if in_nav && (lname == b"ol" || lname == b"ul") {
                    list_depth = list_depth.saturating_sub(1);
                } else if lname == b"nav" {
                    if nav_is_toc && !toc_items.is_empty() {
                        return dedup_toc(toc_items);
                    }
                    in_nav = false;
                    nav_is_toc = false;
                    list_depth = 0;
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
    }

    if !toc_items.is_empty() {
        dedup_toc(toc_items)
    } else {
        dedup_toc(fallback_items)
    }
}

fn load_toc(archive: &mut ZipArchive<File>, opf: &OpfData) -> Vec<TocItem> {
    if let Some(ref nav_path) = opf.nav_path {
        if let Ok(xhtml) = read_zip_text(archive, nav_path) {
            let base = nav_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            let items = parse_nav_toc(&xhtml, base, &opf.spine);
            if !items.is_empty() {
                return items;
            }
        }
    }
    if let Some(ref ncx_path) = opf.ncx_path {
        if let Ok(xml) = read_zip_text(archive, ncx_path) {
            let base = ncx_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
            let items = parse_ncx_toc(&xml, base, &opf.spine);
            if !items.is_empty() {
                return items;
            }
        }
    }
    (0..opf.spine.len())
        .map(|i| TocItem {
            title: format!("第 {} 章", i + 1),
            chapter_idx: i,
            level: 0,
        })
        .collect()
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

const MAX_COVER_BYTES: usize = 10 * 1024 * 1024;

fn read_zip_bytes(archive: &mut ZipArchive<File>, target: &str) -> Option<Vec<u8>> {
    let decoded = percent_decode(target);
    let candidates = [target.to_string(), decoded];
    for cand in &candidates {
        if let Ok(mut entry) = archive.by_name(cand) {
            if entry.size() as usize > MAX_COVER_BYTES {
                return None;
            }
            let mut buf = Vec::new();
            if entry.read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                return Some(buf);
            }
        }
    }
    let needle = candidates[1].replace('\\', "/").to_lowercase();
    for i in 0..archive.len() {
        if let Ok(mut entry) = archive.by_index(i) {
            let name_norm = entry.name().replace('\\', "/").to_lowercase();
            if name_norm == needle {
                if entry.size() as usize > MAX_COVER_BYTES {
                    return None;
                }
                let mut buf = Vec::new();
                if entry.read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                    return Some(buf);
                }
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
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut meta_cover_id: Option<String> = None;
    let mut id_to_href: HashMap<String, String> = HashMap::new();
    let mut props_cover_href: Option<String> = None;
    let mut heuristic_cover_href: Option<String> = None;

    loop {
        match reader.read_event() {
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
                                && (id.to_ascii_lowercase().contains("cover")
                                    || href.to_ascii_lowercase().contains("cover"))
                            {
                                heuristic_cover_href = Some(resolved.clone());
                            }
                            id_to_href.insert(id, resolved);
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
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

pub fn extract_cover_bytes(path: &Path) -> Option<Vec<u8>> {
    let file = File::open(path).ok()?;
    let mut archive = ZipArchive::new(file).ok()?;
    if let Ok(container) = read_zip_text(&mut archive, "META-INF/container.xml") {
        if let Ok(opf_path) = parse_container_opf_path(&container) {
            if let Ok(opf_xml) = read_zip_text(&mut archive, &opf_path) {
                if let Some(cover_path) = find_cover_path_in_opf(&opf_xml, &opf_path) {
                    if let Some(bytes) = read_zip_bytes(&mut archive, &cover_path) {
                        return Some(bytes);
                    }
                }
            }
        }
    }
    // Fallback: scan archive for any image whose filename contains "cover"
    for i in 0..archive.len() {
        let candidate = match archive.by_index(i) {
            Ok(entry) => {
                let name = entry.name().to_string();
                let base = name.rsplit('/').next().unwrap_or(&name).to_ascii_lowercase();
                if base.contains("cover")
                    && (base.ends_with(".jpg")
                        || base.ends_with(".jpeg")
                        || base.ends_with(".png"))
                    && (entry.size() as usize) <= MAX_COVER_BYTES
                {
                    Some(name)
                } else {
                    None
                }
            }
            Err(_) => None,
        };
        if let Some(name) = candidate {
            if let Some(bytes) = read_zip_bytes(&mut archive, &name) {
                return Some(bytes);
            }
        }
    }
    None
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
        let paras = parse_xhtml_paragraphs(&html);
        if paras.is_empty() {
            Ok(vec![Paragraph {
                text: "（本节为封面或图片页，请继续翻页）".to_string(),
                is_heading: false,
                heading_level: 0,
            }])
        } else {
            Ok(paras)
        }
    }
}

fn is_skip_tag(tag: &[u8]) -> bool {
    matches!(
        tag,
        b"head" | b"style" | b"script" | b"title" | b"svg" | b"noscript"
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

fn flush_paragraph(
    buf: &mut String,
    heading_level: u8,
    from_class_heuristic: bool,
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
        let final_level = if from_class_heuristic && trimmed.chars().count() > 120 {
            0
        } else {
            heading_level
        };
        out.push(Paragraph {
            text: trimmed,
            is_heading: final_level > 0,
            heading_level: final_level,
        });
    }
}

pub fn parse_xhtml_paragraphs(html: &str) -> Vec<Paragraph> {
    let mut reader = Reader::from_str(html);
    reader.config_mut().trim_text(false);

    let mut paragraphs = Vec::new();
    let mut current = String::new();
    let mut current_heading_level: u8 = 0;
    let mut current_from_heuristic = false;
    let mut skip_depth: usize = 0;

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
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
                        &mut paragraphs,
                    );
                    let (lvl, heur) = class_heading_level(&tag, e);
                    current_heading_level = lvl;
                    current_from_heuristic = heur;
                } else if tag == b"br" || tag == b"hr" {
                    flush_paragraph(
                        &mut current,
                        current_heading_level,
                        current_from_heuristic,
                        &mut paragraphs,
                    );
                    current_heading_level = 0;
                    current_from_heuristic = false;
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
                        &mut paragraphs,
                    );
                    current_heading_level = 0;
                    current_from_heuristic = false;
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
                        &mut paragraphs,
                    );
                    current_heading_level = 0;
                    current_from_heuristic = false;
                }
            }
            Ok(Event::Text(ref e)) => {
                if skip_depth > 0 {
                    continue;
                }
                if let Ok(raw) = std::str::from_utf8(e.as_ref()) {
                    current.push_str(&decode_html_entities(raw));
                }
            }
            Ok(Event::CData(ref e)) => {
                if skip_depth > 0 {
                    continue;
                }
                if let Ok(raw) = std::str::from_utf8(e.as_ref()) {
                    current.push_str(raw);
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                // Tolerate minor HTML5 quirks instead of failing the whole chapter.
                break;
            }
            _ => {}
        }
    }
    flush_paragraph(
        &mut current,
        current_heading_level,
        current_from_heuristic,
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
        if let Some(semi) = after.find(';') {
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
        assert_eq!((items[0].title.as_str(), items[0].chapter_idx, items[0].level), ("Part I", 0, 0));
        assert_eq!((items[1].title.as_str(), items[1].chapter_idx, items[1].level), ("Chapter One", 1, 1));
        assert_eq!((items[2].title.as_str(), items[2].chapter_idx, items[2].level), ("Section 1.1", 2, 2));

        let nav = r#"<html><body><nav epub:type="toc"><ol>
            <li><a href="text/ch1.xhtml">第一部</a>
                <ol>
                    <li><a href="text/ch2.xhtml#top">第一章</a>
                        <ol>
                            <li><a href="text/ch3.xhtml">1.1 小节</a></li>
                        </ol>
                    </li>
                </ol>
            </li>
        </ol></nav></body></html>"#;
        let nav_items = parse_nav_toc(nav, "OEBPS", &spine);
        assert_eq!(nav_items.len(), 3);
        assert_eq!((nav_items[0].title.as_str(), nav_items[0].level), ("第一部", 0));
        assert_eq!((nav_items[1].title.as_str(), nav_items[1].level), ("第一章", 1));
        assert_eq!((nav_items[2].title.as_str(), nav_items[2].level), ("1.1 小节", 2));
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
}

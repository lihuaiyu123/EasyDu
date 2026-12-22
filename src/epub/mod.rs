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
}

#[derive(Debug, Clone)]
pub struct EpubBook {
    pub key: String,
    pub path: PathBuf,
    pub title: String,
    pub author: String,
    pub spine: Vec<String>,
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

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                let qname = e.name();
                let lname = local_name(qname.as_ref());
                if lname.eq_ignore_ascii_case(b"title") {
                    in_title = true;
                } else if lname.eq_ignore_ascii_case(b"creator") {
                    in_creator = true;
                } else if lname.eq_ignore_ascii_case(b"item") {
                    register_manifest_item(e, base_dir, &mut manifest);
                } else if lname.eq_ignore_ascii_case(b"itemref") {
                    register_spine_item(e, &mut spine_ids);
                }
            }
            Ok(Event::Empty(ref e)) => {
                let qname = e.name();
                let lname = local_name(qname.as_ref());
                if lname.eq_ignore_ascii_case(b"item") {
                    register_manifest_item(e, base_dir, &mut manifest);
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

    Ok(OpfData {
        title,
        author,
        spine,
    })
}

fn register_manifest_item(
    e: &quick_xml::events::BytesStart<'_>,
    base_dir: &str,
    manifest: &mut HashMap<String, String>,
) {
    let mut id = None;
    let mut href = None;
    let mut media_type = None;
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
        }
    }
    if let (Some(id), Some(href)) = (id, href) {
        let is_doc = media_type
            .as_deref()
            .map(|m| m.contains("html") || m.contains("xml"))
            .unwrap_or(true);
        if is_doc {
            manifest.insert(id, resolve_relative_path(base_dir, &href));
        }
    }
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

fn is_heading_tag(tag: &[u8]) -> bool {
    matches!(tag, b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6")
}

fn is_block_tag(tag: &[u8]) -> bool {
    is_heading_tag(tag)
        || matches!(
            tag,
            b"p" | b"div" | b"li" | b"blockquote" | b"tr" | b"section" | b"article"
        )
}

fn flush_paragraph(buf: &mut String, is_heading: bool, out: &mut Vec<Paragraph>) {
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
        out.push(Paragraph {
            text: trimmed,
            is_heading,
        });
    }
}

pub fn parse_xhtml_paragraphs(html: &str) -> Vec<Paragraph> {
    let mut reader = Reader::from_str(html);
    reader.config_mut().trim_text(false);

    let mut paragraphs = Vec::new();
    let mut current = String::new();
    let mut current_heading = false;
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
                    flush_paragraph(&mut current, current_heading, &mut paragraphs);
                    current_heading = is_heading_tag(&tag);
                } else if tag == b"br" || tag == b"hr" {
                    flush_paragraph(&mut current, current_heading, &mut paragraphs);
                    current_heading = false;
                }
            }
            Ok(Event::Empty(ref e)) => {
                if skip_depth > 0 {
                    continue;
                }
                let tag = local_name(e.name().as_ref()).to_ascii_lowercase();
                if tag == b"br" || tag == b"hr" {
                    flush_paragraph(&mut current, current_heading, &mut paragraphs);
                    current_heading = false;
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
                    flush_paragraph(&mut current, current_heading, &mut paragraphs);
                    current_heading = false;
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
    flush_paragraph(&mut current, current_heading, &mut paragraphs);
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
}

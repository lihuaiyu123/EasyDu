use crate::epub::{extract_cover_bytes, BookEntry, CoverExtract};
use image::imageops::FilterType;
use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::PathBuf;

pub const COVER_W: usize = 344;
pub const COVER_H: usize = 516;
const COVER_LEN: usize = COVER_W * COVER_H;
/// Decode limits: covers larger than this fall back to the text cover (None).
const MAX_COVER_DIM: u32 = 2000;
const MAX_COVER_ALLOC: u64 = 32 * 1024 * 1024;
/// In-memory LRU cap (entries, including negative "no cover" entries).
const MAX_MEM_COVERS: usize = 48;

fn hash_key(key: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn decode_and_resize_gray(raw: &[u8]) -> Option<Vec<u8>> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(raw))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_COVER_DIM);
    limits.max_image_height = Some(MAX_COVER_DIM);
    limits.max_alloc = Some(MAX_COVER_ALLOC);
    reader.limits(limits);
    let img = reader.decode().ok()?;
    let resized = img.resize_to_fill(COVER_W as u32, COVER_H as u32, FilterType::Triangle);
    let gray = resized.to_luma8().into_raw();
    if gray.len() == COVER_LEN {
        Some(gray)
    } else {
        None
    }
}

/// Cache identity includes file size + mtime so replacing the
/// EPUB at the same path invalidates the cached cover.
fn cache_key(book: &BookEntry) -> String {
    match fs::metadata(&book.path) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| format!("{}.{:09}", d.as_secs(), d.subsec_nanos()))
                .unwrap_or_default();
            format!("{}|{}|{}", book.key, meta.len(), mtime)
        }
        Err(_) => book.key.clone(),
    }
}

pub struct CoverCache {
    dir: Option<PathBuf>,
    mem: HashMap<String, Option<Vec<u8>>>,
    /// LRU order, front = least recently used.
    order: VecDeque<String>,
}

impl CoverCache {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            mem: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Insert/refresh an entry in the LRU-tracked memory cache.
    fn mem_insert(&mut self, key: String, value: Option<Vec<u8>>) {
        if let Some(pos) = self.order.iter().position(|k| k == &key) {
            self.order.remove(pos);
        }
        self.mem.insert(key.clone(), value);
        self.order.push_back(key);
        while self.mem.len() > MAX_MEM_COVERS {
            match self.order.pop_front() {
                Some(evict) => {
                    self.mem.remove(&evict);
                }
                None => break,
            }
        }
    }

    /// Fast non-blocking lookup: checks memory and disk cache only (never opens EPUB ZIP).
    pub fn get_cached(&mut self, book: &BookEntry) -> Option<&[u8]> {
        let key = cache_key(book);
        if self.mem.contains_key(&key) {
            // Refresh recency for true LRU behavior.
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
            self.order.push_back(key.clone());
        } else {
            let hash = hash_key(&key);
            if let Some(ref dir) = self.dir {
                let y8_path = dir.join(format!("{hash}.y8"));
                if let Ok(bytes) = fs::read(&y8_path) {
                    if bytes.len() == COVER_LEN {
                        self.mem_insert(key.clone(), Some(bytes));
                    }
                } else if dir.join(format!("{hash}.none")).exists() {
                    self.mem_insert(key.clone(), None);
                }
            }
        }
        self.mem.get(&key).and_then(|opt| opt.as_deref())
    }

    pub fn is_cached(&self, book: &BookEntry) -> bool {
        let key = cache_key(book);
        self.is_cached_by_key(&key)
    }

    fn is_cached_by_key(&self, key: &str) -> bool {
        if self.mem.contains_key(key) {
            return true;
        }
        if let Some(ref dir) = self.dir {
            let hash = hash_key(key);
            let y8_valid = fs::metadata(dir.join(format!("{hash}.y8")))
                .map(|m| m.len() == COVER_LEN as u64)
                .unwrap_or(false);
            return y8_valid || dir.join(format!("{hash}.none")).exists();
        }
        false
    }

    /// Decode and cache a single uncached cover. Returns true if newly populated with image data.
    pub fn warm_one(&mut self, book: &BookEntry) -> bool {
        let key = cache_key(book);
        if self.is_cached_by_key(&key) {
            return false;
        }
        let loaded = self.load_from_disk_or_epub_key(book, &key);
        let has_img = loaded.is_some();
        self.mem_insert(key, loaded);
        has_img
    }

    pub fn get_or_load(&mut self, book: &BookEntry) -> Option<&[u8]> {
        let key = cache_key(book);
        if self.mem.contains_key(&key) {
            // Refresh recency.
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
            self.order.push_back(key.clone());
        } else {
            let loaded = self.load_from_disk_or_epub_key(book, &key);
            self.mem_insert(key.clone(), loaded);
        }
        self.mem.get(&key).and_then(|opt| opt.as_deref())
    }

    fn load_from_disk_or_epub_key(&self, book: &BookEntry, key: &str) -> Option<Vec<u8>> {
        let hash = hash_key(key);
        if let Some(ref dir) = self.dir {
            let y8_path = dir.join(format!("{hash}.y8"));
            if let Ok(bytes) = fs::read(&y8_path) {
                if bytes.len() == COVER_LEN {
                    return Some(bytes);
                }
            }
            let none_path = dir.join(format!("{hash}.none"));
            if none_path.exists() {
                return None;
            }
        }

        let extract = extract_cover_bytes(&book.path);
        let decoded = match &extract {
            CoverExtract::Bytes(raw) => decode_and_resize_gray(raw),
            _ => None,
        };

        if let Some(ref dir) = self.dir {
            let _ = fs::create_dir_all(dir);
            if let Some(ref gray) = decoded {
                let target = dir.join(format!("{hash}.y8"));
                let tmp = dir.join(format!("{hash}.y8.tmp"));
                if fs::write(&tmp, gray).is_ok() {
                    let _ = fs::rename(&tmp, target);
                }
            } else if extract == CoverExtract::NoCover {
                // Negative cache only when absence is confirmed;
                // a failed open/decode may succeed next time.
                let marker = dir.join(format!("{hash}.none"));
                let _ = fs::write(marker, b"");
            }
        }

        decoded
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    fn make_solid_png(w: u32, h: u32, luma: u8) -> Vec<u8> {
        let img = image::GrayImage::from_pixel(w, h, image::Luma([luma]));
        let mut cursor = std::io::Cursor::new(Vec::new());
        img.write_to(&mut cursor, image::ImageFormat::Png).unwrap();
        cursor.into_inner()
    }

    fn write_epub_with_cover(path: &std::path::Path, cover_png: Option<&[u8]>) {
        let file = fs::File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        zip.start_file("META-INF/container.xml", opts).unwrap();
        zip.write_all(
            br#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/></rootfiles>
</container>"#,
        )
        .unwrap();

        let cover_meta = if cover_png.is_some() {
            r#"<meta name="cover" content="cov"/>"#
        } else {
            ""
        };
        let cover_item = if cover_png.is_some() {
            r#"<item id="cov" href="images/cover.png" media-type="image/png"/>"#
        } else {
            ""
        };
        zip.start_file("OEBPS/content.opf", opts).unwrap();
        zip.write_all(
            format!(
                r#"<?xml version="1.0"?>
<package xmlns="http://www.idpf.org/2007/opf" version="2.0">
  <metadata>{cover_meta}</metadata>
  <manifest>
    <item id="ch1" href="ch1.xhtml" media-type="application/xhtml+xml"/>
    {cover_item}
  </manifest>
  <spine><itemref idref="ch1"/></spine>
</package>"#
            )
            .as_bytes(),
        )
        .unwrap();

        zip.start_file("OEBPS/ch1.xhtml", opts).unwrap();
        zip.write_all(b"<html><body><p>Hello</p></body></html>")
            .unwrap();

        if let Some(bytes) = cover_png {
            zip.start_file("OEBPS/images/cover.png", opts).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn cover_cache_extracts_resizes_and_caches() {
        let tmp = std::env::temp_dir().join("easydu_cover_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let cache_dir = tmp.join("covers");
        let epub_with = tmp.join("with_cover.epub");
        let epub_without = tmp.join("no_cover.epub");

        let png = make_solid_png(100, 150, 128);
        write_epub_with_cover(&epub_with, Some(&png));
        write_epub_with_cover(&epub_without, None);

        let b1 = BookEntry {
            path: epub_with.clone(),
            key: "with_cover".to_string(),
            title: "With Cover".to_string(),
            author: String::new(),
        };
        let b2 = BookEntry {
            path: epub_without.clone(),
            key: "no_cover".to_string(),
            title: "No Cover".to_string(),
            author: String::new(),
        };

        let mut cache = CoverCache::new(Some(cache_dir.clone()));
        let pixels = cache.get_or_load(&b1).expect("should decode cover");
        assert_eq!(pixels.len(), COVER_LEN);
        assert!(pixels.iter().all(|&p| (120..=136).contains(&p)));
        assert!(cache_dir
            .join(format!("{}.y8", hash_key(&cache_key(&b1))))
            .exists());

        assert!(cache.get_or_load(&b2).is_none());
        assert!(cache_dir
            .join(format!("{}.none", hash_key(&cache_key(&b2))))
            .exists());

        // Reload from disk cache in a fresh cache instance.
        let mut cache2 = CoverCache::new(Some(cache_dir.clone()));
        assert_eq!(cache2.get_or_load(&b1).map(|p| p.len()), Some(COVER_LEN));

        // Replacing the EPUB (different cover) invalidates via
        // size/mtime fingerprint: new pixels, not the stale gray.
        std::thread::sleep(std::time::Duration::from_millis(10));
        let dark = make_solid_png(120, 180, 30);
        write_epub_with_cover(&epub_with, Some(&dark));
        let mut cache3 = CoverCache::new(Some(cache_dir.clone()));
        let pixels = cache3.get_or_load(&b1).expect("new cover");
        assert!(pixels.iter().all(|&p| p < 60), "replaced cover must win");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn negative_cache_only_when_no_cover_confirmed() {
        let tmp = std::env::temp_dir().join("easydu_cover_neg_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        let cache_dir = tmp.join("covers");

        // Unopenable file: no .none marker (absence unconfirmed).
        let broken = tmp.join("broken.epub");
        fs::write(&broken, b"not a zip").unwrap();
        let b = BookEntry {
            path: broken,
            key: "broken".to_string(),
            title: String::new(),
            author: String::new(),
        };
        let mut cache = CoverCache::new(Some(cache_dir.clone()));
        assert!(cache.get_or_load(&b).is_none());
        assert!(!cache_dir
            .join(format!("{}.none", hash_key(&cache_key(&b))))
            .exists());

        // discovery.jpg is not a cover: confirmed NoCover -> marker.
        let disc = tmp.join("disc.epub");
        {
            let file = fs::File::create(&disc).unwrap();
            let mut zip = ZipWriter::new(file);
            let opts = SimpleFileOptions::default();
            zip.start_file("META-INF/container.xml", opts).unwrap();
            zip.write_all(br#"<?xml version="1.0"?><container><rootfiles><rootfile full-path="content.opf"/></rootfiles></container>"#).unwrap();
            zip.start_file("content.opf", opts).unwrap();
            zip.write_all(br#"<?xml version="1.0"?><package><metadata/><manifest><item id="d" href="discovery.jpg" media-type="image/jpeg"/></manifest><spine/></package>"#).unwrap();
            zip.start_file("discovery.jpg", opts).unwrap();
            zip.write_all(&make_solid_png(10, 10, 200)).unwrap();
            zip.finish().unwrap();
        }
        let b2 = BookEntry {
            path: disc,
            key: "disc".to_string(),
            title: String::new(),
            author: String::new(),
        };
        assert!(cache.get_or_load(&b2).is_none());
        assert!(cache_dir
            .join(format!("{}.none", hash_key(&cache_key(&b2))))
            .exists());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn oversized_cover_falls_back_to_none() {
        // Width beyond the decode limit must be rejected, not decoded.
        let png = make_solid_png(MAX_COVER_DIM + 1, 10, 128);
        assert!(decode_and_resize_gray(&png).is_none());
        let png = make_solid_png(10, MAX_COVER_DIM + 1, 128);
        assert!(decode_and_resize_gray(&png).is_none());
        // Within limits still decodes.
        let png = make_solid_png(100, 150, 128);
        assert_eq!(decode_and_resize_gray(&png).map(|v| v.len()), Some(COVER_LEN));
    }

    #[test]
    fn mem_cache_is_lru_capped() {
        let mut cache = CoverCache::new(None);
        let book = |i: usize| BookEntry {
            path: PathBuf::from(format!("/nonexistent/book{i}.epub")),
            key: format!("book{i}"),
            title: String::new(),
            author: String::new(),
        };
        for i in 0..MAX_MEM_COVERS {
            assert!(cache.get_or_load(&book(i)).is_none());
        }
        assert_eq!(cache.mem.len(), MAX_MEM_COVERS);
        // Touch book0 so book1 becomes least recently used.
        assert!(cache.get_or_load(&book(0)).is_none());
        assert!(cache.get_or_load(&book(MAX_MEM_COVERS)).is_none());
        assert_eq!(cache.mem.len(), MAX_MEM_COVERS);
        assert!(cache.mem.contains_key("book0"), "recently used kept");
        assert!(!cache.mem.contains_key("book1"), "LRU evicted");
    }
}

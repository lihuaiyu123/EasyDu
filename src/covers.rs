use crate::epub::{extract_cover_bytes, BookEntry};
use image::imageops::FilterType;
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;

pub const COVER_W: usize = 344;
pub const COVER_H: usize = 516;
const COVER_LEN: usize = COVER_W * COVER_H;

fn hash_key(key: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in key.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn decode_and_resize_gray(raw: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(raw).ok()?;
    let resized = img.resize_to_fill(COVER_W as u32, COVER_H as u32, FilterType::Triangle);
    let gray = resized.to_luma8().into_raw();
    if gray.len() == COVER_LEN {
        Some(gray)
    } else {
        None
    }
}

pub struct CoverCache {
    dir: Option<PathBuf>,
    mem: HashMap<String, Option<Vec<u8>>>,
}

impl CoverCache {
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self {
            dir,
            mem: HashMap::new(),
        }
    }

    pub fn get_or_load(&mut self, book: &BookEntry) -> Option<&[u8]> {
        let key = &book.key;
        if !self.mem.contains_key(key) {
            let loaded = self.load_from_disk_or_epub(book);
            self.mem.insert(key.clone(), loaded);
        }
        self.mem.get(key).and_then(|opt| opt.as_deref())
    }

    fn load_from_disk_or_epub(&self, book: &BookEntry) -> Option<Vec<u8>> {
        let hash = hash_key(&book.key);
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

        let decoded = extract_cover_bytes(&book.path).and_then(|raw| decode_and_resize_gray(&raw));

        if let Some(ref dir) = self.dir {
            let _ = fs::create_dir_all(dir);
            if let Some(ref gray) = decoded {
                let target = dir.join(format!("{hash}.y8"));
                let tmp = dir.join(format!("{hash}.y8.tmp"));
                if fs::write(&tmp, gray).is_ok() {
                    let _ = fs::rename(&tmp, target);
                }
            } else {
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
        assert!(cache_dir.join(format!("{}.y8", hash_key("with_cover"))).exists());

        assert!(cache.get_or_load(&b2).is_none());
        assert!(cache_dir.join(format!("{}.none", hash_key("no_cover"))).exists());

        // Reload from disk cache even if epub is removed
        let _ = fs::remove_file(&epub_with);
        let mut cache2 = CoverCache::new(Some(cache_dir.clone()));
        assert_eq!(cache2.get_or_load(&b1).map(|p| p.len()), Some(COVER_LEN));

        let _ = fs::remove_dir_all(&tmp);
    }
}

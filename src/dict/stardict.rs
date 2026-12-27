use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::io::AsRawFd;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;

const ANCHOR_STEP: usize = 128;
/// Upper bound for one dictionary entry body; larger claims are corrupt.
const MAX_DICT_BODY_BYTES: u32 = 2 * 1024 * 1024;
/// Anchor offsets are u32; index files past 4 GiB are rejected
/// instead of silently truncating offsets.
const MAX_INDEX_BYTES: u64 = u32::MAX as u64;
/// `.ifo` is a small key=value header; cap the read.
const MAX_IFO_BYTES: u64 = 64 * 1024;

/// Append a suffix to the full base path. `Path::with_extension`
/// would eat a dotted stem (`my.dict.v2` -> `my.dict.idx`), so
/// dictionary siblings are built by appending instead.
fn sibling_with_suffix(base: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = base.as_os_str().to_owned();
    os.push(suffix);
    PathBuf::from(os)
}

/// Rank a case-insensitive match: exact bytes first, then the
/// same upper/lower pattern, then any other case variant.
fn case_match_rank(word: &[u8], query: &[u8]) -> u8 {
    if word == query {
        return 0;
    }
    if word.len() == query.len()
        && word
            .iter()
            .zip(query.iter())
            .all(|(w, q)| w.is_ascii_uppercase() == q.is_ascii_uppercase())
    {
        return 1;
    }
    2
}

struct MmapBytes {
    ptr: *mut libc::c_void,
    len: usize,
}

impl MmapBytes {
    fn open_readonly(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let len_u64 = file
            .metadata()
            .map_err(|e| format!("stat {}: {e}", path.display()))?
            .len();
        if len_u64 > MAX_INDEX_BYTES {
            return Err(format!(
                "index file {} is {len_u64} bytes, over the u32 anchor limit",
                path.display()
            ));
        }
        let len = len_u64 as usize;
        if len == 0 {
            return Err(format!("empty file: {}", path.display()));
        }
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_PRIVATE,
                file.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(format!(
                "mmap {} failed: {}",
                path.display(),
                std::io::Error::last_os_error()
            ));
        }
        Ok(Self { ptr, len })
    }

    #[inline]
    fn as_slice(&self) -> &[u8] {
        unsafe { slice::from_raw_parts(self.ptr as *const u8, self.len) }
    }
}

impl Drop for MmapBytes {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.ptr != libc::MAP_FAILED && self.len > 0 {
            unsafe {
                libc::munmap(self.ptr, self.len);
            }
        }
    }
}

/// StarDict ordering: ASCII case-insensitive comparison, tie-broken by raw byte order.
#[inline]
pub fn stardict_cmp(a: &[u8], b: &[u8]) -> Ordering {
    let min_len = a.len().min(b.len());
    for i in 0..min_len {
        let ca = a[i].to_ascii_lowercase();
        let cb = b[i].to_ascii_lowercase();
        if ca != cb {
            return ca.cmp(&cb);
        }
    }
    match a.len().cmp(&b.len()) {
        Ordering::Equal => a.cmp(b),
        other => other,
    }
}

#[inline]
fn stardict_casecmp(a: &[u8], b: &[u8]) -> Ordering {
    let min_len = a.len().min(b.len());
    for i in 0..min_len {
        let ca = a[i].to_ascii_lowercase();
        let cb = b[i].to_ascii_lowercase();
        if ca != cb {
            return ca.cmp(&cb);
        }
    }
    a.len().cmp(&b.len())
}

#[inline]
fn read_u32_be(bytes: &[u8], pos: usize) -> u32 {
    u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
}

#[derive(Debug, Clone)]
pub struct RawEntry {
    pub word: String,
    pub body: String,
}

pub struct StarDictInfo {
    pub name: String,
    pub base_path: PathBuf,
    pub same_type_seq: String,
    pub has_syn: bool,
}

pub struct StarDict {
    pub name: String,
    #[allow(dead_code)]
    pub same_type_seq: String,
    idx_path: PathBuf,
    dict_path: PathBuf,
    syn_path: Option<PathBuf>,
    idx_mmap: Option<MmapBytes>,
    idx_anchors: Vec<u32>,
    syn_mmap: Option<MmapBytes>,
    syn_anchors: Vec<u32>,
}

impl StarDict {
    pub fn lazy(info: StarDictInfo) -> Self {
        let idx_path = sibling_with_suffix(&info.base_path, ".idx");
        let dict_path = sibling_with_suffix(&info.base_path, ".dict");
        let syn_path = if info.has_syn {
            Some(sibling_with_suffix(&info.base_path, ".syn"))
        } else {
            None
        };
        Self {
            name: info.name,
            same_type_seq: info.same_type_seq,
            idx_path,
            dict_path,
            syn_path,
            idx_mmap: None,
            idx_anchors: Vec::new(),
            syn_mmap: None,
            syn_anchors: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn open_eager(info: StarDictInfo) -> Result<Self, String> {
        let mut dict = Self::lazy(info);
        dict.ensure_idx_loaded()?;
        let _ = dict.ensure_syn_loaded();
        Ok(dict)
    }

    fn ensure_idx_loaded(&mut self) -> Result<(), String> {
        if self.idx_mmap.is_some() {
            return Ok(());
        }
        let mmap = MmapBytes::open_readonly(&self.idx_path)?;
        let data = mmap.as_slice();
        let mut anchors = Vec::with_capacity(data.len() / 2048 + 1);
        let mut pos = 0usize;
        let mut idx = 0usize;
        while pos < data.len() {
            let Some(rel) = data[pos..].iter().position(|&b| b == 0) else {
                break;
            };
            let Some(next) = pos.checked_add(rel).and_then(|z| z.checked_add(9)) else {
                break;
            };
            if next > data.len() {
                break;
            }
            if idx % ANCHOR_STEP == 0 {
                anchors.push(pos as u32);
            }
            pos = next;
            idx += 1;
        }
        eprintln!(
            "[easydu-dict] indexed {} ({} entries, {} anchors)",
            self.name,
            idx,
            anchors.len()
        );
        self.idx_mmap = Some(mmap);
        self.idx_anchors = anchors;
        Ok(())
    }

    fn ensure_syn_loaded(&mut self) -> Result<(), String> {
        if self.syn_mmap.is_some() {
            return Ok(());
        }
        let Some(ref path) = self.syn_path else {
            return Ok(());
        };
        let mmap = MmapBytes::open_readonly(path)?;
        let data = mmap.as_slice();
        let mut anchors = Vec::with_capacity(data.len() / 2048 + 1);
        let mut pos = 0usize;
        let mut idx = 0usize;
        while pos < data.len() {
            let Some(rel) = data[pos..].iter().position(|&b| b == 0) else {
                break;
            };
            let Some(next) = pos.checked_add(rel).and_then(|z| z.checked_add(5)) else {
                break;
            };
            if next > data.len() {
                break;
            }
            if idx % ANCHOR_STEP == 0 {
                anchors.push(pos as u32);
            }
            pos = next;
            idx += 1;
        }
        eprintln!(
            "[easydu-dict] indexed syn {} ({} entries, {} anchors)",
            self.name,
            idx,
            anchors.len()
        );
        self.syn_mmap = Some(mmap);
        self.syn_anchors = anchors;
        Ok(())
    }

    fn read_idx_entry_at(data: &[u8], pos: usize) -> Option<(&[u8], u32, u32, usize)> {
        if pos >= data.len() {
            return None;
        }
        let rel = data[pos..].iter().position(|&b| b == 0)?;
        let z = pos.checked_add(rel)?;
        let end = z.checked_add(9)?;
        if end > data.len() {
            return None;
        }
        let word = &data[pos..z];
        let offset = read_u32_be(data, z + 1);
        let size = read_u32_be(data, z + 5);
        Some((word, offset, size, end))
    }

    fn read_syn_entry_at(data: &[u8], pos: usize) -> Option<(&[u8], u32, usize)> {
        if pos >= data.len() {
            return None;
        }
        let rel = data[pos..].iter().position(|&b| b == 0)?;
        let z = pos.checked_add(rel)?;
        let end = z.checked_add(5)?;
        if end > data.len() {
            return None;
        }
        let word = &data[pos..z];
        let idx_num = read_u32_be(data, z + 1);
        Some((word, idx_num, end))
    }

    fn read_dict_body(&self, offset: u32, size: u32) -> Result<String, String> {
        if size > MAX_DICT_BODY_BYTES {
            return Err(format!(
                "dict entry size {size} exceeds limit {MAX_DICT_BODY_BYTES}"
            ));
        }
        let mut file =
            File::open(&self.dict_path).map_err(|e| format!("open dict {}: {e}", self.dict_path.display()))?;
        let file_len = file
            .metadata()
            .map_err(|e| format!("stat dict {}: {e}", self.dict_path.display()))?
            .len();
        let end = (offset as u64)
            .checked_add(size as u64)
            .ok_or_else(|| "dict entry offset+size overflow".to_string())?;
        if end > file_len {
            return Err(format!(
                "dict entry [{offset}, {end}) out of bounds for file length {file_len}"
            ));
        }
        file.seek(SeekFrom::Start(offset as u64))
            .map_err(|e| format!("seek dict: {e}"))?;
        let mut buf = vec![0u8; size as usize];
        file.read_exact(&mut buf)
            .map_err(|e| format!("read dict: {e}"))?;
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    fn entry_by_index(&self, target_idx: usize) -> Option<RawEntry> {
        let mmap = self.idx_mmap.as_ref()?;
        let data = mmap.as_slice();
        let anchor_idx = target_idx / ANCHOR_STEP;
        let &start_pos = self.idx_anchors.get(anchor_idx)?;
        let mut pos = start_pos as usize;
        let skip = target_idx % ANCHOR_STEP;
        for _ in 0..skip {
            let (_, _, _, next) = Self::read_idx_entry_at(data, pos)?;
            pos = next;
        }
        let (word, offset, size, _) = Self::read_idx_entry_at(data, pos)?;
        let body = self.read_dict_body(offset, size).ok()?;
        Some(RawEntry {
            word: String::from_utf8_lossy(word).into_owned(),
            body,
        })
    }

    pub fn lookup_exact_ci(&mut self, query: &str) -> Option<RawEntry> {
        if self.ensure_idx_loaded().is_err() {
            return None;
        }
        let mmap = self.idx_mmap.as_ref()?;
        let data = mmap.as_slice();
        if self.idx_anchors.is_empty() {
            return None;
        }
        let q = query.as_bytes();

        // Binary search on anchors using ASCII case-insensitive order
        let mut lo = 0usize;
        let mut hi = self.idx_anchors.len();
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            let pos = self.idx_anchors[mid] as usize;
            if let Some((word, _, _, _)) = Self::read_idx_entry_at(data, pos) {
                match stardict_cmp(word, q) {
                    Ordering::Less | Ordering::Equal => lo = mid,
                    Ordering::Greater => hi = mid,
                }
            } else {
                hi = mid;
            }
        }

        // Collect the whole case-insensitive equal segment, then
        // prefer exact bytes, then same case pattern, then first:
        // `Polish` must not return the `polish` entry (and vice
        // versa), `US` must not return `us`.
        let scan_start_anchor = lo.saturating_sub(1);
        let mut pos = self.idx_anchors[scan_start_anchor] as usize;
        let mut best: Option<(u8, Vec<u8>, u32, u32)> = None;
        let mut scanned_less = 0usize;
        for _ in 0..(ANCHOR_STEP * 3 + 10_000) {
            let Some((word, offset, size, next)) = Self::read_idx_entry_at(data, pos) else {
                break;
            };
            match stardict_casecmp(word, q) {
                Ordering::Equal => {
                    let rank = case_match_rank(word, q);
                    if best.as_ref().map(|(r, _, _, _)| rank < *r).unwrap_or(true) {
                        best = Some((rank, word.to_vec(), offset, size));
                        if rank == 0 {
                            break;
                        }
                    }
                }
                Ordering::Greater => break,
                Ordering::Less => {
                    scanned_less += 1;
                    if scanned_less > ANCHOR_STEP * 3 + 4 {
                        break;
                    }
                }
            }
            pos = next;
        }
        let (_, word, offset, size) = best?;
        let body = self.read_dict_body(offset, size).ok()?;
        Some(RawEntry {
            word: String::from_utf8_lossy(&word).into_owned(),
            body,
        })
    }

    pub fn lookup_syn(&mut self, query: &str) -> Option<RawEntry> {
        if self.syn_path.is_none() {
            return None;
        }
        if self.ensure_idx_loaded().is_err() || self.ensure_syn_loaded().is_err() {
            return None;
        }
        let syn_mmap = self.syn_mmap.as_ref()?;
        let data = syn_mmap.as_slice();
        if self.syn_anchors.is_empty() {
            return None;
        }
        let q = query.as_bytes();
        let mut lo = 0usize;
        let mut hi = self.syn_anchors.len();
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            let pos = self.syn_anchors[mid] as usize;
            if let Some((word, _, _)) = Self::read_syn_entry_at(data, pos) {
                match stardict_cmp(word, q) {
                    Ordering::Less | Ordering::Equal => lo = mid,
                    Ordering::Greater => hi = mid,
                }
            } else {
                hi = mid;
            }
        }
        let mut pos = self.syn_anchors[lo.saturating_sub(1)] as usize;
        let mut best: Option<(u8, u32)> = None;
        let mut scanned_less = 0usize;
        for _ in 0..(ANCHOR_STEP * 3 + 10_000) {
            let Some((word, idx_num, next)) = Self::read_syn_entry_at(data, pos) else {
                break;
            };
            match stardict_casecmp(word, q) {
                Ordering::Equal => {
                    let rank = case_match_rank(word, q);
                    if best.map(|(r, _)| rank < r).unwrap_or(true) {
                        best = Some((rank, idx_num));
                        if rank == 0 {
                            break;
                        }
                    }
                }
                Ordering::Greater => break,
                Ordering::Less => {
                    scanned_less += 1;
                    if scanned_less > ANCHOR_STEP * 3 + 4 {
                        break;
                    }
                }
            }
            pos = next;
        }
        best.and_then(|(_, idx_num)| self.entry_by_index(idx_num as usize))
    }
}

pub fn discover_stardicts(roots: &[&str]) -> Vec<StarDictInfo> {
    let mut found = Vec::new();
    for root in roots {
        let dir = Path::new(root);
        if !dir.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let sub = entry.path();
            if !sub.is_dir() {
                continue;
            }
            if let Some(name) = sub.file_name().and_then(|n| n.to_str()) {
                if name.starts_with('.') {
                    continue;
                }
            }
            if let Some(info) = inspect_dict_dir(&sub) {
                found.push(info);
            }
        }
    }
    found
}

fn read_ifo_capped(path: &Path) -> String {
    let Ok(file) = File::open(path) else {
        return String::new();
    };
    let mut buf = Vec::new();
    if file.take(MAX_IFO_BYTES + 1).read_to_end(&mut buf).is_err() {
        return String::new();
    }
    if buf.len() as u64 > MAX_IFO_BYTES {
        eprintln!(
            "[easydu-dict] {} exceeds {MAX_IFO_BYTES} bytes; parsing truncated header",
            path.display()
        );
        buf.truncate(MAX_IFO_BYTES as usize);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

fn inspect_dict_dir(dir: &Path) -> Option<StarDictInfo> {
    let entries = fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if fname.starts_with('.') {
            continue;
        }
        if !path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("ifo"))
            .unwrap_or(false)
        {
            continue;
        }
        // Strip only the ".ifo" suffix: dotted stems like
        // "my.dict.v2.ifo" keep their full base name.
        let base = dir.join(&fname[..fname.len() - 4]);
        if !sibling_with_suffix(&base, ".idx").is_file()
            || !sibling_with_suffix(&base, ".dict").is_file()
        {
            continue;
        }
        let ifo_text = read_ifo_capped(&path);
        let mut bookname = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Dictionary")
            .to_string();
        let mut seq = String::new();
        let mut idx_offset_bits = String::new();
        for line in ifo_text.lines() {
            if let Some(v) = line.strip_prefix("bookname=") {
                if !v.trim().is_empty() {
                    bookname = v.trim().to_string();
                }
            } else if let Some(v) = line.strip_prefix("sametypesequence=") {
                seq = v.trim().to_string();
            } else if let Some(v) = line.strip_prefix("idxoffsetbits=") {
                idx_offset_bits = v.trim().to_string();
            }
        }
        if !idx_offset_bits.is_empty() && idx_offset_bits != "32" {
            eprintln!(
                "[easydu-dict] skipping {} (unsupported idxoffsetbits={idx_offset_bits})",
                path.display()
            );
            continue;
        }
        let has_syn = sibling_with_suffix(&base, ".syn").is_file();
        return Some(StarDictInfo {
            name: bookname,
            base_path: base,
            same_type_seq: seq,
            has_syn,
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dict_with_body(body: &[u8]) -> (StarDict, PathBuf) {
        let dir = std::env::temp_dir().join(format!("easydu_stardict_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let base = dir.join("testdict");
        fs::write(base.with_extension("dict"), body).unwrap();
        let dict = StarDict::lazy(StarDictInfo {
            name: "test".to_string(),
            base_path: base,
            same_type_seq: String::new(),
            has_syn: false,
        });
        (dict, dir)
    }

    fn write_dict_files(base: &Path, entries: &[(&str, &str)]) {
        let mut sorted: Vec<(&str, &str)> = entries.to_vec();
        sorted.sort_by(|a, b| stardict_cmp(a.0.as_bytes(), b.0.as_bytes()));
        let mut dict_buf = Vec::new();
        let mut idx_buf = Vec::new();
        for (word, body) in sorted {
            let off = dict_buf.len() as u32;
            dict_buf.extend_from_slice(body.as_bytes());
            idx_buf.extend_from_slice(word.as_bytes());
            idx_buf.push(0);
            idx_buf.extend_from_slice(&off.to_be_bytes());
            idx_buf.extend_from_slice(&(body.len() as u32).to_be_bytes());
        }
        fs::write(sibling_with_suffix(base, ".dict"), dict_buf).unwrap();
        fs::write(sibling_with_suffix(base, ".idx"), idx_buf).unwrap();
    }

    #[test]
    fn exact_case_wins_over_case_variants() {
        let dir = std::env::temp_dir().join(format!("easydu_stardict_case_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let base = dir.join("casedict");
        write_dict_files(
            &base,
            &[
                ("polish", "verb: shine"),
                ("Polish", "adj: from Poland"),
                ("POLISH", "upper"),
                ("us", "pronoun"),
                ("Us", "mixed"),
                ("US", "country"),
            ],
        );
        let mut dict = StarDict::open_eager(StarDictInfo {
            name: "case".to_string(),
            base_path: base,
            same_type_seq: String::new(),
            has_syn: false,
        })
        .unwrap();
        assert_eq!(dict.lookup_exact_ci("Polish").unwrap().body, "adj: from Poland");
        assert_eq!(dict.lookup_exact_ci("polish").unwrap().body, "verb: shine");
        assert_eq!(dict.lookup_exact_ci("POLISH").unwrap().body, "upper");
        assert_eq!(dict.lookup_exact_ci("US").unwrap().body, "country");
        assert_eq!(dict.lookup_exact_ci("us").unwrap().body, "pronoun");
        assert_eq!(dict.lookup_exact_ci("Us").unwrap().body, "mixed");
        // No exact/pattern match: first variant in index order.
        assert!(dict.lookup_exact_ci("pOlIsH").is_some());
        assert_eq!(case_match_rank(b"Polish", b"Polish"), 0);
        assert_eq!(case_match_rank(b"Polish", b"Xolish"), 1);
        assert_eq!(case_match_rank(b"polish", b"Polish"), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn dotted_base_name_discovery_and_ifo_cap() {
        let root = std::env::temp_dir().join(format!("easydu_stardict_dot_{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let dir = root.join("mydict");
        fs::create_dir_all(&dir).unwrap();
        let base = dir.join("my.dict.v2");
        write_dict_files(&base, &[("hello", "world")]);
        // bookname first, then padding past the cap: still parsed.
        let mut ifo = String::from("bookname=Dotted Dict\nsametypesequence=m\n");
        ifo.push_str(&"x".repeat((MAX_IFO_BYTES as usize) + 100));
        fs::write(sibling_with_suffix(&base, ".ifo"), ifo).unwrap();

        let found = discover_stardicts(&[root.to_str().unwrap()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].name, "Dotted Dict");
        assert_eq!(found[0].base_path, base);
        let mut dict = StarDict::open_eager(StarDictInfo {
            name: found[0].name.clone(),
            base_path: found[0].base_path.clone(),
            same_type_seq: String::new(),
            has_syn: false,
        })
        .unwrap();
        assert_eq!(dict.lookup_exact_ci("hello").unwrap().body, "world");
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn read_dict_body_bounds_checked() {
        let (dict, dir) = dict_with_body(b"hello world");
        assert_eq!(dict.read_dict_body(0, 5).unwrap(), "hello");
        assert_eq!(dict.read_dict_body(6, 5).unwrap(), "world");
        // Past EOF, partially past EOF, and oversize claims all error
        // instead of allocating / reading garbage.
        assert!(dict.read_dict_body(11, 1).is_err());
        assert!(dict.read_dict_body(8, 10).is_err());
        assert!(dict.read_dict_body(u32::MAX, 1).is_err());
        assert!(dict.read_dict_body(0, MAX_DICT_BODY_BYTES + 1).is_err());
        assert!(dict.read_dict_body(0, u32::MAX).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}

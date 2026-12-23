use std::cmp::Ordering;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::ptr;
use std::slice;

const ANCHOR_STEP: usize = 128;

struct MmapBytes {
    ptr: *mut libc::c_void,
    len: usize,
}

impl MmapBytes {
    fn open_readonly(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
        let len = file
            .metadata()
            .map_err(|e| format!("stat {}: {e}", path.display()))?
            .len() as usize;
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
        let idx_path = info.base_path.with_extension("idx");
        let dict_path = info.base_path.with_extension("dict");
        let syn_path = if info.has_syn {
            Some(info.base_path.with_extension("syn"))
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
            if idx % ANCHOR_STEP == 0 {
                anchors.push(pos as u32);
            }
            let Some(rel) = data[pos..].iter().position(|&b| b == 0) else {
                break;
            };
            let next = pos + rel + 9;
            if next > data.len() {
                break;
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
            if idx % ANCHOR_STEP == 0 {
                anchors.push(pos as u32);
            }
            let Some(rel) = data[pos..].iter().position(|&b| b == 0) else {
                break;
            };
            let next = pos + rel + 5;
            if next > data.len() {
                break;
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
        let z = pos + rel;
        if z + 9 > data.len() {
            return None;
        }
        let word = &data[pos..z];
        let offset = read_u32_be(data, z + 1);
        let size = read_u32_be(data, z + 5);
        Some((word, offset, size, z + 9))
    }

    fn read_syn_entry_at(data: &[u8], pos: usize) -> Option<(&[u8], u32, usize)> {
        if pos >= data.len() {
            return None;
        }
        let rel = data[pos..].iter().position(|&b| b == 0)?;
        let z = pos + rel;
        if z + 5 > data.len() {
            return None;
        }
        let word = &data[pos..z];
        let idx_num = read_u32_be(data, z + 1);
        Some((word, idx_num, z + 5))
    }

    fn read_dict_body(&self, offset: u32, size: u32) -> Result<String, String> {
        let mut file =
            File::open(&self.dict_path).map_err(|e| format!("open dict {}: {e}", self.dict_path.display()))?;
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

        // Scan from `lo.saturating_sub(1)` to handle case-only tie boundaries cleanly
        let scan_start_anchor = lo.saturating_sub(1);
        let mut pos = self.idx_anchors[scan_start_anchor] as usize;
        let scan_limit = ANCHOR_STEP * 3 + 4;
        for _ in 0..scan_limit {
            let Some((word, offset, size, next)) = Self::read_idx_entry_at(data, pos) else {
                break;
            };
            match stardict_casecmp(word, q) {
                Ordering::Equal => {
                    let body = self.read_dict_body(offset, size).ok()?;
                    return Some(RawEntry {
                        word: String::from_utf8_lossy(word).into_owned(),
                        body,
                    });
                }
                Ordering::Greater => break,
                Ordering::Less => {}
            }
            pos = next;
        }
        None
    }

    pub fn contains_ci(&mut self, query: &str) -> bool {
        if self.ensure_idx_loaded().is_err() {
            return false;
        }
        let Some(mmap) = self.idx_mmap.as_ref() else {
            return false;
        };
        let data = mmap.as_slice();
        if self.idx_anchors.is_empty() {
            return false;
        }
        let q = query.as_bytes();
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
        let mut pos = self.idx_anchors[lo.saturating_sub(1)] as usize;
        for _ in 0..(ANCHOR_STEP * 3 + 4) {
            let Some((word, _, _, next)) = Self::read_idx_entry_at(data, pos) else {
                break;
            };
            match stardict_casecmp(word, q) {
                Ordering::Equal => return true,
                Ordering::Greater => return false,
                Ordering::Less => {}
            }
            pos = next;
        }
        false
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
        for _ in 0..(ANCHOR_STEP * 3 + 4) {
            let Some((word, idx_num, next)) = Self::read_syn_entry_at(data, pos) else {
                break;
            };
            match stardict_casecmp(word, q) {
                Ordering::Equal => return self.entry_by_index(idx_num as usize),
                Ordering::Greater => break,
                Ordering::Less => {}
            }
            pos = next;
        }
        None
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
        let base = path.with_extension("");
        if !base.with_extension("idx").is_file() || !base.with_extension("dict").is_file() {
            continue;
        }
        let ifo_text = fs::read_to_string(&path).unwrap_or_default();
        let mut bookname = dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Dictionary")
            .to_string();
        let mut seq = String::new();
        for line in ifo_text.lines() {
            if let Some(v) = line.strip_prefix("bookname=") {
                if !v.trim().is_empty() {
                    bookname = v.trim().to_string();
                }
            } else if let Some(v) = line.strip_prefix("sametypesequence=") {
                seq = v.trim().to_string();
            }
        }
        let has_syn = base.with_extension("syn").is_file();
        return Some(StarDictInfo {
            name: bookname,
            base_path: base,
            same_type_seq: seq,
            has_syn,
        });
    }
    None
}

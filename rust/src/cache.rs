//! 把讀過的照片記下來，重開同一個資料夾不用重讀。檔案格式和 Python 版相同，兩版可以共用。
//! 原照片完全不碰；每張以「檔名＋大小＋修改時間」核對，有變動的才重讀。
use crate::img::B;
use crate::npy::{self, Npy};
use rayon::prelude::*;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Write;
use std::ops::{Deref, Range};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const VERSION: u64 = 1; // 預覽、天空或飛機的算法改了就加 1
const LIMIT: u64 = 4_000_000_000;
const MAGIC: &[u8; 8] = b"COMET1\0\0";

/// 一整塊資料裡的一段，不必複製。
#[derive(Clone)]
pub struct Bytes { buf: Arc<Vec<u8>>, at: Range<usize> }
impl Deref for Bytes { type Target = [u8]; fn deref(&self) -> &[u8] { &self.buf[self.at.clone()] } }
impl From<Vec<u8>> for Bytes { fn from(v: Vec<u8>) -> Bytes { Bytes { at: 0..v.len(), buf: Arc::new(v) } } }

pub type Stamp = (String, u64, i64);
pub type Kept = HashMap<String, Npy>;
pub struct File { src: (usize, usize), stamp: Vec<Stamp>, crc: Vec<u32>, pub photos: Vec<(Bytes, B)> }

pub fn text(s: &str) -> Vec<u8> {
    let raw: Vec<u8> = s.chars().flat_map(|c| (c as u32).to_le_bytes()).collect();
    npy::pack(&format!("<U{}", s.chars().count().max(1)), &[], &raw)
}

pub fn home() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default();
    Path::new(&base).join("彗星星軌").join("快取")
}

/// 資料夾路徑的標準寫法：絕對路徑、反斜線、小寫（和 Python 的 normcase(abspath()) 相同）。
pub fn norm(folder: &str) -> String {
    let p = std::path::absolute(folder).map(|p| p.to_string_lossy().to_string()).unwrap_or_else(|_| folder.into());
    let p = p.replace('/', "\\").to_lowercase();
    if p.len() > 3 { p.trim_end_matches('\\').to_string() } else { p }
}

fn all() -> HashMap<String, Vec<(PathBuf, u64, std::time::SystemTime)>> {
    let mut o: HashMap<String, Vec<_>> = HashMap::new();
    for e in std::fs::read_dir(home()).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().to_string();
        if let (true, Some(k), Ok(m)) = (n.ends_with(".photos") || n.ends_with(".npz"), n.get(..16), e.metadata()) {
            o.entry(k.into()).or_default().push((e.path(), m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH)));
        }
    }
    o
}
pub fn total() -> u64 { all().values().flatten().map(|v| v.1).sum() }
pub fn clear() { for v in all().values().flatten() { let _ = std::fs::remove_file(&v.0); } }

pub fn read(path: &str) -> Option<File> {
    let b = Arc::new(std::fs::read(path).ok()?);
    if b.get(..8)? != MAGIC { return None; }
    let n = u64::from_le_bytes(b.get(8..16)?.try_into().ok()?) as usize;
    let h: Value = serde_json::from_slice(b.get(16..16 + n)?).ok()?;
    if h["version"].as_u64()? != VERSION { return None; }
    let nums = |k: &str| -> Option<Vec<usize>> { h[k].as_array()?.iter().map(|v| v.as_u64().map(|v| v as usize)).collect() };
    let (src, low, len) = (nums("src")?, nums("low")?, nums("length")?);
    let stamp: Vec<Stamp> = h["stamp"].as_array()?.iter().map(|s| Some((s[0].as_str()?.into(), s[1].as_u64()?, s[2].as_i64()?))).collect::<Option<_>>()?;
    let one = low[0] * low[1] * 3;
    if b.len() != 16 + n + one * len.len() + len.iter().sum::<usize>() || stamp.len() != len.len() { return None; }
    let mut at = 16 + n + one * len.len();
    let photos = len.iter().enumerate().map(|(i, &k)| {
        let l = &b[16 + n + i * one..][..one];
        at += k;
        (Bytes { buf: b.clone(), at: at - k..at }, B { w: low[1], h: low[0], c: 3, d: l.to_vec() })
    }).collect();
    Some(File { src: (src[0], src[1]), stamp, crc: nums("crc")?.iter().map(|&v| v as u32).collect(), photos })
}

fn crc(low: &[u8], photo: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(low);
    h.update(photo);
    h.finalize()
}

#[cfg(windows)]
fn free(dir: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" { fn GetDiskFreeSpaceExW(d: *const u16, a: *mut u64, b: *mut u64, c: *mut u64) -> i32; }
    let w: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut n = 0;
    // SAFETY: 路徑以 0 結尾，只寫入 n
    unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut n, std::ptr::null_mut(), std::ptr::null_mut()) };
    n
}
#[cfg(not(windows))]
fn free(_: &Path) -> u64 { u64::MAX }

#[cfg(windows)]
fn mtime(m: &std::fs::Metadata) -> i64 { (std::os::windows::fs::MetadataExt::last_write_time(m) as i64 - 116_444_736_000_000_000) * 100 }
#[cfg(not(windows))]
fn mtime(m: &std::fs::Metadata) -> i64 { m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos() as i64) }

/// Python json.dumps 的寫法（非 ASCII 用 \uXXXX），兩版算出來的代號才會相同。
fn quote(s: &str) -> String {
    let mut o = String::from("\"");
    for u in s.encode_utf16() {
        match u {
            0x22 => o += "\\\"",
            0x5C => o += "\\\\",
            0x20..=0x7E => o.push(u as u8 as char),
            _ => o += &format!("\\u{u:04x}"),
        }
    }
    o + "\""
}

pub struct Cache { tag: String, stamp: Vec<Stamp>, mark: String }

impl Cache {
    pub fn new(folder: &str, files: &[String]) -> std::io::Result<Cache> {
        let stamp: Vec<Stamp> = files.iter().map(|f| {
            let m = std::fs::metadata(f)?;
            Ok((Path::new(f).file_name().unwrap_or_default().to_string_lossy().to_string(), m.len(), mtime(&m)))
        }).collect::<std::io::Result<_>>()?;
        let list: Vec<String> = stamp.iter().map(|s| format!("[{}, {}, {}]", quote(&s.0), s.1, s.2)).collect();
        let mark = format!("{:x}", md5::compute(format!("[{VERSION}, [{}]]", list.join(", "))));
        Ok(Cache { tag: format!("{:x}", md5::compute(norm(folder)))[..16].into(), stamp, mark })
    }
    fn path(&self) -> PathBuf { home().join(format!("{}.photos", self.tag)) }

    /// 每張的預覽與低解析亮度；有變動或壞掉的是 None。
    pub fn load(&self, src: (usize, usize)) -> Vec<Option<(Bytes, B)>> {
        let none = || self.stamp.iter().map(|_| None).collect();
        let Some(f) = read(&self.path().to_string_lossy()).filter(|f| f.src == src) else { return none() };
        if let Ok(h) = std::fs::File::options().write(true).open(self.path()) { let _ = h.set_modified(std::time::SystemTime::now()); }
        let at: HashMap<&Stamp, usize> = f.stamp.iter().enumerate().map(|(i, s)| (s, i)).collect();
        self.stamp.par_iter().map(|s| {
            let k = *at.get(s)?;
            let (p, l) = &f.photos[k];
            (crc(&l.d, p) == f.crc[k]).then(|| (p.clone(), l.clone()))
        }).collect()
    }

    /// 寫不進去就算了，不影響使用。
    pub fn save(&self, src: (usize, usize), photos: &[Bytes], low: &[B]) -> bool {
        let need = photos.iter().map(|b| b.len()).sum::<usize>() as u64 + low.iter().map(|l| l.d.len()).sum::<usize>() as u64;
        if std::fs::create_dir_all(home()).is_err() || need > LIMIT || free(&home()) < need + 5_000_000_000 { return false; }
        let crc: Vec<u32> = photos.par_iter().zip(low).map(|(p, l)| crc(&l.d, p)).collect();
        let h = json!({"version": VERSION, "src": [src.0, src.1], "stamp": self.stamp, "low": [low[0].h, low[0].w, 3],
                       "length": photos.iter().map(|b| b.len()).collect::<Vec<_>>(), "crc": crc}).to_string();
        let ok = self.replace(&self.path(), |f| {
            f.write_all(MAGIC)?;
            f.write_all(&(h.len() as u64).to_le_bytes())?;
            f.write_all(h.as_bytes())?;
            for l in low { f.write_all(&l.d)?; }
            for p in photos { f.write_all(p)?; }
            Ok(())
        });
        if ok { self.trim(); }
        ok
    }

    fn replace(&self, path: &Path, put: impl FnOnce(&mut dyn Write) -> std::io::Result<()>) -> bool {
        let tmp = PathBuf::from(format!("{}.{}.tmp", path.display(), std::process::id()));
        let r = (|| {
            std::fs::create_dir_all(home())?;
            let mut f = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(&tmp)?);
            put(&mut f)?;
            f.flush()?;
            drop(f);
            std::fs::rename(&tmp, path)
        })();
        if r.is_err() { let _ = std::fs::remove_file(&tmp); }
        r.is_ok()
    }

    /// 超過上限時，先刪最久沒用的資料夾；正在用的不刪。
    fn trim(&self) {
        let mut v: Vec<_> = all().into_iter().collect();
        v.sort_by_key(|(_, f)| f.iter().map(|x| x.2).max());
        let mut sum: u64 = v.iter().flat_map(|x| &x.1).map(|x| x.1).sum();
        for (k, f) in v {
            if sum <= LIMIT { break; }
            if k == self.tag { continue; }
            for x in f { let _ = std::fs::remove_file(&x.0); sum -= x.1; }
        }
    }

    // ---- 分析結果（場景、天空範圍、飛機線）：numpy 的 npz
    fn small(&self, key: &str) -> PathBuf { home().join(format!("{}-{}.npz", self.tag, &format!("{:x}", md5::compute(key))[..10])) }

    pub fn get(&self, key: &str) -> Option<Kept> {
        let o = unzip(&std::fs::read(self.small(key)).ok()?)?;
        (o.get("mark")?.text() == self.mark).then_some(o)
    }
    pub fn put(&self, key: &str, mut v: Vec<(&str, Vec<u8>)>) {
        v.insert(0, ("mark", text(&self.mark)));
        let z = zip(&v);
        self.replace(&self.small(key), |f| f.write_all(&z));
    }
}

fn zip(v: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let (mut o, mut dir) = (vec![], vec![]);
    for (n, d) in v {
        let n = format!("{n}.npy");
        let mut h = vec![];
        for x in [20u16, 0, 0, 0, 0x21] { h.extend(x.to_le_bytes()); }
        for x in [crc32fast::hash(d), d.len() as u32, d.len() as u32] { h.extend(x.to_le_bytes()); }
        h.extend((n.len() as u16).to_le_bytes());
        h.extend([0, 0]);
        let at = o.len() as u32;
        o.extend(b"PK\x03\x04");
        o.extend(&h);
        o.extend(n.as_bytes());
        o.extend(d);
        dir.extend(b"PK\x01\x02\x14\x00");
        dir.extend(&h);
        dir.extend([0; 10]);
        dir.extend(at.to_le_bytes());
        dir.extend(n.as_bytes());
    }
    let (at, n) = (o.len() as u32, (v.len() as u16).to_le_bytes());
    o.extend(&dir);
    o.extend(b"PK\x05\x06\0\0\0\0");
    o.extend(n);
    o.extend(n);
    o.extend((dir.len() as u32).to_le_bytes());
    o.extend(at.to_le_bytes());
    o.extend([0, 0]);
    o
}

fn unzip(b: &[u8]) -> Option<Kept> {
    let u16_ = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?) as usize);
    let u32_ = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?) as usize);
    let e = b.windows(4).rposition(|w| w == b"PK\x05\x06")?;
    let mut o = Kept::new();
    let mut p = u32_(e + 16)?;
    for _ in 0..u16_(e + 10)? {
        if b.get(p..p + 4)? != b"PK\x01\x02" || u16_(p + 10)? != 0 { return None; }
        let (n, nl, at) = (u32_(p + 20)?, u16_(p + 28)?, u32_(p + 42)?);
        let name = String::from_utf8_lossy(b.get(p + 46..p + 46 + nl)?).to_string();
        let d = at + 30 + u16_(at + 26)? + u16_(at + 28)?;
        let d = b.get(d..d + n)?;
        if crc32fast::hash(d) as usize != u32_(p + 16)? { return None; }
        o.insert(name.trim_end_matches(".npy").into(), npy::parse(d).ok()?);
        p += 46 + nl + u16_(p + 30)? + u16_(p + 32)?;
    }
    Some(o)
}

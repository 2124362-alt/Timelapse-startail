//! 讀照片、縮放、構圖。
use crate::img::*;
use crate::{jpeg, Res};
use std::path::Path;

pub const PREVIEW: usize = 4;

fn low(p: &str) -> String { p.to_lowercase() }
fn name(p: &str) -> String { Path::new(p).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default() }
fn broken(p: &str) -> String { format!("無法讀取 {}，檔案可能損壞或不完整。", name(p)) }

fn natural(s: &str) -> Vec<(bool, u128, String)> {
    let mut out: Vec<(bool, u128, String)> = vec![];
    let mut digits = false;
    let mut t = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() != digits {
            out.push((digits, t.parse().unwrap_or(0), t.to_lowercase()));
            t.clear();
            digits = !digits;
        }
        t.push(c);
    }
    out.push((digits, t.parse().unwrap_or(0), t.to_lowercase()));
    out.into_iter().map(|(d, n, s)| if d { (d, n, String::new()) } else { (d, 0, s) }).collect()
}

/// (照片, 略過的檔名)。有其他圖片時，只取張數最多的那組編號檔名。
pub fn list(folder: &str) -> Res<(Vec<String>, Vec<String>)> {
    let mut names = vec![];
    for e in std::fs::read_dir(folder).map_err(|e| format!("{folder}: {e}"))? {
        let n = e.map_err(|e| e.to_string())?.file_name().to_string_lossy().to_string();
        if [".jpg", ".jpeg", ".tif", ".tiff", ".png"].iter().any(|x| low(&n).ends_with(x)) { names.push(n); }
    }
    let mut g: Vec<(String, Vec<String>)> = vec![];
    for n in &names {
        let cut = n.rfind('.').unwrap();
        let mut key = String::new();
        for c in n[..cut].chars() {
            if !c.is_ascii_digit() { key.push(c) } else if !key.ends_with('\u{1}') { key.push('\u{1}') }
        }
        key += &low(&n[cut..]);
        match g.iter_mut().find(|v| v.0 == key) { Some(v) => v.1.push(n.clone()), None => g.push((key, vec![n.clone()])) }
    }
    let mut best: Vec<String> = vec![];
    for (_, v) in g { if v.len() > best.len() { best = v; } }
    if best.len() < 2 { best = names.clone(); }
    let skip = names.iter().filter(|n| !best.contains(n)).cloned().collect();
    best.sort_by_cached_key(|n| natural(n));
    Ok((best.iter().map(|n| Path::new(folder).join(n).to_string_lossy().to_string()).collect(), skip))
}

fn turn(a: B, o: u8) -> B {
    if o <= 1 || o > 8 { return a; }
    let (w, h) = (a.w, a.h);
    let (nw, nh) = if o >= 5 { (h, w) } else { (w, h) };
    let mut r = B::new(nw, nh, 3);
    for y in 0..nh {
        for x in 0..nw {
            let (sx, sy) = match o {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            r.d[(y * nw + x) * 3..][..3].copy_from_slice(&a.d[(sy * w + sx) * 3..][..3]);
        }
    }
    r
}

/// 開啟成 8 位元 RGB。min_w 有給時，JPEG 直接以縮小倍率解碼。
pub fn open(path: &str, min_w: Option<usize>) -> Res<B> {
    let b = std::fs::read(path).map_err(|_| broken(path))?;
    if let Some(h) = jpeg::head(&b) {
        let side = if h.orient >= 5 { h.h } else { h.w };
        let k = min_w.map_or(1, |m| side / m.max(1));
        let den = [8, 4, 2, 1].into_iter().find(|&s| k >= s).unwrap_or(1);
        if let Some(a) = jpeg::decode(&b, den, jpeg::Out::Rgb) { return Ok(turn(a, h.orient)); }
        let d = image::load_from_memory(&b).map_err(|_| broken(path))?.to_rgb8();
        return Ok(turn(B { w: d.width() as usize, h: d.height() as usize, c: 3, d: d.into_raw() }, h.orient));
    }
    let d = image::load_from_memory(&b).map_err(|_| broken(path))?;
    let (w, h) = (d.width() as usize, d.height() as usize);
    use image::DynamicImage::*;
    let px = match d {
        ImageLuma16(_) | ImageLumaA16(_) | ImageRgb16(_) | ImageRgba16(_) => d.to_rgb16().into_raw().iter().map(|v| (v >> 8) as u8).collect(),
        _ => d.to_rgb8().into_raw(),
    };
    Ok(B { w, h, c: 3, d: px })
}

pub fn size(path: &str) -> Res<(usize, usize)> {
    use std::io::Read;
    if low(path).ends_with(".jpg") || low(path).ends_with(".jpeg") {
        let mut n = 256 << 10;
        loop {
            let mut b = vec![];
            std::fs::File::open(path).and_then(|f| f.take(n).read_to_end(&mut b)).map_err(|_| broken(path))?;
            if let Some(h) = jpeg::head(&b) { return Ok(if h.orient >= 5 { (h.h, h.w) } else { (h.w, h.h) }); }
            if (b.len() as u64) < n { return Err(broken(path)); }
            n *= 8;
        }
    }
    image::image_dimensions(path).map(|(w, h)| (w as usize, h as usize)).map_err(|_| broken(path))
}

// ---------------------------------------------------------------- Pillow 的 Lanczos 縮放
fn coeffs(n: usize, a: f32, b: f32, out: usize) -> Vec<(usize, Vec<i32>)> {
    let scale = (b - a) as f64 / out as f64;
    let fs = scale.max(1.0);
    let sup = 3.0 * fs;
    let sinc = |x: f64| if x == 0.0 { 1.0 } else { (x * std::f64::consts::PI).sin() / (x * std::f64::consts::PI) };
    let f = |x: f64| if (-3.0..3.0).contains(&x) { sinc(x) * sinc(x / 3.0) } else { 0.0 };
    (0..out).map(|i| {
        let c = a as f64 + (i as f64 + 0.5) * scale;
        let lo = ((c - sup + 0.5) as i64).max(0);
        let hi = ((c + sup + 0.5) as i64).min(n as i64);
        let w: Vec<f64> = (lo..hi).map(|x| f((x as f64 - c + 0.5) / fs)).collect();
        let s: f64 = w.iter().sum();
        (lo as usize, w.iter().map(|v| { let v = v / s * (1 << 22) as f64; (if v < 0.0 { v - 0.5 } else { v + 0.5 }) as i32 }).collect())
    }).collect()
}

pub fn lanczos(a: &B, w: usize, h: usize, bx: [f32; 4]) -> B {
    let (cx, cy) = (coeffs(a.w, bx[0], bx[2], w), coeffs(a.h, bx[1], bx[3], h));
    let y0 = cy[0].0;
    let y1 = cy[h - 1].0 + cy[h - 1].1.len();
    // 橫向係數補成偶數個，一次算兩個像素
    let n = cx.iter().map(|c| c.1.len()).max().unwrap().next_multiple_of(2);
    let mut at = vec![];
    let mut co = vec![0i32; n * w];
    for (i, (x, k)) in cx.iter().enumerate() {
        let x2 = (*x).min(a.w.saturating_sub(n)); // 靠右邊時往左挪，前面補 0
        at.push(x2);
        for (j, &v) in k.iter().enumerate() { if x - x2 + j < n { co[i * n + x - x2 + j] = v; } }
    }
    let across = |a: &B, y0: usize, y1: usize| {
        let mut m = B::new(w, y1 - y0, 3);
        let mut pad = vec![0u8; a.w.max(n) * 3 + 32];
        for y in y0..y1 {
            pad[..a.w * 3].copy_from_slice(a.row(y));
            // SAFETY: 編譯目標含 AVX2；pad 尾端多留 32 位元組
            unsafe { wide(&pad, &at, &co, n, &mut m.d[(y - y0) * w * 3..][..w * 3]) };
        }
        m
    };
    let down = |m: &B, y0: usize| {
        let mut o = B::new(m.w, h, 3);
        for (y, (s, k)) in cy.iter().enumerate() {
            let rows: Vec<&[u8]> = (0..k.len()).map(|j| m.row(s - y0 + j)).collect();
            // SAFETY: 每列長度都是 m.w * 3
            unsafe { tall(&rows, k, &mut o.d[y * m.w * 3..][..m.w * 3]) };
        }
        o
    };
    // Pillow 會依尺寸決定順序，兩種只差捨入。這裡只重現本程式用到的情形：幾乎沒縮小又有裁切時先縮直向
    if y1 - y0 < a.h && (y1 - y0) * w > h * a.w && a.w * 10 < w * 11 { across(&down(a, 0), 0, h) } else { down(&across(a, y0, y1), y0) }
}

use std::arch::x86_64::*;

#[target_feature(enable = "avx2")]
unsafe fn wide(r: &[u8], at: &[usize], co: &[i32], n: usize, out: &mut [u8]) {
    // 每組 6 個位元組 → 兩個像素各 4 個 32 位元
    let sh = _mm256_setr_epi8(0, -1, -1, -1, 1, -1, -1, -1, 2, -1, -1, -1, -1, -1, -1, -1, 3, -1, -1, -1, 4, -1, -1, -1, 5, -1, -1, -1, -1, -1, -1, -1);
    let half = _mm_set1_epi32(1 << 21);
    for (i, o) in out.chunks_exact_mut(3).enumerate() {
        let mut p = r.as_ptr().add(at[i] * 3);
        let mut c = co.as_ptr().add(i * n);
        let mut s = _mm256_setzero_si256();
        for _ in 0..n / 2 {
            let v = _mm256_shuffle_epi8(_mm256_broadcastsi128_si256(_mm_loadl_epi64(p as *const __m128i)), sh);
            let k = _mm256_inserti128_si256(_mm256_castsi128_si256(_mm_set1_epi32(*c)), _mm_set1_epi32(*c.add(1)), 1);
            s = _mm256_add_epi32(s, _mm256_mullo_epi32(v, k));
            p = p.add(6);
            c = c.add(2);
        }
        let t = _mm_add_epi32(_mm_add_epi32(_mm256_castsi256_si128(s), _mm256_extracti128_si256(s, 1)), half);
        let t = _mm_srai_epi32(t, 22);
        let t = _mm_packus_epi16(_mm_packs_epi32(t, t), t);
        let q = _mm_cvtsi128_si32(t).to_le_bytes();
        o.copy_from_slice(&q[..3]);
    }
}

#[target_feature(enable = "avx2")]
unsafe fn tall(rows: &[&[u8]], k: &[i32], out: &mut [u8]) {
    let n = out.len();
    let half = _mm256_set1_epi32(1 << 21);
    let mut x = 0;
    while x + 16 <= n {
        let (mut a, mut b) = (half, half);
        for (r, &c) in rows.iter().zip(k) {
            let c = _mm256_set1_epi32(c);
            let v = _mm256_cvtepu8_epi16(_mm_loadu_si128(r.as_ptr().add(x) as *const __m128i));
            a = _mm256_add_epi32(a, _mm256_mullo_epi32(_mm256_cvtepu16_epi32(_mm256_castsi256_si128(v)), c));
            b = _mm256_add_epi32(b, _mm256_mullo_epi32(_mm256_cvtepu16_epi32(_mm256_extracti128_si256(v, 1)), c));
        }
        let v = _mm256_permute4x64_epi64(_mm256_packs_epi32(_mm256_srai_epi32(a, 22), _mm256_srai_epi32(b, 22)), 0xD8);
        _mm_storeu_si128(out.as_mut_ptr().add(x) as *mut __m128i, _mm_packus_epi16(_mm256_castsi256_si128(v), _mm256_extracti128_si256(v, 1)));
        x += 16;
    }
    for x in x..n {
        let s = rows.iter().zip(k).fold(1 << 21, |s, (r, &c)| s + r[x] as i32 * c);
        out[x] = (s >> 22).clamp(0, 255) as u8;
    }
}

// ---------------------------------------------------------------- 構圖
#[derive(Clone, Debug)]
pub struct Geometry {
    pub src: (usize, usize),
    pub gw: usize, pub gh: usize,
    pub cx: usize, pub cy: usize, pub cw: usize, pub ch: usize,
    pub bx: [f64; 4],
    pub z: f64,
    native: bool,
}

impl Geometry {
    pub fn new(src: (usize, usize), aspect: &str, crop: f64, cropx: f64) -> Geometry {
        let (w, h) = (src.0 as f64, src.1 as f64);
        let full = ((480.0 * h / w).round_ties_even() as usize).max(2);
        let fw = 480 * PREVIEW;
        let k = w / fw as f64;
        let even = |v: f64| (v / k / 2.0 + 0.5) as usize * 2;
        let (gw, gh, bw, bh, x0, y0, cx, cy, cw, ch);
        if aspect == "9:16" {
            (gw, gh) = (270, 480);
            (bw, bh) = (w.min(h * 9.0 / 16.0), h.min(w * 16.0 / 9.0));
            (x0, y0) = (cropx * (w - bw), crop * (h - bh));
            (cw, ch) = (even(bw), even(bh));
            (cx, cy) = (even(x0).min(fw - cw), even(y0).min((full * PREVIEW).saturating_sub(ch)));
        } else {
            gw = 480;
            gh = if aspect == "16:9" { full.min(270) } else { full };
            (bw, bh) = (w, h.min(w * gh as f64 / 480.0));
            (x0, y0) = (0.0, crop * (h - bh));
            (cx, cy, cw, ch) = (0, even(y0), fw, gh * PREVIEW);
        }
        Geometry { src, gw, gh, cx, cy, cw, ch, bx: [x0, y0, x0 + bw, y0 + bh], z: (gw * PREVIEW) as f64 / cw as f64,
                   native: (cw, ch) == (gw * PREVIEW, gh * PREVIEW) }
    }
    pub fn size(&self, s: usize) -> (usize, usize) { (self.gw * s, self.gh * s) }

    /// 從整張照片大小（除以 q）的影像或遮罩，切出這個畫面。
    pub fn cut<T: Px>(&self, a: &Img<T>, q: usize) -> Img<T> {
        let at = |v: usize| (v as f64 / q as f64 + 0.5) as usize;
        let r = a.cut(at(self.cx), at(self.cy).min(a.h - 1), at(self.cw), at(self.ch));
        if self.native { return r; }
        let (w, h) = (self.gw * PREVIEW / q, self.gh * PREVIEW / q);
        if w >= r.w { linear(&r, w, h) } else { area(&r, w, h) }
    }
    pub fn load(&self, path: &str, s: usize) -> Res<B> {
        let (w, h) = self.size(s);
        let b = self.bx;
        let need = if s >= 8 { None } else { Some((w as f64 * self.src.0 as f64 / (b[2] - b[0])).ceil() as usize) };
        let im = open(path, need)?;
        let k = im.w as f64 / self.src.0 as f64;
        Ok(lanczos(&im, w, h, [(b[0] * k) as f32, (b[1] * k) as f32, (b[2] * k).min(im.w as f64) as f32, (b[3] * k).min(im.h as f64) as f32]))
    }
}

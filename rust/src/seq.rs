//! 一組照片：開啟時的快速分析、場景、天空範圍、相機位移、飛機。
use crate::img::*;
use crate::movers::{self, Lanes};
use crate::photo::{self, Geometry, PREVIEW};
use crate::sky::{self, SkyMask};
use crate::cache::{Bytes, Cache};
use crate::{jpeg, npy, Ctl, Res};
use rayon::prelude::*;
use std::sync::atomic::AtomicUsize;

pub struct Sequence {
    pub folder: String,
    pub files: Vec<String>,
    pub skipped: Vec<String>,
    pub src: (usize, usize),
    pub full: Geometry,
    pub disk: Option<Cache>,
    pub reread: usize, // 這次真正重讀的張數（其餘來自快取）
    pub cache: Vec<Bytes>, // 每張的 1920 px 預覽（JPEG，紅藍對調存放，和 Python 版的快取檔相同）
    pub low: Vec<B>,
}

fn swap(mut a: B) -> B {
    a.d.chunks_exact_mut(3).for_each(|p| p.swap(0, 2));
    a
}

impl Sequence {
    pub fn open(folder: &str) -> Res<Sequence> {
        let (files, skipped) = photo::list(folder)?;
        if files.len() < 2 { return Err("這個資料夾裡沒有連號的 JPG、TIFF 或 PNG 照片。".into()); }
        let src = photo::size(&files[0])?;
        Ok(Sequence { full: Geometry::new(src, "orig", 0.5, 0.5), folder: folder.into(), disk: Cache::new(folder, &files).ok(), reread: files.len(), files, skipped, src, cache: vec![], low: vec![] })
    }

    pub fn name(&self, i: usize) -> String {
        std::path::Path::new(&self.files[i]).file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
    }

    pub fn analyze(&mut self, ctl: Ctl) -> Res<()> {
        let g = &self.full;
        let n = self.files.len();
        let mut have: Vec<Option<(Bytes, B)>> = self.disk.as_ref().map_or_else(|| (0..n).map(|_| None).collect(), |d| d.load(self.src));
        let todo: Vec<usize> = (0..n).filter(|&i| have[i].is_none()).collect();
        let done = AtomicUsize::new(0);
        let r: Vec<(usize, Vec<u8>, B)> = todo.par_iter().map(|&i| -> Res<(usize, Vec<u8>, B)> {
            let f = &self.files[i];
            ctl.check()?;
            if photo::size(f)? != self.src { return Err(format!("{} 的尺寸和第一張不同。", self.name(i))); }
            let a = g.load(f, PREVIEW)?;
            let l = median(&area(&a, g.gw, g.gh), 7);
            let o = (i, jpeg::encode(&swap(a), 93), area(&l, g.gw / 2, g.gh / 2));
            ctl.step(&done, todo.len())?;
            Ok(o)
        }).collect::<Res<_>>()?;
        for (i, b, l) in r { have[i] = Some((b.into(), l)); }
        (self.cache, self.low) = have.into_iter().flatten().unzip();
        self.reread = todo.len();
        if let (Some(d), false) = (&self.disk, todo.is_empty()) { d.save(self.src, &self.cache, &self.low); }
        Ok(())
    }

    /// 直接讀指定的快取檔（比對用）。
    pub fn from_cache(&mut self, path: &str) -> Res<()> {
        let r = crate::cache::read(path).ok_or("快取格式不對")?;
        if r.photos.len() != self.files.len() { return Err("快取張數不同".into()); }
        (self.cache, self.low) = r.photos.into_iter().unzip();
        self.disk = None;
        Ok(())
    }

    /// 第 i 張的預覽；half = 一半大小（播放用）。
    pub fn color(&self, i: usize, g: &Geometry, half: bool) -> Res<B> {
        let q = 1 + half as usize;
        Ok(g.cut(&swap(jpeg::decode(&self.cache[i], q, jpeg::Out::Rgb).ok_or("預覽解碼失敗")?), q))
    }
    pub fn gray(&self, i: usize, half: bool) -> Res<B> {
        let q = 1 + half as usize;
        Ok(self.full.cut(&jpeg::decode(&self.cache[i], q, jpeg::Out::Gray).ok_or("預覽解碼失敗")?, q))
    }

    fn saved(&self, key: &str) -> Option<crate::cache::Kept> { self.disk.as_ref()?.get(key) }

    /// 換了構圖就分成不同場景。少於 least 張的片段略過。
    pub fn scenes(&self, least: usize, ctl: Ctl) -> Res<Vec<(usize, usize)>> {
        let n = self.files.len();
        if let Some(v) = self.saved("scenes").and_then(|o| Some(o.get("scenes")?.f64s())) {
            return Ok(v.chunks_exact(2).map(|p| (p[0] as usize, p[1] as usize)).collect());
        }
        let grad = |y: &F| { let (a, b) = sobel(y, 1.0); a.zip(&b, |x, y| x.hypot(y)) };
        let rough: Vec<Vec<f32>> = self.low.par_iter().map(|l| {
            let y = lum(&l.map(|v| v as f32)).map(|v| (v + 6.0).ln());
            let e = area(&gauss(&grad(&gauss(&y, 1.2)).map(|v| v.min(0.8)), 1.5), 120, 80);
            let m = e.d.iter().sum::<f32>() / e.d.len() as f32;
            let s = e.d.iter().map(|v| (v - m).powi(2)).sum::<f32>().sqrt() + 1e-6;
            e.d.iter().map(|v| (v - m) / s).collect()
        }).collect();
        let outline = |i: usize| -> Res<F> {
            ctl.check()?;
            let e = grad(&gauss(&median(&self.gray(i, true)?, 5).map(|v| (v as f32 + 6.0).ln()), 1.0));
            let e = e.zip(&boxf(&e, 61), |a, b| a / (b + 0.03));
            Ok(e.zip(&boxf(&e, 61), |a, b| (a - b).clamp(0.0, 3.0)))
        };
        let same = |i: usize, j: usize| -> Res<bool> {
            let (a, b) = (outline(i)?, outline(j)?);
            let ff = Fft::new(a.w, a.h);
            let (p, q) = (ff.real(&a), ff.real(&b));
            let k = 1.0 / (a.w * a.h) as f32;
            let f: Vec<f64> = ff.run(p.iter().zip(&q).map(|(x, y)| x * y.conj() * k).collect(), true).iter().map(|c| c.re as f64).collect();
            let at = |y: i64, x: i64| f[y.rem_euclid(a.h as i64) as usize * a.w + x.rem_euclid(a.w as i64) as usize];
            let peak = |r: i64| (-r..=r).flat_map(|y| (-r..=r).map(move |x| (y, x))).map(|(y, x)| at(y, x)).fold(f64::MIN, f64::max);
            let mean = f.iter().sum::<f64>() / f.len() as f64;
            let std = (f.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / f.len() as f64).sqrt() + 1e-9;
            let m = middle(f.clone());
            Ok((peak(1) - m) / std > 12.0 || (peak(24) - m) / std > 12.0)
        };
        let cand: Vec<usize> = (1..n).filter(|&i| rough[i].iter().zip(&rough[i - 1]).map(|(a, b)| a * b).sum::<f32>() < 0.93).collect();
        let cuts: Vec<bool> = cand.par_iter().map(|&i| -> Res<bool> {
            for j in i..(i + 3).min(n) { if same(i - 1, j)? { return Ok(false); } }
            Ok(true)
        }).collect::<Res<_>>()?;
        let mut e = vec![0];
        e.extend(cand.iter().zip(&cuts).filter(|v| *v.1).map(|v| *v.0));
        e.push(n);
        let out: Vec<_> = e.windows(2).filter(|v| v[1] - v[0] >= least).map(|v| (v[0], v[1] - 1)).collect();
        let out = if out.is_empty() { vec![(0, n - 1)] } else { out };
        if let Some(d) = &self.disk {
            let v: Vec<i64> = out.iter().flat_map(|p| [p.0 as i64, p.1 as i64]).collect();
            d.put("scenes", vec![("scenes", npy::bytes(&[out.len(), 2], &v))]);
        }
        Ok(out)
    }

    /// (中位數影像, 天空, 是否看得到星星)
    pub fn find_sky(&self, first: usize, last: usize, ctl: Ctl) -> Res<(B, SkyMask, bool)> {
        let key = format!("sky|{first}|{last}");
        if let Some(o) = self.saved(&key) {
            if let (Some(m), Some(s), Some(t)) = (o.get("med"), o.get("sky"), o.get("stars")) {
                let (h, w) = (m.shape[0], m.shape[1]);
                return Ok((B { w, h, c: 3, d: m.data.clone() }, SkyMask::new(B { w, h, c: 1, d: s.data.clone() }), t.data[0] != 0));
            }
        }
        let n = last - first + 1;
        let total = n.min(21) + n.min(72) + n.min(36);
        let done = AtomicUsize::new(0);
        let ev = sky::evidence(&|i| { ctl.step(&done, total)?; self.color(i, &self.full, false) },
                               &|i| { ctl.step(&done, total)?; self.gray(i, true) }, first, last)?;
        let (m, stars) = sky::detect(&ev);
        if let Some(d) = &self.disk {
            let (h, w) = (m.sky.h, m.sky.w);
            d.put(&key, vec![("med", npy::bytes(&[h, w, 3], &ev.med.d)), ("sky", npy::pack("|b1", &[h, w], &m.sky.d)),
                             ("stars", npy::pack("|b1", &[], &[stars as u8]))]);
        }
        Ok((ev.med, m, stars))
    }

    pub fn camera_shift(&self, first: usize, last: usize, med: &B, mask: &SkyMask, ctl: Ctl) -> Res<Vec<(f64, f64)>> {
        let g = &self.full;
        let (w, h) = g.size(2);
        let d = area(&mask.sdf.cut(0, 0, w * 2, h * 2), w, h);
        let m = d.map(|v| (1.0 - v / 2.0 / 6.0).clamp(0.0, 1.0));
        let top = (0..h).find(|&y| m.row(y).iter().any(|&v| v > 0.0)).unwrap_or(0);
        let mut m = m.cut(0, top, w, h - top);
        let hann = |i: usize, n: usize| 0.5 * (1.0 - (2.0 * std::f64::consts::PI * i as f64 / (n - 1) as f64).cos());
        let win: Vec<f32> = (0..w).map(|x| ((hann(h / 2, h) * hann(x, w)).sqrt() as f32).powf(0.25)).collect();
        for r in m.d.chunks_exact_mut(w) { for (v, k) in r.iter_mut().zip(&win) { *v *= k; } }
        let feat = |a: &B| {
            let v = blur(&a.cut(0, top, w, h - top).map(|v| v as f32), 0.8).map(|v| (v + 6.0).ln());
            let (x, y) = sobel(&v, 1.0);
            x.zip(&y, |a, b| a.hypot(b)).zip(&m, |a, b| a * b)
        };
        let good = |mut n: usize| loop { let mut k = n; for p in [2, 3, 5] { while k % p == 0 { k /= p; } } if k == 1 { return n; } n += 1; };
        let ff = Fft::new(good(w), good(h - top));
        let rf = ff.real(&feat(&area(&lum8(&med.cut(0, 0, w * 2, h * 2), [0.114, 0.587, 0.299]), w, h)));
        (first..=last).into_par_iter().map(|i| -> Res<(f64, f64)> {
            ctl.check()?;
            let b = ff.real(&feat(&self.gray(i, true)?));
            let c = ff.run(rf.iter().zip(&b).map(|(x, y)| { let v = x * y.conj(); let n = v.norm(); if n > 1e-20 { v / n } else { C::default() } }).collect(), true);
            let (fw, fh) = (ff.w, ff.h);
            let shift = |x: usize, y: usize| c[(y + fh.div_ceil(2)) % fh * fw + (x + fw.div_ceil(2)) % fw].re;
            let mut p = (0, 0, f32::MIN);
            for (k, v) in c.iter().enumerate() {
                if v.re > p.2 { p = ((k % fw + fw / 2) % fw, (k / fw + fh / 2) % fh, v.re); }
            }
            let (mut sx, mut sy, mut s) = (0f64, 0f64, 0f64);
            for y in p.1.saturating_sub(2)..(p.1 + 3).min(fh) { for x in p.0.saturating_sub(2)..(p.0 + 3).min(fw) {
                let v = shift(x, y) as f64;
                sx += v * x as f64; sy += v * y as f64; s += v;
            } }
            s += f64::EPSILON;
            Ok(((fw as f64 / 2.0 - sx / s) * 4.0, (fh as f64 / 2.0 - sy / s) * 4.0))
        }).collect()
    }

    /// 建議的 (起點, 終點) 與中段位移的張數。
    pub fn stable_range(&self, first: usize, last: usize, med: &B, mask: &SkyMask, ctl: Ctl) -> Res<(usize, usize, usize)> {
        let ground = mask.sky.d.iter().filter(|&&v| v == 0).count() as f64 / mask.sky.d.len() as f64;
        if ground < 0.02 || last - first < 5 { return Ok((first, last, 0)); }
        let (key, tag) = (format!("stable|{first}|{last}"), mask.tag());
        if let Some(o) = self.saved(&key).filter(|o| o.get("mask").is_some_and(|m| m.text() == tag)) {
            if let Some(v) = o.get("range").map(|v| v.f64s()).filter(|v| v.len() == 3) { return Ok((v[0] as usize, v[1] as usize, v[2] as usize)); }
        }
        let s = self.camera_shift(first, last, med, mask, ctl)?;
        let (mx, my) = (middle(s.iter().map(|v| v.0).collect()), middle(s.iter().map(|v| v.1).collect()));
        let bad: Vec<bool> = s.iter().map(|v| (v.0 - mx).hypot(v.1 - my) > 4.0).collect();
        let n = bad.len();
        let rate = |v: &[bool]| v.iter().filter(|&&b| b).count() as f64 / v.len() as f64;
        let a = match bad[..n / 3].iter().rposition(|&b| b) { Some(k) if rate(&bad[..=k]) > 0.6 => k + 1, _ => 0 };
        let o = n - n / 3;
        let b = match bad[o..].iter().position(|&b| b) { Some(k) if rate(&bad[o + k..]) > 0.6 => o + k - 1, _ => n - 1 };
        let out = (first + a, first + b, bad[a..=b].iter().filter(|&&b| b).count());
        if let Some(d) = &self.disk {
            d.put(&key, vec![("mask", crate::cache::text(&tag)), ("range", npy::bytes(&[3], &[out.0 as i64, out.1 as i64, out.2 as i64]))]);
        }
        Ok(out)
    }

    pub fn find_planes(&self, first: usize, last: usize, mask: &SkyMask, ctl: Ctl) -> Res<Lanes> {
        let (key, tag) = (format!("planes|{first}|{last}"), mask.tag());
        if let Some(o) = self.saved(&key).filter(|o| o.get("mask").is_some_and(|m| m.text() == tag)) {
            if let Some(v) = o.get("rows").map(|v| v.f64s()) {
                let mut l = Lanes::new();
                for r in v.chunks_exact(6) { l.entry(r[0] as usize).or_default().push([r[1], r[2], r[3], r[4], r[5]]); }
                return Ok(l);
            }
        }
        let sky = erode(&mask.sky.map(|v| (v != 0) as u8), &disk(3));
        let mut out = vec![];
        let mut keep: Vec<(B, B)> = vec![]; // 上一批最後兩張
        for a in (first..=last).step_by(48) {
            let b = (a + 48).min(last + 1);
            (ctl.tell)(a - first, last - first + 1);
            ctl.check()?;
            let from = if keep.is_empty() { a } else { a + 1 };
            let new: Vec<(B, B)> = (from..(b + 1).min(last + 1)).into_par_iter().map(|i| Ok(movers::points(&self.gray(i, false)?))).collect::<Res<_>>()?;
            let base = from - keep.len();
            keep.extend(new);
            out.par_extend((a..b).into_par_iter().map(|i| {
                let k = i - base;
                movers::spots(k.checked_sub(1).map(|k| &keep[k].1), &keep[k].0, keep.get(k + 1).map(|v| &v.1), &sky)
            }));
            let n = b - 1 - base;
            keep.drain(..n.min(keep.len()));
        }
        let l = movers::finish(out, first).0;
        if let Some(d) = &self.disk {
            let rows = movers::rows(&l);
            d.put(&key, vec![("mask", crate::cache::text(&tag)), ("rows", npy::bytes(&[rows.len() / 6, 6], &rows))]);
        }
        Ok(l)
    }
}

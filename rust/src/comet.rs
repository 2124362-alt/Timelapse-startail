//! 彗星尾巴：每個位置取「目前為止最亮的星光」，舊星光逐張變淡。
use crate::img::*;
use crate::movers::Lanes;
use crate::photo::{self, lanczos, Geometry, PREVIEW};
use crate::seq::Sequence;
use crate::sky::SkyMask;
use crate::{Ctl, Res};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::sync::mpsc::sync_channel;
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Params {
    pub start: usize,
    pub end: usize,
    pub aspect: String,
    pub crop: f64,
    pub cropx: f64,
    pub margin: f64,
    pub tail: usize,
    pub infinite: bool,
    pub threshold: f32,
    pub strength: f32,
    pub intro: usize,
    pub deflicker: String,
    pub clean: bool,
    pub outro: String,
    pub outro_len: usize,
    pub hold: usize,
    pub glow: f32,      // 星點光暈的亮度，0 = 不用
    pub glow_size: f32, // 光暈大小，1 = 標準
}

impl Default for Params {
    fn default() -> Self {
        Params { start: 0, end: 0, aspect: "16:9".into(), crop: 0.5, cropx: 0.5, margin: 0.0, tail: 56, infinite: false, threshold: 5.0,
                 strength: 1.0, intro: 0, deflicker: "off".into(), clean: false, outro: "none".into(), outro_len: 0, hold: 0, glow: 0.0, glow_size: 1.0 }
    }
}

impl Params {
    pub fn begin(&self) -> usize { self.start + self.intro.min(self.end - self.start) }
    pub fn decay(&self) -> f32 { if self.infinite { 1.0 } else { 10f64.powf(-1.0 / self.tail.max(1) as f64) as f32 } }
    /// 結尾效果進行到哪裡：0 = 還沒開始，1 = 最後一張。
    pub fn closing(&self, i: usize) -> f64 {
        let n = self.outro_len.min(self.end - self.begin()) as f64;
        if self.outro == "none" || n <= 0.0 { 0.0 } else { ((i as f64 - self.end as f64 + n) / n).clamp(0.0, 1.0) }
    }
    pub fn power(&self, i: usize) -> f32 {
        if self.intro == 0 || self.strength == 1.0 { return self.strength; }
        (1.0 + (self.strength as f64 - 1.0) * ((i as f64 - self.begin() as f64 + 1.0) / 30.0).min(1.0)) as f32
    }
    /// 第 i 張的光暈亮度：跟著開頭漸漸出現；尾巴收回成星點時跟著消失。
    pub fn shine(&self, i: usize) -> f32 {
        if self.glow <= 0.0 || i < self.begin() { return 0.0; }
        let a = if self.intro > 0 { ((i - self.begin() + 1) as f32 / 30.0).min(1.0) } else { 1.0 };
        self.glow * a * if self.outro == "shrink" { 1.0 - self.closing(i) as f32 } else { 1.0 }
    }
    /// 結尾時，幾張前留下的星光還剩多少。u = closing()。
    pub fn fade(&self, u: f64) -> Vec<f32> {
        let rate = if self.outro == "shrink" {
            let rf = if self.infinite { ((self.end - self.begin()) as f64 / 3.0).max(1.0) } else { self.tail as f64 };
            (((1.0 - u).max(1e-4).powf(-1.5) - 1.0) / rf).min(6.0)
        } else { (1.0 - u).powi(2) / self.tail as f64 };
        (0..self.end - self.start + 2).map(|a| 10f32.powf(-(a as f32) * rate as f32)).collect()
    }
    /// 整段疊成一張照片時用的設定：從第一張一直累積到最後一張。
    pub fn stacked(&self) -> Params { Params { infinite: true, intro: 0, outro: "none".into(), outro_len: 0, hold: 0, ..self.clone() } }
    pub fn warmup(&self) -> usize { if self.infinite { 1 << 40 } else { 2 * self.tail } }
}

pub fn work_scale(src: (usize, usize), p: &Params) -> usize {
    if p.aspect == "9:16" {
        let g = Geometry::new(src, &p.aspect, p.crop, p.cropx);
        return if g.bx[3] - g.bx[1] >= 2000.0 { 8 } else { 4 };
    }
    if src.0 >= 3000 { 8 } else { 4 }
}

pub fn out_size(src: (usize, usize), p: &Params, size: usize) -> (usize, usize) {
    let even = |v: f64| v.round_ties_even() as usize * 2;
    if p.aspect == "9:16" { return (even(size as f64 * 9.0 / 32.0), size); }
    let g = Geometry::new(src, &p.aspect, p.crop, p.cropx);
    (size, even((g.gh * size) as f64 / g.gw as f64 / 2.0))
}

/// 用原照片的像素輸出時，從照片切出的範圍（x, y, 寬, 高），以及它比構圖低了多少。
fn full_box(src: (usize, usize), p: &Params) -> ([usize; 4], f64) {
    let b = Geometry::new(src, &p.aspect, p.crop, p.cropx).bx;
    let (x, w) = (b[0].round() as usize, (b[2] - b[0]).round() as usize);
    // 原始比例：格網除不盡的那一兩列也留著，尺寸才和原照片相同
    let (y, h) = if p.aspect == "orig" { (0, src.1) } else { (b[1].round() as usize, (b[3] - b[1]).round() as usize) };
    ([x, y, w.min(src.0 - x), h.min(src.1 - y)], y as f64 - b[1])
}

/// 存成照片的尺寸。
pub fn photo_size(src: (usize, usize), p: &Params, full: bool) -> (usize, usize) {
    if full { let b = full_box(src, p).0; (b[2], b[3]) } else { Geometry::new(src, &p.aspect, p.crop, p.cropx).size(work_scale(src, p)) }
}

/// 天空去閃：每張一片很平滑的亮度增益。
fn gain(q: &Sequence, p: &Params, g: &Geometry, mask: &SkyMask, ctl: Ctl) -> Res<Option<Vec<F>>> {
    if p.deflicker == "off" { return Ok(None); }
    let d = area(&g.cut(&mask.sdf, 1).map(|v| (v as f64 * g.z) as f32), g.gw, g.gh);
    let mut sky = d.map(|v| (v > 6.0 * PREVIEW as f32) as u8 as f32);
    if sky.d.iter().all(|&v| v == 0.0) { sky = d.map(|v| (v > 0.0) as u8 as f32); }
    let (tw, th) = ((g.gw - 2).div_ceil(4), (g.gh - 2).div_ceil(4));
    let small = |a: &F| area(a, tw, th);
    let s0 = small(&sky);
    let sky2 = area(&sky, g.gw / 2, g.gh / 2);
    let (n1, n2) = (blur(&s0, 2.2), blur(&s0, 11.25));
    let c: Vec<Vec<f32>> = (p.start..=p.end).into_par_iter().map(|i| -> Res<Vec<f32>> {
        ctl.check()?;
        let mut a = g.cut(&q.low[i], 8).map(|v| v as f32 / 255.0);
        for (v, &s) in a.d.chunks_exact_mut(3).zip(&sky2.d) { v.iter_mut().for_each(|x| *x *= s); }
        let a = small(&a);
        let (x, y) = (blur(&a, 2.2), blur(&a, 11.25));
        Ok((0..a.d.len()).map(|k| ((x.d[k] + 0.02 * y.d[k]) / (n1.d[k / 3] + 0.02 * n2.d[k / 3] + 1e-9)).max(1e-4).ln()).collect())
    }).collect::<Res<_>>()?;
    let n = c.len() as i64;
    let at = |i: i64| &c[i.clamp(0, n - 1) as usize];
    let len = tw * th * 3;
    let med: Vec<Vec<f32>> = (0..n).into_par_iter().map(|i| (0..len).map(|k| {
        let mut v: [f32; 9] = std::array::from_fn(|j| at(i + j as i64 - 4)[k]);
        *v.select_nth_unstable_by(4, |a, b| a.total_cmp(b)).1
    }).collect()).collect();
    let w: Vec<f64> = (-20..=20i32).map(|i| (-0.5 * (i as f64 / 5.0).powi(2)).exp()).collect();
    let s: f64 = w.iter().sum();
    Ok(Some((0..n).into_par_iter().map(|i| {
        let mut m = vec![0f64; len];
        for (j, k) in w.iter().enumerate() { for (v, &x) in m.iter_mut().zip(&med[(i + j as i64 - 20).clamp(0, n - 1) as usize]) { *v += x as f64 * (k / s); } }
        let mut o = F { w: tw, h: th, c: 3, d: m.iter().zip(&c[i as usize]).map(|(a, &b)| (*a as f32 - b).exp()).collect() };
        if p.deflicker != "all" {
            for x in 0..tw {
                let mut u = (2 + 4 * x) as f64 / g.gw as f64;
                if p.deflicker == "right" { u = 1.0 - u; }
                let u = ((u - 0.5) / 0.18).clamp(0.0, 1.0);
                let k = (1.0 - u * u * (3.0 - 2.0 * u)) as f32;
                for y in 0..th { for v in &mut o.d[(y * tw + x) * 3..][..3] { *v = 1.0 + (*v - 1.0) * k; } }
            }
        }
        o
    }).collect()))
}

type Stars = (Vec<u32>, Vec<[f32; 3]>);
pub struct Item { f: B, b: Option<F>, ex: Option<Vec<Stars>>, lane: Option<B>, light: Option<Vec<f32>> }

pub struct Comet {
    pub(crate) q: Arc<Sequence>,
    pub(crate) p: Params,
    planes: Option<Arc<Lanes>>,
    pub g: Geometry,
    pub(crate) s: usize,
    pub w: usize,
    pub h: usize,
    pub(crate) gains: Option<Vec<F>>,
    soft: F,
    pub(crate) m: F, // 天空權重（0–1），高 yb
    pub yb: usize,
    m8: F,
    n8: F,
    far: Vec<u32>,
    pub(crate) bands: Vec<(usize, usize)>,
    find: Option<Box<Comet>>, // 原始解析度：星光、底色都用這個 4K 的來找
    cut: ([usize; 4], f64),
}

/// 逐張累積的狀態。
#[derive(Clone)]
pub struct Trail { pub(crate) e: Vec<f32>, pub(crate) a: Vec<u16>, pub(crate) f: Vec<u8>, pub(crate) l: Vec<f32>, old: Option<(B, F)>, keep: Option<(usize, Option<(B, F)>)> }

impl Comet {
    pub fn new(q: &Arc<Sequence>, p: &Params, mask: &SkyMask, planes: Option<Arc<Lanes>>, s: usize, ctl: Ctl) -> Res<Self> {
        let g = Geometry::new(q.src, &p.aspect, p.crop, p.cropx);
        let (w, h) = g.size(s);
        let gains = gain(q, p, &g, mask, ctl)?;
        let mut d = g.cut(&mask.sdf, 1).map(|v| (v as f64 * g.z) as f32);
        let soft = area(&d, g.gw, g.gh).map(|v| { let t = (1.0 + v / 160.0).clamp(0.0, 1.0); t * t * (3.0 - 2.0 * t) });
        if s != PREVIEW { d = linear(&d, w, h).map(|v| v * (s as f32 / PREVIEW as f32)); }
        let k = s as f32 / 8.0;
        let mut m = d.map(|v| ((v - p.margin as f32 * k) / (6.0 * k)).clamp(0.0, 1.0));
        let last = (0..h).rev().find(|&y| m.row(y).iter().any(|&v| v > 0.0)).ok_or("天空範圍是空的，請塗出天空。")?;
        let mut m8 = F::new(g.gw, g.gh, 1);
        for y in 0..g.gh { for x in 0..g.gw { m8.d[y * g.gw + x] = (0..s).all(|j| m.d[(y * s + j) * w + x * s..][..s].iter().all(|&v| v >= 1.0)) as u8 as f32; } }
        let yb = ((last + 1).div_ceil(s) * s).clamp(s, h);
        m.d.truncate(yb * w);
        m.h = yb;
        let n = blur(&m8, 3.0);
        let bad = n.map(|v| (v < 0.02) as u8);
        if bad.d.iter().all(|&v| v != 0) { return Err("天空範圍太小，請多塗一點。".into()); }
        let far = distance(&bad).1;
        let nb = if s >= 8 { 16 } else { 4 };
        let step = yb.div_ceil(nb);
        let bands = (0..yb).step_by(step).map(|y| (y, (y + step).min(yb))).collect();
        Ok(Comet { q: q.clone(), p: p.clone(), planes, g, s, w, h, gains, soft, m, yb, n8: n.map(|v| v.max(0.02)), m8, far, bands, find: None, cut: Default::default() })
    }

    /// 直接用原照片的像素，不縮放。哪裡是星光由 4K 的畫面決定，抓到的星才會和預覽、影片一致。
    pub fn full(q: &Arc<Sequence>, p: &Params, mask: &SkyMask, planes: Option<Arc<Lanes>>, ctl: Ctl) -> Res<Self> {
        let c = Comet::new(q, p, mask, planes.clone(), work_scale(q.src, p), ctl)?;
        let cut = full_box(q.src, p);
        let ([_, _, w, h], oy) = cut;
        let d = c.g.cut(&mask.sdf, 1).map(|v| (v as f64 * c.g.z) as f32);
        let mut up = Up::shifted(&d, w, oy, false);
        let (mut m, mut r) = (F { w, h, c: 1, d: Vec::with_capacity(w * h) }, vec![]);
        for y in 0..h {
            up.row(y, &mut r);
            m.d.extend(r.iter().map(|v| ((v * 2.0 - p.margin as f32) / 6.0).clamp(0.0, 1.0)));
        }
        let yb = (0..h).rev().find(|&y| m.row(y).iter().any(|&v| v > 0.0)).ok_or("天空範圍是空的，請塗出天空。")? + 1;
        m.d.truncate(yb * w);
        m.h = yb;
        let step = yb.div_ceil(16);
        let bands = (0..yb).step_by(step).map(|y| (y, (y + step).min(yb))).collect();
        let none = || F::new(1, 1, 1);
        Ok(Comet { q: q.clone(), p: p.clone(), planes, g: c.g.clone(), s: c.s, w, h, gains: None, soft: none(), m, yb, n8: none(), m8: none(), far: vec![], bands,
                   find: Some(Box::new(c)), cut })
    }

    pub(crate) fn lane(&self, i: usize) -> Option<B> { self.lane_at(i, self.w, self.h) }

    /// 第 i 張裡飛機經過的範圍（只在天空內），可以指定較小的尺寸。
    pub(crate) fn lane_at(&self, i: usize, w: usize, h: usize) -> Option<B> {
        if !self.p.clean { return None; }
        let l = self.planes.as_ref()?.get(&i)?;
        let k = w as f64 / self.g.cw as f64;
        let mut m = B::new(w, h, 1);
        for pass in [false, true] {
            for v in l.iter().filter(|v| (v[4] < 0.0) == pass) {
                let c = |x: f64, o: usize| ((x - o as f64) * k * 8.0).round_ties_even() / 8.0;
                line(&mut m, c(v[0], self.g.cx), c(v[1], self.g.cy), c(v[2], self.g.cx), c(v[3], self.g.cy),
                     (2.0 * v[4].abs() * k).round_ties_even().max(1.0), if pass { 0 } else { 255 });
            }
        }
        let yb = self.yb * h / self.h;
        m.d[yb * w..].fill(0);
        let small = (h != self.h).then(|| area(&self.m, w, yb));
        for (v, &q) in m.d.iter_mut().zip(&small.as_ref().unwrap_or(&self.m).d) { *v = (*v).min((q * 255.0) as u8); }
        m.d.iter().any(|&v| v > 0).then_some(m)
    }
    fn next_lane(&self, i: usize) -> bool { self.p.clean && self.planes.as_ref().is_some_and(|p| p.contains_key(&(i + 1))) }

    /// (沒有星星的底色, 偵測星光用的底, 雲紋加的門檻)，都是小格網。
    pub(crate) fn background(&self, f: &B) -> (F, F, F) {
        let (gw, gh) = (self.g.gw, self.g.gh);
        let rows = gh.min(self.yb / self.s + 1);
        let s = f.w / gw; // 播放用的半尺寸畫面也適用
        let part = B { w: f.w, h: rows * s, c: 3, d: f.d[..rows * s * f.w * 3].to_vec() };
        let mut b = F::new(gw, gh, 3);
        if s >= 8 {
            let t = s / 2;
            let a = area(&part, f.w / 2, rows * t);
            let n = t * t;
            let mut v = vec![0u8; n];
            for y in 0..rows { for x in 0..gw { for c in 0..3 {
                for j in 0..n { v[j] = a.d[((y * t + j / t) * a.w + x * t + j % t) * 3 + c]; }
                v.sort_unstable();
                b.d[(y * gw + x) * 3 + c] = (v[n / 2 - 1] as f32 + v[n / 2] as f32) / 2.0;
            } } }
        } else {
            for (o, &v) in b.d.iter_mut().zip(&median(&area(&part, gw, rows), 5).d) { *o = v as f32; }
        }
        let near = median(&b, 3).zip(&open(&b, &square(5)), f32::max);
        let calm = median(&b, 5);
        let mut k = b.clone();
        for (v, &m) in k.d.chunks_exact_mut(3).zip(&self.m8.d) { v.iter_mut().for_each(|x| *x *= m); }
        let k = blur(&k, 3.0);
        for (o, &i) in b.d.chunks_exact_mut(3).zip(&self.far) { for c in 0..3 { o[c] = k.d[i as usize * 3 + c] / self.n8.d[i as usize]; } }
        let t = lum(&calm.zip(&b, |a, b| a - b)).zip(&self.m8, |v, m| v.abs() * m);
        let t = gauss(&t, 3.0).map(|v| (v * 1.6 - 1.2).max(0.0) * 3.0);
        let mut fl = b.clone();
        for (i, o) in fl.d.chunks_exact_mut(3).enumerate() { if self.m8.d[i] > 0.0 { for c in 0..3 { o[c] = o[c].max(near.d[i * 3 + c]); } } }
        (b, fl, t)
    }

    pub(crate) fn gain_map(&self, g: &F) -> F {
        let mut u = cubic(g, self.g.gw, self.g.gh);
        for (v, &k) in u.d.chunks_exact_mut(3).zip(&self.soft.d) { v.iter_mut().for_each(|x| *x = 1.0 + (*x - 1.0) * k); }
        u
    }

    pub fn load(&self, i: usize) -> Res<Item> {
        if let Some(c) = &self.find { return self.load_full(c, i); }
        Ok(self.detect(i, self.g.load(&self.q.files[i], self.s)?, None).0)
    }

    /// 原始解析度的一張：星光的位置來自 c（4K），亮度取原照片的像素。
    fn load_full(&self, c: &Comet, i: usize) -> Res<Item> {
        let mut im = photo::open(&self.q.files[i], None)?;
        let src = self.q.src;
        if (im.w, im.h) != src { im = lanczos(&im, src.0, src.1, [0.0, 0.0, im.w as f32, im.h as f32]); }
        let mut wt = F::new(c.w, c.yb, 1);
        let (it, fl) = c.detect(i, lanczos(&im, c.w, c.h, c.g.bx.map(|v| v as f32)), Some(&mut wt));
        let ([x, y, w, h], oy) = self.cut;
        let mut f = if (w, h) == src { im } else { im.cut(x, y, w, h) };
        c.level(i, &mut f);
        let lane = self.lane(i);
        let (Some(b), Some(fl)) = (it.b, fl) else { return Ok(Item { f, b: None, ex: None, lane, light: None }) };
        if it.ex.is_none() { return Ok(Item { f, b: Some(b), ex: None, lane, light: None }); }
        let (mut uf, mut uw) = (Up::new(&fl, w, false), Up::shifted(&wt, w, oy, false));
        let (mut rf, mut rw) = (vec![], vec![]);
        let ex = self.bands.iter().map(|&(y0, y1)| {
            let (mut idx, mut val) = (vec![], vec![]);
            for y in y0..y1 {
                uw.row(y, &mut rw);
                if rw.iter().all(|&k| k == 0.0) { continue; }
                uf.row(y, &mut rf);
                for (x, ((p, b), (&k, &m))) in f.row(y).chunks_exact(3).zip(rf.chunks_exact(3)).zip(rw.iter().zip(self.m.row(y))).enumerate() {
                    if k == 0.0 || m == 0.0 { continue; }
                    let v: [f32; 3] = std::array::from_fn(|c| (p[c] as f32 - b[c]).max(0.0) * k);
                    if v != [0.0; 3] { idx.push(((y - y0) * w + x) as u32); val.push(v); }
                }
            }
            (idx, val)
        }).collect();
        Ok(Item { f, b: Some(b), ex: Some(ex), lane, light: it.light })
    }

    /// 天空去閃。
    fn level(&self, i: usize, f: &mut B) {
        let w3 = f.w * 3;
        if let Some(gs) = &self.gains {
            let u = self.gain_map(&gs[i - self.p.start]);
            let mut up = Up::new(&u, f.w, false);
            let mut r = vec![];
            for (y, o) in f.d.chunks_exact_mut(w3).enumerate() {
                up.row(y, &mut r);
                for (v, &k) in o.iter_mut().zip(&r) { *v = to_u8((*v as f32 * k).abs()); }
            }
        }
    }

    /// 找出一張裡的星光；keep 有給時，把每個像素算多少星光（0–1）也留下來。另外回傳偵測用的底。
    fn detect(&self, i: usize, mut f: B, mut keep: Option<&mut F>) -> (Item, Option<F>) {
        let w3 = self.w * 3;
        self.level(i, &mut f);
        let lane = self.lane(i);
        if i < self.p.begin() && lane.is_none() && !self.next_lane(i) { return (Item { f, b: None, ex: None, lane: None, light: None }, None); }
        let (b, fl, rough) = self.background(&f);
        let mut ex = vec![];
        let (mut uf, mut ur) = (Up::new(&fl, self.w, false), Up::new(&rough, self.w, false));
        let (mut rf, mut rr) = (vec![], vec![]);
        let mut wt = vec![0f32; self.w];
        for &(y0, y1) in &self.bands {
            let (mut idx, mut val) = (vec![], vec![]);
            for y in y0..y1 {
                uf.row(y, &mut rf);
                ur.row(y, &mut rr);
                let (p, m) = (&f.d[y * w3..][..w3], self.m.row(y));
                for (((o, p), b), (r, m)) in wt.iter_mut().zip(p.chunks_exact(3)).zip(rf.chunks_exact(3)).zip(rr.iter().zip(m)) {
                    let d = |c: usize| (p[c] as f32 - b[c]).max(0.0);
                    *o = ((d(0) * LUM[0] + d(1) * LUM[1] + d(2) * LUM[2] - (self.p.threshold + r)) / 7.0).clamp(0.0, 1.0) * m;
                }
                if let Some(l) = &lane { for (o, &v) in wt.iter_mut().zip(l.row(y)) { if v > 40 { *o = 0.0; } } }
                if let Some(k) = &mut keep { k.d[y * self.w..][..self.w].copy_from_slice(&wt); }
                for (x, &k) in wt.iter().enumerate() {
                    if k != 0.0 {
                        idx.push(((y - y0) * self.w + x) as u32);
                        val.push(std::array::from_fn(|c| (p[x * 3 + c] as f32 - rf[x * 3 + c]).max(0.0) * k));
                    }
                }
            }
            ex.push((idx, val));
        }
        let on = i >= self.p.begin();
        let light = (on && self.p.glow > 0.0).then(|| self.light(self.bands.iter().zip(&ex).flat_map(|(&(y0, _), (idx, val))| {
            idx.iter().zip(val).map(move |(&q, &v)| (q as usize % self.w, y0 + q as usize / self.w, v))
        })));
        (Item { f, b: Some(b), ex: on.then_some(ex), lane, light }, Some(fl))
    }

    pub fn trail(&self) -> Trail {
        let n = self.yb * self.w;
        let on = self.p.outro != "none" && self.p.outro_len > 0;
        let full = on && self.p.outro == "full" && !self.p.infinite;
        Trail { e: vec![0.0; n * 3], a: vec![0; if on { n } else { 0 }], f: vec![0; if full { n * 3 } else { 0 }],
                l: vec![0.0; if self.p.glow > 0.0 { self.g.gw * self.g.gh * LIGHT * LIGHT * 3 } else { 0 }], old: None, keep: None }
    }

    /// 一張照片的星光，縮到光暈用的小畫面（光暈很柔和，960 px 寬就夠）。各張獨立，可以平行算。
    pub(crate) fn light(&self, px: impl Iterator<Item = (usize, usize, [f32; 3])>) -> Vec<f32> {
        let (k, w) = (self.s / LIGHT, self.g.gw * LIGHT);
        let mut l = vec![0f32; w * self.g.gh * LIGHT * 3];
        for (x, y, v) in px {
            let o = &mut l[(y / k * w + x / k) * 3..][..3];
            let m = v[0].max(v[1]).max(v[2]) / 255.0;
            let q = m * m / (k * k) as f32; // 只讓亮星明顯發光；暗星加總起來會讓天空起霧
            for c in 0..3 { o[c] += v[c] * q; }
        }
        l
    }

    /// 光暈：亮芯、暈、大範圍的淡光三層，在 960 px 寬的畫面上算好，用的時候再平滑放大。
    pub(crate) fn halo(&self, l: &[f32], amount: f32) -> F {
        let (w, h) = (self.g.gw * LIGHT, self.g.gh * LIGHT);
        let a = F { w, h, c: 3, d: l.to_vec() };
        let z = self.p.glow_size.clamp(0.3, 3.0) as f64;
        // 越大的光暈用越小的畫面算
        let part = |q: usize, sigma: f64| {
            let s = (sigma * z / (q * PREVIEW / LIGHT) as f64).max(0.6);
            if q > 1 { Up::new(&blur(&area(&a, w / q, h / q), s), w, true).all(h) } else { blur(&a, s) }
        };
        let (x, (y, u)) = rayon::join(|| part(1, HALO[0].0), || rayon::join(|| part(2, HALO[1].0), || part(5, HALO[2].0)));
        let k = [0, 1, 2].map(|i| HALO[i].1 * amount * if i > 0 { (z * z) as f32 } else { 1.0 });
        let mut o = x;
        for ((v, &b), &c) in o.d.iter_mut().zip(&y.d).zip(&u.d) { *v = (*v * k[0] + b * k[1] + c * k[2]).max(0.0); }
        o
    }

    pub(crate) fn patch(&self, f: &mut B, m: &B, b: &F, old: Option<&(B, F)>) {
        let w = f.w;
        let mut ub = Up::new(b, w, false);
        let mut uo = old.map(|o| Up::new(&o.1, w, false));
        let (mut rb, mut ro) = (vec![], vec![]);
        for y in 0..f.h {
            let k = m.row(y);
            if k.iter().all(|&v| v == 0) { continue; }
            ub.row(y, &mut rb);
            if let Some(u) = &mut uo { u.row(y, &mut ro); }
            for x in 0..w * 3 {
                let a = k[x / 3] as f32 / 255.0;
                if a == 0.0 { continue; }
                let src = match old { Some(o) => o.0.d[y * w * 3 + x] as f32 + (rb[x] - ro[x]), None => rb[x].trunc() };
                let v = &mut f.d[y * w * 3 + x];
                *v = (*v as f32 + a * (src - *v as f32) + 0.5).clamp(0.0, 255.0) as u8;
            }
        }
    }

    pub fn step(&self, i: usize, it: Item, tr: &mut Trail, want: bool) -> Option<B> {
        let Item { mut f, b, ex, lane, light } = it;
        if let (Some(l), Some(b)) = (&lane, &b) { self.patch(&mut f, l, b, tr.old.as_ref()); }
        tr.old = if self.next_lane(i) { b.clone().map(|b| (f.clone(), b)) } else { None };
        if let Some((_, o)) = tr.keep.as_mut().filter(|k| k.0 == i) {
            let (mut f, k) = (f.clone(), self.p.power(i));
            // 星軌調暗時，這張自己的星點也要一起調暗，不然會在星軌中間留下一顆顆亮點
            if let (Some(ex), true) = (&ex, k < 1.0) {
                for (&(y0, _), (idx, val)) in self.bands.iter().zip(ex) {
                    for (&q, v) in idx.iter().zip(val) {
                        let p = &mut f.d[(y0 * self.w + q as usize) * 3..][..3];
                        for c in 0..3 { p[c] = (p[c] as f32 - v[c] * (1.0 - k) + 0.5) as u8; }
                    }
                }
            }
            *o = b.clone().map(|b| (f, b));
        }
        let Some(ex) = ex else { return want.then_some(f) };
        let b = b.unwrap();
        let (w, p) = (self.w, &self.p);
        let (d, k, u) = (p.decay(), p.power(i), p.closing(i));
        let step = self.bands[0].1 * w;
        if let Some(l) = &light { gather(&mut tr.l, l); }
        let (on, full) = (!tr.a.is_empty(), !tr.f.is_empty());
        let now = (i - p.start) as u16;
        let ages: Option<Vec<f32>> = (want && u > 0.0 && on && (p.outro != "full" || full)).then(|| p.fade(u));
        let mut nil: Vec<Vec<u16>> = (0..ex.len()).map(|_| vec![]).collect();
        let mut nif: Vec<Vec<u8>> = (0..ex.len()).map(|_| vec![]).collect();
        let sa: Vec<&mut [u16]> = if on { tr.a.chunks_mut(step).collect() } else { nil.iter_mut().map(|v| &mut v[..]).collect() };
        let sf: Vec<&mut [u8]> = if full { tr.f.chunks_mut(step * 3).collect() } else { nif.iter_mut().map(|v| &mut v[..]).collect() };
        let yb = self.yb;
        tr.e.par_chunks_mut(step * 3).zip(f.d[..yb * w * 3].par_chunks_mut(step * 3)).zip(ex).zip(sa.into_par_iter().zip(sf)).enumerate()
            .for_each(|(n, (((e, f), (idx, val)), (sa, sf)))| {
                if d < 1.0 { e.iter_mut().for_each(|v| *v *= d); }
                for (&q, v) in idx.iter().zip(&val) {
                    let q = q as usize;
                    let o = &mut e[q * 3..][..3];
                    if on {
                        let t = v[0].max(v[1]).max(v[2]);
                        if full {
                            let z = &mut sf[q * 3..][..3];
                            if t > z[0].max(z[1]).max(z[2]) as f32 {
                                for c in 0..3 { z[c] = (v[c] + 0.5).min(255.0) as u8; }
                                sa[q] = now;
                            }
                        } else if t >= o[0].max(o[1]).max(o[2]) { sa[q] = now; }
                    }
                    for c in 0..3 { o[c] = o[c].max(v[c]); }
                }
                if !want { return; }
                let mut tmp;
                let mut t: &[f32] = e;
                if ages.is_some() || k != 1.0 {
                    tmp = e.to_vec();
                    if let Some(g) = &ages {
                        for (q, v) in tmp.chunks_exact_mut(3).enumerate() {
                            let z = g[(now - sa[q]) as usize];
                            for c in 0..3 { if full { v[c] = v[c].max(sf[q * 3 + c] as f32 * z) } else { v[c] *= z } }
                        }
                    }
                    if k != 1.0 { tmp.iter_mut().for_each(|v| *v *= k); }
                    t = &tmp;
                }
                blend(f, &b, t, w, self.bands[n].0, true);
            });
        let z = p.shine(i);
        if want && z > 0.0 && !tr.l.is_empty() { self.shed(&mut f, &self.halo(&tr.l, z)); }
        want.then_some(f)
    }

    /// 把光暈疊上去（濾色：越亮的地方加得越少，不會過曝成一片），只加在天空。
    fn shed(&self, f: &mut B, g: &F) {
        let (w, n) = (self.w, 64);
        f.d[..self.yb * w * 3].par_chunks_mut(n * w * 3).enumerate().for_each(|(k, d)| {
            let mut up = Up::new(g, w, true);
            let mut r = vec![];
            for (j, o) in d.chunks_exact_mut(w * 3).enumerate() {
                up.row(k * n + j, &mut r);
                let m = self.m.row(k * n + j);
                for ((o, g), &m) in o.chunks_exact_mut(3).zip(r.chunks_exact(3)).zip(m) { screen(o, g, m); }
            }
        });
    }

    /// 把累積好的星光疊到一張照片上（f 是照片，b 是它沒有星星的底色）。i 決定光暈的亮度。
    fn lay(&self, f: &mut B, b: &F, tr: &Trail, i: usize) {
        let (w, k) = (self.w, self.p.power(i));
        let step = self.bands[0].1 * w * 3;
        f.d[..self.yb * w * 3].par_chunks_mut(step).zip(tr.e.par_chunks(step)).enumerate().for_each(|(n, (f, e))| {
            blend(f, b, &e.iter().map(|v| v * k).collect::<Vec<_>>(), w, self.bands[n].0, true);
        });
        let z = self.p.shine(i);
        if z > 0.0 && !tr.l.is_empty() { self.shed(f, &self.halo(&tr.l, z)); }
    }

    /// 依序處理 first..=last；workers 條執行緒同時讀照片。
    pub fn run(&self, first: usize, last: usize, workers: usize, want: impl Fn(usize) -> bool, ctl: Ctl, each: impl FnMut(usize, B) -> Res<()>) -> Res<()> {
        self.pass(&mut self.trail(), first, last, workers, want, ctl, each)
    }
    #[allow(clippy::too_many_arguments)]
    fn pass(&self, tr: &mut Trail, first: usize, last: usize, workers: usize, want: impl Fn(usize) -> bool, ctl: Ctl, mut each: impl FnMut(usize, B) -> Res<()>) -> Res<()> {
        let next = Arc::new(std::sync::atomic::AtomicUsize::new(first));
        std::thread::scope(|sc| {
            // 每張一個信箱；workers + 1 張以內才開工，記憶體有上限
            let (slots, boxes): (Vec<_>, Vec<_>) = (first..=last).map(|_| sync_channel::<Res<Item>>(1)).unzip();
            let slots = Arc::new(slots);
            let (go, ticket) = sync_channel::<()>(workers + 1);
            let ticket = Arc::new(std::sync::Mutex::new(ticket));
            for _ in 0..workers + 1 { let _ = go.send(()); }
            for _ in 0..workers {
                let (next, slots, ticket) = (next.clone(), slots.clone(), ticket.clone());
                sc.spawn(move || loop {
                    if ticket.lock().unwrap().recv().is_err() { return; }
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if i > last { return; }
                    if slots[i - first].send(self.load(i)).is_err() { return; }
                });
            }
            for (k, rx) in boxes.into_iter().enumerate() {
                let i = first + k;
                ctl.check().inspect_err(|_| next.store(usize::MAX / 2, std::sync::atomic::Ordering::SeqCst))?;
                let it = rx.recv().map_err(|_| "讀取執行緒中斷".to_string())??;
                if let Some(o) = self.step(i, it, tr, want(i)) { each(i, o)?; }
                (ctl.tell)(k + 1, last - first + 1);
                let _ = go.try_send(());
            }
            Ok(())
        })
    }
}

/// 和前面幾張的星光混合（各半），星星閃爍時光暈才不會跟著跳。
pub(crate) fn gather(l: &mut [f32], new: &[f32]) {
    l.par_chunks_mut(1 << 16).zip(new.par_chunks(1 << 16)).for_each(|(a, b)| a.iter_mut().zip(b).for_each(|(a, &b)| *a = 0.5 * (*a + b)));
}

const LIGHT: usize = 2; // 光暈用的畫面倍率（480 格 × 2 = 960 px）

/// 三層光暈的（半徑, 亮度）。半徑以 1920 px 寬的畫面計。
const HALO: [(f64, f32); 3] = [(3.4, 18.0), (10.0, 40.0), (22.0, 28.0)];

#[inline(always)]
pub(crate) fn screen(o: &mut [u8], g: &[f32], m: f32) {
    for c in 0..3 { o[c] = (o[c] as f32 + (g[c] * m).clamp(0.0, 255.0) * (1.0 - o[c] as f32 / 255.0) + 0.5) as u8; }
}

/// 把星軌疊回當張照片。沒有星軌的地方完全是原本的畫面。
pub(crate) fn blend(f: &mut [u8], b: &F, t: &[f32], w: usize, y0: usize, cubic: bool) {
    let h = f.len() / (w * 3);
    let mut up = Up::new(b, w, cubic);
    let mut base = F { w, h, c: 3, d: Vec::with_capacity(f.len()) };
    let mut r = vec![];
    for y in 0..h {
        up.row(y0 + y, &mut r);
        base.d.extend_from_slice(&r);
    }
    let mut dark = F::new(w, h, 1);
    for ((d, b), f) in dark.d.iter_mut().zip(base.d.chunks_exact(3)).zip(f.chunks_exact(3)) {
        *d = (b[0] - f[0] as f32) * LUM[0] + (b[1] - f[1] as f32) * LUM[1] + (b[2] - f[2] as f32) * LUM[2];
    }
    let dark = box5(&dark);
    for (((f, b), t), &dk) in f.chunks_exact_mut(3).zip(base.d.chunks_exact(3)).zip(t.chunks_exact(3)).zip(&dark.d) {
        let g = b[0] * LUM[0] + b[1] * LUM[1] + b[2] * LUM[2];
        let k = ((t[0].max(t[1]).max(t[2]) - 2.0) / 8.0).clamp(0.0, 1.0) * (1.0 - (dk - 0.18 * g - 5.0) / (0.12 * g + 4.0)).clamp(0.0, 1.0);
        for c in 0..3 {
            let p = f[c] as f32;
            f[c] = (((b[c] + t[c]).min(255.0) - p).max(0.0) * k + p + 0.5) as u8;
        }
    }
}

fn box5(a: &F) -> F {
    let (w, h) = (a.w, a.h);
    let mut m = F::new(w, h, 1);
    let mut p = vec![0f32; w + 4];
    for y in 0..h {
        let r = a.row(y);
        p[2..w + 2].copy_from_slice(r);
        (p[0], p[1], p[w + 2], p[w + 3]) = (r[2], r[1], r[w - 2], r[w - 3]);
        for (x, o) in m.d[y * w..][..w].iter_mut().enumerate() { *o = p[x] + p[x + 1] + p[x + 2] + p[x + 3] + p[x + 4]; }
    }
    let mut o = F::new(w, h, 1);
    let at = |y: i64| -> &[f32] { let n = h as i64; let mut y = y; while y < 0 || y >= n { if n == 1 { y = 0 } else if y < 0 { y = -y } else { y = 2 * n - 2 - y } } m.row(y as usize) };
    for y in 0..h {
        let r: [&[f32]; 5] = std::array::from_fn(|j| at(y as i64 + j as i64 - 2));
        for (x, v) in o.d[y * w..][..w].iter_mut().enumerate() { *v = (r[0][x] + r[1][x] + r[2][x] + r[3][x] + r[4][x]) * (1.0 / 25.0); }
    }
    o
}

/// 第 i 張加上彗星尾巴的完成畫面。
pub fn still(c: &Comet, i: usize, workers: usize, ctl: Ctl) -> Res<B> {
    let p = &c.p;
    let deep = p.outro == "full" && p.closing(i) > 0.0;
    let first = if deep { p.begin() } else { p.begin().max(i.saturating_sub(p.warmup())) }.min(i);
    let mut out = None;
    c.run(first, i, workers, |j| j == i, ctl, |_, o| { out = Some(o); Ok(()) })?;
    out.ok_or("沒有畫面".into())
}

/// 整段疊成一張：start..=end 的星光全部加在第 base 張上，地景和天空底色都是那一張。c 要用 Params::stacked()。
pub fn stack(c: &Comet, base: usize, workers: usize, ctl: Ctl) -> Res<B> {
    let mut tr = c.trail();
    tr.keep = Some((base, None));
    c.pass(&mut tr, c.p.start, c.p.end, workers, |_| false, ctl, |_, _| Ok(()))?;
    let (mut f, b) = tr.keep.take().and_then(|k| k.1).ok_or("沒有畫面")?;
    c.lay(&mut f, &b, &tr, c.p.end);
    Ok(f)
}

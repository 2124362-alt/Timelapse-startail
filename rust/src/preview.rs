//! 1920 px 預覽：只處理有星光的像素，並記住每張的星光，拉滑桿時不必重算。
use crate::comet::{blend, gather, screen, Comet, Params, Trail};
use crate::img::*;
use crate::movers::Lanes;
use crate::photo::PREVIEW;
use crate::seq::Sequence;
use crate::sky::SkyMask;
use crate::{Ctl, Res};
use rayon::prelude::*;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

// 縮小後星點的峰值會變暗，門檻與亮度乘上實測的校正值，讓預覽接近 4K 成品
const THR: f32 = 0.5;
const GAIN: f32 = 1.28;
const HELD: usize = 350_000_000;

type Stars = Arc<(Vec<u32>, Vec<[u8; 3]>)>;
#[derive(Default)]
struct Shelf { map: HashMap<usize, Stars>, order: VecDeque<usize>, held: usize }

struct Base { f: B, bg: F, u: Option<F> }

pub struct Preview {
    pub c: Comet,
    shelf: Mutex<Shelf>,
    t: Trail,
    small: Option<F>, // 播放用的一半大小天空權重
    kept: Option<((usize, usize, usize, bool), usize, Trail)>, // 結尾開始前的狀態，在結尾裡拖曳不用從頭疊
}

/// 這些沒變，就能沿用已算好的星光。
#[derive(Clone, PartialEq)]
pub struct Key { seq: usize, sky: usize, planes: usize, margin: f64, threshold: f32, deflicker: String, crop: f64, cropx: f64, aspect: String, range: Option<(usize, usize)> }

pub fn key(q: &Arc<Sequence>, p: &Params, sky: &Arc<SkyMask>, planes: &Option<Arc<Lanes>>) -> Key {
    Key { seq: Arc::as_ptr(q) as usize, sky: Arc::as_ptr(sky) as usize, planes: planes.as_ref().filter(|_| p.clean).map_or(0, |v| Arc::as_ptr(v) as usize),
          margin: p.margin, threshold: p.threshold, deflicker: p.deflicker.clone(), crop: p.crop, cropx: p.cropx, aspect: p.aspect.clone(),
          range: (p.deflicker != "off").then_some((p.start, p.end)) }
}

impl Preview {
    pub fn new(q: &Arc<Sequence>, p: &Params, sky: &SkyMask, planes: Option<Arc<Lanes>>, ctl: Ctl) -> Res<Preview> {
        let c = Comet::new(q, p, sky, planes, PREVIEW, ctl)?;
        let t = c.trail();
        let small = (p.glow > 0.0).then(|| area(&c.m, c.w / 2, c.yb / 2));
        Ok(Preview { c, shelf: Mutex::default(), t, small, kept: None })
    }
    pub fn set(&mut self, p: &Params) {
        self.c.p = p.clone();
        if p.glow > 0.0 && self.small.is_none() { self.small = Some(area(&self.c.m, self.c.w / 2, self.c.yb / 2)); }
    }

    fn light(&self, r: &Stars) -> Option<Vec<f32>> {
        let w = self.c.w;
        (self.c.p.glow > 0.0).then(|| self.c.light(r.0.iter().zip(&r.1).map(|(&q, v)| (q as usize % w, q as usize / w, v.map(|v| v as f32 / GAIN)))))
    }

    fn gain(&self, i: usize) -> Option<F> { self.c.gains.as_ref().map(|g| self.c.gain_map(&g[i - self.c.p.start])) }

    fn sparse(&self, i: usize) -> Res<Stars> {
        if let Some(r) = self.shelf.lock().unwrap().map.get(&i) { return Ok(r.clone()); }
        let c = &self.c;
        let f = c.q.color(i, &c.g, false)?;
        let ((_, b, rough), u) = (c.background(&f), self.gain(i));
        let thr = c.p.threshold * THR;
        let bl = lum(&b);
        let (mut ug, mut ub, mut ur) = (Up::new(&bl, c.w, false), Up::new(&b, c.w, false), Up::new(&rough, c.w, false));
        let mut uu = u.as_ref().map(|u| Up::new(u, c.w, false));
        let (mut rg, mut rb, mut rr, mut ru) = (vec![], vec![], vec![], vec![]);
        let lane = c.lane(i);
        let (mut idx, mut val) = (vec![], vec![]);
        for y in 0..c.yb {
            ug.row(y, &mut rg);
            let (p, m) = (f.row(y), c.m.row(y));
            let hit: Vec<usize> = (0..c.w).filter(|&x| {
                let q = &p[x * 3..][..3];
                let g = to_u8(q[0] as f32 * LUM[0] + q[1] as f32 * LUM[1] + q[2] as f32 * LUM[2]);
                m[x] > 0.0 && g > to_u8((rg[x] + thr - 1.0).abs())
            }).collect();
            if hit.is_empty() { continue; }
            ub.row(y, &mut rb);
            ur.row(y, &mut rr);
            if let Some(u) = &mut uu { u.row(y, &mut ru); }
            for x in hit {
                let d: [f32; 3] = std::array::from_fn(|k| (p[x * 3 + k] as f32 - rb[x * 3 + k]).max(0.0) * if ru.is_empty() { 1.0 } else { ru[x * 3 + k] });
                let w = ((d[0] * LUM[0] + d[1] * LUM[1] + d[2] * LUM[2] - thr - rr[x]) / 5.0).clamp(0.0, 1.0) * m[x];
                let v = d.map(|d| (d * (w * GAIN)).min(255.0));
                if v[0].max(v[1]).max(v[2]) > 2.0 && lane.as_ref().is_none_or(|l| l.d[y * c.w + x] <= 40) {
                    idx.push((y * c.w + x) as u32);
                    val.push(v.map(|v| (v + 0.5) as u8));
                }
            }
        }
        let r = Arc::new((idx, val));
        let mut s = self.shelf.lock().unwrap();
        if s.map.insert(i, r.clone()).is_none() { s.order.push_back(i); s.held += r.0.len() * 7; }
        while s.held > HELD && s.order.len() > 1 {
            let k = s.order.pop_front().unwrap();
            if let Some(o) = s.map.remove(&k) { s.held -= o.0.len() * 7; }
        }
        Ok(r)
    }

    fn feed(&mut self, i: usize, r: &Stars) {
        let (d, now) = (self.c.p.decay(), (i - self.c.p.start) as u16);
        if d < 1.0 { self.t.e.par_chunks_mut(1 << 18).for_each(|c| c.iter_mut().for_each(|v| *v *= d)); }
        let (on, full) = (!self.t.a.is_empty(), !self.t.f.is_empty());
        for (&q, v) in r.0.iter().zip(&r.1) {
            let q = q as usize;
            let o = &mut self.t.e[q * 3..][..3];
            if on {
                let t = v[0].max(v[1]).max(v[2]);
                if full {
                    let z = &mut self.t.f[q * 3..][..3];
                    if t > z[0].max(z[1]).max(z[2]) { z.copy_from_slice(v); self.t.a[q] = now; }
                } else if t as f32 >= o[0].max(o[1]).max(o[2]) { self.t.a[q] = now; }
            }
            for k in 0..3 { o[k] = o[k].max(v[k] as f32); }
        }
    }

    /// 第 i 張還沒加星軌的樣子：去掉飛機的照片、底色、去閃增益。各張獨立，可以平行準備。
    fn base(&self, i: usize, half: bool) -> Res<Base> {
        let c = &self.c;
        let q = 1 + half as usize;
        let (w, h) = (c.w / q, c.h / q);
        let mut f = c.q.color(i, &c.g, half)?;
        let (b, u) = (c.background(&f).0, self.gain(i));
        if let Some(l) = c.lane_at(i, w, h) {
            let old = if i > c.p.start {
                let mut o = c.q.color(i - 1, &c.g, half)?;
                let z = c.background(&o).0;
                if let Some(m) = c.lane_at(i - 1, w, h) {
                    let big = Up::new(&z, w, false).all(h);
                    for (k, &m) in m.d.iter().enumerate() { if m > 0 { for j in 0..3 { o.d[k * 3 + j] = big.d[k * 3 + j].clamp(0.0, 255.0) as u8; } } }
                }
                Some((o, z))
            } else { None };
            c.patch(&mut f, &l, &b, old.as_ref());
        }
        let bg = match &u { Some(u) => b.zip(u, |a, b| a * b), None => b };
        Ok(Base { f, bg, u })
    }

    /// 把目前的星軌疊到第 i 張。播放時用一半尺寸，畫面才跟得上。
    fn compose(&self, i: usize, half: bool, base: Base, halo: Option<F>) -> B {
        let c = &self.c;
        let p = &c.p;
        let q = 1 + half as usize;
        let (w, h, yb) = (c.w / q, c.h / q, c.yb / q);
        let Base { mut f, bg, u } = base;
        let plain = i < p.begin();
        let mut e = None;
        if !plain {
            let close = p.closing(i);
            let full = !self.t.f.is_empty();
            let mut x = F { w: c.w, h: c.yb, c: 3, d: self.t.e.clone() };
            if close > 0.0 && !self.t.a.is_empty() && (p.outro != "full" || full) {
                let (g, now) = (p.fade(close), (i - p.start) as u16);
                x.d.par_chunks_mut(3 * 65536).enumerate().for_each(|(n, d)| for (k, v) in d.chunks_exact_mut(3).enumerate() {
                    let k = n * 65536 + k;
                    let z = g[(now - self.t.a[k]) as usize];
                    for j in 0..3 { if full { v[j] = v[j].max(self.t.f[k * 3 + j] as f32 * z) } else { v[j] *= z } }
                });
            }
            if half { x = area(&x, w, yb); }
            let k = p.power(i);
            if k != 1.0 { x.d.iter_mut().for_each(|v| *v *= k); }
            e = Some(x);
        }
        let z = p.shine(i);
        let halo = (!plain && z > 0.0 && !self.t.l.is_empty()).then(|| {
            (halo.unwrap_or_else(|| c.halo(&self.t.l, z)), self.small.as_ref().filter(|_| half).unwrap_or(&c.m))
        });
        let n = h.div_ceil(8);
        f.d.par_chunks_mut(n * w * 3).enumerate().for_each(|(k, d)| {
            let y = k * n;
            if let Some(u) = &u {
                let mut up = Up::new(u, w, false);
                let mut r = vec![];
                for (j, o) in d.chunks_exact_mut(w * 3).enumerate() {
                    up.row(y + j, &mut r);
                    for (v, &g) in o.iter_mut().zip(&r) { *v = to_u8((*v as f32 * g).abs()); }
                }
            }
            if let (Some(e), true) = (&e, y < yb) {
                let m = (d.len() / (w * 3)).min(yb - y);
                blend(&mut d[..m * w * 3], &bg, &e.d[y * w * 3..][..m * w * 3], w, y, false);
                if let Some((g, s)) = &halo {
                    let (mut up, s, mut r) = (Up::new(g, w, true), *s, vec![]);
                    for j in 0..m {
                        up.row(y + j, &mut r);
                        for ((o, g), &m) in d[j * w * 3..][..w * 3].chunks_exact_mut(3).zip(r.chunks_exact(3)).zip(s.row(y + j)) { screen(o, g, m); }
                    }
                }
            }
        });
        f
    }

    /// 第 i 張的預覽；結束後狀態停在第 i 張，可以直接接著播放。deep = 從頭疊（結尾要完整星軌時）。
    pub fn frame(&mut self, i: usize, deep: bool, ctl: Ctl) -> Res<B> {
        let p = self.c.p.clone();
        self.t = self.c.trail();
        let deep = p.outro == "full" && !self.t.a.is_empty() && (deep || p.closing(i) > 0.0);
        let mut first = if deep { p.begin() } else { p.begin().max(i.saturating_sub(p.warmup())) };
        let key = (p.start, p.begin(), p.tail, p.infinite);
        if let Some(k) = self.kept.as_ref().filter(|k| deep && k.0 == key && k.1 <= i) {
            first = k.1 + 1;
            self.t = k.2.clone();
        }
        let from = first;
        while first <= i {
            let last = (first + 23).min(i);
            // 光暈每張減半，只有最後十幾張有影響（停在結尾開始前的那張也要）
            let near = |j: usize| j + 14 > i || (deep && (j..j + 14).contains(&p.end.saturating_sub(p.outro_len)));
            let s: Vec<(Stars, Option<Vec<f32>>)> = (first..=last).into_par_iter().map(|j| {
                ctl.check()?;
                let r = self.sparse(j)?;
                let l = if near(j) { self.light(&r) } else { None };
                Ok((r, l))
            }).collect::<Res<_>>()?;
            for (j, (r, l)) in (first..).zip(&s) {
                self.feed(j, r);
                if let Some(l) = l { gather(&mut self.t.l, l); }
                if deep && j + p.outro_len == p.end { self.kept = Some((key, j, self.t.clone())); }
            }
            (ctl.tell)(last + 1 - from, i + 1 - from);
            first = last + 1;
        }
        ctl.check()?;
        Ok(self.compose(i, false, self.base(i, false)?, None))
    }

    /// 接在 frame(first - 1) 之後，依序交出半尺寸畫面。each 負責控制速度。
    pub fn play(&mut self, first: usize, last: usize, ctl: Ctl, mut each: impl FnMut(usize, B) -> Res<()>) -> Res<()> {
        let begin = self.c.p.begin();
        let mut ahead: VecDeque<(Option<Stars>, Base, Option<F>)> = VecDeque::new();
        for i in first..=last {
            ctl.check()?;
            if ahead.is_empty() {
                let v: Vec<(Option<Stars>, Base, Option<Vec<f32>>)> = (i..=(i + 7).min(last)).into_par_iter().map(|j| {
                    let r = if j >= begin { Some(self.sparse(j)?) } else { None };
                    let l = r.as_ref().and_then(|r| self.light(r));
                    Ok((r, self.base(j, true)?, l))
                }).collect::<Res<_>>()?;
                // 光暈的混合要照順序，模糊可以各張一起算
                let lit: Vec<Option<(Vec<f32>, f32)>> = v.iter().enumerate().map(|(k, x)| {
                    gather(&mut self.t.l, x.2.as_ref()?);
                    let z = self.c.p.shine(i + k);
                    (z > 0.0).then(|| (self.t.l.clone(), z))
                }).collect();
                let halo: Vec<Option<F>> = lit.par_iter().map(|x| x.as_ref().map(|(l, z)| self.c.halo(l, *z))).collect();
                ahead = v.into_iter().zip(halo).map(|((r, b, _), h)| (r, b, h)).collect();
            }
            let (r, b, h) = ahead.pop_front().unwrap();
            if let Some(r) = &r { self.feed(i, r); }
            each(i, self.compose(i, true, b, h))?;
        }
        Ok(())
    }
}

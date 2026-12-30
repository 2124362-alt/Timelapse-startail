//! 一般（baseline）JPEG 的解碼與編碼，整數運算和 libjpeg 相同，也能直接以 1/2、1/4、1/8 解碼。
//! 漸進式等少見格式回傳 None，由呼叫端改用通用解碼器。
use crate::img::Img;

const ZZ: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21, 28, 35,
    42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

#[derive(Clone, Copy, PartialEq)]
pub enum Out {
    Rgb,
    Gray,
}

#[derive(Clone)]
struct Huff {
    fast: Vec<u16>, // 前 10 位元 → 長度 << 8 | 符號
    max: [i32; 18],
    off: [i32; 17],
    vals: Vec<u8>,
}

impl Huff {
    fn new(counts: &[u8], vals: &[u8]) -> Huff {
        let mut h = Huff { fast: vec![0; 1024], max: [-1; 18], off: [0; 17], vals: vals.to_vec() };
        let (mut code, mut k) = (0i32, 0usize);
        for l in 1..=16usize {
            h.off[l] = k as i32 - code;
            for _ in 0..counts[l - 1] {
                if l <= 10 {
                    let a = (code as usize) << (10 - l);
                    for f in h.fast.iter_mut().skip(a).take(1 << (10 - l)) {
                        *f = (l as u16) << 8 | vals[k] as u16;
                    }
                }
                code += 1;
                k += 1;
            }
            h.max[l] = if counts[l - 1] > 0 { code - 1 } else { -1 };
            code <<= 1;
        }
        h.max[17] = i32::MAX;
        h
    }
}

struct Bits<'a> {
    b: &'a [u8],
    at: usize,
    acc: u64,
    n: u32,
    pad: u32,
}

impl Bits<'_> {
    #[inline(always)]
    fn fill(&mut self) {
        if self.n > 32 {
            return;
        }
        if self.at + 4 <= self.b.len() {
            let v = u32::from_be_bytes(self.b[self.at..self.at + 4].try_into().unwrap());
            if !has_ff(v) {
                self.acc |= (v as u64) << (32 - self.n);
                self.n += 32;
                self.at += 4;
                return;
            }
        }
        while self.n <= 56 {
            let mut v = 0u8;
            if self.at < self.b.len() {
                v = self.b[self.at];
                if v == 0xFF {
                    if self.b.get(self.at + 1) == Some(&0) {
                        self.at += 2;
                    } else {
                        v = 0; // 遇到標記：補 0
                        self.pad += 8;
                    }
                } else {
                    self.at += 1;
                }
            } else {
                self.pad += 8;
            }
            self.acc |= (v as u64) << (56 - self.n);
            self.n += 8;
        }
    }
    #[inline(always)]
    fn drop(&mut self, k: u32) {
        self.acc <<= k;
        self.n -= k;
    }
    #[inline(always)]
    fn sym(&mut self, h: &Huff) -> Option<u8> {
        let f = h.fast[(self.acc >> 54) as usize];
        if f != 0 {
            self.drop((f >> 8) as u32);
            return Some(f as u8);
        }
        let top = (self.acc >> 48) as i32;
        for l in 11..=16usize {
            let c = top >> (16 - l);
            if c <= h.max[l] {
                self.drop(l as u32);
                return h.vals.get((c + h.off[l]) as usize).copied();
            }
        }
        None
    }
    #[inline(always)]
    fn take(&mut self, k: u32) -> i32 {
        if k == 0 {
            return 0;
        }
        let v = (self.acc >> (64 - k)) as i32;
        self.drop(k);
        if v < 1 << (k - 1) {
            v - (1 << k) + 1
        } else {
            v
        }
    }
}

#[inline(always)]
fn has_ff(v: u32) -> bool {
    let x = !v;
    x.wrapping_sub(0x0101_0101) & !x & 0x8080_8080 != 0
}

struct Comp {
    h: usize,
    v: usize,
    tq: usize,
    dc: usize,
    ac: usize,
    id: u8,
    size: usize, // 每個 8×8 區塊解出幾 px
    w: usize,    // 平面寬高（含補滿的區塊）
    rows: usize,
    pw: usize, // 有效寬高
    ph: usize,
    data: Vec<u8>,
}

pub struct Head {
    pub w: usize,
    pub h: usize,
    pub orient: u8,
}

fn u16be(b: &[u8], i: usize) -> usize {
    (b[i] as usize) << 8 | b[i + 1] as usize
}

/// 只讀尺寸與方向。
pub fn head(b: &[u8]) -> Option<Head> {
    if b.len() < 4 || b[0] != 0xFF || b[1] != 0xD8 {
        return None;
    }
    let (mut i, mut orient) = (2, 1u8);
    while i + 4 <= b.len() {
        if b[i] != 0xFF {
            return None;
        }
        let m = b[i + 1];
        if m == 0xFF {
            i += 1;
            continue;
        }
        let n = u16be(b, i + 2);
        let s = b.get(i + 4..i + 2 + n)?;
        match m {
            0xE1 if s.starts_with(b"Exif\0\0") => orient = exif(&s[6..]).unwrap_or(1),
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                return Some(Head { w: u16be(s, 3), h: u16be(s, 1), orient });
            }
            0xDA => return None,
            _ => {}
        }
        i += 2 + n;
    }
    None
}

fn exif(t: &[u8]) -> Option<u8> {
    let le = t.starts_with(b"II");
    let g = |i: usize, n: usize| -> Option<usize> {
        let s = t.get(i..i + n)?;
        Some(if le { s.iter().rev().fold(0, |a, &v| a << 8 | v as usize) } else { s.iter().fold(0, |a, &v| a << 8 | v as usize) })
    };
    let at = g(4, 4)?;
    for k in 0..g(at, 2)? {
        let e = at + 2 + 12 * k;
        if g(e, 2)? == 274 {
            return Some(g(e + 8, 2)? as u8).filter(|v| (1..=8).contains(v));
        }
    }
    None
}

/// denom：1、2、4、8。
pub fn decode(b: &[u8], denom: usize, out: Out) -> Option<Img<u8>> {
    if b.len() < 4 || b[..2] != [0xFF, 0xD8] {
        return None;
    }
    let mut q = [[1i32; 64]; 4];
    let mut hd: [Option<Huff>; 4] = [None, None, None, None];
    let mut ha: [Option<Huff>; 4] = [None, None, None, None];
    let (mut comps, mut w, mut h, mut ri, mut i, mut adobe): (Vec<Comp>, _, _, _, _, _) = (vec![], 0, 0, 0usize, 2, None);
    let scan = loop {
        if *b.get(i)? != 0xFF {
            return None;
        }
        let m = *b.get(i + 1)?;
        if m == 0xFF {
            i += 1;
            continue;
        }
        let n = u16be(b.get(i + 2..i + 4)?, 0);
        let s = b.get(i + 4..i + 2 + n)?;
        match m {
            0xDB => {
                let mut k = 0;
                while k < s.len() {
                    let (p, t) = (s[k] >> 4, (s[k] & 3) as usize);
                    k += 1;
                    for z in ZZ {
                        q[t][z] = if p > 0 { u16be(s.get(k..k + 2)?, 0) as i32 } else { *s.get(k)? as i32 };
                        k += 1 + (p > 0) as usize;
                    }
                }
            }
            0xC4 => {
                let mut k = 0;
                while k + 17 <= s.len() {
                    let (c, t) = (s[k] >> 4, (s[k] & 3) as usize);
                    let cnt = &s[k + 1..k + 17];
                    let n: usize = cnt.iter().map(|&v| v as usize).sum();
                    let t2 = Huff::new(cnt, s.get(k + 17..k + 17 + n)?);
                    if c == 0 { hd[t] = Some(t2) } else { ha[t] = Some(t2) }
                    k += 17 + n;
                }
            }
            0xC0 | 0xC1 => {
                if s[0] != 8 {
                    return None;
                }
                h = u16be(s, 1);
                w = u16be(s, 3);
                for c in s.get(6..6 + 3 * s[5] as usize)?.chunks(3) {
                    comps.push(Comp { id: c[0], h: (c[1] >> 4) as usize, v: (c[1] & 15) as usize, tq: (c[2] & 3) as usize, dc: 0, ac: 0,
                                      size: 0, w: 0, rows: 0, pw: 0, ph: 0, data: vec![] });
                }
            }
            0xC2 | 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => return None,
            0xDD => ri = u16be(s, 0),
            0xEE if s.starts_with(b"Adobe") && s.len() > 11 => adobe = Some(s[11]),
            0xDA => {
                if s[0] as usize != comps.len() {
                    return None;
                }
                for k in 0..comps.len() {
                    if s[1 + 2 * k] != comps[k].id {
                        return None;
                    }
                    comps[k].dc = (s[2 + 2 * k] >> 4 & 3) as usize;
                    comps[k].ac = (s[2 + 2 * k] & 3) as usize;
                }
                break i + 2 + n;
            }
            _ => {}
        }
        i += 2 + n;
    };
    if !(comps.len() == 1 || comps.len() == 3) || w == 0 || h == 0 || (comps.len() == 3 && adobe == Some(0)) {
        return None;
    }
    let (hm, vm) = (comps.iter().map(|c| c.h).max()?, comps.iter().map(|c| c.v).max()?);
    let (hm, vm) = if comps.len() == 1 { (1, 1) } else { (hm, vm) };
    if hm == 0 || vm == 0 || hm > 2 || vm > 2 {
        return None;
    }
    let (mx, my) = (w.div_ceil(8 * hm), h.div_ceil(8 * vm));
    let base = 8 / denom;
    let single = comps.len() == 1;
    for c in &mut comps {
        if single {
            (c.h, c.v) = (1, 1);
        }
        c.size = base;
        while c.size < 8 && (hm * base) % (c.h * c.size * 2) == 0 && (vm * base) % (c.v * c.size * 2) == 0 {
            c.size *= 2;
        }
        c.w = mx * c.h * c.size;
        c.rows = my * c.v * c.size;
        c.pw = (w * c.h * c.size).div_ceil(hm * 8);
        c.ph = (h * c.v * c.size).div_ceil(vm * 8);
        c.data = vec![0; c.w * c.rows];
    }
    let mut r = Bits { b, at: scan, acc: 0, n: 0, pad: 0 };
    let mut pred = [0i32; 3];
    let mut left = if ri > 0 { ri } else { usize::MAX };
    for y in 0..my {
        for x in 0..mx {
            if left == 0 {
                let mut k = r.at;
                while k + 1 < b.len() && !(b[k] == 0xFF && (0xD0..=0xD7).contains(&b[k + 1])) {
                    k += 1;
                }
                r = Bits { b, at: k + 2, acc: 0, n: 0, pad: 0 };
                pred = [0; 3];
                left = ri;
            }
            left = left.wrapping_sub(1);
            for (ci, c) in comps.iter_mut().enumerate() {
                let (d, a, qt) = (hd[c.dc].as_ref()?, ha[c.ac].as_ref()?, &q[c.tq]);
                for by in 0..c.v {
                    for bx in 0..c.h {
                        let mut co = [0i32; 64];
                        r.fill();
                        let t = r.sym(d)? as u32;
                        if t > 15 {
                            return None;
                        }
                        r.fill();
                        pred[ci] += r.take(t);
                        co[0] = pred[ci] * qt[0];
                        let (mut k, mut last) = (1usize, 0usize);
                        while k < 64 {
                            r.fill();
                            let rs = r.sym(a)?;
                            let (run, sz) = ((rs >> 4) as usize, (rs & 15) as u32);
                            if sz == 0 {
                                if run != 15 {
                                    break;
                                }
                                k += 16;
                                continue;
                            }
                            k += run;
                            if k > 63 {
                                return None;
                            }
                            let z = ZZ[k];
                            co[z] = r.take(sz) * qt[z];
                            last = k;
                            k += 1;
                        }
                        let at = (y * c.v + by) * c.size * c.w + (x * c.h + bx) * c.size;
                        let (st, dst) = (c.w, &mut c.data[at..]);
                        match c.size {
                            8 => idct8(&co, last, dst, st),
                            4 => idct4(&co, dst, st),
                            2 => idct2(&co, dst, st),
                            _ => dst[0] = clamp(((co[0] + 4) >> 3) + 128),
                        }
                    }
                }
            }
            if r.pad > 128 {
                return None; // 檔案不完整
            }
        }
    }
    let (ow, oh) = (w.div_ceil(denom), h.div_ceil(denom));
    if out == Out::Gray || comps.len() == 1 {
        let c = &comps[0];
        if comps.len() == 1 && out == Out::Rgb {
            let mut o = Img::new(ow, oh, 3);
            for y in 0..oh {
                for x in 0..ow {
                    o.d[(y * ow + x) * 3..][..3].fill(c.data[y * c.w + x]);
                }
            }
            return Some(o);
        }
        let mut o = Img::new(ow, oh, 1);
        for y in 0..oh {
            o.d[y * ow..][..ow].copy_from_slice(&c.data[y * c.w..][..ow]);
        }
        return Some(o);
    }
    let full = hm * base;
    let up: Vec<(usize, Vec<u8>)> = comps
        .into_iter()
        .map(|c| {
            let (fx, fy) = (full / (c.h * c.size), vm * base / (c.v * c.size));
            if (fx, fy) == (1, 1) { (c.w, c.data) } else { upsample(&c, fx, fy, ow, oh) }
        })
        .collect();
    let mut o = Img::new(ow, oh, 3);
    for (y, row) in o.d.chunks_exact_mut(ow * 3).enumerate() {
        let p: [&[u8]; 3] = std::array::from_fn(|k| &up[k].1[y * up[k].0..][..ow]);
        for (x, v) in row.chunks_exact_mut(3).enumerate() {
            let (l, cb, cr) = (p[0][x] as i32, p[1][x] as i32 - 128, p[2][x] as i32 - 128);
            v[0] = clamp(l + ((91881 * cr + 32768) >> 16));
            v[1] = clamp(l + ((-22554 * cb - 46802 * cr + 32768) >> 16));
            v[2] = clamp(l + ((116130 * cb + 32768) >> 16));
        }
    }
    Some(o)
}

/// 色度放大，和 libjpeg 的 fancy upsampling 相同。
fn upsample(c: &Comp, fx: usize, fy: usize, ow: usize, oh: usize) -> (usize, Vec<u8>) {
    let w = c.pw * fx;
    let mut o = vec![0u8; w.max(ow) * oh];
    let ow2 = w.max(ow);
    let n = c.pw;
    for y in 0..oh {
        let dst = &mut o[y * ow2..][..ow2];
        let row = |k: isize| &c.data[(k.clamp(0, c.ph as isize - 1) as usize) * c.w..][..n];
        let sy = (y / fy) as isize;
        if fx == 2 && n > 2 && fy <= 2 {
            let a = row(sy);
            if fy == 1 {
                for x in 0..n {
                    let v = a[x] as u32;
                    let (l, r) = (a[x.saturating_sub(1)] as u32, a[(x + 1).min(n - 1)] as u32);
                    dst[2 * x] = if x == 0 { a[0] } else { ((3 * v + l + 1) >> 2) as u8 };
                    dst[2 * x + 1] = if x == n - 1 { a[x] } else { ((3 * v + r + 2) >> 2) as u8 };
                }
            } else {
                let b = row(if y % 2 == 0 { sy - 1 } else { sy + 1 });
                let t = |x: usize| 3 * a[x] as u32 + b[x] as u32;
                for x in 0..n {
                    let v = t(x);
                    dst[2 * x] = if x == 0 { (4 * v + 8) >> 4 } else { (3 * v + t(x - 1) + 8) >> 4 } as u8;
                    dst[2 * x + 1] = if x == n - 1 { (4 * v + 7) >> 4 } else { (3 * v + t(x + 1) + 7) >> 4 } as u8;
                }
            }
        } else {
            let a = row(sy);
            for x in 0..w {
                dst[x] = a[x / fx];
            }
        }
    }
    (ow2, o)
}

#[inline(always)]
fn clamp(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

type V = [i32; 8];
#[inline(always)]
fn zip(a: V, b: V, f: impl Fn(i32, i32) -> i32) -> V {
    std::array::from_fn(|i| f(a[i], b[i]))
}
#[inline(always)]
fn map(a: V, f: impl Fn(i32) -> i32) -> V {
    std::array::from_fn(|i| f(a[i]))
}
#[inline(always)]
fn add(a: V, b: V) -> V {
    zip(a, b, |x, y| x.wrapping_add(y))
}
#[inline(always)]
fn sub(a: V, b: V) -> V {
    zip(a, b, |x, y| x.wrapping_sub(y))
}
#[inline(always)]
fn mul(a: V, k: i32) -> V {
    map(a, |x| x.wrapping_mul(k))
}

#[inline(always)]
fn pass(v: &[V; 8], shift: i32) -> [V; 8] {
    let z1 = mul(add(v[2], v[6]), 4433);
    let t2 = add(z1, mul(v[6], -15137));
    let t3 = add(z1, mul(v[2], 6270));
    let t0 = map(add(v[0], v[4]), |x| x << 13);
    let t1 = map(sub(v[0], v[4]), |x| x << 13);
    let (e0, e3, e1, e2) = (add(t0, t3), sub(t0, t3), add(t1, t2), sub(t1, t2));
    let (a0, a1, a2, a3) = (v[7], v[5], v[3], v[1]);
    let (z1, z2, z3, z4) = (add(a0, a3), add(a1, a2), add(a0, a2), add(a1, a3));
    let z5 = mul(add(z3, z4), 9633);
    let (z1, z2) = (mul(z1, -7373), mul(z2, -20995));
    let (z3, z4) = (add(mul(z3, -16069), z5), add(mul(z4, -3196), z5));
    let o0 = add(add(mul(a0, 2446), z1), z3);
    let o1 = add(add(mul(a1, 16819), z2), z4);
    let o2 = add(add(mul(a2, 25172), z2), z3);
    let o3 = add(add(mul(a3, 12299), z1), z4);
    let r = 1 << (shift - 1);
    let d = |x: V| map(x, |k| k.wrapping_add(r) >> shift);
    [d(add(e0, o3)), d(add(e1, o2)), d(add(e2, o1)), d(add(e3, o0)), d(sub(e3, o0)), d(sub(e2, o1)), d(sub(e1, o2)), d(sub(e0, o3))]
}

#[inline(always)]
fn turn(v: &[V; 8]) -> [V; 8] {
    std::array::from_fn(|i| std::array::from_fn(|j| v[j][i]))
}

fn idct8(co: &[i32; 64], last: usize, out: &mut [u8], st: usize) {
    if last == 0 {
        let v = clamp(((co[0] * 4 + 16) >> 5) + 128);
        for y in 0..8 {
            out[y * st..][..8].fill(v);
        }
        return;
    }
    let v: [V; 8] = std::array::from_fn(|i| co[8 * i..][..8].try_into().unwrap());
    let r = turn(&pass(&turn(&pass(&v, 11)), 18));
    for y in 0..8 {
        let d = &mut out[y * st..][..8];
        for x in 0..8 {
            d[x] = clamp(r[y][x] + 128);
        }
    }
}

fn idct4(c: &[i32; 64], out: &mut [u8], st: usize) {
    let f = |a: i32, b: i32, c2: i32, z: [i32; 4], sh: i32| -> [i32; 4] {
        let t0 = a << 14;
        let t2 = b * 15137 - c2 * 6270;
        let (p, m) = (t0 + t2, t0 - t2);
        let o0 = -z[0] * 1730 + z[1] * 11893 - z[2] * 17799 + z[3] * 8697;
        let o2 = -z[0] * 4176 - z[1] * 4926 + z[2] * 7373 + z[3] * 20995;
        let r = 1 << (sh - 1);
        [(p + o2 + r) >> sh, (m + o0 + r) >> sh, (m - o0 + r) >> sh, (p - o2 + r) >> sh]
    };
    let mut w = [[0i32; 8]; 4];
    for x in 0..8 {
        if x != 4 {
            let r = f(c[x], c[16 + x], c[48 + x], [c[56 + x], c[40 + x], c[24 + x], c[8 + x]], 12);
            for y in 0..4 {
                w[y][x] = r[y];
            }
        }
    }
    for y in 0..4 {
        let v = &w[y];
        let r = f(v[0], v[2], v[6], [v[7], v[5], v[3], v[1]], 19);
        for x in 0..4 {
            out[y * st + x] = clamp(r[x] + 128);
        }
    }
}

fn idct2(c: &[i32; 64], out: &mut [u8], st: usize) {
    let f = |a: i32, z: [i32; 4], sh: i32| -> [i32; 2] {
        let t = a << 15;
        let o = -z[0] * 5906 + z[1] * 6967 - z[2] * 10426 + z[3] * 29692;
        let r = 1 << (sh - 1);
        [(t + o + r) >> sh, (t - o + r) >> sh]
    };
    let mut w = [[0i32; 8]; 2];
    for x in [0, 1, 3, 5, 7] {
        let r = f(c[x], [c[56 + x], c[40 + x], c[24 + x], c[8 + x]], 13);
        w[0][x] = r[0];
        w[1][x] = r[1];
    }
    for y in 0..2 {
        let v = &w[y];
        let r = f(v[0], [v[7], v[5], v[3], v[1]], 20);
        out[y * st] = clamp(r[0] + 128);
        out[y * st + 1] = clamp(r[1] + 128);
    }
}

// ---------------------------------------------------------------- 編碼（4:4:4，標準表）
const QL: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56, 14, 17, 22, 29, 51, 87, 80, 62,
    18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113, 92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
const QC: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99, 47, 66, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];
const DL: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const DC: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const AL: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7D];
const AC: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
const AVL: &str = "0102030004110512213141061351610722711432 8191A1082342B1C11552D1F02433627282090A161718191A25262728292A3435363738393A434445464748494A535455565758595A636465666768696A737475767778797A838485868788898A92939495969798999AA2A3A4A5A6A7A8A9AAB2B3B4B5B6B7B8B9BAC2C3C4C5C6C7C8C9CAD2D3D4D5D6D7D8D9DAE1E2E3E4E5E6E7E8E9EAF1F2F3F4F5F6F7F8F9FA";
const AVC: &str = "0001020311040521310612415107617113223281081442 91A1B1C109233352F0156272D10A162434E125F11718191A262728292A35363738393A434445464748494A535455565758595A636465666768696A737475767778797A82838485868788898A92939495969798999AA2A3A4A5A6A7A8A9AAB2B3B4B5B6B7B8B9BAC2C3C4C5C6C7C8C9CAD2D3D4D5D6D7D8D9DAE2E3E4E5E6E7E8E9EAF2F3F4F5F6F7F8F9FA";

fn hex(s: &str) -> Vec<u8> {
    let d: Vec<u8> = s.chars().filter_map(|c| c.to_digit(16)).map(|v| v as u8).collect();
    d.chunks(2).map(|c| c[0] << 4 | c[1]).collect()
}

fn codes(cnt: &[u8; 16], vals: &[u8]) -> Vec<(u32, u32)> {
    let (mut t, mut c, mut k) = (vec![(0, 0); 256], 0u32, 0);
    for l in 0..16 {
        for _ in 0..cnt[l] {
            t[vals[k] as usize] = (c, l as u32 + 1);
            c += 1;
            k += 1;
        }
        c <<= 1;
    }
    t
}

fn fdct(v: &[V; 8], first: bool) -> [V; 8] {
    let (t0, t7, t1, t6) = (add(v[0], v[7]), sub(v[0], v[7]), add(v[1], v[6]), sub(v[1], v[6]));
    let (t2, t5, t3, t4) = (add(v[2], v[5]), sub(v[2], v[5]), add(v[3], v[4]), sub(v[3], v[4]));
    let (a0, a3, a1, a2) = (add(t0, t3), sub(t0, t3), add(t1, t2), sub(t1, t2));
    let sh = if first { 11 } else { 15 };
    let r = 1 << (sh - 1);
    let d = |x: V| map(x, |k| (k + r) >> sh);
    let e = |x: V| if first { map(x, |k| k << 2) } else { map(x, |k| (k + 2) >> 2) };
    let z = mul(add(a2, a3), 4433);
    let (z1, z2, z3, z4) = (add(t4, t7), add(t5, t6), add(t4, t6), add(t5, t7));
    let z5 = mul(add(z3, z4), 9633);
    let (z1, z2) = (mul(z1, -7373), mul(z2, -20995));
    let (z3, z4) = (add(mul(z3, -16069), z5), add(mul(z4, -3196), z5));
    [e(add(a0, a1)), d(add(add(mul(t7, 12299), z1), z4)), d(add(z, mul(a3, 6270))), d(add(add(mul(t6, 25172), z2), z3)),
     e(sub(a0, a1)), d(add(add(mul(t5, 16819), z2), z4)), d(add(z, mul(a2, -15137))), d(add(add(mul(t4, 2446), z1), z3))]
}

pub fn encode(a: &Img<u8>, quality: i32) -> Vec<u8> {
    let sc = if quality < 50 { 5000 / quality } else { 200 - 2 * quality };
    let qt: Vec<[i32; 64]> = [QL, QC].iter().map(|t| std::array::from_fn(|i| ((t[i] as i32 * sc + 50) / 100).clamp(1, 255))).collect();
    let (w, h) = (a.w, a.h);
    let mut o = vec![0xFF, 0xD8];
    o.extend(b"\xFF\xE0\x00\x10JFIF\0\x01\x01\0\0\x01\0\x01\0\0");
    for t in 0..2 {
        o.extend([0xFF, 0xDB, 0, 67, t as u8]);
        o.extend(ZZ.iter().map(|&z| qt[t][z] as u8));
    }
    o.extend([0xFF, 0xC0, 0, 17, 8, (h >> 8) as u8, h as u8, (w >> 8) as u8, w as u8, 3, 1, 0x11, 0, 2, 0x11, 1, 3, 0x11, 1]);
    let dv: Vec<u8> = (0..12).collect();
    let (avl, avc) = (hex(AVL), hex(AVC));
    for (id, c, v) in [(0u8, &DL, &dv), (0x10, &AL, &avl), (1, &DC, &dv), (0x11, &AC, &avc)] {
        let n = 19 + v.len();
        o.extend([0xFF, 0xC4, (n >> 8) as u8, n as u8, id]);
        o.extend(c.iter());
        o.extend(v.iter());
    }
    o.extend([0xFF, 0xDA, 0, 12, 3, 1, 0, 2, 0x11, 3, 0x11, 0, 63, 0]);
    let tab = [(codes(&DL, &dv), codes(&AL, &avl)), (codes(&DC, &dv), codes(&AC, &avc))];
    let (mut acc, mut n) = (0u64, 0u32);
    let mut pred = [0i32; 3];
    for by in 0..h.div_ceil(8) {
        for bx in 0..w.div_ceil(8) {
            let mut p = [[[0i32; 8]; 8]; 3];
            for y in 0..8 {
                let row = (by * 8 + y).min(h - 1) * w;
                for x in 0..8 {
                    let s = &a.d[(row + (bx * 8 + x).min(w - 1)) * 3..][..3];
                    let (r, g, b) = (s[0] as i32, s[1] as i32, s[2] as i32);
                    p[0][y][x] = ((19595 * r + 38470 * g + 7471 * b + 32768) >> 16) - 128;
                    p[1][y][x] = ((-11059 * r - 21709 * g + 32768 * b + 8421375) >> 16) - 128;
                    p[2][y][x] = ((32768 * r - 27439 * g - 5329 * b + 8421375) >> 16) - 128;
                }
            }
            for k in 0..3 {
                let t = (k > 0) as usize;
                let f = fdct(&turn(&fdct(&turn(&p[k]), true)), false);
                let mut z = [0i32; 64];
                for i in 0..64 {
                    let j = ZZ[i];
                    let (v, q) = (f[j / 8][j % 8], qt[t][j] * 8);
                    let m = (v.abs() + q / 2) / q;
                    z[i] = if v < 0 { -m } else { m };
                }
                let mut put = |v: u32, l: u32| {
                    acc |= (v as u64 & ((1u64 << l) - 1)) << (64 - n - l);
                    n += l;
                    while n >= 8 {
                        let b = (acc >> 56) as u8;
                        o.push(b);
                        if b == 0xFF {
                            o.push(0);
                        }
                        acc <<= 8;
                        n -= 8;
                    }
                };
                let bits = |v: i32| 32 - v.unsigned_abs().leading_zeros();
                let raw = |v: i32| if v < 0 { (v - 1) as u32 } else { v as u32 };
                let d = z[0] - pred[k];
                pred[k] = z[0];
                let l = bits(d);
                put(tab[t].0[l as usize].0, tab[t].0[l as usize].1);
                if l > 0 {
                    put(raw(d), l);
                }
                let mut run = 0;
                for &v in &z[1..] {
                    if v == 0 {
                        run += 1;
                        continue;
                    }
                    while run > 15 {
                        put(tab[t].1[0xF0].0, tab[t].1[0xF0].1);
                        run -= 16;
                    }
                    let l = bits(v);
                    let c = tab[t].1[(run << 4 | l) as usize];
                    put(c.0, c.1);
                    put(raw(v), l);
                    run = 0;
                }
                if run > 0 {
                    put(tab[t].1[0].0, tab[t].1[0].1);
                }
            }
        }
    }
    if n > 0 {
        let b = (acc >> 56) as u8 | (0xFFu32 >> n) as u8;
        o.push(b);
        if b == 0xFF {
            o.push(0);
        }
    }
    o.extend([0xFF, 0xD9]);
    o
}

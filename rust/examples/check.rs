//! 給 Python 比對用：check preview 工作.json | check brush 輸入夾 | check cache 資料夾 | check store 設定夾 照片夾
use comet_engine::{cache, comet::Params, img::*, movers::Lanes, npy, preview::Preview, seq::Sequence, sky::*, store, Ctl};
use serde_json::Value;
use std::sync::Arc;
fn save(a: &B, p: &str) { npy::write(p, &if a.c == 1 { vec![a.h, a.w] } else { vec![a.h, a.w, a.c] }, &a.d).unwrap() }
fn main() {
    comet_engine::full_speed(0);
    let a: Vec<String> = std::env::args().collect();
    match a[1].as_str() {
        "preview" => {
            let j: Value = serde_json::from_slice(&std::fs::read(&a[2]).unwrap()).unwrap();
            let s = |k: &str| j[k].as_str().unwrap();
            let mut q = Sequence::open(s("folder")).unwrap();
            q.from_cache(s("cache")).unwrap();
            let q = Arc::new(q);
            let m = npy::read(s("mask")).unwrap();
            let m = Arc::new(SkyMask::new(B { w: m.shape[1], h: m.shape[0], c: 1, d: m.data }));
            let mut l = Lanes::new();
            for r in npy::read(s("planes")).unwrap().f64s().chunks_exact(6) { l.entry(r[0] as usize).or_default().push([r[1], r[2], r[3], r[4], r[5]]); }
            let l = Arc::new(l);
            for (n, c) in j["cases"].as_array().unwrap().iter().enumerate() {
                let p: Params = serde_json::from_value(c["p"].clone()).unwrap();
                let t = std::time::Instant::now();
                let mut v = Preview::new(&q, &p, &m, Some(l.clone()), Ctl::none()).unwrap();
                for i in c["frames"].as_array().unwrap() {
                    let i = i.as_u64().unwrap() as usize;
                    save(&v.frame(i, true, Ctl::none()).unwrap(), &format!("{}/{n}_{i}.npy", s("dump")));
                    let t = std::time::Instant::now();
                    let end = (i + 16).min(p.end);
                    v.play(i + 1, end, Ctl::none(), |k, f| { if k == end { save(&f, &format!("{}/{n}_{i}_play.npy", s("dump"))); } Ok(()) }).unwrap();
                    print!("play {:.0} fps  ", (end - i) as f64 / t.elapsed().as_secs_f64());
                }
                println!("case {n} {:.2}s", t.elapsed().as_secs_f64());
            }
        }
        "brush" => {
            let r = |n: &str| npy::read(&format!("{}/{n}.npy", a[2])).unwrap();
            let (med, sky, d) = (r("med"), r("sky"), r("dabs").f64s());
            let mut sky = B { w: sky.shape[1], h: sky.shape[0], c: 1, d: sky.data };
            let p = Painter::new(&B { w: med.shape[1], h: med.shape[0], c: 3, d: med.data });
            for v in d.chunks_exact(5) { p.dab(&mut sky, v[0], v[1], v[2], v[3] > 0.0, v[4] > 0.0); }
            save(&sky, &format!("{}/brush.npy", a[2]));
        }
        "cache" => {
            let t = std::time::Instant::now();
            let mut q = Sequence::open(&a[2]).unwrap();
            q.analyze(Ctl::none()).unwrap();
            let n = Ctl::none();
            println!("reread {} {:.2}s total {}", q.reread, t.elapsed().as_secs_f64(), cache::total());
            let sc = q.scenes(5, n).unwrap();
            for &(x, y) in &sc {
                let (m, s, st) = q.find_sky(x, y, n).unwrap();
                println!("scene {x} {y} stars {st} stable {:?} planes {} mask {}", q.stable_range(x, y, &m, &s, n).unwrap(), q.find_planes(x, y, &s, n).unwrap().len(), s.tag());
            }
            println!("done {:.2}s", t.elapsed().as_secs_f64());
        }
        _ => {
            let mut st = store::Store::new(std::path::Path::new(&a[2]));
            let q = Sequence::open(&a[3]).unwrap();
            let v = st.data["folders"][&cache::norm(&a[3])]["scenes"].as_object().unwrap().clone();
            for k in v.keys() {
                let (x, y) = k.split_once('|').unwrap();
                let f = |n: &str| (0..q.files.len()).find(|&i| q.name(i) == n).unwrap();
                let s = (f(x), f(y));
                let d = st.scene(&q, s);
                let now = store::Saved { intro: 0., outro: 0., hold: 0., size: 1920, fps: "24".into(), codec: "x".into(), crf: 1 };
                let sv = store::saved(&d, &now);
                let p = store::timed(&store::params(&q, s, s, &d), &sv);
                println!("{k} {p:?} {sv:?}");
                let path = st.mask_path(&q.folder, k);
                println!("mask {} {:?}", path.display(), store::Store::load_mask(&path, q.full.gw * 4, q.full.gh * 4).map(|m| m.d.iter().filter(|&&v| v > 0).count()));
                st.put(&q, s, store::pack(&q, &p, &sv, d), false);
            }
            st.save();
        }
    }
}

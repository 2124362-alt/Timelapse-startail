//! 命令列。comet <工作.json>：讀設定、分析照片、輸出畫面或影片，並印出每一步花的時間。
use comet_engine::comet::{stack, still, work_scale, Comet, Params};
use comet_engine::img::*;
use comet_engine::movers::Lanes;
use comet_engine::seq::Sequence;
use comet_engine::sky::SkyMask;
use comet_engine::{npy, video, Ctl, Res};
use serde::Deserialize;
use std::sync::Arc;
use std::time::Instant;

#[derive(Deserialize, Default)]
#[serde(default)]
struct Job {
    folder: String,
    cache: String,              // Python 版的 .photos；空白就自己讀照片
    first: usize,
    last: Option<usize>,
    mask: String,               // 天空遮罩 .npy；空白就自動判斷
    planes: String,             // 飛機線段 .npy（張數, x0, y0, x1, y1, 半寬）
    scenes: bool,
    stable: bool,
    find_planes: bool,
    dump: String,               // 中間結果存成 .npy 的位置
    params: Option<Params>,
    scale: Option<usize>,
    stills: Vec<usize>,         // 各自獨立計算的單張
    full: bool,                 // 用原照片的解析度
    stack: Option<usize>,       // 整段疊成一張，地景用這一張
    frames: Vec<usize>,         // 從起點連續跑，只留這幾張
    video: String,
    size: usize,
    fps: String,
    codec: String,
    crf: i32,
    ffmpeg: String,
    workers: Option<usize>,
}

fn save(a: &B, path: &str) -> Res<()> { npy::write(path, &if a.c == 1 { vec![a.h, a.w] } else { vec![a.h, a.w, a.c] }, &a.d) }

fn main() {
    comet_engine::full_speed(0);
    if let Err(e) = work() {
        eprintln!("錯誤：{e}");
        std::process::exit(1);
    }
}

fn work() -> Res<()> {
    let arg = std::env::args().nth(1).ok_or("用法：comet <工作.json>")?;
    let j: Job = serde_json::from_str(&std::fs::read_to_string(&arg).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let mut t = Instant::now();
    let mut lap = |n: &str| { println!("time {n} {:.3}", t.elapsed().as_secs_f64()); t = Instant::now(); };
    let mut q = Sequence::open(&j.folder)?;
    if j.cache.is_empty() { q.disk = None; q.analyze(Ctl::none())? } else { q.from_cache(&j.cache)? }
    lap("open");
    let dump = |n: &str| format!("{}/{n}.npy", j.dump);
    let on = !j.dump.is_empty();
    if on && j.cache.is_empty() {
        let l: Vec<u8> = q.low.iter().flat_map(|a| a.d.clone()).collect();
        npy::write(&dump("low"), &[q.low.len(), q.low[0].h, q.low[0].w, 3], &l)?;
        save(&q.color(q.files.len() / 2, &q.full, false)?, &dump("preview"))?;
    }
    if j.scenes { println!("scenes {:?}", q.scenes(5, Ctl::none())?); lap("scenes"); }
    let last = j.last.unwrap_or(q.files.len() - 1);
    let mut med = None;
    let mask = if j.mask.is_empty() {
        let (m, s, stars) = q.find_sky(j.first, last, Ctl::none())?;
        lap("sky");
        println!("stars {stars}");
        if on { save(&m, &dump("med"))?; save(&s.sky, &dump("sky"))?; }
        med = Some(m);
        s
    } else {
        let a = npy::read(&j.mask)?;
        SkyMask::new(B { w: a.shape[1], h: a.shape[0], c: 1, d: a.data })
    };
    if on { npy::write(&dump("sdf"), &[mask.sdf.h, mask.sdf.w], &mask.sdf.d)?; }
    if let (true, Some(m)) = (j.stable, &med) { t0(&mut lap); println!("stable {:?}", q.stable_range(j.first, last, m, &mask, Ctl::none())?); lap("stable"); }
    let mut planes: Option<Lanes> = None;
    if j.find_planes {
        let l = q.find_planes(j.first, last, &mask, Ctl::none())?;
        lap("planes");
        println!("planes frames {}", l.len());
        let rows = comet_engine::movers::rows(&l);
        if on { npy::write(&dump("planes"), &[rows.len() / 6, 6], &rows)?; }
        planes = Some(l);
    }
    if !j.planes.is_empty() {
        let mut l = Lanes::new();
        for r in npy::read(&j.planes)?.f64s().chunks_exact(6) { l.entry(r[0] as usize).or_default().push([r[1], r[2], r[3], r[4], r[5]]); }
        planes = Some(l);
    }
    let q = Arc::new(q);
    let Some(p) = &j.params else { return Ok(()) };
    let s = j.scale.unwrap_or(work_scale(q.src, p));
    let n = j.workers.unwrap_or(6);
    t0(&mut lap);
    let planes = planes.map(Arc::new);
    let make = |p: &Params| if j.full { Comet::full(&q, p, &mask, planes.clone(), Ctl::none()) } else { Comet::new(&q, p, &mask, planes.clone(), s, Ctl::none()) };
    if let Some(i) = j.stack {
        save(&stack(&make(&p.stacked())?, i, n, Ctl::none())?, &dump("stack"))?;
        lap("stack");
    }
    let c = make(p)?;
    lap("setup");
    for &i in &j.stills { save(&still(&c, i, n, Ctl::none())?, &dump(&format!("still_{i}")))?; }
    if !j.stills.is_empty() { lap("stills"); }
    if let Some(&end) = j.frames.iter().max() {
        c.run(p.start, end, n, |i| j.frames.contains(&i), Ctl::none(), |i, o| save(&o, &dump(&format!("frame_{i}"))))?;
        lap("frames");
    }
    if !j.video.is_empty() {
        video::export(&q, &c, p, j.size, &j.video, &j.fps, &j.codec, j.crf, &j.ffmpeg, n, Ctl::none())?;
        lap("video");
    }
    Ok(())
}

fn t0(lap: &mut impl FnMut(&str)) { lap("other"); }

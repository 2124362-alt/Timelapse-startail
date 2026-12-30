//! 主視窗。
pub mod canvas;
pub mod look;
pub mod worker;

use crate::comet::{out_size, photo_size, stack, still, work_scale, Comet, Params};
use crate::img::B;
use crate::movers::Lanes;
use crate::photo::Geometry;
use crate::seq::Sequence;
use crate::sky::{Painter, SkyMask};
use crate::store::{self, Saved, Scene, Store};
use crate::{cache, jpeg, video, Res, CANCELLED};
use canvas::Canvas;
use egui::*;
use look::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use worker::*;

pub const NAME: &str = "彗星星軌";
const EMPTY: &str = "把縮時照片的資料夾拖進來，或按右上角「選擇資料夾」";
const NO_FFMPEG: &str = "找不到 ffmpeg.exe，沒辦法輸出影片。請把 ffmpeg.exe 放在程式旁邊。";
const WORKERS: usize = 6;
const FULL_WORKERS: usize = 4; // 原始解析度一張就要 100 多 MB

pub fn duration(s: f64) -> String {
    let s = (s + 0.5) as u64;
    if s < 60 { format!("{s} 秒") } else { format!("{} 分 {:02} 秒", s / 60, s % 60) }
}

/// 一個場景分析好的東西。
#[derive(Clone)]
pub struct Info {
    pub painter: Arc<Painter>,
    pub auto: Arc<SkyMask>,
    pub mask: Arc<SkyMask>,
    pub edited: bool,
    pub on_disk: Option<Arc<SkyMask>>,
    pub stars: bool,
    pub stable: (usize, usize, usize),
    pub planes: Option<Arc<Lanes>>,
    pub seen: Option<Arc<SkyMask>>, // 找飛機時用的天空範圍
}

impl Info {
    /// 還沒找過飛機，或找過之後天空範圍又多了一塊。
    fn stale(&self) -> bool {
        let Some(s) = self.seen.as_ref().filter(|_| self.planes.is_some()) else { return true };
        let n = self.mask.sky.d.iter().zip(&s.sky.d).filter(|(&a, &b)| a != 0 && b == 0).count();
        n as f64 > 0.002 * s.sky.d.len() as f64
    }
    /// （背景執行）需要時才找，找過就沿用。
    fn find(&mut self, q: &Sequence, s: Scene, t: &Tell) -> Res<()> {
        if self.stale() {
            let l = t.stage("尋找飛機和衛星", false, |c| q.find_planes(s.0, s.1, &self.mask, c))?;
            (self.planes, self.seen) = (Some(Arc::new(l)), Some(self.mask.clone()));
        }
        Ok(())
    }
}

type Json = serde_json::Map<String, serde_json::Value>;
pub struct Job { scene: Scene, own: Option<Json>, path: Res<String> }

pub enum Out {
    Opened(Arc<Sequence>, Vec<Scene>, Scene, Info),
    Prepared(Scene, Info),
    Planes(Info),
    Exported(String),
    Queued(Vec<Job>, bool, usize),
}

enum Kind { Open, Scene(Scene), Planes, Export }
pub enum Ask { Error(String), Done { text: String, file: Option<String>, dir: Option<String> }, Queue { rows: Vec<(Scene, String, [String; 2], bool)>, folder: String, all: bool }, Quit }

pub struct App {
    post: Post,
    rx: Receiver<Msg>,
    preview: PreviewThread,
    pub store: Store,
    dir: PathBuf,
    pub q: Option<Arc<Sequence>>,
    pub scenes: Vec<Scene>,
    pub scene: Scene,
    pub info: Option<Info>,
    ready: HashMap<Scene, Info>,
    pub p: Params,
    pub s: Saved,
    pub t: usize,
    pub source: bool,
    pub playing: bool,
    pub canvas: Canvas,
    task: Option<(Task, Kind)>,
    pub ask: Option<Ask>,
    pub status: String,
    busy: Option<(usize, usize)>,
    later: Option<Instant>,
    saver: Option<Instant>,
    notice: String,
    nvenc: Option<bool>, // None = 還在檢查
    cached: u64,
    pub ffmpeg: Option<String>,
    quit: bool,
    pub shown: usize,       // 收到幾次靜態畫面（測試用）
    pub last_shown: Option<usize>,
    pub headless: bool,     // 測試時不開系統視窗
    pub opened: Vec<String>,
}

fn ready_scene(q: &Sequence, s: Scene, saved: &Json, dir: &Path, t: &Tell) -> Res<Info> {
    let (med, auto, stars) = t.stage("分離天空與地景", false, |c| q.find_sky(s.0, s.1, c))?;
    let auto = Arc::new(auto);
    let old = saved.get("mask").and_then(|v| v.as_bool()).unwrap_or(false)
        .then(|| Store::load_mask(&Store::new(dir).mask_path(&q.folder, &store::key(q, s)), auto.sky.w, auto.sky.h)).flatten()
        .map(|m| Arc::new(SkyMask::new(m)));
    let edited = old.is_some();
    let mask = old.unwrap_or_else(|| auto.clone());
    let stable = t.stage("檢查相機位置", false, |c| q.stable_range(s.0, s.1, &med, &mask, c))?;
    let mut i = Info { painter: Arc::new(Painter::new(&med)), auto, on_disk: Some(mask.clone()), mask, edited, stars, stable, planes: None, seen: None };
    if saved.get("params").and_then(|p| p.get("clean")).and_then(|v| v.as_bool()).unwrap_or(false) { i.find(q, s, t)?; }
    Ok(i)
}

fn video_tag(s: &Saved) -> String { format!("_{}_{}", if s.size == 3840 { "4K" } else { "1080p" }, s.fps) }

fn out_path(q: &Sequence, scenes: &[Scene], s: Scene, p: &Params, tail: &str, folder: Option<&str>) -> String {
    let base = PathBuf::from(std::path::absolute(&q.folder).unwrap_or_else(|_| q.folder.clone().into()));
    let i = scenes.iter().position(|&x| x == s).unwrap_or(0);
    let part = if scenes.len() > 1 && i + 1 < scenes.len() { format!("_場景{}", i + 1) } else { String::new() };
    let kind = if p.infinite { "累積星軌" } else { "彗星尾巴" };
    let name = base.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let dir = folder.map(PathBuf::from).unwrap_or_else(|| base.parent().unwrap_or(&base).to_path_buf());
    dir.join(format!("{name}{part}_{kind}{}{tail}", if p.aspect == "9:16" { "_直式" } else { "" })).to_string_lossy().to_string()
}

/// 檔名已經有人用時加上 (2)、(3)…，不覆蓋原本的檔案。
fn free_name(path: &str) -> String {
    let (stem, ext) = path.rsplit_once('.').unwrap_or((path, "mp4"));
    let mut o = path.to_string();
    let mut k = 2;
    while Path::new(&o).exists() { o = format!("{stem} ({k}).{ext}"); k += 1; }
    o
}

fn render(q: &Arc<Sequence>, s: Scene, mut i: Info, p: &Params, v: &Saved, ffmpeg: &str, out: &str, t: &Tell) -> Res<()> {
    if p.clean { i.find(q, s, t)?; }
    let c = t.stage("準備輸出", false, |c| Comet::new(q, p, &i.mask, i.planes.clone(), work_scale(q.src, p), c))?;
    t.stage("輸出影片", true, |k| video::export(q, &c, p, v.size, out, &v.fps, &v.codec, v.crf, ffmpeg, WORKERS, k))
}

fn save_still(a: &B, path: &str) -> Res<()> {
    let low = path.to_lowercase();
    if low.ends_with(".jpg") || low.ends_with(".jpeg") { return std::fs::write(path, jpeg::encode(a, 96)).map_err(|e| e.to_string()); }
    image::save_buffer(path, &a.d, a.w as u32, a.h as u32, image::ColorType::Rgb8).map_err(|e| e.to_string())
}

impl App {
    pub fn new(dir: &Path) -> App {
        let (tx, rx) = std::sync::mpsc::channel();
        let post = Post { tx, ctx: Arc::new(OnceLock::new()) };
        let ffmpeg = video::find_ffmpeg();
        if let Some(f) = ffmpeg.clone() {
            let post = post.clone();
            std::thread::spawn(move || post.send(Msg::Nvenc(video::has_nvenc(&f))));
        }
        App { preview: PreviewThread::new(post.clone()), post, rx, store: Store::new(dir), dir: dir.into(), q: None, scenes: vec![], scene: (0, 0), info: None,
              ready: HashMap::new(), p: Params::default(), t: 0, source: false, playing: false, canvas: Canvas::new(EMPTY),
              s: Saved { intro: 0.0, outro: 3.0, hold: 1.0, size: 3840, fps: "29.97".into(), codec: "libx264".into(), crf: 16, full: true },
              task: None, ask: None, status: String::new(), busy: None, later: None, saver: None, notice: String::new(), nvenc: None,
              cached: cache::total(), ffmpeg, quit: false, shown: 0, last_shown: None, headless: false, opened: vec![] }
    }

    pub fn idle(&self) -> bool { self.task.is_none() && self.later.is_none() && self.busy.is_none() }
    pub fn working(&self) -> bool { self.task.is_some() }
    pub fn marks(&self) -> Vec<usize> {
        let p = &self.p;
        let mut m = vec![];
        if p.intro > 0 { m.push(p.begin()); }
        if p.outro_len > 0 && !(p.outro == "full" && p.infinite) { m.push(p.end - p.outro_len); }
        m
    }
    fn view(&self) -> Option<View> {
        let (q, i) = (self.q.clone()?, self.info.as_ref()?);
        Some(View { q, p: self.p.clone(), sky: i.mask.clone(), planes: if self.p.clean { i.planes.clone() } else { None } })
    }
    fn geometry(&self) -> Option<Geometry> { Some(Geometry::new(self.q.as_ref()?.src, &self.p.aspect, self.p.crop, self.p.cropx)) }

    // ---------------------------------------------------------------- 開啟照片
    pub fn open(&mut self, folder: &str) {
        if self.working() { return; }
        self.save();
        self.stop_play();
        self.preview.ask(Req::Release);
        self.canvas.clear("正在讀取照片…");
        let (folder, dir) = (folder.to_string(), self.dir.clone());
        self.start(Kind::Open, "讀取照片", move |t| {
            let mut q = Sequence::open(&folder)?;
            t.stage("讀取照片", false, |c| q.analyze(c))?;
            let mut scenes = t.stage("分辨場景", false, |c| q.scenes(5, c))?;
            let st = Store::new(&dir);
            let big = *scenes.iter().rev().max_by_key(|s| s.1 - s.0).unwrap();
            if scenes.len() > 1 { scenes.push((0, q.files.len() - 1)); }
            let was = st.picked(&q.folder);
            let pick = scenes.iter().copied().find(|&s| Some(store::key(&q, s)) == was).unwrap_or(big);
            let info = ready_scene(&q, pick, &st.scene(&q, pick), &dir, t)?;
            Ok(Out::Opened(Arc::new(q), scenes, pick, info))
        });
    }

    pub fn pick_scene(&mut self, s: Scene) {
        if self.working() || s == self.scene { return; }
        self.save();
        self.stop_play();
        self.later = None;
        let old = std::mem::replace(&mut self.scene, s);
        if let Some(i) = self.ready.get(&s).cloned() { return self.use_scene(s, i, true); }
        let q = self.q.clone().unwrap();
        let (saved, dir) = (self.store.scene(&q, s), self.dir.clone());
        self.start(Kind::Scene(old), "分離天空與地景", move |t| Ok(Out::Prepared(s, ready_scene(&q, s, &saved, &dir, t)?)));
    }

    /// 把介面切到這個場景：套用它自己的天空範圍和設定。
    /// same = 同一個資料夾裡換場景，解析度、每秒張數、編碼、畫質照現在的，不換成那個場景以前存的。
    fn use_scene(&mut self, s: Scene, info: Info, same: bool) {
        let q = self.q.clone().unwrap();
        let saved = self.store.scene(&q, s);
        let (a, b, mid) = info.stable;
        let mut p = store::params(&q, s, (a, b), &saved);
        if q.src.0 < 3000 { self.s.size = 1920; }
        let new = store::saved(&saved, &self.s);
        let old = std::mem::replace(&mut self.s, new);
        if same { (self.s.size, self.s.fps, self.s.codec, self.s.crf) = (old.size, old.fps, old.codec, old.crf); }
        self.no_nvenc();
        p.margin = p.margin.round();
        let mut m = vec![];
        if self.scenes.len() > 1 {
            m.push(format!("這個資料夾有 {} 個不同場景，已經分開，各有自己的天空範圍。可以一個一個輸出，也可以按「多個場景一次輸出」。", self.scenes.len() - 1));
        }
        if a > s.0 || b < s.1 {
            let t: Vec<String> = [(a > s.0).then(|| format!("前 {} 張", a - s.0)), (b < s.1).then(|| format!("最後 {} 張", s.1 - b))].into_iter().flatten().collect();
            m.push(format!("{}的相機位置和其他張不同，{}", t.join("、"), if (p.start, p.end) == (a, b) { "已經略過。想保留的話可以改下面的張數。".into() }
                           else { format!("建議用第 {} 到 {} 張，星軌才不會錯位。", a + 1, b + 1) }));
        }
        if mid > 0 { m.push(format!("中間有 {mid} 張的相機位置偏移，那幾張的星軌可能會錯位。")); }
        if !info.stars { m.push("這段幾乎看不到星星，天空範圍是依輪廓判斷的，請檢查一下。".into()); }
        if let Some(f) = q.skipped.first() {
            m.push(format!("略過 {} 個不是同一組編號的檔案：{f}{}。", q.skipped.len(), if q.skipped.len() > 1 { " 等" } else { "" }));
        }
        self.notice = m.join("\n");
        self.t = (p.start + 2 * p.tail).min((p.start + p.end) / 2);
        self.p = p;
        self.canvas.scene(Geometry::new(q.src, &self.p.aspect, self.p.crop, self.p.cropx), &info.mask, info.painter.clone());
        self.ready.insert(s, info.clone());
        (self.scene, self.info) = (s, Some(info));
        self.changed();
    }

    // ---------------------------------------------------------------- 參數
    /// 任何設定改變之後：換算秒數、更新構圖、稍後重算預覽並存檔。
    pub fn changed(&mut self) {
        if self.q.is_none() { return; }
        let most = ((self.p.end - self.p.start) as f64 / store::rate(&self.s.fps) * 10.0).floor() / 10.0;
        self.s.intro = self.s.intro.min(most);
        self.p = store::timed(&self.p, &self.s);
        let g = self.geometry().unwrap();
        self.canvas.frame(g);
        self.schedule();
    }
    pub fn schedule(&mut self) {
        if self.q.is_none() { return; }
        self.stop_play();
        self.later = Some(Instant::now() + Duration::from_millis(120));
        self.saver = Some(Instant::now() + Duration::from_millis(800));
    }
    /// 兩端至少差一張，動到哪邊就讓另一邊讓開。
    pub fn set_range(&mut self, a: usize, b: usize, moved_a: bool) {
        let (lo, hi) = self.scene;
        let (mut a, mut b) = (a.clamp(lo, hi), b.clamp(lo, hi));
        if a >= b {
            if moved_a { a = a.min(hi - 1); b = a + 1 } else { b = b.max(lo + 1); a = b - 1 }
        }
        (self.p.start, self.p.end) = (a, b);
        self.changed();
    }
    pub fn set_clean(&mut self, on: bool) {
        self.p.clean = on;
        if on && self.info.as_ref().is_some_and(|i| i.stale()) { return self.find_planes(); }
        self.changed();
    }
    fn find_planes(&mut self) {
        self.stop_play();
        self.later = None;
        let (q, s, mut i) = (self.q.clone().unwrap(), self.scene, self.info.clone().unwrap());
        self.start(Kind::Planes, "尋找飛機和衛星", move |t| { i.find(&q, s, t)?; Ok(Out::Planes(i)) });
    }
    fn set_sky(&mut self, m: Arc<SkyMask>, edited: bool) {
        if let Some(i) = &mut self.info {
            (i.mask, i.edited) = (m, edited);
            self.ready.insert(self.scene, i.clone());
        }
        self.schedule();
    }
    fn painted(&mut self) { if let Some(m) = self.canvas.mask.clone() { self.set_sky(Arc::new(SkyMask::new(m)), true); } }
    pub fn undo(&mut self) { if !self.working() && self.canvas.undo() { self.painted(); } }
    pub fn auto_sky(&mut self) {
        let Some(a) = self.info.as_ref().map(|i| i.auto.clone()) else { return };
        self.canvas.remember(); // 可以用「復原」拿回手動修改的版本
        self.canvas.set_mask(&a.sky);
        self.canvas.editing = true;
        self.set_sky(a, false);
    }
    pub fn edit(&mut self, on: bool) {
        self.canvas.editing = on;
        if !on && !self.working() && self.p.clean && self.info.as_ref().is_some_and(|i| i.stale()) { self.find_planes(); }
    }

    // ---------------------------------------------------------------- 預覽
    fn refresh(&mut self) {
        if self.working() { return; }
        if let Some(v) = self.view() {
            self.busy = Some((0, 0));
            self.preview.ask(if self.source { Req::Source(v, self.t) } else { Req::Still(v, self.t) });
        }
    }
    pub fn seek(&mut self, t: usize) {
        let t = t.clamp(self.scene.0, self.scene.1);
        if t != self.t { self.t = t; self.schedule(); }
    }
    pub fn toggle_play(&mut self) {
        if self.playing {
            self.stop_play();
            self.refresh();
        } else if let (Some(v), false) = (self.view(), self.working()) {
            self.playing = true;
            self.later = None;
            self.preview.ask(Req::Play(v, self.t, store::rate(&self.s.fps)));
        }
    }
    fn stop_play(&mut self) {
        if std::mem::take(&mut self.playing) { self.preview.ask(Req::Stop); }
    }

    // ---------------------------------------------------------------- 長工作
    fn start(&mut self, k: Kind, text: &str, f: impl FnOnce(&Tell) -> Res<Out> + Send + 'static) {
        self.status = format!("{text}…");
        self.busy = Some((0, 0));
        self.task = Some((Task::new(self.post.clone(), f), k));
    }
    pub fn cancel(&mut self) {
        if let Some((t, _)) = &self.task { t.cancel(); self.status = "正在取消…".into(); }
    }
    fn finish(&mut self, r: Res<Out>) {
        let Some((t, kind)) = self.task.take() else { return };
        drop(t);
        crate::POOL.trim();
        self.busy = None;
        self.status.clear();
        match r {
            Ok(Out::Opened(q, scenes, s, i)) => {
                self.store.data.insert("last".into(), serde_json::json!(q.folder));
                (self.q, self.scenes, self.cached) = (Some(q), scenes, cache::total());
                self.ready.clear();
                self.canvas.editing = false;
                self.use_scene(s, i, false);
            }
            Ok(Out::Prepared(s, i)) => self.use_scene(s, i, true),
            Ok(Out::Planes(i)) => { self.ready.insert(self.scene, i.clone()); self.info = Some(i); self.changed(); }
            Ok(Out::Exported(f)) => {
                self.refresh();
                let mb = std::fs::metadata(&f).map_or(0.0, |m| m.len() as f64 / 1e6);
                let p = Path::new(&f);
                self.ask = Some(Ask::Done { text: format!("完成：{}\n{mb:.0} MB", p.file_name().unwrap_or_default().to_string_lossy()),
                                            dir: p.parent().map(|d| d.to_string_lossy().to_string()), file: Some(f) });
            }
            Ok(Out::Queued(jobs, stopped, n)) => self.queued(jobs, stopped, n),
            Err(e) => {
                match kind {                                     // 取消或失敗：回到原本的狀態
                    Kind::Scene(old) => self.scene = old,
                    Kind::Planes => self.p.clean = false,
                    Kind::Open if self.q.is_none() => self.canvas.clear(EMPTY),
                    _ => {}
                }
                self.refresh();
                if e == CANCELLED { self.status = e } else { self.ask = Some(Ask::Error(e)) }
            }
        }
    }

    // ---------------------------------------------------------------- 輸出
    fn begin_export(&mut self) {
        self.save();
        self.stop_play();
        self.later = None;
        self.preview.ask(Req::Release); // 把記憶體讓給 4K 處理
    }
    pub fn export_name(&self) -> String { out_path(self.q.as_ref().unwrap(), &self.scenes, self.scene, &self.p, &format!("{}.mp4", video_tag(&self.s)), None) }
    pub fn start_export(&mut self, out: &str) {
        let Some(ff) = self.ffmpeg.clone() else { self.ask = Some(Ask::Error(NO_FFMPEG.into())); return };
        self.begin_export();
        let (q, s, i, p, v) = (self.q.clone().unwrap(), self.scene, self.info.clone().unwrap(), self.p.clone(), self.s.clone());
        let out = if out.to_lowercase().ends_with(".mp4") { out.to_string() } else { format!("{out}.mp4") };
        self.start(Kind::Export, "輸出影片", move |t| { render(&q, s, i, &p, &v, &ff, &out, t)?; Ok(Out::Exported(out)) });
    }
    /// 把目前這張存成照片。
    pub fn start_still(&mut self, out: &str) { self.start_photo(out, false); }
    /// 整段疊成一張星軌照片，地景用目前這張。
    pub fn start_stack(&mut self, out: &str) { self.start_photo(out, true); }
    fn start_photo(&mut self, out: &str, all: bool) {
        self.begin_export();
        let (q, s, mut i, p, n) = (self.q.clone().unwrap(), self.scene, self.info.clone().unwrap(), if all { self.p.stacked() } else { self.p.clone() }, self.t);
        let full = self.s.full;
        let out = if Path::new(out).extension().is_none() { format!("{out}.jpg") } else { out.to_string() };
        self.start(Kind::Export, "製作照片", move |t| {
            if p.clean { i.find(&q, s, t)?; }
            let c = t.stage("準備照片", false, |k| {
                if full { Comet::full(&q, &p, &i.mask, i.planes.clone(), k) } else { Comet::new(&q, &p, &i.mask, i.planes.clone(), work_scale(q.src, &p), k) }
            })?;
            let w = if full { FULL_WORKERS } else { WORKERS };
            let a = if all { t.stage("疊星軌", true, |k| stack(&c, n, w, k))? } else { t.stage("製作照片", true, |k| still(&c, n, w, k))? };
            drop(c);
            t.stage("儲存照片", false, |_| save_still(&a, &out))?;
            Ok(Out::Exported(out))
        });
    }
    pub fn queue(&mut self) {
        if self.ffmpeg.is_none() { self.ask = Some(Ask::Error(NO_FFMPEG.into())); return; }
        self.save();
        let q = self.q.clone().unwrap();
        let now = self.store.scene(&q, self.scene);
        let rows = self.scenes[..self.scenes.len() - 1].iter().enumerate().map(|(i, &s)| {
            let own = self.store.scene(&q, s);
            let mut long = true;
            // 直接列出會用的規格，輸出前就看得出對不對
            let text = [false, true].map(|all| {
                let st = store::queued(&own, &now, all);
                let v = store::saved(&st, &self.s);
                let p = store::timed(&store::params(&q, s, s, &st), &v);
                let sec = (p.end - p.start + 1 + p.hold) as f64 / store::rate(&v.fps);
                long = (p.end - p.start + 1) as f64 / store::rate(&v.fps) >= 1.0; // 太短的場景預設不勾，定格的時間不算
                format!("第 {}–{} 張 · {sec:.1} 秒 · {} {} fps\n{} · {}{}", p.start + 1, p.end + 1, if v.size == 3840 { "4K" } else { "1080p" }, v.fps,
                    if p.infinite { "尾巴不變淡".into() } else { format!("尾巴 {} 張", p.tail) },
                    if p.glow > 0.0 { format!("光暈 {:.0}%", p.glow * 100.0) } else { "沒有光暈".into() },
                    match p.outro.as_str() { "shrink" => " · 結尾收回成星點", "full" => " · 結尾累積成星軌", _ => "" })
            });
            (s, format!("場景 {}", i + 1), text, long)
        }).collect();
        let base = std::path::absolute(&q.folder).unwrap_or_default();
        self.ask = Some(Ask::Queue { rows, folder: base.parent().unwrap_or(&base).to_string_lossy().to_string(), all: true });
    }
    /// all = 全部套用目前畫面的設定；否則調整過的場景用自己的效果。
    pub fn start_queue(&mut self, picked: Vec<Scene>, folder: String, all: bool) {
        let Some(ff) = self.ffmpeg.clone() else { return };
        self.begin_export();
        let q = self.q.clone().unwrap();
        let now = self.store.scene(&q, self.scene);
        let jobs: Vec<(Scene, Json, bool)> = picked.iter().map(|&s| {
            let own = self.store.scene(&q, s);
            (s, store::queued(&own, &now, all), !own.contains_key("params"))
        }).collect();
        let (ready, scenes, dir, base) = (self.ready.clone(), self.scenes.clone(), self.dir.clone(), self.s.clone());
        self.start(Kind::Export, "輸出影片", move |t| {
            let (mut out, n) = (vec![], jobs.len());
            for (k, (s, st, new)) in jobs.into_iter().enumerate() {
                let no = scenes.iter().position(|&x| x == s).unwrap() + 1;
                let t = Tell { post: t.post, stop: t.stop, head: format!("（{}/{n}）場景 {no}：", k + 1) };
                let r = (|| -> Res<(String, Params, Saved)> {
                    let i = match ready.get(&s) { Some(i) => i.clone(), None => ready_scene(&q, s, &st, &dir, &t)? };
                    let v = store::saved(&st, &base);
                    let p = store::timed(&store::params(&q, s, (i.stable.0, i.stable.1), &st), &v);
                    let path = free_name(&out_path(&q, &scenes, s, &p, &format!("{}.mp4", video_tag(&v)), Some(&folder)));
                    render(&q, s, i, &p, &v, &ff, &path, &t)?;
                    Ok((path, p, v))
                })();
                match r {
                    Err(e) if e == CANCELLED => return Ok(Out::Queued(out, true, n)),
                    Err(e) => out.push(Job { scene: s, own: None, path: Err(e) }), // 一個場景失敗，其他照跑
                    // 記下這次用的設定，之後打開這個場景看到的就是輸出的樣子
                    Ok((f, p, v)) => out.push(Job { scene: s, own: new.then(|| store::pack(&q, &p, &v, st)), path: Ok(f) }),
                }
            }
            Ok(Out::Queued(out, false, n))
        });
    }
    fn queued(&mut self, jobs: Vec<Job>, stopped: bool, n: usize) {
        let q = self.q.clone().unwrap();
        for j in &jobs { if let Some(v) = &j.own { self.store.put(&q, j.scene, v.clone(), false); } }
        self.store.save();
        self.refresh();
        let good: Vec<&String> = jobs.iter().filter_map(|j| j.path.as_ref().ok()).collect();
        let mut t = vec![format!("{} {} / {n} 個場景", if stopped { "已取消，完成了" } else { "完成" }, good.len())];
        for f in &good {
            t.push(format!("{}（{:.0} MB）", Path::new(f).file_name().unwrap_or_default().to_string_lossy(), std::fs::metadata(f).map_or(0.0, |m| m.len() as f64 / 1e6)));
        }
        for j in &jobs { if let Err(e) = &j.path { t.push(format!("場景 {} 失敗：{e}", self.scenes.iter().position(|&s| s == j.scene).unwrap_or(0) + 1)); } }
        let dir = good.first().and_then(|f| Path::new(f).parent()).map(|d| d.to_string_lossy().to_string());
        self.ask = Some(Ask::Done { text: t.join("\n"), file: None, dir });
    }

    // ---------------------------------------------------------------- 儲存
    pub fn save(&mut self) {
        self.saver = None;
        let (Some(q), Some(i)) = (self.q.clone(), self.info.as_mut()) else { return };
        if !self.ready.contains_key(&self.scene) { return; }
        let mut v = store::pack(&q, &self.p, &self.s, self.store.scene(&q, self.scene));
        if !i.edited { v.shift_remove("mask"); }
        else if !i.on_disk.as_ref().is_some_and(|d| Arc::ptr_eq(d, &i.mask)) {      // 這份修改還沒寫進檔案
            if Store::save_mask(&self.store.mask_path(&q.folder, &store::key(&q, self.scene)), &i.mask.sky) {
                v.insert("mask".into(), true.into());
                i.on_disk = Some(i.mask.clone());
                self.ready.insert(self.scene, i.clone());
            }
        }
        self.store.put(&q, self.scene, v, true);
        self.store.save();
    }

    /// 這台電腦不能用 NVIDIA 編碼時，改用一般的 H.264。
    fn no_nvenc(&mut self) { if self.nvenc == Some(false) && self.s.codec == "h264_nvenc" { self.s.codec = "libx264".into(); } }

    fn launch(&mut self, path: &str) {
        if self.headless { self.opened.push(path.into()); return; }
        let _ = std::process::Command::new("explorer").arg(path).spawn();
    }

    // ---------------------------------------------------------------- 每一格畫面
    fn messages(&mut self, ctx: &Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Image { img, i, play } => {
                    if self.q.is_none() || matches!(self.task, Some((_, Kind::Open))) || (play && !self.playing) { continue; }
                    self.canvas.image(ctx, &img);
                    if play { self.t = i } else { self.shown += 1; self.last_shown = Some(i); }
                }
                Msg::Busy(t, k, n) if self.task.is_none() => { self.busy = Some((k, n)); self.status = format!("{t}…") + &if n > 0 { format!(" {k}/{n}") } else { String::new() }; }
                Msg::Busy(..) => {}
                Msg::Idle(no) => if no == self.preview.latest() && self.task.is_none() && self.later.is_none() { self.busy = None; self.status.clear(); },
                Msg::Ended => self.playing = false,
                Msg::PreviewError(e) => { self.playing = false; if self.task.is_none() { self.busy = None; self.status = format!("預覽失敗：{e}"); } }
                Msg::Progress(t, k, n) => if let Some((x, _)) = &self.task {
                    if !x.stop.load(std::sync::atomic::Ordering::Relaxed) { self.busy = Some((k, n)); self.status = format!("{t}…") + &if n > 0 { format!(" {k}/{n}") } else { String::new() }; }
                },
                Msg::Done(r) => self.finish(r),
                Msg::Nvenc(ok) => { self.nvenc = Some(ok); self.no_nvenc(); }
            }
        }
        let now = Instant::now();
        if self.later.is_some_and(|t| t <= now) { self.later = None; self.refresh(); }
        if self.saver.is_some_and(|t| t <= now) && self.task.is_none() { self.save(); }
        if let Some(t) = [self.later, self.saver].into_iter().flatten().min() { ctx.request_repaint_after(t.saturating_duration_since(now)); }
    }

    pub fn ui(&mut self, ctx: &Context, frame: Option<&eframe::Frame>) {
        if self.post.ctx.get().is_none() {
            let _ = self.post.ctx.set(ctx.clone());
            apply(ctx);
            ctx.request_repaint(); // 字型下一格才生效
            return;
        }
        self.messages(ctx);
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.task.is_some() && !self.quit {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.ask = Some(Ask::Quit);
            } else { self.save(); }
        }
        if let Some(p) = ctx.input(|i| i.raw.dropped_files.first().and_then(|f| f.path.clone())) {
            let d = if p.is_dir() { p } else { p.parent().map(|d| d.to_path_buf()).unwrap_or(p) };
            self.open(&d.to_string_lossy());
        }
        if self.ask.is_none() && !ctx.wants_keyboard_input() && self.q.is_some() && !self.working() {
            let (space, l, r, z) = ctx.input_mut(|i| (i.consume_key(Modifiers::NONE, Key::Space), i.consume_key(Modifiers::NONE, Key::ArrowLeft),
                                                      i.consume_key(Modifiers::NONE, Key::ArrowRight), i.consume_key(Modifiers::COMMAND, Key::Z)));
            if space { self.toggle_play(); }
            if l { self.seek(self.t.saturating_sub(1)); }
            if r { self.seek(self.t + 1); }
            if z { self.undo(); }
        }
        SidePanel::right("panel").exact_width(388.0).resizable(false).show_separator_line(false)
            .frame(Frame::new().fill(PANEL).inner_margin(Margin { left: 12, right: 2, top: 12, bottom: 0 }))
            .show(ctx, |ui| ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.set_width(ui.available_width() - 8.0);
                self.panel(ui, frame);
            }));
        TopBottomPanel::bottom("bar").show_separator_line(false).frame(Frame::new().fill(STAGE).inner_margin(Margin::symmetric(16, 10)))
            .show(ctx, |ui| self.bar(ui));
        CentralPanel::default().frame(Frame::new().fill(STAGE)).show(ctx, |ui| {
            if self.canvas.show(ui, !self.working() && self.ask.is_none()) { self.painted(); }
        });
        self.dialogs(ctx, frame);
    }

    fn bar(&mut self, ui: &mut Ui) {
        let on = self.q.is_some() && !self.working();
        ui.add_enabled_ui(on, |ui| ui.horizontal(|ui| {
            if ui.add_sized([76.0, 32.0], Button::new(if self.playing { "暫停" } else { "播放" })).clicked() { self.toggle_play(); }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if check(ui, &mut self.source, "看原圖") { self.schedule(); }
                if let Some(q) = &self.q {
                    let (i, p) = (self.t, &self.p);
                    let x = if i < p.start || i > p.end { "（不輸出）" } else if i < p.begin() { "（單純縮時）" } else if p.closing(i) > 0.0 { "（結尾）" } else { "" };
                    ui.label(format!("第 {} / {} 張{x} · {}", i + 1, q.files.len(), q.name(i)));
                }
                ui.spacing_mut().slider_width = ui.available_width() - 8.0;
                let mut t = self.t as f64 + 1.0;
                let (lo, hi) = (self.scene.0 as f64 + 1.0, (self.scene.1 as f64 + 1.0).max(self.scene.0 as f64 + 1.5));
                let m: Vec<f64> = self.marks().iter().map(|&m| m as f64 + 1.0).collect();
                if track(ui, "第幾張", &mut t, lo, hi, 1.0, &m).changed() { self.seek(t.round() as usize - 1); }
            });
        }));
        ui.horizontal(|ui| {
            ui.set_min_height(28.0);
            ui.label(RichText::new(&self.status).small().color(SOFT));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.working() && ui.button("取消").clicked() { self.cancel(); }
                if let Some((k, n)) = self.busy {
                    let b = ProgressBar::new(if n > 0 { k as f32 / n as f32 } else { ui.input(|i| (i.time * 0.6) as f32 % 1.0) });
                    if n == 0 && self.working() { ui.ctx().request_repaint_after(Duration::from_millis(50)); }
                    if self.working() || !self.status.is_empty() { ui.add(b.fill(ACCENT).desired_height(6.0).desired_width((ui.available_width() * 0.6).max(60.0))); }
                }
            });
        });
    }

    fn panel(&mut self, ui: &mut Ui, frame: Option<&eframe::Frame>) {
        let free = !self.working() && self.ask.is_none();
        let on = free && self.q.is_some();
        let mut ch = false;
        card(ui, true, "照片", |ui| {
            if ui.add_enabled_ui(free, |ui| button(ui, "選擇資料夾", false)).inner {
                let d = dialog(frame).set_title("選擇縮時照片的資料夾").set_directory(self.store.last()).pick_folder();
                if let Some(d) = d { self.open(&d.to_string_lossy()); }
            }
            let Some(q) = self.q.clone() else { return hint(ui, "支援 JPG、TIFF、PNG 連號照片") };
            let n = q.files.len();
            hint(ui, &format!("{}\n{n} 張 · {}×{}{}", q.folder, q.src.0, q.src.1, if q.reread == 0 { " · 讀過了，直接開啟".into() }
                 else if q.reread < n { format!(" · {} 張有變動，已重讀", q.reread) } else { String::new() }));
            if !self.notice.is_empty() {
                Frame::new().fill(Color32::from_rgb(0x3A, 0x32, 0x21)).corner_radius(6).inner_margin(8).show(ui, |ui| {
                    ui.add(Label::new(RichText::new(&self.notice).small().color(Color32::from_rgb(0xF0, 0xD9, 0xA8))).wrap());
                });
            }
            ui.add_enabled_ui(on, |ui| {
                if self.scenes.len() > 1 {
                    let names: Vec<String> = self.scenes.iter().enumerate().map(|(i, s)| if i + 1 == self.scenes.len() { format!("全部 {n} 張（不分場景）") }
                                                                               else { format!("場景 {}：第 {}–{} 張", i + 1, s.0 + 1, s.1 + 1) }).collect();
                    let items: Vec<(&str, Scene, bool)> = names.iter().zip(&self.scenes).map(|(n, &s)| (n.as_str(), s, true)).collect();
                    let mut s = self.scene;
                    if combo(ui, "scene", &mut s, &items) { self.pick_scene(s); }
                }
                if self.working() { return; }
                ui.horizontal(|ui| {
                    let (lo, hi) = (self.scene.0 + 1, self.scene.1 + 1);
                    let (mut a, mut b) = (self.p.start + 1, self.p.end + 1);
                    ui.spacing_mut().interact_size = vec2(72.0, 30.0);
                    ui.label("從第");
                    let x = ui.add(DragValue::new(&mut a).range(lo..=hi).update_while_editing(false).speed(0.2)).on_hover_text("起始張").changed();
                    ui.label("到");
                    let y = ui.add(DragValue::new(&mut b).range(lo..=hi).update_while_editing(false).speed(0.2)).on_hover_text("結束張").changed();
                    ui.label("張");
                    if x || y { self.set_range(a - 1, b - 1, x); }
                });
                ui.columns(2, |c| {
                    if button(&mut c[0], "目前這張設為起點", false) { self.set_range(self.t, self.p.end, true); }
                    if button(&mut c[1], "設為終點", false) { self.set_range(self.p.start, self.t, false); }
                });
            });
        });
        card(ui, on, "天空範圍", |ui| {
            hint(ui, "星軌只加在天空。修改時，紅色部分是地景。");
            let e = self.canvas.editing;
            ui.columns(2, |c| {
                if button(&mut c[0], if e { "完成修改" } else { "修改天空範圍" }, e) { self.edit(!e); }
                if button(&mut c[1], "重新自動判斷", false) { self.auto_sky(); }
            });
            if self.canvas.editing {
                ui.columns(2, |c| {
                    if button(&mut c[0], "加入天空", self.canvas.add) { self.canvas.add = true; }
                    if button(&mut c[1], "改成地景", !self.canvas.add) { self.canvas.add = false; }
                });
                slide(ui, "筆刷大小", &mut self.canvas.brush, 3.0, 200.0, 1.0, |v| format!("{v:.0}"), "");
                ui.horizontal(|ui| {
                    check(ui, &mut self.canvas.snap, "自動貼齊邊緣");
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| if ui.button("復原").clicked() { self.undo(); });
                });
                hint(ui, "在畫面上塗抹修改，右鍵效果相反。滾輪縮放，按住中鍵移動畫面。");
            }
            ch |= slide(ui, "星軌離地景的距離", &mut self.p.margin, 0.0, 80.0, 1.0, |v| if v == 0.0 { "緊貼".into() } else { format!("{v:.0} px") }, "調大可以避開地景邊緣的光暈");
        });
        card(ui, on, "彗星尾巴", |ui| {
            let r = store::rate(&self.s.fps);
            let mut t = self.p.tail as f64;
            ui.add_enabled_ui(!self.p.infinite, |ui| if slide(ui, "尾巴長度", &mut t, 5.0, 300.0, 1.0, |v| format!("{v:.0} 張 · {:.1} 秒", v / r), "尾巴亮度降到 10% 所需的張數") {
                self.p.tail = t as usize;
                ch = true;
            });
            ch |= check(ui, &mut self.p.infinite, "不變淡（星軌一直累積）");
            let mut s = (self.p.strength as f64 * 100.0).round();
            if slide(ui, "尾巴亮度", &mut s, 30.0, 200.0, 1.0, |v| format!("{v:.0}%"), "") { self.p.strength = (s / 100.0) as f32; ch = true; }
            let mut g = (self.p.glow as f64 * 100.0).round();
            if slide(ui, "星點光暈", &mut g, 0.0, 100.0, 1.0, |v| if v == 0.0 { "不用".into() } else { format!("{v:.0}%") }, "讓星軌最前端的星點發光，越亮的星越明顯。這是加上去的效果") { self.p.glow = (g / 100.0) as f32; ch = true; }
            if self.p.glow > 0.0 {
                let mut g = (self.p.glow_size as f64 * 100.0).round();
                if slide(ui, "光暈大小", &mut g, 50.0, 200.0, 5.0, |v| format!("{v:.0}%"), "") { self.p.glow_size = (g / 100.0) as f32; ch = true; }
            }
            let mut s = self.p.threshold as f64;
            if slide(ui, "星光門檻", &mut s, 2.0, 30.0, 1.0, |v| format!("{v:.0}"), "比周圍天空亮多少才算星星。調高可去除雜訊，調低可保留更暗的星") { self.p.threshold = s as f32; ch = true; }
            hint(ui, "天空有雜點就調高門檻；想看到更多暗星就調低。");
        });
        card(ui, on, "開頭與結尾", |ui| {
            let most = ((self.p.end - self.p.start) as f64 / store::rate(&self.s.fps) * 10.0).floor() / 10.0;
            ch |= slide(ui, "開頭單純縮時", &mut self.s.intro, 0.0, most.max(0.1), 0.1, |v| if v == 0.0 { "不用".into() } else { format!("前 {v:.1} 秒") }, "這段時間是一般的縮時，結束後星星才開始長出尾巴");
            ui.horizontal(|ui| {
                ui.label("結尾");
                ch |= combo(ui, "outro", &mut self.p.outro, &[("照常結束", "none".into(), true), ("尾巴收回成星點", "shrink".into(), true), ("累積成完整星軌", "full".into(), true)]);
            });
            if self.p.outro != "none" {
                let grow = self.p.outro == "full" && self.p.infinite; // 本來就一直累積，結尾沒有東西要長
                ui.add_enabled_ui(!grow, |ui| ch |= slide(ui, "結尾長度", &mut self.s.outro, 0.5, 10.0, 0.1, |v| format!("最後 {v:.1} 秒"), ""));
                ch |= slide(ui, "最後定格", &mut self.s.hold, 0.0, 5.0, 0.1, |v| if v == 0.0 { "不用".into() } else { format!("{v:.1} 秒") }, "播到最後一張後停住的時間");
            }
        });
        card(ui, on, "飛機和衛星", |ui| {
            let mut c = self.p.clean;
            if check(ui, &mut c, "去除飛機和衛星，保留流星") { self.set_clean(c); }
            let n = self.info.as_ref().and_then(|i| i.planes.as_ref()).map(|p| p.len());
            hint(ui, &match n {
                Some(0) if self.p.clean => "這段沒有找到飛機或衛星。".into(),
                Some(n) if self.p.clean => format!("這段有 {n} 張拍到飛機或衛星，已用前一張同位置的實拍畫面補上。"),
                _ => "連續好幾張沿直線移動的是飛機；只出現在一張的流星會留著。".to_string(),
            });
        });
        card(ui, on, "天空去閃", |ui| {
            ch |= combo(ui, "flick", &mut self.p.deflicker, &[("關閉", "off".into(), true), ("整片天空", "all".into(), true), ("只處理左半邊", "left".into(), true), ("只處理右半邊", "right".into(), true)]);
            hint(ui, "拉平光害或曝光造成的忽明忽暗。緊鄰天空的地景會跟著微調，免得出現接縫。");
        });
        card(ui, on, "輸出", |ui| {
            let wide = self.q.as_ref().is_some_and(|q| q.src.0 as f64 / q.src.1 as f64 > 16.0 / 9.0 + 0.01);
            let mut row = |ui: &mut Ui, n: &str, f: &mut dyn FnMut(&mut Ui) -> bool| ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(vec2(64.0, 28.0), Layout::left_to_right(Align::Center), |ui| { ui.set_min_width(64.0); ui.label(n); });
                ch |= f(ui);
            });
            row(ui, "畫面比例", &mut |ui| combo(ui, "aspect", &mut self.p.aspect, &[("16:9", "16:9".into(), !wide), ("直式 9:16", "9:16".into(), true), ("原始比例", "orig".into(), true)]));
            row(ui, "解析度", &mut |ui| combo(ui, "size", &mut self.s.size, &[("4K（3840）", 3840, true), ("1080p（1920）", 1920, true)]));
            row(ui, "每秒張數", &mut |ui| combo(ui, "fps", &mut self.s.fps, &["23.976", "24", "25", "29.97", "30", "50", "59.94", "60"].map(|f| (f, f.to_string(), true))));
            row(ui, "編碼", &mut |ui| {
                let mut v = vec![("H.264（相容性最好）", "libx264".to_string(), true), ("H.265（檔案較小）", "libx265".into(), true)];
                if self.nvenc != Some(false) { v.push(("H.264（NVIDIA 加速）", "h264_nvenc".into(), self.nvenc == Some(true))); }
                combo(ui, "codec", &mut self.s.codec, &v)
            });
            row(ui, "畫質", &mut |ui| combo(ui, "crf", &mut self.s.crf, &[("高", 16, true), ("標準", 20, true), ("較小檔案", 24, true)]));
            let Some(g) = self.geometry() else { return };
            let (src, b) = (g.src, g.bx);
            let mut pos = |ui: &mut Ui, n: &str, v: &mut f64, lo: &str, hi: &str| {
                let mut x = (*v * 100.0).round();
                if slide(ui, n, &mut x, 0.0, 100.0, 1.0, |v| if v == 0.0 { lo.into() } else if v == 100.0 { hi.into() } else if v == 50.0 { "置中".into() } else { format!("{v:.0}%") }, "") { *v = x / 100.0; ch = true; }
            };
            if self.p.aspect != "orig" && b[3] - b[1] < src.1 as f64 - 1.0 { pos(ui, "上下裁切位置", &mut self.p.crop, "最上", "最下"); }
            if self.p.aspect == "9:16" && b[2] - b[0] < src.0 as f64 - 1.0 { pos(ui, "左右裁切位置", &mut self.p.cropx, "最左", "最右"); }
            hint(ui, &self.length());
            if primary(ui, "輸出影片") {
                if self.ffmpeg.is_none() { self.ask = Some(Ask::Error(NO_FFMPEG.into())); return; }
                let n = PathBuf::from(self.export_name());
                let f = dialog(frame).set_title("輸出影片").add_filter("MP4 影片", &["mp4"]).set_directory(n.parent().unwrap())
                    .set_file_name(n.file_name().unwrap().to_string_lossy()).save_file();
                if let Some(f) = f { self.start_export(&f.to_string_lossy()); }
            }
            if self.scenes.len() > 1 && !self.working() && button(ui, "多個場景一次輸出…", false) { self.queue(); }
        });
        card(ui, on, "存成照片", |ui| {
            let Some(q) = self.q.clone() else { return };
            let name = |full: bool, t: &str| { let (w, h) = photo_size(q.src, &self.p, full); format!("{t}（{w}×{h}）") };
            let (big, small) = (name(true, "原始"), name(false, if q.src.0 < 3000 { "1080p" } else { "4K" }));
            ui.horizontal(|ui| {
                ui.allocate_ui_with_layout(vec2(64.0, 28.0), Layout::left_to_right(Align::Center), |ui| { ui.set_min_width(64.0); ui.label("照片大小"); });
                if combo(ui, "photo", &mut self.s.full, &[(big.as_str(), true, true), (small.as_str(), false, true)]) { self.saver = Some(Instant::now()); }
            });
            let one = !self.working() && primary(ui, "存成彗星星軌照片");
            hint(ui, "就是目前畫面這張，帶著彗星尾巴和光暈。先把時間軸拉到喜歡的那張再按。");
            let all = !self.working() && button(ui, "整段疊成一張星軌照片", false);
            hint(ui, "把範圍內每一張的星光疊成完整星軌，地景用目前畫面這張。");
            if all || one { self.ask_photo(all, frame); }
        });
        if self.cached > 0 {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("讀過的照片已記住，下次直接開（{:.1} GB）", self.cached as f64 / 1e9)).small().color(SOFT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| if ui.add_enabled(free, Button::new(RichText::new("清除快取").small()))
                    .on_hover_text("清掉記住的預覽。原照片和設定不受影響，只是下次開啟要重讀").clicked() { cache::clear(); self.cached = cache::total(); });
            });
        }
        ui.add_space(12.0);
        if ch && !self.working() { self.changed(); }
    }

    /// 建議的照片檔名。
    pub fn photo_name(&self, all: bool) -> String {
        let q = self.q.as_ref().unwrap();
        if all { return out_path(q, &self.scenes, self.scene, &self.p.stacked(), "_照片.jpg", None); }
        let stem = Path::new(&q.name(self.t)).file_stem().unwrap_or_default().to_string_lossy().to_string();
        out_path(q, &self.scenes, self.scene, &self.p, &format!("_{stem}.jpg"), None)
    }
    fn ask_photo(&mut self, all: bool, frame: Option<&eframe::Frame>) {
        if self.t < self.p.start || self.t > self.p.end { self.ask = Some(Ask::Error("這張不在輸出範圍內，請先選範圍內的照片。".into())); return; }
        let n = PathBuf::from(self.photo_name(all));
        let f = dialog(frame).set_title("存成照片").add_filter("JPEG", &["jpg"]).add_filter("PNG", &["png"]).add_filter("TIFF", &["tif"])
            .set_directory(n.parent().unwrap()).set_file_name(n.file_name().unwrap().to_string_lossy()).save_file();
        if let Some(f) = f { let f = f.to_string_lossy(); if all { self.start_stack(&f) } else { self.start_still(&f) } }
    }

    /// 輸出尺寸、張數、秒數的說明。
    pub fn length(&self) -> String {
        let (Some(q), Some(g)) = (&self.q, self.geometry()) else { return String::new() };
        let (p, fps) = (&self.p, store::rate(&self.s.fps));
        let (w, h) = out_size(q.src, p, self.s.size);
        let n = p.end - p.start + 1;
        let mut x = vec![];
        if p.intro > 0 { x.push(format!("前 {:.1} 秒單純縮時", p.intro as f64 / fps)); }
        if p.hold > 0 { x.push(format!("最後定格 {:.1} 秒", p.hold as f64 / fps)); }
        if p.aspect == "9:16" && h as f64 > (g.bx[3] - g.bx[1]) * 1.1 { x.push("比原照片裁切後還大，畫面是放大的".into()); }
        format!("{w}×{h} · {n} 張 · {:.1} 秒{}", (n + p.hold) as f64 / fps, if x.is_empty() { String::new() } else { format!("（{}）", x.join("，")) })
    }

    fn dialogs(&mut self, ctx: &Context, frame: Option<&eframe::Frame>) {
        let Some(mut a) = self.ask.take() else { return };
        let mut close = false;
        let mut go = None;
        Modal::new(Id::new("ask")).frame(Frame::new().fill(CARD).corner_radius(10).inner_margin(20).stroke(Stroke::new(1.0_f32, Color32::from_rgb(0x47, 0x4B, 0x52)))).show(ctx, |ui| {
            ui.set_width(if matches!(a, Ask::Queue { .. }) { 520.0 } else { 400.0 });
            match &mut a {
                Ask::Error(t) => {
                    ui.label(t.as_str());
                    ui.add_space(6.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| close = ui.button("確定").clicked());
                }
                Ask::Done { text, file, dir } => {
                    ui.label(text.as_str());
                    ui.add_space(6.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = ui.button("關閉").clicked();
                        if let Some(d) = dir { if ui.button("開啟資料夾").clicked() { self.launch(d); close = true; } }
                        if let Some(f) = file { if ui.button("開啟檔案").clicked() { self.launch(f); close = true; } }
                    });
                }
                Ask::Quit => {
                    ui.label("工作還沒完成，要取消並關閉嗎？");
                    ui.add_space(6.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        close = ui.button("繼續工作").clicked();
                        if ui.button("取消並關閉").clicked() {
                            self.cancel();
                            self.quit = true;
                            close = true;
                            ctx.send_viewport_cmd(ViewportCommand::Close);
                        }
                    });
                }
                Ask::Queue { rows, folder, all } => {
                    ui.label(RichText::new("勾選要輸出的場景，會依序自動跑完").heading());
                    ScrollArea::vertical().max_height(320.0).show(ui, |ui| for (_, n, t, on) in rows.iter_mut() {
                        ui.horizontal(|ui| { check(ui, on, n); ui.label(RichText::new(t[*all as usize].as_str()).small().color(SOFT)); });
                        ui.add_space(4.0);
                    });
                    check(ui, all, "全部套用目前畫面的設定");
                    hint(ui, if *all { "張數範圍、天空範圍和裁切位置，仍用各場景自己的。" }
                             else { "調整過的場景用自己的尾巴、光暈和結尾；解析度、每秒張數、編碼和畫質照目前畫面。" });
                    ui.horizontal(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("更改資料夾").clicked() {
                                if let Some(d) = dialog(frame).set_title("影片要存到哪裡").set_directory(&*folder).pick_folder() { *folder = d.to_string_lossy().to_string(); }
                            }
                            ui.with_layout(Layout::left_to_right(Align::Center), |ui| hint(ui, &format!("存到：{folder}")));
                        });
                    });
                    let n = rows.iter().filter(|r| r.3).count();
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.scope(|ui| {
                            ui.set_width(150.0);
                            ui.add_enabled_ui(n > 0, |ui| if primary(ui, &if n > 0 { format!("開始輸出 {n} 個") } else { "開始輸出".into() }) {
                                go = Some((rows.iter().filter(|r| r.3).map(|r| r.0).collect::<Vec<_>>(), folder.clone(), *all));
                            });
                        });
                        close = ui.button("取消").clicked();
                    });
                }
            }
        });
        if let Some((s, f, all)) = go { self.start_queue(s, f, all); } else if !close && self.ask.is_none() { self.ask = Some(a); }
    }
}

fn dialog(frame: Option<&eframe::Frame>) -> rfd::FileDialog {
    let d = rfd::FileDialog::new();
    match frame { Some(f) => d.set_parent(f), None => d }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) { self.ui(ctx, Some(frame)); }
    fn on_exit(&mut self, _: Option<&eframe::glow::Context>) { self.save(); }
}

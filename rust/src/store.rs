//! 設定.json 和手動修改的天空範圍。格式和 Python 版相同；看不懂的欄位原樣保留。
use crate::cache::norm;
use crate::comet::Params;
use crate::img::B;
use crate::seq::Sequence;
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

pub struct Store { path: PathBuf, pub data: Map<String, Value> }

/// 一個場景存下來的設定；Params 以外的部分用秒數。
#[derive(Clone, Debug, PartialEq)]
pub struct Saved { pub intro: f64, pub outro: f64, pub hold: f64, pub size: usize, pub fps: String, pub codec: String, pub crf: i32,
                   pub full: bool } // 照片用原始解析度

pub type Scene = (usize, usize);

pub fn key(q: &Sequence, s: Scene) -> String { format!("{}|{}", q.name(s.0), q.name(s.1)) }

fn fallback() -> PathBuf {
    Path::new(&std::env::var_os("APPDATA").or_else(|| std::env::var_os("USERPROFILE")).unwrap_or_default()).join("彗星星軌").join("設定.json")
}

impl Store {
    pub fn new(dir: &Path) -> Store {
        let path = dir.join("設定.json");
        let read = |p: &Path| serde_json::from_slice::<Map<String, Value>>(&std::fs::read(p).ok()?).ok();
        Store { data: read(&path).or_else(|| read(&fallback())).unwrap_or_default(), path }
    }

    pub fn save(&self) {
        let mut out = vec![];
        let f = serde_json::ser::PrettyFormatter::with_indent(b" ");
        if serde::Serialize::serialize(&self.data, &mut serde_json::Serializer::with_formatter(&mut out, f)).is_err() { return; }
        for p in [self.path.clone(), fallback()] {
            let tmp = p.with_extension("json.tmp");
            if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
            if std::fs::write(&tmp, &out).and_then(|_| std::fs::rename(&tmp, &p)).is_ok() { return; }
        }
    }

    pub fn last(&self) -> String { self.data.get("last").and_then(|v| v.as_str()).unwrap_or("").into() }

    fn folder(&mut self, q: &str) -> &mut Map<String, Value> {
        let f = self.data.entry("folders").or_insert_with(|| json!({}));
        if !f.is_object() { *f = json!({}); }
        let f = f.as_object_mut().unwrap().entry(norm(q)).or_insert_with(|| json!({}));
        if !f.is_object() { *f = json!({}); }
        f.as_object_mut().unwrap()
    }

    pub fn picked(&self, q: &str) -> Option<String> { self.data.get("folders")?.get(norm(q))?.get("scene")?.as_str().map(String::from) }

    /// 這個場景存的設定。更早版本的設定直接放在資料夾底下，沿用給包含那段照片的場景。
    pub fn scene(&self, q: &Sequence, s: Scene) -> Map<String, Value> {
        let Some(d) = self.data.get("folders").and_then(|f| f.get(norm(&q.folder))) else { return Map::new() };
        if let Some(m) = d.get("scenes").and_then(|v| v.get(key(q, s))).and_then(|v| v.as_object()) { return m.clone(); }
        let has = |k: &str| d.get(k).and_then(|v| v.as_str()).is_some_and(|n| (s.0..=s.1).any(|i| q.name(i) == n));
        if d.get("params").is_some() && has("first") && has("last") { return d.as_object().cloned().unwrap_or_default(); }
        Map::new()
    }

    pub fn put(&mut self, q: &Sequence, s: Scene, v: Map<String, Value>, current: bool) {
        let k = key(q, s);
        let d = self.folder(&q.folder);
        if current {
            for old in ["params", "first", "last", "size", "fps", "codec", "crf"] { d.shift_remove(old); }
            d.insert("scene".into(), json!(k));
        }
        let c = d.entry("scenes").or_insert_with(|| json!({}));
        if !c.is_object() { *c = json!({}); }
        c.as_object_mut().unwrap().insert(k, Value::Object(v));
    }

    pub fn mask_path(&self, folder: &str, key: &str) -> PathBuf {
        let t = format!("{:x}", md5::compute(format!("{}|{key}", norm(folder))));
        self.path.parent().unwrap_or(Path::new(".")).join("天空範圍").join(format!("{}.png", &t[..12]))
    }
    pub fn save_mask(path: &Path, m: &B) -> bool {
        if let Some(d) = path.parent() { let _ = std::fs::create_dir_all(d); }
        let d: Vec<u8> = m.d.iter().map(|&v| if v != 0 { 255 } else { 0 }).collect();
        image::save_buffer(path, &d, m.w as u32, m.h as u32, image::ColorType::L8).is_ok()
    }
    pub fn load_mask(path: &Path, w: usize, h: usize) -> Option<B> {
        let m = image::ImageReader::open(path).ok()?.with_guessed_format().ok()?.decode().ok()?.to_luma8();
        ((m.width() as usize, m.height() as usize) == (w, h)).then(|| B { w, h, c: 1, d: m.into_raw().iter().map(|&v| (v > 127) as u8).collect() })
    }
}

pub fn rate(fps: &str) -> f64 {
    let r = crate::video::rate(fps).unwrap_or("30000/1001");
    let (a, b) = r.split_once('/').unwrap_or((r, "1"));
    a.parse::<f64>().unwrap() / b.parse::<f64>().unwrap()
}

/// 存下來的設定 → 參數；a..=b 是相機穩定的範圍。
pub fn params(q: &Sequence, s: Scene, stable: (usize, usize), v: &Map<String, Value>) -> Params {
    let mut m = v.get("params").and_then(|p| p.as_object()).cloned().unwrap_or_default();
    for k in ["start", "end", "intro", "outro_len", "hold"] { m.remove(k); }
    let mut p: Params = serde_json::from_value(Value::Object(m)).unwrap_or_default();
    (p.start, p.end) = stable;
    if q.src.0 as f64 / q.src.1 as f64 > 16.0 / 9.0 + 0.01 && p.aspect == "16:9" { p.aspect = "orig".into(); }
    let find = |k: &str| v.get(k).and_then(|n| n.as_str()).and_then(|n| (0..q.files.len()).find(|&i| q.name(i) == n));
    if let (Some(a), Some(b)) = (find("first"), find("last")) {
        p.start = a.max(s.0).min(s.1 - 1);
        p.end = b.max(p.start + 1).min(s.1);
    }
    p
}

pub fn saved(v: &Map<String, Value>, now: &Saved) -> Saved {
    let f = |k: &str, d: f64| v.get(k).and_then(|x| x.as_f64()).unwrap_or(d);
    let t = |k: &str, d: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or(d).to_string();
    Saved { intro: f("intro", 0.0), outro: f("outro_sec", 3.0), hold: f("hold_sec", 1.0), size: f("size", now.size as f64) as usize,
            fps: t("fps", &now.fps), codec: t("codec", &now.codec), crf: f("crf", now.crf as f64) as i32,
            full: v.get("photo_full").and_then(|x| x.as_bool()).unwrap_or(now.full) }
}

/// 排隊輸出時一個場景實際要用的設定。own 是它自己存的，now 是目前畫面的。
/// 解析度、每秒張數、編碼、畫質一律照目前畫面；張數範圍、天空範圍、裁切位置一律用各場景自己的。
/// 其他效果（尾巴、光暈、結尾……）在 all 時照目前畫面，否則用自己的。
pub fn queued(own: &Map<String, Value>, now: &Map<String, Value>, all: bool) -> Map<String, Value> {
    let mut o = now.clone();
    for k in ["first", "last", "mask"] { o.shift_remove(k); }
    let Some(prm) = own.get("params").and_then(|p| p.as_object()) else { return o };
    if !all {
        let mut m = own.clone();
        for k in ["size", "fps", "codec", "crf"] { if let Some(v) = now.get(k) { m.insert(k.into(), v.clone()); } }
        return m;
    }
    for k in ["first", "last", "mask"] { if let Some(v) = own.get(k) { o.insert(k.into(), v.clone()); } }
    if let Some(p) = o.get_mut("params").and_then(|p| p.as_object_mut()) {
        for k in ["crop", "cropx", "margin"] { if let Some(v) = prm.get(k) { p.insert(k.into(), v.clone()); } }
    }
    o
}

/// 開頭、結尾、定格的秒數換算成張數。
pub fn timed(p: &Params, v: &Saved) -> Params {
    let r = rate(&v.fps);
    let n = |s: f64| (s * r).round_ties_even() as usize;
    let mut p = p.clone();
    p.intro = n(v.intro).min(p.end - p.start);
    let on = p.outro != "none";
    p.outro_len = if on { n(v.outro).min(p.end - p.begin()) } else { 0 };
    p.hold = if on { n(v.hold) } else { 0 };
    p
}

/// 寫回設定.json 的內容；old 裡看不懂的欄位留著。
pub fn pack(q: &Sequence, p: &Params, s: &Saved, mut old: Map<String, Value>) -> Map<String, Value> {
    let r = |v: f32| (v as f64 * 100.0).round() / 100.0;
    let prm = json!({"aspect": p.aspect, "crop": p.crop, "cropx": p.cropx, "margin": p.margin as i64, "tail": p.tail, "infinite": p.infinite,
                     "threshold": r(p.threshold), "strength": r(p.strength), "deflicker": p.deflicker, "clean": p.clean, "outro": p.outro,
                     "glow": r(p.glow), "glow_size": r(p.glow_size)});
    for k in ["scene", "scenes"] { old.shift_remove(k); }
    for (k, v) in [("params", prm), ("intro", json!(s.intro)), ("outro_sec", json!(s.outro)), ("hold_sec", json!(s.hold)),
                   ("first", json!(q.name(p.start))), ("last", json!(q.name(p.end))), ("size", json!(s.size)), ("fps", json!(s.fps)),
                   ("codec", json!(s.codec)), ("crf", json!(s.crf)), ("photo_full", json!(s.full))] { old.insert(k.into(), v); }
    old
}

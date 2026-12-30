//! 自動操作介面：uitest a|b 工作資料夾 照片資料夾
use comet_engine::comet::photo_size;
use comet_engine::gui::*;
use egui::accesskit::Role;
use egui::{pos2, vec2, Event, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, Rect};
use egui_kittest::{kittest::Queryable, Harness};
use std::time::{Duration, Instant};

macro_rules! ok { ($t:expr, $n:expr, $c:expr, $x:expr) => {{ let c = $c; let x = format!("{:?}", $x); $t.put($n, c, x); }}; }

struct T { h: Harness<'static, App>, bad: usize }
impl T {
    fn new(dir: &str) -> T {
        let mut a = App::new(std::path::Path::new(dir));
        a.headless = true;
        a.ffmpeg = Some(r"C:\Program Files\LRTimelapse 7\ffmpeg.exe".into());
        T { h: Harness::builder().with_size(vec2(1500.0, 2300.0)).build_state(|c, a: &mut App| a.ui(c, None), a), bad: 0 }
    }
    fn a(&self) -> &App { self.h.state() }
    fn m(&mut self) -> &mut App { self.h.state_mut() }
    fn put(&mut self, n: &str, v: bool, note: String) { println!("{} {n} {note}", if v { "  ok  " } else { "**FAIL" }); if !v { self.bad += 1; } }
    fn until(&mut self, sec: f64, f: impl Fn(&App) -> bool) -> f64 {
        let t = Instant::now();
        loop {
            self.h.step();
            if f(self.h.state()) { break; }
            if t.elapsed().as_secs_f64() > sec { println!("**FAIL timeout {sec}s status={:?}", self.h.state().status); self.bad += 1; break; }
            std::thread::sleep(Duration::from_millis(4));
        }
        t.elapsed().as_secs_f64()
    }
    fn settle(&mut self) -> f64 { self.h.step(); self.h.step(); self.until(120.0, |a| a.idle()) }
    fn has(&self, t: &str) -> bool { self.h.query_all_by_label(t).next().is_some() }
    fn say(&self, part: &str) -> bool { self.h.query_all_by_label_contains(part).next().is_some() }
    fn mouse(&mut self, p: Pos2, b: PointerButton, down: bool) { self.h.input_mut().events.push(Event::PointerButton { pos: p, button: b, pressed: down, modifiers: Modifiers::NONE }); self.h.step(); }
    fn go(&mut self, p: Pos2) { self.h.input_mut().events.push(Event::PointerMoved(p)); self.h.step(); }
    fn press(&mut self, p: Pos2) { self.go(p); self.mouse(p, PointerButton::Primary, true); self.mouse(p, PointerButton::Primary, false); self.h.step(); }
    fn click(&mut self, t: &str) { let r = match self.h.query_by_role_and_label(Role::Button, t) { Some(n) => n.rect(), None => self.h.get_by_label(t).rect() }; self.press(r.center()); }
    fn slider(&mut self, n: &str, k: f64) {
        let r = self.h.get_by_role_and_label(Role::Slider, n).rect();
        let q = r.height() / 2.5;
        let x = r.left() + q + k as f32 * (r.width() - 2.0 * q);
        self.go(pos2(x, r.center().y)); self.mouse(pos2(x, r.center().y), PointerButton::Primary, true); self.mouse(pos2(x, r.center().y), PointerButton::Primary, false);
    }
    fn combo(&mut self, now: &str, to: &str) {
        let r = self.h.get_by_role_and_label(Role::ComboBox, now).rect();
        self.press(r.center());
        for _ in 0..4 { self.h.step(); }
        let r = self.h.get_all_by_label(to).last().unwrap().rect();
        self.press(r.center());
        for _ in 0..4 { self.h.step(); }
    }
    fn key(&mut self, k: Key, m: Modifiers) { for d in [true, false] { self.h.input_mut().events.push(Event::Key { key: k, physical_key: None, pressed: d, repeat: false, modifiers: m }); self.h.step(); } }
    fn open(&mut self, d: &str) -> f64 { let t = Instant::now(); self.m().open(d); self.until(200.0, |a| !a.working()); self.settle(); t.elapsed().as_secs_f64() }
    fn stage(&self) -> Rect { Rect::from_min_max(pos2(0.0, 0.0), pos2(1500.0 - 388.0, self.h.get_by_label("播放").rect().top() - 10.0)) }
    fn close_dialog(&mut self) { for t in ["關閉", "確定"] { if self.h.query_by_role_and_label(Role::Button, t).is_some() { self.click(t); } } }
}

fn a(dir: &str, folder: &str) -> usize {
    let mut t = T::new(dir);
    t.h.step();
    ok!(t, "空白畫面有提示", t.a().canvas.empty.contains("拖進來"), "");
    let s = t.open(folder);
    let q = t.a().q.clone().unwrap();
    ok!(t, "開啟", q.files.len() == 190 && t.a().shown > 0, (s, q.reread, t.a().scenes.clone()));
    let p = t.a().p.clone();
    ok!(t, "新選項預設關閉", !p.clean && p.outro == "none" && p.outro_len == 0 && p.hold == 0 && t.a().marks().is_empty(), &p);
    ok!(t, "單一場景沒有排隊按鈕", !t.has("多個場景一次輸出…"), "");
    // 滑桿
    for (n, k) in [("尾巴長度", 0.5), ("尾巴亮度", 0.25), ("星光門檻", 1.0), ("星軌離地景的距離", 0.5), ("上下裁切位置", 0.0)] { t.slider(n, k); }
    let p = t.a().p.clone();
    ok!(t, "滑桿", (150..=155).contains(&p.tail) && (0.71..0.74).contains(&p.strength) && p.threshold == 30.0 && p.margin == 40.0 && p.crop == 0.0, (p.tail, p.strength, p.threshold, p.margin, p.crop));
    let n = t.a().shown;
    t.settle();
    ok!(t, "拉完會更新預覽", t.a().shown > n, "");
    for (n, k) in [("尾巴長度", 0.173), ("尾巴亮度", 0.412), ("星光門檻", 0.107), ("星軌離地景的距離", 0.0), ("上下裁切位置", 0.5)] { t.slider(n, k); }
    t.click("不變淡（星軌一直累積）");
    ok!(t, "不變淡", t.a().p.infinite, "");
    t.click("不變淡（星軌一直累積）");
    // 光暈
    ok!(t, "光暈預設關閉", t.a().p.glow == 0.0 && !t.has("光暈大小"), "");
    t.slider("星點光暈", 0.6); t.h.step(); t.slider("光暈大小", 0.5); let n = t.a().shown; t.settle();
    ok!(t, "星點光暈", t.a().p.glow == 0.6 && t.a().p.glow_size == 1.25 && t.a().shown > n, (t.a().p.glow, t.a().p.glow_size));
    // 飛機、開頭、結尾
    t.click("去除飛機和衛星，保留流星");
    t.until(60.0, |a| !a.working()); t.settle();
    ok!(t, "去飛機", t.a().p.clean && t.say("這段有 141 張"), t.a().info.as_ref().unwrap().planes.as_ref().map(|p| p.len()));
    t.combo("照常結束", "尾巴收回成星點"); t.slider("結尾長度", 0.105); t.slider("最後定格", 0.1); t.slider("開頭單純縮時", 0.08);
    let (p, s) = (t.a().p.clone(), t.a().s.clone());
    ok!(t, "開頭與結尾", p.outro == "shrink" && s.outro == 1.5 && s.hold == 0.5 && p.outro_len == 45 && p.hold == 15 && p.intro > 0 && t.a().marks() == vec![p.start + p.intro, p.end - 45], (&s, p.intro, t.a().marks()));
    t.settle();
    // 時間軸、鍵盤
    t.slider("第幾張", 1.0); t.settle();
    ok!(t, "時間軸到底顯示（結尾）", t.a().t == 189 && t.say("（結尾）"), t.a().t);
    t.key(Key::ArrowLeft, Modifiers::NONE); t.key(Key::ArrowLeft, Modifiers::NONE); t.key(Key::ArrowRight, Modifiers::NONE); t.settle();
    ok!(t, "左右鍵", t.a().t == 188 && t.a().last_shown == Some(188), t.a().t);
    t.slider("第幾張", 0.0); t.settle();
    ok!(t, "（單純縮時）", t.say("（單純縮時）"), t.a().t);
    t.click("看原圖"); t.settle(); ok!(t, "看原圖", t.a().source, ""); t.click("看原圖"); t.settle();
    // 播放
    t.m().set_range(20, 60, true); t.settle(); t.m().seek(30); t.settle();
    let s = Instant::now();
    t.key(Key::Space, Modifiers::NONE);
    ok!(t, "空白鍵播放", t.a().playing && t.has("暫停"), "");
    t.until(40.0, |a| !a.playing);
    ok!(t, "播放到終點自動停", t.a().t == 60 && t.has("播放"), (t.a().t, s.elapsed().as_secs_f64()));
    t.m().seek(22); t.settle(); t.click("播放"); t.until(10.0, |a| a.t > 28); t.click("暫停"); let at = t.a().t; t.settle();
    ok!(t, "中途暫停停在當張", !t.a().playing && t.a().t.abs_diff(at) <= 2 && t.a().last_shown == Some(t.a().t), (at, t.a().t));
    // 範圍
    t.m().seek(70); t.settle(); t.click("目前這張設為起點");
    let r = (t.a().p.start, t.a().p.end); ok!(t, "起點超過終點時讓開", r == (70, 71), r);
    t.m().seek(40); t.click("設為終點"); let r = (t.a().p.start, t.a().p.end); ok!(t, "終點早於起點時讓開", r == (39, 40), r);
    t.m().set_range(45, 89, true); t.settle();
    // 直式與筆刷
    t.combo("16:9", "直式 9:16"); t.slider("左右裁切位置", 0.8); t.settle();
    ok!(t, "直式", t.a().p.cropx == 0.8 && t.a().canvas.size == Some((1080, 1920)) && t.a().length().starts_with("2160×3840") && !t.has("上下裁切位置"), t.a().length());
    t.m().seek(60); t.settle(); t.click("修改天空範圍"); t.click("改成地景"); t.m().canvas.snap = false;
    let m0 = t.a().canvas.mask.clone().unwrap();
    let stage = t.stage();
    let r = t.a().canvas.rect(stage);
    let c = pos2(r.left() + r.width() * 0.5, r.top() + r.height() * 0.25);
    t.press(c); t.settle();
    let (m1, g) = (t.a().canvas.mask.clone().unwrap(), t.a().canvas.geo.clone().unwrap());
    let ch: Vec<(f64, f64)> = (0..m0.d.len()).filter(|&i| m0.d[i] != m1.d[i]).map(|i| ((i % m0.w) as f64, (i / m0.w) as f64)).collect();
    let mid = (ch.iter().map(|v| v.0).sum::<f64>() / ch.len() as f64, ch.iter().map(|v| v.1).sum::<f64>() / ch.len() as f64);
    let want = (g.cx as f64 + g.cw as f64 * 0.5, g.cy as f64 + g.ch as f64 * 0.25);
    ok!(t, "直式筆刷位置", (mid.0 - want.0).abs() < 1.5 && (mid.1 - want.1).abs() < 1.5 && ch.len() > 4900, (mid, want, ch.len()));
    ok!(t, "塗完遮罩有更新", t.a().info.as_ref().unwrap().edited, "");
    // 拖曳一筆、右鍵相反
    let e = pos2(c.x - 120.0, c.y);
    t.go(c); t.mouse(c, PointerButton::Secondary, true); t.go(pos2(c.x - 60.0, c.y)); t.go(e); t.mouse(e, PointerButton::Secondary, false); t.settle();
    let m2 = t.a().canvas.mask.clone().unwrap();
    ok!(t, "右鍵效果相反", m2.d == m0.d, "");
    t.key(Key::Z, Modifiers::COMMAND); t.settle(); let same = t.a().canvas.mask.clone().unwrap().d == m1.d; ok!(t, "Ctrl+Z 復原一筆", same, "");
    t.click("復原"); t.settle(); let same = t.a().canvas.mask.clone().unwrap().d == m0.d; ok!(t, "復原按鈕", same, "");
    // 縮放
    t.go(c); t.h.input_mut().events.push(Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(0.0, 150.0), modifiers: Modifiers::NONE }); t.h.step();
    let (z, r2) = (t.a().canvas.zoom, t.a().canvas.rect(stage)); let f = ((c.x - r2.left()) / r2.width(), (c.y - r2.top()) / r2.height());
    ok!(t, "滾輪縮放以游標為準", (1.9..2.0).contains(&z) && (f.0 - 0.5).abs() < 0.03 && (f.1 - 0.25).abs() < 0.03, (z, f));
    t.h.input_mut().events.push(Event::MouseWheel { unit: MouseWheelUnit::Point, delta: vec2(0.0, -900.0), modifiers: Modifiers::NONE }); t.h.step();
    t.press(c); t.settle(); t.click("完成修改"); t.until(60.0, |a| !a.working()); t.settle();
    // 輸出
    t.combo("4K（3840）", "1080p（1920）");
    let out = format!("{dir}/a.mp4"); let name = t.a().export_name(); ok!(t, "建議檔名", name.ends_with("星軌_彗星尾巴_直式_1080p_29.97.mp4"), &name);
    t.m().start_export(&out); let s = t.until(200.0, |a| !a.working()); t.h.step(); t.h.step();
    ok!(t, "輸出影片", t.say("完成：a.mp4") && std::path::Path::new(&out).exists(), s);
    t.click("開啟資料夾"); ok!(t, "開啟資料夾", t.a().opened.len() == 1 && t.a().ask.is_none(), t.a().opened.clone()); t.settle();
    // 照片
    let src = t.a().q.as_ref().unwrap().src;
    let (big, small) = (photo_size(src, &t.a().p, true), photo_size(src, &t.a().p, false));
    let label = |n: &str, s: (usize, usize)| format!("{n}（{}×{}）", s.0, s.1);
    let n4 = if src.0 < 3000 { "1080p" } else { "4K" };
    ok!(t, "照片預設用原始解析度", t.a().s.full && t.has(&label("原始", big)), (src, big, small));
    let name = t.a().photo_name(true); ok!(t, "星軌照片的建議檔名", name.ends_with("星軌_累積星軌_直式_照片.jpg"), &name);
    for (x, all, full) in [("jpg", false, true), ("jpg", true, true), ("png", false, false), ("tif", true, false)] {
        if t.a().s.full != full { t.combo(&label("原始", big), &label(n4, small)); }
        let f = format!("{dir}/s{}{}.{x}", all as u8, full as u8);
        if all { t.m().start_stack(&f) } else { t.m().start_still(&f) }
        let s = t.until(200.0, |a| !a.working()); t.h.step(); t.h.step();
        let ok = t.say(&format!("完成：s{}{}.{x}", all as u8, full as u8)) && comet_engine::photo::size(&f).ok() == Some(if full { big } else { small });
        ok!(t, "存成照片", ok, (x, all, full, s, comet_engine::photo::size(&f))); t.close_dialog(); t.settle();
    }
    t.m().start_stack(&format!("{dir}/no.jpg")); t.until(60.0, |a| a.status.contains("疊星軌") && a.status.contains('/')); t.click("取消"); let s = t.until(30.0, |a| !a.working()); t.settle();
    ok!(t, "疊星軌中途取消", !std::path::Path::new(&format!("{dir}/no.jpg")).exists() && t.a().ask.is_none(), s);
    let at = t.a().t; t.m().seek(0); t.settle(); for b in ["存成彗星星軌照片", "整段疊成一張星軌照片"] { t.click(b); t.h.step(); t.h.step(); let ok = t.say("這張不在輸出範圍內"); ok!(t, "範圍外的照片會提醒", ok, b); t.close_dialog(); t.settle(); }
    let top = |n: &str| t.h.get_by_role_and_label(Role::Button, n).rect().top();
    let (one, all) = (top("存成彗星星軌照片"), top("整段疊成一張星軌照片")); ok!(t, "彗星星軌照片排在前面", one < all, (one, all)); t.m().seek(at); t.settle();
    let (p, s, m) = (t.a().p.clone(), t.a().s.clone(), t.a().canvas.mask.clone().unwrap());
    t.m().save(); let mut bad = t.bad; drop(t);
    // 重開
    let mut t = T::new(dir); t.bad = 0; let sec = t.open(folder);
    let (p2, s2) = (t.a().p.clone(), t.a().s.clone());
    ok!(t, "重開還原光暈", p2.glow == 0.6 && p2.glow_size == 1.25, "");
    ok!(t, "重開還原全部設定", format!("{p:?}") == format!("{p2:?}") && s == s2, (sec, t.a().q.as_ref().unwrap().reread, &p2, &s2));
    let same = t.a().canvas.mask.clone().unwrap().d == m.d; ok!(t, "重開還原天空範圍", same, "");
    t.click("重新自動判斷"); t.settle(); let e = t.a().info.as_ref().unwrap().edited; ok!(t, "重新自動判斷", !e && t.a().canvas.editing, ""); t.click("完成修改"); t.until(60.0, |a| !a.working()); t.settle();
    // 去閃與寬幅比例
    t.combo("關閉", "整片天空"); let s = t.settle(); ok!(t, "去閃", t.a().p.deflicker == "all", s); t.combo("直式 9:16", "原始比例"); t.settle(); ok!(t, "原始比例", t.a().canvas.size == Some((1920, 1280)), t.a().canvas.size);
    // 把照片拖進視窗：開它所在的資料夾
    let n = t.a().shown; let f = t.a().q.as_ref().unwrap().files[3].clone();
    t.h.input_mut().dropped_files.push(egui::DroppedFile { path: Some(f.into()), ..Default::default() }); t.h.step();
    ok!(t, "拖進照片會開啟資料夾", t.a().working(), ""); t.until(60.0, |a| !a.working()); t.settle(); ok!(t, "拖進後正常顯示", t.a().shown > n && t.a().q.as_ref().unwrap().files.len() == 190, "");
    // 錯誤處理
    t.m().open(r"C:\Windows\Fonts"); t.until(20.0, |a| !a.working()); t.h.step(); t.h.step(); let ok = t.say("沒有連號"); ok!(t, "沒有照片的資料夾", ok, ""); t.close_dialog(); t.settle(); ok!(t, "失敗後保留原本的照片", t.a().q.is_some() && t.a().canvas.size.is_some(), "");
    t.m().ffmpeg = None; t.m().start_export("x.mp4"); t.h.step(); t.h.step(); let ok = t.say("找不到 ffmpeg"); ok!(t, "沒有 ffmpeg", ok, ""); t.close_dialog();
    bad += t.bad; bad
}

fn b(dir: &str, folder: &str) -> usize {
    let mut t = T::new(dir);
    let s = t.open(folder);
    let sc = t.a().scenes.clone();
    ok!(t, "開啟 961 張", sc.len() == 4 && t.has("多個場景一次輸出…"), (s, &sc, t.a().q.as_ref().unwrap().reread));
    t.m().s.size = 1920; t.m().s.fps = "29.97".into(); t.m().s.codec = "libx264".into(); t.m().set_range(400, 430, true); t.slider("尾巴長度", 0.05); let tail = t.a().p.tail; t.combo("照常結束", "累積成完整星軌"); t.slider("結尾長度", 0.0); t.settle();
    let name = |i: usize| format!("場景 {}：第 {}–{} 張", i + 1, sc[i].0 + 1, sc[i].1 + 1);
    t.combo(&name(2), &name(0)); t.until(60.0, |a| !a.working()); t.settle();
    ok!(t, "切換場景，設定各自獨立", t.a().scene == sc[0] && t.a().p.tail == 56 && t.a().p.outro == "none", (t.a().p.tail, &t.a().p.outro.clone()));
    t.m().set_range(sc[0].0, sc[0].0 + 25, false); t.settle();
    t.combo(&name(0), &name(2)); t.settle(); ok!(t, "切回來還在", t.a().p.tail == tail && t.a().p.outro == "full" && t.a().p.start == 400, (t.a().p.tail, t.a().p.start));
    let all = format!("全部 {} 張（不分場景）", 961); t.combo(&name(2), &all); t.h.step(); t.m().cancel(); t.until(60.0, |a| !a.working()); t.settle();
    ok!(t, "切換途中取消，回到原場景", t.a().scene == sc[2] || t.a().scene == sc[3], t.a().scene); let back = t.a().scene; if back != sc[2] { t.combo(&all, &name(2)); t.until(60.0, |a| !a.working()); t.settle(); }
    // 場景 2 當作沒開過
    let k = comet_engine::store::key(t.a().q.as_ref().unwrap(), sc[1]); let n = comet_engine::cache::norm(folder); t.m().store.data["folders"][&n]["scenes"].as_object_mut().unwrap().shift_remove(&k);
    t.click("多個場景一次輸出…"); t.h.step(); t.h.step();
    ok!(t, "排隊視窗", t.say("1080p 29.97 fps") && (t.has("開始輸出 1 個") || t.has("開始輸出 2 個")), ""); 
    for i in 1..=3 { let on = if let Some(Ask::Queue { rows, .. }) = &t.a().ask { rows[i - 1].3 } else { panic!() }; if !on { t.click(&format!("場景 {i}")); } }
    let q = format!("{dir}/q"); let _ = std::fs::create_dir_all(&q); if let Some(Ask::Queue { folder, .. }) = &mut t.m().ask { *folder = q.clone(); }
    t.h.step(); t.click("開始輸出 3 個"); ok!(t, "開始後面板停用", t.a().working(), ""); let s = t.until(300.0, |a| !a.working()); t.h.step(); t.h.step();
    let ls = |q: &str| { let mut v: Vec<String> = std::fs::read_dir(q).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect(); v.sort(); v };
    ok!(t, "三個場景排隊輸出", t.say("完成 3 / 3 個場景") && ls(&q).len() == 3, (s, ls(&q))); t.close_dialog(); t.settle();
    let v = t.a().store.data["folders"][&n]["scenes"][&k].clone(); ok!(t, "沒開過的場景記下這次的設定", v["params"]["tail"] == tail && v["params"]["outro"] == "full" && v["first"].is_string(), &v);
    let pick = vec![sc[0], sc[2]]; t.m().start_queue(pick, q.clone(), true); t.until(200.0, |a| a.status.contains("（2/2）")); t.click("取消"); t.until(30.0, |a| !a.working()); t.h.step(); t.h.step();
    ok!(t, "排隊中途取消，保留完成的、不覆蓋、不留暫存檔", t.say("已取消，完成了 1 / 2") && ls(&q).len() == 4 && ls(&q).iter().any(|f| f.contains("(2)")) && !ls(&q).iter().any(|f| f.contains("輸出中")), ls(&q)); t.close_dialog(); t.settle();
    // 換設定後再排隊：舊的「自己的設定」不能蓋過目前畫面
    let ff = t.a().ffmpeg.clone().unwrap();
    let size = |f: &str| { let o = std::process::Command::new(&ff).args(["-hide_banner", "-i", f]).output().unwrap(); String::from_utf8_lossy(&o.stderr).lines().find(|l| l.contains("Video:")).unwrap_or("").to_string() };
    t.m().s.size = 3840; t.m().s.fps = "60".into(); t.m().p.glow = 0.4; t.m().changed(); t.settle();
    t.click("多個場景一次輸出…"); t.h.step(); t.h.step();
    let rows = |t: &T| if let Some(Ask::Queue { rows, .. }) = &t.a().ask { rows.iter().map(|r| r.2.clone()).collect::<Vec<_>>() } else { panic!() };
    let r = rows(&t); ok!(t, "清單列出目前的規格", r.iter().all(|x| x[1].contains("4K 60 fps") && x[1].contains(&format!("尾巴 {tail} 張")) && x[1].contains("光暈 40%")), &r);
    ok!(t, "取消勾選時效果用自己的、規格照目前", r[0][0].contains("4K 60 fps") && r[0][0].contains("尾巴 56 張") && r[0][0].contains("沒有光暈"), &r[0]);
    t.click("全部套用目前畫面的設定"); t.h.step(); let ok = t.say("尾巴 56 張"); ok!(t, "取消勾選會換成自己的設定", ok, ""); t.click("取消"); t.h.step();
    let q4 = format!("{dir}/q4"); let _ = std::fs::create_dir_all(&q4); let own = t.a().store.scene(t.a().q.as_ref().unwrap(), sc[0]);
    t.m().start_queue(vec![sc[0], sc[1], sc[2]], q4.clone(), true); let s = t.until(500.0, |a| !a.working()); t.h.step(); t.h.step();
    let v: Vec<(String, String)> = ls(&q4).iter().map(|f| (f.clone(), size(&format!("{q4}/{f}")))).collect();
    ok!(t, "三個場景都輸出 4K 60", v.len() == 3 && v.iter().all(|(f, i)| f.contains("4K_60") && i.contains("3840x2160") && i.contains("60 fps")), (s, &v)); t.close_dialog(); t.settle();
    let same = t.a().store.scene(t.a().q.as_ref().unwrap(), sc[0]) == own; ok!(t, "排隊不會改掉場景自己存的設定", same, "");
    t.combo(&name(2), &name(0)); t.until(60.0, |a| !a.working()); t.settle(); ok!(t, "換場景時解析度不會變回舊的", t.a().s.size == 3840 && t.a().s.fps == "60" && t.a().p.tail == 56, (&t.a().s.clone(), t.a().p.tail)); t.combo(&name(0), &name(2)); t.settle();
    t.m().s.size = 1920; t.m().s.fps = "29.97".into(); t.m().changed(); t.settle();
    t.m().start_export(&format!("{q}/c.mp4")); t.until(20.0, |a| a.status.contains('/')); t.m().cancel(); let s = t.until(20.0, |a| !a.working()); t.settle();
    ok!(t, "單支輸出取消", ls(&q).len() == 4, s); ok!(t, "取消後還能操作", t.a().canvas.size.is_some() && t.a().ask.is_none(), "");
    t.bad
}

fn main() {
    comet_engine::full_speed(0);
    let v: Vec<String> = std::env::args().collect();
    let n = if v[1] == "a" { a(&v[2], &v[3]) } else { b(&v[2], &v[3]) };
    println!("== {} 失敗 {n}", v[1]);
}

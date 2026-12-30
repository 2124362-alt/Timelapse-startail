#![windows_subsystem = "windows"]
//! 彗星星軌：把縮時照片做成星星拖著尾巴的影片。
use comet_engine::{full_speed, gui, video};

fn main() {
    full_speed(0);
    let mut v = eframe::egui::ViewportBuilder::default().with_title(gui::NAME).with_inner_size([1440.0, 860.0]).with_min_inner_size([900.0, 560.0]);
    if let Ok(i) = image::load_from_memory(include_bytes!("../icon.ico")) {
        let i = i.to_rgba8();
        v = v.with_icon(eframe::egui::IconData { width: i.width(), height: i.height(), rgba: i.into_raw() });
    }
    let opt = eframe::NativeOptions { viewport: v, renderer: eframe::Renderer::Glow, persist_window: false, ..Default::default() };
    let r = eframe::run_native("comet.startrail", opt, Box::new(|_| {
        let mut a = gui::App::new(&video::app_dir());
        if let Some(d) = std::env::args().skip(1).find(|d| std::path::Path::new(d).is_dir()) { a.open(&d); }
        Ok(Box::new(a))
    }));
    if let Err(e) = r {
        rfd::MessageDialog::new().set_title(gui::NAME).set_description(format!("視窗無法開啟，可能是顯示卡驅動程式的問題。\n{e}")).show();
    }
}

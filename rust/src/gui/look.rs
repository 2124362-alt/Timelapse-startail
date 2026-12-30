//! 配色、字型和共用的小元件。
use egui::*;

pub const ACCENT: Color32 = Color32::from_rgb(0xE9, 0xB9, 0x5C);
pub const INK: Color32 = Color32::from_rgb(0xE4, 0xE2, 0xDC);
pub const SOFT: Color32 = Color32::from_rgb(0xA3, 0xA1, 0x9B);
pub const STAGE: Color32 = Color32::from_rgb(0x13, 0x14, 0x16);
pub const PANEL: Color32 = Color32::from_rgb(0x1C, 0x1D, 0x20);
pub const CARD: Color32 = Color32::from_rgb(0x25, 0x27, 0x2B);
const BTN: Color32 = Color32::from_rgb(0x35, 0x38, 0x3E);
const LINE: Color32 = Color32::from_rgb(0x47, 0x4B, 0x52);
const ON: Color32 = Color32::from_rgb(0x5A, 0x4A, 0x26);
pub const BLUE: Color32 = Color32::from_rgb(0x8F, 0xD0, 0xFF);

pub fn apply(ctx: &Context) {
    let mut f = FontDefinitions::default();
    // 用 Windows 內建的正黑體，不必包進程式
    for (file, index) in [("msjh.ttc", 1), ("mingliu.ttc", 0), ("simsun.ttc", 0), ("segoeui.ttf", 0)] {
        let dir = std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into());
        if let Ok(b) = std::fs::read(format!(r"{dir}\Fonts\{file}")) {
            let mut d = FontData::from_owned(b);
            d.index = index;
            f.font_data.insert("cjk".into(), d.into());
            for k in [FontFamily::Proportional, FontFamily::Monospace] { f.families.get_mut(&k).unwrap().insert(0, "cjk".into()); }
            break;
        }
    }
    // 標題用粗體；沒有粗體字檔就用一般的
    let mut bold = f.families[&FontFamily::Proportional].clone();
    if let Ok(b) = std::fs::read(format!(r"{}\Fonts\msjhbd.ttc", std::env::var("WINDIR").unwrap_or_else(|_| r"C:\Windows".into()))) {
        let mut d = FontData::from_owned(b);
        d.index = 1;
        f.font_data.insert("cjk-bold".into(), d.into());
        bold.insert(0, "cjk-bold".into());
    }
    f.families.insert(FontFamily::Name("bold".into()), bold);
    ctx.set_fonts(f);
    ctx.set_theme(Theme::Dark);
    ctx.style_mut(|s| {
        let v = &mut s.visuals;
        v.override_text_color = None;
        v.panel_fill = PANEL;
        v.window_fill = CARD;
        v.window_stroke = Stroke::new(1.0_f32, LINE);
        v.extreme_bg_color = PANEL;
        v.selection.bg_fill = ACCENT;
        v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
        v.slider_trailing_fill = true;
        v.handle_shape = style::HandleShape::Circle;
        let w = &mut v.widgets;
        w.noninteractive.fg_stroke = Stroke::new(1.0_f32, INK);
        for (x, fill, line) in [(&mut w.inactive, BTN, LINE), (&mut w.hovered, Color32::from_rgb(0x40, 0x44, 0x4B), LINE),
                                (&mut w.active, ON, ACCENT), (&mut w.open, BTN, ACCENT)] {
            x.bg_fill = fill;
            x.weak_bg_fill = fill;
            x.bg_stroke = Stroke::new(1.0_f32, line);
            x.fg_stroke = Stroke::new(1.5_f32, INK);
            x.corner_radius = CornerRadius::same(6);
            x.expansion = 0.0;
        }
        for (k, n) in [(TextStyle::Body, 14.0), (TextStyle::Button, 14.0), (TextStyle::Small, 12.5)] {
            s.text_styles.insert(k, FontId::proportional(n));
        }
        s.text_styles.insert(TextStyle::Heading, FontId::new(15.0, FontFamily::Name("bold".into())));
        s.spacing.button_padding = vec2(10.0, 6.0);
        s.spacing.item_spacing = vec2(8.0, 8.0);
        s.spacing.interact_size.y = 28.0;
        s.spacing.icon_width = 18.0;
        s.spacing.slider_rail_height = 4.0;
        s.spacing.scroll = style::ScrollStyle::solid();
        s.interaction.selectable_labels = false;
    });
}

pub fn hint(ui: &mut Ui, t: &str) { ui.add(Label::new(RichText::new(t).small().color(SOFT)).wrap()); }

pub fn card(ui: &mut Ui, on: bool, title: &str, f: impl FnOnce(&mut Ui)) {
    Frame::new().fill(CARD).corner_radius(8).inner_margin(Margin::symmetric(14, 12)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add_enabled_ui(on, |ui| {
            ui.label(RichText::new(title).heading());
            f(ui);
        });
    });
    ui.add_space(2.0);
}

/// 整列寬的按鈕。
pub fn button(ui: &mut Ui, t: &str, on: bool) -> bool {
    let b = Button::new(t).fill(if on { ON } else { BTN }).stroke(Stroke::new(1.0_f32, if on { ACCENT } else { LINE }));
    ui.add_sized([ui.available_width(), 32.0], b).clicked()
}
pub fn primary(ui: &mut Ui, t: &str) -> bool {
    let c = if ui.is_enabled() { ACCENT } else { Color32::from_rgb(0x4A, 0x43, 0x35) };
    ui.add_sized([ui.available_width(), 38.0], Button::new(RichText::new(t).color(PANEL).strong()).fill(c).stroke(Stroke::NONE)).clicked()
}

/// 淺色把手的滑桿。marks 是要標出的位置。
pub fn track(ui: &mut Ui, name: &str, v: &mut f64, lo: f64, hi: f64, step: f64, marks: &[f64]) -> Response {
    ui.style_mut().visuals.widgets.inactive.bg_fill = LINE;
    ui.spacing_mut().interact_size.y = 22.0;
    let r = ui.add(Slider::new(v, lo..=hi).step_by(step).show_value(false));
    let now = *v;
    r.widget_info(|| WidgetInfo::slider(ui.is_enabled(), now, name));
    let k = r.rect.height() / 2.5; // 把手行程兩端各留一個半徑
    let at = |x: f64| r.rect.left() + k + ((x - lo) / (hi - lo)) as f32 * (r.rect.width() - 2.0 * k);
    for &m in marks { ui.painter().vline(at(m), r.rect.center().y - 10.0..=r.rect.center().y + 10.0, Stroke::new(2.4_f32, BLUE)); }
    ui.painter().circle_filled(pos2(at(now), r.rect.center().y), if r.hovered() || r.dragged() { 9.0 } else { 8.0 }, Color32::from_rgb(0xF4, 0xF1, 0xEA));
    r
}

/// 名稱在左、數值在右、下面一條滑桿。回傳有沒有改變。
pub fn slide(ui: &mut Ui, name: &str, v: &mut f64, lo: f64, hi: f64, step: f64, show: impl Fn(f64) -> String, tip: &str) -> bool {
    let hi = hi.max(lo + step * 1e-3);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.label(name);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| ui.label(RichText::new(show(*v)).color(ACCENT)));
        });
        ui.spacing_mut().slider_width = ui.available_width();
        let old = *v;
        let r = track(ui, name, v, lo, hi, step, &[]);
        if !tip.is_empty() { r.on_hover_text(tip); }
        if *v != old && step < 1.0 { *v = (*v / step).round() / (1.0 / step).round(); } // 1.9 不要存成 1.9000000000000001
        *v != old
    }).inner
}

pub fn combo<T: PartialEq + Clone>(ui: &mut Ui, id: &str, v: &mut T, items: &[(&str, T, bool)]) -> bool {
    let old = v.clone();
    let now = items.iter().find(|i| i.1 == *v).map_or("", |i| i.0);
    let w = ui.available_width();
    let r = ComboBox::from_id_salt(id).selected_text(now).width(w).show_ui(ui, |ui| {
        ui.style_mut().visuals.selection.bg_fill = ON;
        ui.style_mut().visuals.selection.stroke = Stroke::new(1.0_f32, INK);
        for (t, x, on) in items { ui.add_enabled_ui(*on, |ui| ui.selectable_value(v, x.clone(), *t)); }
    });
    r.response.widget_info(|| WidgetInfo::labeled(WidgetType::ComboBox, true, now)); // 螢幕報讀和自動測試用
    *v != old
}

pub fn check(ui: &mut Ui, v: &mut bool, t: &str) -> bool {
    ui.scope(|ui| {
        if *v {
            let x = &mut ui.style_mut().visuals.widgets;
            for w in [&mut x.inactive, &mut x.hovered, &mut x.active] { w.bg_fill = ACCENT; }
            x.inactive.fg_stroke = Stroke::new(2.0_f32, INK);
        } else { ui.style_mut().visuals.widgets.inactive.bg_fill = PANEL; }
        ui.checkbox(v, t).changed()
    }).inner
}

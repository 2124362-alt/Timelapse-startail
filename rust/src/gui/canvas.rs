//! 預覽畫面：縮放、移動、天空範圍筆刷。
use super::look::*;
use crate::img::B;
use crate::photo::Geometry;
use crate::sky::{Painter, SkyMask};
use egui::*;
use std::sync::Arc;

const GROUND: Color32 = Color32::from_rgba_premultiplied(0x6E, 0x1C, 0x12, 0x6E); // 地景的紅色半透明

struct Stroke_ { value: bool, at: Option<(f64, f64)>, button: PointerButton }

pub struct Canvas {
    pub empty: String,
    pub size: Option<(usize, usize)>,
    tex: Option<TextureHandle>,
    over: Option<TextureHandle>,
    pub geo: Option<Geometry>,
    pub zoom: f64,
    center: (f64, f64),
    pub mask: Option<B>,
    pub painter: Option<Arc<Painter>>,
    pub editing: bool,
    pub add: bool,
    pub brush: f64,
    pub snap: bool,
    undo: Vec<Vec<u8>>,
    stroke: Option<Stroke_>,
    dirty: bool, // 紅色遮罩要整張重畫
}

impl Default for Canvas {
    fn default() -> Self {
        Canvas { empty: String::new(), size: None, tex: None, over: None, geo: None, zoom: 1.0, center: (0.5, 0.5), mask: None, painter: None,
                 editing: false, add: true, brush: 40.0, snap: true, undo: vec![], stroke: None, dirty: true }
    }
}

impl Canvas {
    pub fn new(text: &str) -> Canvas { Canvas { empty: text.into(), ..Default::default() } }
    pub fn image(&mut self, ctx: &Context, a: &B) {
        let c = ColorImage::from_rgb([a.w, a.h], &a.d);
        match &mut self.tex { Some(t) => t.set(c, TextureOptions::LINEAR), None => self.tex = Some(ctx.load_texture("photo", c, TextureOptions::LINEAR)) }
        self.size = Some((a.w, a.h));
    }
    pub fn clear(&mut self, text: &str) {
        self.size = None;
        self.tex = None;
        self.empty = text.into();
    }
    pub fn scene(&mut self, g: Geometry, m: &SkyMask, p: Arc<Painter>) {
        self.geo = Some(g);
        self.painter = Some(p);
        self.undo.clear();
        self.stroke = None;
        (self.zoom, self.center) = (1.0, (0.5, 0.5));
        self.set_mask(&m.sky);
    }
    pub fn frame(&mut self, g: Geometry) { self.geo = Some(g); self.dirty = true; }
    pub fn set_mask(&mut self, m: &B) { self.mask = Some(m.clone()); self.dirty = true; }
    pub fn remember(&mut self) {
        if let Some(m) = &self.mask {
            self.undo.push(m.d.chunks(8).map(|c| c.iter().enumerate().fold(0, |a, (i, &v)| a | (v != 0) as u8 * (1 << i))).collect());
            if self.undo.len() > 60 { self.undo.remove(0); }
        }
    }
    pub fn undo(&mut self) -> bool {
        if self.stroke.is_some() { return false; }
        let (Some(u), Some(m)) = (self.undo.pop(), &mut self.mask) else { return false };
        for (i, v) in m.d.iter_mut().enumerate() { *v = u[i / 8] >> (i % 8) & 1; }
        self.dirty = true;
        true
    }

    pub fn rect(&self, r: Rect) -> Rect {
        let (w, h) = self.size.map_or((16.0, 9.0), |s| (s.0 as f64, s.1 as f64));
        let (rw, rh) = (r.width() as f64, r.height() as f64);
        let k = (rw / w).min(rh / h) * self.zoom;
        let (w, h) = (w * k, h * k);
        let at = |all: f64, n: f64, c: f64| if n <= all { (all - n) / 2.0 } else { (all / 2.0 - c * n).max(all - n).min(0.0) };
        Rect::from_min_size(r.min + vec2(at(rw, w, self.center.0) as f32, at(rh, h, self.center.1) as f32), vec2(w as f32, h as f32))
    }
    fn to_mask(&self, p: Pos2, r: Rect) -> (f64, f64) {
        let g = self.geo.as_ref().unwrap();
        ((p.x - r.min.x) as f64 / r.width() as f64 * g.cw as f64 + g.cx as f64, (p.y - r.min.y) as f64 / r.height() as f64 * g.ch as f64 + g.cy as f64)
    }

    fn part(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> ColorImage {
        let (g, m) = (self.geo.as_ref().unwrap(), self.mask.as_ref().unwrap());
        let px = (y0..y1).flat_map(|y| (x0..x1).map(move |x| (x, y))).map(|(x, y)| {
            let (x, y) = (x + g.cx, y + g.cy);
            if x < m.w && y < m.h && m.d[y * m.w + x] == 0 { GROUND } else { Color32::TRANSPARENT }
        }).collect();
        ColorImage::new([x1 - x0, y1 - y0], px)
    }
    fn overlay(&mut self, ctx: &Context) {
        if !self.dirty || self.mask.is_none() { return; }
        let Some((w, h)) = self.geo.as_ref().map(|g| (g.cw, g.ch)) else { return };
        let c = self.part(0, 0, w, h);
        match &mut self.over { Some(t) => t.set(c, TextureOptions::LINEAR), None => self.over = Some(ctx.load_texture("ground", c, TextureOptions::LINEAR)) }
        self.dirty = false;
    }

    fn dab(&mut self, p: Pos2, r: Rect) {
        let (x, y) = self.to_mask(p, r);
        let (Some(s), Some(m), Some(pt)) = (&mut self.stroke, &mut self.mask, &self.painter) else { return };
        let (px, py) = s.at.unwrap_or((x, y));
        let n = (((x - px).hypot(y - py) / (self.brush / 3.0).max(1.0)) as usize).max(1);
        let mut b: Option<[usize; 4]> = None;
        for k in 1..=n {
            let t = k as f64 / n as f64;
            if let Some(q) = pt.dab(m, px + (x - px) * t, py + (y - py) * t, self.brush, s.value, self.snap) {
                b = Some(b.map_or(q, |b| [b[0].min(q[0]), b[1].min(q[1]), b[2].max(q[2]), b[3].max(q[3])]));
            }
        }
        s.at = Some((x, y));
        let g = self.geo.as_ref().unwrap();
        if let Some(b) = b {
            let (x0, y0) = (b[0].saturating_sub(g.cx), b[1].saturating_sub(g.cy));
            let (x1, y1) = (b[2].saturating_sub(g.cx).min(g.cw), b[3].saturating_sub(g.cy).min(g.ch));
            if x0 < x1 && y0 < y1 {
                let c = self.part(x0, y0, x1, y1);
                if let Some(t) = &mut self.over { t.set_partial([x0, y0], c, TextureOptions::LINEAR); }
            }
        }
    }

    /// 畫出來並處理滑鼠。回傳 true = 剛塗完一筆。
    pub fn show(&mut self, ui: &mut Ui, enabled: bool) -> bool {
        let area = ui.available_rect_before_wrap();
        let resp = ui.allocate_rect(area, Sense::click_and_drag());
        let p = ui.painter_at(area);
        p.rect_filled(area, 0, STAGE);
        let Some(tex) = self.tex.as_ref().map(|t| t.id()) else {
            p.text(area.center(), Align2::CENTER_CENTER, &self.empty, FontId::proportional(16.0), SOFT);
            return false;
        };
        if self.editing { self.overlay(ui.ctx()); }
        let mut done = false;
        let mouse = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
        let mut r = self.rect(area);
        if let Some(m) = resp.hover_pos() {
            let wheel = ui.input(|i| i.raw_scroll_delta.y) as f64;
            if wheel != 0.0 {                                    // 游標下的那一點縮放後留在原位
                let (fx, fy) = ((m.x - r.min.x) as f64 / r.width() as f64, (m.y - r.min.y) as f64 / r.height() as f64);
                self.zoom = (self.zoom * 1.25f64.powf(wheel / 50.0)).clamp(1.0, 12.0);
                let w = self.rect(area);
                self.center = ((fx - (m.x - area.center().x) as f64 / w.width() as f64).clamp(0.0, 1.0),
                               (fy - (m.y - area.center().y) as f64 / w.height() as f64).clamp(0.0, 1.0));
                if self.zoom == 1.0 { self.center = (0.5, 0.5); }
                r = self.rect(area);
            }
        }
        let paint = enabled && self.editing && self.mask.is_some() && self.painter.is_some();
        if let (true, None) = (paint, &self.stroke) {
            for b in [PointerButton::Primary, PointerButton::Secondary] {
                if resp.hovered() && ui.input(|i| i.pointer.button_pressed(b)) {
                    self.remember();
                    self.stroke = Some(Stroke_ { value: self.add == (b == PointerButton::Primary), at: None, button: b });
                }
            }
        }
        if let Some(b) = self.stroke.as_ref().map(|s| s.button) {
            let moves: Vec<Pos2> = ui.input(|i| i.events.iter().filter_map(|e| if let Event::PointerMoved(p) = e { Some(*p) } else { None }).collect());
            if moves.is_empty() { if let (Some(m), true) = (mouse, self.stroke.as_ref().unwrap().at.is_none()) { self.dab(m, r); } }
            for m in moves { self.dab(m, r); }
            if !ui.input(|i| i.pointer.button_down(b)) { self.stroke = None; done = true; }
        } else if resp.dragged_by(PointerButton::Middle) || (!self.editing && resp.dragged_by(PointerButton::Primary)) {
            let d = resp.drag_delta();
            self.center = ((self.center.0 - d.x as f64 / r.width() as f64).clamp(0.0, 1.0), (self.center.1 - d.y as f64 / r.height() as f64).clamp(0.0, 1.0));
            if self.zoom > 1.0 { ui.ctx().set_cursor_icon(CursorIcon::Grabbing); }
            r = self.rect(area);
        }
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        p.image(tex, r, uv, Color32::WHITE);
        if self.editing {
            if let Some(o) = &self.over { p.image(o.id(), r, uv, Color32::WHITE); }
            if let (Some(m), Some(g), true) = (mouse, &self.geo, paint) {
                let k = self.brush as f32 * r.width() / g.cw as f32;
                let add = self.stroke.as_ref().map_or(self.add, |s| s.value);
                p.circle_stroke(m, k, Stroke::new(3.5_f32, Color32::from_black_alpha(170)));
                p.circle_stroke(m, k, Stroke::new(1.6_f32, if add { BLUE } else { Color32::from_rgb(0xFF, 0x8A, 0x70) }));
            }
        }
        done
    }
}

//! The Modern popup from NoiseToggle for Windows, drawn with tiny-skia.

use cosmic_text::{Attrs, Buffer, Color as TextColor, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};
use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform};

use super::icons::{self, ChannelGlyph};

pub const WIDTH: u32 = 372;
pub const HEIGHT: u32 = 120;

const SEGMENTS: u32 = 24;
const SEGMENT_GAP: f32 = 3.0;
const METER: (f32, f32, f32, f32) = (88.0, 88.0, 268.0, 8.0);

const PANEL: u32 = 0xFF17_181B;
const CONTROL: u32 = 0xFF25_262A;
const HOVER: u32 = 0xFF2E_3034;
const BORDER: u32 = 0xFF2A_2B30;
const TEXT: u32 = 0xFFEC_EDEF;
const MUTED: u32 = 0xFFA1_A4AB;
const FAINT: u32 = 0xFF6E_7178;
const ACCENT: u32 = 0xFFDA_DDE2;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HudModel {
    pub title: String,
    /// Channel name the icon is picked from.
    pub icon: String,
    pub detail: String,
    /// 0 to 1.
    pub volume: f64,
    pub muted: bool,
    pub peak: f32,
    pub adjusting: bool,
    pub selected: usize,
    pub count: usize,
    /// Replaces the volume display when set.
    pub status: String,
}

pub struct Fonts {
    system: FontSystem,
    cache: SwashCache,
}

impl Fonts {
    pub fn load() -> Self {
        let mut system = FontSystem::new();
        // The desktop's own sans-serif choice, which the font library does not know.
        let family = std::process::Command::new("fc-match").args(["-f", "%{family[0]}", "sans-serif"]).output();
        if let Ok(output) = family
            && output.status.success()
            && let Ok(name) = String::from_utf8(output.stdout)
            && !name.is_empty()
        {
            system.db_mut().set_sans_serif_family(name);
        }
        Self { system, cache: SwashCache::new() }
    }

    fn shape(&mut self, text: &str, size: f32, bold: bool) -> (Buffer, f32) {
        let mut buffer = Buffer::new(&mut self.system, Metrics::new(size, size * 1.3));
        buffer.set_size(&mut self.system, None, None);
        let weight = if bold { Weight::SEMIBOLD } else { Weight::NORMAL };
        let attrs = Attrs::new().family(Family::SansSerif).weight(weight);
        buffer.set_text(&mut self.system, text, attrs, Shaping::Advanced);
        buffer.shape_until_scroll(&mut self.system, false);
        let width = buffer.layout_runs().map(|run| run.line_w).fold(0.0, f32::max);
        (buffer, width)
    }
}

/// Drawing surface in device pixels.
pub struct Canvas {
    pixmap: Pixmap,
}

fn paint(argb: u32) -> Paint<'static> {
    let [a, r, g, b] = argb.to_be_bytes();
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color(Color::from_rgba8(r, g, b, a));
    paint
}

fn arc(path: &mut PathBuilder, bounds: (f32, f32, f32, f32), start: f32, sweep: f32) {
    let (x, y, w, h) = bounds;
    const STEPS: u32 = 32;
    for step in 0..=STEPS {
        let angle = (start + sweep * step as f32 / STEPS as f32).to_radians();
        let point = (x + w / 2.0 * (1.0 + angle.cos()), y + h / 2.0 * (1.0 + angle.sin()));
        if step == 0 && path.is_empty() { path.move_to(point.0, point.1) } else { path.line_to(point.0, point.1) }
    }
}

fn rounded(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    let d = 2.0 * radius.min(w / 2.0).min(h / 2.0);
    let mut path = PathBuilder::new();
    arc(&mut path, (x, y, d, d), 180.0, 90.0);
    arc(&mut path, (x + w - d, y, d, d), 270.0, 90.0);
    arc(&mut path, (x + w - d, y + h - d, d, d), 0.0, 90.0);
    arc(&mut path, (x, y + h - d, d, d), 90.0, 90.0);
    path.close();
    path.finish()
}

fn segments(points: &[(f32, f32)], close: bool) -> Option<Path> {
    let mut path = PathBuilder::new();
    for (index, (x, y)) in points.iter().enumerate() {
        if index == 0 { path.move_to(*x, *y) } else { path.line_to(*x, *y) }
    }
    if close {
        path.close();
    }
    path.finish()
}

#[allow(clippy::too_many_arguments)]
impl Canvas {
    fn fill(&mut self, argb: u32, path: Option<Path>) {
        if let Some(path) = path {
            self.pixmap.fill_path(&path, &paint(argb), FillRule::Winding, Transform::identity(), None);
        }
    }

    fn stroke(&mut self, argb: u32, path: Option<Path>, width: f32) {
        if let Some(path) = path {
            let stroke = Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
            self.pixmap.stroke_path(&path, &paint(argb), &stroke, Transform::identity(), None);
        }
    }

    pub fn fill_rounded(&mut self, argb: u32, x: f32, y: f32, w: f32, h: f32, radius: f32) {
        self.fill(argb, rounded(x, y, w, h, radius));
    }

    pub fn stroke_rounded_with(&mut self, argb: u32, x: f32, y: f32, w: f32, h: f32, radius: f32, width: f32) {
        self.stroke(argb, rounded(x, y, w, h, radius), width);
    }

    pub fn stroke_line(&mut self, argb: u32, x1: f32, y1: f32, x2: f32, y2: f32, width: f32) {
        self.stroke(argb, segments(&[(x1, y1), (x2, y2)], false), width);
    }

    pub fn stroke_polyline(&mut self, argb: u32, points: &[(f32, f32)], width: f32) {
        self.stroke(argb, segments(points, false), width);
    }

    pub fn stroke_polygon(&mut self, argb: u32, points: &[(f32, f32)], width: f32) {
        self.stroke(argb, segments(points, true), width);
    }

    pub fn fill_ellipse(&mut self, argb: u32, x: f32, y: f32, w: f32, h: f32) {
        self.fill(argb, Rect::from_xywh(x, y, w, h).and_then(PathBuilder::from_oval));
    }

    pub fn stroke_ellipse(&mut self, argb: u32, x: f32, y: f32, w: f32, h: f32, width: f32) {
        self.stroke(argb, Rect::from_xywh(x, y, w, h).and_then(PathBuilder::from_oval), width);
    }

    pub fn stroke_arc(&mut self, argb: u32, x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32, width: f32) {
        let mut path = PathBuilder::new();
        arc(&mut path, (x, y, w, h), start, sweep);
        self.stroke(argb, path.finish(), width);
    }

    /// Text from `x`, cut with an ellipsis at `room`, or ending at `x + room`.
    fn text(&mut self, fonts: &mut Fonts, text: &str, size: f32, bold: bool, argb: u32, (x, y, room): (f32, f32, f32), right: bool) {
        let (mut buffer, mut width) = fonts.shape(text, size, bold);
        let mut kept: Vec<char> = text.chars().collect();
        while width > room && !kept.is_empty() {
            kept.pop();
            let shorter = format!("{}\u{2026}", kept.iter().collect::<String>().trim_end());
            (buffer, width) = fonts.shape(&shorter, size, bold);
        }
        let left = (if right { x + room - width } else { x }).round() as i32;
        let top = y.round() as i32;
        let [_, r, g, b] = argb.to_be_bytes();
        let pixmap = &mut self.pixmap;
        buffer.draw(&mut fonts.system, &mut fonts.cache, TextColor::rgb(r, g, b), |px, py, w, h, color| {
            if let Some(rect) = Rect::from_xywh((left + px) as f32, (top + py) as f32, w as f32, h as f32) {
                let mut paint = Paint::default();
                paint.set_color(Color::from_rgba8(color.r(), color.g(), color.b(), color.a()));
                pixmap.fill_rect(rect, &paint, Transform::identity(), None);
            }
        });
    }
}

/// A channel's icon in white, as RGBA, for the window.
pub fn icon(channel: &str, size: u32) -> Vec<u8> {
    let mut canvas = Canvas { pixmap: Pixmap::new(size, size).expect("icons have a fixed, valid size") };
    let side = size as f32;
    icons::draw(&mut canvas, icons::glyph_for(channel), 0.0, 0.0, side, side * 0.068, 0xFFFF_FFFF);
    canvas.pixmap.take()
}

pub fn render(fonts: &mut Fonts, model: &HudModel, scale: u32) -> Pixmap {
    let s = scale as f32;
    let (width, height) = (WIDTH as f32, HEIGHT as f32);
    let pixmap = Pixmap::new(WIDTH * scale, HEIGHT * scale).expect("the popup has a fixed, valid size");
    let mut canvas = Canvas { pixmap };
    canvas.fill_rounded(PANEL, 0.5 * s, 0.5 * s, (width - 1.0) * s, (height - 1.0) * s, 10.0 * s);
    canvas.stroke_rounded_with(BORDER, 0.5 * s, 0.5 * s, (width - 1.0) * s, (height - 1.0) * s, 10.0 * s, s);

    let status = !model.status.is_empty();
    let percentage = (model.volume.clamp(0.0, 1.0) * 100.0).round() as u32;
    let muted = !status && (model.muted || percentage == 0);

    canvas.fill_rounded(CONTROL, 16.0 * s, 16.0 * s, 56.0 * s, 56.0 * s, 8.0 * s);
    if model.adjusting {
        canvas.stroke_rounded_with(ACCENT, 16.75 * s, 16.75 * s, 54.5 * s, 54.5 * s, 8.5 * s, 1.5 * s);
    }
    let glyph = if status { ChannelGlyph::Generic } else { icons::glyph_for(&model.icon) };
    let glyph_color = if status || muted { FAINT } else { TEXT };
    icons::draw(&mut canvas, glyph, 31.0 * s, 31.0 * s, 26.0 * s, 1.75 * s, glyph_color);

    if status {
        canvas.text(fonts, &model.status, 15.0 * s, true, MUTED, (88.0 * s, 17.0 * s, 268.0 * s), false);
        return canvas.pixmap;
    }

    canvas.text(fonts, &model.title, 15.0 * s, true, TEXT, (88.0 * s, 17.0 * s, 190.0 * s), false);
    canvas.text(fonts, &model.detail, 12.0 * s, false, MUTED, (88.0 * s, 42.0 * s, 268.0 * s), false);
    if muted {
        canvas.text(fonts, "Muted", 15.0 * s, true, MUTED, (284.0 * s, 17.0 * s, 72.0 * s), true);
    } else {
        canvas.text(fonts, &format!("{percentage}%"), 22.0 * s, true, TEXT, (284.0 * s, 12.0 * s, 72.0 * s), true);
    }

    let (x, y, w, h) = METER;
    let segment = (w - SEGMENT_GAP * (SEGMENTS - 1) as f32) / SEGMENTS as f32;
    let filled = (percentage * SEGMENTS).div_ceil(100);
    let fill = if model.adjusting && !muted { ACCENT } else { MUTED };
    for index in 0..SEGMENTS {
        let color = if index < filled { fill } else { HOVER };
        canvas.fill_rounded(color, (x + index as f32 * (segment + SEGMENT_GAP)) * s, y * s, segment * s, h * s, 2.0 * s);
    }

    canvas.fill_rounded(HOVER, 26.0 * s, 62.0 * s, 36.0 * s, 2.0 * s, s);
    if model.peak > 0.0 {
        let level = (36.0 * model.peak.min(1.0)).max(2.0);
        canvas.fill_rounded(MUTED, 26.0 * s, 62.0 * s, level * s, 2.0 * s, s);
    }

    // One pip per channel, the selected one wider, centred under the tile.
    if (2..=6).contains(&model.count) {
        let mut x = 44.0 - (model.count as f32 * 8.0 + 4.0) / 2.0;
        for index in 0..model.count {
            let (w, color) = if index == model.selected { (12.0, ACCENT) } else { (4.0, HOVER) };
            canvas.fill_rounded(color, x * s, 90.0 * s, w * s, 4.0 * s, 2.0 * s);
            x += w + 4.0;
        }
    }
    canvas.pixmap
}

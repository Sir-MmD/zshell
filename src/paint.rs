//! Draws terminal lines into pictures, one per line, at the real pixels of the display.
//! Letters come from fonts. Lines, blocks and Powerline shapes are drawn here, so they always join up.

use crate::screen::{Cell, Style};
use cosmic_text::{Attrs, Buffer, Family, FontSystem, Metrics, Shaping, SwashCache, SwashContent, Weight, fontdb};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

pub const BUILT_IN_FONT: &str = "IBM Plex Mono";

/// A drawn piece of a letter: its place inside the cell and its pixels.
struct Stamp {
    x: i32,
    y: i32,
    w: usize,
    data: Vec<u8>,
    ink: Ink,
}

#[derive(Clone, Copy, PartialEq)]
enum Ink {
    /// One byte per pixel, painted in the color of the text.
    Text,
    /// Four bytes per pixel: how much of red, green and blue belongs to the text.
    Fine,
    /// Four bytes per pixel with colors of their own, such as emoji.
    Own,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    ch: char,
    marks: Option<Box<str>>,
    bold: bool,
    italic: bool,
}

/// Which font, at which size in real pixels, with how much extra room.
#[derive(Clone, Debug, PartialEq)]
pub struct FontSpec {
    pub family: String,
    pub px: f32,
    pub extra_w: i32,
    pub extra_h: i32,
    pub drawing: Drawing,
    /// This background is left out, so that a picture behind the text shows.
    pub clear: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Smooth {
    Not,
    #[default]
    Gray,
    /// Uses the three colors of each pixel, for sharper letters on ordinary displays.
    Fine,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Drawing {
    /// A font of its own for Chinese, Japanese and Korean.
    pub asian: Option<String>,
    pub smooth: Smooth,
    /// Emoji in color.
    pub emoji: bool,
    /// Draw lines and Powerline symbols here, not with the font.
    pub lines: bool,
    pub powerline: bool,
}

impl Default for Drawing {
    fn default() -> Self { Drawing { asian: None, smooth: Smooth::Gray, emoji: true, lines: true, powerline: true } }
}

pub struct Painter {
    fonts: FontSystem,
    swash: SwashCache,
    scaler: swash::scale::ScaleContext,
    spec: FontSpec,
    glyphs: HashMap<Key, Rc<Vec<Stamp>>>,
    pub cell_w: usize,
    pub cell_h: usize,
    /// From the top of the cell to the line letters stand on.
    base: f32,
}

impl Painter {
    pub fn new(spec: FontSpec) -> Painter {
        // The built-in font is always there. The rest of the system serves other scripts and emoji.
        let mut db = fontdb::Database::new();
        for data in [
            &include_bytes!("../ui/fonts/IBMPlexMono-Regular.ttf")[..],
            &include_bytes!("../ui/fonts/IBMPlexMono-SemiBold.ttf")[..],
        ] {
            db.load_font_source(fontdb::Source::Binary(Arc::new(data)));
        }
        db.load_system_fonts();
        db.set_monospace_family(BUILT_IN_FONT);
        let locale = std::env::var("LANG").ok().and_then(|l| l.split('.').next().map(|l| l.replace('_', "-")));
        let fonts = FontSystem::new_with_locale_and_db(locale.unwrap_or_else(|| "en-US".into()), db);
        let mut p = Painter {
            fonts,
            swash: SwashCache::new(),
            scaler: swash::scale::ScaleContext::new(),
            spec: spec.clone(),
            glyphs: HashMap::new(),
            cell_w: 1,
            cell_h: 1,
            base: 0.0,
        };
        p.measure();
        p
    }

    pub fn spec(&self) -> &FontSpec { &self.spec }

    pub fn families(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .fonts
            .db()
            .faces()
            .filter(|f| f.monospaced)
            .filter_map(|f| f.families.first().map(|(n, _)| n.clone()))
            .collect();
        names.sort();
        names.dedup();
        names
    }

    fn measure(&mut self) {
        let px = self.spec.px;
        let buffer = self.shape("M", false, false);
        let (mut advance, mut ascent, mut descent) = (px * 0.6, px * 0.95, px * 0.25);
        if let Some(glyph) = buffer.layout_runs().next().and_then(|r| r.glyphs.first().cloned()) {
            advance = glyph.w;
            if let Some(font) = self.fonts.get_font(glyph.font_id, glyph.font_weight) {
                let m = font.as_swash().metrics(&[]);
                let scale = px / m.units_per_em as f32;
                (ascent, descent) = (m.ascent * scale, m.descent * scale + m.leading.max(0.0) * scale);
            }
        }
        self.cell_w = (advance.round() as i32 + self.spec.extra_w).max(2) as usize;
        let natural = (ascent + descent).ceil();
        self.cell_h = (natural as i32 + self.spec.extra_h).max(4) as usize;
        self.base = (ascent + (self.cell_h as f32 - natural) / 2.0).round();
    }

    fn shape(&mut self, text: &str, bold: bool, italic: bool) -> Buffer {
        let px = self.spec.px;
        let mut buffer = Buffer::new_empty(Metrics::new(px, px * 1.3));
        let attrs = Attrs::new()
            .family(Family::Name(self.spec.drawing.asian.as_ref().filter(|_| text.chars().next().is_some_and(asian)).unwrap_or(&self.spec.family)))
            .weight(if bold { Weight::SEMIBOLD } else { Weight::NORMAL })
            .style(if italic { cosmic_text::Style::Italic } else { cosmic_text::Style::Normal });
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        buffer
    }

    fn glyph(&mut self, cell: &Cell) -> Rc<Vec<Stamp>> {
        let key = Key { ch: cell.ch, marks: cell.marks.clone(), bold: cell.style.bold, italic: cell.style.italic };
        if let Some(found) = self.glyphs.get(&key) {
            return found.clone();
        }
        let drawn = if cell.ch >= '\u{E000}' { self.spec.drawing.powerline } else { self.spec.drawing.lines };
        let stamps = match shape_of(cell.ch, self.cell_w, self.cell_h).filter(|_| drawn) {
            Some(data) => vec![Stamp { x: 0, y: 0, w: self.cell_w, data, ink: Ink::Text }],
            None => self.letters(&key),
        };
        let stamps = Rc::new(stamps);
        // Endless different characters should not fill the memory.
        if self.glyphs.len() > 20_000 {
            self.glyphs.clear();
        }
        self.glyphs.insert(key, stamps.clone());
        stamps
    }

    fn letters(&mut self, key: &Key) -> Vec<Stamp> {
        let mut text = String::from(key.ch);
        text.push_str(key.marks.as_deref().unwrap_or(""));
        let buffer = self.shape(&text, key.bold, key.italic);
        let mut out = Vec::new();
        for run in buffer.layout_runs() {
            for glyph in run.glyphs {
                let at = glyph.physical((0.0, 0.0), 1.0);
                let Some(mut image) = self.swash.get_image_uncached(&mut self.fonts, at.cache_key) else { continue };
                let mut ink = if image.content == SwashContent::Color { Ink::Own } else { Ink::Text };
                match self.spec.drawing.smooth {
                    // A picture behind the text may have any color, so parts of pixels cannot be mixed with it.
                    Smooth::Fine if ink == Ink::Text && self.spec.clear.is_none() => if let Some(fine) = self.fine(at.cache_key) { (image, ink) = (fine, Ink::Fine) },
                    Smooth::Not if ink == Ink::Text => image.data.iter_mut().for_each(|a| *a = if *a >= 110 { 255 } else { 0 }),
                    _ => {}
                }
                if ink == Ink::Own && !self.spec.drawing.emoji {
                    // Dark parts of the picture become text, bright parts let the background through.
                    let gray = |p: &[u8; 4]| (p[3] as u32 * (320 - (p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) / 256) / 320) as u8;
                    (image.data, ink) = (image.data.as_chunks::<4>().0.iter().map(gray).collect(), Ink::Text);
                }
                let p = image.placement;
                out.push(Stamp { x: at.x + p.left, y: self.base as i32 + at.y - p.top, w: p.width as usize, ink, data: image.data });
            }
        }
        out
    }

    /// The same letter with a value for each of the three colors of a pixel.
    fn fine(&mut self, key: cosmic_text::CacheKey) -> Option<cosmic_text::SwashImage> {
        use swash::scale::{Render, Source};
        let font = self.fonts.get_font(key.font_id, key.font_weight)?;
        let mut scaler = self.scaler.builder(font.as_swash()).size(f32::from_bits(key.font_size_bits)).hint(true).build();
        Render::new(&[Source::Outline]).format(swash::zeno::Format::Subpixel).render(&mut scaler, key.glyph_id)
    }

    /// Draws one line of cells.
    pub fn row(&mut self, cells: &[Cell]) -> SharedPixelBuffer<Rgba8Pixel> {
        let (cw, ch) = (self.cell_w, self.cell_h);
        let width = cells.len() * cw;
        let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(width as u32, ch as u32);
        let mut canvas = Canvas { px: buffer.make_mut_slice(), w: width, h: ch };
        for (i, cell) in cells.iter().enumerate() {
            // New pictures are see-through, so nothing has to be done for that.
            if self.spec.clear != Some(cell.bg) { canvas.fill(i * cw, 0, cw, ch, cell.bg) }
        }
        let thin = (self.spec.px / 14.0).round().max(1.0) as usize;
        for (i, cell) in cells.iter().enumerate() {
            let x = i * cw;
            let Style { under, strike, wide, spacer, cursor, .. } = cell.style;
            if spacer {
                continue;
            }
            let span = if wide { cw * 2 } else { cw };
            if cell.ch > ' ' {
                for stamp in self.glyph(cell).iter() {
                    canvas.stamp(x as i32, stamp, cell.fg);
                }
            }
            let y = (self.base as usize + thin + 1).min(ch - thin);
            match under {
                1 => canvas.fill(x, y, span, thin, cell.line),
                2 => {
                    canvas.fill(x, y.saturating_sub(thin), span, thin, cell.line);
                    canvas.fill(x, (y + thin).min(ch - thin), span, thin, cell.line);
                }
                3 => {
                    for dx in 0..span {
                        let wave = ((x + dx) as f32 / cw as f32 * std::f32::consts::TAU).sin();
                        let dy = (y as f32 + wave * thin as f32).round().clamp(0.0, (ch - thin) as f32) as usize;
                        canvas.fill(x + dx, dy, 1, thin, cell.line);
                    }
                }
                4 | 5 => {
                    let dash = if under == 4 { thin } else { (cw / 3).max(1) };
                    for dx in (0..span).filter(|dx| (x + dx) / dash % 2 == 0) {
                        canvas.fill(x + dx, y, 1, thin, cell.line);
                    }
                }
                _ => {}
            }
            if strike {
                canvas.fill(x, (self.base * 0.68) as usize, span, thin, cell.fg);
            }
            let edge = thin.max(ch / 12);
            match cursor {
                1 => {
                    for (x, y, w, h) in [(x, 0, span, thin), (x, ch - thin, span, thin), (x, 0, thin, ch), (x + span - thin, 0, thin, ch)] {
                        canvas.fill(x, y, w, h, cell.line);
                    }
                }
                2 => canvas.fill(x, 0, edge, ch, cell.line),
                3 => canvas.fill(x, ch - edge, span, edge, cell.line),
                _ => {}
            }
        }
        buffer
    }
}

struct Canvas<'a> {
    px: &'a mut [Rgba8Pixel],
    w: usize,
    h: usize,
}

impl Canvas<'_> {
    fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, color: u32) {
        let color = Rgba8Pixel { r: (color >> 16) as u8, g: (color >> 8) as u8, b: color as u8, a: 255 };
        let (left, right) = (x.min(self.w), (x + w).min(self.w));
        for row in y..(y + h).min(self.h) {
            self.px[row * self.w + left..row * self.w + right].fill(color);
        }
    }

    fn stamp(&mut self, at: i32, s: &Stamp, color: u32) {
        let depth = if s.ink == Ink::Text { 1 } else { 4 };
        if s.w == 0 {
            return;
        }
        let ink = [(color >> 16) as u8, (color >> 8) as u8, color as u8];
        for (row, line) in s.data.chunks_exact(s.w * depth).enumerate() {
            let y = s.y + row as i32;
            if y < 0 || y >= self.h as i32 {
                continue;
            }
            for (col, src) in line.chunks_exact(depth).enumerate() {
                let x = at + s.x + col as i32;
                let parts = if s.ink == Ink::Fine { [src[0], src[1], src[2]] } else { [src[depth - 1]; 3] };
                if parts == [0; 3] || x < 0 || x >= self.w as i32 {
                    continue;
                }
                let dst = &mut self.px[y as usize * self.w + x as usize];
                let src = if s.ink == Ink::Own { [src[0], src[1], src[2]] } else { ink };
                if dst.a == 255 {
                    let blend = |d: u8, s: u8, a: u8| ((d as u32 * (255 - a as u32) + s as u32 * a as u32 + 127) / 255) as u8;
                    (dst.r, dst.g, dst.b) = (blend(dst.r, src[0], parts[0]), blend(dst.g, src[1], parts[1]), blend(dst.b, src[2], parts[2]));
                } else {
                    let (a, below) = (parts[0] as u32, dst.a as u32 * (255 - parts[0] as u32) / 255);
                    let blend = |d: u8, s: u8| ((d as u32 * below + s as u32 * a) / (a + below)) as u8;
                    *dst = Rgba8Pixel { r: blend(dst.r, src[0]), g: blend(dst.g, src[1]), b: blend(dst.b, src[2]), a: (a + below) as u8 };
                }
            }
        }
    }
}

/// Arms of U+2500 to U+257F: left, up, right, down. 0 none, 1 thin, 2 thick, 3 double.
/// `-` marks shapes that are not made of arms.
const ARMS: [&str; 128] = [
    "1010", "2020", "0101", "0202", "-", "-", "-", "-", "-", "-", "-", "-", "0011", "0021", "0012", "0022",
    "1001", "2001", "1002", "2002", "0110", "0120", "0210", "0220", "1100", "2100", "1200", "2200", "0111", "0121", "0211", "0112",
    "0212", "0221", "0122", "0222", "1101", "2101", "1201", "1102", "1202", "2201", "2102", "2202", "1011", "2011", "1021", "2021",
    "1012", "2012", "1022", "2022", "1110", "2110", "1120", "2120", "1210", "2210", "1220", "2220", "1111", "2111", "1121", "2121",
    "1211", "1112", "1212", "2211", "1221", "2112", "1122", "2221", "2122", "2212", "1222", "2222", "-", "-", "-", "-",
    "3030", "0303", "0031", "0013", "0033", "3001", "1003", "3003", "0130", "0310", "0330", "3100", "1300", "3300", "0131", "0313",
    "0333", "3101", "1303", "3303", "3031", "1013", "3033", "3130", "1310", "3330", "3131", "1313", "3333", "-", "-", "-",
    "-", "-", "-", "-", "1000", "0100", "0010", "0001", "2000", "0200", "0020", "0002", "1020", "0102", "2010", "0201",
];

/// Characters that a font for Chinese, Japanese or Korean draws.
fn asian(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11FF}' | '\u{2E80}'..='\u{A4CF}' | '\u{AC00}'..='\u{D7FF}' | '\u{F900}'..='\u{FAFF}' | '\u{FE30}'..='\u{FE4F}' | '\u{FF00}'..='\u{FFEF}' | '\u{20000}'..='\u{3FFFF}')
}

/// Coverage of a line, block or Powerline character, or `None` when a font should draw it.
fn shape_of(ch: char, w: usize, h: usize) -> Option<Vec<u8>> {
    let mut m = Mask { data: vec![0; w * h], w, h };
    let thin = (w as f32 / 9.0).round().max(1.0) as usize;
    match ch {
        '\u{2500}'..='\u{257F}' => lines(&mut m, ch as usize - 0x2500, thin),
        '\u{2580}'..='\u{259F}' => blocks(&mut m, ch as u32),
        '\u{E0B0}'..='\u{E0B7}' => {
            let kind = ch as u32 - 0xE0B0;
            let line = thin as f32;
            m.shade(|x, y| {
                // Distance from the pointed or round edge, measured from the flat side.
                let (fw, fh) = (w as f32, h as f32);
                let x = if kind & 2 == 0 { x } else { fw - x };
                let half = (y / fh * 2.0 - 1.0).abs();
                let edge = if kind < 4 { fw * (1.0 - half) } else { fw * (1.0 - half * half).max(0.0).sqrt() };
                if kind & 1 == 0 { x < edge } else { x < edge && x > edge - line * 1.5 }
            });
        }
        _ => return None,
    }
    Some(m.data)
}

struct Mask {
    data: Vec<u8>,
    w: usize,
    h: usize,
}

impl Mask {
    fn rect(&mut self, x0: usize, y0: usize, x1: usize, y1: usize, value: u8) {
        for y in y0..y1.min(self.h) {
            self.data[y * self.w + x0.min(self.w)..y * self.w + x1.min(self.w)].fill(value);
        }
    }

    /// Fills where `inside` holds, with soft edges.
    fn shade(&mut self, inside: impl Fn(f32, f32) -> bool) {
        for y in 0..self.h {
            for x in 0..self.w {
                let hits = (0..16).filter(|i| {
                    inside(x as f32 + (i % 4) as f32 / 4.0 + 0.125, y as f32 + (i / 4) as f32 / 4.0 + 0.125)
                });
                let value = (hits.count() * 255 / 16) as u8;
                let cell = &mut self.data[y * self.w + x];
                *cell = (*cell).max(value);
            }
        }
    }
}

fn blocks(m: &mut Mask, code: u32) {
    let (w, h) = (m.w, m.h);
    let (hw, hh) = (w.div_ceil(2), h.div_ceil(2));
    let part = |total: usize, eighths: u32| (total as f32 * eighths as f32 / 8.0).round().max(1.0) as usize;
    match code {
        0x2580 => m.rect(0, 0, w, hh, 255),
        0x2581..=0x2588 => m.rect(0, h - part(h, code - 0x2580), w, h, 255),
        0x2589..=0x258F => m.rect(0, 0, part(w, 0x2590 - code), h, 255),
        0x2590 => m.rect(hw, 0, w, h, 255),
        0x2591..=0x2593 => m.data.fill(((code - 0x2590) * 64) as u8),
        0x2594 => m.rect(0, 0, w, part(h, 1), 255),
        0x2595 => m.rect(w - part(w, 1), 0, w, h, 255),
        _ => {
            // Quarters as bits: upper left, upper right, lower left, lower right.
            let quarters = [0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111][code as usize - 0x2596];
            for (bit, x0, y0, x1, y1) in [(8, 0, 0, hw, hh), (4, hw, 0, w, hh), (2, 0, hh, hw, h), (1, hw, hh, w, h)] {
                if quarters & bit != 0 {
                    m.rect(x0, y0, x1, y1, 255);
                }
            }
        }
    }
}

fn lines(m: &mut Mask, i: usize, thin: usize) {
    let (w, h) = (m.w, m.h);
    // Top left corner of the thin center piece. Thick and double lines grow around it.
    let (cx, cy) = ((w - thin) / 2, (h - thin) / 2);
    let thick = |v: usize| if v == 2 { thin.div_ceil(2) } else { 0 };
    match i {
        0x04..=0x0B | 0x4C..=0x4F => {
            let (count, heavy, upright) = match i {
                0x04..=0x07 => (3, i & 1 == 1, i >= 0x06),
                0x08..=0x0B => (4, i & 1 == 1, i >= 0x0A),
                _ => (2, i & 1 == 1, i >= 0x4E),
            };
            let grow = if heavy { thick(2) } else { 0 };
            let total = if upright { h } else { w };
            for n in 0..count {
                let (a, b) = (total * n / count, total * (n + 1) / count);
                let (a, b) = (a + (b - a) / 6, b - ((b - a) / 4).max(1));
                if upright {
                    m.rect(cx.saturating_sub(grow), a, cx + thin + grow, b, 255);
                } else {
                    m.rect(a, cy.saturating_sub(grow), b, cy + thin + grow, 255);
                }
            }
        }
        0x6D..=0x70 => {
            let (right, down) = (i == 0x6D || i == 0x70, i <= 0x6E);
            let (mx, my) = (cx as f32 + thin as f32 / 2.0, cy as f32 + thin as f32 / 2.0);
            let r = mx.min(my).min(w as f32 - mx).min(h as f32 - my);
            let half = thin as f32 / 2.0;
            m.shade(|x, y| {
                // Turn every corner into the one that opens to the right and down.
                let dx = if right { x - mx } else { mx - x };
                let dy = if down { y - my } else { my - y };
                if dx > r { dy.abs() < half }
                else if dy > r { dx.abs() < half }
                else { dx > -half && dy > -half && (((dx - r).powi(2) + (dy - r).powi(2)).sqrt() - r).abs() < half }
            });
        }
        0x71..=0x73 => {
            let (fw, fh, half) = (w as f32, h as f32, thin as f32 * 0.6);
            let slope = fw / (fw * fw + fh * fh).sqrt();
            m.shade(|x, y| {
                let rising = ((fw - x) / fw * fh - y).abs() * slope < half;
                let falling = (x / fw * fh - y).abs() * slope < half;
                (i != 0x72 && rising) || (i != 0x71 && falling)
            });
        }
        _ => {
            let arms: Vec<usize> = ARMS[i].bytes().map(|b| (b - b'0') as usize).collect();
            let [l, u, r, d] = arms[..] else { return };
            let across = l.max(r);
            let along = u.max(d);
            // How far the crossing lines reach from the center piece.
            let reach = |v: usize| match v { 3 => thin, 2 => thick(2), _ => 0 };
            let (gx, gy) = (reach(along), reach(across));
            let arm = |m: &mut Mask, v: usize, side: usize, value: u8, grow: usize, gx: usize, gy: usize| {
                if v == 0 { return }
                let (x0, x1) = (cx.saturating_sub(grow), cx + thin + grow);
                let (y0, y1) = (cy.saturating_sub(grow), cy + thin + grow);
                match side {
                    0 => m.rect(0, y0, cx + thin + gx, y1, value),
                    1 => m.rect(x0, 0, x1, cy + thin + gy, value),
                    2 => m.rect(cx.saturating_sub(gx), y0, w, y1, value),
                    _ => m.rect(x0, cy.saturating_sub(gy), x1, h, value),
                }
            };
            for (side, v) in [l, u, r, d].into_iter().enumerate() {
                arm(m, v, side, 255, reach(v), gx, gy);
            }
            // Double lines are thick ones with the middle taken out. The center piece only stays
            // where a single line runs through it: not when it just touches the double one.
            let open = |a: usize, b: usize, over: usize, x: usize, y: usize| over == 3 || over == 0 || (a == 3 && b == 3 && (x == 0) != (y == 0));
            let (hx, hy) = (if open(l, r, along, u, d) { 0 } else { usize::MAX }, if open(u, d, across, l, r) { 0 } else { usize::MAX });
            for (side, v) in [l, u, r, d].into_iter().enumerate().filter(|(_, v)| *v == 3) {
                match side {
                    0 => m.rect(0, cy, if hx == 0 { cx + thin } else { cx }, cy + thin, 0),
                    1 => m.rect(cx, 0, cx + thin, if hy == 0 { cy + thin } else { cy }, 0),
                    2 => m.rect(if hx == 0 { cx } else { cx + thin }, cy, w, cy + thin, 0),
                    _ => m.rect(cx, if hy == 0 { cy } else { cy + thin }, cx + thin, h, 0),
                }
                let _ = v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen::{DARK, tests::screen};

    pub fn painter(px: f32) -> Painter {
        Painter::new(FontSpec { family: BUILT_IN_FONT.into(), px, extra_w: 0, extra_h: 0, drawing: Drawing::default(), clear: None })
    }

    #[test]
    fn double_lines_stay_apart() {
        let (w, h) = (11, 25);
        let center = |c: char| shape_of(c, w, h).unwrap()[h / 2 * w + w / 2];
        for c in "═║╔╗╚╝╠╣╦╩╬╤╧╟╢".chars() {
            assert_eq!(center(c), 0, "{c}");
        }
        for c in "╪╫╞╡╥╨╒╖".chars() {
            assert_eq!(center(c), 255, "{c}");
        }
    }

    #[test]
    fn lines_reach_the_edges() {
        for (w, h) in [(8, 17), (10, 23), (11, 24)] {
            for (i, arms) in ARMS.iter().enumerate().filter(|(_, a)| **a != "-") {
                let m = shape_of(char::from_u32(0x2500 + i as u32).unwrap(), w, h).unwrap();
                let any = |cells: Vec<usize>| cells.into_iter().any(|c| m[c] > 0);
                let sides = [
                    any((0..h).map(|y| y * w).collect()),
                    any((0..w).collect()),
                    any((0..h).map(|y| y * w + w - 1).collect()),
                    any((0..w).map(|x| (h - 1) * w + x).collect()),
                ];
                let wanted: Vec<bool> = arms.bytes().map(|b| b != b'0').collect();
                assert_eq!(sides.to_vec(), wanted, "U+{:04X} at {w}x{h}", 0x2500 + i);
            }
        }
    }

    #[test]
    fn full_block_fills_the_cell() {
        assert!(shape_of('\u{2588}', 9, 20).unwrap().iter().all(|v| *v == 255));
    }

    #[test]
    fn letters_have_ink() {
        let mut p = painter(17.55);
        assert_eq!(p.cell_w, 11);
        for ch in ['A', 'ş', '中', '─'] {
            let cell = Cell { ch, fg: 0xffffff, ..Default::default() };
            assert!(p.row(&[cell.clone(), Cell::default()]).as_slice().iter().any(|p| p.r > 100), "{ch}");
        }
    }

    /// Run with: cargo test --release speed -- --ignored --nocapture
    #[test]
    #[ignore = "measures speed"]
    fn speed() {
        let begin = std::time::Instant::now();
        let mut p = painter(18.85);
        println!("fonts ready in {:?}", begin.elapsed());
        let (s, _rx) = screen(200, 55);
        let mut text = String::new();
        for i in 0..200_000 {
            text.push_str(&format!("\x1b[3{}m{i:>8}\x1b[0m the quick brown fox jumps over the lazy dog /var/log/web/access.log 200\r\n", i % 8));
        }
        let begin = std::time::Instant::now();
        s.feed(text.as_bytes());
        let took = begin.elapsed();
        println!("read {} MB in {took:?}, {:.0} MB/s", text.len() >> 20, text.len() as f64 / took.as_secs_f64() / 1e6);
        let view = s.view(true, true).unwrap();
        view.rows.iter().for_each(|r| drop(p.row(r)));
        let begin = std::time::Instant::now();
        for _ in 0..100 {
            let view = s.view(true, true).unwrap();
            view.rows.iter().for_each(|r| drop(p.row(r)));
        }
        println!("full picture of 200x55 at {}x{} in {:?}", 200 * p.cell_w, 55 * p.cell_h, begin.elapsed() / 100);
        let begin = std::time::Instant::now();
        for _ in 0..100 {
            let view = s.view(true, true).unwrap();
            drop(p.row(&view.rows[54]));
        }
        println!("one changed line in {:?}", begin.elapsed() / 100);
        assert_eq!(s.view(true, true).unwrap().rows[0][0].bg, DARK.bg);
    }
}

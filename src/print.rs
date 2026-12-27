//! Printing: the text is drawn page by page. Linux and macOS get the pages as a PDF, Windows gets the pictures.

use crate::paint::{Drawing, FontSpec, Painter, Smooth};
use crate::screen::{Cell, Scheme, Style};
use std::io::Write;
use unicode_width::UnicodeWidthChar;

/// Black on white, whatever the terminal looks like.
fn paper() -> Scheme {
    let mut ansi = crate::screen::DARK.ansi;
    // The bright colors would be hard to read on paper.
    (ansi[7], ansi[15]) = (0x555555, 0x333333);
    Scheme { fg: 0, bg: 0xffffff, ansi, ..crate::screen::DARK }
}

/// Lines of plain text as cells, wrapped after `cols`.
fn plain(text: &str, cols: usize) -> Vec<Vec<Cell>> {
    let mut rows = vec![];
    for line in text.lines() {
        let mut row: Vec<Cell> = vec![];
        for c in line.chars() {
            let (c, times) = if c == '\t' { (' ', 8 - row.len() % 8) } else { (c, 1) };
            let width = c.width().unwrap_or(0);
            if width == 0 { continue }
            for _ in 0..times {
                if row.len() + width > cols { rows.push(std::mem::take(&mut row)) }
                let cell = |spacer| Cell { ch: c, bg: 0xffffff, style: Style { wide: width == 2, spacer, ..Default::default() }, ..Default::default() };
                row.push(cell(false));
                if width == 2 { row.push(cell(true)) }
            }
        }
        rows.push(row);
    }
    rows
}

/// The size of the paper and its margin in points: A4.
pub const PAPER: (f64, f64, f64) = (595.0, 842.0, 40.0);

/// One page: a picture in RGB, packed with zlib, and its size in pixels.
pub struct Sheet { pub packed: Vec<u8>, pub wide: usize, pub tall: usize }

/// Pages that are ready for the printer.
pub struct Paper {
    pub title: String,
    pub sheets: Vec<Sheet>,
    /// Points for each pixel.
    pub scale: f64,
}

/// Lines of plain text.
pub fn text(text: &str, title: &str) -> Paper { pages(plain(text, 100), title) }

/// Lines of a terminal. Its colors become colors on paper.
pub fn screen(rows: &[Vec<Cell>], before: &Scheme, title: &str) -> Paper {
    let paper = paper();
    let rows = rows.iter().map(|r| r.iter().map(|c| {
        let mut c = c.clone();
        let own = c.bg != before.bg;
        if !own { c.bg = paper.bg }
        // Light text on the dark background of the terminal would vanish on paper.
        if !own && (c.fg == before.fg || light(c.fg)) { c.fg = paper.fg }
        c.style.cursor = 0;
        c
    }).collect()).collect();
    pages(rows, title)
}

fn light(c: u32) -> bool { (c >> 16 & 255) * 77 + (c >> 8 & 255) * 150 + (c & 255) * 29 > 170 * 256 }

fn pages(rows: Vec<Vec<Cell>>, title: &str) -> Paper {
    let family = crate::paint::BUILT_IN_FONT.into();
    let mut painter = Painter::new(FontSpec { family, px: 30.0, extra_w: 0, extra_h: 0, drawing: Drawing { smooth: Smooth::Gray, ..Default::default() }, clear: None });
    let (cw, ch) = (painter.cell_w, painter.cell_h);
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0).max(80);
    let (paper_w, paper_h, margin) = PAPER;
    let scale = (paper_w - 2.0 * margin) / (cols * cw) as f64;
    let per_page = (((paper_h - 2.0 * margin - 14.0) / (ch as f64 * scale)) as usize).max(1);
    let chunks: Vec<&[Vec<Cell>]> = rows.chunks(per_page).collect();
    let chunks = if chunks.is_empty() { vec![&[][..]] } else { chunks };
    let sheets = chunks.iter().map(|lines| {
        let (w, h) = (cols * cw, lines.len().max(1) * ch);
        let mut pixels = vec![255u8; w * h * 3];
        for (r, cells) in lines.iter().enumerate().filter(|(_, c)| !c.is_empty()) {
            let line = painter.row(cells);
            for (y, from) in line.as_bytes().chunks_exact(line.width() as usize * 4).enumerate() {
                let to = &mut pixels[(r * ch + y) * w * 3..];
                for (to, from) in to.as_chunks_mut::<3>().0.iter_mut().zip(from.as_chunks::<4>().0) { to.copy_from_slice(&from[..3]) }
            }
        }
        Sheet { packed: packed(&pixels), wide: w, tall: h }
    });
    Paper { title: title.into(), sheets: sheets.collect(), scale }
}

fn packed(data: &[u8]) -> Vec<u8> {
    let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
    z.write_all(data).and_then(|()| z.finish()).unwrap_or_default()
}

impl Paper {
    #[cfg_attr(windows, allow(dead_code))]
    pub fn pdf(&self) -> Vec<u8> {
        let (paper_w, paper_h, margin) = PAPER;
        let mut pdf = Pdf { out: b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec(), places: vec![] };
        // Objects: 1 catalog, 2 pages, 3 font, then three for each page.
        let kids: Vec<String> = (0..self.sheets.len()).map(|i| format!("{} 0 R", 4 + i * 3)).collect();
        pdf.object("<</Type/Catalog/Pages 2 0 R>>", None);
        pdf.object(&format!("<</Type/Pages/Count {}/Kids[{}]>>", self.sheets.len(), kids.join(" ")), None);
        pdf.object("<</Type/Font/Subtype/Type1/BaseFont/Helvetica/Encoding/WinAnsiEncoding>>", None);
        for (i, sheet) in self.sheets.iter().enumerate() {
            let first = 4 + i * 3;
            let (wide, tall) = (sheet.wide as f64 * self.scale, sheet.tall as f64 * self.scale);
            let head: String = self.title.chars().map(|c| if c.is_ascii() && !matches!(c, '(' | ')' | '\\') { c } else { '?' }).take(90).collect();
            let page = format!("Page {} of {}", i + 1, self.sheets.len());
            let words = format!(
                "BT /F 8 Tf {margin} {} Td ({head}) Tj ET BT /F 8 Tf {} {} Td ({page}) Tj ET q {wide:.2} 0 0 {tall:.2} {margin} {:.2} cm /I Do Q",
                paper_h - margin + 6.0, paper_w - margin - 60.0, margin - 16.0, paper_h - margin - tall,
            );
            pdf.object(&format!("<</Type/Page/Parent 2 0 R/MediaBox[0 0 {paper_w} {paper_h}]/Contents {} 0 R/Resources<</XObject<</I {} 0 R>>/Font<</F 3 0 R>>>>>>", first + 1, first + 2), None);
            pdf.object("", Some(&packed(words.as_bytes())));
            pdf.object(&format!("/Type/XObject/Subtype/Image/Width {}/Height {}/ColorSpace/DeviceRGB/BitsPerComponent 8", sheet.wide, sheet.tall), Some(&sheet.packed));
        }
        pdf.end()
    }
}

#[cfg_attr(windows, allow(dead_code))]
struct Pdf { out: Vec<u8>, places: Vec<usize> }

#[cfg_attr(windows, allow(dead_code))]
impl Pdf {
    /// `data` is packed with zlib.
    fn object(&mut self, facts: &str, data: Option<&[u8]>) {
        self.places.push(self.out.len());
        let n = self.places.len();
        let _ = writeln!(self.out, "{n} 0 obj");
        match data {
            None => { let _ = write!(self.out, "{facts}"); }
            Some(data) => {
                let _ = writeln!(self.out, "<<{facts}/Filter/FlateDecode/Length {}>>stream", data.len());
                self.out.extend(data);
                self.out.extend(b"\nendstream");
            }
        }
        self.out.extend(b"\nendobj\n");
    }

    fn end(mut self) -> Vec<u8> {
        let (at, n) = (self.out.len(), self.places.len() + 1);
        let _ = write!(self.out, "xref\n0 {n}\n0000000000 65535 f \n");
        for p in &self.places { let _ = writeln!(self.out, "{p:010} 00000 n "); }
        let _ = write!(self.out, "trailer<</Size {n}/Root 1 0 R>>\nstartxref\n{at}\n%%EOF\n");
        self.out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn makes_a_pdf() {
        let text = (0..150).map(|i| format!("line {i}\t{}\n", "x".repeat(i))).collect::<String>();
        let pdf = super::text(&text, "demo (1)").pdf();
        assert!(pdf.starts_with(b"%PDF-1.4") && pdf.ends_with(b"%%EOF\n"));
        let text = String::from_utf8_lossy(&pdf);
        assert!(text.contains("/Type/Pages/Count 3") || text.contains("/Type/Pages/Count 2") || text.contains("/Type/Pages/Count 4"));
        if let Ok(path) = std::env::var("ZSHELL_TEST_PDF") { std::fs::write(path, &pdf).unwrap() }
        assert_eq!(plain("\u{4e2d}\u{4e2d}\u{4e2d}", 4).len(), 2);
    }
}

//! Terminal text with its colors, for word processors.

use crate::screen::{Cell, Scheme};

/// Neighbors that look the same, as one piece.
fn pieces(row: &[Cell]) -> Vec<(&Cell, String)> {
    let mut all: Vec<(&Cell, String)> = vec![];
    let end = row.iter().rposition(|c| c.ch != ' ' || c.marks.is_some()).map_or(0, |i| i + 1);
    for c in &row[..end] {
        let same = all.last().is_some_and(|(l, _)| (l.fg, l.bg, l.style.bold, l.style.italic, l.style.strike, l.style.under > 0) == (c.fg, c.bg, c.style.bold, c.style.italic, c.style.strike, c.style.under > 0));
        if !same { all.push((c, String::new())) }
        let text = &mut all.last_mut().unwrap().1;
        text.push(c.ch);
        if let Some(m) = &c.marks { text.push_str(m) }
    }
    all
}

pub fn rtf(rows: &[Vec<Cell>], scheme: &Scheme, font: &str, size: f32) -> String {
    let mut colors = vec![scheme.fg, scheme.bg];
    let mut body = String::new();
    for (i, row) in rows.iter().enumerate() {
        if i > 0 { body.push_str("\\line\n") }
        for (c, text) in pieces(row) {
            let mut number = |color: u32| colors.iter().position(|k| *k == color).unwrap_or_else(|| { colors.push(color); colors.len() - 1 }) + 1;
            let (fg, bg) = (number(c.fg), number(c.bg));
            body.push_str(&format!("{{\\cf{fg}\\cb{bg}\\highlight{bg}\\chshdng0\\chcbpat{bg}"));
            for (on, name) in [(c.style.bold, "\\b"), (c.style.italic, "\\i"), (c.style.under > 0, "\\ul"), (c.style.strike, "\\strike")] { if on { body.push_str(name) } }
            body.push(' ');
            for ch in text.chars() {
                match ch {
                    '\\' | '{' | '}' => { body.push('\\'); body.push(ch) }
                    c if c.is_ascii() => body.push(c),
                    c => c.encode_utf16(&mut [0; 2]).iter().for_each(|u| body.push_str(&format!("\\u{}?", *u as i16))),
                }
            }
            body.push('}');
        }
    }
    let table: String = colors.iter().map(|c| format!("\\red{}\\green{}\\blue{};", c >> 16 & 255, c >> 8 & 255, c & 255)).collect();
    let font: String = font.chars().filter(|c| c.is_ascii_alphanumeric() || " -".contains(*c)).collect();
    format!("{{\\rtf1\\ansi\\deff0{{\\fonttbl{{\\f0\\fmodern {font};}}}}{{\\colortbl;{table}}}\\f0\\fs{}\n{body}}}", (size * 2.0).round() as i32)
}

pub fn html(rows: &[Vec<Cell>], scheme: &Scheme, font: &str, size: f32) -> String {
    let color = |c: u32| format!("#{c:06x}");
    let font: String = font.chars().filter(|c| !"'\"<>;&".contains(*c)).collect();
    let mut out = format!("<meta charset=\"utf-8\"><pre style=\"font-family:'{font}',monospace;font-size:{size}pt;color:{};background:{}\">", color(scheme.fg), color(scheme.bg));
    for (i, row) in rows.iter().enumerate() {
        if i > 0 { out.push('\n') }
        for (c, text) in pieces(row) {
            let mut style = String::new();
            if c.fg != scheme.fg { style += &format!("color:{};", color(c.fg)) }
            if c.bg != scheme.bg { style += &format!("background:{};", color(c.bg)) }
            for (on, rule) in [(c.style.bold, "font-weight:bold;"), (c.style.italic, "font-style:italic;"), (c.style.under > 0, "text-decoration:underline;"), (c.style.strike, "text-decoration:line-through;")] { if on { style += rule } }
            let text = text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            if style.is_empty() { out += &text } else { out += &format!("<span style=\"{style}\">{text}</span>") }
        }
    }
    out + "</pre>"
}

#[cfg(test)]
mod tests {
    #[test]
    fn selected_text_keeps_its_colors() {
        let (screen, _rx) = crate::screen::tests::screen(20, 3);
        for i in 0..9 { screen.feed(format!("line {i}\r\n").as_bytes()) }
        screen.feed("\x1b[1;31mred\x1b[0m {ş}".as_bytes());
        screen.select_all(true);
        let (rows, scheme) = screen.selected_cells().unwrap();
        let lines: Vec<String> = rows.iter().map(|r| r.iter().map(|c| c.ch).collect::<String>().trim_end().to_string()).collect();
        assert_eq!(lines, ["line 0", "line 1", "line 2", "line 3", "line 4", "line 5", "line 6", "line 7", "line 8", "red {ş}"]);
        assert!(screen.selected().is_some());
        let rtf = super::rtf(&rows, &scheme, "Mono", 10.0);
        assert!(rtf.contains("\\b red}") && rtf.contains(" \\{\\u351?\\}}") && rtf.contains("\\fs20"), "{rtf}");
        assert!(super::html(&rows, &scheme, "Mono", 10.0).contains("font-weight:bold;\">red</span> {ş}</pre>"));
    }
}

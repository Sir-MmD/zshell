//! Writes what a terminal shows into a file.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use alacritty_terminal::vte::{Params, Parser, Perform};

pub struct Log {
    out: BufWriter<File>,
    pub path: PathBuf,
    /// `None` keeps the codes of the terminal.
    parser: Option<Parser>,
    line: Line,
}

/// One line as it looks after the shell has edited it.
#[derive(Default)]
struct Line {
    text: Vec<char>,
    at: usize,
    ready: String,
    /// Put in front of each line, with the time filled in.
    stamp: String,
    name: String,
    count: usize,
}

impl Line {
    fn end(&mut self) {
        self.count += 1;
        if !self.stamp.is_empty() {
            self.ready.push_str(&fill(&self.stamp, &self.name, self.count));
        }
        self.ready.extend(self.text.drain(..));
        while self.ready.ends_with(' ') {
            self.ready.pop();
        }
        self.ready.push('\n');
        self.at = 0;
    }
}

impl Perform for Line {
    fn print(&mut self, c: char) {
        while self.text.len() < self.at {
            self.text.push(' ');
        }
        if self.at < self.text.len() { self.text[self.at] = c } else { self.text.push(c) }
        self.at += 1;
    }
    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' => self.end(),
            b'\r' => self.at = 0,
            8 => self.at = self.at.saturating_sub(1),
            b'\t' => self.at = (self.at / 8 + 1) * 8,
            _ => {}
        }
    }
    fn csi_dispatch(&mut self, params: &Params, _: &[u8], _: bool, action: char) {
        let first = params.iter().next().and_then(|p| p.first().copied()).unwrap_or(0) as usize;
        let count = first.clamp(1, 10_000);
        match action {
            'K' if first == 0 => self.text.truncate(self.at),
            'K' if first == 2 => self.text.clear(),
            'C' => self.at = (self.at + count).min(10_000),
            'D' => self.at = self.at.saturating_sub(count),
            'G' => self.at = count - 1,
            'P' => { let end = (self.at + count).min(self.text.len()); self.text.drain(self.at.min(end)..end); }
            _ => {}
        }
    }
}

impl Log {
    /// `stamp` is empty for no time in front of lines.
    pub fn start(path: &Path, replace: bool, with_codes: bool, stamp: &str, name: &str) -> std::io::Result<Log> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = crate::os::files::private(File::options().create(true).write(true).append(!replace).truncate(replace)).open(path)?;
        let line = Line { stamp: stamp.into(), name: name.into(), ..Default::default() };
        Ok(Log { out: BufWriter::new(file), path: path.into(), parser: (!with_codes).then(Parser::new), line })
    }

    pub fn write(&mut self, bytes: &[u8]) {
        // A full disk must not disturb the session, so errors are left alone here.
        match &mut self.parser {
            None => { let _ = self.out.write_all(bytes); }
            Some(parser) => {
                parser.advance(&mut self.line, bytes);
                let _ = self.out.write_all(std::mem::take(&mut self.line.ready).as_bytes());
            }
        }
        let _ = self.out.flush();
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        if !self.line.text.is_empty() {
            self.line.end();
            let _ = self.out.write_all(self.line.ready.as_bytes());
        }
        let _ = self.out.flush();
    }
}

/// Fills in %n, %Y, %m, %d, %h, %M, %s, %t and %l.
pub fn fill(pattern: &str, name: &str, line: usize) -> String {
    let now = crate::clock::now();
    let mut out = String::new();
    let mut chars = pattern.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push_str(name),
            Some('Y') => out.push_str(&format!("{:04}", now.year)),
            Some('m') => out.push_str(&format!("{:02}", now.month)),
            Some('d') => out.push_str(&format!("{:02}", now.day)),
            Some('h') => out.push_str(&format!("{:02}", now.hour)),
            Some('M') => out.push_str(&format!("{:02}", now.minute)),
            Some('s') => out.push_str(&format!("{:02}", now.second)),
            Some('t') => out.push_str(&format!("{:02}{:02}{:02}", now.hour, now.minute, now.second)),
            Some('l') => out.push_str(&line.to_string()),
            Some(other) => { out.push('%'); out.push(other); }
            None => out.push('%'),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_what_is_seen() {
        let temp = crate::store::tests::Temp::new("log");
        let path = temp.0.join("logs/a.log");
        let mut log = Log::start(&path, true, false, "", "web").unwrap();
        log.write(b"\x1b[32mhello\x1b[0m wrold\x08\x08\x08\x08orld\r\nab");
        log.write("c\u{e7}\x1b[2D\x1b[K\r\n\x1b]0;title\x07last".as_bytes());
        drop(log);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "hello world\nab\nlast\n");
        let mut log = Log::start(&path, false, true, "", "web").unwrap();
        log.write(b"\x1b[1mraw");
        drop(log);
        assert!(std::fs::read_to_string(&path).unwrap().ends_with("last\n\x1b[1mraw"));
        assert_eq!(fill("%n_%l%%x", "web", 3), "web_3%%x");
    }
}

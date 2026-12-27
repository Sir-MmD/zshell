//! Key combinations written as text: "Ctrl+Shift+F5". Used for keys that send codes of the user's choice.

use crate::screen::Mods;

#[derive(Debug, Clone, PartialEq)]
pub struct Key {
    /// What Slint reports for the key, in small letters.
    text: String,
    ctrl: bool,
    alt: bool,
    shift: bool,
    meta: bool,
}

const NAMES: &[(&str, char)] = &[
    ("Up", '\u{F700}'), ("Down", '\u{F701}'), ("Left", '\u{F702}'), ("Right", '\u{F703}'), ("Insert", '\u{F727}'), ("Delete", '\u{7f}'),
    ("Home", '\u{F729}'), ("End", '\u{F72B}'), ("Page Up", '\u{F72C}'), ("Page Down", '\u{F72D}'), ("Backspace", '\u{8}'), ("Tab", '\t'),
    ("Enter", '\n'), ("Escape", '\u{1b}'), ("Space", ' '), ("Pause", '\u{F730}'), ("Scroll Lock", '\u{F72F}'), ("Menu", '\u{F735}'), ("Plus", '+'),
];

/// The char of a key's name, such as "F5" or "Page Up".
fn named(name: &str) -> Option<char> {
    if let Some(n) = name.strip_prefix(['F', 'f']).and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)) {
        return char::from_u32(0xF703 + n);
    }
    let plain = |n: &str| n.replace(' ', "").to_lowercase();
    NAMES.iter().find(|(n, _)| plain(n) == plain(name)).map(|(_, c)| *c)
}

impl Key {
    pub fn parse(text: &str) -> Option<Key> {
        let mut key = Key { text: String::new(), ctrl: false, alt: false, shift: false, meta: false };
        // The last part may be a plus sign itself.
        let (front, last) = match text.trim().strip_suffix("++") { Some(f) => (f, "+"), None => text.trim().rsplit_once('+').unwrap_or(("", text.trim())) };
        for part in front.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            match part.to_lowercase().as_str() {
                "ctrl" | "control" => key.ctrl = true,
                "alt" => key.alt = true,
                "shift" => key.shift = true,
                "meta" | "super" | "win" => key.meta = true,
                _ => return None,
            }
        }
        let last = last.trim();
        key.text = match named(last) {
            Some(c) => c.into(),
            None if last.chars().count() == 1 => last.to_lowercase(),
            None => return None,
        };
        Some(key)
    }

    /// The combination that was just pressed. `None` for Shift, Ctrl and others alone.
    pub fn pressed(text: &str, mods: Mods) -> Option<Key> {
        let c = text.chars().next().filter(|c| !matches!(c, '\u{10}'..='\u{18}'))?;
        let text = match c { '\r' => "\n".into(), '\u{19}' => "\t".into(), _ => text.to_lowercase() };
        Some(Key { text, ctrl: mods.ctrl, alt: mods.alt, shift: mods.shift, meta: mods.meta })
    }

    /// The key as Slint and the terminal know it.
    pub fn parts(&self) -> (&str, Mods) { (&self.text, Mods { ctrl: self.ctrl, alt: self.alt, shift: self.shift, meta: self.meta, ..Default::default() }) }

    pub fn is(&self, text: &str, mods: Mods) -> bool { Key::pressed(text, mods).as_ref() == Some(self) }

    /// Whether the key would write something without this mapping.
    pub fn is_plain(&self) -> bool {
        !self.ctrl && !self.alt && !self.meta && !self.text.starts_with(|c| matches!(c, '\u{F700}'..='\u{F8FF}'))
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        for (on, name) in [(self.ctrl, "Ctrl"), (self.alt, "Alt"), (self.shift, "Shift"), (self.meta, "Super")] {
            if on { write!(f, "{name}+")? }
        }
        let c = self.text.chars().next().unwrap_or(' ');
        match NAMES.iter().find(|(_, n)| *n == c) {
            Some((name, _)) if c != '+' => f.write_str(name),
            _ => match c {
                '\u{F704}'..='\u{F71B}' => write!(f, "F{}", c as u32 - 0xF703),
                _ => f.write_str(&self.text.to_uppercase()),
            },
        }
    }
}

/// Reads a key map file: one "Key = codes" on each line, with \e for Escape and # for remarks.
pub fn read(text: &str) -> Vec<(Key, Vec<u8>)> {
    let lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#'));
    // The key itself may be "=".
    lines.filter_map(|l| {
        let (key, sent) = l.split_once(" = ").or_else(|| l.split_once('='))?;
        Some((Key::parse(key)?, codes(sent.trim())))
    }).collect()
}

/// Turns \e, \r, \n, \t, \x1b, \033 and ^C into the bytes they stand for.
pub fn codes(text: &str) -> Vec<u8> {
    let (b, mut out, mut i) = (text.as_bytes(), vec![], 0);
    let number = |from: usize, len: usize, base: u32| b.get(from..from + len).and_then(|d| u8::from_str_radix(std::str::from_utf8(d).ok()?, base).ok());
    while i < b.len() {
        let (byte, used) = match (b[i], b.get(i + 1)) {
            (b'^', Some(c @ (b'@'..=b'_' | b'a'..=b'z'))) => (c.to_ascii_uppercase() ^ 0x40, 2),
            (b'^', Some(b'?')) => (0x7f, 2),
            (b'\\', Some(b'e' | b'E')) => (0x1b, 2),
            (b'\\', Some(b'r')) => (b'\r', 2),
            (b'\\', Some(b'n')) => (b'\n', 2),
            (b'\\', Some(b't')) => (b'\t', 2),
            (b'\\', Some(b'b')) => (8, 2),
            (b'\\', Some(b'x')) if number(i + 2, 2, 16).is_some() => (number(i + 2, 2, 16).unwrap(), 4),
            (b'\\', Some(b'0'..=b'3')) if number(i + 1, 3, 8).is_some() => (number(i + 1, 3, 8).unwrap(), 4),
            (b'\\', Some(c)) => (*c, 2),
            (c, _) => (c, 1),
        };
        out.push(byte);
        i += used;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_read_and_written() {
        for name in ["F5", "Ctrl+Shift+F12", "Alt+Page Up", "Ctrl+A", "Shift+Insert", "Ctrl++", "Super+Space"] {
            assert_eq!(Key::parse(name).unwrap().to_string(), name);
        }
        assert_eq!(Key::parse("control+pageup"), Key::parse("Ctrl+Page Up"));
        assert!(Key::parse("Ctrl+nothing").is_none() && Key::parse("Foo+A").is_none());
        let ctrl = Mods { ctrl: true, ..Default::default() };
        assert!(Key::parse("Ctrl+A").unwrap().is("a", ctrl) && !Key::parse("A").unwrap().is("a", ctrl));
        assert_eq!(Key::pressed("\u{11}", ctrl), None);
    }

    #[test]
    fn key_map_files() {
        let map = read("# mine\nF1 = \\e[11~\nCtrl+= = ^C\\x41\\033\nnonsense\n");
        assert_eq!(map.len(), 2);
        assert_eq!(map[0], (Key::parse("F1").unwrap(), b"\x1b[11~".to_vec()));
        assert_eq!(map[1], (Key::parse("Ctrl+=").unwrap(), b"\x03A\x1b".to_vec()));
    }
}

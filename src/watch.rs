//! Looks at the output before the emulator does, for the few things the emulator does not know:
//! file transfers, printing, questions for the terminal's name, wishes for another size, and folders.

/// Something to do at a place in the output.
#[derive(Debug, PartialEq, Clone)]
pub enum Find {
    /// The server asks who is there (ENQ).
    Enquiry,
    /// Rows and columns. Zero keeps the old number.
    Size(usize, usize),
    /// The current folder of the shell.
    Folder(String),
    /// Text between "start printing" and "stop printing", or a wish to print the screen.
    Print(Vec<u8>),
    PrintScreen,
    /// ZMODEM starts here. True when the server wants to receive.
    Zmodem(bool),
    /// trzsz starts here, with its first line.
    Trzsz(String),
}

/// Which of these a session allows.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Wanted {
    pub size: bool,
    pub print: bool,
    pub zmodem: bool,
    pub trzsz: bool,
}

#[derive(Default, PartialEq, Clone, Copy)]
enum At {
    #[default]
    Text,
    Escape,
    /// After "ESC [".
    Csi,
    /// After "ESC ]", "ESC P" and other texts that end with BEL or "ESC \".
    Text7,
    TextEscape,
    /// Between the stars of a ZMODEM header and its number.
    Stars,
    /// Text for the printer.
    Printing,
}

#[derive(Default)]
pub struct Watch {
    at: At,
    held: Vec<u8>,
    paper: Vec<u8>,
}

const TRZSZ: &[u8] = b"::TRZSZ:TRANSFER:";

impl Watch {
    /// Goes through the output. For each part of plain output `show` is called, for each find `found`.
    /// `found` returns true when somebody else takes over, and then gets no more: the rest is returned.
    pub fn go<'a>(&mut self, bytes: &'a [u8], wanted: Wanted, mut act: impl FnMut(Part<'_>) -> bool) -> &'a [u8] {
        // Nothing here starts without one of these, so ordinary text passes at full speed.
        let start = |b: &u8| matches!(b, 0x1b | 0x05 | 0x18) || (*b == b':' && wanted.trzsz);
        let (mut from, mut i) = (0, 0);
        while i < bytes.len() {
            if self.at == At::Text {
                match bytes[i..].iter().position(start) {
                    Some(n) => i += n,
                    None => break,
                }
            }
            let b = bytes[i];
            i += 1;
            match self.at {
                At::Text => match b {
                    0x1b => self.at = At::Escape,
                    0x05 => {
                        act(Part::Show(&bytes[from..i - 1]));
                        from = i;
                        act(Part::Found(Find::Enquiry));
                    }
                    0x18 if wanted.zmodem && bytes[..i - 1].ends_with(b"**") => {
                        self.at = At::Stars;
                        self.held.clear();
                    }
                    b':' if wanted.trzsz && bytes[i - 1..].starts_with(TRZSZ) => {
                        let line = &bytes[i - 1..];
                        // The whole line comes in one piece from the program at the other end.
                        let end = line.iter().position(|b| matches!(b, b'\r' | b'\n')).unwrap_or(line.len());
                        act(Part::Show(&bytes[from..i - 1]));
                        let rest = line[end..].iter().position(|b| !matches!(b, b'\r' | b'\n')).map_or(bytes.len(), |n| i - 1 + end + n);
                        if act(Part::Found(Find::Trzsz(String::from_utf8_lossy(&line[..end]).into_owned()))) {
                            return &bytes[rest..];
                        }
                        (from, i) = (rest, rest);
                    }
                    _ => {}
                },
                At::Stars => {
                    self.held.push(b);
                    if self.held.len() < 3 { continue }
                    self.at = At::Text;
                    let up = match self.held.as_slice() { b"B00" => false, b"B01" => true, _ => continue };
                    // The stars were for the program at the other end, and not for the eye.
                    let stars = (i - 3).saturating_sub(3).max(from);
                    act(Part::Show(&bytes[from..stars]));
                    if act(Part::Found(Find::Zmodem(up))) {
                        return &bytes[stars..];
                    }
                    from = stars;
                }
                At::Escape => {
                    self.held.clear();
                    self.at = match b {
                        b'[' => At::Csi,
                        b']' | b'P' | b'X' | b'^' | b'_' => { self.held.push(b); At::Text7 }
                        0x1b => At::Escape,
                        _ => At::Text,
                    };
                }
                At::Csi => match b {
                    0x20..=0x3f if self.held.len() < 64 => self.held.push(b),
                    0x40..=0x7e => {
                        self.at = At::Text;
                        let text = std::str::from_utf8(&self.held).unwrap_or("");
                        match b {
                            b't' if wanted.size && text.starts_with("8;") => {
                                let mut n = text[2..].split(';').map(|n| n.parse().unwrap_or(0));
                                let (rows, cols) = (n.next().unwrap_or(0), n.next().unwrap_or(0));
                                act(Part::Show(&bytes[from..i]));
                                from = i;
                                act(Part::Found(Find::Size(rows, cols)));
                            }
                            b'h' | b'l' if wanted.size && text == "?3" => {
                                act(Part::Show(&bytes[from..i]));
                                from = i;
                                act(Part::Found(Find::Size(0, if b == b'h' { 132 } else { 80 })));
                            }
                            b'i' if wanted.print && matches!(text, "" | "0") => {
                                act(Part::Show(&bytes[from..i]));
                                from = i;
                                act(Part::Found(Find::PrintScreen));
                            }
                            b'i' if wanted.print && text == "5" => {
                                act(Part::Show(&bytes[from..i]));
                                from = i;
                                self.paper.clear();
                                self.at = At::Printing;
                            }
                            _ => {}
                        }
                    }
                    0x1b => self.at = At::Escape,
                    _ => self.at = At::Text,
                },
                At::Text7 | At::TextEscape => {
                    let ends = b == 0x07 || (self.at == At::TextEscape && b == b'\\');
                    if ends {
                        self.at = At::Text;
                        if let Some(place) = self.held.strip_prefix(b"]7;").and_then(folder) {
                            act(Part::Found(Find::Folder(place)));
                        }
                    } else if b == 0x1b {
                        self.at = At::TextEscape;
                    } else if b == 0x18 || b == 0x1a {
                        self.at = At::Text;
                    } else {
                        self.at = At::Text7;
                        if self.held.len() < 4096 { self.held.push(b) }
                    }
                }
                At::Printing => {
                    self.paper.push(b);
                    from = i;
                    let done = self.paper.ends_with(b"\x1b[4i");
                    if done || self.paper.len() > 16 << 20 {
                        self.at = At::Text;
                        let mut paper = std::mem::take(&mut self.paper);
                        if done { paper.truncate(paper.len() - 4) }
                        act(Part::Found(Find::Print(paper)));
                    }
                }
            }
        }
        if from < bytes.len() { act(Part::Show(&bytes[from..])); }
        &[]
    }
}

pub enum Part<'a> {
    Show(&'a [u8]),
    Found(Find),
}

/// The path in "file://host/some/folder".
fn folder(uri: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(uri).ok()?.strip_prefix("file://")?;
    let path = &text[text.find('/')?..];
    let path = String::from_utf8(crate::config::unescape(path)).ok()?;
    (!path.contains(char::is_control)).then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: Wanted = Wanted { size: true, print: true, zmodem: true, trzsz: true };

    fn run(parts: &[&[u8]], wanted: Wanted) -> (String, Vec<Find>, String) {
        let (mut watch, mut shown, mut found, mut rest) = (Watch::default(), vec![], vec![], vec![]);
        for part in parts {
            let left = watch.go(part, wanted, |p| match p {
                Part::Show(b) => { shown.extend(b); false }
                Part::Found(f) => { let stop = matches!(f, Find::Zmodem(_) | Find::Trzsz(_)); found.push(f); stop }
            });
            rest.extend(left);
        }
        (String::from_utf8_lossy(&shown).into_owned(), found, String::from_utf8_lossy(&rest).into_owned())
    }

    #[test]
    fn ordinary_output_passes() {
        let text = "a: b\x1b[31mred\x1b[0m \x1b]0;title\x07 ::done **";
        assert_eq!(run(&[text.as_bytes()], ALL), (text.into(), vec![], String::new()));
        assert_eq!(run(&[b"\x1b[8;30;100t\x1b[5iX\x1b[4i"], Wanted::default()).1, vec![]);
    }

    #[test]
    fn finds_requests() {
        let (shown, found, _) = run(&[b"x\x05y\x1b[8;", b"30;100tz\x1b[5ipap", b"er\x1b[4", b"iend\x1b]7;file://box/srv/a%20b\x1b\\"], ALL);
        assert_eq!(found, [Find::Enquiry, Find::Size(30, 100), Find::Print(b"paper".to_vec()), Find::Folder("/srv/a b".into())]);
        assert_eq!(shown, "xy\x1b[8;30;100tz\x1b[5iend\x1b]7;file://box/srv/a%20b\x1b\\");
    }

    #[test]
    fn finds_file_transfers() {
        let (shown, found, rest) = run(&[b"$ sz a\r\nrz\r**\x18B00000000000000\r\n"], ALL);
        assert_eq!((shown.as_str(), found.as_slice()), ("$ sz a\r\nrz\r", &[Find::Zmodem(false)][..]));
        assert_eq!(rest, "**\x18B00000000000000\r\n");
        assert_eq!(run(&[b"**\x18B0100000023be50\r\n"], ALL).1, [Find::Zmodem(true)]);
        let (shown, found, rest) = run(&[b"go\x1b7\x07::TRZSZ:TRANSFER:R:1.1.7:123\r\n#more"], ALL);
        assert_eq!((shown.as_str(), rest.as_str()), ("go\x1b7\x07", "#more"));
        assert_eq!(found, [Find::Trzsz("::TRZSZ:TRANSFER:R:1.1.7:123".into())]);
    }
}

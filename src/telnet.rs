//! The Telnet protocol: commands between the text, and options both sides agree on.

use crate::line::{Kind, Plan};
use crate::screen::Size;

pub const IAC: u8 = 255;
pub const BRK: u8 = 243;
pub const NOP: u8 = 241;
const DONT: u8 = 254;
const DO: u8 = 253;
const WONT: u8 = 252;
const WILL: u8 = 251;
const SB: u8 = 250;
const SE: u8 = 240;

const BINARY: u8 = 0;
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;
const TSPEED: u8 = 32;
const XDISPLOC: u8 = 35;
const ENVIRON: u8 = 39;

fn option_name(o: u8) -> String {
    match o {
        BINARY => "BINARY", ECHO => "ECHO", SGA => "SUPPRESS GO AHEAD", 5 => "STATUS", 6 => "TIMING MARK", TTYPE => "TERMINAL TYPE", 25 => "END OF RECORD",
        NAWS => "WINDOW SIZE", TSPEED => "TERMINAL SPEED", 33 => "REMOTE FLOW CONTROL", 34 => "LINEMODE", XDISPLOC => "X DISPLAY LOCATION", 36 => "ENVIRON",
        37 => "AUTHENTICATION", 38 => "ENCRYPT", ENVIRON => "NEW ENVIRON", n => return format!("OPTION {n}"),
    }.into()
}

#[derive(Default, PartialEq, Clone, Copy)]
enum At {
    #[default]
    Text,
    Command,
    Option(u8),
    Sub,
    SubCommand,
}

pub struct Telnet {
    at: At,
    sub: Vec<u8>,
    /// The last byte was a carriage return.
    returned: bool,
    /// Options in use on this side, and on the other.
    mine: Vec<u8>,
    theirs: Vec<u8>,
    /// Offers this side made, so that the answer is not taken for a question.
    offered: Vec<(u8, u8)>,
    size: Size,
    term: String,
    user: String,
    display: Option<String>,
    active: bool,
    by_character: bool,
    /// Text typed on a line of its own, until Enter.
    line: Vec<u8>,
    /// What was agreed on, in words.
    pub told: Vec<String>,
}

impl Telnet {
    /// `here` is the address of this computer, for the X display.
    pub fn new(plan: &Plan, size: Size, here: &str) -> Telnet {
        let (display, active, by_character) = match &plan.kind { Kind::Telnet { display, active, by_character } => (display.clone(), *active, *by_character), _ => (None, false, true) };
        Telnet {
            at: At::Text, sub: vec![], returned: false, mine: vec![], theirs: vec![], offered: vec![], size, term: plan.term.clone(), user: plan.user.clone(),
            display: display.map(|d| d.replace("$PCADDR", here)), active, by_character, line: vec![], told: vec![],
        }
    }

    /// The first words, if this side begins.
    pub fn begin(&mut self) -> Vec<u8> {
        let mut out = vec![];
        if self.active {
            for (verb, option) in [(WILL, NAWS), (WILL, TTYPE), (WILL, TSPEED), (WILL, ENVIRON), (DO, SGA), (DO, ECHO)] { self.offer(verb, option, &mut out) }
        }
        out
    }

    fn offer(&mut self, verb: u8, option: u8, out: &mut Vec<u8>) {
        self.offered.push((verb, option));
        self.say(verb, option, out);
    }

    fn say(&mut self, verb: u8, option: u8, out: &mut Vec<u8>) {
        self.told.push(format!("SENT {} {}", verb_name(verb), option_name(option)));
        out.extend([IAC, verb, option]);
    }

    /// Whether typed text has to be shown here.
    pub fn echo(&self) -> Option<bool> { Some(!self.theirs.contains(&ECHO)) }

    /// Keys go out one by one, and not line by line.
    fn direct(&self) -> bool { self.by_character || self.theirs.contains(&SGA) || self.theirs.contains(&ECHO) }

    pub fn send(&mut self, typed: &[u8]) -> Vec<u8> {
        if self.direct() {
            let rest = std::mem::take(&mut self.line);
            return self.escape(&[&rest, typed].concat());
        }
        let mut out = vec![];
        for b in typed {
            match b {
                8 | 0x7f => {
                    // The whole last character goes, also when it has several bytes.
                    while self.line.pop().is_some_and(|b| b & 0xc0 == 0x80) {}
                }
                b'\r' => { self.line.push(b'\r'); out.extend(std::mem::take(&mut self.line)) }
                // Control keys do not wait for Enter.
                b if *b < 0x20 && *b != b'\t' => { out.extend(std::mem::take(&mut self.line)); out.push(*b) }
                b => self.line.push(*b),
            }
        }
        let binary = self.mine.contains(&BINARY);
        let text = self.escape(&out);
        // A line ends with CR LF, unless keys are sent one by one.
        if binary { return text }
        let mut ends = Vec::with_capacity(text.len());
        for b in text { if b == 0 && ends.last() == Some(&b'\r') { ends.push(b'\n') } else { ends.push(b) } }
        ends
    }

    fn escape(&self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(bytes.len());
        for (i, b) in bytes.iter().enumerate() {
            out.push(*b);
            match b {
                &IAC => out.push(IAC),
                // Only a line feed may follow a carriage return, or nothing.
                b'\r' if !self.mine.contains(&BINARY) && bytes.get(i + 1) != Some(&b'\n') => out.push(0),
                _ => {}
            }
        }
        out
    }

    pub fn resize(&mut self, size: Size) -> Vec<u8> {
        self.size = size;
        if !self.mine.contains(&NAWS) { return vec![] }
        let [cols, rows] = [size.cols as u16, size.rows as u16].map(u16::to_be_bytes);
        self.sub(NAWS, &[cols, rows].concat())
    }

    fn sub(&self, option: u8, data: &[u8]) -> Vec<u8> {
        let mut out = vec![IAC, SB, option];
        for b in data { out.push(*b); if *b == IAC { out.push(IAC) } }
        out.extend([IAC, SE]);
        out
    }

    /// Splits what arrived into text for the terminal and answers for the server.
    pub fn receive(&mut self, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut text, mut out) = (Vec::with_capacity(bytes.len()), vec![]);
        for &b in bytes {
            match self.at {
                At::Text => match b {
                    IAC => self.at = At::Command,
                    0 if self.returned && !self.theirs.contains(&BINARY) => {}
                    b => text.push(b),
                },
                At::Command => {
                    self.at = match b {
                        IAC => { text.push(IAC); At::Text }
                        WILL | WONT | DO | DONT => At::Option(b),
                        SB => { self.sub.clear(); At::Sub }
                        _ => At::Text,
                    };
                }
                At::Option(verb) => { self.at = At::Text; self.negotiate(verb, b, &mut out) }
                At::Sub => match b {
                    IAC => self.at = At::SubCommand,
                    b if self.sub.len() < 4096 => self.sub.push(b),
                    _ => {}
                },
                At::SubCommand => {
                    self.at = At::Sub;
                    if b == IAC { self.sub.push(b) } else { self.at = At::Text; self.answer(&mut out) }
                }
            }
            self.returned = b == b'\r';
        }
        (text, out)
    }

    fn negotiate(&mut self, verb: u8, option: u8, out: &mut Vec<u8>) {
        self.told.push(format!("RCVD {} {}", verb_name(verb), option_name(option)));
        // Only a change gets an answer, or both sides would go on forever.
        match verb {
            WILL | WONT => {
                let (on, had) = (verb == WILL, self.theirs.contains(&option));
                let asked = self.offered.iter().position(|o| *o == (DO, option)).map(|i| self.offered.remove(i)).is_some();
                if on == had { return }
                if !on { self.theirs.retain(|o| *o != option); return self.say(DONT, option, out) }
                let good = matches!(option, BINARY | ECHO | SGA);
                if good { self.theirs.push(option) }
                if !(asked && good) { self.say(if good { DO } else { DONT }, option, out) }
            }
            _ => {
                let (on, had) = (verb == DO, self.mine.contains(&option));
                let asked = self.offered.iter().position(|o| *o == (WILL, option)).map(|i| self.offered.remove(i)).is_some();
                if on == had { return }
                if !on { self.mine.retain(|o| *o != option); return self.say(WONT, option, out) }
                let good = matches!(option, BINARY | SGA | TTYPE | NAWS | TSPEED | ENVIRON) || (option == XDISPLOC && self.display.is_some());
                if good { self.mine.push(option) }
                if !(asked && good) { self.say(if good { WILL } else { WONT }, option, out) }
                if good && option == NAWS { let size = self.resize(self.size); out.extend(size) }
            }
        }
    }

    /// Answers a question about an option.
    fn answer(&mut self, out: &mut Vec<u8>) {
        let Some((&option, rest)) = self.sub.split_first() else { return };
        // 1 is "send", 0 is "is".
        if rest.first() != Some(&1) || !self.mine.contains(&option) { return }
        let value = match option {
            TTYPE => self.term.to_uppercase().into_bytes(),
            TSPEED => b"38400,38400".to_vec(),
            XDISPLOC => self.display.clone().unwrap_or_default().into_bytes(),
            ENVIRON if self.user.is_empty() => vec![],
            ENVIRON => [b"\0USER\x01", self.user.as_bytes()].concat(),
            _ => return,
        };
        self.told.push(format!("SENT {} IS {}", option_name(option), String::from_utf8_lossy(&value).replace(['\0', '\x01'], " ").trim()));
        let data = [&[0][..], &value].concat();
        let answer = self.sub(option, &data);
        out.extend(answer);
    }
}

fn verb_name(verb: u8) -> &'static str { match verb { WILL => "WILL", WONT => "WONT", DO => "DO", _ => "DONT" } }

#[cfg(test)]
mod tests {
    use super::*;

    fn telnet(active: bool) -> Telnet {
        let plan = Plan {
            name: String::new(), uid: String::new(), kind: Kind::Telnet { display: None, active, by_character: false }, host: String::new(), port: 23,
            user: "me".into(), term: "xterm".into(), way: Default::default(), retry: None, give_up: None, keep_alive: None, idle: None,
            prompts: Default::default(), steps: vec![], trace: false,
        };
        Telnet::new(&plan, Size { cols: 80, rows: 255, cell_w: 8, cell_h: 16 }, "")
    }

    #[test]
    fn agrees_on_options() {
        let mut t = telnet(false);
        assert!(t.begin().is_empty());
        let (text, out) = t.receive(&[b'a', IAC, WILL, ECHO, IAC, DO, NAWS, b'b', IAC, IAC, IAC, DO, 200]);
        assert_eq!(text, [b'a', b'b', IAC]);
        let size = [IAC, SB, NAWS, 0, 80, 0, IAC, IAC, IAC, SE];
        assert_eq!(out, [&[IAC, DO, ECHO, IAC, WILL, NAWS][..], &size, &[IAC, WONT, 200]].concat());
        assert_eq!(t.echo(), Some(false));
        // The same again changes nothing, so nobody answers.
        assert!(t.receive(&[IAC, WILL, ECHO, IAC, DO, NAWS]).1.is_empty());
        let (_, out) = t.receive(&[IAC, DO, TTYPE, IAC, SB, TTYPE, 1, IAC, SE]);
        assert_eq!(out, [&[IAC, WILL, TTYPE, IAC, SB, TTYPE, 0][..], b"XTERM", &[IAC, SE]].concat());
        assert_eq!(t.receive(&[IAC, WONT, ECHO]).1, [IAC, DONT, ECHO]);
    }

    #[test]
    fn begins_without_loops() {
        let mut t = telnet(true);
        assert!(t.begin().starts_with(&[IAC, WILL, NAWS]));
        assert!(t.receive(&[IAC, WILL, SGA, IAC, DO, TTYPE]).1.is_empty());
        assert!(t.receive(&[IAC, DO, NAWS]).1.starts_with(&[IAC, SB, NAWS]));
    }

    #[test]
    fn lines_or_single_keys() {
        let mut t = telnet(false);
        assert!(t.send(b"GET \xc3\xa7\x7f/x\x7f").is_empty());
        assert_eq!(t.send(b"\r"), b"GET /\r\n");
        t.receive(&[IAC, WILL, SGA]);
        assert_eq!(t.send(b"a\xff\r"), b"a\xff\xff\r\0");
        assert_eq!(t.receive(b"x\r\0y").0, b"x\ry");
    }
}

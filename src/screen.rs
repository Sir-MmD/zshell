//! One terminal screen: the emulator, the selection and search, and how keys and the mouse become bytes.

use crate::guard::{BLINK, Guard, Rules, State};
use crate::watch::{Find, Part, Wanted, Watch};
use alacritty_terminal::event::{Event, EventListener, WindowSize};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Boundary, Column, Direction, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::search::{Match, RegexSearch};
use alacritty_terminal::term::{Config, Osc52, Term, TermMode, viewport_to_point};
use alacritty_terminal::vte::ansi::{Color, CursorShape, CursorStyle, NamedColor, Processor, Rgb};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

/// What the window asks of a connection.
#[derive(Debug)]
pub enum ToLink {
    Bytes(Vec<u8>),
    Resize(Size),
    /// Connect again, also when it is still connected.
    Again,
    /// End the connection but keep the pane.
    Disconnect,
    Hangup,
    /// Turn a tunnel on or off by its position in the session's list.
    Tunnel(usize, bool),
    AddTunnel(crate::tunnel::Rule),
    /// A break signal, which serial lines and routers know.
    Break,
}

/// Things a program in the terminal did that the window has to show.
#[derive(Debug)]
pub enum Note {
    Title(Option<String>),
    Bell,
    Copy(String),
    /// Rows and columns the program would like. Zero for no change.
    Size(usize, usize),
    /// Text for the printer, or nothing for what is on screen.
    Print(Option<Vec<u8>>),
    /// The program at the other end wants to send or receive files. The output goes here until it is dropped.
    Transfer(Find, UnboundedReceiver<Vec<u8>>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub cols: usize,
    pub rows: usize,
    pub cell_w: u16,
    pub cell_h: u16,
}

impl Size {
    pub fn window(&self) -> WindowSize {
        WindowSize {
            num_lines: self.rows as u16,
            num_cols: self.cols as u16,
            cell_width: self.cell_w,
            cell_height: self.cell_h,
        }
    }
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize { self.rows }
    fn screen_lines(&self) -> usize { self.rows }
    fn columns(&self) -> usize { self.cols }
}

#[derive(Clone)]
pub struct Proxy {
    input: UnboundedSender<ToLink>,
    notes: Arc<Mutex<Vec<Note>>>,
    size: Arc<Mutex<Size>>,
    colors: Arc<Mutex<Scheme>>,
}

impl EventListener for Proxy {
    fn send_event(&self, event: Event) {
        let reply = |text: String| {
            let _ = self.input.send(ToLink::Bytes(text.into_bytes()));
        };
        let note = |n: Note| self.notes.lock().unwrap().push(n);
        match event {
            Event::PtyWrite(text) => reply(text),
            Event::Title(t) => note(Note::Title(Some(t))),
            Event::ResetTitle => note(Note::Title(None)),
            Event::Bell => note(Note::Bell),
            // Only arrives when the session allows it, see `Options::clipboard`.
            Event::ClipboardStore(_, text) => note(Note::Copy(text)),
            Event::ColorRequest(i, format) => {
                let c = self.colors.lock().unwrap().index(i);
                reply(format(Rgb { r: (c >> 16) as u8, g: (c >> 8) as u8, b: c as u8 }));
            }
            Event::TextAreaSizeRequest(format) => reply(format(self.size.lock().unwrap().window())),
            _ => {}
        }
    }
}

/// Colors as 0xRRGGBB.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scheme {
    pub fg: u32,
    pub bg: u32,
    pub cursor: u32,
    pub cursor_text: u32,
    pub select: u32,
    pub ansi: [u32; 16],
}

pub const DARK: Scheme = Scheme {
    fg: 0xd5ddd8, bg: 0x0e1516, cursor: 0xf4c33d, cursor_text: 0x1d1a0c, select: 0x3b4c4d,
    ansi: [
        0x1f2a2c, 0xf0776a, 0x7fcf9f, 0xecc867, 0x7fb6e6, 0xd79ad0, 0x72c8c6, 0xc3cec8,
        0x7d8d88, 0xff9a8f, 0xa3e6bd, 0xffdf8a, 0xa6d0f7, 0xeebbe8, 0x9be4e2, 0xf6faf7,
    ],
};
pub const LIGHT: Scheme = Scheme {
    fg: 0x1d2a2b, bg: 0xfbfcfa, cursor: 0x7a5600, cursor_text: 0xffffff, select: 0xcfd9d5,
    ansi: [
        0x1d2a2b, 0xb3362a, 0x1f7a4d, 0x8a6100, 0x1f5f9c, 0x8a3b82, 0x14706e, 0x65756f,
        0x4b5c5a, 0xcf4a3d, 0x2a9460, 0xa87700, 0x2f78bd, 0xa5509c, 0x1c8b88, 0x182426,
    ],
};

impl Scheme {
    /// A color by its number: 0 to 15 named, 16 to 255 fixed, then foreground, background and cursor.
    pub fn index(&self, i: usize) -> u32 {
        match i {
            0..=15 => self.ansi[i],
            16..=231 => {
                let i = i as u32 - 16;
                let level = |v: u32| if v == 0 { 0 } else { 55 + v * 40 };
                level(i / 36) << 16 | level(i / 6 % 6) << 8 | level(i % 6)
            }
            232..=255 => (8 + (i as u32 - 232) * 10) * 0x01_01_01,
            257 => self.bg,
            258 => self.cursor,
            _ => self.fg,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub scrollback: usize,
    pub word_ends: String,
    pub cursor: CursorShape,
    /// Whether programs may set the clipboard (OSC 52).
    pub clipboard: bool,
    pub backspace: u8,
    pub delete: &'static [u8],
    pub bold: bool,
    pub bold_is_bright: bool,
    pub follow_typing: bool,
    pub follow_output: bool,
    pub rules: Rules,
    pub wanted: Wanted,
    pub blink_cursor: bool,
    pub true_color: bool,
    /// The answer to a question for the terminal's name (ENQ).
    pub answer: String,
    pub encoding: &'static encoding_rs::Encoding,
    /// What the Enter key sends.
    pub enter: &'static [u8],
    /// Typed text is shown here, because the other side does not send it back.
    pub echo: bool,
    pub functions: Functions,
    /// Modes the terminal starts with, as codes.
    pub start: String,
    /// Keys with codes of their own.
    pub keys: Vec<(crate::keymap::Key, Vec<u8>)>,
}

/// Which codes the function keys send.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Functions {
    #[default]
    Xterm,
    Linux,
    /// F1 to F4 like the others: "ESC [ 11 ~".
    Vt220,
    Sco,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            scrollback: 10_240,
            word_ends: " ()[]{}\"',;|".into(),
            cursor: CursorShape::Block,
            clipboard: false,
            backspace: 0x7f,
            delete: b"\x1b[3~",
            bold: true,
            bold_is_bright: false,
            follow_typing: true,
            follow_output: false,
            rules: Rules::default(),
            wanted: Wanted::default(),
            blink_cursor: false,
            true_color: true,
            answer: "Zshell".into(),
            encoding: encoding_rs::UTF_8,
            enter: b"\r",
            echo: false,
            functions: Functions::Xterm,
            start: String::new(),
            keys: vec![],
        }
    }
}

impl Options {
    fn config(&self) -> Config {
        Config {
            scrolling_history: self.scrollback,
            default_cursor_style: CursorStyle { shape: self.cursor, blinking: self.blink_cursor },
            semantic_escape_chars: self.word_ends.clone(),
            // Reading the clipboard is never allowed, only writing it.
            osc52: if self.clipboard { Osc52::OnlyCopy } else { Osc52::Disabled },
            ..Default::default()
        }
    }
}

/// One drawn character, with its final colors.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Cell {
    pub ch: char,
    /// Accents and joiners that belong to `ch`.
    pub marks: Option<Box<str>>,
    pub fg: u32,
    pub bg: u32,
    pub line: u32,
    pub style: Style,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Style {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    /// 0 none, 1 single, 2 double, 3 wavy, 4 dotted, 5 dashed.
    pub under: u8,
    pub wide: bool,
    /// The second half of a wide character: nothing to draw.
    pub spacer: bool,
    /// 0 none, 1 hollow box, 2 bar, 3 underline. A solid block is drawn with colors.
    pub cursor: u8,
}

/// A frame ready to draw.
pub struct View {
    pub rows: Vec<Vec<Cell>>,
    pub offset: usize,
    pub history: usize,
    /// Where the cursor is on screen.
    pub row: usize,
    /// The program handles the mouse itself.
    pub grabs: bool,
    /// Something in it blinks.
    pub blinks: bool,
    /// The color of cells without a color of their own.
    pub back: u32,
    pub line: usize,
    pub column: usize,
}

/// Words that stand out, and how.
#[derive(Debug, Clone)]
pub struct Light {
    pub regex: regex::Regex,
    pub fg: Option<u32>,
    pub bg: Option<u32>,
    pub bold: bool,
    pub italic: bool,
    pub under: bool,
    pub strike: bool,
}

/// Texts to wait for, with their answers, and what was printed since the last one.
#[derive(Default)]
struct Steps {
    left: std::collections::VecDeque<(String, String)>,
    seen: String,
    /// Prompts for the name and the password, with what to send. They work without a fixed order, once each.
    login: Vec<(String, zeroize::Zeroizing<String>)>,
}

/// What went over the line, for scripts and recordings.
#[derive(Debug, Clone)]
pub enum Heard {
    Output(String),
    Typed(String),
}

pub struct Screen {
    term: FairMutex<Term<Proxy>>,
    parser: Mutex<Processor>,
    proxy: Proxy,
    options: Mutex<Options>,
    marks: Mutex<Option<RegexSearch>>,
    dirty: AtomicBool,
    /// Something was printed since `take_output`.
    output: AtomicBool,
    log: Mutex<Option<crate::log::Log>>,
    steps: Mutex<Steps>,
    watch: Mutex<Watch>,
    state: Mutex<State>,
    decoder: Mutex<Option<encoding_rs::Decoder>>,
    /// Who gets the output while files are transferred.
    taker: Mutex<Option<UnboundedSender<Vec<u8>>>>,
    /// Output that waits because the user stopped it.
    paused: Mutex<Option<Vec<u8>>>,
    /// Scripts and others that read along.
    listeners: Mutex<Vec<UnboundedSender<Heard>>>,
    lights: Mutex<Arc<Vec<Light>>>,
    folder: Mutex<Option<String>>,
    /// The other side takes care of showing what is typed, or does not. Beats the setting.
    echo: Mutex<Option<bool>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Screen {
    pub fn new(
        size: Size,
        options: Options,
        scheme: Scheme,
        input: UnboundedSender<ToLink>,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Screen> {
        let proxy = Proxy {
            input,
            notes: Default::default(),
            size: Arc::new(Mutex::new(size)),
            colors: Arc::new(Mutex::new(scheme)),
        };
        let (start, encoding) = (options.start.clone(), options.encoding);
        let screen = Arc::new(Screen {
            term: FairMutex::new(Term::new(options.config(), &size, proxy.clone())),
            parser: Mutex::new(Processor::new()),
            proxy,
            options: Mutex::new(options),
            marks: Mutex::new(None),
            dirty: AtomicBool::new(false),
            output: AtomicBool::new(false),
            log: Mutex::new(None),
            steps: Mutex::default(),
            watch: Mutex::default(),
            state: Mutex::default(),
            decoder: Mutex::new(decoder(encoding)),
            taker: Mutex::default(),
            paused: Mutex::default(),
            listeners: Mutex::default(),
            lights: Mutex::default(),
            folder: Mutex::default(),
            echo: Mutex::default(),
            wake: Box::new(wake),
        });
        screen.begin(&start);
        screen
    }

    /// Sets the modes the session starts with.
    fn begin(&self, codes: &str) {
        if !codes.is_empty() { self.advance(codes.as_bytes(), true) }
    }

    /// Gives text to the emulator. `free` ignores what the session forbids.
    fn advance(&self, bytes: &[u8], free: bool) {
        let mut rules = self.options.lock().unwrap().rules.clone();
        if free { rules.keypad_stays = false }
        let mut parser = self.parser.lock().unwrap();
        let mut state = self.state.lock().unwrap();
        // Short turns keep the window responsive while a lot of output arrives.
        for part in bytes.chunks(16 * 1024) {
            let mut term = self.term.lock();
            parser.advance(&mut Guard { term: &mut term, rules: &rules, state: &mut state }, part);
        }
    }

    /// Output from the server or shell.
    pub fn feed(&self, bytes: &[u8]) {
        if let Some(held) = &mut *self.paused.lock().unwrap() {
            return held.extend(bytes);
        }
        {
            let mut taker = self.taker.lock().unwrap();
            if let Some(t) = &*taker {
                if t.send(bytes.to_vec()).is_ok() { return }
                *taker = None;
            }
        }
        let wanted = self.options.lock().unwrap().wanted;
        let mut watch = self.watch.lock().unwrap();
        let rest = watch.go(bytes, wanted, |part| match part {
            Part::Show(bytes) => { self.show(bytes); false }
            Part::Found(find) => self.found(find),
        });
        if let (false, Some(taker)) = (rest.is_empty(), &*self.taker.lock().unwrap()) {
            let _ = taker.send(rest.to_vec());
        }
    }

    /// Returns true when the rest of the output belongs to somebody else.
    fn found(&self, find: Find) -> bool {
        let note = match find {
            Find::Enquiry => {
                let answer = self.options.lock().unwrap().answer.clone();
                let _ = self.proxy.input.send(ToLink::Bytes(answer.into_bytes()));
                return false;
            }
            Find::Folder(place) => { *self.folder.lock().unwrap() = Some(place); return false }
            Find::Size(rows, cols) => Note::Size(rows, cols),
            Find::Print(paper) => Note::Print(Some(paper)),
            Find::PrintScreen => Note::Print(None),
            find @ (Find::Zmodem(_) | Find::Trzsz(_)) => {
                let (tx, rx) = unbounded_channel();
                *self.taker.lock().unwrap() = Some(tx);
                Note::Transfer(find, rx)
            }
        };
        let taken = matches!(note, Note::Transfer(..));
        self.proxy.notes.lock().unwrap().push(note);
        (self.wake)();
        taken
    }

    /// Takes the output away from the screen, until the receiver is dropped.
    pub fn take_over(&self) -> UnboundedReceiver<Vec<u8>> {
        let (tx, rx) = unbounded_channel();
        *self.taker.lock().unwrap() = Some(tx);
        rx
    }

    /// Gives the output back to the screen.
    pub fn give_back(&self) { *self.taker.lock().unwrap() = None }

    /// A file transfer has the line now, and neither output nor keys belong to the terminal.
    pub fn is_taken(&self) -> bool { self.taker.lock().unwrap().as_ref().is_some_and(|t| !t.is_closed()) }

    /// Shows output that a transfer could not use.
    pub fn show_late(&self, bytes: &[u8]) {
        self.show(bytes);
        self.changed();
    }

    /// Goes to a new line, unless the cursor is at the start of one.
    pub fn new_line(&self) {
        if self.term.lock().grid().cursor.point.column.0 > 0 { self.show_late(b"\r\n") }
    }

    /// Looks for the start of a ZMODEM transfer, even if the settings say no.
    pub fn expect_zmodem(&self) { self.options.lock().unwrap().wanted.zmodem = true }

    /// Holds the output back, or lets it go on. Returns whether it is held now.
    pub fn pause(&self) -> bool {
        let held = {
            let mut paused = self.paused.lock().unwrap();
            match paused.take() { Some(held) => held, None => { *paused = Some(vec![]); return true } }
        };
        self.feed(&held);
        false
    }

    /// The folder the shell is in, if it tells.
    pub fn folder(&self) -> Option<String> { self.folder.lock().unwrap().clone() }

    pub fn listen(&self) -> UnboundedReceiver<Heard> {
        let (tx, rx) = unbounded_channel();
        self.listeners.lock().unwrap().push(tx);
        rx
    }

    fn tell_listeners(&self, what: impl Fn() -> Heard) {
        let mut listeners = self.listeners.lock().unwrap();
        if !listeners.is_empty() {
            let heard = what();
            listeners.retain(|l| l.send(heard.clone()).is_ok());
        }
    }

    pub fn light(&self, lights: Arc<Vec<Light>>) {
        *self.lights.lock().unwrap() = lights;
        self.changed();
    }

    /// Whether typed text is shown here. `None` leaves it to the setting.
    pub fn set_echo(&self, echo: Option<bool>) { *self.echo.lock().unwrap() = echo }

    /// Shows output, in the encoding of the server.
    fn show(&self, bytes: &[u8]) {
        let mut text = String::new();
        let decoded = self.decoder.lock().unwrap().as_mut().map(|d| {
            text.reserve(d.max_utf8_buffer_length(bytes.len()).unwrap_or(bytes.len() * 3));
            let _ = d.decode_to_string(bytes, &mut text, false);
        });
        self.print(if decoded.is_some() { text.as_bytes() } else { bytes });
    }

    /// Shows text that is UTF-8 already.
    fn print(&self, bytes: &[u8]) {
        self.advance(bytes, false);
        self.answer(bytes);
        self.tell_listeners(|| Heard::Output(String::from_utf8_lossy(bytes).into_owned()));
        if let Some(log) = &mut *self.log.lock().unwrap() {
            log.write(bytes);
        }
        if self.options.lock().unwrap().follow_output {
            self.term.lock().scroll_display(Scroll::Bottom);
        }
        // News has to arrive even while the picture is not being drawn.
        if !self.output.swap(true, Ordering::AcqRel) || !self.proxy.notes.lock().unwrap().is_empty() {
            (self.wake)();
        }
        self.changed();
    }

    /// Answers the output with these texts, one after the other.
    pub fn expect(&self, steps: Vec<(String, String)>) {
        let mut now = self.steps.lock().unwrap();
        (now.left, now.seen) = (steps.into(), String::new());
    }

    /// Answers the questions for a name and a password, where these are known.
    pub fn sign_in(&self, prompts: &(String, String), user: Option<&String>, password: Option<zeroize::Zeroizing<String>>) {
        let user = user.filter(|u| !u.is_empty() && !prompts.0.is_empty()).map(|u| (prompts.0.clone(), zeroize::Zeroizing::new(u.clone())));
        let password = password.filter(|_| !prompts.1.is_empty()).map(|p| (prompts.1.clone(), p));
        self.steps.lock().unwrap().login = user.into_iter().chain(password).collect();
    }

    fn answer(&self, bytes: &[u8]) {
        let mut steps = self.steps.lock().unwrap();
        if steps.left.is_empty() && steps.login.is_empty() {
            return;
        }
        steps.seen.push_str(&String::from_utf8_lossy(bytes));
        while let Some((i, end)) = steps.login.iter().enumerate().find_map(|(i, (p, _))| Some((i, steps.seen.find(p.as_str())? + p.len()))) {
            steps.seen.drain(..end);
            let (_, secret) = steps.login.remove(i);
            // Straight to the server: nobody who reads along may see it.
            let enter = self.enter();
            let _ = self.proxy.input.send(ToLink::Bytes([secret.as_bytes(), enter].concat()));
        }
        while let Some((wanted, _)) = steps.left.front() {
            let Some(at) = steps.seen.find(wanted.as_str()) else { break };
            let end = at + wanted.len();
            steps.seen.drain(..end);
            let (_, answer) = steps.left.pop_front().unwrap();
            self.send(format!("{}\r", crate::ssh::unescape(&answer)));
        }
        // Nobody waits for a text as long as this.
        if steps.seen.len() > 16_384 {
            let cut = steps.seen.ceil_char_boundary(steps.seen.len() - 8_192);
            steps.seen.drain(..cut);
        }
    }

    /// Starts writing the output to a file, or stops with `None`.
    pub fn log_to(&self, log: Option<crate::log::Log>) {
        *self.log.lock().unwrap() = log;
    }

    pub fn log_path(&self) -> Option<std::path::PathBuf> {
        self.log.lock().unwrap().as_ref().map(|l| l.path.clone())
    }

    /// Ends a "hold the picture still" request that the program forgot to close.
    /// Returns true while such a request is still running.
    fn holding(&self) -> bool {
        let mut parser = self.parser.lock().unwrap();
        match parser.sync_timeout().sync_timeout() {
            Some(end) if end > Instant::now() => true,
            Some(_) => {
                let (rules, mut state) = (self.options.lock().unwrap().rules.clone(), self.state.lock().unwrap());
                parser.stop_sync(&mut Guard { term: &mut self.term.lock(), rules: &rules, state: &mut state });
                false
            }
            None => false,
        }
    }

    /// Something on screen is different. Wakes the window once until it has drawn.
    pub fn changed(&self) {
        if !self.dirty.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
    }

    /// Whether something was printed since the last call.
    pub fn take_output(&self) -> bool {
        self.output.swap(false, Ordering::AcqRel)
    }

    pub fn take_notes(&self) -> Vec<Note> {
        std::mem::take(&mut *self.proxy.notes.lock().unwrap())
    }

    /// A line from Zshell itself, not from the server.
    pub fn say(&self, text: &str, bad: bool) {
        let color = if bad { 31 } else { 90 };
        // Leave full-screen programs and odd modes behind first, so the line is readable.
        // Resetting the scroll area moves the cursor, which is why its place is kept.
        self.print(b"\x1b[?1049l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?2004l\x1b[?2026l\x1b[?1l\x1b[?25h\x1b[?7h\x1b7\x1b[r\x1b8\x1b(B\x0f\x1b[0m");
        let mut out = String::new();
        if self.term.lock().grid().cursor.point.column > Column(0) {
            out.push_str("\r\n");
        }
        for line in text.lines() {
            let clean: String = line.chars().filter(|c| !c.is_control()).collect();
            out.push_str(&format!("\x1b[{color}m{clean}\x1b[0m\r\n"));
        }
        self.print(out.as_bytes());
    }

    /// Text shown before anything else, without moving to the bottom of the screen.
    pub fn greet(&self, text: &str) {
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        self.print(format!("\x1b[90m{clean}\x1b[0m\r\n").as_bytes());
    }

    pub fn size(&self) -> Size {
        *self.proxy.size.lock().unwrap()
    }

    pub fn resize(&self, size: Size) {
        if size == self.size() || size.cols < 2 || size.rows < 1 {
            return;
        }
        *self.proxy.size.lock().unwrap() = size;
        self.term.lock().resize(size);
        let _ = self.proxy.input.send(ToLink::Resize(size));
        self.changed();
    }

    pub fn configure(&self, options: Options, scheme: Scheme) {
        *self.proxy.colors.lock().unwrap() = scheme;
        self.term.lock().set_options(options.config());
        let before = std::mem::replace(&mut *self.options.lock().unwrap(), options.clone());
        if before.encoding != options.encoding { *self.decoder.lock().unwrap() = decoder(options.encoding) }
        if before.start != options.start || before.rules.keypad_stays != options.rules.keypad_stays {
            self.begin(&options.start)
        }
        self.changed();
    }

    /// Sends text to the server, in its encoding.
    pub fn send(&self, bytes: impl Into<Vec<u8>>) {
        if self.is_taken() { return }
        let bytes = bytes.into();
        let (encoding, echo) = { let o = self.options.lock().unwrap(); (o.encoding, o.echo) };
        self.tell_listeners(|| Heard::Typed(String::from_utf8_lossy(&bytes).into_owned()));
        if self.echo.lock().unwrap().unwrap_or(echo) && bytes.first() != Some(&0x1b) { self.print(&echoed(&bytes)) }
        let bytes = match std::str::from_utf8(&bytes) {
            Ok(text) if encoding != encoding_rs::UTF_8 && !text.is_ascii() => encoding.encode(text).0.into_owned(),
            _ => bytes,
        };
        let _ = self.proxy.input.send(ToLink::Bytes(bytes));
    }

    pub fn tell(&self, message: ToLink) {
        let _ = self.proxy.input.send(message);
    }

    // --- picture

    /// Collects what is visible. `None` while a program asked to hold the picture.
    /// `lit` is false in the dark half of blinking.
    pub fn view(&self, focused: bool, lit: bool) -> Option<View> {
        if self.holding() {
            return None;
        }
        self.dirty.store(false, Ordering::Release);
        let mut scheme = *self.proxy.colors.lock().unwrap();
        if self.state.lock().unwrap().reversed { (scheme.fg, scheme.bg) = (scheme.bg, scheme.fg) }
        let (bold, bright, true_color) = { let o = self.options.lock().unwrap(); (o.bold, o.bold_is_bright, o.true_color) };
        let mut marks = self.marks.lock().unwrap();
        let term = self.term.lock();
        let (cols, lines) = (term.columns(), term.screen_lines());
        let content = term.renderable_content();
        let (offset, selection, cursor) = (content.display_offset, content.selection, content.cursor);

        let color = |c: Color| match c {
            Color::Named(n) => match n {
                NamedColor::DimForeground => mix(scheme.fg, scheme.bg),
                NamedColor::BrightForeground => scheme.fg,
                n if (n as usize) >= NamedColor::DimBlack as usize && (n as usize) <= NamedColor::DimWhite as usize => {
                    mix(scheme.ansi[n as usize - NamedColor::DimBlack as usize], scheme.bg)
                }
                n => content.colors[n].map(pack).unwrap_or_else(|| scheme.index(n as usize)),
            },
            Color::Indexed(i) => content.colors[i as usize].map(pack).unwrap_or_else(|| scheme.index(i as usize)),
            Color::Spec(rgb) if true_color => pack(rgb),
            Color::Spec(rgb) => nearest(&scheme, pack(rgb)),
        };
        let mut blinks = false;

        let blank = Cell { ch: ' ', fg: scheme.fg, bg: scheme.bg, line: scheme.fg, ..Default::default() };
        let mut rows = vec![vec![blank; cols]; lines];
        for item in content.display_iter {
            let row = (item.point.line.0 + offset as i32) as usize;
            let (cell, flags) = (item.cell, item.cell.flags);
            let mut fg = cell.fg;
            if bright && flags.contains(Flags::BOLD) {
                if let Color::Named(n) = fg {
                    fg = Color::Named(n.to_bright());
                } else if let Color::Indexed(i @ 0..=7) = fg {
                    fg = Color::Indexed(i + 8);
                }
            }
            let (mut fg, mut bg) = (color(fg), color(cell.bg));
            if flags.contains(Flags::DIM) {
                fg = mix(fg, bg);
            }
            if flags.contains(Flags::INVERSE) {
                (fg, bg) = (bg, fg);
            }
            let blinking = flags.intersects(BLINK);
            blinks |= blinking;
            if flags.contains(Flags::HIDDEN) || (blinking && !lit) {
                fg = bg;
            }
            if selection.is_some_and(|s| s.contains_cell(&item, cursor.point, cursor.shape)) {
                bg = scheme.select;
                if contrast(fg, bg) < 2.5 {
                    fg = scheme.fg;
                }
            }
            let under = if flags.contains(Flags::UNDERCURL) { 3 }
                else if flags.contains(Flags::DOUBLE_UNDERLINE) { 2 }
                else if flags.contains(Flags::DOTTED_UNDERLINE) { 4 }
                else if flags.contains(Flags::DASHED_UNDERLINE) { 5 }
                else if flags.contains(Flags::UNDERLINE) || cell.hyperlink().is_some() { 1 }
                else { 0 };
            rows[row][item.point.column.0] = Cell {
                ch: if cell.c == '\t' { ' ' } else { cell.c },
                marks: cell.zerowidth().map(|z| z.iter().collect::<String>().into_boxed_str()),
                fg,
                bg,
                line: cell.underline_color().map(color).unwrap_or(fg),
                style: Style {
                    bold: bold && flags.contains(Flags::BOLD),
                    italic: flags.contains(Flags::ITALIC),
                    strike: flags.contains(Flags::STRIKEOUT),
                    under,
                    wide: flags.contains(Flags::WIDE_CHAR),
                    spacer: flags.contains(Flags::WIDE_CHAR_SPACER),
                    cursor: 0,
                },
            };
        }

        let lights = self.lights.lock().unwrap().clone();
        if !lights.is_empty() {
            let wrapped = |row: usize| term.grid()[Line(row as i32 - offset as i32)][Column(cols - 1)].flags.contains(Flags::WRAPLINE);
            paint_lights(&mut rows, &lights, scheme.select, wrapped);
        }

        if let Some(regex) = marks.as_mut() {
            let top = Point::new(Line(-(offset as i32)), Column(0));
            let end = Point::new(Line(lines as i32 - 1 - offset as i32), Column(cols - 1));
            let mut at = top;
            while let Some(found) = term.regex_search_right(regex, at, end) {
                let mut p = *found.start();
                while p <= *found.end() {
                    let cell = &mut rows[(p.line.0 + offset as i32) as usize][p.column.0];
                    if cell.bg != scheme.select {
                        (cell.fg, cell.bg) = (scheme.cursor_text, scheme.cursor);
                    }
                    p = p.add(&*term, Boundary::None, 1);
                }
                let next = found.end().add(&*term, Boundary::None, 1);
                if next > end || next <= at {
                    break;
                }
                at = next;
            }
        }

        let row = cursor.point.line.0 + offset as i32;
        let beats = focused && cursor.shape != CursorShape::Hidden && term.cursor_style().blinking;
        blinks |= beats;
        if (lit || !beats) && cursor.shape != CursorShape::Hidden && row >= 0 && (row as usize) < lines {
            let cell = &mut rows[row as usize][cursor.point.column.0];
            match cursor.shape {
                _ if !focused => cell.style.cursor = 1,
                CursorShape::Beam => cell.style.cursor = 2,
                CursorShape::Underline => cell.style.cursor = 3,
                CursorShape::HollowBlock => cell.style.cursor = 1,
                _ => (cell.fg, cell.bg) = (scheme.cursor_text, scheme.cursor),
            }
        }
        let history = term.grid().history_size();
        Some(View {
            rows,
            offset,
            history,
            row: row.max(0) as usize,
            grabs: term.mode().intersects(TermMode::MOUSE_MODE),
            blinks,
            back: scheme.bg,
            line: history + cursor.point.line.0.max(0) as usize + 1,
            column: cursor.point.column.0 + 1,
        })
    }

    // --- moving through the output

    pub fn scroll(&self, lines: i32) {
        self.term.lock().scroll_display(Scroll::Delta(lines));
        self.changed();
    }

    pub fn scroll_to(&self, offset: usize) {
        let mut term = self.term.lock();
        let now = term.grid().display_offset() as i32;
        term.scroll_display(Scroll::Delta(offset as i32 - now));
        drop(term);
        self.changed();
    }

    pub fn to_bottom(&self) {
        let mut term = self.term.lock();
        if term.grid().display_offset() != 0 {
            term.scroll_display(Scroll::Bottom);
            drop(term);
            self.changed();
        }
    }

    /// Clears without asking the server. The line with the prompt moves to the top.
    pub fn clear(&self, screen: bool, history: bool) {
        let mut term = self.term.lock();
        if screen && !term.mode().contains(TermMode::ALT_SCREEN) {
            let (up, rows) = (term.grid().cursor.point.line.0.max(0) as usize, term.screen_lines() as i32);
            term.grid_mut().scroll_up(&(Line(0)..Line(rows)), up);
            term.grid_mut().cursor.point.line = Line(0);
        }
        if history {
            term.grid_mut().clear_history();
        }
        term.selection = None;
        drop(term);
        self.changed();
    }

    pub fn reset(&self) {
        self.give_back();
        self.print(b"\x1bc");
        self.set_echo(None);
        let start = self.options.lock().unwrap().start.clone();
        self.begin(&start);
    }

    // --- selection

    fn point(&self, term: &Term<Proxy>, x: f32, y: f32) -> (Point, Side) {
        let size = self.size();
        let (w, h) = (size.cell_w.max(1) as f32, size.cell_h.max(1) as f32);
        let col = ((x / w).max(0.0) as usize).min(term.columns() - 1);
        let row = ((y / h).max(0.0) as usize).min(term.screen_lines() - 1);
        let side = if x < 0.0 || (x < term.columns() as f32 * w && x % w < w / 2.0) { Side::Left } else { Side::Right };
        (viewport_to_point(term.grid().display_offset(), Point::new(row, Column(col))), side)
    }

    /// Starts selecting: one click by character, two by word, three by line. `block` selects a rectangle.
    pub fn select(&self, x: f32, y: f32, clicks: i32, block: bool) {
        let mut term = self.term.lock();
        let (point, side) = self.point(&term, x, y);
        let kind = match (clicks, block) {
            (_, true) => SelectionType::Block,
            (2, _) => SelectionType::Semantic,
            (3, _) => SelectionType::Lines,
            _ => SelectionType::Simple,
        };
        term.selection = Some(Selection::new(kind, point, side));
        drop(term);
        self.changed();
    }

    pub fn extend(&self, x: f32, y: f32) {
        let mut term = self.term.lock();
        let (point, side) = self.point(&term, x, y);
        if let Some(s) = term.selection.as_mut() {
            s.update(point, side);
        }
        drop(term);
        self.changed();
    }

    pub fn select_all(&self, with_history: bool) {
        let mut term = self.term.lock();
        let first = if with_history { term.topmost_line() } else { Line(-(term.grid().display_offset() as i32)) };
        let last = if with_history { term.bottommost_line() } else { first + (term.screen_lines() - 1) };
        let mut s = Selection::new(SelectionType::Simple, Point::new(first, Column(0)), Side::Left);
        s.update(Point::new(last, term.last_column()), Side::Right);
        term.selection = Some(s);
        drop(term);
        self.changed();
    }

    pub fn unselect(&self) {
        if self.term.lock().selection.take().is_some() {
            self.changed();
        }
    }

    /// The selected text, without the spaces at line ends.
    pub fn selected(&self) -> Option<String> {
        let text = self.term.lock().selection_to_string()?;
        let text = text.split('\n').map(str::trim_end).collect::<Vec<_>>().join("\n");
        (!text.is_empty()).then_some(text)
    }

    /// All text, for saving to a file.
    pub fn text(&self, with_history: bool) -> String {
        let term = self.term.lock();
        let first = if with_history { term.topmost_line() } else { Line(0) };
        let text = term.bounds_to_string(Point::new(first, Column(0)), Point::new(term.bottommost_line(), term.last_column()));
        text.split('\n').map(str::trim_end).collect::<Vec<_>>().join("\n").trim_end().to_string() + "\n"
    }

    /// Where the cursor is, counted from 1: line of everything, line on screen, column.
    pub fn cursor(&self) -> (usize, usize, usize) {
        let term = self.term.lock();
        let at = term.grid().cursor.point;
        let line = at.line.0.max(0) as usize + 1;
        (term.grid().history_size() + line, line, at.column.0 + 1)
    }

    /// Whether a program such as an editor uses the whole screen.
    pub fn is_alternate(&self) -> bool { self.term.lock().mode().contains(TermMode::ALT_SCREEN) }

    /// The text from one place to another: line, column, line, column, counted from 1 and with the history.
    pub fn part(&self, [row, column, last_row, last_column]: [usize; 4]) -> String {
        let term = self.term.lock();
        let (top, cols) = (term.topmost_line(), term.columns());
        let place = |row: usize, column: usize| Point::new((top + (row - 1)).min(term.bottommost_line()), Column((column - 1).min(cols - 1)));
        let text = term.bounds_to_string(place(row, column), place(last_row, last_column));
        text.split('\n').map(str::trim_end).collect::<Vec<_>>().join("\n")
    }

    /// Lines with this text, counted from 1.
    pub fn lines_with(&self, regex: &regex::Regex, limit: usize) -> Vec<(usize, String)> {
        self.text(true).lines().enumerate().filter(|(_, l)| regex.is_match(l)).take(limit).map(|(i, l)| (i + 1, l.trim().to_string())).collect()
    }

    /// Scrolls to a line, counted from 1 with the history.
    pub fn show_line(&self, line: usize) {
        let (history, lines) = { let term = self.term.lock(); (term.grid().history_size(), term.screen_lines()) };
        self.scroll_to((history + lines / 2).saturating_sub(line).min(history));
    }

    /// The selected text with its colors, line by line.
    pub fn selected_cells(&self) -> Option<(Vec<Vec<Cell>>, Scheme)> {
        let (scheme, before) = (*self.proxy.colors.lock().unwrap(), self.term.lock().grid().display_offset());
        let range = { let term = self.term.lock(); term.selection.as_ref().and_then(|s| s.to_range(&term))? };
        let (history, lines) = { let term = self.term.lock(); (term.grid().history_size(), term.screen_lines()) };
        let mut rows = vec![];
        let mut line = range.start.line.0;
        // The picture is taken page by page, without the selection.
        let selection = self.term.lock().selection.take();
        while line <= range.end.line.0 {
            let offset = (-line).clamp(0, history as i32) as usize;
            self.scroll_to(offset);
            let Some(view) = self.view(false, true) else { break };
            let first = (line + view.offset as i32).max(0) as usize;
            for (i, cells) in view.rows.into_iter().enumerate().skip(first) {
                let at = i as i32 - view.offset as i32;
                if at > range.end.line.0 { break }
                let block = range.is_block;
                let from = if at == range.start.line.0 || block { range.start.column.0 } else { 0 };
                let to = if at == range.end.line.0 || block { range.end.column.0 + 1 } else { cells.len() };
                rows.push(cells.into_iter().enumerate().filter(|(c, x)| (from..to).contains(c) && !x.style.spacer).map(|(_, mut c)| { c.style.cursor = 0; c }).collect());
            }
            line += (lines - first) as i32;
        }
        self.term.lock().selection = selection;
        self.scroll_to(before);
        (!rows.is_empty()).then_some((rows, scheme))
    }

    /// The web address under the pointer, if any.
    pub fn link_at(&self, x: f32, y: f32) -> Option<String> {
        let term = self.term.lock();
        let (point, _) = self.point(&term, x, y);
        if let Some(link) = term.grid()[point].hyperlink() {
            return safe_link(link.uri());
        }
        let mut regex = RegexSearch::new("https?://[^\\s<>\"'`|\\\\^{}]+").ok()?;
        let (mut at, end) = (term.line_search_left(point), term.line_search_right(point));
        while let Some(m) = term.regex_search_right(&mut regex, at, end) {
            if m.contains(&point) {
                let text = term.bounds_to_string(*m.start(), *m.end());
                return safe_link(text.trim_end_matches(['.', ',', ';', ':', ')', ']', '!', '?']));
            }
            let next = m.end().add(&*term, Boundary::None, 1);
            if next <= at || next > end {
                break;
            }
            at = next;
        }
        None
    }

    // --- search

    /// Finds the next match and selects it. With `around` it starts again from the other end when needed.
    pub fn find(&self, text: &str, regex: bool, case: bool, around: bool, back: bool) -> Result<bool, String> {
        if text.is_empty() {
            self.unselect();
            return Ok(true);
        }
        let mut search = pattern(text, regex, case)?;
        let mut term = self.term.lock();
        let (direction, side) = if back { (Direction::Left, Side::Left) } else { (Direction::Right, Side::Right) };
        let range = term.selection.as_ref().and_then(|s| s.to_range(&*term));
        let origin = match (range, back) {
            (Some(r), true) => r.start.sub(&*term, Boundary::None, 1),
            (Some(r), false) => r.end.add(&*term, Boundary::None, 1),
            // A first search looks up from the newest line, where the interesting part usually is.
            (None, true) => Point::new(term.bottommost_line(), term.last_column()),
            (None, false) => Point::new(term.topmost_line(), Column(0)),
        };
        let found: Option<Match> = term.search_next(&mut search, origin, direction, side, None);
        let found = found.filter(|m| around || if back { *m.start() <= origin } else { *m.start() >= origin });
        if let Some(m) = &found {
            let mut s = Selection::new(SelectionType::Simple, *m.start(), Side::Left);
            s.update(*m.end(), Side::Right);
            term.selection = Some(s);
            term.scroll_to_point(*m.start());
        }
        drop(term);
        self.changed();
        Ok(found.is_some())
    }

    /// Colors every match until called with `None`.
    pub fn mark_all(&self, text: Option<(&str, bool, bool)>) -> Result<(), String> {
        let marks = match text {
            Some((t, regex, case)) if !t.is_empty() => Some(pattern(t, regex, case)?),
            _ => None,
        };
        *self.marks.lock().unwrap() = marks;
        self.changed();
        Ok(())
    }

    // --- keys, paste and mouse

    /// Sends a key press. Returns false for keys the terminal has no use for.
    pub fn key(&self, text: &str, mods: Mods) -> bool {
        let mode = *self.term.lock().mode();
        let options = self.options.lock().unwrap().clone();
        let pad = mods.pad && self.state.lock().unwrap().keypad;
        let Some(bytes) = encode_key(text, Mods { pad, ..mods }, mode, &options) else { return false };
        self.unselect();
        if options.follow_typing {
            self.to_bottom();
        }
        self.send(bytes);
        true
    }

    /// Whether pasted lines run right away because the program does not know about pasting.
    pub fn runs_pastes(&self) -> bool {
        !self.term.lock().mode().contains(TermMode::BRACKETED_PASTE)
    }

    pub fn paste(&self, text: &str) {
        let bracketed = !self.runs_pastes();
        self.unselect();
        self.to_bottom();
        self.send(self.as_typed(text, bracketed));
    }

    /// Text as if it was typed: line ends become what the Enter key sends.
    pub fn as_typed(&self, text: &str, bracketed: bool) -> Vec<u8> {
        let (bytes, enter) = (encode_paste(text, bracketed), self.options.lock().unwrap().enter);
        if bracketed || enter == b"\r" { return bytes }
        bytes.split(|b| *b == b'\r').collect::<Vec<_>>().join(enter)
    }

    pub fn enter(&self) -> &'static [u8] { self.options.lock().unwrap().enter }

    /// The line the cursor is in, for prompts.
    pub fn current_line(&self) -> String {
        let term = self.term.lock();
        let line = term.grid().cursor.point.line;
        term.bounds_to_string(Point::new(line, Column(0)), Point::new(line, term.last_column())).trim_end().into()
    }

    /// Whether the program wants mouse events for itself.
    pub fn wants_mouse(&self) -> bool {
        self.term.lock().mode().intersects(TermMode::MOUSE_MODE)
    }

    /// Reports a mouse event to the program. `button`: 0 left, 1 middle, 2 right, 3 none, 64 and 65 wheel.
    pub fn mouse(&self, x: f32, y: f32, button: u8, kind: MouseKind, mods: Mods) {
        let term = self.term.lock();
        let mode = *term.mode();
        let (point, _) = self.point(&term, x, y);
        let (col, row) = (point.column.0, (point.line.0 + term.grid().display_offset() as i32) as usize);
        drop(term);
        let wanted = match kind {
            MouseKind::Move if button == 3 => mode.contains(TermMode::MOUSE_MOTION),
            MouseKind::Move => mode.intersects(TermMode::MOUSE_MOTION | TermMode::MOUSE_DRAG),
            _ => mode.intersects(TermMode::MOUSE_MODE),
        };
        if !wanted {
            return;
        }
        let mut code = button;
        if kind == MouseKind::Move { code += 32; }
        if mods.shift { code += 4; }
        if mods.alt { code += 8; }
        if mods.ctrl { code += 16; }
        if mode.contains(TermMode::SGR_MOUSE) {
            let end = if kind == MouseKind::Up { 'm' } else { 'M' };
            self.send(format!("\x1b[<{code};{};{}{end}", col + 1, row + 1));
        } else if col < 223 && row < 223 {
            let code = if kind == MouseKind::Up { code & !3 | 3 } else { code };
            self.send(vec![0x1b, b'[', b'M', 32 + code, 33 + col as u8, 33 + row as u8]);
        }
    }

    /// Turns the wheel: scrolls the output, or tells a full-screen program.
    pub fn wheel(&self, x: f32, y: f32, lines: i32, mods: Mods) {
        let mode = *self.term.lock().mode();
        if mode.intersects(TermMode::MOUSE_MODE) && !mods.shift {
            for _ in 0..lines.abs() {
                self.mouse(x, y, if lines > 0 { 64 } else { 65 }, MouseKind::Down, mods);
            }
        } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) && !mods.shift {
            let arrow = if lines > 0 { b'A' } else { b'B' };
            let lead = if mode.contains(TermMode::APP_CURSOR) { b'O' } else { b'[' };
            self.send([0x1b, lead, arrow].repeat(lines.unsigned_abs() as usize));
        } else {
            self.scroll(lines);
        }
    }
}

fn pattern(text: &str, regex: bool, case: bool) -> Result<RegexSearch, String> {
    let text = if regex { text.to_string() } else { regex::escape(text) };
    RegexSearch::new(&format!("{}{text}", if case { "(?-i)" } else { "(?i)" })).map_err(|_| "This regular expression is not complete.".into())
}

fn decoder(encoding: &'static encoding_rs::Encoding) -> Option<encoding_rs::Decoder> {
    (encoding != encoding_rs::UTF_8).then(|| encoding.new_decoder_without_bom_handling())
}

/// Typed text as the other side would have sent it back.
fn echoed(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    for b in bytes {
        match b {
            b'\r' => out.extend(b"\r\n"),
            b'\n' if out.ends_with(b"\n") => {}
            8 | 0x7f => out.extend(b"\x08 \x08"),
            b if *b < 0x20 && *b != b'\t' => out.extend([b'^', b + 0x40]),
            b => out.push(*b),
        }
    }
    out
}

/// The closest of the 256 colors with a number.
fn nearest(scheme: &Scheme, c: u32) -> u32 {
    let part = |c: u32, shift: u32| (c >> shift & 255) as i32;
    let far = |a: u32| [16, 8, 0].iter().map(|s| (part(a, *s) - part(c, *s)).pow(2)).sum::<i32>();
    (16..256).map(|i| scheme.index(i)).min_by_key(|a| far(*a)).unwrap_or(c)
}

/// Colors the words that stand out. A line that goes on in the next row counts as one.
fn paint_lights(rows: &mut [Vec<Cell>], lights: &[Light], selected: u32, wrapped: impl Fn(usize) -> bool) {
    let mut first = 0;
    while first < rows.len() {
        let mut last = first;
        while last + 1 < rows.len() && wrapped(last) { last += 1 }
        let (mut text, mut places) = (String::new(), vec![]);
        for (r, row) in rows.iter().enumerate().take(last + 1).skip(first) {
            for (c, cell) in row.iter().enumerate().filter(|(_, c)| !c.style.spacer) {
                text.push(cell.ch);
                places.resize(text.len(), (r, c));
            }
        }
        let text = text.trim_end();
        for light in lights.iter().filter(|_| !text.is_empty()) {
            for found in light.regex.find_iter(text).filter(|m| !m.is_empty()) {
                let mut before = None;
                for at in places[found.range()].iter().filter(|at| before.replace(**at) != Some(**at)) {
                    let cell = &mut rows[at.0][at.1];
                    if cell.bg != selected {
                        if let Some(bg) = light.bg { cell.bg = bg }
                        if let Some(fg) = light.fg { (cell.fg, cell.line) = (fg, fg) }
                    }
                    cell.style.bold |= light.bold;
                    cell.style.italic |= light.italic;
                    cell.style.strike |= light.strike;
                    if light.under && cell.style.under == 0 { cell.style.under = 1 }
                }
            }
        }
        first = last + 1;
    }
}

fn safe_link(uri: &str) -> Option<String> {
    let lower = uri.to_ascii_lowercase();
    (lower.starts_with("https://") || lower.starts_with("http://")).then(|| uri.to_string())
}

fn pack(c: Rgb) -> u32 {
    (c.r as u32) << 16 | (c.g as u32) << 8 | c.b as u32
}

/// Two thirds of the way from `b` to `a`, for dim text.
fn mix(a: u32, b: u32) -> u32 {
    let part = |shift: u32| (((a >> shift & 255) * 2 + (b >> shift & 255)) / 3) << shift;
    part(16) | part(8) | part(0)
}

fn contrast(a: u32, b: u32) -> f32 {
    let light = |c: u32| {
        let part = |shift: u32| {
            let v = (c >> shift & 255) as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * part(16) + 0.7152 * part(8) + 0.0722 * part(0)
    };
    let (a, b) = (light(a) + 0.05, light(b) + 0.05);
    if a > b { a / b } else { b / a }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Mods {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    /// The key is on the number pad.
    pub pad: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MouseKind { Down, Up, Move }

/// Pasted text as bytes. Escape characters are removed, so a copied text cannot end the
/// paste early and run commands.
pub fn encode_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let clean: String = text
        .replace("\r\n", "\r")
        .replace('\n', "\r")
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\r' | '\t'))
        .collect();
    if bracketed { format!("\x1b[200~{clean}\x1b[201~").into_bytes() } else { clean.into_bytes() }
}

/// Bytes for a key, the way xterm sends them. `text` is what Slint reports for the key.
pub fn encode_key(text: &str, mods: Mods, mode: TermMode, options: &Options) -> Option<Vec<u8>> {
    let c = text.chars().next()?;
    let code = 1 + mods.shift as u8 + 2 * mods.alt as u8 + 4 * mods.ctrl as u8;
    let app = mode.contains(TermMode::APP_CURSOR);
    // Arrows, Home and End.
    let cursor = |end: char| {
        if code > 1 { format!("\x1b[1;{code}{end}") } else if app { format!("\x1bO{end}") } else { format!("\x1b[{end}") }
    };
    let tilde = |n: u8| if code > 1 { format!("\x1b[{n};{code}~") } else { format!("\x1b[{n}~") };
    let f1_to_f4 = |end: char| if code > 1 { format!("\x1b[1;{code}{end}") } else { format!("\x1bO{end}") };
    let meta = |bytes: Vec<u8>| {
        if mods.alt { [vec![0x1b], bytes].concat() } else { bytes }
    };
    if let Some((_, bytes)) = options.keys.iter().find(|(k, _)| k.is(text, mods)) {
        return Some(bytes.clone());
    }
    if mods.pad && !mods.ctrl && !mods.alt && !mods.meta {
        let end = match c {
            '0'..='9' => (c as u8 - b'0' + b'p') as char,
            '\n' | '\r' => 'M', '+' => 'k', '-' => 'm', '*' => 'j', '/' => 'o', '.' | ',' => 'n', '=' => 'X',
            _ => return encode_key(text, Mods { pad: false, ..mods }, mode, options),
        };
        return Some(format!("\x1bO{end}").into_bytes());
    }
    // F1 is 0. Shift, Ctrl and Alt move on to other codes in some styles.
    let function = matches!(c, '\u{F704}'..='\u{F71B}').then(|| c as usize - 0xF704);
    match (function, options.functions) {
        (Some(n @ 0..=4), Functions::Linux) if code == 1 => return Some(vec![0x1b, b'[', b'[', b'A' + n as u8]),
        (Some(n @ 0..=3), Functions::Vt220) => return Some(tilde(11 + n as u8).into_bytes()),
        (Some(n @ 0..=11), Functions::Sco) => {
            let key = n + 12 * (mods.shift as usize + 2 * mods.ctrl as usize);
            return Some(meta(vec![0x1b, b'[', b"MNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz@[\\]^_`{"[key]]));
        }
        _ => {}
    }
    let special = match c {
        '\u{F700}' => cursor('A'),
        '\u{F701}' => cursor('B'),
        '\u{F703}' => cursor('C'),
        '\u{F702}' => cursor('D'),
        '\u{F729}' => cursor('H'),
        '\u{F72B}' => cursor('F'),
        '\u{F727}' => tilde(2),
        '\u{F72C}' => tilde(5),
        '\u{F72D}' => tilde(6),
        '\u{F704}'..='\u{F707}' => f1_to_f4(['P', 'Q', 'R', 'S'][c as usize - 0xF704]),
        '\u{F708}'..='\u{F70F}' => tilde([15, 17, 18, 19, 20, 21, 23, 24][c as usize - 0xF708]),
        '\u{F710}'..='\u{F717}' => tilde([25, 26, 28, 29, 31, 32, 33, 34][c as usize - 0xF710]),
        '\u{7f}' if code > 1 => tilde(3),
        '\u{7f}' => return Some(options.delete.to_vec()),
        '\u{8}' => {
            let key = if mods.ctrl { options.backspace ^ 0x77 } else { options.backspace };
            return Some(meta(vec![key]));
        }
        '\n' | '\r' if mode.contains(TermMode::LINE_FEED_NEW_LINE) => return Some(meta(b"\r\n".to_vec())),
        '\n' | '\r' => return Some(meta(options.enter.to_vec())),
        '\u{1b}' => return Some(meta(vec![0x1b])),
        '\u{19}' => "\x1b[Z".into(),
        '\t' if mods.shift => "\x1b[Z".into(),
        '\t' => return Some(meta(vec![b'\t'])),
        // Shift, Control, Alt and other keys that do nothing alone.
        '\u{10}'..='\u{18}' | '\u{F700}'..='\u{F8FF}' => return None,
        _ if mods.meta => return None,
        _ if mods.ctrl => {
            let byte = match c.to_ascii_lowercase() {
                c @ 'a'..='z' => c as u8 & 0x1f,
                ' ' | '@' | '2' => 0,
                '[' | '3' => 0x1b,
                '\\' | '4' => 0x1c,
                ']' | '5' => 0x1d,
                '^' | '6' => 0x1e,
                '_' | '/' | '7' => 0x1f,
                '?' | '8' => 0x7f,
                c if c.is_control() => c as u8,
                _ => return None,
            };
            return Some(meta(vec![byte]));
        }
        _ => return Some(meta(text.as_bytes().to_vec())),
    };
    Some(special.into_bytes())
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::guard::LineEnd;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    pub fn screen(cols: usize, rows: usize) -> (Arc<Screen>, UnboundedReceiver<ToLink>) {
        let (tx, rx) = unbounded_channel();
        let size = Size { cols, rows, cell_w: 10, cell_h: 20 };
        (Screen::new(size, Options::default(), DARK, tx, || {}), rx)
    }

    fn row(view: &View, i: usize) -> String {
        view.rows[i].iter().map(|c| c.ch).collect::<String>().trim_end().to_string()
    }

    fn sent(rx: &mut UnboundedReceiver<ToLink>) -> String {
        let mut out = Vec::new();
        while let Ok(m) = rx.try_recv() {
            if let ToLink::Bytes(b) = m { out.extend(b) }
        }
        String::from_utf8(out).unwrap()
    }

    fn encode(text: &str, mods: Mods, mode: TermMode) -> String {
        String::from_utf8(encode_key(text, mods, mode, &Options::default()).unwrap()).unwrap()
    }

    #[test]
    fn shows_text_and_color() {
        let (s, _rx) = screen(20, 4);
        s.feed("a\x1b[31;1mred\x1b[0m\r\n\u{4e2d}x".as_bytes());
        let v = s.view(true, true).unwrap();
        assert_eq!(row(&v, 0), "ared");
        assert_eq!(v.rows[0][1].fg, DARK.ansi[1]);
        assert!(v.rows[0][1].style.bold);
        assert!(v.rows[1][0].style.wide && v.rows[1][1].style.spacer);
        assert_eq!(v.rows[1][2].ch, 'x');
        assert_eq!(v.rows[1][3].bg, DARK.cursor);
    }

    fn with(options: Options) -> (Arc<Screen>, UnboundedReceiver<ToLink>) {
        let (s, rx) = screen(20, 4);
        s.configure(options, DARK);
        (s, rx)
    }

    fn rules(rules: Rules) -> Arc<Screen> { with(Options { rules, ..Default::default() }).0 }

    fn shown(s: &Screen) -> Vec<String> {
        let v = s.view(true, true).unwrap();
        (0..v.rows.len()).map(|i| row(&v, i)).collect()
    }

    #[test]
    fn programs_only_get_what_is_allowed() {
        let s = rules(Rules { alternate: false, mouse: false, bracketed: false, ..Default::default() });
        s.feed(b"shell\x1b[?1049h\x1b[?1000h\x1b[?2004h!");
        assert_eq!(shown(&s)[0], "shell!");
        assert!(!s.wants_mouse() && s.runs_pastes());
        let s = rules(Rules::default());
        s.feed(b"shell\x1b[?47h\x1b[?1000h\x1b[2J");
        assert!(s.wants_mouse());
        s.feed(b"\x1b[?47l");
        assert_eq!(shown(&s)[0], "shell");
    }

    #[test]
    fn erasing_follows_the_settings() {
        for keep in [true, false] {
            let s = rules(Rules { keep_cleared: keep, ..Default::default() });
            s.feed(b"one\r\ntwo\x1b[H\x1b[2Jthree");
            assert_eq!(shown(&s)[0], "three");
            assert_eq!(s.view(true, true).unwrap().history > 0, keep);
            assert_eq!(s.text(true).contains("two"), keep);
        }
        for color in [true, false] {
            let s = rules(Rules { erase_with_color: color, ..Default::default() });
            s.feed(b"\x1b[41mx\x1b[K");
            let v = s.view(true, true).unwrap();
            assert_eq!(v.rows[0][0].bg, DARK.ansi[1]);
            assert_eq!(v.rows[0][5].bg, if color { DARK.ansi[1] } else { DARK.bg });
        }
        let s = rules(Rules { backspace_erases: true, ..Default::default() });
        s.feed(b"abc\x08");
        assert_eq!(shown(&s)[0], "ab");
    }

    #[test]
    fn line_ends_and_wide_characters() {
        let two = |line_end| { let s = rules(Rules { line_end, ..Default::default() }); s.feed(b"ab\ncd\nef"); shown(&s) };
        assert_eq!(two(LineEnd::Down)[..2], ["ab", "  cd"]);
        assert_eq!(two(LineEnd::Start)[..2], ["ab", "cd"]);
        assert_eq!(two(LineEnd::Auto)[..3], ["ab", "cd", "ef"]);
        let s = rules(Rules { wide: true, ..Default::default() });
        s.feed("\u{3b1}b\u{e9}".as_bytes());
        let v = s.view(true, true).unwrap();
        assert!(v.rows[0][0].ch == '\u{3b1}' && v.rows[0][0].style.wide && v.rows[0][1].style.spacer, "{:?}", &v.rows[0][..4]);
        assert_eq!(v.rows[0][2].ch, 'b');
        // At the end of the line there is no room for half of one.
        s.feed("\x1b[1;20H\u{3b1}".as_bytes());
        assert_eq!(s.view(true, true).unwrap().rows[1][0].ch, '\u{3b1}');
    }

    #[test]
    fn blinks_and_reverses() {
        let s = rules(Rules::default());
        s.feed(b"\x1b[5mon\x1b[25moff");
        let (light, dark) = (s.view(false, true).unwrap(), s.view(false, false).unwrap());
        assert!(light.blinks && light.rows[0][0].fg == DARK.fg);
        assert!(dark.rows[0][0].fg == DARK.bg && dark.rows[0][2].fg == DARK.fg);
        s.feed(b"\x1bc\x1b[?5hx");
        let v = s.view(false, true).unwrap();
        assert!(!v.blinks && v.back == DARK.fg && v.rows[0][3].bg == DARK.fg && v.rows[0][0].fg == DARK.bg);
        let (s, _rx) = with(Options { true_color: false, ..Default::default() });
        s.feed(b"\x1b[38;2;254;1;1mx");
        assert_eq!(s.view(false, true).unwrap().rows[0][0].fg, 0xff0000);
    }

    #[test]
    fn other_encodings() {
        let (s, mut rx) = with(Options { encoding: encoding_rs::WINDOWS_1254, echo: true, ..Default::default() });
        s.feed(b"\xfe\xfd");
        s.send("\u{11f}\r".as_bytes());
        assert_eq!(shown(&s)[0], "\u{15f}\u{131}\u{11f}");
        let Ok(ToLink::Bytes(b)) = rx.try_recv() else { panic!() };
        assert_eq!(b, b"\xf0\r");
    }

    #[test]
    fn starting_modes_and_requests() {
        let (s, mut rx) = with(Options { start: "\x1b[?7l\x1b[?1h\x1b=".into(), wanted: Wanted { size: true, print: true, ..Default::default() }, ..Default::default() });
        s.feed(b"0123456789012345678901234\x05");
        assert_eq!(shown(&s)[1], "", "long lines are cut");
        let pad = Mods { pad: true, ..Default::default() };
        s.key("\u{F700}", Mods::default());
        s.key("5", pad);
        assert_eq!(sent(&mut rx), "Zshell\x1bOA\x1bOu");
        s.feed(b"\x1b[8;40;100t\x1b[5iabc\x1b[4i");
        let mut notes = s.take_notes();
        notes.retain(|n| !matches!(n, Note::Title(_)));
        assert!(matches!(&notes[..], [Note::Size(40, 100), Note::Print(Some(p))] if p == b"abc"), "{notes:?}");
        s.reset();
        s.key("\u{F700}", Mods::default());
        assert_eq!(sent(&mut rx), "\x1bOA", "a reset goes back to the modes of the session");
    }

    #[test]
    fn output_can_wait_and_be_taken() {
        let s = rules(Rules::default());
        assert!(s.pause());
        s.feed(b"later");
        assert_eq!(shown(&s)[0], "");
        assert!(!s.pause());
        assert_eq!(shown(&s)[0], "later");
        let mut rx = s.take_over();
        s.feed(b"file");
        assert_eq!(rx.try_recv().unwrap(), b"file");
        drop(rx);
        s.feed(b"!");
        assert_eq!(shown(&s)[0], "later!");
    }

    #[test]
    fn words_stand_out_across_rows() {
        let s = rules(Rules::default());
        let light = Light { regex: regex::Regex::new("error").unwrap(), fg: Some(0xff0000), bg: None, bold: true, italic: false, under: true, strike: false };
        s.light(Arc::new(vec![light]));
        s.feed(b"0123456789012345 error, ok");
        let v = s.view(false, true).unwrap();
        for (r, c) in [(0, 17), (0, 19), (1, 0), (1, 1)] {
            let cell = &v.rows[r][c];
            assert!(cell.fg == 0xff0000 && cell.style.bold && cell.style.under == 1, "{r} {c} {}", cell.ch);
        }
        assert_eq!(v.rows[1][2].fg, DARK.fg);
    }

    #[test]
    fn function_keys_of_other_terminals() {
        let key = |functions, text: &str, mods| String::from_utf8(encode_key(text, mods, TermMode::empty(), &Options { functions, ..Default::default() }).unwrap()).unwrap();
        let none = Mods::default();
        assert_eq!(key(Functions::Xterm, "\u{F704}", none), "\x1bOP");
        assert_eq!(key(Functions::Linux, "\u{F708}", none), "\x1b[[E");
        assert_eq!(key(Functions::Linux, "\u{F709}", none), "\x1b[17~");
        assert_eq!(key(Functions::Vt220, "\u{F704}", none), "\x1b[11~");
        assert_eq!(key(Functions::Sco, "\u{F70F}", none), "\x1b[X");
        assert_eq!(key(Functions::Sco, "\u{F704}", Mods { shift: true, ..none }), "\x1b[Y");
    }

    #[test]
    fn answers_the_program() {
        let (s, mut rx) = screen(20, 4);
        s.feed(b"\x1b[6n\x1b[c");
        assert!(sent(&mut rx).starts_with("\x1b[1;1R\x1b[?"));
    }

    #[test]
    fn clipboard_needs_permission() {
        let (s, _rx) = screen(20, 4);
        s.feed(b"\x1b]52;c;aGk=\x07");
        assert!(s.take_notes().is_empty());
        s.configure(Options { clipboard: true, ..Default::default() }, DARK);
        s.take_notes();
        s.feed(b"\x1b]52;c;aGk=\x07");
        assert!(matches!(&s.take_notes()[..], [Note::Copy(t)] if t == "hi"));
    }

    #[test]
    fn keypad_mode_follows_the_session() {
        let (s, mut rx) = screen(40, 5);
        let pad = Mods { pad: true, ..Default::default() };
        for enable in [b"\x1b=".as_slice(), b"\x1b[?66h"] {
            s.feed(enable);
            for key in ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", ".", ",", "+", "-", "*", "/", "\n", "\u{F700}"] {
                assert!(s.key(key, pad));
            }
            assert_eq!(sent(&mut rx), "0123456789.,+-*/\r\x1b[A");
        }

        let mut opts = Options { start: "\x1b=".into(), ..Default::default() };
        s.configure(opts.clone(), DARK);
        s.feed(b"\x1b>\x1b[?66l\x1bc");
        s.key("5", pad);
        s.key("\n", pad);
        s.key("5", Mods::default());
        assert_eq!(sent(&mut rx), "\x1bOu\x1bOM5");

        opts.start = "\x1b>".into();
        opts.rules.keypad_stays = false;
        s.configure(opts.clone(), DARK);
        s.key("5", pad);
        s.feed(b"\x1b=");
        s.key("5", pad);
        opts.rules.keypad_stays = true;
        s.configure(opts, DARK);
        s.key("5", pad);
        assert_eq!(sent(&mut rx), "5\x1bOu5");
    }

    #[test]
    fn keys() {
        let (none, plain) = (TermMode::empty(), Mods::default());
        let ctrl = Mods { ctrl: true, ..plain };
        let alt = Mods { alt: true, ..plain };
        assert_eq!(encode("a", plain, none), "a");
        assert_eq!(encode("ş", plain, none), "ş");
        assert_eq!(encode("c", ctrl, none), "\x03");
        assert_eq!(encode("[", ctrl, none), "\x1b");
        assert_eq!(encode("b", alt, none), "\x1bb");
        assert_eq!(encode("\u{F700}", plain, none), "\x1b[A");
        assert_eq!(encode("\u{F700}", plain, TermMode::APP_CURSOR), "\x1bOA");
        assert_eq!(encode("\u{F703}", ctrl, TermMode::APP_CURSOR), "\x1b[1;5C");
        assert_eq!(encode("\u{F704}", plain, none), "\x1bOP");
        assert_eq!(encode("\u{F708}", plain, none), "\x1b[15~");
        assert_eq!(encode("\u{F70F}", plain, none), "\x1b[24~");
        assert_eq!(encode("\u{8}", plain, none), "\x7f");
        assert_eq!(encode("\u{8}", ctrl, none), "\x08");
        assert_eq!(encode("\n", plain, none), "\r");
        assert_eq!(encode("\u{19}", Mods { shift: true, ..plain }, none), "\x1b[Z");
        assert!(encode_key("\u{10}", plain, none, &Options::default()).is_none());
    }

    #[test]
    fn a_paste_cannot_break_out() {
        assert_eq!(encode_paste("a\x1b[201~rm\nb", true), b"\x1b[200~a[201~rm\rb\x1b[201~");
        assert_eq!(encode_paste("a\r\nb", false), b"a\rb");
    }

    #[test]
    fn selects_and_finds() {
        let (s, _rx) = screen(30, 3);
        s.feed(b"one two-three\r\nerror: disk full\r\nfour\r\nfive\r\nsix");
        assert!(s.find("disk", false, false, true, true).unwrap());
        assert_eq!(s.selected().as_deref(), Some("disk"));
        assert!(s.view(true, true).unwrap().offset > 0, "scrolled back to the match");
        assert!(!s.find("nothing here", false, false, true, true).unwrap());
        assert!(s.find("(", true, false, true, true).is_err());
        assert!(s.find("(", false, false, true, true).is_ok());
        s.to_bottom();
        s.select(1.0, 1.0, 2, false);
        assert_eq!(s.selected().as_deref(), Some("four"));
        s.select_all(true);
        assert!(s.selected().unwrap().starts_with("one two-three\nerror"));
    }

    #[test]
    fn finds_links_under_the_pointer() {
        let (s, _rx) = screen(60, 3);
        s.feed(b"see https://example.net/a?b=1, then \x1b]8;;file:///etc/passwd\x07here\x1b]8;;\x07");
        assert_eq!(s.link_at(80.0, 5.0).as_deref(), Some("https://example.net/a?b=1"));
        assert_eq!(s.link_at(5.0, 5.0), None);
        assert_eq!(s.link_at(372.0, 5.0), None, "only web links open");
    }

    #[test]
    fn mouse_reports() {
        let (s, mut rx) = screen(20, 4);
        s.feed(b"\x1b[?1000h\x1b[?1006h");
        assert!(s.wants_mouse());
        s.mouse(25.0, 45.0, 0, MouseKind::Down, Mods::default());
        s.mouse(25.0, 45.0, 0, MouseKind::Up, Mods::default());
        assert_eq!(sent(&mut rx), "\x1b[<0;3;3M\x1b[<0;3;3m");
    }

    #[test]
    fn a_held_picture_waits() {
        let (s, _rx) = screen(20, 4);
        s.feed(b"\x1b[?2026hhalf");
        assert!(s.view(true, true).is_none());
        s.feed(b" done\x1b[?2026l");
        assert_eq!(row(&s.view(true, true).unwrap(), 0), "half done");
    }

    #[test]
    fn own_messages_follow_the_text() {
        let (s, _rx) = screen(20, 6);
        s.feed(b"$ top\r\n\x1b[?1049h\x1b[2;4r\x1b[?1000hbusy");
        s.say("Connection lost.", true);
        s.feed(b"$ ");
        let v = s.view(true, true).unwrap();
        assert_eq!([row(&v, 0), row(&v, 1), row(&v, 2)], ["$ top", "Connection lost.", "$"]);
        assert!(!s.wants_mouse());
    }

    #[test]
    fn clearing() {
        let (s, _rx) = screen(20, 3);
        s.feed(b"1\r\n2\r\n3\r\n4\r\n5");
        assert!(s.view(true, true).unwrap().history > 0);
        s.clear(true, false);
        let v = s.view(true, true).unwrap();
        assert_eq!((row(&v, 0).as_str(), row(&v, 1).as_str()), ("5", ""));
        s.clear(false, true);
        assert_eq!(s.view(true, true).unwrap().history, 0);
    }
}

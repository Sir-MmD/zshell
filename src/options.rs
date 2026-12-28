//! Every setting, as data. The dialogs are drawn from these lists, so adding a line here is all it
//! takes to show a setting. The first word of a line is its name in files and must never change.

use crate::{Opt, OptPage, ToolRow, os};
use slint::{Model, ModelRc, SharedString, VecModel};

pub fn list(items: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(items.iter().map(|s| SharedString::from(*s)).collect::<Vec<_>>()))
}

pub mod kind {
    pub const GROUP: i32 = 0;
    pub const CHECK: i32 = 1;
    pub const TEXT: i32 = 2;
    pub const MENU: i32 = 3;
    pub const SECRET: i32 = 4;
    /// One of a few, below each other.
    pub const RADIO: i32 = 5;
    /// Any of a few. `value` holds the ticks as bits.
    pub const TICKS: i32 = 6;
    /// Like TICKS, and the order counts.
    pub const ORDER: i32 = 7;
    pub const BUTTONS: i32 = 8;
    /// One of a few, side by side.
    pub const CHOICE: i32 = 9;
    pub const PREVIEW: i32 = 10;
    pub const NUMBER: i32 = 11;
    pub const WORDS: i32 = 12;
    pub const AREA: i32 = 13;
    /// Lines with buttons beside them. `choices` holds the lines as they are saved.
    pub const LINES: i32 = 14;
    /// A menu with single names and one entry for the whole list, which has an editor of its own.
    pub const CIPHERS: i32 = 16;
    /// A color as text, with a sample that opens a picker.
    pub const COLOR: i32 = 17;
}
use kind::*;

pub fn opt(kind: i32, key: &str, label: &str) -> Opt {
    Opt { kind, key: key.into(), label: label.into(), ..Default::default() }
}
pub fn group(title: &str) -> Opt { opt(GROUP, "", title) }
pub fn words(text: &str) -> Opt { opt(WORDS, "", text) }
pub fn check(key: &str, label: &str, on: bool) -> Opt { Opt { on, ..opt(CHECK, key, label) } }
pub fn text(key: &str, label: &str, value: &str) -> Opt { Opt { text: value.into(), ..opt(TEXT, key, label) } }
pub fn color(key: &str, label: &str, value: &str) -> Opt { Opt { text: value.into(), ..opt(COLOR, key, label) } }
pub fn number(key: &str, label: &str, value: &str, unit: &str) -> Opt { Opt { text: value.into(), unit: unit.into(), ..opt(NUMBER, key, label) } }
pub fn menu(key: &str, label: &str, items: &[&str]) -> Opt { Opt { choices: list(items), ..opt(MENU, key, label) } }
pub fn secret(key: &str, label: &str) -> Opt { opt(SECRET, key, label) }
pub fn radio(key: &str, label: &str, items: &[&str]) -> Opt { Opt { choices: list(items), ..opt(RADIO, key, label) } }
pub fn choice(key: &str, label: &str, items: &[&str]) -> Opt { Opt { choices: list(items), ..opt(CHOICE, key, label) } }
fn ticks(key: &str, label: &str, items: &[&str], value: i32) -> Opt { Opt { choices: list(items), value, ..opt(TICKS, key, label) } }
pub fn order(key: &str, label: &str, items: &[&str], value: i32) -> Opt { Opt { choices: list(items), value, ..opt(ORDER, key, label) } }
fn ciphers(key: &str, label: &str, all: &str, items: &[&str], value: i32) -> Opt {
    let mut o = Opt { choices: list(items), value, unit: all.into(), button: "Edit...".into(), ..opt(CIPHERS, key, label) };
    settle(&mut o);
    o
}
pub fn buttons(key: &str, label: &str, items: &[&str]) -> Opt { Opt { choices: list(items), ..opt(BUTTONS, key, label) } }
fn lines(key: &str, label: &str, columns: &[&str], actions: &[&str], tall: i32) -> Opt {
    Opt { columns: list(columns), actions: list(actions), tall, ..opt(LINES, key, label) }
}

/// Small changes to the lines above, so that each stays on one line.
pub trait With: Sized {
    fn at(self, value: i32) -> Self;
    fn button(self, name: &str) -> Self;
    /// Shown in the right half of the row before it.
    fn beside(self) -> Self;
    /// Only usable while the check box this many rows above is ticked.
    fn needs(self, above: i32) -> Self;
}
impl With for Opt {
    fn at(self, value: i32) -> Self { Opt { value, ..self } }
    fn button(self, name: &str) -> Self { Opt { button: name.into(), ..self } }
    fn beside(self) -> Self { Opt { beside: true, ..self } }
    fn needs(self, above: i32) -> Self { Opt { needs: above, ..self } }
}

pub fn page(depth: i32, title: &str, path: &str, strong: bool, mut opts: Vec<Opt>) -> OptPage {
    let mut inside = false;
    for i in 0..opts.len() {
        inside |= opts[i].kind == GROUP;
        opts[i].framed = inside && opts[i].kind != GROUP;
        opts[i].short = opts.get(i + 1).is_some_and(|o| o.beside);
        opts[i].last = inside && opts.get(i + 1).is_none_or(|o| o.kind == GROUP);
    }
    // A row that shares its line with the next one does not close the frame by itself.
    for i in 1..opts.len() {
        if opts[i].beside && opts[i].last {
            opts[i - 1].last = true;
        }
    }
    OptPage { title: title.into(), path: path.into(), depth, strong, opts: ModelRc::new(VecModel::from(opts)) }
}

pub const PROTOCOLS: [&str; 9] = ["SSH", "SFTP", "SCP", "FTP", "Telnet", "Rlogin", "Serial", "Remote desktop", "Local shell"];
pub const ENCODINGS: [&str; 12] = [
    "UTF-8", "System default", "ISO 8859-1", "ISO 8859-9", "ISO 8859-15", "Windows-1252", "Windows-1254", "KOI8-R",
    "GB18030", "Big5", "Shift JIS", "EUC-KR",
];
const CIPHERS_ALL: [&str; 8] = ["chacha20-poly1305", "aes256-gcm", "aes128-gcm", "aes256-ctr", "aes192-ctr", "aes128-ctr", "aes256-cbc", "3des-cbc"];
const MACS: [&str; 5] = ["hmac-sha2-256-etm", "hmac-sha2-512-etm", "hmac-sha2-256", "hmac-sha2-512", "hmac-sha1"];
const EXCHANGES: [&str; 7] = [
    "mlkem768x25519-sha256", "sntrup761x25519-sha512", "curve25519-sha256", "ecdh-sha2-nistp256",
    "diffie-hellman-group16-sha512", "diffie-hellman-group14-sha256", "diffie-hellman-group1-sha1",
];
const HOST_KEYS: [&str; 6] = ["ssh-ed25519", "ecdsa-sha2-nistp256", "rsa-sha2-512", "rsa-sha2-256", "ssh-rsa", "ssh-dss"];
pub const METHODS: [&str; 5] = ["Public Key", "Password", "Keyboard Interactive", "GSSAPI", "PKCS#11"];

pub const ANY_KEY: &str = "<Any of my keys>";
pub const DIRECT: &str = "<None>";
/// The setting with the name of a proxy.
pub const PROXY: &str = "proxy.server";
pub const TUNNELS: &str = "tunnels.open-with-this-session";

/// Choices that depend on what the user has: keys, proxies, fonts, colour schemes.
#[derive(Default)]
pub struct Lists {
    pub keys: Vec<String>,
    pub proxies: Vec<String>,
    pub ports: Vec<String>,
    pub profiles: Vec<String>,
    pub highlights: Vec<String>,
    pub commands: Vec<String>,
    pub fonts: Vec<String>,
    pub schemes: Vec<String>,
}

/// A menu with one fixed entry and the user's own ones.
pub fn own(key: &str, label: &str, first: &str, rest: &[String]) -> Opt {
    let all: Vec<&str> = std::iter::once(first).chain(rest.iter().map(String::as_str)).collect();
    menu(key, label, &all)
}

/// Chooses this entry, and adds it if it is not there.
pub fn choose(o: &mut Opt, name: &str) {
    if let Some(i) = o.choices.iter().position(|c| c == name) {
        o.value = i as i32;
    } else if !name.is_empty() {
        let mut all: Vec<SharedString> = o.choices.iter().collect();
        all.push(name.into());
        o.value = all.len() as i32 - 1;
        o.choices = ModelRc::new(VecModel::from(all));
    }
}

/// The ticked lines, in their order.
pub fn ticks_of(o: &Opt) -> Vec<String> { o.choices.iter().enumerate().filter(|(i, _)| o.value >> (*i).min(30) & 1 == 1).map(|(_, c)| c.to_string()).collect() }

/// Ticks these lines and moves them to the front.
pub fn set_ticks(o: &mut Opt, on: &[String]) {
    let rest = o.choices.iter().filter(|c| !on.iter().any(|n| n == c.as_str()));
    let all: Vec<SharedString> = on.iter().map(SharedString::from).chain(rest).collect();
    o.value = (1 << on.len().min(30)) - 1;
    o.choices = ModelRc::new(VecModel::from(all));
}

/// One setting without its place on screen: its kind and its default.
#[derive(Debug, Clone, PartialEq)]
pub struct Def {
    kind: i32,
    on: bool,
    text: String,
    value: i32,
    choices: Vec<String>,
}

impl From<&Opt> for Def {
    fn from(o: &Opt) -> Def {
        Def { kind: o.kind, on: o.on, text: o.text.to_string(), value: o.value, choices: o.choices.iter().map(|c| c.to_string()).collect() }
    }
}

impl Def {
    /// How this setting is written to a file. Lists keep names without a tick as "!name".
    pub fn value(&self) -> toml::Value {
        match self.kind {
            CHECK => self.on.into(),
            MENU | RADIO | CHOICE => self.choices.get(self.value as usize).cloned().unwrap_or_default().into(),
            TICKS | ORDER | CIPHERS | LINES => {
                let tick = |(i, c): (usize, &String)| if self.value >> i.min(30) & 1 == 1 { c.clone() } else { format!("!{c}") };
                self.choices.iter().enumerate().map(tick).collect::<Vec<_>>().into()
            }
            _ => self.text.clone().into(),
        }
    }
}

pub fn is_choice(kind: i32) -> bool { matches!(kind, MENU | RADIO | CHOICE) }
pub fn is_list(kind: i32) -> bool { matches!(kind, TICKS | ORDER | CIPHERS | LINES) }
pub fn is_text(kind: i32) -> bool { matches!(kind, TEXT | NUMBER | AREA) }

pub fn definitions(pages: &[OptPage]) -> std::collections::HashMap<String, Def> {
    pages.iter().flat_map(|p| p.opts.iter().collect::<Vec<_>>()).filter(holds).map(|o| (o.key.to_string(), Def::from(&o))).collect()
}

/// Whether this row is a setting, and not a heading, a text or a button.
pub fn holds(o: &Opt) -> bool { !matches!(o.kind, GROUP | BUTTONS | PREVIEW | WORDS) }

/// Where a setting is on the pages.
pub fn find(pages: &[OptPage], key: &str) -> Option<(ModelRc<Opt>, usize)> {
    pages.iter().find_map(|p| Some((p.opts.clone(), p.opts.iter().position(|o| o.key == key)?)))
}

/// The text of a field, or the chosen entry of a menu.
pub fn value(pages: &[OptPage], key: &str) -> SharedString {
    let opt = find(pages, key).and_then(|(opts, i)| opts.row_data(i)).unwrap_or_default();
    if is_choice(opt.kind) { opt.choices.row_data(opt.value as usize).unwrap_or_default() } else { opt.text }
}

/// Changes one setting on the pages.
pub fn edit(pages: &[OptPage], key: &str, change: impl FnOnce(&mut Opt)) {
    if let Some((opts, i)) = find(pages, key) {
        let mut o = opts.row_data(i).unwrap();
        change(&mut o);
        settle(&mut o);
        opts.set_row_data(i, o);
    }
}

/// Fills in what a row shows besides its value.
pub fn settle(o: &mut Opt) {
    if o.kind == LINES {
        o.rows = cells(o);
    } else if o.kind == CIPHERS {
        let names: Vec<SharedString> = o.choices.iter().collect();
        let ticked: Vec<usize> = (0..names.len()).filter(|i| o.value >> i & 1 == 1).collect();
        // A single name is shown as such, and any longer list by its own title.
        o.tall = if let [one] = ticked[..] { one as i32 + 1 } else { 0 };
        o.columns = ModelRc::new(VecModel::from(std::iter::once(o.unit.clone()).chain(names).collect::<Vec<_>>()));
    }
}

/// What a table shows for the lines it holds.
pub fn cells(o: &Opt) -> ModelRc<ToolRow> {
    let rows = o.choices.iter().map(|line| {
        let cells: Vec<SharedString> = match (o.key.as_str(), line.parse::<crate::tunnel::Rule>()) {
            (TUNNELS, Ok(rule)) => rule.cells().iter().map(Into::into).collect(),
            _ => line.split('\t').map(Into::into).collect(),
        };
        ToolRow { cells: ModelRc::new(VecModel::from(cells)) }
    });
    ModelRc::new(VecModel::from(rows.collect::<Vec<_>>()))
}

/// Dims every setting that does nothing yet.
pub fn mark(pages: Vec<OptPage>, working: &[&str]) -> Vec<OptPage> {
    for page in &pages {
        for i in 0..page.opts.row_count() {
            let mut o = page.opts.row_data(i).unwrap();
            o.later = !(matches!(o.kind, GROUP | WORDS | PREVIEW) || working.contains(&o.key.as_str()));
            page.opts.set_row_data(i, o);
        }
    }
    pages
}

/// The pages of one session for Zshell, with everything at its default.
pub fn session(lists: &Lists) -> Vec<OptPage> {
    vec![
        page(0, "Connection", "Connection", true, vec![
            group("General"),
            text("connection.name", "Name:", ""),
            menu("connection.protocol", "Protocol:", &PROTOCOLS),
            text("connection.host", "Host:", ""),
            number("connection.port", "Port Number:", "22", ""),
            opt(AREA, "connection.description", "Description:"),
            group("Reconnect"),
            check("connection.reconnect-automatically", "Connect again by itself when the connection is lost", false),
            number("connection.wait-between-tries", "Interval:", "30", "sec").needs(1),
            number("connection.give-up-after", "Limit:", "0", "min").beside().needs(2),
        ]),
        page(1, "Authentication", "Connection > Authentication", true, vec![
            words("How to sign in to the server. Whatever is left empty is asked for while connecting."),
            own("sign-in.sign-in-profile", "Profile:", DIRECT, &lists.profiles).button("Browse..."),
            text("sign-in.user-name", "User Name:", ""),
            secret("sign-in.password", "Password:"),
            Opt { tall: 5, actions: list(&["Move Up", "Move Down"]), ..order("sign-in.methods", "Method:", &METHODS, 7) },
            group("Public Key"),
            own("sign-in.key", "User Key:", ANY_KEY, &lists.keys).button("Browse..."),
            text("sign-in.key-file", "Other key file:", "").button("..."),
            secret("sign-in.key-password", "Passphrase:"),
            text("sign-in.certificate", "Certificate:", "").button("..."),
            group("PKCS#11 and GSSAPI"),
            text("sign-in.pkcs-11-module", "Library:", os::CARD_LIBRARY).button("..."),
            secret("sign-in.pin", "PIN:"),
            check("sign-in.pass-my-ticket-on-to-the-server", "Pass my Kerberos ticket on to the server", false),
            group("Saved passwords"),
            buttons("forget", "", &["Forget"]).at(0),
        ]),
        page(2, "Login Prompts", "Connection > Authentication > Login Prompts", false, vec![
            group("TELNET"),
            text("login-prompts.user-prompt", "User name prompt:", "ogin:"),
            text("login-prompts.password-prompt", "Password prompt:", "assword:"),
            group("RLOGIN"),
            text("login-prompts.rlogin-password-prompt", "Password prompt:", "assword:"),
        ]),
        page(1, "Login Scripts", "Connection > Login Scripts", false, vec![
            check("login-steps.answer-prompts-automatically", "Wait for texts and answer them, after signing in", false),
            lines("login-steps.steps", "", &["Expect", "Send"], &["Add...", "Edit...", "Remove", "Move Up", "Move Down"], 9),
            check("login-steps.run-a-script-after-sign-in", "Start a script after signing in", false),
            text("login-steps.script-file", "File:", "").button("...").needs(1),
            text("login-steps.script-arguments", "Parameter:", "").needs(2),
        ]),
        page(1, "SSH", "Connection > SSH", false, vec![
            group("Remote Command"),
            words("Runs this command on the server instead of a shell."),
            text("ssh.run-this-command", "", ""),
            group("Protocol Version"),
            menu("ssh.protocol-version", "", &["SSH2 only"]),
            group("SSH Agent"),
            check("ssh.use-the-key-agent", "Use the SSH key agent of the desktop", true),
            check("ssh.let-the-server-use-my-key-agent", "Allow agent forwarding", false),
            group("Others"),
            check("ssh.compress-traffic-zlib", "Use ZLIB compression", false),
            check("ssh.open-no-terminal", "Open no terminal, only tunnels", false),
            check("ssh.trust-new-host-keys-without-asking", "Accept and save the host key at the first connection", false),
            check("ssh.read-ssh-config-for-this-host", "Fill in what is missing from ~/.ssh/config", true),
            choice("ssh.files-over", "Files go over:", &["SFTP", "SCP", "Auto"]).at(2),
        ]),
        page(2, "Security", "Connection > SSH > Security", false, vec![
            group("Algorithm"),
            words("The first entry that the server knows too is used. Take one, or edit the list."),
            ciphers("encryption.ciphers", "Encryption:", "<Cipher List>", &CIPHERS_ALL, 63),
            ciphers("encryption.integrity-checks-mac", "MAC:", "<MAC List>", &MACS, 15),
            ciphers("encryption.key-exchange", "Key exchange:", "<Key Exchange List>", &EXCHANGES, 63),
            ciphers("encryption.host-key-types", "Host key:", "<Host Key List>", &HOST_KEYS, 15),
            check("encryption.require-strict-key-exchange", "Refuse servers without strict key exchange", false),
        ]),
        page(2, "Tunneling", "Connection > SSH > Tunneling", true, vec![
            group("TCP/IP Forwarding"),
            words("Ticked rules open together with the connection."),
            lines(TUNNELS, "", &["Type", "Listening", "Destination"], &["Add...", "Edit...", "Remove"], 9),
            group("X11 Forwarding"),
            check("tunnels.show-remote-windows-on-this-desktop", "Forward X11 connections to:", false),
            radio("tunnels.display", "", &["This desktop", "X display:"]).needs(1),
            text("tunnels.other-display", "", "localhost:0.0").needs(2),
        ]),
        page(2, "SFTP", "Connection > SSH > SFTP", false, vec![
            group("Startup Folder"),
            text("sftp.start-here", "Local folder:", "").button("..."),
            text("sftp.start-there", "Remote folder:", ""),
            group("SFTP Server"),
            check("sftp.use-another-sftp-program-on-the-server", "Use another SFTP program on the server", false),
            text("sftp.program-path", "Command:", "").needs(1),
        ]),
        page(1, "TELNET", "Connection > TELNET", false, vec![
            group("X Display"),
            check("telnet.send-my-x-display", "Send the XDISPLOC option:", false),
            text("telnet.display", "", "$PCADDR:0.0").needs(1),
            group("Option Negotiation"),
            radio("telnet.who-starts-negotiation", "", &["Passive: the server begins", "Active: this side begins"]),
            check("telnet.character-mode", "Force one character at a time", false),
        ]),
        page(1, "RLOGIN", "Connection > RLOGIN", false, vec![group("Terminal Speed"), text("rlogin.terminal-speed", "Speed:", "38400")]),
        page(1, "SERIAL", "Connection > SERIAL", false, vec![
            group("General"),
            check("serial.ask", "Choose the port when connecting", false),
            own("serial.port", "Port:", os::SERIAL_PORT, &lists.ports),
            menu("serial.speed", "Baud Rate:", &["9600", "19200", "38400", "57600", "115200", "230400", "460800", "921600"]).at(4),
            menu("serial.data-bits", "Data Bits:", &["5", "6", "7", "8"]).at(3),
            menu("serial.stop-bits", "Stop Bits:", &["1", "1.5", "2"]),
            menu("serial.parity", "Parity:", &["None", "Odd", "Even", "Mark", "Space"]),
            menu("serial.flow-control", "Flow Control:", &["None", "XON/XOFF", "RTS/CTS"]),
        ]),
        page(1, "RDP", "Connection > RDP", false, vec![
            group("Display"),
            menu("remote-desktop.size", "Window Size:", &["Work space", "1920 x 1080", "1600 x 900", "1280 x 800", "Full screen"]),
            menu("remote-desktop.resize", "When resized:", &["Reconnect with the new size", "Scale the picture"]),
            menu("remote-desktop.colors", "Color Quality:", &["32 bit", "24 bit", "16 bit"]),
            group("Device"),
            check("remote-desktop.keys", "Send key combinations to the remote computer", true),
            check("remote-desktop.drives", "Share my home folder with the remote computer", false),
            group("Sound"),
            menu("remote-desktop.sound", "Playback:", &["Do not play", "Play here", "Play there"]),
        ]),
        page(1, "Proxy", "Connection > Proxy", false, vec![
            group("Proxy Server"),
            words("If your network needs a proxy or a jump host to get to the server, choose it here. Browse shows the list, where you can add, change and remove them."),
            own(PROXY, "Proxy Server:", DIRECT, &lists.proxies).button("Browse..."),
        ]),
        page(1, "Keep Alive", "Connection > Keep Alive", false, vec![
            group("Keep Alive"),
            check("keep-alive.send-a-protocol-message", "Send a message while the connection is idle", true),
            number("keep-alive.every", "Interval:", "60", "sec").needs(1),
            check("keep-alive.send-text-when-nothing-happens", "Send a text while the connection is idle", false),
            number("keep-alive.after", "Interval:", "300", "sec").needs(1),
            text("keep-alive.text", "Text:", "\\n").needs(2),
            group("TCP Keep Alive"),
            check("keep-alive.use-tcp-keep-alive", "Use TCP keep alive with the timing of the system", false),
        ]),
        page(0, "Terminal", "Terminal", true, vec![
            group("Emulation"),
            menu("terminal.reports-itself-as", "Terminal Type:", &["xterm-256color", "xterm", "linux", "vt100", "vt102", "vt220", "vt320", "ansi", "scoansi"]),
            number("terminal.columns", "Columns:", "80", ""),
            number("terminal.rows", "Rows:", "24", "").beside(),
            check("terminal.keep-the-number-of-columns-fixed", "Fixed column size", false),
            check("terminal.resize-the-window-to-this-size-on-connect", "Set this size when connected", false),
            group("Scroll Buffer"),
            number("terminal.scrollback", "Buffer Size:", "10240", "lines"),
            check("terminal.keep-cleared-screens-in-the-scrollback", "Push an erased screen into the scroll buffer", true),
            group("Translation"),
            menu("terminal.text-encoding", "Encoding:", &ENCODINGS),
            check("terminal.draw-ambiguous-characters-double-width", "Ambiguous characters are two columns wide", false),
            group("New Line"),
            choice("terminal.enter-sends", "Send:", &["CR", "LF", "CR+LF"]),
            choice("terminal.new-line-is", "Receive:", &["LF", "CR+LF", "Auto"]),
        ]),
        page(1, "Keyboard", "Terminal > Keyboard", true, vec![
            group("Function Keys"),
            menu("keyboard.function-keys-send", "Function key type:", &["Default", "xterm", "linux", "vt220", "vt400", "sco"]),
            text("keyboard.key-map-file", "Key map file:", "").button("..."),
            group("DELETE Key Sequence"),
            radio("keyboard.delete-sends", "", &["VT220 delete (ESC [3~)", "ASCII 127", "Backspace (Ctrl+H)"]),
            group("BACKSPACE Key Sequence"),
            radio("keyboard.backspace-sends", "", &["VT220 delete (ESC [3~)", "ASCII 127", "Backspace (Ctrl+H)"]).at(1),
            group("Meta Key"),
            check("keyboard.left-alt-is-meta", "Use the left Alt key as Meta key", false),
            check("keyboard.right-alt-is-meta", "Use the right Alt key as Meta key", false),
            check("keyboard.ctrl-alt-works-as-altgr", "Use Ctrl+Alt as AltGr", true),
        ]),
        page(1, "VT Modes", "Terminal > VT Modes", false, vec![
            group("VT Modes"),
            check("starting-modes.wrap-long-lines", "Auto wrap mode", true),
            check("starting-modes.origin-mode", "Origin mode", false),
            check("starting-modes.swap-text-and-background-colors", "Reverse mode", false),
            check("starting-modes.enter-sends-cr-and-lf", "New line mode", false),
            check("starting-modes.insert-instead-of-overwrite", "Insert mode", false),
            check("starting-modes.show-typed-text-locally", "Echo mode (local echo)", false),
            group("Cursor Key Mode"),
            choice("starting-modes.arrow-keys", "", &["Normal", "Application"]),
            group("Numeric Keypad Mode"),
            choice("starting-modes.number-pad", "", &["Normal", "Application"]),
            check("starting-modes.number-pad-stays", "Always stay in this mode", false),
        ]),
        page(1, "Advanced", "Terminal > Advanced", false, vec![
            group("Options"),
            check("behavior.programs-get-the-mouse", "Programs may use the mouse", true),
            check("behavior.hold-shift-to-select-text-in-full-screen-programs", "Hold SHIFT to select text in such programs", true),
            check("behavior.clear-with-the-current-background-color", "Erase with the background color", true),
            check("behavior.jump-to-the-bottom-when-i-type", "Scroll to the bottom on input", true),
            check("behavior.jump-to-the-bottom-on-new-output", "Scroll to the bottom on output", false),
            check("behavior.pause-with-scroll-lock", "Pause the output with Scroll Lock", false),
            check("behavior.backspace-erases-the-character", "Destructive backspace", false),
            check("behavior.same-folder", "A duplicated session starts in the same folder", true),
            group("What programs on the server may do"),
            check("behavior.blink-text", "Blinking text", true),
            check("behavior.change-the-window-title", "Change the title", true),
            check("behavior.print-through-this-computer", "Print", false),
            check("behavior.use-the-alternate-screen", "Switch to the alternate screen", true),
            check("behavior.resize-the-window", "Change the terminal size", false),
            check("behavior.bracketed-paste", "Mark pasted text (bracketed paste)", true),
            check("behavior.set-my-clipboard-osc-52", "Write to my clipboard (OSC 52)", false),
            group("Others"),
            text("behavior.answer-to-an-identity-request-e", "Answerback:", "Zshell"),
            check("behavior.draw-lines-and-boxes-with-the-built-in-font", "Draw lines with the built-in font", true),
            check("behavior.draw-powerline-symbols-with-the-built-in-font", "Draw Powerline symbols with the built-in font", true),
        ]),
        page(0, "Appearance", "Appearance", true, vec![
            opt(PREVIEW, "preview", ""),
            own("look.color-scheme", "Color Scheme:", crate::scheme::DEFAULT, &lists.schemes).button("Edit..."),
            group("Font"),
            own("look.font", "Font:", "IBM Plex Mono", &lists.fonts),
            number("look.font-size", "Size:", "13", ""),
            own("look.font-for-other-scripts", "Asian Font:", "Same as above", &lists.fonts),
            menu("look.smoothing", "Font Quality:", &["Default", "Not smoothed", "Antialiased", "ClearType"]),
            menu("look.bold-text", "Bold Text:", &["Bold font", "Bold color", "Bold font and color"]),
            check("look.color-emoji", "Color emoji", true),
            group("Cursor"),
            text("look.color", "Cursor Color:", ""),
            text("look.text-under-it", "Text Color:", "").beside(),
            check("look.blink", "Blinking cursor", false),
            number("look.blink-every", "Speed:", "600", "msec").needs(1),
            choice("look.shape", "", &["Block", "Vertical Line", "Underline"]),
        ]),
        page(1, "Window", "Appearance > Window", false, vec![
            group("Window Margin"),
            number("tab-and-window.left", "Left:", "5", ""),
            number("tab-and-window.right", "Right:", "5", "").beside(),
            number("tab-and-window.top", "Top:", "5", ""),
            number("tab-and-window.bottom", "Bottom:", "5", "").beside(),
            group("Text Spacing"),
            number("tab-and-window.extra-line-spacing", "Line Spacing:", "0", ""),
            number("tab-and-window.extra-character-spacing", "Character Spacing:", "0", ""),
            group("Tab Color"),
            menu("tab-and-window.color", "Color:", &["Default", "Red", "Purple", "Yellow", "Green"]),
            group("Background Image"),
            text("tab-and-window.image-file", "File:", "").button("..."),
            menu("tab-and-window.placement", "Position:", &["Fill", "Fit", "Stretch", "Tile", "Center"]),
        ]),
        page(1, "Highlight", "Appearance > Highlight", false, vec![
            group("Highlight Sets"),
            words("Words of the chosen set stand out in the terminal of this session."),
            own("highlights.highlight-set", "Highlight Set:", DIRECT, &lists.highlights).button("Browse..."),
        ]),
        page(0, "Advanced", "Advanced", false, vec![
            group("Quick Command Sets"),
            own("extras.command-set-on-the-button-bar", "Set:", DIRECT, &lists.commands).button("Browse..."),
            check("extras.ctrl-f1-to-ctrl-f12-run-commands", "Keys run quick commands", true),
            group("Zftp"),
            number("extras.ftp-port", "FTP Port:", "21", ""),
            group("Send Delay"),
            number("extras.pause-after-each-character", "Each character:", "0", "msec"),
            number("extras.pause-after-each-line", "Each line:", "0", "msec"),
            check("extras.wait-for-a-prompt-before-the-next-line", "Send the next line only after this prompt:", false),
            text("extras.prompt", "Prompt:", "").needs(1),
            number("extras.wait-at-most", "Wait at most:", "10000", "msec").needs(2),
            group("TCP Options"),
            check("connection.group-small-packets-nagle", "Use Nagle's algorithm", false),
            group("Internet Protocol Version"),
            choice("connection.address-family", "", &["Auto", "IPv4", "IPv6"]),
        ]),
        page(1, "Trace", "Advanced > Trace", false, vec![
            group("Trace Options"),
            words("Printed in the terminal, to find out why a connection does not work."),
            ticks("connection-messages.print-in-the-terminal", "", &["SSH version, algorithms and sign-in", "Tunnels and X11", "Each SSH packet", "TELNET options"], 0),
        ]),
        page(1, "Bell", "Advanced > Bell", false, vec![
            group("Options"),
            radio("bell.when-the-bell-rings", "", &["None", "System sound", "Beep", "Play this file:"]),
            text("bell.sound-file", "", "").button("..."),
            check("bell.mark-the-window-if-it-is-in-the-background", "Call attention when the window is in the background", false),
            group("Ignore Bell"),
            number("bell.seconds", "Silence it when it rings twice within:", "3", "seconds"),
            number("bell.unmute-after", "Let it ring again after:", "3", "seconds"),
        ]),
        page(1, "Logging", "Advanced > Logging", true, vec![
            group("General"),
            text("logging.path", "File path:", "%n_%Y-%m-%d_%t.log").button("..."),
            check("logging.replace-a-file-with-the-same-name", "Overwrite an existing file", true),
            check("logging.start-when-connected", "Start logging when connected", false),
            check("logging.ask-for-the-file-each-time", "Ask for the file when logging starts", false),
            check("logging.with-codes", "Log terminal codes too", false),
            group("Timestamp"),
            check("logging.put-the-time-before-each-line", "Write the time in front of each line", false),
            text("logging.time-format", "Format:", "[%Y-%m-%d %h:%M:%s] ").needs(1),
            words("%n session, %Y year, %m month, %d day, %h hour, %M minute, %s second, %t time of day, %l line number"),
        ]),
        page(0, "File Transfer", "File Transfer", true, vec![
            group("Folder"),
            radio("terminal-file-transfer.save-received-files", "", &["Ask each time", "Use these folders"]),
            text("terminal-file-transfer.folder", "Download:", "~/Downloads").button("..."),
            text("terminal-file-transfer.upload-folder", "Upload from:", "").button("..."),
            group("Duplicated Files"),
            choice("terminal-file-transfer.if-the-file-exists", "", &["Rename", "Overwrite"]),
            group("Upload Protocol"),
            radio("terminal-file-transfer.files-dropped-on-the-terminal-go-by", "", &["SFTP", "ZMODEM", "YMODEM", "XMODEM", "FTP"]),
        ]),
        page(1, "X/YMODEM", "File Transfer > X/YMODEM", false, vec![
            group("Packet Size"),
            choice("xmodem.packet-size", "", &["128 bytes", "1024 bytes"]).at(1),
            group("Upload Command"),
            text("xmodem.xmodem-receive-command", "XMODEM:", "rx"),
            text("xmodem.ymodem-receive-command", "YMODEM:", "rb -E"),
        ]),
        page(1, "ZMODEM", "File Transfer > ZMODEM", false, vec![
            group("ZMODEM"),
            check("zmodem.start-zmodem-automatically", "Start by itself when the server asks for it", true),
            check("zmodem.allow-trzsz-also-inside-tmux", "The same for trzsz", true),
            text("zmodem.zmodem-receive-command", "Upload command:", "rz -E"),
        ]),
    ]
}

/// The same session in the smaller dialog of Zftp. The names are shared, so both programs see one session.
pub fn files_session(lists: &Lists) -> Vec<OptPage> {
    vec![
        page(0, "General", "", false, vec![
            group("Site"),
            text("connection.name", "Name:", ""),
            text("connection.host", "Host:", ""),
            menu("connection.protocol", "Protocol:", &PROTOCOLS).at(1).button("Setup..."),
            number("connection.port", "Port Number:", "22", ""),
            own(PROXY, "Proxy Server:", DIRECT, &lists.proxies).button("Browse..."),
            opt(AREA, "connection.description", "Description:"),
            group("Login"),
            check("ftp.sign-in-anonymously", "Anonymous login", false),
            check("ssh.use-the-key-agent", "Use the SSH key agent", true),
            text("sign-in.user-name", "User Name:", ""),
            secret("sign-in.password", "Password:"),
            Opt { tall: 5, actions: list(&["Move Up", "Move Down"]), ..order("sign-in.methods", "Method:", &METHODS, 7) },
            own("sign-in.key", "User Key:", ANY_KEY, &lists.keys).button("Browse..."),
        ]),
        page(0, "Options", "", false, vec![
            group("Connection"),
            menu("ftp.server-system", "Host Type:", &["Auto Detect", "Unix", "Windows", "Other"]),
            menu("files.encoding", "Encoding:", &ENCODINGS),
            check("keep-alive.send-a-protocol-message", "Send keep alive messages", true),
            number("keep-alive.every", "Interval:", "60", "sec").needs(1),
            check("files.reload", "Refresh the remote folder regularly", false),
            number("files.reload-every", "Interval:", "5", "min").needs(1),
            group("Transfer"),
            menu("ftp.encryption", "FTP Encryption:", &["TLS if the server has it", "TLS only", "None"]),
            check("ftp.passive", "Use passive mode", true),
            menu("files.mode", "Transfer Type:", &["Binary", "ASCII", "Auto"]),
            number("files.at-once", "Multiple Transfer:", "2", ""),
            check("files.one-connection", "Use the main connection only", false),
            group("Startup Folders"),
            text("sftp.start-here", "Local Folder:", "").button("..."),
            text("sftp.start-there", "Remote Folder:", ""),
        ]),
        page(0, "Advanced", "", false, vec![
            group("File Filtering"),
            words("Files with these names are left out of the list of the server. * and ? stand for any text."),
            Opt { tall: 8, ..opt(AREA, "files.hide", "") },
        ]),
    ]
}

/// The options of Zshell, one page for each tab.
pub fn preferences() -> Vec<OptPage> {
    vec![
        page(0, "General", "", false, vec![
            group("Session"),
            text("general.session-folder", "Session Folder:", os::SESSIONS).button("..."),
            lines("general.open-at-start", "Startup Sessions:", &["Session"], &["Add...", "Remove", "Move Up", "Move Down"], 6),
            group("Start Option"),
            radio("general.when-starting", "", &["Open a new tab", "Open the startup sessions", "Open the tabs from last time"]),
            check("general.show-sessions-at-start", "Show the Sessions window at startup", true),
            group("Others"),
            menu("general.protocol-when-none-is-typed", "Address bar protocol:", &["SSH", "Telnet", "Rlogin", "SFTP", "FTP"]),
        ]),
        page(0, "Terminal", "", false, vec![
            group("Mouse"),
            menu("keyboard-and-mouse.middle-button", "Middle button:", &["Paste the clipboard", "Paste the selection", "Open the menu", "Session properties", "Nothing"]).at(1),
            menu("keyboard-and-mouse.right-button", "Right button:", &["Open the menu", "Paste the clipboard", "Session properties", "Nothing"]),
            check("keyboard-and-mouse.links", "Open web addresses with Ctrl and click", true),
            group("Selection"),
            text("keyboard-and-mouse.characters-that-end-a-word", "Delimiters:", " ()[]{}\"',;|").button("Reset"),
            check("keyboard-and-mouse.copy-as-soon-as-text-is-selected", "Copy selected text to the clipboard by itself", false),
            check("keyboard-and-mouse.leave-out-spaces-at-line-ends", "Leave out white space at line ends", true),
            check("keyboard-and-mouse.ctrl-c-copies-and-ctrl-v-pastes", "Use Ctrl+C and Ctrl+V for copy and paste, Ctrl+C only with a selection", false),
            group("Pasting several lines"),
            menu("keyboard-and-mouse.several-lines-at-once", "", &["Ask first", "Paste as is", "Join into one line"]),
            group("Local Shell"),
            menu("local-shell.shell", "Shell:", os::SHELLS),
            text("local-shell.start-in", "Start in:", "~").button("..."),
        ]),
        page(0, "Log", "", false, vec![
            group("Session Log"),
            text("logs.folder", "Log Folder:", os::LOGS).button("..."),
            buttons("open-logs", "", &["Open Log Folder"]),
            group("Connection Log"),
            check("logs.keep-a-list-of-connections", "Write down every connection in this file:", false),
            text("logs.file", "", os::CONNECTION_LOG).button("...").needs(1),
        ]),
        page(0, "View", "", false, vec![
            group("Theme"),
            menu("look.window", "Window:", &["Light", "Gray", "Dark", "Dark 2", "Dark 3"]),
            group("Transparency"),
            check("look.make-the-window-see-through", "Make the window transparent", false),
            number("look.opacity", "Opacity:", "85", "%").needs(1),
            group("Tab Option"),
            check("look.numbers", "Show numbers", true),
            check("look.status-dot", "Show the status icon", true),
            check("look.terminal-title", "Show the title of the terminal", false),
            menu("look.tab-width", "Max Tab Width:", &["Small", "Medium", "Large"]).at(1),
        ]),
        page(0, "Security", "", false, vec![
            group("Passwords"),
            words("Passwords are kept in the keyring of your desktop. A master password locks them once more: see Tools, Master Password."),
            group("Lock Screen"),
            check("safety.lock-by-itself", "Lock the window after this time without input:", false),
            number("safety.after", "Time:", "15", "min").needs(1),
            words("This needs a master password, which opens the window again."),
            group("History"),
            words("The lists of the address bar, the compose bar and the find bar."),
            check("safety.clear-on-exit", "Clear all histories on exit", false),
            buttons("clear", "", &["Clear Now"]),
        ]),
        updates(),
        page(0, "Advanced", "", false, vec![
            group("Terminal"),
            check("look.24-bit-color", "Use true color", true),
            check("advanced.zoom", "Change the text size with Ctrl and the mouse wheel", true),
            group("Tabs and windows"),
            check("tabs-and-windows.ask-before-closing-a-connected-tab", "Ask before closing a connected tab", true),
            check("tabs-and-windows.ask-before-quitting-with-open-connections", "Ask before leaving with open connections", true),
            check("tabs-and-windows.quit-when-the-last-tab-closes", "Leave when the last tab closes", false),
            menu("tabs-and-windows.when-a-connection-ends", "When a session ends:", &["Keep the output", "Go to the local shell", "Close the tab"]),
            menu("general.new-tab-shows", "A new tab shows:", &["Quick Start", "Local shell"]),
            group("Other programs"),
            text("advanced.text-editor-for-copied-output", "Text Editor:", os::EDITOR),
            text("advanced.web-search-address", "Web Search:", "https://duckduckgo.com/?q=%s"),
        ]),
    ]
}

/// Both programs are one file, so they share this page.
fn updates() -> OptPage {
    page(0, "Update", "", false, vec![
        group("Live Update"),
        words(&format!("This is version {} of Zshell and Zftp.", crate::update::NOW)),
        check("update.at-start", "Look for a new version at each start, and tell me about it", true),
        buttons("check-update", "", &["Check Now"]),
        group("How it works"),
        words("New versions come from the releases page of Zshell on GitHub. Nothing about you or your sessions is sent there, and nothing is downloaded or changed before you say so."),
    ])
}

/// The options of Zftp.
pub fn files_preferences() -> Vec<OptPage> {
    let mut pages = files_pages();
    let last = pages.len() - 1;
    pages.insert(last, updates());
    pages
}

fn files_pages() -> Vec<OptPage> {
    vec![
        page(0, "General", "", false, vec![
            group("Options"),
            check("files.remove-finished", "Remove finished transfers from the list", true),
            check("files.natural-order", "Sort numbers by their value (2 before 10)", true),
            check("files.show-hidden-files", "Show hidden files", false),
            check("files.home", "Begin in the home folder of the server", true),
            check("files.ask-before-leaving", "Ask before leaving with open connections", true),
            check("files.ask-before-deleting", "Ask before deleting", true),
            group("Mouse"),
            menu("files.double-click-here", "Double-click, local:", &["Transfer", "Open", "Edit", "Properties", "Nothing"]),
            menu("files.double-click-there", "Double-click, remote:", &["Transfer", "Open", "Edit", "Properties", "Nothing"]),
        ]),
        page(0, "On Startup", "", false, vec![
            group("Options"),
            check("files.show-sessions-at-start", "Show the Sessions window at startup", true),
            group("Default Local Folder"),
            text("files.start-in", "Folder:", "~").button("..."),
        ]),
        page(0, "Transfer", "", false, vec![
            group("When a file already exists"),
            menu("files.when-it-exists-down", "Download:", &["Ask", "Overwrite", "Overwrite if newer", "Resume", "Rename", "Skip"]),
            menu("files.when-it-exists-up", "Upload:", &["Ask", "Overwrite", "Overwrite if newer", "Resume", "Rename", "Skip"]),
            group("Transfer Options"),
            check("files.keep-times", "Keep the time of the original", true),
            check("files.keep-access", "Keep the permissions of the original", false),
            number("files.tries", "Try again:", "3", "times"),
        ]),
        page(0, "Log", "", false, vec![
            group("Log Window"),
            number("files.log-lines", "Max lines:", "500", ""),
            group("Log Files"),
            check("files.save-log", "Save log messages to files", false),
            text("files.log-folder", "Folder:", os::FILE_LOGS).button("...").needs(1),
        ]),
        page(0, "Security", "", false, vec![
            group("Passwords"),
            words("Passwords are kept in the keyring of your desktop. A master password locks them once more: see Tools, Master Password."),
        ]),
        page(0, "Advanced", "", false, vec![
            group("Text Editor"),
            words("Files opened for editing are sent back to the server each time they are saved."),
            text("files.editor", "Editor:", os::EDITOR),
        ]),
    ]
}

/// All preferences of both programs. They share one file.
pub fn all_preferences() -> Vec<OptPage> {
    preferences().into_iter().chain(files_pages()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(pages: Vec<OptPage>) -> Vec<Opt> {
        pages.iter().flat_map(|p| p.opts.iter().collect::<Vec<_>>()).collect()
    }

    #[test]
    fn choices_are_in_range() {
        let lists = Lists { schemes: vec!["one".into()], ..Default::default() };
        for o in all([session(&lists), files_session(&lists), all_preferences()].concat()) {
            let n = o.choices.row_count() as i32;
            if is_choice(o.kind) {
                assert!(o.value < n, "{}", o.key);
            } else if is_list(o.kind) {
                assert!(o.value < 1 << n, "{}", o.key);
            }
            assert_eq!(holds(&o), o.key.contains('.'), "{} {}", o.key, o.label);
        }
    }

    #[test]
    fn names_are_used_once() {
        for pages in [session(&Lists::default()), files_session(&Lists::default()), all_preferences()] {
            let mut seen = std::collections::HashSet::new();
            for o in all(pages).into_iter().filter(holds) {
                assert!(seen.insert(o.key.clone()), "{} is there twice", o.key);
            }
        }
    }

    #[test]
    fn frames_are_closed() {
        for page in [session(&Lists::default()), all_preferences()].concat() {
            let opts: Vec<Opt> = page.opts.iter().collect();
            if opts.iter().any(|o| o.kind == GROUP) {
                assert!(opts.last().unwrap().last, "{}", page.title);
            }
        }
    }
}

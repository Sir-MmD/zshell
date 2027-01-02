//! Turns the settings of a session into what the connection and the terminal need.

use crate::config::{self, Config};
use crate::options::{ANY_KEY, DIRECT};
use crate::guard::{LineEnd, Rules};
use crate::paint::{BUILT_IN_FONT, Drawing, FontSpec, Smooth};
use crate::screen::{Functions, Options, Scheme};
use crate::watch::Wanted;
use crate::ssh::{Family, Method};
use crate::options::PROXY;
use crate::store::{self, ProxyEntry, Session, Store, Values};
use crate::net::Kind;
use crate::screen::Light;
use crate::x11::Display;
use crate::{desktop, ftp, line, net, os, pty, ssh};
use std::sync::Arc;
use alacritty_terminal::vte::ansi::CursorShape;
use std::path::PathBuf;
use std::time::Duration;

/// Settings of a session that do something. All others are shown dimmed.
pub const SESSION: &[&str] = &[
    "connection.name", "connection.protocol", "connection.host", "connection.port", "connection.description",
    "connection.address-family", "connection.reconnect-automatically", "connection.wait-between-tries",
    "connection.give-up-after", "connection.group-small-packets-nagle",
    "sign-in.user-name", "sign-in.methods", "sign-in.password", "sign-in.key", "sign-in.key-file",
    "sign-in.key-password", "sign-in.certificate", "sign-in.sign-in-profile", "sign-in.pkcs-11-module", "sign-in.pin",
    "sign-in.pass-my-ticket-on-to-the-server", "forget",
    "ssh.run-this-command", "ssh.use-the-key-agent", "ssh.let-the-server-use-my-key-agent", "ssh.compress-traffic-zlib",
    "ssh.files-over", "ssh.open-no-terminal", "ssh.trust-new-host-keys-without-asking", "ssh.read-ssh-config-for-this-host",
    "encryption.ciphers", "encryption.integrity-checks-mac", "encryption.key-exchange", "encryption.host-key-types",
    "encryption.require-strict-key-exchange",
    "telnet.send-my-x-display", "telnet.display", "telnet.who-starts-negotiation", "telnet.character-mode", "rlogin.terminal-speed",
    "login-prompts.user-prompt", "login-prompts.password-prompt", "login-prompts.rlogin-password-prompt",
    "serial.ask", "serial.port", "serial.speed", "serial.data-bits", "serial.stop-bits", "serial.parity", "serial.flow-control",
    "remote-desktop.size", "remote-desktop.resize", "remote-desktop.colors", "remote-desktop.keys", "remote-desktop.drives", "remote-desktop.sound",
    "tunnels.open-with-this-session", "tunnels.show-remote-windows-on-this-desktop", "tunnels.display", "tunnels.other-display", "proxy.server",
    "sftp.start-here", "sftp.start-there", "sftp.use-another-sftp-program-on-the-server", "sftp.program-path",
    "keep-alive.send-a-protocol-message", "keep-alive.every", "keep-alive.send-text-when-nothing-happens",
    "keep-alive.text", "keep-alive.after", "keep-alive.use-tcp-keep-alive",
    "terminal.reports-itself-as", "terminal.scrollback", "terminal.columns", "terminal.rows", "terminal.keep-the-number-of-columns-fixed",
    "terminal.resize-the-window-to-this-size-on-connect", "terminal.keep-cleared-screens-in-the-scrollback", "terminal.text-encoding",
    "terminal.draw-ambiguous-characters-double-width", "terminal.enter-sends", "terminal.new-line-is",
    "keyboard.function-keys-send", "keyboard.key-map-file", "keyboard.right-alt-is-meta", "keyboard.ctrl-alt-works-as-altgr",
    "starting-modes.wrap-long-lines", "starting-modes.origin-mode", "starting-modes.swap-text-and-background-colors",
    "starting-modes.enter-sends-cr-and-lf", "starting-modes.insert-instead-of-overwrite", "starting-modes.show-typed-text-locally",
    "starting-modes.arrow-keys", "starting-modes.number-pad", "starting-modes.number-pad-stays",
    "behavior.programs-get-the-mouse", "behavior.hold-shift-to-select-text-in-full-screen-programs",
    "behavior.clear-with-the-current-background-color", "behavior.pause-with-scroll-lock", "behavior.backspace-erases-the-character",
    "behavior.same-folder", "behavior.blink-text", "behavior.print-through-this-computer", "behavior.use-the-alternate-screen",
    "behavior.resize-the-window", "behavior.bracketed-paste", "behavior.answer-to-an-identity-request-e",
    "behavior.draw-lines-and-boxes-with-the-built-in-font", "behavior.draw-powerline-symbols-with-the-built-in-font",
    "look.font-for-other-scripts", "look.smoothing", "look.color-emoji", "look.blink", "look.blink-every",
    "tab-and-window.left", "tab-and-window.right", "tab-and-window.top", "tab-and-window.bottom", "tab-and-window.image-file",
    "tab-and-window.placement", "bell.mark-the-window-if-it-is-in-the-background",
    "keyboard.delete-sends", "keyboard.backspace-sends", "keyboard.left-alt-is-meta",
    "behavior.jump-to-the-bottom-when-i-type", "behavior.jump-to-the-bottom-on-new-output",
    "behavior.change-the-window-title", "behavior.set-my-clipboard-osc-52",
    "look.color-scheme", "look.font", "look.font-size", "look.bold-text", "look.shape", "look.color", "look.text-under-it",
    "tab-and-window.extra-line-spacing", "tab-and-window.extra-character-spacing", "tab-and-window.color",
    "connection-messages.print-in-the-terminal",
    "bell.when-the-bell-rings", "bell.sound-file", "bell.seconds", "bell.unmute-after",
    "logging.path", "logging.replace-a-file-with-the-same-name", "logging.start-when-connected", "logging.with-codes",
    "logging.ask-for-the-file-each-time", "logging.put-the-time-before-each-line", "logging.time-format",
    "login-steps.answer-prompts-automatically", "login-steps.steps", "login-steps.run-a-script-after-sign-in", "login-steps.script-file",
    "login-steps.script-arguments", "highlights.highlight-set",
    "extras.command-set-on-the-button-bar", "extras.ctrl-f1-to-ctrl-f12-run-commands", "extras.ftp-port", "extras.pause-after-each-character",
    "extras.pause-after-each-line", "extras.wait-for-a-prompt-before-the-next-line", "extras.prompt", "extras.wait-at-most",
    "ftp.sign-in-anonymously", "ftp.encryption", "ftp.passive", "ftp.server-system", "files.one-connection", "files.encoding", "files.mode",
    "files.reload", "files.reload-every", "files.at-once", "files.hide",
    "terminal-file-transfer.folder", "terminal-file-transfer.files-dropped-on-the-terminal-go-by", "terminal-file-transfer.save-received-files", "terminal-file-transfer.upload-folder",
    "terminal-file-transfer.if-the-file-exists", "xmodem.packet-size", "xmodem.xmodem-receive-command", "xmodem.ymodem-receive-command",
    "zmodem.start-zmodem-automatically", "zmodem.allow-trzsz-also-inside-tmux", "zmodem.zmodem-receive-command",
];

/// The same for the preferences of both programs.
pub const PREFERENCES: &[&str] = &[
    "general.session-folder", "general.open-at-start", "general.when-starting", "general.show-sessions-at-start", "general.new-tab-shows",
    "general.protocol-when-none-is-typed",
    "keyboard-and-mouse.ctrl-c-copies-and-ctrl-v-pastes", "keyboard-and-mouse.middle-button", "keyboard-and-mouse.right-button",
    "keyboard-and-mouse.links", "keyboard-and-mouse.leave-out-spaces-at-line-ends",
    "keyboard-and-mouse.characters-that-end-a-word", "keyboard-and-mouse.copy-as-soon-as-text-is-selected",
    "keyboard-and-mouse.several-lines-at-once",
    "logs.folder", "open-logs", "logs.keep-a-list-of-connections", "logs.file",
    "look.window", "look.24-bit-color", "look.make-the-window-see-through", "look.opacity", "look.numbers", "look.status-dot", "look.terminal-title", "look.tab-width",
    "safety.lock-by-itself", "safety.after", "safety.clear-on-exit", "clear", "advanced.zoom",
    "tabs-and-windows.ask-before-closing-a-connected-tab", "tabs-and-windows.ask-before-quitting-with-open-connections",
    "tabs-and-windows.when-a-connection-ends", "tabs-and-windows.quit-when-the-last-tab-closes",
    "local-shell.shell", "local-shell.start-in", "update.at-start", "check-update",
    "advanced.web-search-address", "advanced.text-editor-for-copied-output",
    "files.remove-finished", "files.natural-order", "files.show-hidden-files", "files.ask-before-leaving",
    "files.ask-before-deleting", "files.double-click-here", "files.double-click-there",
    "files.show-sessions-at-start", "files.start-in", "files.home", "files.when-it-exists-down", "files.when-it-exists-up",
    "files.keep-times", "files.keep-access", "files.tries", "files.log-lines", "files.save-log", "files.log-folder", "files.editor",
];

#[derive(Debug, Clone)]
pub enum Launch {
    Ssh(Box<ssh::Plan>),
    Local(pty::Plan),
    Line(Box<line::Plan>),
    Desktop(Box<desktop::Plan>),
}

pub fn launch(store: &Store, session: &Session) -> Result<Launch, String> {
    let protocol = session.protocol();
    if matches!(protocol.as_str(), "SSH" | "Telnet" | "Rlogin") && let Some(p) = proxy(store, &session.values.session().text(PROXY))? && net::kind(&p.kind) == Kind::Passthrough {
        return Ok(Launch::Ssh(Box::new(passthrough(store, session, p)?)));
    }
    match protocol.as_str() {
        "SSH" => Ok(Launch::Ssh(Box::new(server(store, session)?))),
        "Local shell" => Ok(Launch::Local(local(store, &session.values))),
        "Telnet" | "Rlogin" | "Serial" => Ok(Launch::Line(Box::new(plain(store, session)?))),
        "Remote desktop" => Ok(Launch::Desktop(Box::new(desktop(store, session)?))),
        other => Err(format!("{other} sessions have no terminal.")),
    }
}

/// The expression for a text of the user.
pub fn pattern(text: &str, regex: bool, case: bool) -> Result<regex::Regex, String> {
    let whole = if regex { text.to_string() } else { regex::escape(text) };
    regex::RegexBuilder::new(&whole).case_insensitive(!case).build().map_err(|e| e.to_string().lines().last().unwrap_or_default().trim_start_matches("error: ").to_string())
}

/// The words that stand out in the terminal of a session.
pub fn lights(store: &Store, session: &Session) -> Arc<Vec<Light>> {
    let set = session.values.session().text("highlights.highlight-set");
    let words = store.extras.highlight.iter().find(|s| s.name == set).map(|s| s.word.clone()).unwrap_or_default();
    Arc::new(words.iter().filter(|w| !w.off).filter_map(|w| Some(Light {
        regex: pattern(&w.text, w.regex, w.case).ok()?, fg: crate::scheme::color(&w.color), bg: crate::scheme::color(&w.back),
        bold: w.bold, italic: w.italic, under: w.underline, strike: w.strike,
    })).collect())
}

/// The pauses between typed characters and lines.
pub fn pace(session: &Session) -> crate::app::Pace {
    let v = session.values.session();
    let time = |key: &str| Duration::from_secs_f64(v.number(key).clamp(0.0, 600_000.0) / 1000.0);
    let prompt = v.on("extras.wait-for-a-prompt-before-the-next-line").then(|| v.text("extras.prompt")).filter(|p| !p.is_empty());
    crate::app::Pace { letter: time("extras.pause-after-each-character"), line: time("extras.pause-after-each-line"), prompt: prompt.map(|p| (p, time("extras.wait-at-most"))) }
}

/// The proxies and SSH servers on the way to a server.
fn way(store: &Store, session: &Session) -> Result<net::Way, String> {
    let v = session.values.session();
    let (proxy, through) = route(store, &v.text(PROXY), &config::load(), 0)?;
    Ok(net::Way {
        family: family(&v),
        tcp_keep_alive: v.on("keep-alive.use-tcp-keep-alive"),
        group_packets: v.on("connection.group-small-packets-nagle"),
        proxy, through,
    })
}

/// The entry of the proxy list with this name.
fn proxy<'a>(store: &'a Store, name: &str) -> Result<Option<&'a ProxyEntry>, String> {
    if name == DIRECT || name.is_empty() { return Ok(None) }
    store.extras.proxy.iter().find(|p| p.name == name).map(Some).ok_or_else(|| format!("The proxy {name} is not in the list any more."))
}

/// Follows an entry of the proxy list: the jump hosts, one after the other, and the proxy behind them.
fn route(store: &Store, name: &str, ssh_config: &Config, depth: usize) -> Result<(Option<net::Proxy>, Vec<ssh::Plan>), String> {
    let (mut through, mut next, mut seen) = (vec![], name, vec![]);
    while let Some(p) = proxy(store, next)? {
        if seen.contains(&&p.name) { return Err(format!("The proxy {} leads back to itself.", p.name)) }
        seen.push(&p.name);
        let kind = net::kind(&p.kind);
        match kind {
            Kind::Jump => {
                let mut hop = if p.session.is_empty() {
                    let s = quick(Some(p.user.as_str()).filter(|u| !u.is_empty()), &p.host, Some(p.port));
                    ssh::Plan { uid: p.uid.clone(), ..ssh_plan(store, &s, ssh_config, depth + 1)? }
                } else {
                    let s = store.by_uid(&p.session).ok_or_else(|| format!("The session of the jump host {} is gone.", p.name))?;
                    ssh_plan(store, s, ssh_config, depth + 1)?
                };
                hop.name = p.name.clone();
                through.append(&mut hop.through);
                through.push(hop);
                next = &p.next;
            }
            Kind::Passthrough => return Err(format!("{} is an SSH passthrough, which only carries terminals. Files and jump hosts need a proxy of another type.", p.name)),
            _ => return Ok((Some(net::Proxy { name: p.name.clone(), uid: p.uid.clone(), kind, host: p.host.clone(), port: p.port, user: p.user.clone() }), through)),
        }
    }
    Ok((None, through))
}

/// Signs in to the passthrough with everything else as the session says, and tells it where to go on to.
fn passthrough(store: &Store, session: &Session, p: &ProxyEntry) -> Result<ssh::Plan, String> {
    let (whole, uid) = signed(store, session)?;
    let v = whole.values.session();
    let (host, protocol) = (v.text("connection.host").trim().to_string(), whole.protocol());
    if host.is_empty() { return Err(format!("{} has no host. Add one in its properties.", session.name)) }
    let port = match (v.text("connection.port").trim(), protocol.as_str()) {
        ("" | "22", "Telnet") => 23,
        ("" | "22", "Rlogin") => 513,
        ("", _) => 22,
        (p, _) => p.parse::<u16>().ok().filter(|p| *p > 0).ok_or("The port has to be a number from 1 to 65535.")?,
    };
    let onward = ssh::Onward { host, port, user: v.text("sign-in.user-name").trim().into(), protocol: protocol.to_uppercase(), uid };
    let mut near = session.clone();
    for key in [PROXY, "sign-in.sign-in-profile"] { near.values.unset(key) }
    near.values.set("connection.host", p.host.as_str());
    near.values.set("connection.port", p.port.to_string());
    near.values.set("sign-in.user-name", p.user.as_str());
    Ok(ssh::Plan { name: p.name.clone(), uid: p.uid.clone(), onward: Some(onward), ..ssh_plan(store, &near, &config::load(), 0)? })
}

fn family(v: &store::Reader) -> Family { match v.text("connection.address-family").as_str() { "IPv4" => Family::V4, "IPv6" => Family::V6, _ => Family::Any } }

/// The session with the way to sign in of its profile, and the name its passwords are filed under.
fn signed(store: &Store, session: &Session) -> Result<(Session, String), String> {
    let name = session.values.session().text("sign-in.sign-in-profile");
    let mut session = session.clone();
    if name == DIRECT || name.is_empty() {
        let uid = if session.id > 0 { session.uid.clone() } else { String::new() };
        return Ok((session, uid));
    }
    let p = store.extras.profile.iter().find(|p| p.name == name).ok_or_else(|| format!("There is no authentication profile {name} any more."))?;
    // What the profile leaves open, the session decides.
    if !p.user.is_empty() { session.values.set("sign-in.user-name", p.user.as_str()) }
    if !p.key.is_empty() || !p.key_file.is_empty() {
        session.values.set("sign-in.key", if p.key.is_empty() { ANY_KEY } else { &p.key });
        session.values.set("sign-in.key-file", p.key_file.as_str());
    }
    if !p.methods.is_empty() { session.values.set_ticked("sign-in.methods", &p.methods) }
    Ok((session, p.uid.clone()))
}

/// Telnet, Rlogin and serial lines.
fn plain(store: &Store, session: &Session) -> Result<line::Plan, String> {
    let (session, uid) = signed(store, session)?;
    let session = &session;
    let (v, protocol) = (session.values.session(), session.protocol());
    let host = v.text("connection.host").trim().to_string();
    if host.is_empty() && protocol != "Serial" { return Err(format!("{} has no host. Add one in its properties.", session.name)) }
    let usual = if protocol == "Rlogin" { 513 } else { 23 };
    let port = match v.text("connection.port").trim() {
        // 22 is what a session starts with. Neither of these servers listens there.
        "" | "22" => usual,
        _ if protocol == "Serial" => 0,
        p => p.parse::<u16>().ok().filter(|p| *p > 0).ok_or("The port has to be a number from 1 to 65535.")?,
    };
    let kind = match protocol.as_str() {
        "Telnet" => line::Kind::Telnet {
            display: v.on("telnet.send-my-x-display").then(|| v.text("telnet.display")),
            active: v.text("telnet.who-starts-negotiation").starts_with("Active"),
            by_character: v.on("telnet.character-mode"),
        },
        "Rlogin" => line::Kind::Rlogin { speed: v.text("rlogin.terminal-speed") },
        _ => line::Kind::Serial {
            ask: v.on("serial.ask"),
            path: v.text("serial.port"),
            line: os::Line {
                speed: v.number("serial.speed").clamp(50.0, 12_000_000.0) as u32,
                data: v.number("serial.data-bits") as u8,
                stop: v.text("serial.stop-bits"),
                parity: v.text("serial.parity"),
                flow: v.text("serial.flow-control"),
            },
        },
    };
    let seconds = |key: &str| Duration::from_secs_f64(v.number(key).clamp(1.0, 86_400.0));
    Ok(line::Plan {
        name: session.name.clone(),
        uid,
        prompts: if protocol == "Rlogin" { (String::new(), v.text("login-prompts.rlogin-password-prompt")) } else { (v.text("login-prompts.user-prompt"), v.text("login-prompts.password-prompt")) },
        kind, host, port,
        user: v.text("sign-in.user-name").trim().into(),
        term: v.text("terminal.reports-itself-as"),
        way: way(store, session)?,
        retry: v.on("connection.reconnect-automatically").then(|| seconds("connection.wait-between-tries")),
        give_up: Some(v.number("connection.give-up-after")).filter(|m| *m > 0.0).map(|m| Duration::from_secs_f64((m * 60.0).min(1e8))),
        keep_alive: v.on("keep-alive.send-a-protocol-message").then(|| seconds("keep-alive.every")),
        idle: v.on("keep-alive.send-text-when-nothing-happens").then(|| (v.text("keep-alive.text"), seconds("keep-alive.after"))),
        steps: steps(&v),
        trace: v.ticked("connection-messages.print-in-the-terminal").iter().any(|m| m.starts_with("TELNET")),
    })
}

/// Remote Desktop.
fn desktop(store: &Store, session: &Session) -> Result<desktop::Plan, String> {
    let (session, uid) = signed(store, session)?;
    let v = session.values.session();
    let host = v.text("connection.host").trim().to_string();
    if host.is_empty() { return Err(format!("{} has no host. Add one in its properties.", session.name)) }
    let port = match v.text("connection.port").trim() {
        "" | "22" => 3389,
        p => p.parse::<u16>().ok().filter(|p| *p > 0).ok_or("The port has to be a number from 1 to 65535.")?,
    };
    let size = v.text("remote-desktop.size");
    Ok(desktop::Plan {
        name: session.name.clone(), uid, host, port,
        user: v.text("sign-in.user-name").trim().into(),
        way: way(store, &session)?,
        size: match size.as_str() {
            "Full screen" => desktop::Size::Full,
            s => s.split_once(" x ").and_then(|(w, h)| Some(desktop::Size::Of(w.parse().ok()?, h.parse().ok()?))).unwrap_or(desktop::Size::Desk),
        },
        scale: v.text("remote-desktop.resize").starts_with("Scale"),
        colors: v.text("remote-desktop.colors").split(' ').next().and_then(|n| n.parse().ok()).unwrap_or(32),
        keys: v.on("remote-desktop.keys"),
        share: v.on("remote-desktop.drives").then(store::home),
        sound: match v.text("remote-desktop.sound").as_str() { "Play here" => 0, "Play there" => 1, _ => 2 },
        again: v.on("connection.reconnect-automatically"),
    })
}

fn steps(v: &store::Reader) -> Vec<(String, String)> {
    if !v.on("login-steps.answer-prompts-automatically") { return vec![] }
    v.entries("login-steps.steps").into_iter().filter_map(|(_, s)| s.split_once('\t').map(|(a, b)| (a.to_string(), b.to_string()))).collect()
}

/// The way to the server of an SSH session, for terminals and for files.
pub fn server(store: &Store, session: &Session) -> Result<ssh::Plan, String> {
    ssh_plan(store, session, &config::load(), 0)
}

/// The way to an FTP server.
pub fn ftp(store: &Store, session: &Session) -> Result<ftp::Plan, String> {
    let (session, uid) = signed(store, session)?;
    let session = &session;
    let v = session.values.session();
    let host = v.text("connection.host").trim().to_string();
    if host.is_empty() {
        return Err(format!("{} has no host. Add one in its properties.", session.name));
    }
    // 22 is what a session starts with, and no FTP server listens there.
    let port = match v.text("connection.port").trim() {
        "" | "22" => 21,
        p => p.parse::<u16>().ok().filter(|p| *p > 0).ok_or("The port has to be a number from 1 to 65535.")?,
    };
    Ok(ftp::Plan {
        name: session.name.clone(),
        uid,
        host, port,
        user: if v.on("ftp.sign-in-anonymously") { "anonymous".into() } else { v.text("sign-in.user-name").trim().into() },
        password: None,
        tls: match v.text("ftp.encryption").as_str() { "TLS only" => ftp::Tls::Always, "None" => ftp::Tls::Never, _ => ftp::Tls::IfPossible },
        trusted: store.certificates(),
        way: way(store, session)?,
        passive: v.on("ftp.passive"),
        system: match v.text("ftp.server-system").as_str() { "Unix" => ftp::System::Unix, "Windows" => ftp::System::Windows, "Other" => ftp::System::Other, _ => ftp::System::Auto },
        alone: v.on("files.one-connection"),
    })
}

pub fn local(store: &Store, values: &Values) -> pty::Plan {
    let prefs = store.prefs.preferences();
    pty::Plan {
        shell: match prefs.text("local-shell.shell").as_str() {
            usual if usual == os::SHELLS[0] || usual == "Other" => String::new(),
            name => name.into(),
        },
        folder: Some(store::expand(&prefs.text("local-shell.start-in"))),
        term: values.session().text("terminal.reports-itself-as"),
    }
}

/// The key files OpenSSH tries by itself.
fn usual_keys() -> Vec<PathBuf> {
    ["id_ed25519", "id_ecdsa", "id_rsa"].map(|n| store::home().join(".ssh").join(n)).into_iter().filter(|p| p.exists()).collect()
}

fn ssh_plan(store: &Store, session: &Session, ssh_config: &Config, depth: usize) -> Result<ssh::Plan, String> {
    if depth > 8 {
        return Err("The jump hosts of this session lead back to itself.".into());
    }
    let (session, uid) = signed(store, session)?;
    let session = &session;
    let v = session.values.session();
    let alias = v.text("connection.host").trim().to_string();
    if alias.is_empty() {
        return Err(format!("{} has no host. Add one in its properties.", session.name));
    }
    let found = if v.on("ssh.read-ssh-config-for-this-host") { ssh_config.lookup(&alias) } else { Default::default() };
    let port = match v.text("connection.port").trim() {
        // The file only fills in what the session leaves at its default.
        "" | "22" => found.port.unwrap_or(22),
        p => p.parse::<u16>().ok().filter(|p| *p > 0).ok_or("The port has to be a number from 1 to 65535.")?,
    };
    let user = Some(v.text("sign-in.user-name").trim().to_string()).filter(|u| !u.is_empty()).or(found.user).unwrap_or_default();

    let (file, chosen) = (v.text("sign-in.key-file").trim().to_string(), v.text("sign-in.key"));
    let (keys, only) = if !file.is_empty() {
        (vec![store::expand(&file)], true)
    } else if chosen != ANY_KEY {
        (vec![store::home().join(".ssh").join(chosen)], true)
    } else if !found.keys.is_empty() {
        (found.keys, found.only_these_keys)
    } else {
        (usual_keys(), false)
    };
    let agent = v.on("ssh.use-the-key-agent").then_some(Method::Agent);
    let methods = v.ticked("sign-in.methods").into_iter().filter_map(|m| match m.as_str() {
        "Public Key" => Some(Method::Key),
        "Password" => Some(Method::Password),
        "Keyboard Interactive" => Some(Method::Interactive),
        "GSSAPI" => Some(Method::Kerberos),
        "PKCS#11" => Some(Method::Card),
        _ => None,
    });
    let methods = agent.into_iter().chain(methods);

    let (proxy, mut through) = route(store, &v.text(PROXY), ssh_config, depth)?;
    if proxy.is_none() && through.is_empty() {
        for jump in &found.jump {
            let (user, host, port) = config::address(jump).ok_or_else(|| format!("The jump host {jump} in ~/.ssh/config is not readable."))?;
            let hop = quick(user.as_deref(), &host, port);
            let mut hop = ssh_plan(store, &hop, ssh_config, depth + 1)?;
            // OpenSSH applies a jump host's own jump hosts only to the first one, which is all that is left here.
            through.append(&mut hop.through);
            through.push(hop);
        }
    }

    let seconds = |key: &str, least: f64| Duration::from_secs_f64(v.number(key).clamp(least, 86_400.0));
    let tunnels = v.entries("tunnels.open-with-this-session").into_iter().filter_map(|(on, t)| Some((t.parse().ok()?, on))).collect();
    let messages = v.ticked("connection-messages.print-in-the-terminal");
    Ok(ssh::Plan {
        name: session.name.clone(),
        uid,
        host: found.host.unwrap_or(alias),
        port,
        user,
        family: family(&v),
        proxy,
        onward: None,
        methods: methods.collect(),
        keys,
        only_these_keys: only,
        certificate: Some(v.text("sign-in.certificate")).filter(|c| !c.trim().is_empty()).map(|c| store::expand(c.trim())),
        trust_new_hosts: v.on("ssh.trust-new-host-keys-without-asking"),
        forward_agent: v.on("ssh.let-the-server-use-my-key-agent"),
        compress: v.on("ssh.compress-traffic-zlib"),
        no_shell: v.on("ssh.open-no-terminal"),
        folder: String::new(),
        command: v.text("ssh.run-this-command").trim().into(),
        term: v.text("terminal.reports-itself-as"),
        backspace: backspace(&v.text("keyboard.backspace-sends")),
        ciphers: v.ticked("encryption.ciphers"),
        macs: v.ticked("encryption.integrity-checks-mac"),
        exchanges: v.ticked("encryption.key-exchange"),
        host_keys: v.ticked("encryption.host-key-types"),
        strict: v.on("encryption.require-strict-key-exchange"),
        through,
        tunnels,
        keep_alive: v.on("keep-alive.send-a-protocol-message").then(|| seconds("keep-alive.every", 1.0)),
        tcp_keep_alive: v.on("keep-alive.use-tcp-keep-alive"),
        group_packets: v.on("connection.group-small-packets-nagle"),
        idle: v.on("keep-alive.send-text-when-nothing-happens").then(|| (v.text("keep-alive.text"), seconds("keep-alive.after", 1.0))),
        retry: v.on("connection.reconnect-automatically").then(|| seconds("connection.wait-between-tries", 1.0)),
        give_up: Some(v.number("connection.give-up-after")).filter(|m| *m > 0.0).map(|m| Duration::from_secs_f64((m * 60.0).min(1e8))),
        steps: steps(&v),
        talk: messages.iter().any(|m| m.starts_with("SSH version")),
        talk_tunnels: messages.iter().any(|m| m.starts_with("Tunnels")),
        talk_packets: messages.iter().any(|m| m.starts_with("Each SSH")),
        display: v.on("tunnels.show-remote-windows-on-this-desktop").then(|| match v.text("tunnels.display").as_str() {
            "This desktop" => os::display(),
            _ => v.text("tunnels.other-display"),
        }).and_then(|d| Display::parse(&d)),
        card: store::expand(v.text("sign-in.pkcs-11-module").trim()),
        delegate: v.on("sign-in.pass-my-ticket-on-to-the-server"),
    })
}

fn backspace(choice: &str) -> u8 {
    if choice.starts_with("Backspace") { 8 } else { 0x7f }
}

/// A session that is not saved, from the address bar.
pub fn quick(user: Option<&str>, host: &str, port: Option<u16>) -> Session {
    let mut s = Session::new(host, "");
    s.values.set("connection.host", host);
    if let Some(user) = user {
        s.values.set("sign-in.user-name", user);
    }
    if let Some(port) = port {
        s.values.set("connection.port", port.to_string());
    }
    s
}

/// A session without a server.
pub fn shell() -> Session {
    let mut s = Session::new("Local shell", "");
    s.values.set("connection.protocol", "Local shell");
    s
}

/// How a terminal looks and behaves.
#[derive(Debug, Clone, PartialEq)]
pub struct Look {
    pub options: Options,
    pub scheme: Scheme,
    pub family: String,
    /// Font size in points of the design, before the display's scale.
    pub size: f32,
    pub extra_w: f32,
    pub extra_h: f32,
    pub titles: bool,
    /// Alt with a key belongs to the terminal, also where Zshell has a shortcut for it.
    pub alt_is_meta: bool,
    pub right_alt_is_meta: bool,
    /// Ctrl and Alt together write the third character of a key.
    pub altgr: bool,
    /// Scroll Lock holds the output back.
    pub scroll_lock: bool,
    /// Shift keeps the mouse from the program in the terminal.
    pub shift_selects: bool,
    /// The number of columns never changes.
    pub fixed: Option<usize>,
    /// Columns and rows wished for when the connection opens.
    pub wished: Option<(usize, usize)>,
    pub drawing: Drawing,
    /// Half a period of blinking.
    pub blink: Duration,
    /// Left, top, right and bottom, in points.
    pub margins: [f32; 4],
    pub picture: Option<PathBuf>,
    pub placement: String,
}

impl Look {
    pub fn font(&self, scale: f32, zoom: f32) -> FontSpec {
        FontSpec {
            family: self.family.clone(),
            px: ((self.size + zoom).clamp(5.0, 96.0) * scale).max(4.0),
            extra_w: (self.extra_w * scale).round() as i32,
            extra_h: (self.extra_h * scale).round() as i32,
            drawing: self.drawing.clone(),
            clear: self.picture.as_ref().map(|_| self.scheme.bg),
        }
    }
}

pub fn look(store: &Store, values: &Values) -> Look {
    let (v, prefs) = (values.session(), store.prefs.preferences());
    let mut scheme = crate::scheme::find(&store.schemes, &v.text("look.color-scheme"));
    let color = |key: &str| u32::from_str_radix(v.text(key).trim().trim_start_matches('#'), 16).ok().filter(|c| *c <= 0xffffff);
    if v.changed("look.color") {
        scheme.cursor = color("look.color").unwrap_or(scheme.cursor);
    }
    if v.changed("look.text-under-it") {
        scheme.cursor_text = color("look.text-under-it").unwrap_or(scheme.cursor_text);
    }
    let options = Options {
        scrollback: v.number("terminal.scrollback").clamp(0.0, 1_000_000.0) as usize,
        word_ends: prefs.text("keyboard-and-mouse.characters-that-end-a-word"),
        cursor: match v.text("look.shape").as_str() { "Vertical Line" => CursorShape::Beam, "Underline" => CursorShape::Underline, _ => CursorShape::Block },
        clipboard: v.on("behavior.set-my-clipboard-osc-52"),
        backspace: backspace(&v.text("keyboard.backspace-sends")),
        delete: match v.text("keyboard.delete-sends") {
            d if d.starts_with("ASCII") => b"\x7f",
            d if d.starts_with("Backspace") => b"\x08",
            _ => b"\x1b[3~",
        },
        bold: v.text("look.bold-text") != "Bold color",
        bold_is_bright: v.text("look.bold-text") != "Bold font",
        follow_typing: v.on("behavior.jump-to-the-bottom-when-i-type"),
        follow_output: v.on("behavior.jump-to-the-bottom-on-new-output"),
        rules: Rules {
            alternate: v.on("behavior.use-the-alternate-screen"),
            mouse: v.on("behavior.programs-get-the-mouse"),
            bracketed: v.on("behavior.bracketed-paste"),
            keep_cleared: v.on("terminal.keep-cleared-screens-in-the-scrollback"),
            erase_with_color: v.on("behavior.clear-with-the-current-background-color"),
            backspace_erases: v.on("behavior.backspace-erases-the-character"),
            blink: v.on("behavior.blink-text"),
            wide: v.on("terminal.draw-ambiguous-characters-double-width"),
            line_end: match v.text("terminal.new-line-is").as_str() { "CR+LF" => LineEnd::Start, "Auto" => LineEnd::Auto, _ => LineEnd::Down },
            keypad_stays: v.on("starting-modes.number-pad-stays"),
        },
        wanted: Wanted {
            size: v.on("behavior.resize-the-window"),
            print: v.on("behavior.print-through-this-computer"),
            zmodem: v.on("zmodem.start-zmodem-automatically"),
            trzsz: v.on("zmodem.allow-trzsz-also-inside-tmux"),
        },
        blink_cursor: v.on("look.blink"),
        true_color: prefs.on("look.24-bit-color"),
        answer: String::from_utf8_lossy(&crate::keymap::codes(&v.text("behavior.answer-to-an-identity-request-e"))).into_owned(),
        encoding: encoding(&v.text("terminal.text-encoding")),
        enter: match v.text("terminal.enter-sends").as_str() { "LF" => b"\n", "CR+LF" => b"\r\n", _ => b"\r" },
        echo: v.on("starting-modes.show-typed-text-locally"),
        functions: match v.text("keyboard.function-keys-send").as_str() {
            "linux" => Functions::Linux,
            "vt220" | "vt400" => Functions::Vt220,
            "sco" => Functions::Sco,
            "Default" => match v.text("terminal.reports-itself-as").as_str() { "linux" => Functions::Linux, "scoansi" => Functions::Sco, "vt220" | "vt320" => Functions::Vt220, _ => Functions::Xterm },
            _ => Functions::Xterm,
        },
        start: starting_modes(&v),
        keys: Some(v.text("keyboard.key-map-file")).filter(|f| !f.is_empty()).and_then(|f| std::fs::read_to_string(store::expand(&f)).ok()).map(|t| crate::keymap::read(&t)).unwrap_or_default(),
    };
    let count = |key: &str, most: f64| v.number(key).clamp(1.0, most) as usize;
    let size = (count("terminal.columns", 1000.0).max(2), count("terminal.rows", 500.0));
    let margin = |side: &str| v.number(&format!("tab-and-window.{side}")).clamp(0.0, 200.0) as f32;
    Look {
        options,
        scheme,
        family: Some(v.text("look.font")).filter(|f| !f.is_empty()).unwrap_or_else(|| BUILT_IN_FONT.into()),
        size: v.number("look.font-size") as f32,
        extra_w: v.number("tab-and-window.extra-character-spacing").clamp(-5.0, 50.0) as f32,
        extra_h: v.number("tab-and-window.extra-line-spacing").clamp(-10.0, 100.0) as f32,
        titles: v.on("behavior.change-the-window-title"),
        alt_is_meta: v.on("keyboard.left-alt-is-meta"),
        right_alt_is_meta: v.on("keyboard.right-alt-is-meta"),
        altgr: v.on("keyboard.ctrl-alt-works-as-altgr"),
        scroll_lock: v.on("behavior.pause-with-scroll-lock"),
        shift_selects: v.on("behavior.hold-shift-to-select-text-in-full-screen-programs"),
        fixed: v.on("terminal.keep-the-number-of-columns-fixed").then_some(size.0),
        wished: v.on("terminal.resize-the-window-to-this-size-on-connect").then_some(size),
        drawing: Drawing {
            asian: Some(v.text("look.font-for-other-scripts")).filter(|f| !f.is_empty() && f != "Same as above"),
            smooth: match v.text("look.smoothing").as_str() { "Not smoothed" => Smooth::Not, "ClearType" => Smooth::Fine, _ => Smooth::Gray },
            emoji: v.on("look.color-emoji"),
            lines: v.on("behavior.draw-lines-and-boxes-with-the-built-in-font"),
            powerline: v.on("behavior.draw-powerline-symbols-with-the-built-in-font"),
        },
        blink: Duration::from_millis(v.number("look.blink-every").clamp(100.0, 5000.0) as u64),
        margins: ["left", "top", "right", "bottom"].map(margin),
        picture: Some(v.text("tab-and-window.image-file")).filter(|f| !f.trim().is_empty()).map(|f| store::expand(&f)),
        placement: v.text("tab-and-window.placement"),
    }
}

/// Codes for the modes a terminal starts with.
fn starting_modes(v: &store::Reader) -> String {
    let on = |key: &str| v.on(&format!("starting-modes.{key}"));
    let second = |key: &str| v.text(&format!("starting-modes.{key}")) == "Application";
    let mut codes = String::new();
    // Set the keypad in both directions so editing a running session can restore numeric input.
    for (wanted, code) in [
        (!on("wrap-long-lines"), "\x1b[?7l"), (on("origin-mode"), "\x1b[?6h"), (on("swap-text-and-background-colors"), "\x1b[?5h"),
        (on("enter-sends-cr-and-lf"), "\x1b[20h"), (on("insert-instead-of-overwrite"), "\x1b[4h"), (second("arrow-keys"), "\x1b[?1h"),
    ] {
        if wanted { codes.push_str(code) }
    }
    codes.push_str(if second("number-pad") { "\x1b=" } else { "\x1b>" });
    codes
}

/// The encoding with this name in the settings.
pub fn encoding(name: &str) -> &'static encoding_rs::Encoding {
    if name == "System default" {
        let system = ["LC_ALL", "LC_CTYPE", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|v| !v.is_empty())).unwrap_or_default();
        let part = system.split('.').nth(1).and_then(|p| p.split('@').next()).unwrap_or("utf-8");
        return encoding_rs::Encoding::for_label(part.as_bytes()).unwrap_or(encoding_rs::UTF_8);
    }
    let label = name.to_lowercase().replace("iso 8859", "iso-8859").replace("shift jis", "shift_jis");
    encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::options;
    use crate::store::tests::Temp;

    #[test]
    fn every_working_setting_exists() {
        let known = |pages: Vec<crate::OptPage>, wanted: &[&str]| for k in wanted {
            assert!(options::find(&pages, k).is_some(), "{k}");
        };
        let all = [options::session(&Default::default()), options::files_session(&Default::default())].concat();
        known(all, SESSION);
        known(options::all_preferences(), PREFERENCES);
    }

    #[test]
    fn keypad_defaults_to_fixed_numbers_but_accepts_application_mode() {
        let temp = Temp::new("keypad");
        let store = temp.store();
        let mut values = Values::default();
        let normal = look(&store, &values).options;
        assert!(normal.rules.keypad_stays && normal.start.ends_with("\x1b>"));
        values.set("starting-modes.number-pad", "Application");
        values.set("starting-modes.number-pad-stays", false);
        let app = look(&store, &values).options;
        assert!(!app.rules.keypad_stays && app.start.ends_with("\x1b="));
    }

    #[test]
    fn every_setting_is_read_without_trouble() {
        let temp = Temp::new("plan");
        let mut store = temp.store();
        let mut s = quick(Some("me"), "host.invalid", Some(2222));
        s.name = "web".into();
        s.values.set("ssh.read-ssh-config-for-this-host", false);
        store.save(s.clone()).unwrap();
        let Launch::Ssh(plan) = launch(&store, &s).unwrap() else { panic!() };
        assert_eq!((plan.host.as_str(), plan.port, plan.user.as_str()), ("host.invalid", 2222, "me"));
        assert_eq!(plan.methods, [Method::Agent, Method::Key, Method::Password, Method::Interactive]);
        assert_eq!(plan.uid, "", "nothing is filed under sessions that are not saved");
        assert_eq!(plan.keep_alive, Some(Duration::from_secs(60)));
        assert_eq!(look(&store, &s.values).scheme, crate::screen::DARK);
        assert!(matches!(launch(&store, &shell()), Ok(Launch::Local(_))));
        s.values.set("connection.protocol", "Telnet");
        let Ok(Launch::Line(plan)) = launch(&store, &s) else { panic!() };
        assert_eq!((plan.port, &plan.prompts.0[..]), (2222, "ogin:"));
        store.extras.proxy.push(store::ProxyEntry { name: "office".into(), kind: "HTTP 1.1".into(), host: "proxy".into(), port: 8080, ..Default::default() });
        s.values.set(PROXY, "office");
        let Ok(Launch::Line(plan)) = launch(&store, &s) else { panic!() };
        assert_eq!(plan.way.proxy.unwrap().kind, net::Kind::Http);
        s.values.set(PROXY, "gone");
        assert!(launch(&store, &s).is_err());
        // A passthrough is where the connection goes, and it hears about the rest.
        store.extras.proxy.push(store::ProxyEntry { name: "gate".into(), kind: "SSH Passthrough".into(), host: "gate.invalid".into(), port: 2200, user: "guard".into(), uid: "g".into(), ..Default::default() });
        s.values.set(PROXY, "gate");
        let Ok(Launch::Ssh(plan)) = launch(&store, &s) else { panic!() };
        assert_eq!(plan.name, "gate");
        assert_eq!((plan.host.as_str(), plan.port, plan.user.as_str(), plan.uid.as_str()), ("gate.invalid", 2200, "guard", "g"));
        assert_eq!(plan.onward, Some(ssh::Onward { host: "host.invalid".into(), port: 2222, user: "me".into(), protocol: "TELNET".into(), uid: String::new() }), "nothing is filed under a session that is not saved");
        assert!(server(&store, &s).is_err(), "files cannot pass");
    }

    #[test]
    fn jump_hosts_chain_and_never_loop() {
        let temp = Temp::new("jump");
        let mut store = temp.store();
        // As earlier versions wrote it: with the name of a session, even its own.
        for (name, via) in [("gate", None), ("inner", Some("gate")), ("db", Some("inner")), ("a", Some("b")), ("b", Some("a")), ("me", Some("me")), ("web", Some("Proxy: office"))] {
            let mut s = quick(Some("me"), &format!("{name}.invalid"), None);
            s.name = name.into();
            s.values.set("ssh.read-ssh-config-for-this-host", false);
            if let Some(via) = via {
                s.values.set("proxy-and-jump-hosts.connect-through", via);
            }
            store.save(s).unwrap();
        }
        store.extras.proxy.push(store::ProxyEntry { name: "office".into(), kind: "SOCKS5".into(), host: "socks.invalid".into(), port: 1080, ..Default::default() });
        store.save_extras().unwrap();
        let mut store = temp.store();
        assert_eq!(store.extras.proxy.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["office", "b", "a", "inner", "gate"], "every jump host is in the list now");
        assert_eq!(temp.store().extras, store.extras, "and once is enough");
        assert!(!store.by_name("me").unwrap().values.session().changed(PROXY));
        let Launch::Ssh(plan) = launch(&store, store.by_name("web").unwrap()).unwrap() else { panic!() };
        assert_eq!(plan.proxy.unwrap().name, "office");
        let Launch::Ssh(plan) = launch(&store, store.by_name("db").unwrap()).unwrap() else { panic!() };
        assert_eq!(plan.through.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["gate", "inner"]);
        assert!(launch(&store, store.by_name("a").unwrap()).is_err());

        // One after the other without sessions, and a proxy at the end.
        let entry = |name: &str, next: &str| store::ProxyEntry { name: name.into(), uid: format!("{name}-id"), kind: "Jump Host".into(), host: format!("{name}.host.invalid"), port: 2022, user: "u".into(), next: next.into(), ..Default::default() };
        store.extras.proxy.extend([entry("one", "two"), entry("two", "office"), entry("round", "about"), entry("about", "round")]);
        let mut s = quick(Some("me"), "far.invalid", None);
        s.values.set(PROXY, "one");
        let Launch::Ssh(plan) = launch(&store, &s).unwrap() else { panic!() };
        assert_eq!(plan.through.iter().map(|p| (p.name.as_str(), p.port, p.uid.as_str())).collect::<Vec<_>>(), [("one", 2022, "one-id"), ("two", 2022, "two-id")]);
        assert_eq!(net::describe(plan.proxy.as_ref(), &plan.through), "one, then two, then the proxy office");
        s.values.set(PROXY, "round");
        assert!(launch(&store, &s).is_err_and(|e| e.contains("back to itself")));
        s.name = "far".into();
        s.values.set(PROXY, "two");
        store.save(s).unwrap();
        store.extras.proxy.iter_mut().find(|p| p.name == "two").unwrap().name = "second".into();
        store.proxy_renamed("two", "second").unwrap();
        let store = temp.store();
        let Launch::Ssh(plan) = launch(&store, store.by_name("far").unwrap()).unwrap() else { panic!() };
        assert_eq!(plan.through[0].name, "second");
        assert_eq!(store.extras.proxy.iter().find(|p| p.name == "one").unwrap().next, "second");
    }
}

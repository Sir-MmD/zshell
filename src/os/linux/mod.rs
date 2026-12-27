//! Linux with any desktop, and most likely other systems with Wayland or X11.

pub mod altgr;
pub mod clip;
pub mod dialogs;
pub mod drops;
mod icon;
pub mod install;
pub mod keyring;
pub mod paper;
pub mod window;
pub use super::unix::{agent, bridge, files, hidden, lead, rdp, serial, shell, stop, ticket, urgent};

use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

/// The shells to choose from, besides the one of the user.
pub const SHELLS: &[&str] = &["Login shell", "bash", "zsh", "fish"];
pub const EDITOR: &str = "kate";
pub const CARD_LIBRARY: &str = "/usr/lib/opensc-pkcs11.so";
pub const SERIAL_PORT: &str = "/dev/ttyUSB0";
pub const SESSIONS: &str = "~/.config/zshell/sessions";
pub const LOGS: &str = "~/zshell/logs";
pub const CONNECTION_LOG: &str = "~/.local/state/zshell/connections.log";
pub const FILE_LOGS: &str = "~/.local/state/zshell/files";
pub const KNOWN_HOSTS: &str = "/etc/ssh/ssh_known_hosts";
/// What a script may be run with, the best one first.
pub const PYTHON: &[&[&str]] = &[&["python3"]];
pub const KERBEROS: &[&str] = &["libgssapi_krb5.so.2", "libgssapi.so.3"];
/// More places for programs than the ones in PATH.
pub const PROGRAMS: &[&str] = &[];

fn folder(variable: &str, fallback: &str) -> PathBuf {
    match std::env::var_os(variable).map(PathBuf::from) {
        Some(p) if p.is_absolute() => p.join("zshell"),
        _ => crate::store::home().join(fallback).join("zshell"),
    }
}

pub fn config() -> PathBuf { folder("XDG_CONFIG_HOME", ".config") }
pub fn state() -> PathBuf { folder("XDG_STATE_HOME", ".local/state") }

/// What the local X server is called, for windows of programs on servers.
pub fn display() -> String { std::env::var("DISPLAY").unwrap_or_default() }

/// Opens a file, a folder or a link in the program the desktop has for it.
pub async fn open(what: String) -> std::io::Result<()> {
    let null = Stdio::null;
    Command::new("xdg-open").arg(what).stdin(null()).stdout(null()).stderr(null()).status().await.map(drop)
}

async fn quietly(program: &str, argument: &str) { let _ = Command::new(program).arg(argument).stdin(Stdio::null()).output().await; }

pub async fn bell() { quietly("canberra-gtk-play", "--id=bell").await }
pub async fn play(file: PathBuf) { quietly("pw-play", &file.to_string_lossy()).await }

/// The folder a process works in.
pub fn folder_of(pid: u32) -> Option<PathBuf> { std::fs::read_link(format!("/proc/{pid}/cwd")).ok() }

/// Puts a file on the desktop that opens a session. Returns where it is.
pub async fn shortcut(name: String, place: String) -> Result<PathBuf, String> {
    let program = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or("zshell".into());
    // A desktop file has rules of its own for special characters.
    let quoted = |t: &str| format!("\"{}\"", t.chars().flat_map(|c| if "\"\\`$".contains(c) { vec!['\\', '\\', c] } else if c == '%' { vec!['%', '%'] } else { vec![c] }).collect::<String>());
    let text = format!("[Desktop Entry]\nType=Application\nName={name}\nExec={} {}\nIcon=zshell\nTerminal=false\n", quoted(&program), quoted(&place));
    let found = Command::new("xdg-user-dir").arg("DESKTOP").output().await.ok();
    let dir = found.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|d| !d.is_empty()).map_or_else(|| crate::store::home().join("Desktop"), Into::into);
    let path: PathBuf = Path::new(&dir).join(format!("{name}.desktop"));
    crate::store::write_file(&path, &text).map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    let _ = files::set_mode(&path, 0o755);
    Ok(path)
}

/// The next window belongs to this program, for the icon and the group in the task bar.
pub fn name_windows(id: &str) { let _ = slint::set_xdg_app_id(id); }

/// Before anything else happens.
pub fn begin() {}

/// Says something outside of any window of ours.
pub fn tell(text: &str) { println!("{text}") }

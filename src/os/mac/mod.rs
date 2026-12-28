//! macOS 11 and later.

pub mod bar;
pub mod clip;
pub mod install;
pub mod keyring;
pub mod paper;
pub mod window;
pub use super::hover as drops;
pub use super::unix::{agent, bridge, files, hidden, lead, rdp, serial, shell, stop, ticket, urgent};

use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::process::Command;

/// macOS writes characters with Option by itself.
pub mod altgr {
    pub fn text(_code: u32, _shift: bool) -> Option<String> { None }
}

/// The shells to choose from, besides the one of the user.
pub const SHELLS: &[&str] = &["Login shell", "zsh", "bash", "fish"];
/// TextEdit, or whatever the user chose for text.
pub const EDITOR: &str = "open -t";
pub const CARD_LIBRARY: &str = "/Library/OpenSC/lib/opensc-pkcs11.so";
pub const SERIAL_PORT: &str = "/dev/cu.usbserial";
pub const SESSIONS: &str = "~/Library/Application Support/Zshell/sessions";
pub const LOGS: &str = "~/Library/Logs/Zshell";
pub const CONNECTION_LOG: &str = "~/Library/Application Support/Zshell/State/connections.log";
pub const FILE_LOGS: &str = "~/Library/Application Support/Zshell/State/files";
pub const KNOWN_HOSTS: &str = "/etc/ssh/ssh_known_hosts";
/// What a script may be run with, the best one first. A program that was started with the mouse does not find the ones of Homebrew by name.
pub const PYTHON: &[&[&str]] = &[&["/opt/homebrew/bin/python3"], &["/usr/local/bin/python3"], &["python3"]];
pub const KERBEROS: &[&str] = &["/System/Library/Frameworks/GSS.framework/GSS"];
/// More places for programs than the ones in PATH.
pub const PROGRAMS: &[&str] = &["/opt/homebrew/bin", "/usr/local/bin", "/opt/local/bin"];

pub fn config() -> PathBuf { crate::store::home().join("Library/Application Support/Zshell") }
pub fn state() -> PathBuf { config().join("State") }

/// Where XQuartz listens. It tells every program of the user.
pub fn display() -> String { std::env::var("DISPLAY").unwrap_or_default() }

async fn quietly(program: &str, arguments: &[&str]) -> std::io::Result<()> {
    Command::new(program).args(arguments).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().await.map(drop)
}

/// Opens a file, a folder or a link in the program the user has for it.
pub async fn open(what: String) -> std::io::Result<()> { quietly("/usr/bin/open", &[&what]).await }

pub async fn bell() { objc2_app_kit::NSBeep() }
pub async fn play(file: PathBuf) { let _ = quietly("/usr/bin/afplay", &[&file.to_string_lossy()]).await; }

/// The folder a process works in.
pub fn folder_of(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let size = size_of::<libc::proc_vnodepathinfo>();
    // SAFETY: the system fills in as much of this plain structure as it is told, and says how much that was.
    let info = unsafe {
        let mut info: libc::proc_vnodepathinfo = std::mem::zeroed();
        if libc::proc_pidinfo(pid as i32, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), size as i32) != size as i32 { return None }
        info
    };
    let path: Vec<u8> = info.pvi_cdir.vip_path.as_flattened().iter().map(|c| *c as u8).take_while(|c| *c != 0).collect();
    (!path.is_empty()).then(|| Path::new(std::ffi::OsStr::from_bytes(&path)).to_path_buf())
}

/// Puts something on the desktop that opens a session. Returns where it is.
pub async fn shortcut(name: String, place: String) -> Result<PathBuf, String> {
    let at = crate::store::home().join("Desktop").join(format!("{}.app", name.replace(['/', ':'], "-")));
    let quoted = |t: &str| format!("'{}'", t.replace('\'', r"'\''"));
    let script = format!("#!/bin/sh\nexec {} {}\n", quoted(&super::program().to_string_lossy()), quoted(&place));
    let id = format!("app.zshell.shortcut.{}", crate::store::new_uid());
    install::bundle(&at, &install::App { name: &name, id: &id, program: "open", icon: install::ZSHELL_ICON, links: &[] }, script.as_bytes()).map_err(|e| format!("Could not write {}: {e}", at.display()))?;
    Ok(at)
}

/// Starts this program once more. The one that ends still counts as running, so a new one has to be asked for.
pub fn start_again(files: bool) -> std::io::Result<()> {
    let program = super::program();
    let mut command = match install::around(program) {
        Some(app) => { let mut c = std::process::Command::new("/usr/bin/open"); c.arg("-n").arg(app).arg("--args"); c }
        None => std::process::Command::new(program),
    };
    command.args(files.then_some("--zftp")).spawn().map(drop)
}

/// The bundle of the program has its name and icon already.
pub fn name_windows(_id: &str) {}

/// Before anything else happens.
pub fn begin() {
    let missing = ["LC_ALL", "LC_CTYPE", "LANG"].iter().all(|v| std::env::var_os(v).is_none_or(|t| t.is_empty()));
    // SAFETY: nothing else runs yet that could read the variables.
    unsafe {
        // The menus are drawn in the window, as on Linux and Windows.
        std::env::set_var("SLINT_NO_MUDA", "1");
        // A program that was started with the mouse gets no language, and a shell without one writes only plain letters.
        if missing { std::env::set_var("LC_CTYPE", "UTF-8") }
    }
    // It is started in the folder of the whole system then, which is no place for a shell.
    if std::env::current_dir().is_ok_and(|d| d == Path::new("/")) { let _ = std::env::set_current_dir(crate::store::home()); }
}

/// Says something outside of any window of ours.
pub fn tell(text: &str) { println!("{text}") }

#[cfg(test)]
mod tests {
    #[test]
    fn finds_the_folder_of_a_process() {
        let found = super::folder_of(std::process::id()).unwrap();
        assert_eq!(found.canonicalize().unwrap(), std::env::current_dir().unwrap().canonicalize().unwrap());
        assert_eq!(super::folder_of(0), None);
    }
}

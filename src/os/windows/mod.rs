//! Windows 10 and later.

pub mod agent;
pub mod bridge;
pub mod clip;
pub mod files;
pub mod install;
pub mod keyring;
pub mod paper;
pub mod rdp;
pub mod serial;
pub mod shell;
pub mod ticket;
pub mod urgent;
pub mod window;
pub use super::hover as drops;

use std::path::PathBuf;
use tokio::process::{Child, Command};
use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

/// Windows writes characters with Ctrl+Alt by itself.
pub mod altgr {
    pub fn text(_code: u32, _shift: bool) -> Option<String> { None }
}

/// The shells to choose from. The first one is the usual one.
pub const SHELLS: &[&str] = &["Command Prompt", "PowerShell", "PowerShell 7", "WSL", "Git Bash"];
pub const EDITOR: &str = "notepad";
pub const CARD_LIBRARY: &str = r"C:\Program Files\OpenSC Project\OpenSC\pkcs11\opensc-pkcs11.dll";
pub const SERIAL_PORT: &str = "COM1";
pub const SESSIONS: &str = r"~\AppData\Roaming\Zshell\sessions";
pub const LOGS: &str = r"~\Documents\Zshell\Logs";
pub const CONNECTION_LOG: &str = r"~\AppData\Local\Zshell\connections.log";
pub const FILE_LOGS: &str = r"~\AppData\Local\Zshell\files";
pub const KNOWN_HOSTS: &str = r"C:\ProgramData\ssh\ssh_known_hosts";
/// The programs that answer to links, by the kind of link.
pub const LINKS: &[(&str, &str)] = &[("ssh", ""), ("sftp", "--zftp ")];
/// What a script may be run with, the best one first.
pub const PYTHON: &[&[&str]] = &[&["py", "-3"], &["python"], &["python3"]];
/// More places for programs than the ones in PATH.
pub const PROGRAMS: &[&str] = &[];

fn folder(variable: &str, fallback: &str) -> PathBuf {
    let base = std::env::var_os(variable).map(PathBuf::from).filter(|p| p.is_absolute());
    base.unwrap_or_else(|| crate::store::home().join("AppData").join(fallback)).join("Zshell")
}

pub fn config() -> PathBuf { folder("APPDATA", "Roaming") }
pub fn state() -> PathBuf { folder("LOCALAPPDATA", "Local") }

/// X servers for Windows, such as VcXsrv and Xming, listen on a port of this computer.
pub fn display() -> String { std::env::var("DISPLAY").ok().filter(|d| !d.is_empty()).unwrap_or_else(|| "localhost:0".into()) }

/// Text as Windows takes it.
pub(super) fn wide(text: &str) -> Vec<u16> { text.encode_utf16().filter(|c| *c != 0).chain([0]).collect() }

/// Text from a buffer that ends with a zero.
pub(super) fn narrow(text: &[u16]) -> String { String::from_utf16_lossy(text.split(|c| *c == 0).next().unwrap_or_default()) }

/// Opens a file, a folder or a link in the program Windows has for it.
pub async fn open(what: String) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || {
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let (verb, what) = (wide("open"), wide(&what));
        // SAFETY: both texts end with a zero and live until the call is over. The other pointers may be null.
        let done = unsafe { ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), what.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL) };
        // Everything up to 32 is an error of old times.
        match done as usize { 31 => Err(std::io::Error::other("no program is known for this")), n @ 0..=32 => Err(std::io::Error::from_raw_os_error(n as i32)), _ => Ok(()) }
    })
    .await
    .unwrap_or(Ok(()))
}

pub async fn bell() {
    use windows_sys::Win32::{System::Diagnostics::Debug::MessageBeep, UI::WindowsAndMessaging::MB_OK};
    // SAFETY: a plain number goes in and nothing comes out.
    unsafe { MessageBeep(MB_OK) };
}

/// Plays a WAV file.
pub async fn play(file: PathBuf) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_FILENAME, SND_NODEFAULT, SND_SYNC};
    let _ = tokio::task::spawn_blocking(move || {
        let name = wide(&file.to_string_lossy());
        // SAFETY: the name ends with a zero and lives until the sound is over.
        unsafe { PlaySoundW(name.as_ptr(), std::ptr::null_mut(), SND_FILENAME | SND_NODEFAULT | SND_SYNC) }
    })
    .await;
}

/// Windows does not tell where another process works.
pub fn folder_of(_pid: u32) -> Option<PathBuf> { None }

/// Puts a link on the desktop that opens a session. Returns where it is.
pub async fn shortcut(name: String, place: String) -> Result<PathBuf, String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = install::desktop().join(format!("{name}.lnk"));
    let made = path.clone();
    let done = tokio::task::spawn_blocking(move || install::link(&made, &program, &format!("\"{place}\""), &name)).await;
    done.map_err(|e| e.to_string())?.map_err(|e| format!("Could not write {}: {e}", path.display()))?;
    Ok(path)
}

/// Windows tells windows apart by their program.
pub fn name_windows(_id: &str) {}

/// Before anything else happens.
pub fn begin() {
    use windows_sys::Win32::{Storage::FileSystem::{FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType}, System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE}};
    // The menus are drawn here, as on Linux. Those of Windows look different and show no icons.
    // SAFETY: nothing else runs yet that could read the variables.
    unsafe { std::env::set_var(OWN_MENUS, "1") };
    // A program with windows has no console of its own. For an answer in text it borrows the one it was started from.
    if std::env::args().nth(1).is_some_and(|a| ["--help", "-h", "--version", "-V", "--install", "--uninstall"].contains(&a.as_str())) {
        // Where the answer goes into a file or to another program, there is a place for it already.
        // SAFETY: no memory is involved.
        let heard = unsafe { matches!(GetFileType(GetStdHandle(STD_OUTPUT_HANDLE)), FILE_TYPE_DISK | FILE_TYPE_PIPE) || AttachConsole(ATTACH_PARENT_PROCESS) != 0 };
        BORROWED.store(heard, std::sync::atomic::Ordering::Relaxed);
    }
}
/// Tells the window library to leave the menus alone.
pub(super) const OWN_MENUS: &str = "SLINT_NO_MUDA";
static BORROWED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Says something outside of any window of ours: in the console, or in a box where there is none.
pub fn tell(text: &str) {
    if BORROWED.load(std::sync::atomic::Ordering::Relaxed) { return println!("{text}") }
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_OK, MessageBoxW};
    let (text, title) = (wide(text), wide("Zshell"));
    // SAFETY: both texts end with a zero and live until the box is closed.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK) };
}

/// Nothing to do: programs do not die together here.
pub fn lead(_: &mut Command) {}
pub fn stop(child: &mut Child, _now: bool) { let _ = child.start_kill(); }
/// A program that works in the background gets no console window.
pub fn hidden(command: &mut Command) { command.creation_flags(CREATE_NO_WINDOW); }

/// The window in front, if it is one of ours. Dialogs of Windows belong to it.
pub(super) fn front() -> windows_sys::Win32::Foundation::HWND {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    // SAFETY: the calls accept any window, also none, and `owner` lives longer than the call.
    unsafe {
        let (window, mut owner) = (GetForegroundWindow(), 0);
        GetWindowThreadProcessId(window, &mut owner);
        if owner == std::process::id() { window } else { std::ptr::null_mut() }
    }
}

/// Whether a path begins with a drive, as in "C:".
fn has_drive(text: &str) -> bool { let b = text.as_bytes(); b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && b.get(2).is_none_or(|c| *c == b'/' || *c == b'\\') }


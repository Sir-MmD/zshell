//! Everything that is different on Linux, macOS and Windows. Each system has a folder with the same names in it:
//!
//! - `altgr`: what a key writes with AltGr
//! - `clip`: the clipboard
//! - `dialogs`: windows that ask for a file
//! - `drops`: files dragged onto our windows
//! - `files`: rights, times and the names of paths
//! - `install`: the menu entries
//! - `keyring`: where passwords are kept
//! - `paper`: printing
//! - `serial`: serial ports
//! - `shell`: a shell on this computer
//! - `ticket`: signing in with Kerberos
//! - `window`: windows that belong to each other, lamps of the keyboard, the mouse
//! - and in the folder itself the usual folders and programs, sounds, and the SSH agent

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
pub use mac::*;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;
/// What Linux and macOS have in common.
#[cfg(unix)]
mod unix;
/// What Windows and macOS have in common.
#[cfg(not(target_os = "linux"))]
pub mod dialogs;
#[cfg(not(target_os = "linux"))]
pub mod hover;

/// Where this program is. It is asked for at the start, because some systems say something else after an update.
pub fn program() -> &'static std::path::Path {
    static PROGRAM: std::sync::LazyLock<std::path::PathBuf> = std::sync::LazyLock::new(|| std::env::current_exe().unwrap_or_else(|_| "zshell".into()));
    &PROGRAM
}

/// Starts this program once more, with the window of Zftp if that is wanted. macOS has a way of its own.
#[cfg(not(target_os = "macos"))]
pub fn start_again(files: bool) -> std::io::Result<()> {
    let null = std::process::Stdio::null;
    std::process::Command::new(program()).args(files.then_some("--zftp")).stdin(null()).stdout(null()).stderr(null()).spawn().map(drop)
}

/// How far a newer version got.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Renewed {
    /// It is in its place, and the next start uses it.
    Done,
    /// An installer has opened its own window and goes on from there.
    #[cfg_attr(not(windows), allow(dead_code))]
    Handed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pick { Open, Several, Folder, Save }

/// How a serial line is set up.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Line { pub speed: u32, pub data: u8, pub stop: String, pub parity: String, pub flow: String }

/// What happens to files that another program drags, in the order it happens.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Over a window, which is named by its address. May come without files when the other program tells them late.
    In(usize, Vec<std::path::PathBuf>),
    /// Where it is, in the pixels of the desktop.
    At(f64, f64),
    Out,
    Dropped(Vec<std::path::PathBuf>),
}

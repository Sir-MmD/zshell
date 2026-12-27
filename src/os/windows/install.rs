//! The program is a single file. This puts it where Windows keeps the programs of a user, with entries in the start
//! menu and in the list of installed programs.

use super::{LINKS, narrow, wide};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile};
use windows::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_LocalAppData, FOLDERID_Programs, IShellLinkW, KF_FLAG_DEFAULT, SHGetKnownFolderPath, ShellLink};
use windows::core::{GUID, HSTRING, Interface};
use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, REG_SZ, RRF_RT_REG_SZ, RegDeleteTreeW, RegGetValueW, RegSetKeyValueW};

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Zshell";

fn known(id: &GUID, fallback: &str) -> PathBuf {
    // SAFETY: Windows makes the text, which ends with a zero, and it is given back once.
    unsafe {
        let Ok(text) = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) else { return crate::store::home().join(fallback) };
        let path = text.to_string().unwrap_or_default();
        windows::Win32::System::Com::CoTaskMemFree(Some(text.0.cast()));
        path.into()
    }
}

pub fn desktop() -> PathBuf { known(&FOLDERID_Desktop, "Desktop") }

/// Writes a link to a program.
pub fn link(at: &Path, program: &Path, arguments: &str, about: &str) -> io::Result<()> {
    let work = || -> windows::core::Result<()> {
        // SAFETY: plain calls of a component of Windows with texts that live until each call is over.
        unsafe {
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(program))?;
            link.SetArguments(&HSTRING::from(arguments))?;
            link.SetDescription(&HSTRING::from(about))?;
            let files = arguments.starts_with("--zftp");
            link.SetIconLocation(&HSTRING::from(program), if files { 1 } else { 0 })?;
            // The windows it opens then belong to it in the task bar. The link works without this too.
            let named = link.cast::<IPropertyStore>().and_then(|all| {
                all.SetValue(&PKEY_AppUserModel_ID, &PROPVARIANT::from(super::window::identity(files)))?;
                all.Commit()
            });
            if let Err(e) = named { log::warn!("a link has no name for the task bar: {e}") }
            link.cast::<IPersistFile>()?.Save(&HSTRING::from(at), true)
        }
    };
    // SAFETY: each start on this thread is matched by an end.
    let started = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok();
    let done = work();
    if started { unsafe { CoUninitialize() } }
    done.map_err(|e| io::Error::other(e.message()))
}

fn write(key: &str, name: &str, value: &str) -> io::Result<()> {
    let (key, name, value) = (wide(key), wide(name), wide(value));
    // SAFETY: all texts end with a zero, and the length of the value is told.
    let code = unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) };
    if code == ERROR_SUCCESS { Ok(()) } else { Err(io::Error::from_raw_os_error(code as i32)) }
}

fn read(key: &str, name: &str) -> Option<String> {
    let (key, name, mut value) = (wide(key), wide(name), [0u16; 1024]);
    let mut bytes = size_of_val(&value) as u32;
    // SAFETY: both texts end with a zero, and the buffer is as long as it says.
    let code = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), value.as_mut_ptr().cast(), &mut bytes) };
    (code == ERROR_SUCCESS).then(|| narrow(&value))
}

fn erase(key: &str) {
    let key = wide(key);
    // SAFETY: the text ends with a zero. A key that is not there makes this fail, no more.
    unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
}

fn place() -> PathBuf { known(&FOLDERID_LocalAppData, r"AppData\Local").join(r"Programs\Zshell") }

/// A program that runs cannot be deleted or replaced, but it can be moved away.
fn clear(program: &Path) -> io::Result<()> {
    if !program.exists() || fs::remove_file(program).is_ok() { return Ok(()) }
    fs::rename(program, std::env::temp_dir().join(format!("zshell-old-{}.exe", crate::store::new_uid())))
}

pub fn install() -> io::Result<String> {
    let (me, folder) = (std::env::current_exe()?, place());
    let program = folder.join("zshell.exe");
    fs::create_dir_all(&folder)?;
    if fs::canonicalize(&program).ok() != fs::canonicalize(&me).ok() {
        let new = folder.join("zshell.new");
        fs::copy(&me, &new)?;
        clear(&program)?;
        fs::rename(&new, &program)?;
    }
    let menu = known(&FOLDERID_Programs, r"AppData\Roaming\Microsoft\Windows\Start Menu\Programs");
    link(&menu.join("Zshell.lnk"), &program, "", "SSH terminal with sessions, tabs and tunnels")?;
    link(&menu.join("Zftp.lnk"), &program, "--zftp", "Copies files to and from servers over SFTP and FTP")?;
    let quoted = format!("\"{}\"", program.display());
    for (name, value) in [
        ("DisplayName", "Zshell"), ("DisplayVersion", env!("CARGO_PKG_VERSION")), ("DisplayIcon", &quoted), ("InstallLocation", &folder.to_string_lossy()),
        ("Publisher", "Zshell"), ("UninstallString", &format!("{quoted} --uninstall")),
    ] {
        write(UNINSTALL, name, value)?;
    }
    for name in ["NoModify", "NoRepair"] {
        let (key, name) = (wide(UNINSTALL), wide(name));
        // SAFETY: both texts end with a zero, and the value is four bytes long.
        unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), REG_DWORD, (&raw const ONE).cast(), 4) };
    }
    for (kind, word) in LINKS {
        let key = format!(r"Software\Classes\{kind}");
        // What another program answers to stays with it.
        if read(&format!(r"{key}\shell\open\command"), "").is_some_and(|c| !c.contains("zshell.exe")) { continue }
        write(&key, "", &format!("URL:{kind}"))?;
        write(&key, "URL Protocol", "")?;
        write(&format!(r"{key}\shell\open\command"), "", &format!("{quoted} {word}\"%1\""))?;
    }
    Ok(format!("Installed to {}. Look for Zshell and Zftp in the start menu.", folder.display()))
}
static ONE: u32 = 1;

pub fn uninstall() -> io::Result<String> {
    let menu = known(&FOLDERID_Programs, r"AppData\Roaming\Microsoft\Windows\Start Menu\Programs");
    for file in [menu.join("Zshell.lnk"), menu.join("Zftp.lnk")] {
        match fs::remove_file(&file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(io::Error::new(e.kind(), format!("{}: {e}", file.display()))),
            _ => {}
        }
    }
    for (kind, _) in LINKS {
        let key = format!(r"Software\Classes\{kind}");
        if read(&format!(r"{key}\shell\open\command"), "").is_some_and(|c| c.contains("zshell.exe")) { erase(&key) }
    }
    erase(UNINSTALL);
    clear(&place().join("zshell.exe"))?;
    let _ = fs::remove_dir(place());
    Ok("Removed. Your sessions are still there, in the folder Zshell of AppData.".into())
}

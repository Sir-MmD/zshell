//! The program is a single file. macOS wants a folder around it with a name, an icon and the links it answers to.

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub const ZSHELL_ICON: &[u8] = include_bytes!("../../../packaging/icons/zshell.icns");
const ZFTP_ICON: &[u8] = include_bytes!("../../../packaging/icons/zftp.icns");

pub struct App<'a> { pub name: &'a str, pub id: &'a str, pub program: &'a str, pub icon: &'a [u8], pub links: &'a [&'a str] }

const APPS: [App; 2] = [
    App { name: "Zshell", id: "app.zshell.zshell", program: "zshell", icon: ZSHELL_ICON, links: &["ssh"] },
    App { name: "Zftp", id: "app.zshell.zftp", program: "zftp", icon: ZFTP_ICON, links: &["sftp"] },
];

/// `packaging/release.sh` fills in the same text.
const ABOUT: &str = include_str!("../../../packaging/Info.plist");

fn about(app: &App) -> String {
    let safe = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let links: String = app.links.iter().map(|l| format!("<string>{l}</string>")).collect();
    ABOUT.replace("@NAME@", &safe(app.name)).replace("@ID@", app.id).replace("@PROGRAM@", app.program).replace("@VERSION@", env!("CARGO_PKG_VERSION")).replace("@LINKS@", &links)
}

/// Makes the folder around a program.
pub fn bundle(at: &Path, app: &App, program: &[u8]) -> io::Result<()> {
    // It is put together beside its place, so that there is never half of it. The old one may be running.
    let new = at.with_extension("new");
    let _ = fs::remove_dir_all(&new);
    let inside = new.join("Contents");
    fs::create_dir_all(inside.join("MacOS"))?;
    fs::create_dir_all(inside.join("Resources"))?;
    fs::write(inside.join("Info.plist"), about(app))?;
    fs::write(inside.join("Resources/icon.icns"), app.icon)?;
    let file = inside.join("MacOS").join(app.program);
    fs::write(&file, program)?;
    fs::set_permissions(&file, fs::Permissions::from_mode(0o755))?;
    if at.exists() { fs::remove_dir_all(at)? }
    fs::rename(&new, at)
}

/// The programs of this user.
fn folder() -> PathBuf { crate::store::home().join("Applications") }

pub fn install() -> io::Result<String> {
    let program = fs::read(std::env::current_exe()?)?;
    for app in &APPS {
        let at = folder().join(format!("{}.app", app.name));
        bundle(&at, app, &program)?;
        // The signature in the file belongs to the folder it was in before. codesign is a part of every macOS.
        let _ = std::process::Command::new("/usr/bin/codesign").args(["--force", "--sign", "-"]).arg(&at).output();
        // Finder finds it sooner or later. This makes the links work at once.
        let known = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";
        let _ = std::process::Command::new(known).arg("-f").arg(&at).output();
    }
    Ok(format!("Installed to {}. Look for Zshell and Zftp there, or with Spotlight.", folder().display()))
}

pub fn uninstall() -> io::Result<String> {
    for app in &APPS {
        let at = folder().join(format!("{}.app", app.name));
        // Only what this program made is removed.
        if fs::read_to_string(at.join("Contents/Info.plist")).is_ok_and(|t| t.contains(app.id)) { fs::remove_dir_all(&at)? }
    }
    Ok("Removed. Your sessions are still there, in Library/Application Support/Zshell.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bundle() {
        let at = std::env::temp_dir().join(format!("zshell-{}/A.app", crate::store::new_uid()));
        for _ in 0..2 { bundle(&at, &App { name: "A & B", ..APPS[1] }, b"program").unwrap() }
        let text = fs::read_to_string(at.join("Contents/Info.plist")).unwrap();
        assert!(text.contains("<string>A &amp; B</string>") && text.contains("<string>sftp</string>") && !text.contains('@'), "{text}");
        assert_eq!(fs::read(at.join("Contents/MacOS/zftp")).unwrap(), b"program");
        fs::remove_dir_all(at.parent().unwrap()).unwrap();
    }
}

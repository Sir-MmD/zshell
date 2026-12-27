//! The program is a single file. This puts it, its icons and its menu entries where the desktop looks.

use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

const ICONS: [(&str, &str); 2] = [("zshell", include_str!("../../../ui/icons/app.svg")), ("zftp", include_str!("../../../ui/icons/app-files.svg"))];
const ENTRIES: [(&str, &str); 2] = [("zshell", include_str!("../../../packaging/zshell.desktop")), ("zftp", include_str!("../../../packaging/zftp.desktop"))];

/// Everything goes below here: `$PREFIX`, or `~/.local`.
fn prefix() -> PathBuf {
    std::env::var_os("PREFIX").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::store::home().join(".local"))
}

fn icon(prefix: &Path, name: &str) -> PathBuf { prefix.join("share/icons/hicolor/scalable/apps").join(format!("{name}.svg")) }
fn entry(prefix: &Path, name: &str) -> PathBuf { prefix.join("share/applications").join(format!("{name}.desktop")) }

/// The same rules as for a word in quotes of a menu entry.
fn quoted(path: &Path) -> String {
    let mut out = String::from("\"");
    for c in path.to_string_lossy().chars() {
        match c {
            '"' | '`' | '$' | '\\' => { out.push_str("\\\\"); out.push(c) }
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out + "\""
}

fn write(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    fs::create_dir_all(path.parent().unwrap_or(Path::new("/")))?;
    // A new file takes the place of the old one, which may be running right now.
    let new = path.with_extension("new");
    fs::write(&new, bytes)?;
    fs::set_permissions(&new, fs::Permissions::from_mode(mode))?;
    fs::rename(&new, path)
}

pub fn install() -> io::Result<String> { install_to(&prefix(), &std::env::current_exe()?) }
pub fn uninstall() -> io::Result<String> { uninstall_from(&prefix()) }

fn install_to(prefix: &Path, me: &Path) -> io::Result<String> {
    let program = prefix.join("bin/zshell");
    if fs::canonicalize(&program).ok() != fs::canonicalize(me).ok() {
        write(&program, &fs::read(me)?, 0o755)?;
    }
    let link = prefix.join("bin/zftp");
    let _ = fs::remove_file(&link);
    symlink("zshell", &link)?;
    for (name, svg) in ICONS {
        write(&icon(prefix, name), svg.as_bytes(), 0o644)?;
    }
    for (name, text) in ENTRIES {
        // The full path works too where ~/.local/bin is not in PATH.
        write(&entry(prefix, name), text.replace("Exec=zshell", &format!("Exec={}", quoted(&program))).as_bytes(), 0o644)?;
    }
    Ok(format!("Installed to {}. Look for Zshell and Zftp in the application menu.", prefix.display()))
}

fn uninstall_from(prefix: &Path) -> io::Result<String> {
    let files = ["zshell", "zftp"].into_iter().flat_map(|n| [prefix.join("bin").join(n), icon(prefix, n), entry(prefix, n)]);
    for file in files {
        match fs::remove_file(&file) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(io::Error::new(e.kind(), format!("{}: {e}", file.display()))),
            _ => {}
        }
    }
    Ok("Removed. Your sessions in ~/.config/zshell are still there.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comes_and_goes() {
        let dir = std::env::temp_dir().join(format!("zshell-install-{}", std::process::id()));
        let me = dir.join("download/zshell-0.1.0");
        write(&me, b"program", 0o755).unwrap();
        for _ in 0..2 {
            install_to(&dir.join("a $b"), &me).unwrap();
        }
        let at = dir.join("a $b");
        assert_eq!(fs::read(at.join("bin/zftp")).unwrap(), b"program");
        let text = fs::read_to_string(entry(&at, "zftp")).unwrap();
        assert!(text.contains("a \\\\$b/bin/zshell\" --zftp %u"), "{text}");
        uninstall_from(&at).unwrap();
        uninstall_from(&at).unwrap();
        assert!(!at.join("bin/zshell").exists() && !entry(&at, "zshell").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}

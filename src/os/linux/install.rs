//! The program is a single file. This puts it, its icons and its menu entries where the desktop looks.

use crate::os::{Renewed, files::replace_program, program};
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

/// Puts a downloaded release in the place of this program.
pub fn renew(file: &Path) -> io::Result<Renewed> {
    let program = program();
    replace_program(program, file)?;
    // The icons and menu entries may have changed too. The new program brings its own.
    if fs::canonicalize(prefix().join("bin/zshell")).is_ok_and(|p| p == *program)
        && let Err(e) = std::process::Command::new(program).arg("--install").output() { log::warn!("the menu entries stay as they were: {e}") }
    Ok(Renewed::Done)
}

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
    fn a_newer_one_takes_the_place() {
        let dir = std::env::temp_dir().join(format!("zshell-renew-{}", crate::store::new_uid()));
        let (old, new) = (dir.join("bin/zshell"), dir.join("new"));
        let script = |n: i32| format!("#!/bin/sh\necho zshell 9.9.{n}\n");
        write(&old, script(1).as_bytes(), 0o755).unwrap();
        write(&new, script(2).as_bytes(), 0o600).unwrap();
        replace_program(&old, &new).unwrap();
        assert_eq!(fs::read_to_string(&old).unwrap(), script(2));
        assert_eq!(fs::metadata(&old).unwrap().permissions().mode() & 0o777, 0o755);
        // What does not run here changes nothing, and leaves nothing behind.
        for bad in ["#!/bin/sh\necho something else\n", "#!/bin/sh\nexit 1\n", "\0"] {
            fs::write(&new, bad).unwrap();
            assert!(replace_program(&old, &new).is_err());
            assert_eq!(fs::read_to_string(&old).unwrap(), script(2));
        }
        assert_eq!(fs::read_dir(dir.join("bin")).unwrap().count(), 1);
        // A file with a version in its name gets the new name, and whoever starts the old one gets the new program.
        let [first, second, third] = [1, 2, 3].map(|n| (dir.join(format!("bin/zshell-0.1.{n}-linux-amd64")), dir.join(format!("zshell-0.1.{n}-linux-amd64")), script(n)));
        write(&first.0, first.2.as_bytes(), 0o755).unwrap();
        for new in [&second, &third] {
            write(&new.1, new.2.as_bytes(), 0o600).unwrap();
            replace_program(&first.0, &new.1).unwrap();
            assert!(fs::symlink_metadata(&new.0).unwrap().is_file());
            for old in [&first, &second] { assert_eq!(fs::read_to_string(&old.0).unwrap(), new.2) }
        }
        assert_eq!(fs::read_link(&first.0).unwrap(), Path::new("zshell-0.1.2-linux-amd64"));
        assert_eq!(fs::read_dir(dir.join("bin")).unwrap().count(), 4);
        fs::remove_dir_all(dir).unwrap();
    }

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

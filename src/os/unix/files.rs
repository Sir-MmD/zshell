//! Rights and names of files.

use std::ffi::OsString;
use std::fs::{DirBuilder, Metadata, OpenOptions, Permissions};
use std::io::Result;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

/// A new file that only this user may read.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions { options.mode(0o600) }
/// A new folder that only this user may look into.
pub fn private_folder(path: &Path) -> Result<()> { DirBuilder::new().mode(0o700).create(path) }

/// The rights, like 0o644. `None` where files have none of this kind.
pub fn mode(m: &Metadata) -> Option<u32> { Some(m.mode() & 0o7777) }
pub fn set_mode(path: &Path, mode: u32) -> Result<()> { std::fs::set_permissions(path, Permissions::from_mode(mode)) }
pub fn owner(m: &Metadata) -> String { format!("{} {}", m.uid(), m.gid()) }

/// Puts a newer program in the place of one that may be running right now. If the old one is called like a release file,
/// with a version, the new one gets its own name. The old name then leads to it, for windows that are still open and for
/// everything else that starts the program by that name.
pub fn replace_program(old: &Path, new: &Path) -> Result<()> {
    let old = &std::fs::canonicalize(old)?;
    let [beside, link] = [(); 2].map(|()| old.with_file_name(format!(".zshell-{}", crate::store::new_uid())));
    let [was, is] = [old, new].map(|p| p.file_name().unwrap_or_default());
    let work = || {
        std::fs::copy(new, &beside)?;
        set_mode(&beside, 0o755)?;
        // It has to work on this computer before the old one goes.
        runs(&beside)?;
        // Some disks know no links. There the old name stays.
        if was != is && crate::update::alike(&was.to_string_lossy(), &is.to_string_lossy()) && std::os::unix::fs::symlink(is, &link).is_ok() {
            std::fs::rename(&beside, old.with_file_name(is))?;
            return std::fs::rename(&link, old);
        }
        std::fs::rename(&beside, old)
    };
    let done = work();
    if done.is_err() { for file in [&beside, &link] { let _ = std::fs::remove_file(file); } }
    done
}

/// Whether a program can be started here and is one of ours.
pub fn runs(program: &Path) -> Result<()> {
    let said = std::process::Command::new(program).arg("--version").stdin(std::process::Stdio::null()).output()?;
    if said.status.success() && said.stdout.starts_with(b"zshell ") { return Ok(()) }
    let why = String::from_utf8_lossy(&said.stderr).lines().next().unwrap_or_default().to_string();
    Err(std::io::Error::other(format!("the new version does not run on this computer. {why}")))
}

/// Paths are bytes with slashes inside of this program, on every system.
pub fn to_bytes(path: &Path) -> Vec<u8> { path.as_os_str().as_bytes().to_vec() }
pub fn to_path(bytes: &[u8]) -> PathBuf { OsString::from_vec(bytes.to_vec()).into() }
/// Every name a server may send is fine here.
pub fn name(name: &str) -> String { name.into() }
/// The path as people of this system write it.
pub fn shown(bytes: &[u8]) -> String { String::from_utf8_lossy(bytes).into_owned() }

/// What is in the topmost folder, where that is not a folder at all.
pub fn drives() -> Option<Vec<String>> { None }

/// A complete path without dots. Links stay in it.
pub fn whole(path: &Path) -> Result<PathBuf> {
    let mut clean = PathBuf::from("/");
    for part in std::path::absolute(path)?.components() {
        match part {
            Component::ParentDir => { clean.pop(); }
            Component::Normal(n) => clean.push(n),
            _ => {}
        }
    }
    Ok(clean)
}

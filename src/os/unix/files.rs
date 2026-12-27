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

//! Names of files. Inside of this program a path has slashes and begins with one, on every system. So "C:\Users\ann"
//! is "/C:/Users/ann" there, "\\server\share" is "//server/share", and "/" is the list of drives.

use std::fs::{Metadata, OpenOptions};
use std::io::Result;
use std::path::{Path, PathBuf};

/// The top, where all drives are.
const TOP: &str = "This PC";

/// Files in the folder of a user are private already.
pub fn private(options: &mut OpenOptions) -> &mut OpenOptions { options }
pub fn private_folder(path: &Path) -> Result<()> { std::fs::create_dir(path) }

/// Windows has rights of another kind.
pub fn mode(_: &Metadata) -> Option<u32> { None }
pub fn set_mode(_: &Path, _: u32) -> Result<()> { Ok(()) }
pub fn owner(_: &Metadata) -> String { String::new() }

pub fn to_bytes(path: &Path) -> Vec<u8> {
    let text = path.to_string_lossy();
    if text == TOP { return b"/".to_vec() }
    // Long paths may come with a mark in front.
    let text = match text.strip_prefix(r"\\?\UNC\") { Some(rest) => format!(r"\\{rest}"), None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string() };
    let text = text.replace('\\', "/");
    if super::has_drive(&text) { format!("/{}", text.trim_end_matches('/')).into_bytes() } else { text.into_bytes() }
}

pub fn to_path(bytes: &[u8]) -> PathBuf {
    let text = String::from_utf8_lossy(bytes);
    let parts = |text: &str| text.split('/').filter(|p| !p.is_empty()).map(name).collect::<Vec<_>>().join("\\");
    if let Some(share) = text.strip_prefix("//") { return format!(r"\\{}", parts(share)).into() }
    match text.strip_prefix('/') {
        Some(rest) if super::has_drive(rest) => format!("{}\\{}", &rest[..2], parts(&rest[2..])).into(),
        Some(rest) => format!("\\{}", parts(rest)).into(),
        None => parts(&text).into(),
    }
}

/// A name that Windows takes. Servers allow more, and what they send must neither fail nor lead out of a folder.
pub fn name(name: &str) -> String {
    if name == "." || name == ".." { return name.into() }
    let mut out: String = name.chars().map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
    // Windows drops these at the end, so that the name would mean another file.
    if out.ends_with(['.', ' ']) { out.pop(); out.push('_') }
    // Names of devices from the time of DOS, whatever follows the dot.
    let stem = out.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let port = |front: &str| stem.strip_prefix(front).is_some_and(|n| n.chars().count() == 1 && n.chars().all(|c| "123456789¹²³".contains(c)));
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem.as_str()) || port("COM") || port("LPT") { out.insert(0, '_') }
    out
}

pub fn shown(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    match text.strip_prefix('/') {
        Some("") => TOP.into(),
        Some(rest) if super::has_drive(rest) => if rest.len() == 2 { format!("{rest}\\") } else { rest.replace('/', "\\") },
        _ => text.replace('/', "\\"),
    }
}

pub fn drives() -> Option<Vec<String>> {
    // SAFETY: nothing goes in, and a number comes out: a bit for each letter.
    let all = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
    Some((0..26u8).filter(|i| all >> i & 1 == 1).map(|i| format!("{}:", (b'A' + i) as char)).collect())
}

pub fn whole(path: &Path) -> Result<PathBuf> { std::path::absolute(path) }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_both_ways() {
        for (windows, here) in [(r"C:\Users\ann", "/C:/Users/ann"), (r"C:\", "/C:"), (r"\\box\share\a", "//box/share/a"), (r"a\b", "a/b")] {
            assert_eq!(String::from_utf8(to_bytes(windows.as_ref())).unwrap(), here);
            assert_eq!(to_path(here.as_bytes()), PathBuf::from(windows));
        }
        assert_eq!(to_bytes(r"\\?\C:\a".as_ref()), b"/C:/a");
        assert_eq!(to_bytes("This PC".as_ref()), b"/");
        assert_eq!([shown(b"/"), shown(b"/C:"), shown(b"/D:/a/b")], ["This PC", r"C:\", r"D:\a\b"]);
    }

    #[test]
    fn names_of_servers_stay_in_their_folder() {
        assert_eq!(to_path(br"/C:/down/..\..\evil"), PathBuf::from(r"C:\down\.._.._evil"));
        assert_eq!(to_path(b"/C:/down/D:"), PathBuf::from(r"C:\down\D_"));
        assert_eq!(["a:b", "end.", "nul.txt", "com1", "com10", "fine.txt"].map(name), ["a_b", "end_", "_nul.txt", "_com1", "com10", "fine.txt"]);
    }
}

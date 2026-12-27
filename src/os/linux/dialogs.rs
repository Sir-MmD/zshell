//! The file dialogs of the desktop.

use ashpd::desktop::ResponseError;
use ashpd::desktop::file_chooser::SelectedFiles;
use crate::os::Pick;
use std::path::{Path, PathBuf};

/// `start` is where the dialog begins: a folder, or a file with the name to suggest.
/// Returns nothing when the user cancelled.
pub async fn choose(pick: Pick, title: &str, start: &Path) -> Result<Vec<PathBuf>, String> {
    let folder = start.ancestors().find(|p| p.is_dir()).map(Path::to_path_buf).unwrap_or_else(crate::store::home);
    let answer = async {
        let request = if pick == Pick::Save {
            let name = start.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|_| !start.is_dir());
            SelectedFiles::save_file().title(title).modal(true).current_name(name.as_deref()).current_folder(&folder)?.send().await?
        } else {
            let ask = SelectedFiles::open_file().title(title).modal(true).multiple(pick == Pick::Several).directory(pick == Pick::Folder);
            ask.current_folder(&folder)?.send().await?
        };
        request.response()
    };
    match answer.await {
        Ok(files) => Ok(files.uris().iter().filter_map(|u| path(u.as_str())).collect()),
        Err(ashpd::Error::Response(ResponseError::Cancelled)) => Ok(vec![]),
        Err(e) => Err(reason(&e)),
    }
}

/// The path in "file:///a%20b".
fn path(uri: &str) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let rest = uri.strip_prefix("file://")?.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < rest.len() {
        let hex = |b: Option<&u8>| b.and_then(|b| (*b as char).to_digit(16)).map(|d| d as u8);
        match (rest[i], hex(rest.get(i + 1)), hex(rest.get(i + 2))) {
            (b'%', Some(a), Some(b)) => { out.push(a << 4 | b); i += 3; }
            (b, ..) => { out.push(b); i += 1; }
        }
    }
    Some(std::ffi::OsString::from_vec(out).into())
}

/// What went wrong with a window of the desktop, in words.
pub fn reason(e: &ashpd::Error) -> String {
    let text = e.to_string();
    if ["ServiceUnknown", "UnknownMethod", "UnknownInterface", "NameHasNoOwner"].iter().any(|w| text.contains(w)) || matches!(e, ashpd::Error::PortalNotFound(_)) {
        return "The desktop has no window for this. It comes with the package xdg-desktop-portal and the one for your desktop.".into();
    }
    text
}

#[cfg(test)]
mod tests {
    #[test]
    fn paths_of_files() {
        assert_eq!(super::path("file:///a%20b/%C3%A7.txt"), Some("/a b/ç.txt".into()));
        assert_eq!(super::path("https://a"), None);
    }
}

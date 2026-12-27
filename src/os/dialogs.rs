//! The file dialogs of Windows and macOS.

use super::Pick;
use rfd::AsyncFileDialog;
use std::path::{Path, PathBuf};

/// `start` is where the dialog begins: a folder, or a file with the name to suggest.
/// Returns nothing when the user cancelled.
pub async fn choose(pick: Pick, title: &str, start: &Path) -> Result<Vec<PathBuf>, String> {
    let folder = start.ancestors().find(|p| p.is_dir()).map(Path::to_path_buf).unwrap_or_else(crate::store::home);
    let ask = AsyncFileDialog::new().set_title(title).set_directory(&folder);
    #[cfg(windows)]
    let ask = match super::window::Front::now() { Some(front) => ask.set_parent(&front), None => ask };
    let one = |f: Option<rfd::FileHandle>| f.into_iter().collect::<Vec<_>>();
    let found = match pick {
        Pick::Open => one(ask.pick_file().await),
        Pick::Several => ask.pick_files().await.unwrap_or_default(),
        Pick::Folder => one(ask.pick_folder().await),
        Pick::Save => {
            let name = start.file_name().map(|n| n.to_string_lossy().into_owned()).filter(|_| !start.is_dir());
            one(match name { Some(n) => ask.set_file_name(n), None => ask }.save_file().await)
        }
    };
    Ok(found.iter().map(|f| f.path().to_path_buf()).collect())
}

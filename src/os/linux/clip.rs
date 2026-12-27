//! The clipboard, and the selection that the middle button pastes.

use arboard::{Clipboard, GetExtLinux, LinuxClipboardKind::{Clipboard as Copied, Primary}, SetExtLinux};
use wl_clipboard_rs::copy::{MimeSource, MimeType, Options, Source};

pub struct Board(Clipboard);

impl Board {
    pub fn open() -> Option<Board> { Clipboard::new().ok().map(Board) }

    /// False where the system has no such place.
    pub fn set(&mut self, text: &str, selection: bool) -> bool {
        self.0.set().clipboard(if selection { Primary } else { Copied }).text(text).is_ok()
    }

    /// `None` where the system has no such place.
    pub fn get(&mut self, selection: bool) -> Option<String> {
        Some(self.0.get().clipboard(if selection { Primary } else { Copied }).text().unwrap_or_default())
    }

    /// The text in several forms at once, for programs that know more than plain text.
    pub fn set_rich(&mut self, plain: &str, rtf: String, html: String) -> Result<(), String> {
        let source = |kind: MimeType, text: String| MimeSource { source: Source::Bytes(text.into_bytes().into()), mime_type: kind };
        let all = vec![source(MimeType::Text, plain.into()), source(MimeType::Specific("text/rtf".into()), rtf), source(MimeType::Specific("text/html".into()), html)];
        Options::new().copy_multi(all).map_err(|e| e.to_string())
    }
}

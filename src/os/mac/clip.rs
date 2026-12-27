//! The clipboard. macOS has no second one for the selection.

use objc2_app_kit::{NSPasteboard, NSPasteboardTypeHTML, NSPasteboardTypeRTF, NSPasteboardTypeString};
use objc2_foundation::NSString;

pub struct Board(arboard::Clipboard);

impl Board {
    pub fn open() -> Option<Board> { arboard::Clipboard::new().ok().map(Board) }

    /// False where the system has no such place.
    pub fn set(&mut self, text: &str, selection: bool) -> bool { !selection && self.0.set_text(text).is_ok() }

    /// `None` where the system has no such place.
    pub fn get(&mut self, selection: bool) -> Option<String> { (!selection).then(|| self.0.get_text().unwrap_or_default()) }

    /// The text in several forms at once, for programs that know more than plain text.
    pub fn set_rich(&mut self, plain: &str, rtf: String, html: String) -> Result<(), String> {
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        // SAFETY: these are names that macOS defines and never changes.
        let kinds = unsafe { [(NSPasteboardTypeString, plain), (NSPasteboardTypeRTF, &rtf), (NSPasteboardTypeHTML, &html)] };
        let done = kinds.iter().filter(|(kind, text)| board.setString_forType(&NSString::from_str(text), kind)).count();
        if done > 0 { Ok(()) } else { Err("macOS refused it".into()) }
    }
}

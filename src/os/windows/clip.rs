//! The clipboard. Windows has no second one for the selection.

use clipboard_win::{Clipboard, raw};

pub struct Board(arboard::Clipboard);

impl Board {
    pub fn open() -> Option<Board> { arboard::Clipboard::new().ok().map(Board) }

    /// False where the system has no such place.
    pub fn set(&mut self, text: &str, selection: bool) -> bool { !selection && self.0.set_text(text).is_ok() }

    /// `None` where the system has no such place.
    pub fn get(&mut self, selection: bool) -> Option<String> { (!selection).then(|| self.0.get_text().unwrap_or_default().replace("\r\n", "\n")) }

    /// The text in several forms at once, for programs that know more than plain text.
    pub fn set_rich(&mut self, plain: &str, rtf: String, html: String) -> Result<(), String> {
        let work = || {
            let _open = Clipboard::new_attempts(10)?;
            raw::set_string(plain)?;
            if let Some(f) = raw::register_format("Rich Text Format") { raw::set_without_clear(f.get(), rtf.as_bytes())? }
            if let Some(f) = raw::register_format("HTML Format") { raw::set_html_with(f.get(), &html, clipboard_win::options::NoClear)? }
            Ok(())
        };
        work().map_err(|e: clipboard_win::ErrorCode| e.to_string())
    }
}

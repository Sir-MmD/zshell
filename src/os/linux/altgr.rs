//! What a key writes with AltGr, for those who press Ctrl+Alt instead. The window library does not tell this,
//! so the layout the desktop hands out is read a second time, with the library every desktop uses for it.

use std::ffi::{c_char, c_int};
use std::sync::Mutex;
use xkbcommon_dl::{xkb_context, xkb_context_flags, xkb_keymap, xkb_keymap_compile_flags, xkb_keymap_format, xkb_state, xkb_state_component, xkbcommon_option};

/// The keys of the desktop, and which of its layouts is in use.
struct Keys { context: *mut xkb_context, map: *mut xkb_keymap, state: *mut xkb_state, group: u32, locked: u32 }

// SAFETY: the three pointers are only used behind the lock below, by one thread at a time.
unsafe impl Send for Keys {}

static KEYS: Mutex<Option<Keys>> = Mutex::new(None);

impl Drop for Keys {
    fn drop(&mut self) {
        let Some(x) = xkbcommon_option() else { return };
        // SAFETY: they were made by `new` and are given back once. The library accepts null.
        unsafe {
            (x.xkb_state_unref)(self.state);
            (x.xkb_keymap_unref)(self.map);
            (x.xkb_context_unref)(self.context);
        }
    }
}

impl Keys {
    fn new(text: &[u8]) -> Option<Keys> {
        let x = xkbcommon_option()?;
        let text = text.split(|b| *b == 0).next()?;
        let mut k = Keys { context: std::ptr::null_mut(), map: std::ptr::null_mut(), state: std::ptr::null_mut(), group: 0, locked: 0 };
        // SAFETY: each call gets what the one before made, and stops at the first that made nothing.
        unsafe {
            k.context = (x.xkb_context_new)(xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
            if k.context.is_null() { return None }
            k.map = (x.xkb_keymap_new_from_buffer)(k.context, text.as_ptr().cast(), text.len(), xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1, xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS);
            if k.map.is_null() { return None }
            k.state = (x.xkb_state_new)(k.map);
        }
        (!k.state.is_null()).then_some(k)
    }

    /// What a key writes. `code` is its number in the kernel.
    fn text(&self, code: u32, shift: bool, altgr: bool) -> Option<String> {
        let x = xkbcommon_option()?;
        let mut out = [0u8; 32];
        // SAFETY: the pointers are alive, the names end with a zero, and the length of the buffer is told.
        let n: c_int = unsafe {
            let bit = |name: &[u8]| match (x.xkb_keymap_mod_get_index)(self.map, name.as_ptr().cast::<c_char>()) { i if i < 32 => 1u32 << i, _ => 0 };
            // "LevelThree" stands on Mod5 in every layout of the desktops.
            let held = if shift { bit(b"Shift\0") } else { 0 } | if altgr { bit(b"Mod5\0") } else { 0 };
            let _: xkb_state_component = (x.xkb_state_update_mask)(self.state, held, 0, self.locked, 0, 0, self.group);
            (x.xkb_state_key_get_utf8)(self.state, code + 8, out.as_mut_ptr().cast::<c_char>(), out.len())
        };
        let text = std::str::from_utf8(out.get(..usize::try_from(n).ok()?)?).ok()?;
        (!text.is_empty() && !text.chars().any(char::is_control)).then(|| text.to_string())
    }
}

/// The desktop told its layout.
pub fn learn(text: &[u8]) { *KEYS.lock().unwrap() = Keys::new(text) }

/// Another layout, or another lock key.
pub fn switched(locked: u32, group: u32) { if let Some(k) = KEYS.lock().unwrap().as_mut() { (k.locked, k.group) = (locked, group) } }

/// What the key writes with AltGr, if that is something of its own.
pub fn text(code: u32, shift: bool) -> Option<String> {
    let keys = KEYS.lock().unwrap();
    let k = keys.as_ref()?;
    let text = k.text(code, shift, true)?;
    (k.text(code, shift, false).as_ref() != Some(&text)).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_turkish_keyboard() {
        // The layouts of the system, put together by the tool that belongs to them.
        let make = |layout: &str| std::process::Command::new("xkbcli").args(["compile-keymap", "--layout", layout]).output().ok().filter(|o| o.status.success()).map(|o| o.stdout);
        let Some(map) = make("us,tr") else { return eprintln!("xkbcli is not installed, so this was not checked") };
        let mut k = Keys::new(&map).unwrap();
        // The American one has nothing there.
        assert_eq!((k.text(16, false, false), k.text(16, false, true)), (Some("q".into()), Some("q".into())));
        k.group = 1;
        assert_eq!((k.text(16, false, false), k.text(16, false, true)), (Some("q".into()), Some("@".into())));
        assert_eq!(k.text(18, false, true), Some("€".into()));
        assert!(Keys::new(b"nonsense").is_none());
    }
}

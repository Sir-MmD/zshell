//! Windows that belong to each other, the lamps of the keyboard, and the mouse.

use objc2::rc::Retained;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSView, NSWindow, NSWindowOrderingMode};
use objc2_foundation::NSPoint;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::winit_030::winit::platform::macos::{OptionAsAlt, WindowExtMacOS};
use slint::winit_030::{WinitWindowAccessor, winit::window::Window};

/// The view in the window as a number.
pub fn address_of(w: &Window) -> Option<usize> { match w.window_handle().ok()?.as_raw() { RawWindowHandle::AppKit(h) => Some(h.ns_view.as_ptr() as usize), _ => None } }
pub fn address(w: &slint::Window) -> Option<usize> { w.with_winit_window(address_of).flatten() }

fn view(w: &slint::Window) -> Option<Retained<NSView>> {
    // SAFETY: the window library keeps the view alive while the window is borrowed, and this holds on to it after that.
    unsafe { Retained::retain(address(w)? as *mut NSView) }
}
fn handle(w: &slint::Window) -> Option<Retained<NSWindow>> { view(w)?.window() }

/// Puts `child` above `parent`, in its middle. False when one of them is not there yet.
pub fn adopt(parent: &slint::Window, child: &slint::Window) -> bool {
    let (Some(parent), Some(child)) = (handle(parent), handle(child)) else { return false };
    let (p, c) = (parent.frame(), child.frame());
    child.setFrameOrigin(NSPoint::new(p.origin.x + (p.size.width - c.size.width) / 2.0, p.origin.y + (p.size.height - c.size.height) / 2.0));
    // SAFETY: both windows are alive, and neither is above itself, since a dialog is always newer than its window.
    unsafe { parent.addChildWindow_ordered(&child, NSWindowOrderingMode::Above) };
    true
}

pub fn ready(w: &slint::Window) -> bool { handle(w).is_some() }
/// Windows have no icon of their own here. The Dock shows the one of the program, see `bar::start`.
pub fn dress(_: &slint::Window, _files: bool) -> bool { true }
/// Whether windows can be put above each other this way.
pub fn possible(_: &slint::Window) -> bool { true }

/// The Caps Lock lamp. Apple's keyboards have no Num Lock, their number pad always writes numbers.
pub fn lamps() -> (bool, bool) { (NSEvent::modifierFlags_class().contains(NSEventModifierFlags::CapsLock), true) }

/// Where the mouse is in a window.
pub fn mouse(address: usize) -> Option<(f64, f64)> {
    let main = objc2::MainThreadMarker::new()?;
    let app = objc2_app_kit::NSApplication::sharedApplication(main);
    // A window that is gone is not in this list, so its old address is never used.
    let view = app.windows().iter().filter_map(|w| w.contentView()).find(|v| Retained::as_ptr(v) as usize == address)?;
    let at = view.convertPoint_fromView(view.window()?.mouseLocationOutsideOfEventStream(), None);
    Some((at.x, if view.isFlipped() { at.y } else { view.bounds().size.height - at.y }))
}

/// The left Option key works as Alt. The right one writes the characters macOS has there, unless it is Alt as well.
pub fn option_keys(w: &slint::Window, both: bool) {
    w.with_winit_window(|w| w.set_option_as_alt(if both { OptionAsAlt::Both } else { OptionAsAlt::OnlyLeft }));
}

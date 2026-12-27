//! Makes dialogs belong to the window below them. Slint has no call for this yet, so it is done with
//! the protocol of the desktop: the parent stays below, and the dialog has no entry in the task bar.

use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
use slint::winit_030::WinitWindowAccessor;
use slint::winit_030::winit::platform::wayland::WindowExtWayland;
use std::ffi::c_void;
use wayland_backend::client::{Backend, ObjectId};
use wayland_client::{Connection, Proxy};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;

/// The display and the window as the compositor knows them. `None` on X11, and before the window is on screen.
fn surface(w: &slint::Window) -> Option<(*mut c_void, *mut c_void)> {
    w.with_winit_window(|w| {
        let top = w.xdg_toplevel()?.as_ptr();
        let RawDisplayHandle::Wayland(d) = w.display_handle().ok()?.as_raw() else { return None };
        Some((d.display.as_ptr(), top))
    })
    .flatten()
}

/// Puts `child` above `parent`. False when one of them is not on screen yet.
pub fn adopt(parent: &slint::Window, child: &slint::Window) -> bool {
    let (Some((display, parent)), Some((other, child))) = (surface(parent), surface(child)) else { return false };
    if display != other {
        return true;
    }
    // SAFETY: winit keeps the display and both windows alive while they are borrowed here, and all three
    // pointers come from it. Nothing made from them outlives this function.
    unsafe {
        let connection = Connection::from_backend(Backend::from_foreign_display(display.cast()));
        let object = |p: *mut c_void| {
            let id = ObjectId::from_ptr(XdgToplevel::interface(), p.cast()).ok()?;
            XdgToplevel::from_id(&connection, id).ok()
        };
        if let (Some(parent), Some(child)) = (object(parent), object(child)) {
            child.set_parent(Some(&parent));
            let _ = connection.flush();
        }
    }
    true
}

/// Gives a window the picture of its program for the task bar. False when it is not on screen yet.
pub fn dress(w: &slint::Window, files: bool) -> bool {
    let Some((display, top)) = surface(w) else {
        // Without Wayland it can be set at any time.
        return !possible(w) && w.with_winit_window(|w| w.set_window_icon(super::icon::picture(files))).is_some();
    };
    // SAFETY: as above, the window library keeps both alive while they are used here. What is made for the pictures
    // stays until the end of the program, like the display.
    unsafe {
        let connection = Connection::from_backend(Backend::from_foreign_display(display.cast()));
        let window = ObjectId::from_ptr(XdgToplevel::interface(), top.cast()).ok().and_then(|id| XdgToplevel::from_id(&connection, id).ok());
        if let Some(window) = window {
            super::icon::give(&connection, &window, files);
            let _ = connection.flush();
        }
    }
    w.request_redraw();
    true
}

/// Whether the desktop knows the window already.
pub fn ready(w: &slint::Window) -> bool { surface(w).is_some() }

/// The Caps Lock and Num Lock lamps. Wayland tells a program nothing about them, but the kernel does.
pub fn lamps() -> (bool, bool) {
    let (mut caps, mut num) = (false, false);
    for lamp in std::fs::read_dir("/sys/class/leds").into_iter().flatten().flatten() {
        let name = lamp.file_name();
        let which = match name.to_string_lossy() { n if n.ends_with("::capslock") => &mut caps, n if n.ends_with("::numlock") => &mut num, _ => continue };
        *which |= std::fs::read_to_string(lamp.path().join("brightness")).is_ok_and(|v| v.trim() != "0");
    }
    (caps, num)
}

/// Whether windows can be put above each other this way.
pub fn possible(w: &slint::Window) -> bool {
    w.with_winit_window(|w| matches!(w.display_handle().map(|h| h.as_raw()), Ok(RawDisplayHandle::Wayland(_)))).unwrap_or(false)
}

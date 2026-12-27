//! Windows that belong to each other, the lamps of the keyboard, and the mouse.

use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawWindowHandle};
use slint::winit_030::winit::{dpi::PhysicalSize, platform::windows::{IconExtWindows, WindowExtWindows}, window::{Icon, Window, WindowButtons}};
use slint::winit_030::WinitWindowAccessor;
use windows::Win32::Storage::EnhancedStorage::{PKEY_AppUserModel_ID, PKEY_AppUserModel_RelaunchCommand, PKEY_AppUserModel_RelaunchDisplayNameResource, PKEY_AppUserModel_RelaunchIconResource};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, SHGetPropertyStoreForWindow};
use windows_sys::Win32::Foundation::{HWND, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_CAPITAL, VK_NUMLOCK};
use windows_sys::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GWLP_HWNDPARENT, GetCursorPos, GetWindowLongPtrW, GetWindowRect, SWP_FRAMECHANGED, WS_EX_DLGMODALFRAME, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos};

/// The window as a number.
pub fn address_of(w: &Window) -> Option<usize> { match w.window_handle().ok()?.as_raw() { RawWindowHandle::Win32(h) => Some(h.hwnd.get() as usize), _ => None } }
pub fn address(w: &slint::Window) -> Option<usize> { w.with_winit_window(address_of).flatten() }
fn handle(w: &slint::Window) -> Option<HWND> { address(w).map(|a| a as HWND) }

/// Puts `child` above `parent`, in its middle. False when one of them is not there yet.
pub fn adopt(parent: &slint::Window, child: &slint::Window) -> bool {
    let (Some(parent), Some(owned)) = (handle(parent), handle(child)) else { return false };
    child.with_winit_window(|w| w.set_enabled_buttons(WindowButtons::CLOSE));
    let child = owned;
    // SAFETY: both windows are alive, since they are borrowed here, and the rectangles are on this stack.
    unsafe {
        SetWindowLongPtrW(child, GWLP_HWNDPARENT, parent as isize);
        // Dialogs have no icon in their title.
        SetWindowLongPtrW(child, GWL_EXSTYLE, GetWindowLongPtrW(child, GWL_EXSTYLE) | WS_EX_DLGMODALFRAME as isize);
        let (mut p, mut c): (RECT, RECT) = std::mem::zeroed();
        if GetWindowRect(parent, &mut p) != 0 && GetWindowRect(child, &mut c) != 0 {
            let (x, y) = ((p.left + p.right - (c.right - c.left)) / 2, (p.top + p.bottom - (c.bottom - c.top)) / 2);
            SetWindowPos(child, std::ptr::null_mut(), x.max(0), y.max(0), 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED);
        }
    }
    true
}

pub fn ready(w: &slint::Window) -> bool { handle(w).is_some() }
/// Whether windows can be put above each other this way.
pub fn possible(_: &slint::Window) -> bool { true }

/// Gives a window the icon of its program, in the right size for the title and for the task bar. False when it is not there yet.
pub fn dress(w: &slint::Window, files: bool) -> bool {
    w.with_winit_window(|w| {
        // They are numbered in `packaging/zshell.rc`.
        let icon = |size: f64| {
            let size = (size * w.scale_factor()).round() as u32;
            Icon::from_resource(if files { 2 } else { 1 }, Some(PhysicalSize::new(size, size))).ok()
        };
        if let Some(small) = icon(16.0) { w.set_window_icon(Some(small)) }
        if let Some(large) = icon(32.0) { w.set_taskbar_icon(Some(large)) }
        // Without this the task bar only has a group of its own less, so nobody has to hear of it.
        if let Some(a) = address_of(w) { let _ = group(a, files); }
    })
    .is_some()
}

/// How Windows tells the two programs in this file apart.
pub fn identity(files: bool) -> &'static str { if files { "Zshell.Zftp" } else { "Zshell.Zshell" } }

/// Gives each program a group of its own in the task bar, and tells what to start when somebody pins it there.
fn group(window: usize, files: bool) -> windows::core::Result<()> {
    let me = std::env::current_exe().unwrap_or_default();
    let command = format!("\"{}\"{}", me.display(), if files { " --zftp" } else { "" });
    let picture = format!("{},{}", me.display(), if files { "-2" } else { "-1" });
    // SAFETY: the window is borrowed by the caller, and the values live until the calls are over.
    unsafe {
        let all: IPropertyStore = SHGetPropertyStoreForWindow(windows::Win32::Foundation::HWND(window as *mut _))?;
        for (key, value) in [
            (PKEY_AppUserModel_RelaunchCommand, command.as_str()), (PKEY_AppUserModel_RelaunchDisplayNameResource, if files { "Zftp" } else { "Zshell" }),
            (PKEY_AppUserModel_RelaunchIconResource, picture.as_str()), (PKEY_AppUserModel_ID, identity(files)),
        ] {
            all.SetValue(&key, &PROPVARIANT::from(value))?;
        }
        all.Commit()
    }
}

/// The Caps Lock and Num Lock lamps.
pub fn lamps() -> (bool, bool) {
    // SAFETY: a number goes in and a number comes out.
    let on = |key| unsafe { GetKeyState(i32::from(key)) } & 1 != 0;
    (on(VK_CAPITAL), on(VK_NUMLOCK))
}

/// Where the mouse is in a window, in the pixels of the desktop.
pub fn mouse(address: usize) -> Option<(f64, f64)> {
    let mut at = POINT { x: 0, y: 0 };
    let window = address as HWND;
    // SAFETY: the point is on this stack. A window that is gone makes the second call fail, no more.
    let dpi = unsafe {
        if GetCursorPos(&mut at) == 0 || ScreenToClient(window, &mut at) == 0 { return None }
        windows_sys::Win32::UI::HiDpi::GetDpiForWindow(window)
    };
    let scale = f64::from(dpi.max(96)) / 96.0;
    Some((f64::from(at.x) / scale, f64::from(at.y) / scale))
}

/// The window in front, for dialogs of the system.
pub struct Front(RawWindowHandle);

impl Front {
    pub fn now() -> Option<Front> {
        let window = std::num::NonZeroIsize::new(super::front() as isize)?;
        Some(Front(RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(window))))
    }
}

impl HasWindowHandle for Front {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
        // SAFETY: Windows checks the handle when it is used, so even one of a window that is gone does no harm.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(self.0) })
    }
}

impl HasDisplayHandle for Front {
    fn display_handle(&self) -> Result<raw_window_handle::DisplayHandle<'_>, raw_window_handle::HandleError> { Ok(raw_window_handle::DisplayHandle::windows()) }
}

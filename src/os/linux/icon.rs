//! The picture of a window in the task bar. Wayland takes it from the menu entry of the program, and shows a "W" where
//! there is none. Since a single file has no menu entry before it is installed, the pictures go to the desktop directly.
//! KDE Plasma knows this protocol, for example. Where it is unknown, only the menu entry helps.

use resvg::{tiny_skia, usvg};
use slint::winit_030::winit::window::Icon;
use std::cell::OnceCell;
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, FromRawFd};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_buffer::WlBuffer, wl_registry, wl_shm::{Format, WlShm}, wl_shm_pool::WlShmPool};
use wayland_client::{Connection, Dispatch, QueueHandle, delegate_noop};
use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
use wayland_protocols::xdg::toplevel_icon::v1::client::{xdg_toplevel_icon_manager_v1::XdgToplevelIconManagerV1, xdg_toplevel_icon_v1::XdgToplevelIconV1};

/// Zshell and Zftp, each as a small drawing and a large one.
const DRAWINGS: [[&str; 2]; 2] = [
    [include_str!("../../../ui/icons/session.svg"), include_str!("../../../ui/icons/app.svg")],
    [include_str!("../../../ui/icons/session-files.svg"), include_str!("../../../ui/icons/app-files.svg")],
];
const SIZES: [u32; 8] = [16, 22, 24, 32, 48, 64, 128, 256];

struct Nobody;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Nobody {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(Nobody: ignore WlShm);
delegate_noop!(Nobody: ignore WlBuffer);
delegate_noop!(Nobody: ignore XdgToplevelIconManagerV1);
delegate_noop!(Nobody: WlShmPool);
delegate_noop!(Nobody: XdgToplevelIconV1);

struct Icons { manager: XdgToplevelIconManagerV1, both: [XdgToplevelIconV1; 2], _pixels: Vec<WlBuffer> }

fn draw(svg: &str, size: u32) -> Option<tiny_skia::Pixmap> {
    let tree = usvg::Tree::from_str(svg, &usvg::Options::default()).ok()?;
    let mut map = tiny_skia::Pixmap::new(size, size)?;
    let scale = size as f32 / tree.size().width();
    resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut map.as_mut());
    Some(map)
}

/// The same as pixels in the order Wayland wants them: blue, green, red, opacity.
fn pixels(svg: &str, size: u32) -> Option<Vec<u8>> {
    let mut out = draw(svg, size)?.take();
    for p in out.as_chunks_mut::<4>().0 { p.swap(0, 2) }
    Some(out)
}

/// For X11, where the window library passes it on.
pub fn picture(files: bool) -> Option<Icon> {
    let map = draw(DRAWINGS[files as usize][1], 64)?;
    let bytes = map.pixels().iter().flat_map(|p| { let c = p.demultiply(); [c.red(), c.green(), c.blue(), c.alpha()] }).collect();
    Icon::from_rgba(bytes, 64, 64).ok()
}

impl Icons {
    fn new(connection: &Connection) -> Option<Icons> {
        let (globals, queue) = registry_queue_init::<Nobody>(connection).ok()?;
        let me = queue.handle();
        let manager: XdgToplevelIconManagerV1 = globals.bind(&me, 1..=1, ()).ok()?;
        let shared: WlShm = globals.bind(&me, 1..=1, ()).ok()?;
        let mut all = vec![];
        let mut make = |[small, large]: [&str; 2]| {
            let drawn: Vec<(u32, Vec<u8>)> = SIZES.iter().filter_map(|&s| Some((s, pixels(if s <= 24 { small } else { large }, s)?))).collect();
            // SAFETY: the name ends with a zero, and the file that comes back belongs to nobody else.
            let mut memory = unsafe {
                let fd = libc::memfd_create(c"zshell-icon".as_ptr(), libc::MFD_CLOEXEC);
                if fd < 0 { return None }
                File::from_raw_fd(fd)
            };
            for (_, p) in &drawn { memory.write_all(p).ok()? }
            let pool = shared.create_pool(memory.as_fd(), drawn.iter().map(|d| d.1.len() as i32).sum(), &me, ());
            let icon = manager.create_icon(&me, ());
            let mut at = 0;
            for (size, p) in &drawn {
                let size = *size as i32;
                let buffer = pool.create_buffer(at, size, size, size * 4, Format::Argb8888, &me, ());
                icon.add_buffer(&buffer, 1);
                all.push(buffer);
                at += p.len() as i32;
            }
            pool.destroy();
            Some(icon)
        };
        let both = [make(DRAWINGS[0])?, make(DRAWINGS[1])?];
        Some(Icons { manager, both, _pixels: all })
    }
}

thread_local! {
    /// They stay until the program ends, when the desktop throws them away by itself.
    static ICONS: OnceCell<Option<&'static Icons>> = const { OnceCell::new() };
}

/// Gives a window its picture, which shows up with the next thing drawn in it.
pub fn give(connection: &Connection, window: &XdgToplevel, files: bool) {
    let icons = ICONS.with(|i| *i.get_or_init(|| Icons::new(connection).map(|i| &*Box::leak(Box::new(i)))));
    if let Some(i) = icons { i.manager.set_icon(window, Some(&i.both[files as usize])) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawings_become_pixels() {
        for svg in DRAWINGS.as_flattened() {
            for size in SIZES {
                let p = pixels(svg, size).unwrap();
                assert_eq!(p.len(), (size * size * 4) as usize);
                // The corner is round, and the middle of the upper edge belongs to the tile.
                let at = |x: u32, y: u32| p[((y * size + x) * 4 + 3) as usize];
                assert!(at(0, 0) < 128 && at(size / 2, 1) > 200, "{size}");
            }
        }
        assert!(pixels("no drawing", 16).is_none());
    }
}

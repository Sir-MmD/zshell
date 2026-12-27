//! Files that another program drags onto our windows. The window library passes such drags on under X11
//! only, so on Wayland a thread of its own listens for them on the connection of the windows. The same
//! thread learns the layout of the keyboard, for `altgr`.

use crate::os::Step;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use slint::winit_030::WinitWindowAccessor;
use std::ffi::c_void;
use std::io::{Read, Write};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::os::unix::{ffi::OsStringExt, net::UnixStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use wayland_backend::client::Backend;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_data_device::{self, WlDataDevice}, wl_data_device_manager::{DndAction, WlDataDeviceManager}, wl_data_offer::{self, WlDataOffer}, wl_keyboard::{self, WlKeyboard}, wl_registry::WlRegistry, wl_seat::{self, WlSeat}};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child};

const LIST: &str = "text/uri-list";

/// The address of a window, as `Step::In` names it.
pub fn address(w: &slint::Window) -> Option<usize> { handles(w).map(|h| h.1) }

fn handles(w: &slint::Window) -> Option<(*mut c_void, usize)> {
    w.with_winit_window(|w| match (w.display_handle().ok()?.as_raw(), w.window_handle().ok()?.as_raw()) {
        (RawDisplayHandle::Wayland(d), RawWindowHandle::Wayland(s)) => Some((d.display.as_ptr(), s.surface.as_ptr() as usize)),
        _ => None,
    })
    .flatten()
}

/// Looks at what happens to a window. Under X11 the window library tells of files, one after the other.
pub fn event(owner: crate::app::Owner, _: &slint::winit_030::winit::window::Window, event: &slint::winit_030::winit::event::WindowEvent) {
    if let slint::winit_030::winit::event::WindowEvent::DroppedFile(file) = event { crate::app::file_dropped(owner, file.clone()) }
}

/// Listens until it is dropped.
pub struct Listener { talk: Option<UnixStream>, thread: Option<std::thread::JoinHandle<()>> }

impl Listener {
    /// `None` without Wayland, and before the window is on screen.
    pub fn new(w: &slint::Window, tell: impl Fn(Step) + Send + 'static) -> Option<Listener> {
        let (display, _) = handles(w)?;
        // SAFETY: the display belongs to the event loop, which outlives this listener: the thread is waited for
        // when it is dropped, and that happens before the loop goes away.
        let connection = Connection::from_backend(unsafe { Backend::from_foreign_display(display.cast()) });
        let (talk, ears) = UnixStream::pair().ok()?;
        let thread = std::thread::Builder::new().name("drops".into()).spawn(move || { let _ = listen(&connection, ears, Box::new(tell)); }).ok()?;
        Some(Listener { talk: Some(talk), thread: Some(thread) })
    }

    /// Whether files may be let go where they are now.
    pub fn answer(&self, welcome: bool) {
        if let Some(mut t) = self.talk.as_ref() { let _ = t.write_all(&[welcome as u8]); }
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.talk.take();
        if let Some(t) = self.thread.take() { let _ = t.join(); }
    }
}

type Tell = Box<dyn Fn(Step) + Send>;

struct Guest { offer: WlDataOffer, serial: u32, files: Vec<PathBuf>, has_files: bool, welcome: bool, copies: bool }

struct State { connection: Connection, tell: Tell, offers: Vec<(WlDataOffer, Vec<String>)>, guest: Option<Guest>, has_keyboard: bool }

fn listen(connection: &Connection, mut ears: UnixStream, tell: Tell) -> Result<(), Box<dyn std::error::Error>> {
    let (globals, mut queue) = registry_queue_init::<State>(connection)?;
    let me = queue.handle();
    let manager: WlDataDeviceManager = globals.bind(&me, 1..=3, ())?;
    let seat: WlSeat = globals.bind(&me, 1..=3, ())?;
    let device = manager.get_data_device(&seat, &me, ());
    let mut keyboard = None;
    let mut state = State { connection: connection.clone(), tell, offers: vec![], guest: None, has_keyboard: false };
    loop {
        queue.dispatch_pending(&mut state)?;
        if state.has_keyboard && keyboard.is_none() { keyboard = Some(seat.get_keyboard(&me, ())) }
        connection.flush()?;
        let Some(guard) = connection.prepare_read() else { continue };
        let (there, here) = ready(guard.connection_fd().as_raw_fd(), Some(ears.as_raw_fd()), None);
        if there {
            match guard.read() {
                Err(wayland_backend::client::WaylandError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                other => { other?; }
            }
        } else {
            drop(guard);
        }
        if here {
            let mut said = [0; 64];
            match ears.read(&mut said)? {
                0 => break,
                n => state.welcome(said[n - 1] != 0),
            }
        }
    }
    if device.version() >= 2 { device.release() }
    if let Some(k) = keyboard.filter(|k| k.version() >= 3) { k.release() }
    connection.flush()?;
    Ok(())
}

/// Waits for one of two things to have something to read.
fn ready(a: i32, b: Option<i32>, most: Option<Duration>) -> (bool, bool) {
    let mut all = [libc::pollfd { fd: a, events: libc::POLLIN, revents: 0 }, libc::pollfd { fd: b.unwrap_or(-1), events: libc::POLLIN, revents: 0 }];
    // SAFETY: the array is valid for its two entries.
    let n = unsafe { libc::poll(all.as_mut_ptr(), 2, most.map_or(-1, |m| m.as_millis() as i32)) };
    if n < 1 { (false, false) } else { (all[0].revents != 0, all[1].revents != 0) }
}

impl State {
    fn welcome(&mut self, yes: bool) {
        let Some(g) = &mut self.guest else { return };
        let yes = yes && g.has_files;
        if g.welcome == yes { return }
        g.welcome = yes;
        g.offer.accept(g.serial, yes.then(|| LIST.to_string()));
        if g.offer.version() >= 3 {
            let how = if yes { DndAction::Copy } else { DndAction::None };
            g.offer.set_actions(how, how);
        }
    }

    /// The files of an offer. Gives up after a while: the other program may be stuck.
    fn files(&self, offer: &WlDataOffer, most: Duration) -> Vec<PathBuf> {
        let Ok((mut out, into)) = std::io::pipe().map(|(r, w)| (std::fs::File::from(OwnedFd::from(r)), OwnedFd::from(w))) else { return vec![] };
        offer.receive(LIST.into(), into.as_fd());
        drop(into);
        if self.connection.flush().is_err() { return vec![] }
        let (end, mut text) = (Instant::now() + most, vec![]);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || !ready(out.as_raw_fd(), None, Some(left)).0 { return vec![] }
            let mut part = [0; 8192];
            match out.read(&mut part) {
                Ok(0) => return paths(&text),
                Ok(n) if text.len() < 16 << 20 => text.extend_from_slice(&part[..n]),
                _ => return vec![],
            }
        }
    }
}

/// The files in a list of addresses. Things that are not on this computer are left out.
fn paths(list: &[u8]) -> Vec<PathBuf> {
    let line = |l: &[u8]| {
        let l = l.strip_suffix(b"\r").unwrap_or(l).strip_prefix(b"file:")?;
        // `file:/a`, `file:///a` and `file://this-computer/a` all happen.
        let l = match l.strip_prefix(b"//") { Some(rest) => &rest[rest.iter().position(|c| *c == b'/')?..], None => l };
        let (mut name, mut i) = (vec![], 0);
        while i < l.len() {
            let code = (l[i] == b'%').then(|| l.get(i + 1..i + 3)).flatten().and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok());
            name.push(code.unwrap_or(l[i]));
            i += if code.is_some() { 3 } else { 1 };
        }
        (name.first() == Some(&b'/') && !name.contains(&0)).then(|| PathBuf::from(std::ffi::OsString::from_vec(name)))
    };
    list.split(|c| *c == b'\n').filter_map(line).collect()
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(state: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use wl_data_device::Event::*;
        match event {
            DataOffer { id } => state.offers.push((id, vec![])),
            Enter { serial, surface, x, y, id: Some(offer) } => {
                let kinds = state.offers.iter().find(|o| o.0 == offer).map(|o| o.1.clone()).unwrap_or_default();
                let has_files = kinds.iter().any(|k| k == LIST);
                let files = if has_files { state.files(&offer, Duration::from_millis(400)) } else { vec![] };
                state.guest = Some(Guest { offer, serial, files: files.clone(), has_files, welcome: false, copies: false });
                if has_files {
                    (state.tell)(Step::In(surface.id().as_ptr() as usize, files));
                    (state.tell)(Step::At(x, y));
                }
            }
            Motion { x, y, .. } if state.guest.as_ref().is_some_and(|g| g.has_files) => (state.tell)(Step::At(x, y)),
            Leave => {
                // Also comes after files were let go, and then it means nothing.
                if let Some(g) = state.guest.take() {
                    state.forget(&g.offer);
                    (state.tell)(Step::Out);
                }
            }
            Drop => {
                let Some(g) = state.guest.take() else { return };
                let files = if !g.welcome { vec![] } else if g.files.is_empty() { state.files(&g.offer, Duration::from_secs(5)) } else { g.files };
                // Saying "finished" without anything accepted would be an error of ours.
                if g.offer.version() >= 3 && g.welcome && g.copies { g.offer.finish() }
                state.forget(&g.offer);
                (state.tell)(if files.is_empty() { Step::Out } else { Step::Dropped(files) });
            }
            // The clipboard is somebody else's business.
            Selection { id } => {
                let old: Vec<WlDataOffer> = state.offers.iter().map(|o| o.0.clone()).filter(|o| Some(o) != id.as_ref() && state.guest.as_ref().is_none_or(|g| g.offer != *o)).collect();
                old.iter().for_each(|o| state.forget(o));
            }
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl State {
    fn forget(&mut self, offer: &WlDataOffer) {
        self.offers.retain(|o| o.0 != *offer);
        offer.destroy();
    }
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(state: &mut Self, offer: &WlDataOffer, event: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => if let Some(o) = state.offers.iter_mut().find(|o| o.0 == *offer) { o.1.push(mime_type) },
            wl_data_offer::Event::Action { dnd_action } => if let Some(g) = state.guest.as_mut().filter(|g| g.offer == *offer) {
                g.copies = dnd_action.into_result().is_ok_and(|a| a.contains(DndAction::Copy));
            },
            _ => {}
        }
    }
}

impl Dispatch<WlRegistry, GlobalListContents> for State {
    fn event(_: &mut Self, _: &WlRegistry, _: <WlRegistry as Proxy>::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<WlSeat, ()> for State {
    fn event(state: &mut Self, _: &WlSeat, event: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities } = event { state.has_keyboard |= capabilities.into_result().is_ok_and(|c| c.contains(wl_seat::Capability::Keyboard)) }
    }
}
impl Dispatch<WlKeyboard, ()> for State {
    fn event(_: &mut Self, _: &WlKeyboard, event: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_keyboard::Event::Keymap { fd, size, .. } => {
                // Others read the same file, so its place must stay where it is.
                let mut text = vec![0; size as usize];
                if std::os::unix::fs::FileExt::read_exact_at(&std::fs::File::from(fd), &mut text, 0).is_ok() { super::altgr::learn(&text) }
            }
            wl_keyboard::Event::Modifiers { mods_locked, group, .. } => super::altgr::switched(mods_locked, group),
            _ => {}
        }
    }
}
delegate_noop!(State: ignore WlDataDeviceManager);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists() {
        let list = b"# copied\r\nfile:///home/ann/a%20b.txt\r\nhttps://example.org/x\r\nfile://box/etc/hosts\nfile:/tmp/%C5%9Feker%zz\nfile:nothing\n";
        assert_eq!(paths(list), ["/home/ann/a b.txt", "/etc/hosts", "/tmp/şeker%zz"].map(PathBuf::from));
        assert!(paths(b"").is_empty());
    }
}

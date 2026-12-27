//! Files that another program drags onto our windows, on Windows and macOS. The window library tells of one file
//! after the other and not where they are, so this collects them and asks the mouse.

use super::{Step, window};
use slint::winit_030::winit::{event::WindowEvent, window::Window};
use slint::{Timer, TimerMode};
use std::cell::RefCell;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Default)]
struct Guest { tell: Option<Box<dyn Fn(Step)>>, over: Option<usize>, files: Vec<PathBuf>, dropped: Vec<PathBuf>, soon: Timer, follow: Timer }

thread_local! {
    static GUEST: RefCell<Guest> = RefCell::default();
}

fn say(step: Step) {
    // The answer may come back here, so nothing is borrowed during the call.
    let tell = GUEST.with(|g| g.borrow_mut().tell.take());
    if let Some(t) = &tell { t(step) }
    GUEST.with(|g| g.borrow_mut().tell = tell);
}

pub use window::address;

/// Listens until it is dropped.
pub struct Listener;

impl Listener {
    pub fn new(_: &slint::Window, tell: impl Fn(Step) + Send + 'static) -> Option<Listener> {
        GUEST.with(|g| g.borrow_mut().tell = Some(Box::new(tell)));
        Some(Listener)
    }

    /// The window library welcomes every file. What cannot be used is left alone afterwards.
    pub fn answer(&self, _welcome: bool) {}
}

impl Drop for Listener {
    fn drop(&mut self) { GUEST.with(|g| *g.borrow_mut() = Guest::default()) }
}

/// Looks at what happens to a window.
pub fn event(_: crate::app::Owner, w: &Window, event: &WindowEvent) {
    let Some(address) = window::address_of(w) else { return };
    GUEST.with(|g| {
        let mut g = g.borrow_mut();
        match event {
            WindowEvent::HoveredFile(file) => {
                if g.over != Some(address) { (g.over, g.files) = (Some(address), vec![]) }
                g.files.push(file.clone());
                // The others come right behind this one.
                g.soon.start(TimerMode::SingleShot, Duration::ZERO, move || {
                    let files = GUEST.with(|g| g.borrow().files.clone());
                    say(Step::In(address, files));
                });
                g.follow.start(TimerMode::Repeated, Duration::from_millis(30), move || if let Some((x, y)) = window::mouse(address) { say(Step::At(x, y)) });
            }
            WindowEvent::HoveredFileCancelled => {
                (g.over, g.files) = (None, vec![]);
                g.follow.stop();
                g.soon.start(TimerMode::SingleShot, Duration::ZERO, || say(Step::Out));
            }
            WindowEvent::DroppedFile(file) => {
                g.dropped.push(file.clone());
                (g.over, g.files) = (None, vec![]);
                g.follow.stop();
                g.soon.start(TimerMode::SingleShot, Duration::ZERO, move || {
                    if let Some((x, y)) = window::mouse(address) { say(Step::At(x, y)) }
                    let files = GUEST.with(|g| std::mem::take(&mut g.borrow_mut().dropped));
                    say(Step::Dropped(files));
                });
            }
            _ => {}
        }
    });
}

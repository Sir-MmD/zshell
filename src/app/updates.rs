//! Newer versions: the word about them at the start, the window that gets one, and the start after it.

use super::*;
use crate::os::Renewed;
use crate::update::{self, Release};
use std::sync::atomic::{AtomicBool, Ordering};

/// Says that a window was opened out of a running program. That one has asked for updates already.
pub const ANOTHER: &str = "--another";
/// What the update window does. The numbers are the ones in ui/dialogs.slint.
const ASKS: i32 = 0;
const FETCHES: i32 = 1;
const CHANGES: i32 = 2;
const READY: i32 = 3;

/// Work that keeps a thread busy, away from the windows.
async fn aside<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|e| Err(e.to_string()))
}

/// Fetches a newer version and puts it in the place of this one. `changes` runs between the two.
fn renew(file: &update::Asset, stop: &AtomicBool, told: impl Fn(u64), changes: impl FnOnce()) -> Result<Renewed, String> {
    let folder = std::env::temp_dir().join(format!("zshell-update-{}", store::new_uid()));
    os::files::private_folder(&folder).map_err(|e| format!("Could not write to {}: {e}", folder.display()))?;
    let done = update::fetch(file, &folder, stop, told).and_then(|at| {
        changes();
        os::install::renew(&at).map_err(|e| format!("{} could not be replaced: {e}", os::program().display()))
    });
    // An installer that shows its own window still needs the file.
    if done != Ok(Renewed::Handed) { let _ = std::fs::remove_dir_all(&folder); }
    done
}

impl App {
    /// At the start. Nobody hears anything unless there is a newer version.
    pub fn greet_update(self: &Rc<Self>, owner: Owner) {
        #[cfg(windows)]
        os::install::sweep();
        if std::env::args().any(|a| a == ANOTHER) || !self.prefs(|p| p.on("update.at-start")) { return }
        // The Sessions window opens first, so that this one is not hidden behind it.
        Timer::single_shot(Duration::from_millis(1500), move || if let Some(a) = app() {
            a.wait_for(aside(update::look), move |a, found| match found {
                Ok(new) if new.is_newer() => a.offer(owner, new),
                // Without a connection to the internet, say, there is nothing to tell either.
                _ => {}
            });
        });
    }

    /// Shows the window as soon as it disturbs nobody, who may be typing a password just now.
    fn offer(self: &Rc<Self>, owner: Owner, new: Release) {
        if self.offered.get() || !self.open[owner as usize].get() { return }
        if self.is_locked() || !self.only_sessions() {
            return Timer::single_shot(Duration::from_secs(1), move || if let Some(a) = app() { a.offer(owner, new) });
        }
        self.update_window(owner, new, true);
    }

    /// Somebody asked, so there is always an answer.
    pub fn check_updates(self: &Rc<Self>, owner: Owner) {
        self.say(owner, "Looking for a new version...");
        self.wait_for(aside(update::look), move |a, found| {
            a.say(owner, "");
            match found {
                Ok(new) if new.is_newer() => a.update_window(owner, new, false),
                Ok(_) => a.tell(owner, 2, "There is no newer version.", &format!("You have version {}, which is the latest one.", update::NOW)),
                Err(e) => a.tell(owner, 1, "Could not look for a new version.", &e),
            }
        });
    }

    fn update_window(self: &Rc<Self>, owner: Owner, new: Release, at_start: bool) {
        self.offered.set(true);
        let d = Rc::new(UpdateWindow::new().expect("a dialog"));
        d.set_files(owner == Owner::Files);
        d.set_version(new.version.as_str().into());
        d.set_now(update::NOW.into());
        d.set_notes(if new.notes.is_empty() { "The page of this version says more.".into() } else { new.notes.as_str().into() });
        d.set_can(new.file.is_some());
        d.set_at_start(at_start);
        let stop = Arc::new(AtomicBool::new(false));
        let id = self.open_sheet(owner, d.clone(), { let stop = stop.clone(); move |_| stop.store(true, Ordering::Relaxed) });
        d.on_hush(move |on| if let Some(a) = app() { a.change_preference(owner, "update.at-start", !on) });
        let page = new.page.clone();
        d.on_visit(move || if let Some(a) = app() { a.open_with_desktop(owner, &page) });
        d.on_restart(move || if let Some(a) = app() { a.restart(owner) });
        let weak = d.as_weak();
        d.on_get(move || {
            let (Some(a), Some(d), Some(file)) = (app(), weak.upgrade(), new.file.clone()) else { return };
            stop.store(false, Ordering::Relaxed);
            d.set_notice("".into());
            d.set_part(0.0);
            d.set_amount("Connecting...".into());
            d.set_stage(FETCHES);
            let (size, stop) = (file.size.max(1), stop.clone());
            let megabytes = |n: u64| format!("{:.1}", n as f64 / 1e6);
            let told = { let weak = weak.clone(); move |have: u64| {
                let amount = format!("{} of {} MB", megabytes(have), megabytes(size));
                let _ = weak.upgrade_in_event_loop(move |d| { d.set_part((have as f64 / size as f64) as f32); d.set_amount(amount.into()) });
            } };
            let changes = { let weak = weak.clone(); move || { let _ = weak.upgrade_in_event_loop(|d| { d.set_part(1.0); d.set_stage(CHANGES) }); } };
            let (weak, version) = (weak.clone(), new.version.clone());
            a.wait_for(aside(move || renew(&file, &stop, told, changes)), move |a, done| {
                // The window may be closed by now.
                let there = a.sheets.borrow().iter().any(|s| s.id == id);
                match (done, weak.upgrade().filter(|_| there)) {
                    (Ok(Renewed::Done), Some(d)) => d.set_stage(READY),
                    (Ok(Renewed::Done), None) => a.say(owner, &format!("Version {version} is installed. The next start uses it.")),
                    (Ok(Renewed::Handed), _) => { a.close_sheet(id); a.say(owner, "The installer has opened a window of its own.") }
                    (Err(e), Some(d)) => { d.set_stage(ASKS); d.set_notice(e.into()) }
                    (Err(e), None) => if !e.is_empty() { a.say(owner, &e) },
                }
            });
        });
    }

    /// Ends everything and starts the program again, which is the newer one by then.
    fn restart(self: &Rc<Self>, owner: Owner) {
        let connections = self.shell.borrow().all().filter(|p| p.connected()).count() + self.desk.borrow().tabs().filter(|t| !t.is_local() && t.state == 1).count();
        let transfers = self.desk.borrow().queue.active();
        let go = |a: &Rc<App>| {
            let open = [Owner::Shell, Owner::Files].map(|o| (o, a.open[o as usize].get()));
            a.again.set(Some(!open[0].1));
            for (owner, _) in open.into_iter().filter(|(_, on)| *on) { a.window_gone(owner) }
        };
        let note = match (transfers, connections) {
            (0, 0) => return go(self),
            (0, n) => shell::still_open(n),
            (1, _) => "One transfer is not finished. It will be stopped.".into(),
            (n, _) => format!("{n} transfers are not finished. They will be stopped."),
        };
        self.confirm(owner, "Restart now?", &note, &["Restart"], move |a, _| go(a));
    }
}

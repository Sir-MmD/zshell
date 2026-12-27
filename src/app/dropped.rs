//! Files from other programs, dropped onto a terminal or into a folder of Zftp.

use super::*;
use crate::os::{Step, drops::Listener};
use crate::modem::Kind;
use crate::remote::{Entry, Kind as FileKind, Place, Raw};
use std::path::PathBuf;

/// Where a drag from outside comes from, in the place of the number of a side.
pub const OUTSIDE: i32 = 1_000_000;

/// The drag over one of our windows.
#[derive(Default)]
pub struct Guest { owner: Option<Owner>, files: Vec<PathBuf>, listener: Option<Listener>, tried: bool }

/// Files as an upload needs them: where each one is, and what it is.
pub fn entries(files: &[PathBuf]) -> Vec<(Raw, Entry)> {
    files.iter().filter_map(|f| {
        let (path, m) = (Raw::from_path(f), std::fs::metadata(f).ok()?);
        let kind = if m.is_dir() { FileKind::Folder } else { FileKind::File };
        Some((path.clone(), Entry { name: path.name(), kind, size: m.len(), modified: 0, mode: None, owner: String::new() }))
    }).collect()
}

fn title(files: &[PathBuf]) -> String {
    match files { [] => "Files".into(), [one] => one.file_name().unwrap_or_default().to_string_lossy().into_owned(), all => format!("{} files", all.len()) }
}

/// A path as a shell takes it.
fn quoted(path: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "/._-+,@%=:".contains(c);
    if !path.is_empty() && path.chars().all(plain) { path.into() } else { format!("'{}'", path.replace('\'', "'\\''")) }
}

impl App {
    /// Begins to listen, as soon as a window is there.
    pub fn listen_for_files(self: &Rc<Self>) {
        let owner = if self.open[0].get() { Owner::Shell } else { Owner::Files };
        let window = self.main_window(owner);
        if self.guest.borrow().tried || !crate::window::is_there(window) { return }
        let listener = Listener::new(window, |step| later(move |a| a.dragged(step)));
        let mut g = self.guest.borrow_mut();
        (g.listener, g.tried) = (listener, true);
    }

    /// Before the event loop ends.
    pub fn stop_listening(&self) { let _gone = self.guest.borrow_mut().listener.take(); }

    fn dragged(self: &Rc<Self>, step: Step) {
        match step {
            Step::In(address, files) => {
                let owner = [Owner::Shell, Owner::Files].into_iter().find(|o| self.open[*o as usize].get() && os::drops::address(self.main_window(*o)) == Some(address));
                let busy = self.is_locked() || match owner { Some(Owner::Shell) => self.ui.global::<Ui>().get_blocked(), Some(Owner::Files) => self.files.global::<Fui>().get_blocked(), None => true };
                let mut g = self.guest.borrow_mut();
                if let Some(l) = &g.listener { l.answer(!busy) }
                g.owner = owner.filter(|_| !busy);
                g.files = files;
                let text = title(&g.files);
                match g.owner {
                    Some(Owner::Shell) => { let u = self.ui.global::<Ui>(); u.set_drag_text(text.into()); u.set_drag_x(-1.0); }
                    Some(Owner::Files) => { let f = self.files.global::<Fui>(); f.set_drag_text(text.into()); f.set_drag_x(-1.0); f.set_dragging(OUTSIDE); }
                    None => {}
                }
            }
            Step::At(x, y) => {
                let Some(owner) = self.guest.borrow().owner else { return };
                // The desktop and the window may have different ideas of how big a pixel is.
                let w = self.main_window(owner);
                let scale = crate::window::scale(w) / w.scale_factor();
                let (x, y) = (x as f32 * scale, y as f32 * scale);
                match owner {
                    Owner::Shell => { let u = self.ui.global::<Ui>(); u.set_drag_x(x); u.set_drag_y(y); u.set_dragging(true); }
                    Owner::Files => { let f = self.files.global::<Fui>(); f.set_drag_x(x); f.set_drag_y(y); }
                }
            }
            Step::Out => self.drag_ends(None),
            Step::Dropped(files) => self.drag_ends(Some(files)),
        }
    }

    /// The files stay known: the panes tell afterwards which of them was below.
    fn drag_ends(self: &Rc<Self>, files: Option<Vec<PathBuf>>) {
        let owner = { let mut g = self.guest.borrow_mut(); let done = files.is_some(); g.files = files.unwrap_or_default(); g.owner.take().map(|o| (o, done)) };
        let (u, f) = (self.ui.global::<Ui>(), self.files.global::<Fui>());
        match owner {
            Some((Owner::Shell, done)) => { u.set_dragging(false); if done { u.set_dropped(u.get_dropped() + 1) } }
            Some((Owner::Files, done)) => { f.set_dragging(-1); if done { f.set_drop_from(OUTSIDE); f.set_dropped(f.get_dropped() + 1) } }
            None => {}
        }
    }

    /// X11 tells of one file after the other, and not where.
    #[cfg(target_os = "linux")]
    pub fn dropped_on_window(self: &Rc<Self>, owner: Owner, file: PathBuf) {
        let mut g = self.guest.borrow_mut();
        g.files.push(file);
        if g.files.len() > 1 { return }
        Timer::single_shot(Duration::from_millis(60), move || if let Some(a) = app() {
            if a.is_locked() { a.guest.borrow_mut().files.clear(); return }
            match owner {
                Owner::Shell => { let id = a.shell.borrow().focused().map(|p| p.id); if let Some(id) = id { a.dropped_on_pane(id) } }
                Owner::Files => { let side = a.desk.borrow().focus; let files = a.dropped_files(); a.dropped_on_side(side, None, files) }
            }
        });
    }

    pub fn dropped_files(&self) -> Vec<PathBuf> { std::mem::take(&mut self.guest.borrow_mut().files) }

    /// Copies or uploads files into the folder of a side, or into `inside`, a folder in it.
    pub fn dropped_on_side(self: &Rc<Self>, side: i32, inside: Option<Raw>, files: Vec<PathBuf>) {
        let Some((_, place, folder, _)) = self.handles(side) else { return self.say(Owner::Files, "This tab is not connected.") };
        let folder = inside.map_or(folder.clone(), |n| folder.join(&n));
        let (batch, up) = (self.new_batch(), !place.is_local());
        for (from, e) in entries(&files) {
            let to = folder.join(&e.name);
            if !up && (from == to || to.0.starts_with(&[&from.0[..], b"/"].concat())) { self.say(Owner::Files, &format!("{} is there already.", e.name)); continue }
            let job = self.add_job(Place::Local, from, place.clone(), to, &e, up, None);
            self.job(job, |j| j.batch = batch);
        }
        self.pump();
    }

    /// What would happen with files on this terminal.
    pub fn drop_note(&self, id: i32) -> String {
        let st = self.shell.borrow();
        let Some(p) = st.pane(id) else { return String::new() };
        match (p.process.is_some(), p.connected()) {
            (true, _) => "Paste the path".into(),
            (_, false) => "Not connected".into(),
            _ => format!("Upload with {}", way(&p.session, p.plan.is_some())),
        }
    }

    pub fn dropped_on_pane(self: &Rc<Self>, id: i32) {
        const ME: Owner = Owner::Shell;
        let files = self.dropped_files();
        let Some((session, typed, here, ssh, open, screen)) = self.shell.borrow().pane(id).map(|p| (p.session.clone(), p.typed.clone(), p.process.is_some(), p.plan.is_some(), p.connected(), p.screen.clone())) else { return };
        if files.is_empty() { return }
        self.ui.global::<Ui>().set_grab(self.ui.global::<Ui>().get_grab() + 1);
        if here {
            let text: Vec<String> = files.iter().map(|f| quoted(&f.to_string_lossy())).collect();
            return screen.paste(&(text.join(" ") + " "));
        }
        if !open { return self.say(ME, "This terminal is not connected.") }
        match way(&session, ssh) {
            "ZMODEM" => self.modem_send(id, &screen, Kind::Z, files),
            "YMODEM" => self.modem_send(id, &screen, Kind::Y, files),
            "XMODEM" if files.len() > 1 => self.say(ME, "XMODEM sends one file at a time."),
            "XMODEM" => self.modem_send(id, &screen, Kind::X, files),
            "FTP" => {
                let session = shell::ftp_of(&session);
                self.show_window(Owner::Files);
                let tab = self.open_file_tab(session, Some(typed), None);
                if let Some(t) = self.desk.borrow_mut().tab_mut(tab) {
                    t.then = Some(Box::new(move |a, place| {
                        let Some(folder) = a.desk.borrow().tab(tab).map(|t| t.path.clone()) else { return };
                        a.upload(None, place, folder, &files);
                    }));
                }
            }
            _ => {
                let from = self.shell.borrow().pane(id).map(|p| (p.folder.place.clone(), p.base.upgrade(), p.screen.folder(), p.folder.path.clone()));
                let Some((place, base, now, beside)) = from else { return };
                let over = session.values.session().text("ssh.files-over");
                let look = async move {
                    let place = match (place, base) {
                        (Some(p), _) => p,
                        (None, Some(base)) => Place::over(base, &over, None, &|_| {}).await?,
                        _ => return Err("There is no connection for files.".to_string()),
                    };
                    // The folder the shell is in, when it tells. Otherwise the one beside the terminal, or the first one.
                    let folder = match now { Some(f) => Raw::from(f.as_str()), None if !beside.0.is_empty() => beside, None => place.home().await? };
                    Ok((place, folder))
                };
                self.say(ME, &format!("Uploads {}...", title(&files)));
                self.wait_for(look, move |a, found| match found {
                    Ok((place, folder)) => a.upload(Some(id), place, folder, &files),
                    Err(e) => a.say(ME, &e),
                });
            }
        }
    }

    /// `pane` is the terminal the files were dropped on, when it shows the progress.
    fn upload(self: &Rc<Self>, pane: Option<i32>, place: Place, folder: Raw, files: &[PathBuf]) {
        let batch = self.new_batch();
        let all = entries(files);
        let left = Rc::new(Slot::new(all.len()));
        for (from, e) in all {
            let job = self.add_job(Place::Local, from, place.clone(), folder.join(&e.name), &e, true, None);
            let (left, folder) = (left.clone(), folder.clone());
            self.job(job, |j| {
                j.batch = batch;
                let Some(id) = pane else { return };
                j.owner = Owner::Shell;
                j.then = Some(Box::new(move |a, fine| {
                    left.set(left.get() - 1);
                    if left.get() > 0 { return }
                    if fine { a.say(Owner::Shell, &format!("The files are in {folder}.")) }
                    a.refresh_folder(id, &folder);
                }));
            });
        }
        self.pump();
    }
}

/// How files get to the server of a session. Only SSH has SFTP.
fn way(session: &Session, ssh: bool) -> &'static str {
    let wish = session.values.session().text("terminal-file-transfer.files-dropped-on-the-terminal-go-by");
    match ["SFTP", "ZMODEM", "YMODEM", "XMODEM", "FTP"].into_iter().find(|w| *w == wish) {
        Some("SFTP") | None if ssh => "SFTP",
        Some("SFTP") | None => "ZMODEM",
        Some(w) => w,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_for_a_shell() {
        assert_eq!(quoted("/home/ann/a.txt"), "/home/ann/a.txt");
        assert_eq!(quoted("/tmp/it's here"), r"'/tmp/it'\''s here'");
        assert_eq!(quoted("/tmp/şeker"), "/tmp/şeker");
        assert_eq!(title(&["/a/b.txt".into()]), "b.txt");
        assert_eq!(title(&["/a".into(), "/b".into()]), "2 files");
    }
}

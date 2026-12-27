//! Sends and receives files through the terminal itself, with a small box in the pane that shows how far it is.

use super::*;
use crate::screen::ToLink;
use crate::modem::{self, Job, Kind, Progress, STOPPED, Wire};
use crate::os::Pick;
use crate::remote::size;
use crate::screen::Screen;
use crate::watch::Find;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::mpsc::UnboundedReceiver;

const ME: Owner = Owner::Shell;

/// A transfer in a terminal.
pub struct Moving { stop: Arc<AtomicBool>, pub title: String, pub note: String, pub part: f32 }

/// Files that wait for the program on the server to start.
pub struct Offer { files: Vec<PathBuf>, until: Instant }

/// What starts a transfer.
enum Call { Modem(Kind, Vec<PathBuf>, String), Trzsz(String, Vec<PathBuf>) }

impl Call {
    fn name(&self) -> &'static str { match self { Call::Modem(Kind::X, ..) => "XMODEM", Call::Modem(Kind::Y, ..) => "YMODEM", Call::Modem(Kind::Z, ..) => "ZMODEM", Call::Trzsz(..) => "trzsz" } }
    fn sends(&self) -> bool { match self { Call::Modem(_, files, _) | Call::Trzsz(_, files) => !files.is_empty() } }
}

fn moved(progress: &Progress, sends: bool, start: Instant) -> (String, String, f32) {
    let p = progress;
    let count = match (p.file, p.files) { (_, 1) | (0, _) => String::new(), (n, 0) => format!(" (file {n})"), (n, all) => format!(" ({n} of {all})") };
    let speed = p.done as f64 / start.elapsed().as_secs_f64().max(0.001);
    let amount = if p.size > 0 { format!("{} of {}", size(p.done), size(p.size)) } else { size(p.done) };
    let part = if p.size > 0 { (p.done as f64 / p.size as f64).min(1.0) as f32 } else { -1.0 };
    (format!("{} {}{count}", if sends { "Sending" } else { "Receiving" }, p.name), format!("{amount}, {}/s", size(speed as u64)), part)
}

impl App {
    /// The program on the server started a transfer by itself.
    pub fn modem_found(self: &Rc<Self>, id: i32, find: Find, rx: UnboundedReceiver<Vec<u8>>) {
        let Some((screen, offer)) = self.shell.borrow_mut().pane_mut(id).map(|p| (p.screen.clone(), p.offer.take())) else { return };
        let ready = offer.filter(|o| o.until > Instant::now()).map(|o| o.files);
        let (up, trzsz) = match &find { Find::Zmodem(up) => (*up, None), Find::Trzsz(line) => (!line.contains(":TRANSFER:S:"), Some(line.clone())), _ => return screen.give_back() };
        let call = move |files| match trzsz { Some(line) => Call::Trzsz(line, files), None => Call::Modem(Kind::Z, files, String::new()) };
        if up {
            match ready {
                Some(files) => self.modem_run(id, &screen, call(files), PathBuf::new(), rx),
                None => self.modem_files(id, Pick::Several, move |a, files| {
                    if files.is_empty() { a.modem_refuse(&screen, call(vec![]), rx) } else { a.modem_run(id, &screen, call(files), PathBuf::new(), rx) }
                }),
            }
        } else {
            self.modem_folder(id, move |a, folder| match folder {
                Some(f) => a.modem_run(id, &screen, call(vec![]), f, rx),
                None => a.modem_refuse(&screen, call(vec![]), rx),
            });
        }
    }

    fn modem_files(self: &Rc<Self>, id: i32, pick: Pick, then: impl FnOnce(&Rc<App>, Vec<PathBuf>) + 'static) {
        let from = self.modem_text(id, "terminal-file-transfer.upload-folder");
        self.ask_paths(ME, pick, "Send to the Terminal", if from.is_empty() { "~" } else { &from }, then);
    }

    fn modem_text(&self, id: i32, key: &str) -> String { self.shell.borrow().pane(id).map(|p| p.session.values.session().text(key)).unwrap_or_default() }

    /// Where received files go, as the settings of the session say.
    fn modem_folder(self: &Rc<Self>, id: i32, then: impl FnOnce(&Rc<App>, Option<PathBuf>) + 'static) {
        let folder = self.modem_text(id, "terminal-file-transfer.folder");
        let folder = if folder.trim().is_empty() { "~/Downloads".to_string() } else { folder };
        if self.modem_text(id, "terminal-file-transfer.save-received-files") == "Ask each time" {
            return self.ask_paths(ME, Pick::Folder, "Save Received Files In", &folder, move |a, all| then(a, all.into_iter().next()));
        }
        let folder = store::expand(&folder);
        if let Err(e) = std::fs::create_dir_all(&folder) {
            self.tell(ME, 1, "The files cannot be received.", &format!("Could not make the folder {}: {e}", folder.display()));
            return then(self, None);
        }
        then(self, Some(folder));
    }

    fn modem_wire(screen: &Arc<Screen>, rx: UnboundedReceiver<Vec<u8>>, stop: &Arc<AtomicBool>) -> Wire {
        let (out, eye) = (screen.clone(), screen.clone());
        let mut wire = Wire::new(rx, Box::new(move |bytes| out.tell(ToLink::Bytes(bytes))), stop.clone());
        wire.echo = Some(Box::new(move |bytes| eye.show_late(bytes)));
        wire
    }

    /// Tells the server that nothing will come.
    fn modem_refuse(&self, screen: &Arc<Screen>, call: Call, rx: UnboundedReceiver<Vec<u8>>) {
        let (mut wire, screen) = (Self::modem_wire(screen, rx, &Arc::default()), screen.clone());
        self.runtime.spawn(async move {
            match call { Call::Trzsz(line, _) => { let _ = modem::run_trzsz(&line, None, &mut wire).await; } Call::Modem(..) => wire.cancel().await }
            screen.give_back();
            screen.new_line();
            screen.feed(&wire.rest());
        });
    }

    fn modem_run(self: &Rc<Self>, id: i32, screen: &Arc<Screen>, call: Call, folder: PathBuf, rx: UnboundedReceiver<Vec<u8>>) {
        let v = { let st = self.shell.borrow(); let Some(p) = st.pane(id) else { return }; p.session.values.clone() };
        let v = v.session();
        let (stop, sends, protocol) = (Arc::<AtomicBool>::default(), call.sends(), call.name());
        let title = if sends { "Waiting for the server to receive..." } else { "Waiting for the server to send..." };
        self.modem_show(id, Some(Moving { stop: stop.clone(), title: title.into(), note: protocol.into(), part: -1.0 }));
        let start = Instant::now();
        let last = Mutex::new((String::new(), Instant::now(), None::<Instant>));
        let tell = move |p: Progress| {
            let begun = {
                let mut last = last.lock().unwrap();
                if last.0 != p.name { *last = (p.name.clone(), Instant::now(), None) }
                if last.2.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) { return }
                last.2 = Some(Instant::now());
                last.1
            };
            later(move |a| {
                let (title, note, part) = moved(&p, sends, begun);
                let mut st = a.shell.borrow_mut();
                let Some(m) = st.pane_mut(id).and_then(|p| p.moving.as_mut()) else { return };
                (m.title, m.note, m.part) = (title, note, part);
                a.refresh_panes(&st);
            });
        };
        let (files, name) = match &call { Call::Modem(_, files, name) => (files.clone(), name.clone()), Call::Trzsz(_, files) => (files.clone(), String::new()) };
        let job = Job {
            files, name, folder: folder.clone(), stop: stop.clone(), tell: Box::new(tell),
            overwrite: v.text("terminal-file-transfer.if-the-file-exists") == "Overwrite",
            block: if v.text("xmodem.packet-size").starts_with("128") { 128 } else { 1024 },
        };
        let (mut wire, screen) = (Self::modem_wire(screen, rx, &stop), screen.clone());
        self.wait_for(async move {
            let end = match &call {
                Call::Modem(kind, ..) => modem::run(*kind, &job, &mut wire).await,
                Call::Trzsz(line, _) => modem::run_trzsz(line, Some(&job), &mut wire).await,
            };
            screen.give_back();
            screen.new_line();
            screen.feed(&wire.rest());
            end
        }, move |a, end| {
            a.modem_show(id, None);
            let files = |n: usize| if n == 1 { "1 file".to_string() } else { format!("{n} files") };
            match end {
                Ok(n) if sends => a.say(ME, &format!("{} sent with {protocol} in {}.", files(n), crate::clock::span(start.elapsed().as_secs()))),
                Ok(n) => a.say(ME, &format!("{} received in {}.", files(n), folder.display())),
                Err(e) if e == STOPPED => a.say(ME, &e),
                Err(e) => a.tell(ME, 1, &format!("The {protocol} transfer failed."), &e),
            }
        });
    }

    fn modem_show(self: &Rc<Self>, id: i32, moving: Option<Moving>) {
        let mut st = self.shell.borrow_mut();
        if let Some(p) = st.pane_mut(id) { p.moving = moving }
        self.refresh_panes(&st);
    }

    pub fn modem_stop(&self, id: i32) {
        if let Some(m) = self.shell.borrow().pane(id).and_then(|p| p.moving.as_ref()) { m.stop.store(true, Ordering::Relaxed) }
    }

    /// The entries "Send with ..." and "Receive with ...". Returns false when this is none of them.
    pub fn modem_act(self: &Rc<Self>, name: &str, id: i32, screen: &Arc<Screen>) -> bool {
        let Some((protocol, way)) = name.split_once("modem-") else { return false };
        let kind = match protocol { "x" => Kind::X, "y" => Kind::Y, "z" => Kind::Z, _ => return false };
        if screen.is_taken() { self.say(ME, "A transfer is running in this terminal already."); return true }
        let screen = screen.clone();
        if way == "send" {
            self.modem_files(id, if kind == Kind::X { Pick::Open } else { Pick::Several }, move |a, files| if !files.is_empty() { a.modem_send(id, &screen, kind, files) });
        } else if kind == Kind::X {
            let folder = self.modem_text(id, "terminal-file-transfer.folder");
            // XMODEM tells no name.
            self.ask_paths(ME, Pick::Save, "Save the Received File As", &format!("{}/received", folder.trim_end_matches('/')), move |a, all| {
                let Some((folder, name)) = all.first().and_then(|p| Some((p.parent()?.to_owned(), p.file_name()?.to_string_lossy().into_owned()))) else { return };
                let rx = screen.take_over();
                a.modem_run(id, &screen, Call::Modem(kind, vec![], name), folder, rx);
            });
        } else {
            self.modem_folder(id, move |a, folder| if let Some(f) = folder {
                let rx = screen.take_over();
                a.modem_run(id, &screen, Call::Modem(kind, vec![], String::new()), f, rx);
            });
        }
        true
    }

    /// Starts the receiving program on the server and sends the files to it.
    pub fn modem_send(self: &Rc<Self>, id: i32, screen: &Arc<Screen>, kind: Kind, files: Vec<PathBuf>) {
        if screen.is_taken() { return self.say(ME, "A transfer is running in this terminal already.") }
        if let Some(f) = files.iter().find(|f| !f.is_file()) { return self.say(ME, &format!("{} is not a file.", f.display())) }
        let key = match kind { Kind::X => "xmodem.xmodem-receive-command", Kind::Y => "xmodem.ymodem-receive-command", Kind::Z => "zmodem.zmodem-receive-command" };
        let mut command = self.modem_text(id, key);
        if kind == Kind::X && !command.trim().is_empty() {
            // XMODEM tells no name, so the command has to.
            let name = files[0].file_name().unwrap_or_default().to_string_lossy();
            command = format!("{command} '{}'", name.replace('\'', "'\\''"));
        }
        let line = if command.trim().is_empty() { vec![] } else { [command.as_bytes(), screen.enter()].concat() };
        if kind == Kind::Z {
            // The text before the transfer stays visible, and also says why nothing starts.
            if let Some(p) = self.shell.borrow_mut().pane_mut(id) { p.offer = Some(Offer { files, until: Instant::now() + Duration::from_secs(30) }) }
            screen.expect_zmodem();
            if !line.is_empty() { screen.send(line) }
            return;
        }
        if !line.is_empty() { screen.send(line) }
        let rx = screen.take_over();
        self.modem_run(id, screen, Call::Modem(kind, files, String::new()), PathBuf::new(), rx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_box_says_how_far_it_is() {
        let start = Instant::now() - Duration::from_secs(1);
        let (title, note, part) = moved(&Progress { name: "a.txt".into(), file: 2, files: 3, done: 512, size: 1024 }, true, start);
        assert_eq!((title.as_str(), part), ("Sending a.txt (2 of 3)", 0.5));
        assert!(note.starts_with("512 "), "{note}");
        assert_eq!(moved(&Progress { name: "b".into(), file: 1, files: 0, done: 1, size: 0 }, false, start).0, "Receiving b (file 1)");
    }
}

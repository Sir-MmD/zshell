//! Scripts, recordings, triggers, and text that is typed with pauses.

use super::*;
use crate::screen::{Heard, Screen, ToLink};
use crate::script::{self, Place, Plain, Recorder, Reply};
use crate::store::Trigger;
use crate::tunnel::{Kind, Rule};
use serde_json::Value;
use tokio::sync::oneshot;

const ME: Owner = Owner::Shell;

/// A script that runs, by the terminal it was started in.
pub struct Running { pane: i32, name: String, task: tokio::task::AbortHandle }

/// How fast text is typed into a terminal.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Pace { pub letter: Duration, pub line: Duration, pub prompt: Option<(String, Duration)> }

impl Pace {
    fn at_once(&self) -> bool { self.letter.is_zero() && self.line.is_zero() && self.prompt.is_none() }
}

/// Types these bytes with the pauses the session asks for.
pub async fn type_out(screen: Arc<Screen>, bytes: Vec<u8>, pace: Pace) {
    let mut heard = screen.listen();
    let mut lines = bytes.split_inclusive(|b| *b == b'\r').peekable();
    while let Some(line) = lines.next() {
        if pace.letter.is_zero() {
            screen.send(line);
        } else {
            // A character goes out whole, however many bytes it has.
            let mut from = 0;
            for to in 1..=line.len() {
                if line.get(to).is_some_and(|b| b & 0xc0 == 0x80) { continue }
                screen.send(&line[from..to]);
                from = to;
                tokio::time::sleep(pace.letter).await;
            }
        }
        if lines.peek().is_none() { return }
        if let Some((prompt, limit)) = &pace.prompt {
            let (mut seen, mut plain) = (String::new(), Plain::default());
            let wait = async {
                while let Some(h) = heard.recv().await {
                    if let Heard::Output(text) = h { seen.push_str(&plain.read(&text)); if seen.contains(prompt) { return } }
                }
            };
            let _ = tokio::time::timeout(*limit, wait).await;
        }
        tokio::time::sleep(pace.line).await;
    }
}

/// Reads along and tells when the text of a trigger appears.
async fn watch(mut heard: tokio::sync::mpsc::UnboundedReceiver<Heard>, all: Vec<(regex::Regex, Trigger)>, tell: impl Fn(&Trigger, String)) {
    let (mut line, mut plain) = (String::new(), Plain::default());
    // Up to where each one has looked at the line, and when it last found something.
    let mut from = vec![0; all.len()];
    let mut times: Vec<VecDeque<Instant>> = vec![VecDeque::new(); all.len()];
    while let Some(h) = heard.recv().await {
        let Heard::Output(text) = h else { continue };
        for part in plain.read(&text).split_inclusive('\n') {
            line.push_str(part.trim_end_matches(['\r', '\n']));
            for (i, (regex, trigger)) in all.iter().enumerate() {
                while let Some(m) = regex.find_at(&line, from[i]).filter(|m| !m.is_empty()) {
                    from[i] = m.end();
                    // One that answers itself would go on forever.
                    times[i].retain(|t| t.elapsed() < Duration::from_secs(5));
                    if times[i].len() < 10 { tell(trigger, m.as_str().to_string()) }
                    times[i].push_back(Instant::now());
                }
            }
            if part.ends_with('\n') || line.len() > 64 << 10 { line.clear(); from.fill(0) }
        }
    }
}

impl App {
    // --- triggers

    /// Starts to watch a terminal for the texts of the triggers that belong to its session.
    pub fn watch_for(&self, id: i32, name: &str, screen: &Arc<Screen>) -> Option<tokio::task::AbortHandle> {
        let all: Vec<_> = self.store.borrow().extras.trigger.iter().filter(|t| !t.off && belongs(&t.sessions, name))
            .filter_map(|t| Some((plan::pattern(&t.text, t.regex, t.case).ok()?, t.clone()))).collect();
        if all.is_empty() { return None }
        let (heard, screen) = (screen.listen(), Arc::downgrade(screen));
        let work = watch(heard, all, move |trigger, found| {
            let (trigger, screen) = (trigger.clone(), screen.clone());
            later(move |a| if let Some(s) = screen.upgrade() { a.triggered(id, &s, &trigger, &found) });
        });
        Some(self.runtime.spawn(work).abort_handle())
    }

    // --- typing

    /// Types text into a terminal, with pauses if its session wants them.
    pub fn type_into(&self, screen: &Arc<Screen>, pace: &Pace, bytes: Vec<u8>) {
        if pace.at_once() { return screen.send(bytes) }
        self.runtime.spawn(type_out(screen.clone(), bytes, pace.clone()));
    }

    // --- scripts

    pub fn scripts_folder(&self) -> std::path::PathBuf {
        let folder = self.store.borrow().config_dir().join("scripts");
        let _ = std::fs::create_dir_all(&folder);
        folder
    }

    /// Lets a script work in this terminal.
    pub fn run_script(self: &Rc<Self>, pane: i32, path: &std::path::Path, arguments: &str) {
        let Some(screen) = self.shell.borrow().pane(pane).map(|p| p.screen.clone()) else { return self.say(ME, "Open a terminal first. The script works in it.") };
        if self.running.borrow().iter().any(|r| r.pane == pane) { return self.say(ME, "A script is running in this tab already. Stop it first, with Tools, Script, Stop.") }
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let place = Place { pane, heard: screen.listen(), screen };
        let desk: script::Desk = Arc::new(|pane, what, args, reply| later(move |a| a.script_asks(pane, &what, &args, reply)));
        let work = self.runtime.spawn(script::run(path.to_path_buf(), script::words(arguments), place, desk));
        self.running.borrow_mut().push(Running { pane, name: name.clone(), task: work.abort_handle() });
        self.view_scripts();
        self.say(ME, &format!("The script {name} is running."));
        self.wait_for(work, move |a, end| {
            a.running.borrow_mut().retain(|r| r.pane != pane);
            a.view_scripts();
            match end {
                Ok(Ok(())) => a.say(ME, &format!("The script {name} is done.")),
                Ok(Err(e)) => a.tell(ME, 1, &format!("The script {name} stopped."), &e),
                Err(_) => a.say(ME, &format!("The script {name} was stopped.")),
            }
        });
    }

    fn view_scripts(&self) {
        let (running, recording) = (!self.running.borrow().is_empty(), self.recording.borrow().is_some());
        let data = self.ui.global::<Data>();
        data.set_script_runs(running);
        data.set_script_records(recording);
    }

    pub fn script_act(self: &Rc<Self>, name: &str) {
        let pane = self.focused_pane();
        match name {
            "script-run" => {
                let folder = self.scripts_folder();
                self.choose_path(ME, Pick::Open, "Run a script", &folder.to_string_lossy(), move |a, path| a.run_script(pane, &path, ""));
            }
            "script-stop" => {
                let all = std::mem::take(&mut *self.running.borrow_mut());
                let (mine, others): (Vec<_>, Vec<_>) = all.into_iter().partition(|r| r.pane == pane);
                // Without one in this tab, the only one somewhere else is meant.
                let (stop, keep) = if mine.is_empty() { (others, vec![]) } else { (mine, others) };
                if stop.is_empty() { self.say(ME, "No script is running.") }
                stop.iter().for_each(|r| r.task.abort());
                *self.running.borrow_mut() = keep;
            }
            "script-record" => {
                let Some(screen) = self.shell.borrow().pane(pane).map(|p| p.screen.clone()) else { return self.say(ME, "Open a terminal first.") };
                let mut heard = screen.listen();
                let mut recorder = Recorder::new(screen.current_line());
                let (stop, mut stopped) = oneshot::channel::<()>();
                let work = self.runtime.spawn(async move {
                    loop {
                        tokio::select! { _ = &mut stopped => break, h = heard.recv() => match h { Some(h) => recorder.hear(h), None => break } }
                    }
                    while let Ok(h) = heard.try_recv() { recorder.hear(h) }
                    recorder.script()
                });
                *self.recording.borrow_mut() = Some((stop, work));
                self.view_scripts();
                self.say(ME, "What you type in this tab is recorded. Passwords are left out.");
            }
            "script-save" => {
                let Some((stop, work)) = self.recording.borrow_mut().take() else { return };
                self.view_scripts();
                let _ = stop.send(());
                let start = self.scripts_folder().join("recorded.py");
                self.wait_for(work, move |a, text| {
                    let Ok(text) = text else { return };
                    a.choose_path(ME, Pick::Save, "Save the recorded script", &start.to_string_lossy(), move |a, path| match store::write_file(&path, &text) {
                        Ok(()) => a.say(ME, &format!("Saved as {}.", store::shorten(&path))),
                        Err(e) => a.say(ME, &format!("Could not save the script: {e}")),
                    });
                });
            }
            _ => self.script_manager(),
        }
    }

    fn script_manager(self: &Rc<Self>) {
        fn fill(a: &App, d: &ToolWindow) {
            let all = script::list(&a.scripts_folder());
            let first = |p: &std::path::Path| std::fs::read_to_string(p).ok().and_then(|t| t.lines().next().and_then(|l| l.strip_prefix('#')).map(|l| l.trim().to_string())).unwrap_or_default();
            let running: Vec<String> = a.running.borrow().iter().map(|r| r.name.clone()).collect();
            d.set_rows(table(all.iter().map(|p| {
                let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
                let runs = if running.contains(&name) { "Running" } else { "" };
                [name, first(p), runs.into()]
            })));
            d.set_current(d.get_current().min(all.len() as i32 - 1));
        }
        let pane = self.focused_pane();
        let act = move |a: &Rc<App>, d: &ToolWindow, id: u32, name: &str, row: i32| {
            let path = script::list(&a.scripts_folder()).get(row.max(0) as usize).cloned();
            let weak = d.as_weak();
            match (name, path) {
                ("New...", _) => a.prompt(ME, "New Script", "Name:", "", "A Python file. The words behind # in its first line show up in the list.", move |a, name| {
                    if name.is_empty() || name.contains('/') { return Err("Give it a name without a slash.".into()) }
                    let path = a.scripts_folder().join(if name.ends_with(".py") { name.to_string() } else { format!("{name}.py") });
                    if path.exists() { return Err("There is already a script with this name.".into()) }
                    store::write_file(&path, "# What it does\n\ndef Main():\n    xsh.Screen.Synchronous = True\n    xsh.Screen.Send(\"ls\\r\")\n    xsh.Screen.WaitForString(\"$ \")\n    xsh.Dialog.MsgBox(\"Done.\")\n").map_err(|e| e.to_string())?;
                    if let Some(d) = weak.upgrade() { fill(a, &d) }
                    a.edit_text(&path);
                    Ok(())
                }),
                ("Folder", _) => { let folder = a.scripts_folder(); a.open_with_desktop(ME, &folder.to_string_lossy()) }
                ("Run" | "open", Some(path)) => { a.close_sheet(id); a.run_script(pane, &path, "") }
                ("Edit", Some(path)) => a.edit_text(&path),
                ("Remove", Some(path)) => a.confirm(ME, &format!("Delete the script {}?", path.file_name().unwrap_or_default().to_string_lossy()), "This cannot be undone.", &["Delete"], move |a, _| {
                    let done = std::fs::remove_file(&path);
                    if let Some(d) = weak.upgrade() { fill(a, &d); d.set_notice(done.err().map(|e| e.to_string()).unwrap_or_default().into()) }
                }),
                _ => {}
            }
        };
        let d = self.tool(ME, "Script Manager", &["Name", "What it does", ""], &[150.0, 230.0, 60.0], &["New...", "Folder", "", "Run", "Edit", "Remove"], 2, act);
        d.set_note("Python scripts that work the terminal through the objects xsh.Screen, xsh.Session and xsh.Dialog, with the same names as in Xshell.".into());
        fill(self, &d);
    }

    pub fn edit_text(self: &Rc<Self>, path: &std::path::Path) {
        let editor = self.prefs(|p| p.text("advanced.text-editor-for-copied-output"));
        self.launch(ME, &editor, &path.to_string_lossy());
    }

    /// Answers what a script asks of the window.
    fn script_asks(self: &Rc<Self>, pane: i32, what: &str, args: &[Value], reply: oneshot::Sender<Reply>) {
        let text = |i: usize| args.get(i).and_then(Value::as_str).unwrap_or_default();
        let number = |i: usize| args.get(i).and_then(Value::as_i64).unwrap_or_default();
        let port = |i: usize| u16::try_from(number(i)).ok().filter(|p| *p > 0);
        let fact = |f: &dyn Fn(&shell::PaneState) -> Value| self.shell.borrow().pane(pane).map(f);
        let value = match what {
            // These answer later.
            "Open" => return self.script_opens(text(0), reply),
            "SelectTabName" => {
                let to = self.shell.borrow().named(text(0));
                let _ = reply.send(match to { Some((pane, screen)) => { self.show_pane(pane); Reply::Moved(Place { pane, heard: screen.listen(), screen }) } None => Reply::Value(false.into()) });
                return;
            }
            "MessageBox" => {
                let (buttons, codes): (&[&str], &[i32]) = match number(2) {
                    1 => (&["OK", "Cancel"], &[1, 2]), 2 => (&["Abort", "Retry", "Ignore"], &[3, 4, 5]), 3 => (&["Yes", "No", "Cancel"], &[6, 7, 2]),
                    4 => (&["Yes", "No"], &[6, 7]), 5 => (&["Retry", "Cancel"], &[4, 2]), 6 => (&["Cancel", "Try Again", "Continue"], &[2, 10, 11]), _ => (&["OK"], &[1]),
                };
                let codes = codes.to_vec();
                return self.pick(ME, text(1), text(0), buttons, move |_, n| { let _ = reply.send(Reply::Value(codes.get(n).copied().unwrap_or(if codes.len() == 1 { 1 } else { 2 }).into())); });
            }
            "Prompt" => {
                let field = link::Field { label: String::new(), value: text(2).into(), secret: args.get(3).and_then(Value::as_bool).unwrap_or_default() };
                let (send, receive) = oneshot::channel();
                let title = if text(1).is_empty() { "Script" } else { text(1) };
                self.ask(ME, pane, link::Ask { what: link::Question::Fields { title: title.into(), note: text(0).into(), fields: vec![field] }, reply: send });
                self.runtime.spawn(async move { let _ = reply.send(Reply::Value(receive.await.ok().and_then(|a| a.texts.first().map(|t| t.to_string())).unwrap_or_default().into())); });
                return;
            }
            "Encrypt" | "Decrypt" => {
                let (word, on) = (Zeroizing::new(text(0).to_string()), what == "Encrypt");
                return self.wait_for(async move { secrets::code(&word, on).await }, move |_, done| { let _ = reply.send(match done { Ok(t) => Reply::Value(t.into()), Err(e) => Reply::Fault(e) }); });
            }
            "Close" => { if let Some(tab) = self.shell.borrow().tab_of(pane) { later(move |a| a.close_tabs(&[tab])) } Some(Value::Null) }
            "GetClipboardText" => Some(self.clip.borrow_mut().get(false).into()),
            "SetClipboardText" => { self.clip.borrow_mut().set(text(0).into(), false); Some(Value::Null) }
            "Connected" => fact(&|p| (p.status == Status::Open).into()),
            "LocalAddress" => fact(&|p| p.details.here.as_str().into()),
            "RemoteAddress" => fact(&|p| p.details.there.as_str().into()),
            "RemotePort" => fact(&|p| p.session.values.session().number("connection.port").into()),
            "SessionName" => fact(&|p| p.session.name.as_str().into()),
            "UserName" => fact(&|p| p.session.values.session().text("sign-in.user-name").into()),
            "Description" => fact(&|p| p.session.values.session().text("connection.description").into()),
            "Path" => { let store = self.store.borrow(); fact(&|p| store.file_of(&p.session).to_string_lossy().into()) }
            "ScriptFolderPath" => Some(self.scripts_folder().to_string_lossy().into()),
            "IsUtf8" => fact(&|p| (p.session.values.session().text("terminal.text-encoding") == "UTF-8").into()),
            "Logging" => fact(&|p| p.screen.log_path().is_some().into()),
            "LogFilePath" => fact(&|p| p.script_log.clone().or(p.screen.log_path()).unwrap_or_else(|| self.log_file(&p.session)).to_string_lossy().into()),
            "LogFilePath=" => { if let Some(p) = self.shell.borrow_mut().pane_mut(pane) { p.script_log = Some(store::expand(text(0))) } Some(Value::Null) }
            "StartLog" => {
                let done = self.shell.borrow_mut().pane_mut(pane).map(|p| { let path = p.script_log.clone(); self.start_log(p, path) });
                self.refresh_status(&self.shell.borrow());
                if let Some(Err(e)) = done { let _ = reply.send(Reply::Fault(e)); return }
                Some(Value::Null)
            }
            "StopLog" => { fact(&|p| { p.screen.log_to(None); Value::Null }); self.refresh_status(&self.shell.borrow()); Some(Value::Null) }
            "TabText" => self.shell.borrow().title_of(pane).map(Value::from),
            "TabText=" => { self.name_tab(pane, text(0)); Some(Value::Null) }
            "AddTunneling" => {
                let listen = if args.get(5).and_then(Value::as_bool).unwrap_or_default() { "localhost" } else if text(1).is_empty() { "0.0.0.0" } else { text(1) };
                let rule = port(2).zip(port(4)).map(|(from, to)| Rule { kind: if number(0) == 0 { Kind::Local } else { Kind::Remote }, listen: (listen.into(), from), target: (text(3).into(), to) });
                fact(&|p| (p.connected() && rule.clone().map(|r| p.screen.tell(ToLink::AddTunnel(r))).is_some()).into())
            }
            "DeleteTunneling" => {
                let kind = if number(0) == 0 { Kind::Local } else { Kind::Remote };
                fact(&|p| {
                    let at = p.tunnels.iter().position(|t| t.rule.kind == kind && Some(t.rule.listen.1) == port(2));
                    if let Some(at) = at { p.screen.tell(ToLink::Tunnel(at, false)) }
                    at.is_some().into()
                })
            }
            other => { let _ = reply.send(Reply::Fault(format!("Zshell does not know {other}."))); return }
        };
        let _ = reply.send(value.map_or(Reply::Fault("The terminal was closed.".into()), Reply::Value));
    }

    /// Opens a session for a script, which goes on in the new tab once it is connected.
    fn script_opens(self: &Rc<Self>, what: &str, reply: oneshot::Sender<Reply>) {
        let what = what.trim();
        // "/s" stands before the path of a session file. The name is enough to find it.
        let text = match what.strip_prefix("/s ") {
            Some(file) => file.trim().trim_matches('"').rsplit(['\\', '/']).next().unwrap_or_default().trim_end_matches(".xsh").trim_end_matches(".toml"),
            None => what,
        };
        let link = config::link(text);
        let session = match self.read_address(&link.place) {
            Ok(Some(s)) if !matches!(s.protocol().as_str(), "SFTP" | "SCP" | "FTP") => s,
            Ok(_) => { let _ = reply.send(Reply::Fault(format!("{what} is not a session with a terminal."))); return }
            Err(e) => { let _ = reply.send(Reply::Fault(e)); return }
        };
        let typed = link.password.map(|p| Arc::new(Mutex::new(ssh::Typed::with_password(&p))));
        self.open_with(session, typed, None);
        let Some((pane, screen)) = self.shell.borrow().focused().map(|p| (p.id, p.screen.clone())) else { return };
        let place = Place { pane, heard: screen.listen(), screen };
        self.when_open(pane, place, reply);
    }

    fn when_open(self: &Rc<Self>, pane: i32, place: Place, reply: oneshot::Sender<Reply>) {
        let status = self.shell.borrow().pane(pane).map(|p| p.status);
        let answer = match status {
            Some(Status::Connecting) => return Timer::single_shot(Duration::from_millis(50), move || if let Some(a) = app() { a.when_open(pane, place, reply) }),
            Some(Status::Open) => Reply::Moved(place),
            _ => Reply::Fault("The connection could not be opened.".into()),
        };
        let _ = reply.send(answer);
    }
}

/// Whether a session has one of these names, which can hold * for any text.
fn belongs(names: &str, name: &str) -> bool {
    let mut all = names.split(',').map(str::trim).filter(|n| !n.is_empty()).peekable();
    all.peek().is_none() || all.any(|n| {
        let pattern = n.split('*').map(regex::escape).collect::<Vec<_>>().join(".*");
        regex::Regex::new(&format!("(?i)^{pattern}$")).is_ok_and(|r| r.is_match(name))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triggers_belong_to_sessions() {
        assert!(belongs("", "x") && belongs("web*, Mail", "web1") && belongs("web*, Mail", "mail") && !belongs("web*", "db") && !belongs("a.c", "abc"));
    }

    #[tokio::test]
    async fn triggers_find_text_once() {
        let (screen, _rx) = crate::screen::tests::screen(80, 24);
        let found = Arc::new(Mutex::new(vec![]));
        let trigger = Trigger { name: "t".into(), text: "err\\w*".into(), ..Default::default() };
        let work = tokio::spawn(watch(screen.listen(), vec![(plan::pattern("err\\w*", true, false).unwrap(), trigger)], { let f = found.clone(); move |_, s| f.lock().unwrap().push(s) }));
        screen.feed(b"no Err");
        screen.feed(b"\x1b[31m, errors\x1b[0m\r\nfine\r\nerror");
        tokio::time::sleep(Duration::from_millis(100)).await;
        work.abort();
        assert_eq!(*found.lock().unwrap(), ["Err", "errors", "error"]);
    }

    #[tokio::test]
    async fn typing_waits_for_the_prompt() {
        let (screen, mut sent) = crate::screen::tests::screen(80, 24);
        let pace = Pace { prompt: Some(("$ ".into(), Duration::from_secs(5))), ..Default::default() };
        let work = tokio::spawn(type_out(screen.clone(), b"one\rtwo\r".to_vec(), pace));
        assert!(matches!(sent.recv().await, Some(ToLink::Bytes(b)) if b == b"one\r"));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(sent.try_recv().is_err());
        screen.feed(b"done\r\n$ ");
        assert!(matches!(sent.recv().await, Some(ToLink::Bytes(b)) if b == b"two\r"));
        work.await.unwrap();
    }
}

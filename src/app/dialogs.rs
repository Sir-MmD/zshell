//! Dialogs. Each is a window of its own above the window it belongs to, and only the topmost one reacts.

use super::*;
use crate::link::{Answer, Ask, Question, Way};
use crate::options::{self, With};

/// Where the program lives.
const PAGE: &str = env!("CARGO_PKG_REPOSITORY");

/// The main window a dialog belongs to.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Owner { Shell, Files }

pub trait Dialog {
    fn window(&self) -> &slint::Window;
    fn block(&self, on: bool);
    fn theme(&self, mode: i32);
    fn when_done(&self, f: Box<dyn Fn()>);
    fn page(&self) -> Page<'_>;
    fn present(&self) -> Result<(), slint::PlatformError>;
    fn dismiss(&self);
}

macro_rules! dialogs {
    ($($name:ident)*) => {$(
        impl Dialog for $name {
            fn window(&self) -> &slint::Window { ComponentHandle::window(self) }
            fn block(&self, on: bool) { self.set_blocked(on) }
            fn theme(&self, mode: i32) { self.set_mode(mode) }
            fn when_done(&self, f: Box<dyn Fn()>) { self.on_done(f) }
            fn page(&self) -> Page<'_> { self.global::<Page>() }
            fn present(&self) -> Result<(), slint::PlatformError> { self.show() }
            fn dismiss(&self) { let _ = self.hide(); }
        }
    )*};
}
dialogs! {
    SessionWindow TabsWindow SessionsWindow HostKeyWindow UserWindow SignInWindow AskWindow FormWindow ToolWindow AboutWindow
    ConflictWindow AccessWindow InfoWindow FindWindow SyncWindow UpdateWindow
}

/// What happens after a dialog is gone.
type Leave = Box<dyn FnOnce(&Rc<App>)>;
/// Told which key the user picked.
pub type Chosen = Rc<dyn Fn(&str)>;

pub struct Sheet {
    pub id: u32,
    pub owner: Owner,
    pub dialog: Rc<dyn Dialog>,
    /// Runs when the user leaves without an answer.
    left: Option<Leave>,
}

/// Questions of connections, one on screen at a time.
#[derive(Default)]
pub struct Questions {
    pub waiting: VecDeque<(Owner, i32, Ask)>,
    /// The dialog on screen and the connection that asked.
    pub now: Option<(u32, i32)>,
}

impl App {
    pub fn main_window(&self, owner: Owner) -> &slint::Window {
        match owner { Owner::Shell => self.ui.window(), Owner::Files => self.files.window() }
    }

    pub fn block(&self, owner: Owner, on: bool) {
        match owner {
            Owner::Shell => self.ui.global::<Ui>().set_blocked(on),
            Owner::Files => self.files.global::<Fui>().set_blocked(on),
        }
    }

    /// Shows a dialog above everything else of its owner. `left` runs when it is closed without an answer.
    pub fn open_sheet<D: Dialog + 'static>(self: &Rc<Self>, owner: Owner, dialog: Rc<D>, left: impl FnOnce(&Rc<App>) + 'static) -> u32 {
        let id = self.next.get() + 1;
        self.next.set(id);
        dialog.theme(self.theme.get());
        dialog.page().on_color(|text| slint::Color::from_argb_encoded(0xff00_0000 | scheme::color(&text).unwrap_or(0)));
        dialog.page().on_hex(|c| scheme::hex(c.as_argb_encoded() & 0xff_ffff).into());
        dialog.when_done(Box::new(move || if let Some(a) = app() { a.leave_sheet(id) }));
        dialog.window().on_close_requested(move || {
            if let Some(a) = app() { a.leave_sheet(id) }
            slint::CloseRequestResponse::HideWindow
        });
        let parent: Option<Rc<dyn Dialog>> = {
            let mut all = self.sheets.borrow_mut();
            let below = all.iter().rfind(|s| s.owner == owner).map(|s| s.dialog.clone());
            all.push(Sheet { id, owner, dialog: dialog.clone(), left: Some(Box::new(left)) });
            below
        };
        if let Some(p) = &parent { p.block(true) }
        self.block(owner, true);
        super::name_windows(owner);
        let weak: std::rc::Weak<dyn Dialog> = Rc::downgrade(&(dialog.clone() as Rc<dyn Dialog>));
        crate::window::watch_size(dialog.window(), move || if let Some(d) = weak.upgrade() { d.window().request_redraw() });
        if let Err(e) = dialog.present() {
            eprintln!("zshell: could not open a window: {e}");
        }
        self.adopt(owner, parent.as_ref().map(Rc::downgrade), Rc::downgrade(&(dialog as Rc<dyn Dialog>)), 0);
        id
    }

    /// The Sessions window at the start. It waits for the main window, so that the desktop puts it in the middle of that.
    pub fn greet(self: &Rc<Self>, owner: Owner, tries: u32) {
        let main = self.main_window(owner);
        // Without Wayland there is nothing to wait for, and nobody waits longer than a second.
        if tries >= 40 || os::window::ready(main) || (tries > 4 && !os::window::possible(main)) {
            return self.sessions_window(owner);
        }
        Timer::single_shot(Duration::from_millis(25), move || if let Some(a) = app() { a.greet(owner, tries + 1) });
    }

    /// Ties a dialog to the window below it, as soon as both are on screen.
    fn adopt(self: &Rc<Self>, owner: Owner, parent: Option<std::rc::Weak<dyn Dialog>>, child: std::rc::Weak<dyn Dialog>, tries: u32) {
        let Some(dialog) = child.upgrade() else { return };
        let above = parent.as_ref().and_then(std::rc::Weak::upgrade);
        let below = above.as_ref().map_or_else(|| self.main_window(owner), |p| p.window());
        if os::window::adopt(below, dialog.window()) {
            // Dialogs of the other systems have no icon in their title.
            #[cfg(target_os = "linux")]
            os::window::dress(dialog.window(), owner == Owner::Files);
            return;
        }
        if tries > 60 || (tries > 8 && !os::window::possible(dialog.window())) {
            return;
        }
        Timer::single_shot(Duration::from_millis(15), move || if let Some(a) = app() { a.adopt(owner, parent, child, tries + 1) });
    }

    fn take_sheet(self: &Rc<Self>, id: u32) -> Option<Sheet> {
        let mut all = self.sheets.borrow_mut();
        let at = all.iter().position(|s| s.id == id)?;
        let sheet = all.remove(at);
        let top = all.iter().rfind(|s| s.owner == sheet.owner).map(|s| s.dialog.clone());
        drop(all);
        match top {
            Some(top) => top.block(false),
            None => self.block(sheet.owner, self.is_locked()),
        }
        sheet.dialog.dismiss();
        // It may be in the middle of handling the click that closed it.
        let dialog = sheet.dialog.clone();
        Timer::single_shot(Duration::ZERO, move || drop(dialog));
        match sheet.owner {
            Owner::Shell => { let ui = self.ui.global::<Ui>(); ui.set_grab(ui.get_grab() + 1); }
            Owner::Files => { let ui = self.files.global::<Fui>(); ui.set_grab(ui.get_grab() + 1); }
        }
        let mut q = self.questions.borrow_mut();
        if q.now.is_some_and(|(sheet, _)| sheet == id) {
            q.now = None;
        }
        drop(q);
        Timer::single_shot(Duration::ZERO, || if let Some(a) = app() { a.next_question() });
        Some(sheet)
    }

    /// Closes a dialog that was answered.
    pub fn close_sheet(self: &Rc<Self>, id: u32) { self.take_sheet(id); }

    /// Closes a dialog that was cancelled.
    pub fn leave_sheet(self: &Rc<Self>, id: u32) {
        if let Some(left) = self.take_sheet(id).and_then(|mut s| s.left.take()) {
            left(self);
        }
    }

    pub fn raise(&self, owner: Owner) {
        if let Some(s) = self.sheets.borrow().iter().rfind(|s| s.owner == owner) {
            use slint::winit_030::WinitWindowAccessor;
            s.dialog.window().with_winit_window(|w| w.focus_window());
        }
    }

    // --- short questions

    fn ask_window(self: &Rc<Self>, owner: Owner) -> Rc<AskWindow> {
        let d = Rc::new(AskWindow::new().expect("a dialog"));
        d.set_name(match owner { Owner::Shell => "Zshell", Owner::Files => "Zftp" }.into());
        d
    }

    /// A message with one button. `kind`: 1 warning, 2 information.
    pub fn tell(self: &Rc<Self>, owner: Owner, kind: i32, heading: &str, note: &str) {
        let d = self.ask_window(owner);
        d.set_kind(kind);
        d.set_heading(heading.into());
        d.set_note(note.into());
        d.set_actions(options::list(&["OK"]));
        let id = self.open_sheet(owner, d.clone(), |_| {});
        d.on_answer(move |_| if let Some(a) = app() { a.close_sheet(id) });
    }

    /// Asks before doing something. `then` gets the number of the button, from 1 on, except for Cancel.
    pub fn confirm(self: &Rc<Self>, owner: Owner, heading: &str, note: &str, buttons: &[&str], then: impl Fn(&Rc<App>, i32) + 'static) {
        let d = self.ask_window(owner);
        d.set_heading(heading.into());
        d.set_note(note.into());
        d.set_actions(options::list(&[buttons, &["Cancel"]].concat()));
        let last = buttons.len() as i32 + 1;
        let id = self.open_sheet(owner, d.clone(), |_| {});
        d.on_answer(move |n| if let Some(a) = app() {
            a.close_sheet(id);
            if n < last { then(&a, n) }
        });
    }

    /// Shows buttons and tells which one was pressed, counted from 0. Closing the window counts as a number beyond them.
    pub fn pick(self: &Rc<Self>, owner: Owner, name: &str, text: &str, buttons: &[&str], then: impl FnOnce(&Rc<App>, usize) + 'static) {
        let d = self.ask_window(owner);
        if !name.is_empty() { d.set_name(name.into()) }
        d.set_kind(2);
        d.set_heading(text.into());
        d.set_actions(options::list(buttons));
        let then = Rc::new(RefCell::new(Some(then)));
        let id = self.open_sheet(owner, d.clone(), { let then = then.clone(); move |a| if let Some(f) = then.borrow_mut().take() { f(a, usize::MAX) } });
        d.on_answer(move |n| if let Some(a) = app() {
            a.close_sheet(id);
            let f = then.borrow_mut().take();
            if let Some(f) = f { f(&a, (n - 1).max(0) as usize) }
        });
    }

    /// Asks for one line of text. The dialog stays open with a note when `then` returns a problem.
    pub fn prompt(self: &Rc<Self>, owner: Owner, name: &str, label: &str, value: &str, note: &str, then: impl Fn(&Rc<App>, &str) -> Result<(), String> + 'static) {
        let d = self.ask_window(owner);
        d.set_name(name.into());
        d.set_kind(3);
        d.set_note(note.into());
        d.set_fields(model(vec![AskField { label: label.into(), value: value.into(), secret: false }]));
        let id = self.open_sheet(owner, d.clone(), |_| {});
        let weak = Rc::downgrade(&d);
        d.on_answer(move |n| {
            let (Some(a), Some(d)) = (app(), weak.upgrade()) else { return };
            if n == 1 {
                let text = d.get_fields().row_data(0).unwrap_or_default().value;
                if let Err(problem) = then(&a, text.trim()) {
                    return d.set_notice(problem.into());
                }
            }
            a.close_sheet(id);
        });
    }

    /// Settings in a small dialog. The first button calls `then`, which may return a problem to show.
    pub fn form(self: &Rc<Self>, owner: Owner, name: &str, opts: Vec<Opt>, yes: &str, then: impl Fn(&Rc<App>, &[OptPage], &FormWindow, u32) -> Result<bool, String> + 'static) -> Rc<FormWindow> {
        let d = Rc::new(FormWindow::new().expect("a dialog"));
        let tall: f32 = opts.iter().filter(|o| !o.beside).map(|o| match o.kind {
            options::kind::AREA => 18.0 * o.tall.max(3) as f32 + 34.0,
            options::kind::RADIO => 24.0 * o.choices.row_count() as f32,
            options::kind::WORDS => 40.0,
            _ => 31.0,
        }).sum();
        let colorful = opts.iter().any(|o| o.kind == options::kind::COLOR);
        let page = options::page(0, name, "", false, opts);
        d.set_name(name.into());
        d.set_opts(page.opts.clone());
        d.set_actions(options::list(&[yes, "Cancel"]));
        d.set_wanted(tall + 80.0);
        if colorful { d.set_broad(490.0) }
        let pages = vec![page];
        let id = self.open_sheet(owner, d.clone(), |_| {});
        let weak = Rc::downgrade(&d);
        let go = move |n: i32| {
            let (Some(a), Some(d)) = (app(), weak.upgrade()) else { return };
            if n != 0 {
                return a.close_sheet(id);
            }
            d.set_notice("".into());
            match then(&a, &pages, &d, id) {
                Ok(true) => a.close_sheet(id),
                // Something is still being done, which closes the dialog later.
                Ok(false) => {}
                Err(problem) => d.set_notice(problem.into()),
            }
        };
        let go = Rc::new(go);
        d.on_act({ let go = go.clone(); move |n| go(n) });
        d.page().on_enter(move || go(0));
        self.browse_buttons(owner, &*d, &d.get_opts());
        d
    }

    /// Makes the buttons in a small dialog work.
    pub fn browse_buttons<D: Dialog>(self: &Rc<Self>, owner: Owner, d: &D, opts: &ModelRc<Opt>) {
        let opts = opts.clone();
        d.page().on_press(move |key, which, row| {
            let Some(a) = app() else { return };
            let page = OptPage { opts: opts.clone(), ..Default::default() };
            match which {
                0 => a.browse_for(owner, vec![page], &key, |_, _| {}),
                // The buttons beside a list: up and down.
                n => options::edit(&[page], &key, |o| line_button(o, n - 9, row)),
            }
        });
    }

    /// Asks the desktop for a file or folder and puts it into this setting.
    pub fn browse_for(self: &Rc<Self>, owner: Owner, pages: Vec<OptPage>, key: &str, then: impl FnOnce(&Rc<App>, &str) + 'static) {
        let folder = ["folder", "session-folder", "upload-folder", "start-here", "start-in", "log-folder"].iter().any(|end| key.split('.').nth(1) == Some(*end));
        let label = options::find(&pages, key).and_then(|(o, i)| o.row_data(i)).map(|o| o.label.trim_end_matches(':').to_string()).unwrap_or_default();
        let key = key.to_string();
        let start = options::value(&pages, &key).to_string();
        self.choose_path(owner, if folder { Pick::Folder } else { Pick::Open }, &label, &start, move |a, path| {
            let path = store::shorten(&path);
            options::edit(&pages, &key, |o| o.text = path.as_str().into());
            then(a, &path);
        });
    }

    /// Opens the file dialog of the desktop. Runs `then` only when something was chosen.
    pub fn choose_path(self: &Rc<Self>, owner: Owner, pick: Pick, title: &str, start: &str, then: impl FnOnce(&Rc<App>, std::path::PathBuf) + 'static) {
        self.choose_paths(owner, pick, title, start, move |a, all| if let Some(one) = all.into_iter().next() { then(a, one) });
    }

    pub fn choose_paths(self: &Rc<Self>, owner: Owner, pick: Pick, title: &str, start: &str, then: impl FnOnce(&Rc<App>, Vec<std::path::PathBuf>) + 'static) {
        self.ask_paths(owner, pick, title, start, move |a, all| if !all.is_empty() { then(a, all) });
    }

    /// The same, but `then` also runs when nothing was chosen.
    pub fn ask_paths(self: &Rc<Self>, owner: Owner, pick: Pick, title: &str, start: &str, then: impl FnOnce(&Rc<App>, Vec<std::path::PathBuf>) + 'static) {
        let (title, start) = (title.to_string(), store::expand(start));
        self.wait_for(async move { os::dialogs::choose(pick, &title, &start).await }, move |a, found| {
            if let Err(e) = &found { a.tell(owner, 1, "The file dialog of the desktop did not open.", e) }
            then(a, found.unwrap_or_default());
        });
    }

    // --- questions of connections

    pub fn ask(self: &Rc<Self>, owner: Owner, from: i32, ask: Ask) {
        self.questions.borrow_mut().waiting.push_back((owner, from, ask));
        self.next_question();
    }

    /// Takes back the questions of a connection that is going away.
    pub fn forget_questions(self: &Rc<Self>, from: i32) {
        let open = {
            let mut q = self.questions.borrow_mut();
            q.waiting.retain(|(_, f, _)| *f != from);
            q.now.filter(|(_, f)| *f == from)
        };
        if let Some((sheet, _)) = open { self.close_sheet(sheet) }
    }

    fn next_question(self: &Rc<Self>) {
        let (owner, from, ask) = {
            let mut q = self.questions.borrow_mut();
            if q.now.is_some() {
                return;
            }
            loop {
                let Some(next) = q.waiting.pop_front() else { return };
                if !next.2.reply.is_closed() { break next }
            }
        };
        let Ask { what, reply } = ask;
        let reply = Rc::new(RefCell::new(Some(reply)));
        // Dropping the question tells the connection that it was cancelled.
        let send = move |id: u32, answer: Answer| {
            if let Some(r) = reply.borrow_mut().take() { let _ = r.send(answer); }
            if let Some(a) = app() { a.close_sheet(id) }
        };
        let can_keep = self.is_saved(owner, from);
        let id = match what {
            Question::HostKey { host, kind, print, md5, art, before } => {
                let d = Rc::new(HostKeyWindow::new().expect("a dialog"));
                d.set_host(host.into());
                // A certificate brings no second fingerprint, and one that needs two lines.
                let certificate = md5.is_empty();
                let split = |p: &str| if certificate && p.len() > 48 { format!("{}\n{}", &p[..47], &p[48..]) } else { p.trim_start_matches("SHA256:").to_string() };
                d.set_certificate(certificate);
                d.set_kind(if certificate { "SHA256".into() } else { kind.into() });
                d.set_print(split(&print).into());
                d.set_md5(md5.into());
                d.set_art(art.into());
                d.set_before(split(&before.unwrap_or_default()).into());
                let id = self.open_sheet(owner, d.clone(), |_| {});
                d.on_answer(move |n| match n {
                    0 => if let Some(a) = app() { a.leave_sheet(id) },
                    n => send(id, Answer { keep: n == 2, ..Default::default() }),
                });
                id
            }
            Question::User { ssh, host, software, value } => {
                let d = Rc::new(UserWindow::new().expect("a dialog"));
                d.set_host(host.into());
                d.set_ssh(ssh);
                d.set_software(software.into());
                d.set_user(value.into());
                d.set_can_keep(can_keep);
                let id = self.open_sheet(owner, d.clone(), |_| {});
                let weak = Rc::downgrade(&d);
                d.on_ok(move || {
                    let Some(d) = weak.upgrade() else { return };
                    send(id, Answer { texts: vec![Zeroizing::new(d.get_user().to_string())], keep: d.get_keep(), ..Default::default() });
                });
                id
            }
            Question::SignIn { ssh, host, user, software, note, ways, first, mut keys, key } => {
                let d = Rc::new(SignInWindow::new().expect("a dialog"));
                d.set_host(host.into());
                d.set_user(user.into());
                d.set_ssh(ssh);
                d.set_software(software.into());
                d.set_note(note.into());
                d.set_has_password(ways.contains(&Way::Password));
                d.set_has_key(ways.contains(&Way::Key));
                d.set_has_questions(ways.contains(&Way::Questions));
                d.set_way(match first { Way::Password => 0, Way::Key => 1, Way::Questions => 2 });
                let names = Rc::new(VecModel::from(keys.iter().map(|k| k.file_name().unwrap_or_default().to_string_lossy().as_ref().into()).collect::<Vec<SharedString>>()));
                d.set_keys(names.clone().into());
                d.set_key(key as i32);
                d.set_can_keep(can_keep);
                let id = self.open_sheet(owner, d.clone(), |_| {});
                keys.truncate(names.row_count());
                let keys = Rc::new(RefCell::new(keys));
                let weak = Rc::downgrade(&d);
                d.on_browse({ let (keys, weak) = (keys.clone(), weak.clone()); move || {
                    let Some(a) = app() else { return };
                    let (keys, names, weak) = (keys.clone(), names.clone(), weak.clone());
                    a.choose_path(owner, Pick::Open, "Choose a private key", "~/.ssh", move |_, path| {
                        names.push(path.file_name().unwrap_or_default().to_string_lossy().as_ref().into());
                        keys.borrow_mut().push(path);
                        if let Some(d) = weak.upgrade() { d.set_key(names.row_count() as i32 - 1) }
                    });
                }});
                d.on_ok(move || {
                    let Some(d) = weak.upgrade() else { return };
                    let way = match d.get_way() { 1 => Way::Key, 2 => Way::Questions, _ => Way::Password };
                    let secret = if way == Way::Key { d.get_passphrase() } else { d.get_password() };
                    let key = keys.borrow().get(d.get_key().max(0) as usize).cloned();
                    // Typed passwords must not stay behind in the dialog.
                    d.set_password("".into());
                    d.set_passphrase("".into());
                    send(id, Answer { texts: vec![Zeroizing::new(secret.to_string())], keep: d.get_keep(), way, key });
                });
                id
            }
            Question::Choice { title, label, choices, now } => {
                let names: Vec<&str> = choices.iter().map(String::as_str).collect();
                let opts = vec![options::menu("which", &format!("{label}:"), &names).at(now as i32)];
                let sender = send.clone();
                self.form(owner, &title, opts, "OK", move |_, pages, _, id| {
                    sender(id, Answer { texts: vec![Zeroizing::new(options::value(pages, "which").to_string())], ..Default::default() });
                    Ok(false)
                });
                self.sheets.borrow().last().map_or(0, |s| s.id)
            }
            Question::Fields { title, note, fields } => {
                let d = self.ask_window(owner);
                d.set_name(title.into());
                d.set_kind(3);
                d.set_note(note.into());
                d.set_fields(model(fields.into_iter().map(|f| AskField { label: f.label.into(), value: f.value.into(), secret: f.secret }).collect()));
                let id = self.open_sheet(owner, d.clone(), |_| {});
                let weak = Rc::downgrade(&d);
                d.on_answer(move |n| {
                    let (Some(a), Some(d)) = (app(), weak.upgrade()) else { return };
                    if n != 1 {
                        return a.leave_sheet(id);
                    }
                    let texts = d.get_fields().iter().map(|f| Zeroizing::new(f.value.to_string())).collect();
                    d.set_fields(model(vec![]));
                    send(id, Answer { texts, ..Default::default() });
                });
                id
            }
        };
        self.questions.borrow_mut().now = Some((id, from));
    }

    // --- tools

    /// A table with buttons. `act` gets the button, or "open" for a double click, and the chosen row.
    #[allow(clippy::too_many_arguments)]
    pub fn tool(self: &Rc<Self>, owner: Owner, name: &str, columns: &[&str], widths: &[f32], actions: &[&str], free: i32, act: impl Fn(&Rc<App>, &ToolWindow, u32, &str, i32) + 'static) -> Rc<ToolWindow> {
        let d = Rc::new(ToolWindow::new().expect("a dialog"));
        d.set_name(name.into());
        d.set_columns(options::list(columns));
        d.set_widths(model(widths.to_vec()));
        d.set_actions(options::list(actions));
        d.set_free(free);
        let id = self.open_sheet(owner, d.clone(), |_| {});
        let weak = Rc::downgrade(&d);
        d.on_act(move |name, row| if let (Some(a), Some(d)) = (app(), weak.upgrade()) { act(&a, &d, id, &name, row) });
        d.on_foot(move |_| if let Some(a) = app() { a.close_sheet(id) });
        d
    }

    pub fn host_keys(self: &Rc<Self>, owner: Owner) {
        let keys = Rc::new(RefCell::new(vec![]));
        let fill = { let keys = keys.clone(); move |d: &ToolWindow| {
            let all = known::list();
            d.set_rows(table(all.iter().map(|(_, host, kind, print)| [host.clone(), kind.clone(), print.clone()])));
            d.set_current(-1);
            *keys.borrow_mut() = all;
        }};
        let refill = fill.clone();
        let d = self.tool(owner, "Host Keys", &["Host", "Type", "Fingerprint"], &[150.0, 80.0, 330.0], &["Remove", "", "View..."], 0, move |a, d, _, name, row| {
            let Some((line, host, kind, print)) = keys.borrow().get(row as usize).cloned() else { return };
            if name == "Remove" {
                let done = known::forget(line, &print);
                refill(d);
                d.set_notice(done.err().unwrap_or("Removed. The next connection asks about this server again.".into()).into());
            } else {
                a.tell(owner, 2, &host, &format!("{kind}\n{print}"));
            }
        });
        d.set_note("The servers you trust, from ~/.ssh/known_hosts. Other SSH programs use the same list.".into());
        fill(&d);
    }

    /// The user's own keys. `chosen` runs with the name of a key when it was opened to pick one.
    pub fn user_keys(self: &Rc<Self>, owner: Owner, chosen: Option<Chosen>) {
        let picks = chosen.is_some();
        let feet: &[&str] = if picks { &["OK", "Cancel"] } else { &["Close"] };
        let act = move |a: &Rc<App>, d: &ToolWindow, id: u32, name: &str, row: i32| {
            let path = keys::list().get(row.max(0) as usize).cloned();
            match (name, path) {
                ("Generate...", _) => {
                    let weak = d.as_weak();
                    a.new_key(owner, move |a, name| if let Some(d) = weak.upgrade() { a.fill_keys(&d); d.set_notice(format!("{name} is ready. Copy its public key to your servers.").into()) });
                }
                ("open", Some(path)) if picks => {
                    if let Some(f) = &chosen { f(&path.file_name().unwrap_or_default().to_string_lossy()) }
                    a.close_sheet(id);
                }
                ("Properties..." | "open", Some(path)) => {
                    let public = ssh::public_of(&path);
                    let facts = [
                        ("File", store::shorten(&path)),
                        ("Type", public.as_ref().map(|k| known::kind_name(k.algorithm().as_str())).unwrap_or_default()),
                        ("Fingerprint", public.as_ref().map(|k| k.fingerprint(russh::keys::HashAlg::Sha256).to_string()).unwrap_or_default()),
                        ("Passphrase", if keys::locked(&path) { "Yes" } else { "No" }.into()),
                        ("Comment", public.map(|k| k.comment().to_string()).unwrap_or_default()),
                    ];
                    a.facts(owner, &path.file_name().unwrap_or_default().to_string_lossy(), 3, &facts);
                }
                ("Copy Public Key", Some(path)) => match ssh::public_of(&path).and_then(|k| k.to_openssh().ok()) {
                    Some(text) => { a.clip.borrow_mut().set(text, false); d.set_notice("Copied. Add it to ~/.ssh/authorized_keys on the server.".into()); }
                    None => d.set_notice("The public half of this key is missing.".into()),
                },
                ("Delete", Some(path)) => {
                    let (weak, name) = (d.as_weak(), path.file_name().unwrap_or_default().to_string_lossy().into_owned());
                    a.confirm(owner, &format!("Delete the key {name}?"), "Servers that only know this key will not let you in any more. This cannot be undone.", &["Delete"], move |a, _| {
                        let done = keys::remove(&path);
                        if let Some(d) = weak.upgrade() { a.fill_keys(&d); d.set_notice(done.err().unwrap_or_default().into()) }
                    });
                }
                ("Folder", _) => a.open_with_desktop(owner, &store::home().join(".ssh").to_string_lossy()),
                _ => {}
            }
        };
        let d = self.tool(owner, "User Keys", &["Name", "Type", "Size", "Locked"], &[190.0, 90.0, 60.0, 70.0], &["Generate...", "Folder", "", "Properties...", "Copy Public Key", "Delete"], 2, act);
        d.set_note("Private keys in ~/.ssh.".into());
        d.set_feet(options::list(feet));
        self.fill_keys(&d);
        if picks {
            let weak = d.as_weak();
            // OK does the same as a double click.
            let id = self.sheets.borrow().last().map_or(0, |s| s.id);
            d.on_foot(move |n| if let (Some(a), Some(d)) = (app(), weak.upgrade()) {
                if n == 0 && d.get_current() >= 0 { d.invoke_act("open".into(), d.get_current()) } else { a.close_sheet(id) }
            });
        }
    }

    fn fill_keys(&self, d: &ToolWindow) {
        let rows = keys::list().into_iter().map(|path| {
            let public = ssh::public_of(&path);
            let kind = public.as_ref().map(|k| known::kind_name(k.algorithm().as_str())).unwrap_or_default();
            let size = public.as_ref().map(|k| match k.algorithm().as_str() {
                a if a.contains("rsa") => k.key_data().rsa().map(|r| r.key_size().to_string()).unwrap_or_default(),
                a if a.contains("nistp384") => "384".into(),
                a if a.contains("nistp521") => "521".into(),
                _ => "256".into(),
            });
            [path.file_name().unwrap_or_default().to_string_lossy().into_owned(), kind, size.unwrap_or_default(), if keys::locked(&path) { "Yes" } else { "No" }.into()]
        });
        d.set_rows(table(rows));
        d.set_current(-1);
    }

    pub fn new_key(self: &Rc<Self>, owner: Owner, then: impl Fn(&Rc<App>, &str) + 'static) {
        let user = std::env::var("USER").unwrap_or_default();
        let opts = vec![
            options::text("name", "Name:", "id_ed25519"),
            options::menu("kind", "Type:", &["ED25519", "ECDSA (256 bits)", "RSA (4096 bits)"]),
            options::text("comment", "Comment:", &user),
            options::secret("first", "Passphrase:"),
            options::secret("second", "Once more:"),
            options::words("The private key stays on this computer. A passphrase protects it if somebody gets the file."),
        ];
        let then = Rc::new(then);
        self.form(owner, "New User Key", opts, "Create", move |a, pages, d, sheet| {
            let text = |key: &str| options::value(pages, key).trim().to_string();
            let secret = |key: &str| Zeroizing::new(options::value(pages, key).to_string());
            let (password, again) = (secret("first"), secret("second"));
            if *password != *again {
                return Err("The two passphrases are different.".into());
            }
            let kind = options::find(pages, "kind").and_then(|(o, i)| o.row_data(i)).map_or(0, |o| o.value);
            let (name, comment) = (text("name"), text("comment"));
            d.set_notice("Creating the key...".into());
            let (weak, then, title) = (d.as_weak(), then.clone(), name.clone());
            let work = async move { tokio::task::spawn_blocking(move || keys::create(&name, kind, &comment, &password)).await.unwrap_or_else(|e| Err(e.to_string())) };
            a.wait_for(work, move |a, made| match made {
                Ok(()) => { a.close_sheet(sheet); then(a, &title); }
                Err(e) => if let Some(d) = weak.upgrade() { d.set_notice(e.into()) },
            });
            Ok(false)
        });
    }

    pub fn facts(self: &Rc<Self>, owner: Owner, name: &str, kind: i32, facts: &[(&str, String)]) {
        let d = Rc::new(InfoWindow::new().expect("a dialog"));
        d.set_name(name.into());
        d.set_kind(kind);
        d.set_facts(model(facts.iter().map(|(n, v)| Pair { name: (*n).into(), value: v.into() }).collect()));
        self.open_sheet(owner, d, |_| {});
    }

    /// Name, version, home page, and whose work is in the program. Slint may be used for free where its logo is shown here.
    pub fn about(self: &Rc<Self>, owner: Owner) {
        let d = Rc::new(AboutWindow::new().expect("a dialog"));
        let files = owner == Owner::Files;
        d.set_name(if files { "Zftp" } else { "Zshell" }.into());
        d.set_version(format!("{} for {} ({})", env!("CARGO_PKG_VERSION"), if cfg!(windows) { "Windows" } else if cfg!(target_os = "macos") { "macOS" } else { "Linux" }, std::env::consts::ARCH).into());
        d.set_note(if files { "Copies files over SFTP, SCP, FTP and FTPS" } else { "SSH terminal with sessions, tabs and tunnels" }.into());
        d.set_page(PAGE.trim_start_matches("https://").into());
        d.on_visit(move || if let Some(a) = app() { a.open_with_desktop(owner, PAGE) });
        let parts = [
            ("russh and russh-sftp", "SSH and SFTP, Apache-2.0"), ("alacritty_terminal", "Terminal, Apache-2.0"),
            ("cosmic-text", "Text, MIT or Apache-2.0"), ("rustls", "TLS, MIT or Apache-2.0"), ("tokio", "Networking, MIT"), ("oo7", "Keyring, MIT"),
            ("IBM Plex", "Fonts, OFL-1.1"), ("Icons", "Made for this program"),
        ];
        d.set_parts(model(parts.iter().map(|(n, v)| Pair { name: (*n).into(), value: (*v).into() }).collect()));
        self.open_sheet(owner, d, |_| {});
    }

    /// A color scheme list. `then` gets the chosen name.
    pub fn schemes(self: &Rc<Self>, owner: Owner, now: &str, then: impl Fn(&Rc<App>, &str) + 'static) {
        let then = Rc::new(then);
        let names = |a: &App| scheme::names(&a.store.borrow().schemes);
        let start = names(self).iter().position(|n| n == now).map_or(0, |i| i as i32);
        let refresh = |a: &Rc<App>, d: &ToolWindow, current: i32| {
            let all = scheme::names(&a.store.borrow().schemes);
            d.set_rows(table(all.iter().map(|n| [n.clone(), if scheme::is_built_in(n) { "Built in".to_string() } else { "Yours".into() }])));
            d.set_current(current.clamp(0, all.len() as i32 - 1));
            d.invoke_picked(d.get_current());
        };
        let finish = then.clone();
        let d = self.tool(owner, "Color Schemes", &["Name", "Kind"], &[250.0, 100.0], &["New...", "", "Edit...", "Delete"], 1, move |a, d, id, name, row| {
            let all = scheme::names(&a.store.borrow().schemes);
            let Some(chosen) = all.get(row.max(0) as usize).cloned() else { return };
            let own = !scheme::is_built_in(&chosen);
            match name {
                "open" => { a.close_sheet(id); finish(a, &chosen); }
                "New..." | "Edit..." => {
                    if name == "Edit..." && !own {
                        return d.set_notice("This one cannot change. New... makes a copy of it to edit.".into());
                    }
                    let old = a.store.borrow().schemes.iter().position(|s| s.name == chosen && name == "Edit...");
                    let start = scheme::Named::from(&chosen, &scheme::find(&a.store.borrow().schemes, &chosen));
                    let title = if old.is_some() { chosen.clone() } else { format!("{chosen} 2") };
                    let mut opts = vec![options::text("name", "Name:", &title)];
                    for (i, (label, value)) in start.parts().into_iter().enumerate() {
                        let o = options::color(&format!("c{i}"), &format!("{label}:"), &value);
                        // The sixteen colors stand in two columns.
                        opts.push(if i % 2 == 1 { o.beside() } else { o });
                    }
                    let weak = d.as_weak();
                    a.form(owner, "Color Scheme", opts, "OK", move |a, pages, _, _| {
                        let title = options::value(pages, "name").trim().to_string();
                        let parts: Vec<String> = (0..20).map(|i| options::value(pages, &format!("c{i}")).to_string()).collect();
                        let made = scheme::Named::read(&title, &parts)?;
                        let taken = scheme::names(&a.store.borrow().schemes).contains(&title) && old.is_none_or(|i| a.store.borrow().schemes[i].name != title);
                        if title.is_empty() || taken {
                            return Err("Give the scheme a name of its own.".into());
                        }
                        {
                            let mut store = a.store.borrow_mut();
                            match old { Some(i) => store.schemes[i] = made, None => store.schemes.push(made) }
                            store.save_schemes()?;
                        }
                        a.restyle();
                        if let Some(d) = weak.upgrade() {
                            let at = scheme::names(&a.store.borrow().schemes).iter().position(|n| *n == title).unwrap_or(0);
                            refresh(a, &d, at as i32);
                        }
                        Ok(true)
                    });
                }
                "Delete" if own => {
                    let done = { let mut s = a.store.borrow_mut(); s.schemes.retain(|s| s.name != chosen); s.save_schemes() };
                    refresh(a, d, row - 1);
                    d.set_notice(done.err().unwrap_or_default().into());
                }
                "Delete" => d.set_notice("Built in schemes stay.".into()),
                _ => {}
            }
        });
        d.set_has_preview(true);
        d.set_feet(options::list(&["OK", "Cancel"]));
        let weak = d.as_weak();
        d.on_picked(move |row| if let (Some(a), Some(d)) = (app(), weak.upgrade()) {
            let name = scheme::names(&a.store.borrow().schemes).get(row.max(0) as usize).cloned().unwrap_or_default();
            let mut values = Values::default();
            values.set("look.color-scheme", name);
            d.set_preview(a.preview(&values, Dialog::window(&d).scale_factor()));
        });
        refresh(self, &d, start);
        let (weak, id) = (d.as_weak(), self.sheets.borrow().last().map_or(0, |s| s.id));
        d.on_foot(move |n| if let (Some(a), Some(d)) = (app(), weak.upgrade()) {
            if n == 0 { d.invoke_act("open".into(), d.get_current()) } else { a.close_sheet(id) }
        });
    }
}

/// Rows of a table from plain texts.
pub fn table<const N: usize>(rows: impl IntoIterator<Item = [String; N]>) -> ModelRc<ToolRow> {
    let row = |cells: [String; N]| ToolRow { cells: model(cells.iter().map(SharedString::from).collect()) };
    model(rows.into_iter().map(row).collect())
}

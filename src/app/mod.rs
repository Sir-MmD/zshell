//! The windows of Zshell and Zftp, and what they share.

mod branches;
mod sync;
mod dialogs;
mod dropped;
mod extras;
mod files;
mod formatted;
mod modem;
mod queue;
mod safety;
mod scripts;
mod sessions;
mod shell;
mod timed;
mod tools;
mod updates;

use crate::link::{News, Outlet, State as Status};
use crate::options::{self, Lists};
use crate::os::{self, Pick};
use crate::store::{self, Session, Store, Values};
use crate::*;
pub use scripts::Pace;

pub use dialogs::Owner;
use dialogs::{Dialog, Questions, Sheet, table};
use slint::{Model, SharedString, Timer, TimerMode, VecModel};
use std::any::Any;
use std::cell::{Cell as Slot, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

pub struct App {
    ui: MainWindow,
    files: FilesWindow,
    runtime: tokio::runtime::Runtime,
    store: RefCell<Store>,
    clip: RefCell<Clip>,
    shell: RefCell<shell::Shell>,
    desk: RefCell<files::Desk>,
    sheets: RefCell<Vec<Sheet>>,
    questions: RefCell<Questions>,
    /// A session or folder that was cut or copied in the session lists.
    held: RefCell<Option<sessions::Held>>,
    /// Sessions windows that are open, and what was typed above the two trees.
    browsers: RefCell<Vec<sessions::Browser>>,
    filters: RefCell<[String; 2]>,
    /// Scripts that run, and the recording of a new one.
    running: RefCell<Vec<scripts::Running>>,
    recording: RefCell<Option<(tokio::sync::oneshot::Sender<()>, tokio::task::JoinHandle<String>)>>,
    /// The windows are locked until somebody knows the password.
    lock: RefCell<Option<safety::Lock>>,
    /// Files another program drags over a window.
    guest: RefCell<dropped::Guest>,
    /// When the scheduled transfers were looked at.
    scheduled: Slot<i64>,
    sync: sync::State,
    next: Slot<u32>,
    theme: Slot<i32>,
    frame: Timer,
    /// Turns blinking text and cursors on and off.
    blink: Timer,
    second: Timer,
    message: [Timer; 2],
    /// The window about a newer version was shown, so nobody hears of it twice.
    offered: Slot<bool>,
    /// What to start when the program has ended: Zftp, or else Zshell.
    again: Slot<Option<bool>>,
    /// Windows that are open. The program ends with the last one.
    open: [Slot<bool>; 2],
}

/// The system clipboard, with a private one as a fallback.
pub struct Clip { board: Option<os::clip::Board>, own: [String; 2] }

impl Clip {
    fn new() -> Clip {
        // Tests run beside a real desktop, whose clipboard they must leave alone.
        let board = std::env::var_os("ZSHELL_OWN_CLIPBOARD").is_none().then(os::clip::Board::open).flatten();
        Clip { board, own: Default::default() }
    }
    /// Text in several forms at once, for programs that know more than plain text.
    fn set_rich(&mut self, plain: String, rtf: String, html: String) -> Result<(), String> {
        let done = self.board.as_mut().map_or(Ok(()), |b| b.set_rich(&plain, rtf, html));
        self.own[0] = plain;
        done.map_err(|e| format!("The clipboard did not take it: {e}"))
    }
    fn set(&mut self, text: String, selection: bool) {
        if let Some(b) = &mut self.board { b.set(&text, selection); }
        self.own[selection as usize] = text;
    }
    fn get(&mut self, selection: bool) -> String {
        self.board.as_mut().and_then(|b| b.get(selection)).unwrap_or_else(|| self.own[selection as usize].clone())
    }
}

type Parked = Box<dyn FnOnce(&Rc<App>, Box<dyn Any>)>;

thread_local! {
    static APP: RefCell<Option<Rc<App>>> = const { RefCell::new(None) };
    /// Work that waits here for a result from another thread.
    static PARKED: RefCell<HashMap<u32, Parked>> = RefCell::default();
}

pub(crate) fn app() -> Option<Rc<App>> {
    APP.with(|a| a.borrow().clone())
}

/// Does what the user chose for a key. False if that is nothing.
pub fn take_key(key: &keymap::Key) -> bool { app().is_some_and(|a| a.mapped(key)) }

/// The keys that open and close things in every program for the Mac. False if this is none of them.
pub fn mac_key(name: &str) -> bool {
    let act = match name { "t" => "new-tab", "n" => "window", "w" => "close-tab", _ => return false };
    // Not in the middle of handling the key.
    later(move |a| if !a.ui.global::<Ui>().get_blocked() { a.act(act, 0) });
    true
}

/// macOS wants something: a link was opened, or a key of its bar was pressed.
#[cfg(target_os = "macos")]
fn called(call: os::bar::Call) {
    use os::bar::Call;
    later(|a| {
        let shell = a.open[Owner::Shell as usize].get();
        match call {
            Call::Link(link) if link.starts_with("ssh:") => { a.show_window(Owner::Shell); a.open_address(&link) }
            Call::Link(link) => { a.show_window(Owner::Files); a.connect_files(&link, "", "") }
            Call::Options => a.preferences(if shell { Owner::Shell } else { Owner::Files }),
            Call::Quit => {
                let files = a.open[Owner::Files as usize].get();
                if files && !a.leave_files() { return }
                if shell { a.leave_shell(); }
            }
        }
    });
}

/// A file of another program was let go over a window.
#[cfg(target_os = "linux")]
pub fn file_dropped(owner: Owner, file: std::path::PathBuf) { if let Some(a) = app() { a.dropped_on_window(owner, file) } }

/// Runs something on the window's thread, from anywhere.
fn later(work: impl FnOnce(&Rc<App>) + Send + 'static) {
    // Fails only when the program is ending, when there is nothing left to do.
    let _ = slint::invoke_from_event_loop(move || if let Some(app) = app() { work(&app) });
}

/// Fills a model only where something is different, which keeps the interface still.
fn put<T: Clone + PartialEq + 'static>(model: &VecModel<T>, new: Vec<T>) {
    let extra = model.row_count().saturating_sub(new.len());
    for _ in 0..extra {
        model.remove(model.row_count() - 1);
    }
    for (i, row) in new.into_iter().enumerate() {
        match model.row_data(i) {
            Some(old) if old == row => {}
            Some(_) => model.set_row_data(i, row),
            None => model.push(row),
        }
    }
}

/// The same for a property that holds a model. The model stays, so nothing on screen starts anew.
fn put_in<T: Clone + PartialEq + 'static>(now: ModelRc<T>, new: Vec<T>, set: impl FnOnce(ModelRc<T>)) {
    match now.as_any().downcast_ref::<VecModel<T>>() {
        Some(m) => put(m, new),
        None => set(model(new)),
    }
}

fn texts<S: AsRef<str>>(all: impl IntoIterator<Item = S>) -> ModelRc<SharedString> {
    model(all.into_iter().map(|t| SharedString::from(t.as_ref())).collect())
}

/// Connects a callback to a method. The app outlives its windows, so it is there in practice.
macro_rules! on {
    ($target:expr, $name:ident, |$app:ident $(, $arg:ident)*| $body:expr) => {
        $target.$name(move |$($arg),*| { if let Some($app) = app() { $body } })
    };
}
use on;

impl App {
    fn prefs<T>(&self, read: impl FnOnce(store::Reader<'_>) -> T) -> T { read(self.store.borrow().prefs.preferences()) }

    /// Does something in the background, and then goes on here with the result.
    fn wait_for<T: Send + 'static>(&self, work: impl Future<Output = T> + Send + 'static, then: impl FnOnce(&Rc<App>, T) + 'static) {
        let id = self.next.get() + 1;
        self.next.set(id);
        PARKED.with(|p| p.borrow_mut().insert(id, Box::new(move |a, result| if let Ok(r) = result.downcast::<T>() { then(a, *r) })));
        self.runtime.spawn(async move {
            let result = work.await;
            later(move |a| {
                let then = PARKED.with(|p| p.borrow_mut().remove(&id));
                if let Some(then) = then { then(a, Box::new(result)) }
            });
        });
    }

    /// Shows a short message in the status bar for a while.
    fn say(&self, owner: Owner, text: &str) {
        let show = move |a: &App, text: &str| match owner {
            Owner::Shell => a.ui.global::<Data>().set_message(text.into()),
            Owner::Files => a.files.global::<Files>().set_message(text.into()),
        };
        show(self, text);
        let rest = if owner == Owner::Files { "Ready" } else { "" };
        self.message[owner as usize].start(TimerMode::SingleShot, Duration::from_secs(8), move || if let Some(a) = app() { show(&a, rest) });
    }

    /// Starts another program and forgets about it.
    fn launch(self: &Rc<Self>, owner: Owner, program: &str, argument: &str) {
        self.launch_with(owner, program, if argument.is_empty() { vec![] } else { vec![argument.to_string()] });
    }

    /// Opens a file, a folder or a link the way the desktop does.
    fn open_with_desktop(self: &Rc<Self>, owner: Owner, what: &str) {
        let what = what.to_string();
        self.wait_for(async move { os::open(what.clone()).await.map_err(|e| (what, e)) }, move |a, done| if let Err((what, e)) = done {
            a.say(owner, &format!("Could not open {what}: {e}"));
        });
    }

    /// Opens another window of these programs, which is a process of its own.
    fn another(self: &Rc<Self>, owner: Owner, files: bool, place: Option<String>) {
        let words = files.then(|| "--zftp".to_string()).into_iter().chain(place).chain([updates::ANOTHER.to_string()]).collect();
        self.launch_with(owner, &os::program().to_string_lossy(), words);
    }

    fn launch_with(self: &Rc<Self>, owner: Owner, program: &str, arguments: Vec<String>) {
        // The name of a program may have spaces, or bring words of its own.
        let whole = std::path::Path::new(program).is_absolute() && std::path::Path::new(program).is_file();
        let mut words = if whole { vec![program.to_string()] } else { program.split_whitespace().map(String::from).collect() }.into_iter();
        let Some(name) = words.next() else { return self.say(owner, "No program is chosen for this. See Tools, Options.") };
        let mut command = tokio::process::Command::new(&name);
        let null = std::process::Stdio::null;
        command.args(words).args(arguments).stdin(null()).stdout(null()).stderr(null());
        self.wait_for(async move { command.status().await }, move |a, done| if let Err(e) = done {
            a.say(owner, &format!("Could not start {name}: {e}"));
        });
    }

    fn set_theme(self: &Rc<Self>, mode: i32) {
        self.theme.set(mode);
        self.ui.global::<Theme>().set_mode(mode);
        self.files.global::<Theme>().set_mode(mode);
        self.sheets.borrow().iter().for_each(|s| s.dialog.theme(mode));
    }

    /// The Theme menu.
    fn choose_theme(self: &Rc<Self>, owner: Owner, mode: i32) {
        const NAMES: [&str; 5] = ["Light", "Gray", "Dark", "Dark 2", "Dark 3"];
        self.set_theme(mode.clamp(0, 4));
        self.change_preference(owner, "look.window", NAMES[mode.clamp(0, 4) as usize]);
    }

    fn change_preference(self: &Rc<Self>, owner: Owner, key: &str, value: impl Into<toml::Value>) {
        let done = {
            let mut store = self.store.borrow_mut();
            let mut prefs = store.prefs.clone();
            prefs.set(key, value);
            store.save_preferences(prefs)
        };
        if let Err(e) = done { self.say(owner, &e) }
    }

    /// Puts the preferences into effect in both windows.
    fn apply_preferences(self: &Rc<Self>) {
        let (theme, right, numbers, titles, dots, width) = self.prefs(|p| (
            p.text("look.window"), p.text("keyboard-and-mouse.right-button"), p.on("look.numbers"), p.on("look.terminal-title"),
            p.on("look.status-dot"), p.text("look.tab-width"),
        ));
        self.set_theme(match theme.as_str() { "Gray" => 1, "Dark" => 2, "Dark 2" => 3, "Dark 3" => 4, _ => 0 });
        let ui = self.ui.global::<Ui>();
        ui.set_right_menu(right == "Open the menu");
        ui.set_numbers(numbers);
        ui.set_titles(titles);
        ui.set_dots(dots);
        ui.set_strength(self.prefs(|p| if p.on("look.make-the-window-see-through") { (p.number("look.opacity") / 100.0).clamp(0.2, 1.0) as f32 } else { 1.0 }));
        ui.set_tab_width(match width.as_str() { "Small" => 110.0, "Large" => 300.0, _ => 180.0 });
        self.restyle();
        self.redraw_sides();
    }

    /// Choices that depend on what the user has.
    fn lists(&self) -> Lists {
        let store = self.store.borrow();
        let names = scheme::names(&store.schemes);
        Lists {
            keys: keys::list().iter().filter_map(|k| Some(k.file_name()?.to_str()?.to_string())).collect(),
            proxies: store.extras.proxy.iter().map(|p| p.name.clone()).collect(),
            ports: os::serial::ports().into_iter().filter(|p| p != os::SERIAL_PORT).collect(),
            profiles: store.extras.profile.iter().map(|p| p.name.clone()).collect(),
            highlights: store.extras.highlight.iter().map(|p| p.name.clone()).collect(),
            commands: store.command_sets().into_iter().filter(|s| !s.is_empty()).collect(),
            fonts: self.fonts(),
            schemes: names.into_iter().filter(|n| n != scheme::DEFAULT).collect(),
        }
    }

    /// Options of both programs.
    fn preferences(self: &Rc<Self>, owner: Owner) {
        let pages = if owner == Owner::Files { options::files_preferences() } else { options::preferences() };
        self.store.borrow().prefs.apply(&pages);
        let pages = options::mark(pages, plan::PREFERENCES);
        let d = Rc::new(TabsWindow::new().expect("a dialog"));
        d.set_name("Options".into());
        d.set_tabs(texts(pages.iter().map(|p| p.title.to_string())));
        d.set_pages(model(pages.clone()));
        let before = self.theme.get();
        let id = self.open_sheet(owner, d.clone(), move |a| a.set_theme(before));
        let shared = pages.clone();
        on!(d.page(), on_press, |a, key, which, row| a.preference_button(owner, &shared, &key, which, row));
        let shared = pages.clone();
        // Colors change at once, so they can be tried out before closing the dialog.
        on!(d.page(), on_changed, |a, key| if key == "look.window" {
            a.set_theme(options::find(&shared, &key).and_then(|(o, i)| o.row_data(i)).map_or(0, |o| o.value));
        });
        let weak = Rc::downgrade(&d);
        let act = Rc::new(move |n: i32| {
            let (Some(a), Some(d)) = (app(), weak.upgrade()) else { return };
            if n != 0 {
                return a.leave_sheet(id);
            }
            let done = {
                let mut store = a.store.borrow_mut();
                let mut prefs = store.prefs.clone();
                prefs.read_preferences(&pages);
                store.save_preferences(prefs)
            };
            if let Err(e) = done { return d.set_notice(e.into()) }
            a.close_sheet(id);
            a.apply_preferences();
            a.refresh_sessions();
        });
        d.on_act({ let act = act.clone(); move |n| act(n) });
        d.page().on_enter(move || act(0));
    }

    fn preference_button(self: &Rc<Self>, owner: Owner, pages: &[OptPage], key: &str, which: i32, row: i32) {
        match key {
            "open-logs" => {
                let folder = store::expand(&options::value(pages, "logs.folder"));
                let _ = std::fs::create_dir_all(&folder);
                self.open_with_desktop(owner, &folder.to_string_lossy());
            }
            "check-update" => self.check_updates(owner),
            "clear" => { self.clear_history(); self.tell(owner, 2, "The histories are empty now.", ""); }
            "keyboard-and-mouse.characters-that-end-a-word" => {
                let usual = options::value(&options::preferences(), key);
                options::edit(pages, key, |o| o.text = usual);
            }
            "general.open-at-start" => {
                let pages = pages.to_vec();
                if which == 10 {
                    self.pick_session(owner, move |_, place| options::edit(&pages, "general.open-at-start", |o| add_line(o, place)));
                } else {
                    options::edit(&pages, key, |o| line_button(o, which - 11, row));
                }
            }
            _ => self.browse_for(owner, pages.to_vec(), key, |_, _| {}),
        }
    }

    fn clear_history(&self) {
        let mut store = self.store.borrow_mut();
        store.memory.addresses.clear();
        store.memory.composed.clear();
        store.memory.searched.clear();
        store.memory.recent.clear();
        store.save_memory();
        drop(store);
        self.refresh_history();
    }

    fn refresh_history(&self) {
        let store = self.store.borrow();
        let all = |list: &[String]| list.iter().map(SharedString::from).collect::<Vec<_>>();
        let (data, files) = (self.ui.global::<Data>(), self.files.global::<Files>());
        put_in(data.get_addresses(), all(&store.memory.addresses), |m| data.set_addresses(m));
        put_in(files.get_addresses(), all(&store.memory.addresses), |m| files.set_addresses(m));
        put_in(data.get_composed(), all(&store.memory.composed), |m| data.set_composed(m));
        put_in(data.get_searched(), all(&store.memory.searched), |m| data.set_searched(m));
    }

    fn remember(&self, change: impl FnOnce(&mut store::Memory)) {
        let mut store = self.store.borrow_mut();
        let mut memory = store.memory.clone();
        change(&mut memory);
        if memory != store.memory {
            store.memory = memory;
            store.save_memory();
        }
    }

    // --- the bars and panes of both windows

    fn save_view(&self) {
        let (u, f) = (self.ui.global::<Ui>(), self.files.global::<Fui>());
        let view: Vec<(&str, toml::Value)> = vec![
            ("standard", u.get_bar_standard().into()), ("address", u.get_bar_address().into()), ("links", u.get_bar_links().into()),
            ("status", u.get_bar_status().into()), ("compose", u.get_bar_compose().into()), ("commands", u.get_bar_commands().into()),
            ("sessions", u.get_pane_sessions().into()), ("tabs", u.get_pane_tabs().into()), ("files", u.get_pane_files().into()),
            ("scroll", u.get_scroll_bar().into()), ("strip", u.get_tab_strip().into()), ("plus", u.get_plus().into()),
            ("tunnels", u.get_pane_tunnels().into()), ("props", u.get_show_props().into()), ("left", (u.get_left_width() as f64).into()),
            ("right", (u.get_right_width() as f64).into()), ("left-pin", u.get_left_pin().into()), ("right-pin", u.get_right_pin().into()), ("f-left-pin", f.get_left_pin().into()), ("low", (u.get_low_height() as f64).into()),
            ("f-standard", f.get_bar_standard().into()), ("f-address", f.get_bar_address().into()), ("f-links", f.get_bar_links().into()),
            ("f-status", f.get_bar_status().into()), ("f-queue", f.get_pane_queue().into()), ("f-sessions", f.get_pane_sessions().into()), ("f-tree", f.get_pane_tree().into()),
            ("f-low", (f.get_low_height() as f64).into()), ("f-left", (f.get_left_width() as f64).into()),
        ];
        self.remember(|m| m.view = view.into_iter().map(|(k, v)| (k.to_string(), v)).collect());
        let (numbers, titles, dots, width) = (u.get_numbers(), u.get_titles(), u.get_dots(), u.get_tab_width());
        let before = self.prefs(|p| (p.on("look.numbers"), p.on("look.terminal-title"), p.on("look.status-dot"), p.text("look.tab-width")));
        let width = if width < 150.0 { "Small" } else if width > 200.0 { "Large" } else { "Medium" };
        if before != (numbers, titles, dots, width.to_string()) {
            let mut store = self.store.borrow_mut();
            let mut prefs = store.prefs.clone();
            prefs.set("look.numbers", numbers);
            prefs.set("look.terminal-title", titles);
            prefs.set("look.status-dot", dots);
            prefs.set("look.tab-width", width);
            let _ = store.save_preferences(prefs);
        }
    }

    fn load_view(&self) {
        let view = self.store.borrow().memory.view.clone();
        let (u, f) = (self.ui.global::<Ui>(), self.files.global::<Fui>());
        for (key, value) in &view {
            if let Some(on) = value.as_bool() {
                match key.as_str() {
                    "standard" => u.set_bar_standard(on), "address" => u.set_bar_address(on), "links" => u.set_bar_links(on),
                    "status" => u.set_bar_status(on), "compose" => u.set_bar_compose(on), "commands" => u.set_bar_commands(on),
                    "sessions" => u.set_pane_sessions(on), "tabs" => u.set_pane_tabs(on), "files" => u.set_pane_files(on),
                    "scroll" => u.set_scroll_bar(on), "strip" => u.set_tab_strip(on), "plus" => u.set_plus(on),
                    "tunnels" => u.set_pane_tunnels(on), "props" => u.set_show_props(on), "f-standard" => f.set_bar_standard(on),
                    "f-address" => f.set_bar_address(on), "f-links" => f.set_bar_links(on), "f-status" => f.set_bar_status(on),
                    "left-pin" => u.set_left_pin(on), "right-pin" => u.set_right_pin(on), "f-left-pin" => f.set_left_pin(on),
                    "f-queue" => f.set_pane_queue(on), "f-sessions" => f.set_pane_sessions(on), "f-tree" => f.set_pane_tree(on),
                    _ => {}
                }
            } else if let Some(size) = value.as_float().map(|v| v.clamp(70.0, 1200.0) as f32) {
                match key.as_str() {
                    "left" => u.set_left_width(size), "right" => u.set_right_width(size), "low" => u.set_low_height(size),
                    "f-low" => f.set_low_height(size), "f-left" => f.set_left_width(size),
                    _ => {}
                }
            }
        }
    }

    // --- windows

    fn show_window(self: &Rc<Self>, owner: Owner) {
        use slint::winit_030::WinitWindowAccessor;
        name_windows(owner);
        let shown = match owner { Owner::Shell => self.ui.show(), Owner::Files => self.files.show() };
        if let Err(e) = shown {
            return eprintln!("zshell: could not open the window: {e}");
        }
        if !self.open[owner as usize].replace(true) && owner == Owner::Files {
            self.start_files();
        }
        self.main_window(owner).with_winit_window(|w| w.focus_window());
        self.dress(owner, 0);
    }

    /// Gives a main window its icon as soon as it is on screen.
    fn dress(self: &Rc<Self>, owner: Owner, tries: u32) {
        if os::window::dress(self.main_window(owner), owner == Owner::Files) || tries > 100 { return }
        Timer::single_shot(Duration::from_millis(20), move || if let Some(a) = app() { a.dress(owner, tries + 1) });
    }

    /// A main window goes away, and the program with the last one.
    fn window_gone(self: &Rc<Self>, owner: Owner) {
        self.open[owner as usize].set(false);
        // The topmost first. The list is not held on to, because closing a window changes it.
        let sheets: Vec<u32> = self.sheets.borrow().iter().rev().filter(|s| s.owner == owner).map(|s| s.id).collect();
        sheets.into_iter().for_each(|id| self.close_sheet(id));
        self.save_view();
        match owner {
            Owner::Shell => { self.hang_up_all(); let _ = self.ui.hide(); }
            Owner::Files => { self.close_files(); let _ = self.files.hide(); }
        }
        if !self.open.iter().any(Slot::get) {
            if self.prefs(|p| p.on("safety.clear-on-exit")) { self.clear_history() }
            let _ = slint::quit_event_loop();
        }
    }
}

/// Adds a line to a table of settings, unless it is there already.
fn add_line(o: &mut Opt, line: &str) {
    let mut all: Vec<SharedString> = o.choices.iter().collect();
    if !all.iter().any(|l| l == line) {
        o.value |= 1 << all.len().min(30);
        all.push(line.into());
        o.choices = model(all);
    }
}

/// The buttons beside a table of settings: 0 removes the chosen line, 1 moves it up and 2 down.
fn line_button(o: &mut Opt, which: i32, row: i32) {
    let mut all: Vec<(bool, SharedString)> = o.choices.iter().enumerate().map(|(i, c)| (o.value >> i.min(30) & 1 == 1, c)).collect();
    let (row, n) = (row.max(0) as usize, all.len());
    match which {
        0 if row < n => { all.remove(row); }
        1 if row > 0 && row < n => all.swap(row, row - 1),
        2 if row + 1 < n => all.swap(row, row + 1),
        _ => return,
    }
    o.value = all.iter().take(30).enumerate().filter(|(_, (on, _))| *on).map(|(i, _)| 1 << i).sum();
    o.choices = model(all.into_iter().map(|(_, c)| c).collect());
}

fn percent(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The next window belongs to this program, for the icon and the group in the task bar.
fn name_windows(owner: Owner) {
    os::name_windows(match owner { Owner::Shell => "zshell", Owner::Files => "zftp" });
}

pub fn run(start: Start) -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(4).enable_all().build()?;
    // Closing a window is not the end while the other one is open.
    let (ui, files) = (MainWindow::new()?, FilesWindow::new()?);
    let store = Store::open();
    let problems = store.problems.clone();
    vault::start(store.config_dir());
    secrets::start(store.config_dir().join("passwords.toml"), Box::new(|| {
        let (done, answer) = tokio::sync::oneshot::channel();
        later(move |a| a.ask_master(done));
        answer
    }));
    let app = Rc::new(App {
        ui, files, runtime,
        store: RefCell::new(store),
        clip: RefCell::new(Clip::new()),
        shell: RefCell::new(shell::Shell::new()),
        desk: RefCell::new(files::Desk::new()),
        sheets: RefCell::default(),
        questions: RefCell::default(),
        held: RefCell::default(),
        browsers: RefCell::default(),
        filters: RefCell::default(),
        running: RefCell::default(), recording: RefCell::default(), lock: RefCell::default(), guest: RefCell::default(),
        next: Slot::new(0),
        theme: Slot::new(0),
        sync: sync::State::default(),
        scheduled: Slot::new(0), frame: Timer::default(), blink: Timer::default(), second: Timer::default(), message: Default::default(),
        offered: Slot::default(), again: Slot::default(),
        open: Default::default(),
    });
    APP.with(|a| *a.borrow_mut() = Some(app.clone()));
    app.wire_shell();
    app.wire_files();
    app.wire_sessions();
    app.load_view();
    app.apply_preferences();
    app.refresh_history();
    app.refresh_sessions();
    let owner = if start == Start::Files { Owner::Files } else { Owner::Shell };
    app.show_window(owner);
    #[cfg(target_os = "macos")]
    os::bar::start(if owner == Owner::Files { "Zftp" } else { "Zshell" }, called);
    match owner { Owner::Shell => app.start_shell(), Owner::Files => app.greet_files() }
    app.greet_update(owner);
    app.second.start(TimerMode::Repeated, Duration::from_millis(250), || if let Some(a) = self::app() { a.tick() });
    if let Some(p) = problems.first() {
        app.tell(owner, 1, "A file could not be read, so its settings are not used.", p);
    }
    let result = slint::run_event_loop_until_quit();
    app.stop_listening();
    // Connections get a moment to say goodbye.
    app.hang_up_all();
    let again = app.again.get();
    APP.with(|a| a.borrow_mut().take());
    PARKED.with(|p| p.borrow_mut().clear());
    if let Ok(app) = Rc::try_unwrap(app) {
        app.runtime.shutdown_timeout(Duration::from_millis(500));
    }
    if let Some(files) = again { os::start_again(files)? }
    Ok(result?)
}

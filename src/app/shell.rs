//! The window of Zshell: tabs in groups, the terminals in them, and what the menus do.

use super::*;
use crate::layout::{Goal, Node, Side as Edge};
use crate::link::Details;
use crate::options::With;
use crate::paint::Painter;
use crate::plan::{Launch, Look};
use crate::remote::{Entry, Kind as FileKind, Place, Raw};
use crate::screen::{Cell, Mods, MouseKind, Note, Screen, Size, ToLink};
use crate::store::OpenTab;
use crate::tunnel::{Kind, Live, Rule};
use slint::Image;
use std::sync::Weak;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

/// Pictures are drawn at most this often, however fast the output is.
const FRAME: Duration = Duration::from_millis(12);

/// The plan of a pane. Changing it takes effect at the next connect.
type Shared = Arc<Mutex<ssh::Plan>>;
type SharedLine = Arc<Mutex<crate::line::Plan>>;
pub type Secrets = Arc<Mutex<ssh::Typed>>;

pub struct PaneState {
    pub id: i32,
    /// What it connects to, also when that is not a saved session.
    pub session: Session,
    pub screen: Arc<Screen>,
    /// Waits here until the pane has a size, and so can connect.
    receiver: Option<UnboundedReceiver<ToLink>>,
    pub plan: Option<Shared>,
    /// The same for Telnet, Rlogin and serial lines.
    line_plan: Option<SharedLine>,
    desktop_plan: Option<Arc<Mutex<crate::desktop::Plan>>>,
    /// Waits for the texts of triggers.
    watcher: Option<tokio::task::AbortHandle>,
    /// A file transfer through this terminal, and files for one that has yet to start.
    pub moving: Option<super::modem::Moving>,
    pub offer: Option<super::modem::Offer>,
    /// Where a script wants the log.
    pub script_log: Option<std::path::PathBuf>,
    pub typed: Secrets,
    /// The open connection, shared with file lists and other panes.
    pub base: Weak<ssh::Base>,
    /// A connection of another pane to start on.
    given: Option<Arc<ssh::Base>>,
    look: Look,
    pub status: Status,
    delay: String,
    pub details: Details,
    pub tunnels: Vec<Arc<Live>>,
    title: Option<String>,
    /// What is on screen now, to draw only lines that changed.
    shown: Vec<Vec<Cell>>,
    rows: Rc<VecModel<Image>>,
    history: usize,
    offset: usize,
    line: usize,
    column: usize,
    cursor_row: usize,
    grabs: bool,
    blinks: bool,
    picture: Image,
    back: u32,
    /// The process of a local shell.
    pub process: Option<u32>,
    /// Where the shell starts, for a second terminal of a session.
    start_in: Option<String>,
    /// The size in the settings was asked for already.
    sized: bool,
    rung: Vec<Instant>,
    last_log: Option<std::path::PathBuf>,
    pub folder: Folder,
}

/// The files in the pane at the right.
#[derive(Default)]
pub struct Folder {
    pub place: Option<Place>,
    pub path: Raw,
    files: Vec<Entry>,
    busy: bool,
    /// Why there are no files.
    fault: String,
}

struct TabState {
    id: i32,
    name: Option<String>,
    color: i32,
    /// Empty for the page that offers what to open.
    pane: Option<PaneState>,
    news: bool,
    /// Takes no input and stays open until it is unlocked.
    locked: bool,
}

struct GroupState {
    id: i32,
    tabs: Vec<TabState>,
    current: usize,
    /// Size of the drawing surface in real pixels.
    area: (f32, f32),
    rows: Rc<VecModel<Tab>>,
}

impl GroupState {
    fn new(id: i32) -> GroupState {
        GroupState { id, tabs: vec![], current: 0, area: (0.0, 0.0), rows: Rc::default() }
    }
    fn tab(&self) -> Option<&TabState> { self.tabs.get(self.current) }
    fn pane(&self) -> Option<&PaneState> { self.tab()?.pane.as_ref() }
}

#[derive(PartialEq, Clone, Copy)]
enum Drag { Nothing, Select, Report }

/// What letting go of a dragged tab does.
#[derive(Clone, Copy)]
enum Landing { Nowhere, At(Goal), Window }

struct Clicks { at: Instant, x: f32, y: f32, count: i32 }

pub struct Shell {
    /// In the order of the layout, and never empty.
    groups: Vec<GroupState>,
    layout: Node,
    /// The id of the group that is in use.
    focus: i32,
    /// Its terminal has the keyboard, not a pane or a bar.
    has_keys: bool,
    painters: Vec<Painter>,
    group_rows: Rc<VecModel<Group>>,
    panes: Rc<VecModel<Pane>>,
    splits: Rc<VecModel<Split>>,
    zoom: f32,
    clicks: Clicks,
    drag: Drag,
    dirty: Vec<i32>,
    drawn: Instant,
    /// Blinking things are visible now.
    lit: bool,
    /// The tab that is dragged out of its strip.
    carried: Option<(i32, Landing)>,
}

fn status_number(status: Status) -> i32 {
    match status {
        Status::Connecting => 0,
        Status::Open => 1,
        Status::Lost => 2,
        Status::Ended(_) | Status::Closed => 3,
    }
}

fn mods(m: &slint::language::KeyboardModifiers) -> Mods {
    // On a Mac, Slint says "control" for the Command key, which has the shortcuts there. A terminal wants the real one.
    let (ctrl, meta) = if cfg!(target_os = "macos") { (m.meta, m.control) } else { (m.control, m.meta) };
    Mods { ctrl, alt: m.alt, shift: m.shift, meta, pad: crate::window::held().pad }
}

fn color(rgb: u32) -> slint::Color { slint::Color::from_argb_encoded(0xff00_0000 | rgb) }

impl PaneState {
    fn row(&self) -> Pane {
        let size = self.screen.size();
        let (moving, moving_note, moving_part) = self.moving.as_ref().map(|m| (m.title.as_str().into(), m.note.as_str().into(), m.part)).unwrap_or_default();
        Pane {
            moving, moving_note, moving_part,
            id: self.id,
            name: self.session.name.as_str().into(),
            state: status_number(self.status),
            receives: true,
            rows: self.rows.clone().into(),
            cols: size.cols as i32,
            cell_w_px: size.cell_w as i32,
            cell_h_px: size.cell_h as i32,
            history: self.history as i32,
            offset: self.offset as i32,
            line: self.line as i32,
            column: self.column as i32,
            cursor_row: self.cursor_row as i32,
            grabs: self.grabs,
            back: color(self.back),
            picture: self.picture.clone(),
            placement: match self.look.placement.as_str() { "Fit" => 1, "Stretch" => 2, "Tile" => 3, "Center" => 4, _ => 0 },
            left: self.look.margins[0], top: self.look.margins[1], right: self.look.margins[2], bottom: self.look.margins[3],
        }
    }
    /// Where a second terminal of this session begins, if the shell tells where it is.
    fn folder_now(&self) -> Option<String> {
        if !self.session.values.session().on("behavior.same-folder") { return None }
        match self.process {
            Some(pid) => os::folder_of(pid).map(|p| p.to_string_lossy().into_owned()),
            None => self.screen.folder(),
        }
    }
    /// Connected to a server. The local shell does not count.
    pub fn connected(&self) -> bool { self.status == Status::Open && self.remote() }
    fn remote(&self) -> bool { self.plan.is_some() || self.line_plan.is_some() || self.desktop_plan.is_some() }
}

impl TabState {
    fn title(&self) -> String {
        match (&self.name, &self.pane) {
            (Some(name), _) => name.clone(),
            (None, Some(p)) => p.session.name.clone(),
            (None, None) => "New Tab".into(),
        }
    }
}

impl Shell {
    pub fn new() -> Shell {
        Shell {
            groups: vec![GroupState::new(0)],
            layout: Node::Group(0),
            focus: 0,
            has_keys: false,
            painters: vec![],
            group_rows: Rc::default(),
            panes: Rc::default(),
            splits: Rc::default(),
            zoom: 0.0,
            clicks: Clicks { at: Instant::now(), x: -100.0, y: -100.0, count: 0 },
            drag: Drag::Nothing,
            dirty: vec![],
            drawn: Instant::now(),
            lit: true,
            carried: None,
        }
    }

    pub fn all(&self) -> impl Iterator<Item = &PaneState> { self.groups.iter().flat_map(|g| &g.tabs).filter_map(|t| t.pane.as_ref()) }
    pub fn pane(&self, id: i32) -> Option<&PaneState> { self.all().find(|p| p.id == id) }
    pub fn pane_mut(&mut self, id: i32) -> Option<&mut PaneState> {
        self.groups.iter_mut().flat_map(|g| &mut g.tabs).filter_map(|t| t.pane.as_mut()).find(|p| p.id == id)
    }
    /// Group and position of a tab by what is in it.
    fn place(&self, pane: i32) -> Option<(usize, usize)> { self.find(|t| t.pane.as_ref().is_some_and(|p| p.id == pane)) }
    fn tab_at(&self, id: i32) -> Option<(usize, usize)> { self.find(|t| t.id == id) }
    fn find(&self, is: impl Fn(&TabState) -> bool) -> Option<(usize, usize)> {
        self.groups.iter().enumerate().find_map(|(g, group)| Some((g, group.tabs.iter().position(&is)?)))
    }
    fn group_at(&self, id: i32) -> usize { self.groups.iter().position(|g| g.id == id).unwrap_or(0) }
    fn group(&self) -> &GroupState { &self.groups[self.group_at(self.focus)] }
    pub fn focused(&self) -> Option<&PaneState> { self.group().pane() }
    fn current_tab(&self) -> i32 { self.group().tab().map_or(-1, |t| t.id) }

    /// The panes that typing, or the compose bar, reaches: 0 this one, 1 all that can be seen, 2 all.
    fn reached(&self, id: i32, scope: i32) -> Vec<Arc<Screen>> {
        match scope {
            0 => self.pane(id).map(|p| p.screen.clone()).into_iter().collect(),
            1 => self.groups.iter().filter_map(GroupState::pane).map(|p| p.screen.clone()).collect(),
            _ => self.all().map(|p| p.screen.clone()).collect(),
        }
    }

    fn painter(&mut self, look: &Look, scale: f32) -> usize {
        let spec = look.font(scale, self.zoom);
        if let Some(i) = self.painters.iter().position(|p| p.spec() == &spec) {
            return i;
        }
        if self.painters.len() >= 4 {
            self.painters.remove(0);
        }
        self.painters.push(Painter::new(spec));
        self.painters.len() - 1
    }

    /// The terminal in the tab with this name.
    pub fn named(&self, name: &str) -> Option<(i32, Arc<Screen>)> {
        let tab = self.groups.iter().flat_map(|g| &g.tabs).find(|t| t.title() == name)?;
        tab.pane.as_ref().map(|p| (p.id, p.screen.clone()))
    }
    /// Every terminal with the name of its tab.
    pub fn terminals(&self) -> Vec<(i32, String, Arc<Screen>)> {
        self.groups.iter().flat_map(|g| &g.tabs).filter_map(|t| t.pane.as_ref().map(|p| (p.id, t.title(), p.screen.clone()))).collect()
    }
    pub fn tab_of(&self, pane: i32) -> Option<i32> { self.place(pane).map(|(g, t)| self.groups[g].tabs[t].id) }
    pub fn title_of(&self, pane: i32) -> Option<String> { self.place(pane).map(|(g, t)| self.groups[g].tabs[t].title()) }
    fn is_locked(&self, pane: i32) -> bool { self.place(pane).is_some_and(|(g, t)| self.groups[g].tabs[t].locked) }

    /// Whether a saved session is open somewhere: 0 no, 1 yes, 2 only lost ones.
    pub fn state_of(&self, session: i32) -> i32 {
        let states: Vec<Status> = self.all().filter(|p| p.session.id == session).map(|p| p.status).collect();
        if states.contains(&Status::Open) { 1 } else if states.contains(&Status::Lost) { 2 } else { 0 }
    }
}

impl App {
    fn data(&self) -> Data<'_> { self.ui.global::<Data>() }
    fn view(&self) -> Ui<'_> { self.ui.global::<Ui>() }
    fn scale(&self) -> f32 { self.ui.window().scale_factor() }
    fn new_id(&self) -> i32 {
        self.next.set(self.next.get() + 1);
        self.next.get() as i32
    }
    /// Gives the keyboard back to the terminal.
    fn grab(&self) { self.view().set_grab(self.view().get_grab() + 1) }

    pub fn fonts(&self) -> Vec<String> {
        let mut st = self.shell.borrow_mut();
        if st.painters.is_empty() {
            let look = plan::look(&self.store.borrow(), &Values::default());
            st.painter(&look, 1.0);
        }
        st.painters[0].families().into_iter().filter(|f| f != paint::BUILT_IN_FONT).collect()
    }

    pub fn is_saved(&self, owner: Owner, from: i32) -> bool {
        match owner {
            Owner::Shell => self.shell.borrow().pane(from).is_some_and(|p| p.session.id > 0),
            Owner::Files => self.desk.borrow().is_saved(from),
        }
    }

    // --- opening and closing

    fn new_pane(self: &Rc<Self>, session: Session, typed: Option<Secrets>, given: Option<Arc<ssh::Base>>) -> PaneState {
        let id = self.new_id();
        let look = plan::look(&self.store.borrow(), &session.values);
        let (picture, back) = (picture_of(&look), look.scheme.bg);
        let (sender, receiver) = unbounded_channel();
        let size = Size { cols: 80, rows: 24, cell_w: 8, cell_h: 16 };
        let screen = Screen::new(size, look.options.clone(), look.scheme, sender, move || later(move |app| app.wake(id)));
        PaneState {
            id, session, screen, look, given, picture, back,
            blinks: false, sized: false, process: None, start_in: None,
            receiver: Some(receiver),
            plan: None,
            line_plan: None, desktop_plan: None, watcher: None, script_log: None, moving: None, offer: None,
            typed: typed.unwrap_or_default(),
            base: Weak::new(),
            status: Status::Connecting,
            delay: String::new(),
            details: Details::default(),
            tunnels: vec![],
            title: None,
            shown: vec![],
            rows: Rc::new(VecModel::default()),
            history: 0, offset: 0, line: 1, column: 1, cursor_row: 0, grabs: false,
            rung: vec![],
            last_log: None,
            folder: Folder::default(),
        }
    }

    fn tab_for(&self, pane: Option<PaneState>) -> TabState {
        let color = pane.as_ref().map_or(0, |p| match p.session.values.session().text("tab-and-window.color").as_str() {
            "Red" => 1, "Purple" => 2, "Yellow" => 3, "Green" => 4, _ => 0,
        });
        TabState { id: self.new_id(), name: None, color, pane, news: false, locked: false }
    }

    /// Opens a session in the group with the keyboard, or in Zftp if it is for files.
    pub fn open_session(self: &Rc<Self>, session: Session) { self.open_with(session, None, None) }

    pub fn open_with(self: &Rc<Self>, session: Session, typed: Option<Secrets>, folder: Option<Raw>) {
        if matches!(session.protocol().as_str(), "SFTP" | "SCP" | "FTP") {
            self.show_window(Owner::Files);
            return self.open_files(session, typed, folder);
        }
        let used = session.id;
        let pane = self.new_pane(session, typed, None);
        self.show_window(Owner::Shell);
        self.add_pane(pane);
        self.used(used);
    }

    /// Opens a terminal that knows what was typed for the session already.
    pub fn open_terminal(self: &Rc<Self>, session: Session, typed: Secrets) {
        let pane = self.new_pane(session, Some(typed), None);
        self.add_pane(pane);
    }

    fn used(self: &Rc<Self>, session: i32) {
        if session > 0 {
            self.store.borrow_mut().used(session);
        }
        self.refresh_sessions();
    }

    fn add_pane(self: &Rc<Self>, pane: PaneState) {
        let mut st = self.shell.borrow_mut();
        let g = { let f = st.focus; st.group_at(f) };
        let tab = self.tab_for(Some(pane));
        let group = &mut st.groups[g];
        // An empty tab is used up instead of leaving it behind.
        if group.tab().is_some_and(|t| t.pane.is_none()) {
            let at = group.current;
            group.tabs[at] = tab;
        } else {
            group.tabs.push(tab);
            group.current = group.tabs.len() - 1;
        }
        self.show(&mut st);
        self.remember_tabs(&st);
    }

    fn new_tab(self: &Rc<Self>, group: i32) {
        if self.prefs(|p| p.text("general.new-tab-shows")) == "Local shell" {
            self.shell.borrow_mut().focus = group;
            return self.open_session(sessions::local_shell());
        }
        let mut st = self.shell.borrow_mut();
        let g = st.group_at(group);
        st.focus = st.groups[g].id;
        let tab = self.tab_for(None);
        let group = &mut st.groups[g];
        match group.tabs.iter().position(|t| t.pane.is_none()) {
            Some(at) => group.current = at,
            None => { group.tabs.push(tab); group.current = group.tabs.len() - 1; }
        }
        self.show(&mut st);
    }

    /// Opens what was typed into an address field.
    pub fn open_address(self: &Rc<Self>, text: &str) {
        let link = config::link(text);
        match self.read_address(&link.place) {
            Ok(Some(session)) => {
                self.remember(|m| store::latest(&mut m.addresses, &link.plain, 20));
                self.refresh_history();
                let typed = link.password.map(|p| Arc::new(Mutex::new(ssh::Typed::with_password(&p))));
                self.open_with(session, typed, link.folder.map(Raw));
            }
            Ok(None) => {}
            Err(e) => self.say(Owner::Shell, &e),
        }
    }

    /// Starts the connection of a pane that now has a size.
    fn start(self: &Rc<Self>, st: &mut Shell, id: i32) {
        let Some(pane) = st.pane_mut(id) else { return };
        let Some(receiver) = pane.receiver.take() else { return };
        pane.screen.light(plan::lights(&self.store.borrow(), &pane.session));
        pane.watcher = self.watch_for(pane.id, &pane.session.name, &pane.screen);
        let outlet = Outlet { pane: id as u64, send: Arc::new(|pane, news| later(move |app| app.news(pane as i32, news))) };
        match plan::launch(&self.store.borrow(), &pane.session) {
            Ok(Launch::Ssh(mut plan)) => {
                plan.folder = pane.start_in.clone().unwrap_or_default();
                let plan = Arc::new(Mutex::new(*plan));
                pane.plan = Some(plan.clone());
                self.runtime.spawn(ssh::run(plan, pane.typed.clone(), pane.given.take(), pane.screen.clone(), receiver, outlet));
            }
            Ok(Launch::Local(mut plan)) => {
                if let Some(f) = &pane.start_in { plan.folder = Some(f.into()) }
                self.runtime.spawn(pty::run(plan, pane.screen.clone(), receiver, outlet)); }
            Ok(Launch::Line(plan)) => {
                let plan = Arc::new(Mutex::new(*plan));
                pane.line_plan = Some(plan.clone());
                self.runtime.spawn(crate::line::run(plan, pane.typed.clone(), pane.screen.clone(), receiver, outlet));
            }
            Ok(Launch::Desktop(plan)) => {
                let plan = Arc::new(Mutex::new(*plan));
                pane.desktop_plan = Some(plan.clone());
                self.runtime.spawn(crate::desktop::run(plan, pane.typed.clone(), pane.screen.clone(), receiver, outlet));
            }
            Err(problem) => {
                pane.status = Status::Lost;
                pane.screen.greet(&problem);
            }
        }
    }

    pub fn hang_up_all(&self) { self.shell.borrow().all().for_each(|p| p.screen.tell(ToLink::Hangup)) }

    /// Closes these tabs without asking.
    pub fn close_tabs(self: &Rc<Self>, ids: &[i32]) {
        let mut gone = vec![];
        let mut st = self.shell.borrow_mut();
        for id in ids {
            let Some((g, t)) = st.tab_at(*id) else { continue };
            let group = &mut st.groups[g];
            let tab = group.tabs.remove(t);
            if group.current > t || group.current >= group.tabs.len() {
                group.current = group.current.saturating_sub(1);
            }
            if let Some(pane) = tab.pane {
                pane.screen.log_to(None);
                pane.screen.tell(ToLink::Hangup);
                gone.push(pane.id);
            }
            if group.tabs.is_empty() && st.groups.len() > 1 {
                let id = st.groups[g].id;
                st.layout.remove(id);
                st.groups.remove(g);
                if st.focus == id { st.focus = st.groups[g.min(st.groups.len() - 1)].id }
            }
        }
        if st.groups.iter().all(|g| g.tabs.is_empty()) {
            if self.prefs(|p| p.on("tabs-and-windows.quit-when-the-last-tab-closes")) {
                drop(st);
                return self.window_gone(Owner::Shell);
            }
            let tab = self.tab_for(None);
            st.groups[0].tabs.push(tab);
        }
        self.show(&mut st);
        self.remember_tabs(&st);
        drop(st);
        gone.into_iter().for_each(|id| self.forget_questions(id));
        self.refresh_sessions();
    }

    /// Closes tabs, after a question if some of them are connected.
    fn ask_close(self: &Rc<Self>, mut ids: Vec<i32>) {
        let all = ids.len();
        { let st = self.shell.borrow(); ids.retain(|id| !st.tab_at(*id).is_some_and(|(g, t)| st.groups[g].tabs[t].locked)) }
        if ids.len() < all { self.say(Owner::Shell, "Locked tabs stay open. Unlock them with Tab, Lock.") }
        if ids.is_empty() { return }
        let (open, title) = {
            let st = self.shell.borrow();
            let tabs: Vec<&TabState> = st.groups.iter().flat_map(|g| &g.tabs).filter(|t| ids.contains(&t.id)).collect();
            let open = tabs.iter().filter(|t| t.pane.as_ref().is_some_and(PaneState::connected)).count();
            (open, tabs.first().map(|t| t.title()).unwrap_or_default())
        };
        if open == 0 || !self.prefs(|p| p.on("tabs-and-windows.ask-before-closing-a-connected-tab")) {
            return self.close_tabs(&ids);
        }
        let heading = if ids.len() == 1 { format!("Close {title}?") } else { format!("Close {} tabs?", ids.len()) };
        self.confirm(Owner::Shell, &heading, &still_open(open), &["Close"], move |a, _| a.close_tabs(&ids));
    }

    fn remember_tabs(&self, st: &Shell) {
        // Only what can be opened again: saved sessions and the local shell.
        let store = self.store.borrow();
        let place = |p: &PaneState| match p.session.id { 0 => Some("local:".to_string()), id => store.session(id).map(Session::place) };
        let tabs = st.groups.iter().enumerate().flat_map(|(g, group)| group.tabs.iter().map(move |t| (g, t)));
        let tabs: Vec<OpenTab> = tabs.filter_map(|(g, t)| Some(OpenTab { group: g as i32, place: t.pane.as_ref().and_then(place)? })).collect();
        drop(store);
        self.remember(|m| m.open_tabs = tabs);
    }

    /// What is there when the window opens for the first time.
    pub fn start_shell(self: &Rc<Self>) {
        let wanted: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
        let how = self.prefs(|p| p.text("general.when-starting"));
        let open: Vec<OpenTab> = match how.as_str() {
            _ if !wanted.is_empty() => vec![],
            "Open the tabs from last time" => self.store.borrow().memory.open_tabs.clone(),
            "Open the startup sessions" => self.prefs(|p| p.ticked("general.open-at-start")).into_iter().map(|place| OpenTab { group: 0, place }).collect(),
            _ => vec![],
        };
        {
            let mut groups: Vec<(i32, Vec<TabState>)> = vec![];
            for tab in open {
                let session = if tab.place == "local:" { Some(sessions::local_shell()) } else { self.store.borrow().by_place(&tab.place).cloned() };
                let Some(session) = session else { continue };
                let new = self.tab_for(Some(self.new_pane(session, None, None)));
                match groups.iter_mut().find(|g| g.0 == tab.group) { Some(g) => g.1.push(new), None => groups.push((tab.group, vec![new])) }
            }
            let mut st = self.shell.borrow_mut();
            if groups.is_empty() {
                let tab = self.tab_for(None);
                st.groups[0].tabs.push(tab);
            } else {
                st.groups = groups.into_iter().map(|(_, tabs)| GroupState { tabs, ..GroupState::new(self.new_id()) }).collect();
                let ids: Vec<i32> = st.groups.iter().map(|g| g.id).collect();
                (st.layout, st.focus) = (Node::tiles(&ids), ids[0]);
            }
            self.show(&mut st);
        }
        if wanted.is_empty() {
            if self.prefs(|p| p.on("general.show-sessions-at-start")) { self.greet(Owner::Shell, 0) }
        } else {
            wanted.iter().for_each(|w| self.open_address(w));
        }
    }

    /// The window was asked to close. False when the user has to answer first.
    pub fn leave_shell(self: &Rc<Self>) -> bool {
        let open = self.shell.borrow().all().filter(|p| p.connected()).count();
        if open > 0 && self.prefs(|p| p.on("tabs-and-windows.ask-before-quitting-with-open-connections")) {
            self.confirm(Owner::Shell, "Leave Zshell?", &still_open(open), &["Leave"], |a, _| a.window_gone(Owner::Shell));
            return false;
        }
        self.window_gone(Owner::Shell);
        true
    }

    // --- groups

    /// Moves a tab into a new group. A tab that is alone leaves an empty one behind.
    fn split_off(self: &Rc<Self>, tab: i32, edge: Edge) {
        let mut st = self.shell.borrow_mut();
        let Some((g, t)) = st.tab_at(tab) else { return };
        let old = st.groups[g].id;
        let mut new = GroupState::new(self.new_id());
        if st.groups[g].tabs.len() == 1 {
            new.tabs.push(self.tab_for(None));
        } else {
            let group = &mut st.groups[g];
            new.tabs.push(group.tabs.remove(t));
            if group.current > t || group.current >= group.tabs.len() { group.current = group.current.saturating_sub(1) }
        }
        st.layout.add(old, new.id, edge);
        st.focus = new.id;
        st.groups.push(new);
        self.show(&mut st);
        self.remember_tabs(&st);
    }

    /// Moves a tab to where it was dragged.
    fn drop_tab(self: &Rc<Self>, tab: i32, goal: Goal) {
        let mut st = self.shell.borrow_mut();
        let Some((g, t)) = st.tab_at(tab) else { return };
        let from = st.groups[g].id;
        let (Goal::Beside(target, _) | Goal::Into(target)) = goal;
        if st.groups.iter().all(|g| g.id != target) || (target == from && (st.groups[g].tabs.len() == 1 || matches!(goal, Goal::Into(_)))) { return }
        let group = &mut st.groups[g];
        let moved = group.tabs.remove(t);
        if group.current > t || group.current >= group.tabs.len() { group.current = group.current.saturating_sub(1) }
        match goal {
            Goal::Into(_) => {
                let to = st.group_at(target);
                st.groups[to].tabs.push(moved);
                st.groups[to].current = st.groups[to].tabs.len() - 1;
                st.focus = target;
            }
            Goal::Beside(_, edge) => {
                let mut new = GroupState::new(self.new_id());
                new.tabs.push(moved);
                st.layout.add(target, new.id, edge);
                st.focus = new.id;
                st.groups.push(new);
            }
        }
        if st.groups.iter().any(|g| g.id == from && g.tabs.is_empty()) {
            st.layout.remove(from);
            st.groups.retain(|g| g.id != from);
        }
        self.show(&mut st);
        self.remember_tabs(&st);
    }

    /// Opens the same session again beside this one.
    fn split(self: &Rc<Self>, tab: i32, edge: Edge) {
        let Some(pane) = self.again(tab, false) else { return };
        let mut st = self.shell.borrow_mut();
        let Some((g, _)) = st.tab_at(tab) else { return };
        let old = st.groups[g].id;
        let mut new = GroupState::new(self.new_id());
        new.tabs.push(self.tab_for(Some(pane)));
        st.layout.add(old, new.id, edge);
        st.focus = new.id;
        st.groups.push(new);
        self.show(&mut st);
        self.remember_tabs(&st);
    }

    /// Another pane for the session of a tab. With `channel` it shares the connection.
    fn again(self: &Rc<Self>, tab: i32, channel: bool) -> Option<PaneState> {
        let (session, typed, base, folder) = {
            let st = self.shell.borrow();
            let (g, t) = st.tab_at(tab)?;
            let p = st.groups[g].tabs[t].pane.as_ref()?;
            (p.session.clone(), p.typed.clone(), p.base.upgrade(), p.folder_now())
        };
        if channel && base.is_none() {
            self.say(Owner::Shell, "A second channel needs an open SSH connection.");
            return None;
        }
        // Passwords typed for this session are good for the new one too.
        Some(PaneState { start_in: folder, ..self.new_pane(session, Some(typed), base.filter(|_| channel)) })
    }

    /// 0 tiles, 1 beside each other, 2 above each other, 3 everything in one group.
    fn arrange(self: &Rc<Self>, how: i32) {
        let mut st = self.shell.borrow_mut();
        let current = st.current_tab();
        let tabs: Vec<TabState> = std::mem::take(&mut st.groups).into_iter().flat_map(|g| g.tabs).collect();
        let (mut full, empty): (Vec<_>, Vec<_>) = tabs.into_iter().partition(|t| t.pane.is_some());
        if full.is_empty() {
            full = empty.into_iter().take(1).collect();
        }
        let mut groups: Vec<GroupState> = vec![];
        for tab in full {
            // Terminals smaller than this are of no use, so the rest goes behind the last one.
            if how == 3 && !groups.is_empty() || groups.len() >= 16 {
                groups.last_mut().unwrap().tabs.push(tab);
            } else {
                groups.push(GroupState { tabs: vec![tab], ..GroupState::new(self.new_id()) });
            }
        }
        let ids: Vec<i32> = groups.iter().map(|g| g.id).collect();
        st.layout = match how { 1 | 2 => Node::line(&ids, how == 1), _ => Node::tiles(&ids) };
        st.groups = groups;
        st.focus = ids[0];
        if let Some((g, t)) = st.tab_at(current) {
            st.focus = st.groups[g].id;
            st.groups[g].current = t;
        }
        self.show(&mut st);
        self.remember_tabs(&st);
    }

    // --- showing

    /// Brings the whole window up to date after tabs changed.
    fn show(self: &Rc<Self>, st: &mut Shell) {
        let order: Vec<i32> = st.layout.places().0.iter().map(|p| p.0).collect();
        st.groups.sort_by_key(|g| order.iter().position(|id| *id == g.id));
        for group in &mut st.groups {
            if let Some(tab) = group.tabs.get_mut(group.current) { tab.news = false }
        }
        self.refresh(st);
        let visible: Vec<i32> = st.groups.iter().filter_map(|g| g.pane()).map(|p| p.id).collect();
        for id in visible {
            // A hidden terminal may have another size than the place it gets now.
            self.fit(st, id);
        }
        self.follow(st);
        self.grab();
    }

    /// Names, places and states, without touching the pictures of the terminals.
    fn refresh(&self, st: &mut Shell) {
        let data = self.data();
        let (places, lines) = st.layout.places();
        let titles = self.prefs(|p| p.on("look.terminal-title"));
        let mut number = 0;
        let mut groups = vec![];
        let mut panes = vec![];
        for (g, group) in st.groups.iter().enumerate() {
            let rows = group.tabs.iter().map(|t| {
                number += 1;
                let shown = t.pane.as_ref().and_then(|p| p.title.clone()).filter(|_| titles && t.name.is_none());
                Tab {
                    id: t.id,
                    title: shown.unwrap_or_else(|| t.title()).into(),
                    number,
                    state: t.pane.as_ref().map_or(3, |p| status_number(p.status)),
                    color: t.color,
                    news: t.news,
                    start: t.pane.is_none(),
                    locked: t.locked,
                    hint: t.pane.as_ref().map(|p| address_of(&p.session)).unwrap_or_default().into(),
                }
            });
            put(&group.rows, rows.collect());
            let at = places[g].1;
            groups.push(Group {
                id: group.id, x: at.x, y: at.y, w: at.w, h: at.h, tabs: group.rows.clone().into(), current: group.current as i32, start: group.pane().is_none(),
            });
            panes.push(group.pane().map(PaneState::row).unwrap_or_default());
        }
        // Panes go first: a new group looks for its pane as soon as it is there.
        put(&st.panes, panes);
        put(&st.group_rows, groups);
        put(&st.splits, lines.iter().enumerate().map(|(i, l)| Split { id: i as i32, x: l.at.x, y: l.at.y, w: l.at.w, h: l.at.h, across: l.across }).collect());
        data.set_focus(st.focus);
        self.refresh_status(st);
    }

    /// Shows what changed around the terminals, but not in their tabs.
    pub fn refresh_panes(&self, st: &Shell) { put(&st.panes, st.groups.iter().map(|g| g.pane().map(PaneState::row).unwrap_or_default()).collect()) }

    pub fn refresh_status(&self, st: &Shell) {
        let data = self.data();
        let pane = st.focused();
        let count = st.all().filter(|p| p.status == Status::Open).count();
        let sessions = if count == 1 { "1 session".to_string() } else { format!("{count} sessions") };
        data.set_tab_count(st.groups.iter().map(|g| g.tabs.len() as i32).sum());
        data.set_several(pane.is_some());
        data.set_connected(pane.is_some_and(|p| matches!(p.status, Status::Open | Status::Connecting)));
        data.set_logging(pane.is_some_and(|p| p.screen.log_path().is_some()));
        let Some(p) = pane else {
            data.set_window_title("Zshell".into());
            data.set_status(crate::Status { address: "Ready".into(), sessions: sessions.into(), ..Default::default() });
            return;
        };
        let title = match p.title.as_ref().filter(|_| p.look.titles) {
            Some(t) => format!("{} - {t} - Zshell", p.session.name),
            None => format!("{} - Zshell", p.session.name),
        };
        data.set_window_title(title.into());
        let size = p.screen.size();
        let (ssh, remote) = (p.plan.is_some(), p.remote());
        let d = &p.details;
        let facts = [("Server", &d.software), ("Way", &d.route), ("Signed in with", &d.sign_in), ("Host key", &d.host_key), ("Cipher", &d.cipher), ("Key exchange", &d.exchange), ("Delay", &p.delay)];
        let note: Vec<String> = facts.iter().filter(|(_, v)| !v.is_empty() && p.connected()).map(|(n, v)| format!("{n}: {v}")).collect();
        let address = address_of(&p.session);
        let words = match p.status { Status::Connecting => format!("Connecting to {address}..."), Status::Lost if remote => format!("{address} (connection lost)"), Status::Ended(_) => format!("{address} (closed)"), _ => address };
        let status = crate::Status {
            address: words.into(),
            protocol: match p.session.protocol().as_str() { "SSH" => "SSH2".into(), "Local shell" => "Shell".into(), "Remote desktop" => "RDP".into(), p => p.to_uppercase().into() },
            secure: ssh && p.connected(),
            term: p.session.values.session().text("terminal.reports-itself-as").into(),
            size: format!("{}x{}", size.cols, size.rows).into(),
            place: format!("{},{}", p.line, p.column).into(),
            sessions: sessions.into(),
            note: note.join("\n").into(),
        };
        if data.get_status() != status { data.set_status(status) }
    }

    /// The address bar and the panes follow the terminal with the keyboard.
    fn follow(self: &Rc<Self>, st: &Shell) {
        let data = self.data();
        data.set_address(st.focused().map(|p| address_of(&p.session)).unwrap_or_default().into());
        if let Some(p) = st.focused() {
            data.set_font_name(p.look.family.as_str().into());
            data.set_font_size(format!("{}", p.look.size).into());
            self.view().set_alt_free(!p.look.alt_is_meta);
            #[cfg(target_os = "macos")]
            os::window::option_keys(self.ui.window(), p.look.right_alt_is_meta);
        }
        let name = st.focused().map_or("UTF-8".into(), |p| p.session.values.session().text("terminal.text-encoding"));
        data.set_encoding(name.into());
        self.show_commands(&st.focused().map(|p| command_set(&p.session)).unwrap_or_default());
        self.fill_tunnels(st);
        self.fill_folder(st);
    }

    fn fill_tunnels(&self, st: &Shell) {
        let data = self.data();
        let rows: Vec<Tunnel> = st.focused().map(|p| p.tunnels.iter().map(|t| {
            let mut cells: Vec<SharedString> = t.rule.cells().iter().map(Into::into).collect();
            cells.push(if p.status == Status::Open { t.status() } else { "Opens with the connection".into() }.into());
            Tunnel { on: t.wanted.load(std::sync::atomic::Ordering::Relaxed), cells: model(cells) }
        }).collect()).unwrap_or_default();
        // The cells are lists inside of rows, which only compare by where they are.
        let now = data.get_tunnels();
        let same = now.row_count() == rows.len() && now.iter().zip(&rows).all(|(a, b)| a.on == b.on && a.cells.iter().eq(b.cells.iter()));
        if !same { put_in(now, rows, |m| data.set_tunnels(m)) }
    }

    /// A pane has something new to show.
    fn wake(self: &Rc<Self>, id: i32) {
        let mut st = self.shell.borrow_mut();
        let Some((g, t)) = st.place(id) else { return };
        let mut renamed = false;
        let mut rings = false;
        for note in st.pane(id).unwrap().screen.take_notes() {
            match note {
                Note::Size(rows, cols) => {
                    let now = st.pane(id).unwrap().screen.size();
                    let wish = (if cols == 0 { now.cols } else { cols }, if rows == 0 { now.rows } else { rows });
                    if st.groups[g].current == t { self.make_room(&st, id, wish) }
                }
                Note::Print(paper) => self.print(id, &st, paper),
                Note::Transfer(find, rx) => later(move |a| a.modem_found(id, find, rx)),
                Note::Title(title) => { st.pane_mut(id).unwrap().title = title.filter(|t| !t.trim().is_empty()); renamed = true; }
                Note::Copy(text) => self.clip.borrow_mut().set(text, false),
                Note::Bell => rings = true,
            }
        }
        if rings { self.ring(st.pane_mut(id).unwrap()) }
        if st.groups[g].current != t {
            if st.pane(id).unwrap().screen.take_output() && !st.groups[g].tabs[t].news {
                st.groups[g].tabs[t].news = true;
                renamed = true;
            }
        } else {
            st.pane(id).unwrap().screen.take_output();
            if !st.dirty.contains(&id) {
                st.dirty.push(id);
            }
            if st.drawn.elapsed() >= FRAME { self.draw(&mut st) } else { self.soon() }
        }
        if renamed {
            self.refresh(&mut st);
        }
    }

    fn ring(self: &Rc<Self>, pane: &mut PaneState) {
        let v = pane.session.values.session();
        let how = v.text("bell.when-the-bell-rings");
        if v.on("bell.mark-the-window-if-it-is-in-the-background") { crate::window::call(self.ui.window()) }
        // A bell that rings all the time is quiet for a while.
        let (within, rest) = (v.number("bell.seconds").max(0.0), v.number("bell.unmute-after").max(0.0));
        pane.rung.retain(|at| at.elapsed().as_secs_f64() < within.max(rest));
        pane.rung.push(Instant::now());
        let file = v.text("bell.sound-file");
        if how == "None" || pane.rung.len() > 2 {
            return;
        }
        if how.starts_with("Play") && !file.is_empty() { self.runtime.spawn(os::play(store::expand(&file))); } else { self.runtime.spawn(os::bell()); }
    }

    /// Draws a moment from now.
    fn soon(self: &Rc<Self>) {
        if !self.frame.running() {
            self.frame.start(TimerMode::SingleShot, FRAME, || {
                if let Some(app) = app() { app.draw(&mut app.shell.borrow_mut()) }
            });
        }
    }

    fn draw(self: &Rc<Self>, st: &mut Shell) {
        let scale = self.scale();
        for id in std::mem::take(&mut st.dirty) {
            let Some((g, t)) = st.place(id) else { continue };
            if st.groups[g].current != t || st.groups[g].area.0 <= 0.0 {
                continue;
            }
            let look = st.pane(id).unwrap().look.clone();
            let painter = st.painter(&look, scale);
            let has_keys = st.has_keys && st.groups[g].id == st.focus;
            let lit = st.lit;
            let Shell { groups, painters, panes, .. } = &mut *st;
            let (pane, painter) = (groups[g].tabs[t].pane.as_mut().unwrap(), &mut painters[painter]);
            let Some(view) = pane.screen.view(has_keys, lit) else {
                // The program asked for a still picture for a moment.
                st.dirty.push(id);
                self.soon();
                continue;
            };
            for (r, cells) in view.rows.iter().enumerate() {
                if pane.shown.get(r) == Some(cells) {
                    continue;
                }
                let image = Image::from_rgba8(painter.row(cells));
                if r < pane.rows.row_count() { pane.rows.set_row_data(r, image) } else { pane.rows.push(image) }
            }
            while pane.rows.row_count() > view.rows.len() {
                pane.rows.remove(pane.rows.row_count() - 1);
            }
            pane.shown = view.rows;
            (pane.history, pane.offset, pane.line, pane.column) = (view.history, view.offset, view.line, view.column);
            (pane.cursor_row, pane.grabs, pane.blinks, pane.back) = (view.row, view.grabs, view.blinks, view.back);
            let row = pane.row();
            if panes.row_data(g).is_some_and(|old| old != row) {
                panes.set_row_data(g, row);
            }
        }
        self.refresh_status(st);
        st.drawn = Instant::now();
        self.beat(st);
    }

    /// Keeps blinking going while something on screen blinks.
    fn beat(&self, st: &mut Shell) {
        let Some(every) = st.groups.iter().filter_map(GroupState::pane).filter(|p| p.blinks).map(|p| p.look.blink).min() else {
            self.blink.stop();
            // Nothing may stay dark when the last one stops.
            st.lit = true;
            return;
        };
        if self.blink.running() { return }
        self.blink.start(TimerMode::SingleShot, every, || {
            let Some(a) = app() else { return };
            let mut st = a.shell.borrow_mut();
            st.lit = !st.lit;
            st.dirty = st.groups.iter().filter_map(GroupState::pane).filter(|p| p.blinks).map(|p| p.id).collect();
            a.draw(&mut st);
        });
    }

    /// Changes the window so that this terminal gets as many columns and rows.
    fn make_room(&self, st: &Shell, id: i32, (cols, rows): (usize, usize)) {
        let Some((g, _)) = st.place(id) else { return };
        let (now, (w, h)) = (st.pane(id).unwrap().screen.size(), st.groups[g].area);
        let window = self.ui.window();
        if w <= 0.0 || window.is_maximized() || window.is_fullscreen() { return }
        // Half a cell more, because the window may only have sizes of the desktop's own grid.
        let wide = cols.clamp(2, 1000) as f32 * now.cell_w as f32 + now.cell_w as f32 / 2.0 - w;
        let tall = rows.clamp(1, 500) as f32 * now.cell_h as f32 + now.cell_h as f32 / 2.0 - h;
        let size = window.size();
        let grown = |now: u32, more: f32| (now as f32 + more).clamp(300.0, 16000.0) as u32;
        window.set_size(slint::PhysicalSize::new(grown(size.width, wide), grown(size.height, tall)));
    }

    /// Prints text, or what the terminal shows.
    fn print(self: &Rc<Self>, id: i32, st: &Shell, paper: Option<Vec<u8>>) {
        let Some(p) = st.pane(id) else { return };
        let title = p.session.name.clone();
        let (rows, scheme) = (p.screen.view(false, true).map(|v| v.rows), p.look.scheme);
        let work = async move {
            let made = tokio::task::spawn_blocking(move || match paper {
                Some(text) => crate::print::text(&String::from_utf8_lossy(&text), &title),
                None => crate::print::screen(&rows.unwrap_or_default(), &scheme, &title),
            });
            os::paper::send(made.await.map_err(|e| e.to_string())?).await
        };
        self.wait_for(work, |a, done| match done {
            Ok(true) => a.say(Owner::Shell, "Sent to the printer."),
            Ok(false) => {}
            Err(e) => a.say(Owner::Shell, &e),
        });
    }

    /// Fits the terminal into its place, and connects once it has a size.
    fn fit(self: &Rc<Self>, st: &mut Shell, id: i32) {
        let Some((g, _)) = st.place(id) else { return };
        let ((w, h), look) = (st.groups[g].area, st.pane(id).unwrap().look.clone());
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let painter = st.painter(&look, self.scale());
        let (cell_w, cell_h) = (st.painters[painter].cell_w, st.painters[painter].cell_h);
        let size = Size {
            cols: look.fixed.unwrap_or((w / cell_w as f32) as usize).clamp(2, 1000),
            rows: ((h / cell_h as f32) as usize).clamp(1, 500),
            cell_w: cell_w as u16,
            cell_h: cell_h as u16,
        };
        let pane = st.pane_mut(id).unwrap();
        if pane.screen.size() != size {
            pane.shown.clear();
            pane.screen.resize(size);
        }
        self.start(st, id);
        if !st.dirty.contains(&id) {
            st.dirty.push(id);
        }
        self.soon();
    }

    /// Applies changed settings, colors or sizes to every open terminal.
    pub fn restyle(self: &Rc<Self>) {
        let mut st = self.shell.borrow_mut();
        let ids: Vec<i32> = st.all().map(|p| p.id).collect();
        for id in ids {
            {
                let store = self.store.borrow();
                let pane = st.pane_mut(id).unwrap();
                if let Some(saved) = store.session(pane.session.id) {
                    pane.session = saved.clone();
                }
                let look = plan::look(&store, &pane.session.values);
                if look != pane.look {
                    if (&look.picture, &look.placement) != (&pane.look.picture, &pane.look.placement) { pane.picture = picture_of(&look) }
                    pane.screen.configure(look.options.clone(), look.scheme);
                    pane.look = look;
                }
                if let (Some(plan), Ok(Launch::Desktop(new))) = (&pane.desktop_plan, plan::launch(&store, &pane.session)) { *plan.lock().unwrap() = *new }
                match (&pane.plan, &pane.line_plan, plan::launch(&store, &pane.session)) {
                    (Some(plan), _, Ok(Launch::Ssh(new))) => { let mut plan = plan.lock().unwrap(); *plan = ssh::Plan { folder: std::mem::take(&mut plan.folder), ..*new } }
                    (_, Some(plan), Ok(Launch::Line(new))) => *plan.lock().unwrap() = *new,
                    _ => {}
                }
                pane.shown.clear();
                pane.screen.light(plan::lights(&store, &pane.session));
                if let Some(old) = pane.watcher.take() { old.abort() }
                pane.watcher = self.watch_for(pane.id, &pane.session.name, &pane.screen);
            }
            let (g, t) = st.place(id).unwrap();
            if st.groups[g].current == t { self.fit(&mut st, id) }
        }
        if !st.groups[0].tabs.is_empty() {
            self.refresh(&mut st);
            self.follow(&st);
        }
    }

    /// A small terminal with sample text, for choosing colors and fonts.
    pub fn preview(&self, values: &Values, scale: f32) -> Image {
        let look = Look { picture: None, ..plan::look(&self.store.borrow(), values) };
        let mut st = self.shell.borrow_mut();
        let zoom = std::mem::replace(&mut st.zoom, 0.0);
        let at = st.painter(&look, scale);
        st.zoom = zoom;
        let painter = &mut st.painters[at];
        let (sender, _receiver) = unbounded_channel();
        let size = Size { cols: 96, rows: 7, cell_w: painter.cell_w as u16, cell_h: painter.cell_h as u16 };
        let screen = Screen::new(size, look.options.clone(), look.scheme, sender, || {});
        let mut text = String::from("\x1b[1;32mdemo@server\x1b[0m:\x1b[1;34m/srv/www\x1b[0m$ ls -l --color\r\n-rw-r--r-- 1 demo 4096 \x1b[36mindex.html\x1b[0m \x1b[1mbold\x1b[0m \x1b[4munderlined\x1b[0m \x1b[7mreversed\x1b[0m\r\n\r\n");
        for (i, name) in ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"].iter().enumerate() {
            text.push_str(&format!("\x1b[3{i}m{name}\x1b[0m "));
        }
        text.push_str("\r\n");
        for i in 0..8 { text.push_str(&format!("\x1b[9{i}mbright\x1b[0m ")) }
        text.push_str("\r\n\x1b[1;32mdemo@server\x1b[0m:\x1b[1;34m/srv/www\x1b[0m$ ");
        screen.feed(text.as_bytes());
        let Some(view) = screen.view(true, true) else { return Image::default() };
        let (w, h) = (painter.cell_w * size.cols, painter.cell_h * size.rows);
        let mut whole = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(w as u32, h as u32);
        let pixels = whole.make_mut_slice();
        for (r, cells) in view.rows.iter().enumerate() {
            let line = painter.row(cells);
            let from = r * painter.cell_h * w;
            let n = line.as_slice().len().min(pixels.len() - from);
            pixels[from..from + n].copy_from_slice(&line.as_slice()[..n]);
        }
        Image::from_rgba8(whole)
    }

    // --- news from connections

    fn news(self: &Rc<Self>, id: i32, news: News) {
        let mut st = self.shell.borrow_mut();
        let Some(pane) = st.pane_mut(id) else { return };
        match news {
            News::State(status) => {
                let before = std::mem::replace(&mut pane.status, status);
                if status != Status::Open {
                    pane.delay.clear();
                    pane.folder = Folder::default();
                }
                let (session, server) = (pane.session.clone(), pane.remote());
                if server && status != before { self.note_connection(&session, status) }
                if status == Status::Open && before != status && session.values.session().on("login-steps.run-a-script-after-sign-in") {
                    let v = session.values.session();
                    let (file, words) = (v.text("login-steps.script-file"), v.text("login-steps.script-arguments"));
                    if !file.trim().is_empty() { later(move |a| a.run_script(id, &store::expand(file.trim()), &words)) }
                }
                if status == Status::Open && session.values.session().on("logging.start-when-connected") && pane.screen.log_path().is_none()
                    && let Err(e) = self.start_log(pane, None)
                {
                    self.say(Owner::Shell, &e)
                }
                let tab = st.place(id).map(|(g, t)| st.groups[g].tabs[t].id).unwrap_or_default();
                let after = self.prefs(|p| p.text("tabs-and-windows.when-a-connection-ends"));
                let ended = matches!(status, Status::Ended(_)) && server;
                if status == Status::Open && let Some((g, t)) = st.place(id) && st.groups[g].current == t {
                    let p = st.pane_mut(id).unwrap();
                    if let Some(wish) = p.look.wished.filter(|_| !std::mem::replace(&mut p.sized, true)) { self.make_room(&st, id, wish) }
                }
                self.refresh(&mut st);
                if st.focused().is_some_and(|p| p.id == id) { self.follow(&st) }
                if status == Status::Closed || (ended && after == "Close the tab") {
                    drop(st);
                    return self.close_tabs(&[tab]);
                }
                if ended && after == "Go to the local shell" {
                    let new = self.new_pane(sessions::local_shell(), None, None);
                    let (g, t) = st.place(id).unwrap();
                    st.groups[g].tabs[t].pane = Some(new);
                    self.show(&mut st);
                }
                drop(st);
                self.refresh_sessions();
            }
            News::Details(d) => { pane.details = d; self.refresh_status(&st); }
            News::Delay(d) => { pane.delay = format!("{} ms", d.as_millis().max(1)); self.refresh_status(&st); }
            News::Tunnels(t) => { pane.tunnels = t; self.fill_tunnels(&st); }
            News::Server(base) => { pane.base = base; self.fill_folder(&st); }
            News::Process(pid) => pane.process = Some(pid),
            News::User(name) => {
                let session = pane.session.id;
                drop(st);
                self.keep_user(session, &name);
            }
            News::Notice(text) => self.say(Owner::Shell, &text),
            News::SaveFailed(text) => { drop(st); self.tell(Owner::Shell, 1, "Could not remember the passphrase.", &text); }
            News::Ask(ask) => { drop(st); self.ask(Owner::Shell, id, ask); }
        }
    }

    /// Remembers a typed user name in its session.
    pub fn keep_user(self: &Rc<Self>, session: i32, name: &str) {
        let Some(mut s) = self.store.borrow().session(session).cloned() else { return };
        s.values.set("sign-in.user-name", name);
        let done = self.store.borrow_mut().save(s);
        if let Err(e) = done { self.say(Owner::Shell, &e) }
        self.refresh_sessions();
    }

    /// One line in the list of connections, if the user wants one.
    pub fn note_connection(&self, session: &Session, status: Status) {
        let Some(file) = self.prefs(|p| p.on("logs.keep-a-list-of-connections").then(|| p.text("logs.file"))) else { return };
        let word = match status { Status::Open => "connected", Status::Lost => "lost", Status::Ended(_) => "closed", _ => return };
        let line = format!("{}  {word:<10} {}  {}\n", clock::short(clock::seconds()), session.name, session.address());
        let path = store::expand(&file);
        use std::io::Write;
        let _ = path.parent().map(std::fs::create_dir_all);
        let _ = std::fs::File::options().create(true).append(true).open(path).and_then(|mut f| f.write_all(line.as_bytes()));
    }

    // --- logs

    pub fn log_file(&self, session: &Session) -> std::path::PathBuf {
        let name = log::fill(&session.values.session().text("logging.path"), &session.name.replace('/', "_"), 0);
        // A relative path lies in the folder for logs.
        store::expand(&self.prefs(|p| p.text("logs.folder"))).join(store::expand(&name))
    }

    pub fn start_log(&self, pane: &mut PaneState, path: Option<std::path::PathBuf>) -> Result<(), String> {
        let path = path.unwrap_or_else(|| self.log_file(&pane.session));
        let v = pane.session.values.session();
        let stamp = if v.on("logging.put-the-time-before-each-line") { v.text("logging.time-format") } else { String::new() };
        let log = log::Log::start(&path, v.on("logging.replace-a-file-with-the-same-name"), v.on("logging.with-codes"), &stamp, &pane.session.name);
        pane.screen.log_to(Some(log.map_err(|e| format!("Could not write the log {}: {e}", path.display()))?));
        pane.last_log = Some(path);
        Ok(())
    }

    fn log_start(self: &Rc<Self>) {
        let (id, start, ask) = {
            let st = self.shell.borrow();
            let Some(p) = st.focused() else { return };
            (p.id, self.log_file(&p.session), p.session.values.session().on("logging.ask-for-the-file-each-time"))
        };
        let begin = move |a: &Rc<App>, path: Option<std::path::PathBuf>| {
            let mut st = a.shell.borrow_mut();
            let Some(p) = st.pane_mut(id) else { return };
            match a.start_log(p, path) {
                Ok(()) => a.say(Owner::Shell, &format!("Writing to {}", store::shorten(p.last_log.as_deref().unwrap_or(std::path::Path::new(""))))),
                Err(e) => a.say(Owner::Shell, &e),
            }
            a.refresh_status(&st);
        };
        if ask {
            self.choose_path(Owner::Shell, Pick::Save, "Write the log to", &start.to_string_lossy(), move |a, path| begin(a, Some(path)));
        } else {
            begin(self, None);
        }
    }

    // --- keyboard and mouse

    fn key(self: &Rc<Self>, id: i32, text: &str, mods: Mods) {
        // A dialog is open, so nothing may reach the terminal behind it.
        if self.view().get_blocked() {
            return;
        }
        let st = self.shell.borrow();
        let Some(pane) = st.pane(id) else { return };
        let screen = pane.screen.clone();
        let only_shift = mods.shift && !mods.ctrl && !mods.alt && !mods.meta;
        let page = screen.size().rows.saturating_sub(1).max(1) as i32;
        match text {
            "\u{F72C}" if only_shift => return screen.scroll(page),
            "\u{F72D}" if only_shift => return screen.scroll(-page),
            _ => {}
        }
        let look = &pane.look;
        if text == "\u{F72F}" && look.scroll_lock {
            let held = screen.pause();
            drop(st);
            return self.say(Owner::Shell, if held { "The output is paused. Press Scroll Lock again to go on." } else { "" });
        }
        let held = crate::window::held();
        let (mut text, mut mods) = (text.to_string(), mods);
        let code = held.code;
        if held.right_alt && look.right_alt_is_meta && !held.plain.is_empty() {
            // The layout may have made another character of it.
            (text, mods.alt) = (if mods.shift { held.plain.to_uppercase() } else { held.plain }, true);
        }
        let text = text.as_str();
        if mods.ctrl && !mods.shift && !mods.alt && self.prefs(|p| p.on("keyboard-and-mouse.ctrl-c-copies-and-ctrl-v-pastes")) {
            let copies = text.eq_ignore_ascii_case("c") && screen.selected().is_some();
            if copies || text.eq_ignore_ascii_case("v") {
                drop(st);
                return self.act(if copies { "copy" } else { "paste" }, 0);
            }
        }
        // The Command key belongs to the program. What the menus do not know ends here.
        if cfg!(target_os = "macos") && mods.meta {
            let act = match text.to_lowercase().as_str() { "c" => "copy", "v" => "paste", "a" => "select-all", "f" => "find", "k" => "clear-both", _ => return };
            drop(st);
            return self.act(act, 0);
        }
        if pane.moving.is_some() && (text == "\u{1b}" || (mods.ctrl && text.eq_ignore_ascii_case("c"))) { return self.modem_stop(id) }
        if st.is_locked(id) { drop(st); return self.say(Owner::Shell, "This tab is locked. Unlock it with Tab, Lock.") }
        if let Some(key) = crate::keymap::Key::pressed(text, mods) && self.mapped(&key) { return }
        // Ctrl with F1 to F12 stands for the first quick commands.
        if let Some(n) = text.chars().next().and_then(|c| (c as u32).checked_sub(0xF704)).filter(|n| *n < 12 && mods.ctrl && !mods.shift && !mods.alt)
            && pane.session.values.session().on("extras.ctrl-f1-to-ctrl-f12-run-commands")
        {
            let set = command_set(&pane.session);
            let command = self.store.borrow().commands.iter().filter(|c| c.set == set).nth(n as usize).cloned();
            if let Some(c) = command { drop(st); return self.send(&c.text, 0, c.enter) }
        }
        // Where a key has a third character, Ctrl+Alt writes it, as AltGr does.
        if mods.ctrl && mods.alt && !mods.meta && look.altgr && let Some(text) = code.and_then(|c| os::altgr::text(c, mods.shift)) {
            let plain = Mods { ctrl: false, alt: false, ..mods };
            return st.reached(id, self.view().get_typing()).iter().for_each(|s| { s.key(&text, plain); });
        }
        // Each terminal encodes the key itself, since their modes can differ.
        st.reached(id, self.view().get_typing()).iter().for_each(|s| { s.key(text, mods); });
    }

    /// Text from an input method.
    fn typed(&self, id: i32, text: &str) {
        if self.view().get_blocked() {
            return;
        }
        let st = self.shell.borrow();
        if st.is_locked(id) { return }
        for screen in st.reached(id, self.view().get_typing()) {
            screen.unselect();
            screen.to_bottom();
            screen.send(text.as_bytes());
            screen.changed();
        }
    }

    pub fn send(&self, text: &str, scope: i32, enter: bool) {
        let st = self.shell.borrow();
        let id = st.focused().map_or(-1, |p| p.id);
        if st.is_locked(id) { return self.say(Owner::Shell, "This tab is locked. Unlock it with Tab, Lock.") }
        for screen in st.reached(id, scope) {
            screen.to_bottom();
            let mut bytes = screen.as_typed(text.trim_end_matches('\n'), false);
            if enter { bytes.extend(screen.enter()) }
            let pace = st.all().find(|p| Arc::ptr_eq(&p.screen, &screen)).map(|p| plan::pace(&p.session)).unwrap_or_default();
            self.type_into(&screen, &pace, bytes);
        }
    }

    /// Sends codes as they are.
    pub fn send_raw(&self, text: &str) {
        let st = self.shell.borrow();
        let id = st.focused().map_or(-1, |p| p.id);
        if !st.is_locked(id) { st.reached(id, self.view().get_typing()).iter().for_each(|s| s.send(text)) }
    }

    pub fn to_terminal(&self, key: &crate::keymap::Key) {
        let st = self.shell.borrow();
        let id = st.focused().map_or(-1, |p| p.id);
        let (text, mods) = key.parts();
        if !st.is_locked(id) { st.reached(id, self.view().get_typing()).iter().for_each(|s| { s.key(text, mods); }) }
    }

    /// The terminal in use, or -1.
    pub fn focused_pane(&self) -> i32 { self.shell.borrow().focused().map_or(-1, |p| p.id) }

    pub fn show_pane(self: &Rc<Self>, pane: i32) {
        let mut st = self.shell.borrow_mut();
        let Some((g, t)) = st.place(pane) else { return };
        st.focus = st.groups[g].id;
        st.groups[g].current = t;
        self.show(&mut st);
    }

    pub fn name_tab(self: &Rc<Self>, pane: i32, name: &str) {
        let mut st = self.shell.borrow_mut();
        let Some((g, t)) = st.place(pane) else { return };
        st.groups[g].tabs[t].name = Some(name.to_string()).filter(|n| !n.is_empty());
        self.refresh(&mut st);
    }

    /// Changes a setting of the terminal in use. False if there is none.
    pub fn change_current(self: &Rc<Self>, key: &str, value: &str) -> bool {
        let id = self.focused_pane();
        if id >= 0 { self.change_open(id, key, value) }
        id >= 0
    }

    fn mouse(self: &Rc<Self>, id: i32, kind: i32, button: i32, x: f32, y: f32, mods: Mods) {
        let mut st = self.shell.borrow_mut();
        let Some((screen, shift_selects)) = st.pane(id).map(|p| (p.screen.clone(), p.look.shift_selects)) else { return };
        match kind {
            0 => {
                // Holding Shift keeps the mouse for selecting.
                if screen.wants_mouse() && !(mods.shift && shift_selects) {
                    st.drag = Drag::Report;
                    return screen.mouse(x, y, button as u8, MouseKind::Down, mods);
                }
                match button {
                    0 if mods.ctrl && self.prefs(|p| p.on("keyboard-and-mouse.links")) => {
                        if let Some(link) = screen.link_at(x, y) {
                            drop(st);
                            self.open_with_desktop(Owner::Shell, &link);
                        }
                    }
                    0 if mods.shift && screen.selected().is_some() => {
                        st.drag = Drag::Select;
                        screen.extend(x, y);
                    }
                    0 => {
                        let c = &st.clicks;
                        let again = c.at.elapsed() < Duration::from_millis(400) && (c.x - x).abs() < 6.0 && (c.y - y).abs() < 6.0;
                        let count = if again { c.count % 3 + 1 } else { 1 };
                        st.clicks = Clicks { at: Instant::now(), x, y, count };
                        st.drag = Drag::Select;
                        screen.select(x, y, count, mods.alt);
                    }
                    _ => {
                        let which = if button == 1 { "keyboard-and-mouse.middle-button" } else { "keyboard-and-mouse.right-button" };
                        let what = self.prefs(|p| p.text(which));
                        drop(st);
                        match what.as_str() {
                            "Paste the clipboard" => self.act("paste", 0),
                            "Paste the selection" => self.act("paste-selection", 0),
                            "Session properties" => self.act("properties", 0),
                            _ => {}
                        }
                    }
                }
            }
            1 => {
                let drag = std::mem::replace(&mut st.drag, Drag::Nothing);
                match drag {
                    Drag::Report => screen.mouse(x, y, button as u8, MouseKind::Up, mods),
                    Drag::Select => match screen.selected() {
                        Some(text) => {
                            let text = self.trimmed(text);
                            // Selected text can always be pasted with the middle button.
                            if self.prefs(|p| p.on("keyboard-and-mouse.copy-as-soon-as-text-is-selected")) {
                                self.clip.borrow_mut().set(text.clone(), false);
                            }
                            self.clip.borrow_mut().set(text, true);
                        }
                        None => screen.unselect(),
                    },
                    Drag::Nothing => {}
                }
            }
            _ => match st.drag {
                Drag::Select => {
                    let size = screen.size();
                    if y < 0.0 { screen.scroll(1) } else if y > (size.rows * size.cell_h as usize) as f32 { screen.scroll(-1) }
                    screen.extend(x, y);
                }
                Drag::Report => screen.mouse(x, y, button as u8, MouseKind::Move, mods),
                Drag::Nothing if screen.wants_mouse() => screen.mouse(x, y, 3, MouseKind::Move, mods),
                Drag::Nothing => {}
            },
        }
    }

    fn trimmed(&self, text: String) -> String {
        if !self.prefs(|p| p.on("keyboard-and-mouse.leave-out-spaces-at-line-ends")) {
            return text;
        }
        let end = if text.ends_with('\n') { "\n" } else { "" };
        text.lines().map(str::trim_end).collect::<Vec<_>>().join("\n") + end
    }

    fn paste(self: &Rc<Self>, id: i32, text: String) {
        if text.is_empty() {
            return;
        }
        let Some((screen, pace)) = self.shell.borrow().pane(id).map(|p| (p.screen.clone(), plan::pace(&p.session))) else { return };
        if self.shell.borrow().is_locked(id) { return self.say(Owner::Shell, "This tab is locked. Unlock it with Tab, Lock.") }
        let paste = move |a: &App, text: &str| {
            screen.unselect();
            screen.to_bottom();
            a.type_into(&screen, &pace, screen.as_typed(text, !screen.runs_pastes()));
        };
        let several = text.trim_end().contains('\n');
        let joined = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
        match self.prefs(|p| p.text("keyboard-and-mouse.several-lines-at-once")).as_str() {
            "Join into one line" if several => paste(self, &joined(&text)),
            // Programs that know about pasting wait for Enter, so there is nothing to warn about.
            "Ask first" if several && self.shell.borrow().pane(id).is_some_and(|p| p.screen.runs_pastes()) => {
                let lines = text.trim_end().lines().count();
                let start: String = text.lines().take(6).map(|l| l.chars().take(70).collect::<String>() + "\n").collect();
                let note = format!("Each line runs as soon as it arrives.\n\n{}{}", start.trim_end(), if lines > 6 { "\n..." } else { "" });
                self.confirm(Owner::Shell, &format!("Paste {lines} lines?"), &note, &["Paste", "Join into One Line"], move |a, n| {
                    if n == 1 { paste(a, &text) } else { paste(a, &joined(&text)) }
                });
            }
            _ => paste(self, &text),
        }
    }

    // --- commands

    /// Everything menus, buttons and shortcuts can do.
    pub fn act(self: &Rc<Self>, name: &str, n: i32) {
        const ME: Owner = Owner::Shell;
        if self.is_locked() { return }
        let (view, tab) = (self.view(), self.shell.borrow().current_tab());
        match name {
            "new" => return self.edit_session(ME, None, String::new()),
            "open" => return self.sessions_window(ME),
            "shell" => return self.open_session(sessions::local_shell()),
            "window" => return self.another(ME, false, None),
            "exit" => { self.leave_shell(); return }
            "raise" => return self.raise(ME),
            "about" => return self.about(ME),
            "update" => return self.check_updates(ME),
            "cloud" => return self.cloud_sync(ME),
            "options" => return self.preferences(ME),
            "host-keys" => return self.host_keys(ME),
            "user-keys" => return self.user_keys(ME, None),
            "new-key" => return self.new_key(ME, |a, name| a.tell(ME, 2, &format!("The key {name} is ready."), "Copy its public key to your servers, with Tools, User Key Manager.")),
            "folder" => { let dir = self.store.borrow().sessions_dir(); return self.open_with_desktop(ME, &dir.to_string_lossy()) }
            "import" => return self.import_sessions(ME),
            "export" => return self.export_sessions(ME),
            "theme" => return self.choose_theme(ME, n),
            "see-through" => {
                let on = !self.prefs(|p| p.on("look.make-the-window-see-through"));
                self.change_preference(ME, "look.make-the-window-see-through", on);
                return self.apply_preferences();
            }
            "commands" => return self.commands_window(),
            "agent" => return self.agent_window(ME),
            "profiles" => return self.profiles(ME, None),
            "proxies" => return self.proxies(ME, None),
            "master" => return self.master_window(ME),
            "lock" => return self.lock_screen(ME),
            "highlights" => return self.highlight_sets(None),
            "triggers" => return self.triggers(),
            "scripts" | "script-run" | "script-stop" | "script-record" | "script-save" => return self.script_act(name),
            "find-everywhere" => return self.find_everywhere(),
            "tab-window" => return self.tab_act("window", tab),
            "lock-tab" => return self.tab_act("lock", tab),
            "keys" => return self.keys_window(),
            "new-tab" => { let g = self.shell.borrow().focus; return self.new_tab(g) }
            "log-folder" => {
                let dir = store::expand(&self.prefs(|p| p.text("logs.folder")));
                let _ = std::fs::create_dir_all(&dir);
                return self.open_with_desktop(ME, &dir.to_string_lossy());
            }
            "full-screen" => { view.set_full_screen(!view.get_full_screen()); return self.grab() }
            "compose" => {
                view.set_bar_compose(!view.get_bar_compose());
                view.set_to_compose(view.get_to_compose() + 1);
                if !view.get_bar_compose() { self.grab() }
                return self.save_view();
            }
            "find-bar" => {
                view.set_bar_find(!view.get_bar_find());
                if !view.get_bar_find() {
                    for p in self.shell.borrow().all() { let _ = p.screen.mark_all(None); }
                    self.grab();
                }
                return;
            }
            "find" => { view.set_bar_find(true); view.set_to_find(view.get_to_find() + 1); return }
            "search-changed" => {
                let Some(screen) = self.shell.borrow().focused().map(|p| p.screen.clone()) else { return };
                let text = view.get_search();
                let what = view.get_search_mark().then_some((text.as_str(), view.get_search_regex(), view.get_search_case()));
                if let Err(e) = screen.mark_all(what) { self.say(ME, &e) }
                return;
            }
            "reconnect-all" | "disconnect-all" => {
                for p in self.shell.borrow().all() {
                    p.screen.tell(if name == "reconnect-all" { ToLink::Again } else { ToLink::Disconnect });
                }
                return;
            }
            "bigger" | "smaller" | "normal" => {
                let mut st = self.shell.borrow_mut();
                st.zoom = match name { "bigger" => (st.zoom + 1.0).min(40.0), "smaller" => (st.zoom - 1.0).max(-8.0), _ => 0.0 };
                return self.show(&mut st);
            }
            "group" => return self.split_off(tab, Edge::from(n)),
            "split" => return self.split(tab, if n == 0 { Edge::Right } else { Edge::Bottom }),
            "arrange" => return self.arrange(n),
            "duplicate" => return self.tab_act(if n == 0 { "duplicate" } else { "duplicate-channel" }, tab),
            "rename-tab" => return self.tab_act("rename", tab),
            "close-tab" => return self.tab_act("close", tab),
            "close-others" | "close-all" | "close-group" | "close-right" | "close-local" => return self.tab_act(name, tab),
            "go" | "tab" | "next-group" => {
                let mut st = self.shell.borrow_mut();
                let g = { let f = st.focus; st.group_at(f) };
                if name == "next-group" {
                    st.focus = st.groups[(g + 1) % st.groups.len()].id;
                } else if name == "go" {
                    let count = st.groups[g].tabs.len() as i32;
                    st.groups[g].current = (st.groups[g].current as i32 + n).rem_euclid(count.max(1)) as usize;
                } else {
                    let all: Vec<(usize, usize)> = st.groups.iter().enumerate().flat_map(|(g, group)| (0..group.tabs.len()).map(move |t| (g, t))).collect();
                    let Some((g, t)) = all.get((n - 1).max(0) as usize).copied() else { return };
                    st.focus = st.groups[g].id;
                    st.groups[g].current = t;
                }
                return self.show(&mut st);
            }
            "files" => {
                let from = self.shell.borrow().focused().filter(|p| p.plan.is_some()).map(|p| (p.session.clone(), p.typed.clone()));
                // Servers of older kinds have their files on an FTP server of the same name.
                let plain = self.shell.borrow().focused().filter(|p| matches!(p.session.protocol().as_str(), "Telnet" | "Rlogin")).map(|p| ftp_of(&p.session));
                self.show_window(Owner::Files);
                if let Some(session) = plain { self.open_files(session, None, None) }
                if let Some((session, typed)) = from { self.open_files(session, Some(typed), None) }
                return;
            }
            "add-link" => return self.add_link(ME),
            "properties" if n == 1 => return self.edit_default(ME),
            "properties" => {
                let session = self.shell.borrow().focused().map(|p| p.session.clone());
                return match session {
                    Some(s) if s.id > 0 => self.edit_session(ME, Some(s.id), String::new()),
                    Some(s) if s.id < 0 => self.edit_open(s),
                    _ => self.edit_default(ME),
                };
            }
            _ => {}
        }
        // The rest is about the terminal with the keyboard.
        let Some((id, screen, session)) = self.shell.borrow().focused().map(|p| (p.id, p.screen.clone(), p.session.clone())) else { return };
        match name {
            "copy" => match screen.selected() {
                Some(text) => { let text = self.trimmed(text); self.clip.borrow_mut().set(text, false) }
                None => self.say(ME, "Select some text first."),
            },
            "copy-rtf" => match (screen.selected(), screen.selected_cells()) {
                (Some(plain), Some((rows, scheme))) => {
                    let (font, size) = self.shell.borrow().pane(id).map(|p| (p.look.family.clone(), p.look.size)).unwrap_or_default();
                    let (rtf, html) = (formatted::rtf(&rows, &scheme, &font, size), formatted::html(&rows, &scheme, &font, size));
                    if let Err(e) = self.clip.borrow_mut().set_rich(plain, rtf, html) { self.say(ME, &e) }
                }
                _ => self.say(ME, "Select some text first."),
            },
            "paste" | "paste-selection" => {
                let text = self.clip.borrow_mut().get(name == "paste-selection");
                self.paste(id, text);
            }
            "select-all" => screen.select_all(true),
            "select-screen" => screen.select_all(false),
            "clear-screen" => screen.clear(true, false),
            "clear-history" => screen.clear(false, true),
            "clear-both" => screen.clear(true, true),
            "reset" => screen.reset(),
            "reconnect" => screen.tell(ToLink::Again),
            "disconnect" => screen.tell(ToLink::Disconnect),
            "search-web" => match screen.selected() {
                Some(text) => {
                    let pattern = self.prefs(|p| p.text("advanced.web-search-address"));
                    self.open_with_desktop(ME, &pattern.replace("%s", &percent(text.trim())));
                }
                None => self.say(ME, "Select some text first."),
            },
            "paste-ip" => {
                let st = self.shell.borrow();
                let d = &st.pane(id).unwrap().details;
                let ip = if n == 0 { &d.here } else { &d.there };
                if ip.is_empty() { self.say(ME, "The address is known once a direct connection is open.") } else { screen.paste(ip) }
            }
            "edit-selection" | "edit-screen" | "edit-all" => {
                let text = if name == "edit-selection" { screen.selected() } else { Some(screen.text(name == "edit-all")) };
                let Some(text) = text else { return self.say(ME, "Select some text first.") };
                let path = std::env::temp_dir().join(format!("zshell-output-{}.txt", store::new_uid()));
                match store::write_file(&path, &text) {
                    Ok(()) => { let editor = self.prefs(|p| p.text("advanced.text-editor-for-copied-output")); self.launch(ME, &editor, &path.to_string_lossy()) }
                    Err(e) => self.say(ME, &format!("Could not save the output: {e}")),
                }
            }
            "print" => self.print(id, &self.shell.borrow(), None),
            "print-all" => self.print(id, &self.shell.borrow(), Some(screen.text(true).into_bytes())),
            "print-selection" => match screen.selected() {
                Some(text) => self.print(id, &self.shell.borrow(), Some(text.into_bytes())),
                None => self.say(ME, "Select some text first."),
            },
            "encoding" => self.change_open(id, "terminal.text-encoding", ENCODINGS.get(n.max(0) as usize).copied().unwrap_or("UTF-8")),
            "break" => screen.tell(ToLink::Break),
            "modem-stop" => self.modem_stop(n),
            "xmodem-send" | "ymodem-send" | "zmodem-send" | "xmodem-get" | "ymodem-get" | "zmodem-get" => { self.modem_act(name, id, &screen); }
            "log-start" => self.log_start(),
            "log-stop" => { screen.log_to(None); self.say(ME, "The log is closed."); self.refresh_status(&self.shell.borrow()) }
            "log-view" => {
                let path = self.shell.borrow().pane(id).and_then(|p| p.last_log.clone());
                match path {
                    Some(p) => { let editor = self.prefs(|p| p.text("advanced.text-editor-for-copied-output")); self.launch(ME, &editor, &p.to_string_lossy()) }
                    None => self.act("log-folder", 0),
                }
            }
            "send-file" => self.choose_path(ME, Pick::Open, "Send the text of a file", "~", move |a, path| match std::fs::read(&path) {
                Ok(data) if data.len() <= 4 << 20 => {
                    let pace = a.shell.borrow().pane(id).map(|p| plan::pace(&p.session)).unwrap_or_default();
                    a.type_into(&screen, &pace, screen.as_typed(&String::from_utf8_lossy(&data), false));
                }
                Ok(_) => a.say(ME, "This file is too large to type it into a terminal. Zftp can copy it."),
                Err(e) => a.say(ME, &format!("Could not read the file: {e}")),
            }),
            "schemes" => {
                let now = session.values.session().text("look.color-scheme");
                self.schemes(ME, &now, move |a, name| a.change_open(id, "look.color-scheme", name));
            }
            "save-session" => {
                let old = session;
                self.prompt(ME, "Save As", "Name:", &old.name.clone(), "Saves the session of this tab under a new name.", move |a, name| {
                    let s = Session { id: -1, uid: store::new_uid(), name: name.into(), ..old.clone() };
                    let saved = a.store.borrow_mut().save(s)?;
                    let s = a.store.borrow().session(saved).cloned();
                    if let (Some(s), Some(p)) = (s, a.shell.borrow_mut().pane_mut(id)) { p.session = s }
                    a.refresh_sessions();
                    a.refresh(&mut a.shell.borrow_mut());
                    Ok(())
                });
            }
            "pane-up" | "pane-reload" | "pane-get" | "pane-put" => self.folder_act(id, name, n),
            _ => {}
        }
    }

    /// Changes one setting of an open terminal, and of its session if that is saved.
    fn change_open(self: &Rc<Self>, id: i32, key: &str, value: &str) {
        let saved = {
            let mut st = self.shell.borrow_mut();
            let Some(p) = st.pane_mut(id) else { return };
            p.session.values.set(key, value);
            p.session.clone()
        };
        if saved.id > 0 {
            let done = self.store.borrow_mut().save(saved);
            if let Err(e) = done { self.say(Owner::Shell, &e) }
        }
        self.restyle();
    }

    /// Settings of a tab whose session is not saved.
    fn edit_open(self: &Rc<Self>, session: Session) {
        let id = self.shell.borrow().focused().map_or(-1, |p| p.id);
        self.session_window(Owner::Shell, session, move |a, new, _| {
            if let Some(p) = a.shell.borrow_mut().pane_mut(id) { p.session = new.clone() }
            a.restyle();
            Ok(())
        });
    }

    /// The menu of a tab.
    fn tab_act(self: &Rc<Self>, name: &str, id: i32) {
        if name == "new" {
            return self.new_tab(id);
        }
        let (group, right, others, all, local) = {
            let st = self.shell.borrow();
            let Some((g, t)) = st.tab_at(id) else { return };
            let ids = |tabs: &[TabState]| tabs.iter().map(|t| t.id).collect::<Vec<i32>>();
            let all: Vec<&TabState> = st.groups.iter().flat_map(|g| &g.tabs).collect();
            (
                ids(&st.groups[g].tabs), ids(&st.groups[g].tabs[t + 1..]),
                all.iter().map(|t| t.id).filter(|i| *i != id).collect::<Vec<_>>(), all.iter().map(|t| t.id).collect::<Vec<_>>(),
                all.iter().filter(|t| t.pane.as_ref().is_some_and(|p| p.session.id == 0)).map(|t| t.id).collect::<Vec<_>>(),
            )
        };
        match name {
            "close" => self.ask_close(vec![id]),
            "close-group" => self.ask_close(group),
            "close-right" => self.ask_close(right),
            "close-others" => self.ask_close(others),
            "close-all" => self.ask_close(all),
            "close-local" => self.ask_close(local),
            "group-right" => self.split_off(id, Edge::Right),
            "group-bottom" => self.split_off(id, Edge::Bottom),
            "group-top" => self.split_off(id, Edge::Top),
            "group-left" => self.split_off(id, Edge::Left),
            "split-right" => self.split(id, Edge::Right),
            "split-bottom" => self.split(id, Edge::Bottom),
            // A double click. A session that has ended stays as it is.
            "double" => {
                let open = { let st = self.shell.borrow(); let (g, t) = st.tab_at(id).unwrap(); st.groups[g].tabs[t].pane.as_ref().is_some_and(|p| p.status == Status::Open) };
                if open { self.tab_act("duplicate", id) }
            }
            "duplicate" | "duplicate-channel" => {
                let pane = self.again(id, name == "duplicate-channel");
                if let Some(pane) = pane {
                    { let mut st = self.shell.borrow_mut(); let (g, _) = st.tab_at(id).unwrap(); st.focus = st.groups[g].id; }
                    self.add_pane(pane);
                }
            }
            "reconnect" => {
                let st = self.shell.borrow();
                let (g, t) = st.tab_at(id).unwrap();
                if let Some(p) = &st.groups[g].tabs[t].pane { p.screen.tell(ToLink::Again) }
            }
            "lock" => {
                let mut st = self.shell.borrow_mut();
                let (g, t) = st.tab_at(id).unwrap();
                let tab = &mut st.groups[g].tabs[t];
                tab.locked = !tab.locked && tab.pane.is_some();
                self.refresh(&mut st);
            }
            "window" => {
                let place = {
                    let st = self.shell.borrow();
                    let (g, t) = st.tab_at(id).unwrap();
                    st.groups[g].tabs[t].pane.as_ref().map(|p| if p.session.id > 0 { p.session.place() } else { address_of(&p.session) })
                };
                let Some(place) = place else { return };
                self.another(Owner::Shell, false, Some(place));
                self.say(Owner::Shell, "The session opens in a new window, with a connection of its own.");
            }
            "rename" => {
                let title = { let st = self.shell.borrow(); let (g, t) = st.tab_at(id).unwrap(); st.groups[g].tabs[t].title() };
                self.prompt(Owner::Shell, "Rename Tab", "Name:", &title, "Leave it empty to use the name of the session.", move |a, text| {
                    let mut st = a.shell.borrow_mut();
                    if let Some((g, t)) = st.tab_at(id) { st.groups[g].tabs[t].name = Some(text.to_string()).filter(|n| !n.is_empty()) }
                    a.refresh(&mut st);
                    Ok(())
                });
            }
            _ => if let Some(n) = name.strip_prefix("color-").and_then(|n| n.parse().ok()) {
                let mut st = self.shell.borrow_mut();
                let (g, t) = st.tab_at(id).unwrap();
                st.groups[g].tabs[t].color = n;
                self.refresh(&mut st);
            },
        }
    }

    // --- quick commands and shortcuts

    pub(super) fn refresh_commands(&self) {
        let set = self.shell.borrow().focused().map(|p| command_set(&p.session)).unwrap_or_default();
        self.show_commands(&set);
    }

    fn show_commands(&self, set: &str) {
        let sets = self.store.borrow().command_sets();
        self.data().set_command_sets(texts(sets.iter().map(|s| if s.is_empty() { "Default" } else { s })));
        self.data().set_command_set(if set.is_empty() { "Default".into() } else { set.into() });
        let rows = self.store.borrow().commands.iter().enumerate().filter(|(_, c)| c.set == set).map(|(i, c)| Command { id: i as i32, name: c.name.as_str().into() }).collect();
        put_in(self.data().get_commands(), rows, |m| self.data().set_commands(m));
    }

    fn edit_command(self: &Rc<Self>, at: Option<usize>, done: impl Fn(&Rc<App>) + 'static) {
        let old = at.and_then(|i| self.store.borrow().commands.get(i).cloned()).unwrap_or(store::Command { name: String::new(), text: String::new(), enter: true, set: self.shell.borrow().focused().map(|p| command_set(&p.session)).unwrap_or_default() });
        let opts = vec![
            options::text("name", "Label:", &old.name),
            Opt { text: old.text.as_str().into(), tall: 5, ..options::opt(options::kind::AREA, "text", "Command:") },
            options::check("enter", "Press Enter after it", old.enter),
            options::text("set", "Set:", &old.set),
            options::words("Commands with the same set are on the bar together. Leave it empty for the usual set."),
        ];
        self.form(Owner::Shell, if at.is_some() { "Edit Quick Command" } else { "Add Quick Command" }, opts, "OK", move |a, pages, _, _| {
            let new = store::Command {
                name: options::value(pages, "name").trim().to_string(), text: options::value(pages, "text").to_string(),
                enter: options::find(pages, "enter").and_then(|(o, i)| o.row_data(i)).is_some_and(|o| o.on), set: options::value(pages, "set").trim().to_string(),
            };
            if new.name.is_empty() {
                return Err("Give the command a label.".into());
            }
            {
                let mut store = a.store.borrow_mut();
                match at { Some(i) if i < store.commands.len() => store.commands[i] = new, _ => store.commands.push(new) }
                store.save_commands()?;
            }
            a.refresh_commands();
            done(a);
            Ok(true)
        });
    }

    pub fn commands_window(self: &Rc<Self>) {
        fn fill(a: &App, d: &ToolWindow, row: i32) {
            let all = a.store.borrow().commands.clone();
            d.set_rows(table(all.iter().map(|c| [c.name.clone(), c.text.replace('\n', " "), if c.enter { "Yes" } else { "No" }.into(), c.set.clone()])));
            d.set_current(row.min(all.len() as i32 - 1));
        }
        let act = |a: &Rc<App>, d: &ToolWindow, _: u32, name: &str, row: i32| {
            let weak = d.as_weak();
            let at = row.max(0) as usize;
            let refill = move |a: &Rc<App>, row: i32| if let Some(d) = weak.upgrade() { fill(a, &d, row) };
            match name {
                "Add..." => a.edit_command(None, move |a| refill(a, i32::MAX)),
                "Edit..." | "open" => a.edit_command(Some(at), move |a| refill(a, row)),
                _ => {
                    let mut store = a.store.borrow_mut();
                    let n = store.commands.len();
                    let now = match name {
                        "Remove" if at < n => { store.commands.remove(at); row }
                        "Move Up" if at > 0 => { store.commands.swap(at, at - 1); row - 1 }
                        "Move Down" if at + 1 < n => { store.commands.swap(at, at + 1); row + 1 }
                        _ => return,
                    };
                    let done = store.save_commands();
                    drop(store);
                    a.refresh_commands();
                    refill(a, now);
                    d.set_notice(done.err().unwrap_or_default().into());
                }
            }
        };
        let d = self.tool(Owner::Shell, "Quick Commands", &["Label", "Command", "Enter", "Set"], &[120.0, 210.0, 45.0, 75.0], &["Add...", "Edit...", "Remove", "", "Move Up", "Move Down"], 1, act);
        d.set_note("Buttons of the quick command bar. One click types the command into the terminal.".into());
        fill(self, &d, -1);
    }

    // --- tunnels

    fn tunnel_act(self: &Rc<Self>, name: &str, row: i32) {
        let Some((id, screen)) = self.shell.borrow().focused().map(|p| (p.id, p.screen.clone())) else { return };
        match name {
            "add" => self.edit_tunnel(Owner::Shell, None, true, move |a, rule, keep| {
                screen.tell(ToLink::AddTunnel(rule.clone()));
                if !keep {
                    return Ok(());
                }
                let session = a.shell.borrow().pane(id).map(|p| p.session.id).unwrap_or(-1);
                let Some(mut session) = a.store.borrow().session(session).cloned() else { return Err("The tunnel is open. Save this session first to keep it.".into()) };
                let line = |(on, t): (bool, String)| if on { t } else { format!("!{t}") };
                let mut all: Vec<toml::Value> = session.values.session().entries(options::TUNNELS).into_iter().map(|e| line(e).into()).collect();
                all.push(rule.to_string().into());
                session.values.set(options::TUNNELS, all);
                a.store.borrow_mut().save(session).map(drop)
            }),
            "remove" => {
                screen.tell(ToLink::Tunnel(row.max(0) as usize, false));
                self.say(Owner::Shell, "The tunnel is closed. To remove it for good, see the session properties under Tunneling.");
            }
            _ => {
                let place = self.shell.borrow().pane(id).and_then(|p| p.tunnels.get(row.max(0) as usize).map(|t| t.rule.cells()[1].clone()));
                if let Some(place) = place { self.clip.borrow_mut().set(place, false) }
            }
        }
    }

    /// Asks for a tunnel. `then` also learns if it should be kept in the session.
    pub fn edit_tunnel(self: &Rc<Self>, owner: Owner, old: Option<Rule>, keep: bool, then: impl Fn(&Rc<App>, Rule, bool) -> Result<(), String> + 'static) {
        let rule = old.clone().unwrap_or(Rule { kind: Kind::Local, listen: ("localhost".into(), 0), target: ("localhost".into(), 0) });
        let port = |p: u16| if p == 0 { String::new() } else { p.to_string() };
        let kind = match rule.kind { Kind::Local => 0, Kind::Remote => 1, Kind::Socks => 2 };
        let mut opts = vec![
            options::menu("kind", "Type:", &["Local (Outgoing)", "Remote (Incoming)", "Dynamic (SOCKS4/5)"]).at(kind),
            options::text("host", "Source Host:", &rule.listen.0),
            options::number("port", "Listening Port:", &port(rule.listen.1), ""),
            options::text("to-host", "Destination Host:", &rule.target.0),
            options::number("to-port", "Destination Port:", &port(rule.target.1), ""),
            options::words("A dynamic tunnel needs no destination. Programs choose it themselves, through SOCKS."),
        ];
        if keep { opts.push(options::check("keep", "Keep it in the session", false)) }
        self.form(owner, "Forwarding Rule", opts, "OK", move |a, pages, _, _| {
            let text = |key: &str| options::value(pages, key).trim().to_string();
            let row = |key: &str| options::find(pages, key).and_then(|(o, i)| o.row_data(i)).unwrap_or_default();
            let place = |host: &str, port: &str| Some((text(host), text(port).parse::<u16>().ok().filter(|p| *p > 0)?)).filter(|(h, _)| !h.is_empty());
            let kind = [Kind::Local, Kind::Remote, Kind::Socks][row("kind").value.clamp(0, 2) as usize];
            let listen = place("host", "port").ok_or("The listening port has to be a number from 1 to 65535.")?;
            let target = if kind == Kind::Socks { Some(Default::default()) } else { place("to-host", "to-port") };
            let target = target.ok_or("Fill in the destination host and a port from 1 to 65535.")?;
            then(a, Rule { kind, listen, target }, row("keep").on)?;
            Ok(true)
        });
    }

    // --- the files of the server beside the terminal

    fn fill_folder(self: &Rc<Self>, st: &Shell) {
        let data = self.data();
        let pane = st.focused();
        let files: Vec<FileIcon> = pane.map(|p| {
            let up = (!p.folder.path.0.is_empty() && p.folder.path.0 != b"/").then(|| FileIcon { name: "..".into(), kind: 0 });
            up.into_iter().chain(p.folder.files.iter().map(|e| FileIcon { name: e.name.to_string().into(), kind: files::kind_number(e.kind) })).collect()
        }).unwrap_or_default();
        put_in(data.get_files(), files, |m| data.set_files(m));
        let path = match pane { Some(p) if p.connected() && p.folder.busy => "Loading...".into(), Some(p) if !p.folder.fault.is_empty() => p.folder.fault.clone(), Some(p) => p.folder.path.to_string(), None => String::new() };
        data.set_files_path(path.into());
        data.set_files_ready(pane.is_some_and(|p| p.connected() && p.plan.is_some()));
        // The first look happens when the pane is open and the server is there.
        if self.view().get_pane_files() && let Some(p) = pane && p.connected() && p.folder.place.is_none() && !p.folder.busy && p.folder.fault.is_empty() && p.base.strong_count() > 0 {
            let id = p.id;
            Timer::single_shot(Duration::ZERO, move || if let Some(a) = app() { a.load_folder(id, None) });
        }
    }

    fn load_folder(self: &Rc<Self>, id: i32, path: Option<Raw>) {
        let (place, base, now, over) = {
            let mut st = self.shell.borrow_mut();
            let Some(p) = st.pane_mut(id) else { return };
            p.folder.busy = true;
            p.folder.fault.clear();
            (p.folder.place.clone(), p.base.upgrade(), p.folder.path.clone(), p.session.values.session().text("ssh.files-over"))
        };
        self.fill_folder(&self.shell.borrow());
        let hidden = self.prefs(|p| p.on("files.show-hidden-files"));
        let work = async move {
            let place = match (place, base) {
                (Some(p), _) => p,
                (None, Some(base)) => Place::over(base, &over, None, &|_| {}).await?,
                _ => return Err("There is no connection for files.".to_string()),
            };
            let path = match path { Some(p) => place.real(&p).await?, None if !now.0.is_empty() => now, None => place.home().await? };
            let mut files = place.list(&path).await?;
            files.retain(|e| hidden || !e.name.0.starts_with(b"."));
            files.sort_by_cached_key(|e| (!e.kind.is_folder(), e.name.to_string().to_lowercase()));
            Ok((place, path, files))
        };
        self.wait_for(work, move |a, found| {
            {
                let mut st = a.shell.borrow_mut();
                let Some(p) = st.pane_mut(id) else { return };
                p.folder.busy = false;
                match found {
                    Ok((place, path, files)) => p.folder = Folder { place: Some(place), path, files, ..Default::default() },
                    // Without any folder yet, the server has no files to offer. Only the user tries that again.
                    Err(e) if p.folder.place.is_none() => p.folder.fault = e,
                    Err(e) => a.say(Owner::Shell, &e),
                }
            }
            let st = a.shell.borrow();
            a.fill_folder(&st);
        });
    }

    /// Shows the folder beside a terminal again if it is this one.
    pub fn refresh_folder(self: &Rc<Self>, id: i32, folder: &Raw) {
        if self.shell.borrow().pane(id).is_some_and(|p| p.folder.place.is_some() && p.folder.path == *folder) { self.load_folder(id, None) }
    }

    fn folder_file(&self, id: i32, row: i32) -> Option<(Place, Raw, Entry)> {
        let st = self.shell.borrow();
        let f = &st.pane(id)?.folder;
        let at = row - (!f.path.0.is_empty() && f.path.0 != b"/") as i32;
        let e = f.files.get(usize::try_from(at).ok()?)?;
        Some((f.place.clone()?, f.path.join(&e.name), e.clone()))
    }

    fn folder_act(self: &Rc<Self>, id: i32, name: &str, row: i32) {
        let Some((path, place)) = self.shell.borrow().pane(id).map(|p| (p.folder.path.clone(), p.folder.place.clone())) else { return };
        match name {
            "pane-up" => self.load_folder(id, Some(path.parent())),
            "pane-reload" => self.load_folder(id, None),
            "pane-get" => if let Some((place, from, e)) = self.folder_file(id, row) {
                let folder = self.shell.borrow().pane(id).map(|p| p.session.values.session().text("terminal-file-transfer.folder")).unwrap_or_default();
                let to = Raw::from_path(&store::expand(&folder)).join(&e.name);
                if let Err(e) = std::fs::create_dir_all(store::expand(&folder)) { return self.say(Owner::Shell, &format!("Could not create {folder}: {e}")) }
                let job = self.add_job(place, from, Place::Local, to, &e, false, None);
                self.job(job, |j| j.owner = Owner::Shell);
                self.say(Owner::Shell, &format!("{} goes to {folder}. Zftp shows the progress.", e.name));
                self.pump();
            },
            _ => if let Some(place) = place {
                self.choose_paths(Owner::Shell, Pick::Several, "Upload to the server", "~", move |a, all| {
                    let batch = a.new_batch();
                    for file in all {
                        let from = Raw::from_path(&file);
                        let e = Entry { name: from.name(), kind: FileKind::File, size: file.metadata().map_or(0, |m| m.len()), modified: 0, mode: None, owner: String::new() };
                        let job = a.add_job(Place::Local, from.clone(), place.clone(), path.join(&from.name()), &e, true, None);
                        a.job(job, |j| {
                            (j.owner, j.batch) = (Owner::Shell, batch);
                            j.then = Some(Box::new(move |a, _| a.load_folder(id, None)));
                        });
                    }
                    a.pump();
                });
            },
        }
    }

    // --- start

    /// Runs a few times a second for things that move by themselves.
    pub fn tick(self: &Rc<Self>) {
        if crate::window::has_keyboard(self.ui.window()) {
            let (caps, num) = os::window::lamps();
            self.ui.global::<Data>().set_caps(caps);
            self.ui.global::<Data>().set_num(num);
        }
        if self.view().get_pane_tunnels() { self.fill_tunnels(&self.shell.borrow()) }
        self.tick_files();
        self.tick_schedule();
        self.tick_sync();
        self.tick_lock();
        self.listen_for_files();
    }

    pub fn wire_shell(self: &Rc<Self>) {
        let data = self.data();
        {
            let st = self.shell.borrow();
            data.set_groups(st.group_rows.clone().into());
            data.set_panes(st.panes.clone().into());
            data.set_splits(st.splits.clone().into());
        }
        data.set_encodings(texts(ENCODINGS));
        self.refresh_commands();
        let fonts: Vec<String> = std::iter::once(paint::BUILT_IN_FONT.to_string()).chain(self.fonts()).collect();
        data.set_fonts(texts(fonts));
        on!(data, on_act, |a, name, n| a.act(&name, n));
        on!(data, on_tab_act, |a, name, id| a.tab_act(&name, id));
        on!(data, on_key, |a, id, text, m| a.key(id, &text, mods(&m)));
        on!(data, on_typed, |a, id, text| a.typed(id, &text));
        on!(data, on_mouse, |a, id, kind, button, x, y, m| a.mouse(id, kind, button, x, y, mods(&m)));
        on!(data, on_wheel, |a, id, x, y, delta, m| {
            if m.control && a.prefs(|p| p.on("advanced.zoom")) {
                return a.act(if delta > 0.0 { "bigger" } else { "smaller" }, 0);
            }
            let screen = a.shell.borrow().pane(id).map(|p| p.screen.clone());
            if let Some(s) = screen { s.wheel(x, y, (delta / 20.0).round() as i32, mods(&m)) }
        });
        on!(data, on_files_dropped, |a, id| a.dropped_on_pane(id));
        data.on_drop_note(|id| app().map(|a| a.drop_note(id)).unwrap_or_default().into());
        on!(data, on_resized, |a, group, w, h| {
            let mut st = a.shell.borrow_mut();
            let Some(g) = st.groups.iter().position(|g| g.id == group) else { return };
            st.groups[g].area = (w, h);
            if let Some(id) = st.groups[g].pane().map(|p| p.id) { a.fit(&mut st, id) }
        });
        on!(data, on_focused, |a, group, has| {
            let mut st = a.shell.borrow_mut();
            if !st.groups.iter().any(|g| g.id == group) || !has && st.focus != group { return }
            st.has_keys = has;
            for g in st.groups.iter().filter(|g| g.id == group || g.id == st.focus) {
                if let Some(p) = g.pane() { p.screen.changed() }
            }
            if has && st.focus != group {
                st.focus = group;
                a.refresh(&mut st);
                a.follow(&st);
            }
        });
        on!(data, on_scroll_to, |a, id, offset| if let Some(p) = a.shell.borrow().pane(id) { p.screen.scroll_to(offset.max(0) as usize) });
        on!(data, on_connect, |a, text| a.open_address(&text));
        on!(data, on_select_tab, |a, group, at| {
            let mut st = a.shell.borrow_mut();
            let g = st.group_at(group);
            st.focus = st.groups[g].id;
            st.groups[g].current = (at.max(0) as usize).min(st.groups[g].tabs.len().saturating_sub(1));
            a.show(&mut st);
        });
        on!(data, on_drag_tab, |a, id, to| {
            let mut st = a.shell.borrow_mut();
            let Some((g, t)) = st.tab_at(id) else { return };
            let group = &mut st.groups[g];
            let to = (to.max(0) as usize).min(group.tabs.len() - 1);
            let tab = group.tabs.remove(t);
            group.tabs.insert(to, tab);
            group.current = to;
            a.show(&mut st);
            a.remember_tabs(&st);
        });
        on!(data, on_carry_tab, |a, id, x, y, strip, left, top| {
            let mut st = a.shell.borrow_mut();
            let Some((g, _)) = st.tab_at(id) else { return };
            let size = a.ui.window().size().to_logical(a.scale());
            // Well outside, so that a slip over the edge does nothing.
            let outside = left < -24.0 || top < -24.0 || left > size.width + 24.0 || top > size.height + 24.0;
            let goal = st.layout.goal(x, y, strip, st.groups[g].id, st.groups[g].tabs.len() == 1).filter(|_| !outside);
            let shown = goal.map(|(_, p)| crate::Goal { shown: true, x: p.x, y: p.y, w: p.w, h: p.h }).unwrap_or_default();
            st.carried = Some((id, if outside { Landing::Window } else { goal.map_or(Landing::Nowhere, |g| Landing::At(g.0)) }));
            if a.data().get_goal() != shown { a.data().set_goal(shown) }
        });
        on!(data, on_drop_tab, |a, there| {
            a.data().set_goal(crate::Goal::default());
            let carried = a.shell.borrow_mut().carried.take();
            match carried.filter(|_| there) {
                Some((tab, Landing::At(goal))) => a.drop_tab(tab, goal),
                Some((tab, Landing::Window)) => a.tab_act("window", tab),
                _ => {}
            }
        });
        on!(data, on_split_moved, |a, line, to| {
            let mut st = a.shell.borrow_mut();
            st.layout.drag(line.max(0) as usize, to);
            a.refresh(&mut st);
        });
        on!(data, on_send, |a, text| {
            a.send(&text, a.view().get_scope(), true);
            a.remember(|m| store::latest(&mut m.composed, &text, 30));
            a.refresh_history();
        });
        on!(data, on_run_command, |a, i| {
            let command = a.store.borrow().commands.get(i as usize).cloned();
            if let Some(c) = command { a.send(&c.text, 0, c.enter) }
            a.grab();
        });
        on!(data, on_command_act, |a, name, i| match name.as_str() {
            "add" => a.edit_command(None, |_| {}),
            "set" => { let set = a.store.borrow().command_sets().get(i.max(0) as usize).cloned().unwrap_or_default(); a.change_current("extras.command-set-on-the-button-bar", if set.is_empty() { options::DIRECT } else { &set }); a.refresh_commands() }
            "edit" => a.edit_command(Some(i.max(0) as usize), |_| {}),
            _ => {
                let done = { let mut s = a.store.borrow_mut(); if (i as usize) < s.commands.len() { s.commands.remove(i as usize); } s.save_commands() };
                a.refresh_commands();
                if let Err(e) = done { a.say(Owner::Shell, &e) }
            }
        });
        on!(data, on_find, |a, text, back| {
            let Some(screen) = a.shell.borrow().focused().map(|p| p.screen.clone()) else { return };
            let ui = a.view();
            match screen.find(&text, ui.get_search_regex(), ui.get_search_case(), ui.get_search_around(), back) {
                Ok(true) => a.data().set_message("".into()),
                Ok(false) => a.say(Owner::Shell, "Not found."),
                Err(e) => a.say(Owner::Shell, &e),
            }
            a.remember(|m| store::latest(&mut m.searched, &text, 30));
            a.refresh_history();
        });
        on!(data, on_toggle_tunnel, |a, i| {
            let st = a.shell.borrow();
            let Some(p) = st.focused() else { return };
            let Some(t) = p.tunnels.get(i as usize) else { return };
            p.screen.tell(ToLink::Tunnel(i as usize, !t.wanted.load(std::sync::atomic::Ordering::Relaxed)));
            drop(st);
            Timer::single_shot(Duration::from_millis(150), || if let Some(a) = app() { a.fill_tunnels(&a.shell.borrow()) });
        });
        on!(data, on_tunnel_act, |a, name, row| a.tunnel_act(&name, row));
        on!(data, on_file_open, |a, row| {
            let Some(id) = a.shell.borrow().focused().map(|p| p.id) else { return };
            match a.folder_file(id, row) {
                None => a.folder_act(id, "pane-up", 0),
                Some((_, path, e)) if e.kind.is_folder() => a.load_folder(id, Some(path)),
                Some(_) => a.folder_act(id, "pane-get", row),
            }
        });
        on!(data, on_set_font, |a, family, size| {
            let Some(id) = a.shell.borrow().focused().map(|p| p.id) else { return };
            a.change_open(id, "look.font", &family);
            if size.parse::<f32>().is_ok_and(|s| (5.0..=96.0).contains(&s)) { a.change_open(id, "look.font-size", &size) }
            a.grab();
        });
        on!(data, on_view_changed, |a| {
            a.save_view();
            a.show(&mut a.shell.borrow_mut());
            a.fill_folder(&a.shell.borrow());
        });
        on!(data, on_unlock, |a, password| a.unlock(&password));
        crate::window::watch_keys(self.ui.window(), Owner::Shell);
        crate::window::watch_keys(self.files.window(), Owner::Files);
        self.ui.window().on_close_requested(|| match app() {
            Some(a) if !a.leave_shell() => slint::CloseRequestResponse::KeepWindowShown,
            _ => slint::CloseRequestResponse::HideWindow,
        });
    }
}

/// The encodings in the menu, in its order.
const ENCODINGS: [&str; 12] = crate::options::ENCODINGS;

/// The quick commands a session shows, as the name of their set.
fn command_set(s: &Session) -> String { Some(s.values.session().text("extras.command-set-on-the-button-bar")).filter(|n| n != options::DIRECT && n != "Default").unwrap_or_default() }

fn picture_of(look: &Look) -> Image {
    look.picture.as_ref().and_then(|p| Image::load_from_path(p).ok()).unwrap_or_default()
}

pub fn still_open(connections: usize) -> String {
    if connections == 1 { "One connection is still open. It will be closed.".into() } else { format!("{connections} connections are still open. They will be closed.") }
}

/// "ssh://user@host:22", for the address bar.
pub fn address_of(s: &Session) -> String {
    match s.protocol().as_str() {
        "Local shell" => "local://".into(),
        "Remote desktop" => format!("rdp://{}", s.address()),
        p => format!("{}://{}", p.to_lowercase(), s.address()),
    }
}

/// The FTP server on the host of a session.
pub fn ftp_of(session: &Session) -> Session {
    let (v, mut s) = (session.values.session(), plan::quick(None, "", None));
    for key in ["connection.host", "sign-in.user-name"] { s.values.set(key, v.text(key)) }
    s.values.set("connection.protocol", "FTP");
    s.values.set("connection.port", v.text("extras.ftp-port"));
    s.name = v.text("connection.host");
    s
}

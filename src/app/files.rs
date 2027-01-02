//! The window of Zftp: sides with tabs, and what can be done with the files in them.

use super::*;
use crate::link::Details;
use crate::remote::{self, Entry, Kind, Place, Raw};
use crate::transfer::Exists;
use std::collections::HashSet;
use std::sync::atomic::Ordering::Relaxed;

pub type Secrets = shell::Secrets;

pub fn kind_number(kind: Kind) -> i32 {
    match kind { Kind::Folder => 1, Kind::LinkToFolder => 2, Kind::File => 3, Kind::Link => 4, Kind::Other => 5 }
}

/// The folder to show for a path, which can also lead to a file, or nowhere.
async fn folder_at(place: &Place, path: &Raw) -> Option<Raw> {
    let real = place.real(path).await;
    // An FTP server has gone into the folder by now. SFTP servers also answer for what is not there.
    if let (Place::Ftp(_), Ok(p)) = (place, &real) { return Some(p.clone()) }
    let path = real.unwrap_or_else(|_| path.clone());
    match place.stat(&path).await {
        Ok(Some(e)) if matches!(e.kind, Kind::File | Kind::Other) => Some(path.parent()),
        Ok(Some(_)) => Some(path),
        Ok(None) => None,
        // Not every server lets one look: then the list says what is wrong.
        Err(_) => matches!(place, Place::Sftp(_)).then_some(path),
    }
}

/// Numbers inside names count by their value, so that "2" comes before "10".
pub fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    let number = |from: &mut std::iter::Peekable<std::str::Chars>| {
        let mut digits = String::new();
        while let Some(d) = from.next_if(char::is_ascii_digit) {
            if !(digits.is_empty() && d == '0') { digits.push(d) }
        }
        digits
    };
    loop {
        let by = match (a.peek(), b.peek()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let (x, y) = (number(&mut a), number(&mut b));
                x.len().cmp(&y.len()).then(x.cmp(&y))
            }
            (x, y) => { let by = x.cmp(&y); a.next(); b.next(); by }
        };
        if by.is_ne() {
            return by;
        }
    }
}

/// What waits for a connection.
type Then = Box<dyn FnOnce(&Rc<App>, Place)>;

pub struct FileTab {
    pub id: i32,
    name: Option<String>,
    /// Empty for this computer.
    pub session: Option<Session>,
    secrets: Secrets,
    pub place: Option<Place>,
    /// 0 connecting, 1 open, 2 lost, 3 closed
    pub state: i32,
    note: String,
    details: Details,
    pub path: Raw,
    back: Vec<Raw>,
    forward: Vec<Raw>,
    visited: Vec<String>,
    /// Everything in the folder, and what is shown of it. The first one leads up, except at the top.
    all: Vec<Entry>,
    shown: Vec<Entry>,
    picked: HashSet<Raw>,
    cursor: i32,
    anchor: i32,
    sort: i32,
    down: bool,
    view: i32,
    filter: Option<String>,
    /// Counts the looks into folders. Only the answer to the last one matters.
    turn: u32,
    busy: bool,
    /// 0 binary, 1 text, 2 automatic
    pub mode: i32,
    pub tree: branches::Tree,
    /// What waits for the connection.
    pub then: Option<Then>,
    pub stale: bool,
    loaded: Instant,
    rows: Rc<VecModel<FileRow>>,
}

pub struct SideState {
    pub id: i32,
    pub tabs: Vec<FileTab>,
    pub current: usize,
    strip: Rc<VecModel<Tab>>,
}

/// Files that were copied, to be pasted somewhere else.
#[derive(Clone)]
struct Copied { place: Place, files: Vec<(Raw, Entry)> }

pub struct Desk {
    pub sides: Vec<SideState>,
    pub focus: i32,
    side_rows: Rc<VecModel<Side>>,
    copied: Option<Copied>,
    folder_rows: Rc<VecModel<TreeRow>>,
    synced: bool,
    pub queue: queue::Queue,
    log: Rc<VecModel<SharedString>>,
}

impl FileTab {
    pub fn title(&self) -> String {
        let name = self.name.clone().or_else(|| self.session.as_ref().map(|s| s.name.clone())).unwrap_or_else(|| "Local".into());
        if self.state >= 2 { format!("{name} (Disconnected)") } else { name }
    }
    pub fn is_local(&self) -> bool { self.session.is_none() }
    fn shown_path(&self, path: &Raw) -> String { if self.is_local() { path.shown() } else { path.to_string() } }
    /// Bookmarks belong to a computer.
    fn shelf(&self) -> String { self.session.as_ref().map_or("local".into(), |s| if s.id > 0 { s.place() } else { s.address() }) }

    /// The chosen files, without the way up.
    pub fn chosen(&self) -> Vec<Entry> { self.shown.iter().filter(|e| e.name.0 != b".." && self.picked.contains(&e.name)).cloned().collect() }

    /// Sorts and filters what is in the folder.
    fn arrange(&mut self, natural_order: bool, hidden: bool, left_out: &[String]) {
        let filter = self.filter.as_deref().unwrap_or_default().to_lowercase();
        let mut all: Vec<(String, Entry)> = self.all.iter().map(|e| (e.name.to_string().to_lowercase(), e.clone())).collect();
        all.retain(|(name, _)| (hidden || !name.starts_with('.')) && name.contains(&filter) && !left_out.iter().any(|p| known::glob(p, name)));
        let (sort, down) = (self.sort, self.down);
        all.sort_by(|(x, a), (y, b)| {
            let names = || if natural_order { natural(x, y) } else { x.cmp(y) };
            let by = match sort {
                1 => a.size.cmp(&b.size),
                2 => type_of(a).cmp(&type_of(b)),
                3 => a.modified.cmp(&b.modified),
                4 => a.mode.cmp(&b.mode),
                5 => a.owner.cmp(&b.owner),
                _ => std::cmp::Ordering::Equal,
            };
            let by = by.then_with(names);
            // Folders stand first either way.
            b.kind.is_folder().cmp(&a.kind.is_folder()).then(if down { by.reverse() } else { by })
        });
        let up = Entry { name: "..".into(), kind: Kind::Folder, size: 0, modified: 0, mode: None, owner: String::new() };
        let top = self.path.0.is_empty() || self.path.0 == b"/";
        self.shown = (!top).then_some(up).into_iter().chain(all.into_iter().map(|(_, e)| e)).collect();
        self.picked.retain(|n| self.shown.iter().any(|e| e.name == *n));
        self.cursor = self.cursor.min(self.shown.len() as i32 - 1);
        self.show_rows();
    }

    fn show_rows(&self) {
        let local = self.is_local();
        let new = self.shown.iter().map(|e| {
            let up = e.name.0 == b"..";
            let mut cells: Vec<String> = if up { vec![String::new(); 3] } else {
                vec![if e.kind.is_folder() { String::new() } else { remote::size(e.size) }, type_of(e), if e.modified > 0 { clock::short(e.modified) } else { String::new() }]
            };
            if !local { cells.extend([e.mode.map(|m| remote::letters(e.kind, m)).unwrap_or_default(), e.owner.clone()]) }
            (FileRow { name: e.name.to_string().into(), kind: if up { 0 } else { kind_number(e.kind) }, picked: self.picked.contains(&e.name), cut: false, cells: Default::default() }, cells)
        });
        // Cells are lists of their own, so they are compared by what is in them.
        let new: Vec<_> = new.collect();
        while self.rows.row_count() > new.len() {
            self.rows.remove(self.rows.row_count() - 1);
        }
        for (i, (row, cells)) in new.into_iter().enumerate() {
            let old = self.rows.row_data(i);
            let same = old.as_ref().is_some_and(|o| o.cells.row_count() == cells.len() && o.cells.iter().zip(&cells).all(|(a, b)| a == *b));
            let row = FileRow { cells: if same { old.as_ref().unwrap().cells.clone() } else { texts(cells) }, ..row };
            match old {
                Some(o) if o == row => {}
                Some(_) => self.rows.set_row_data(i, row),
                None => self.rows.push(row),
            }
        }
    }
}

fn type_of(e: &Entry) -> String {
    match e.kind {
        Kind::Folder => "Folder".into(),
        Kind::LinkToFolder | Kind::Link => "Link".into(),
        Kind::Other => "Special".into(),
        Kind::File => match e.name.to_string().rsplit_once('.') {
            Some((name, end)) if !name.is_empty() && !end.is_empty() && end.len() <= 8 => format!("{} File", end.to_uppercase()),
            _ => "File".into(),
        },
    }
}

/// Whether two places are the same connection.
pub fn same(a: &Place, b: &Place) -> bool {
    match (a, b) {
        (Place::Local, Place::Local) => true,
        (Place::Sftp(a), Place::Sftp(b)) => Arc::ptr_eq(a, b),
        (Place::Ftp(a), Place::Ftp(b)) => Arc::ptr_eq(a, b),
        (Place::Scp(a), Place::Scp(b)) => Arc::ptr_eq(a, b),
        _ => false,
    }
}

impl Desk {
    pub fn new() -> Desk {
        Desk { sides: vec![], focus: 0, side_rows: Rc::default(), copied: None, folder_rows: Rc::default(), synced: false, queue: Default::default(), log: Rc::default() }
    }
    fn side_at(&self, id: i32) -> usize { self.sides.iter().position(|s| s.id == id).unwrap_or(0) }
    pub fn tabs(&self) -> impl Iterator<Item = &FileTab> { self.sides.iter().flat_map(|s| &s.tabs) }
    pub fn tab(&self, id: i32) -> Option<&FileTab> { self.tabs().find(|t| t.id == id) }
    pub fn tab_mut(&mut self, id: i32) -> Option<&mut FileTab> { self.sides.iter_mut().flat_map(|s| &mut s.tabs).find(|t| t.id == id) }
    fn place_of(&self, id: i32) -> Option<(usize, usize)> {
        self.sides.iter().enumerate().find_map(|(s, side)| Some((s, side.tabs.iter().position(|t| t.id == id)?)))
    }
    /// The tab in front of a side.
    pub fn front(&self, side: i32) -> Option<&FileTab> { let s = self.sides.get(self.side_at(side))?; s.tabs.get(s.current) }
    pub fn front_mut(&mut self, side: i32) -> Option<&mut FileTab> { let at = self.side_at(side); let s = self.sides.get_mut(at)?; s.tabs.get_mut(s.current) }
    pub fn is_saved(&self, tab: i32) -> bool { self.tab(tab).and_then(|t| t.session.as_ref()).is_some_and(|s| s.id > 0) }
    /// The side files go to from here.
    pub fn other(&self, side: i32) -> Option<i32> {
        let at = self.side_at(side);
        if self.sides.len() < 2 { None } else { Some(self.sides[if at == 0 { 1 } else { at - 1 }].id) }
    }
    /// The server that is meant when a side does not matter: the one with the keyboard, or the one beside it.
    fn server(&self) -> Option<&FileTab> {
        self.front(self.focus).filter(|t| !t.is_local()).or_else(|| self.front(self.other(self.focus)?).filter(|t| !t.is_local()))
    }
    fn number(&self, tab: i32) -> usize { self.tabs().position(|t| t.id == tab).map_or(0, |i| i + 1) }
}

impl App {
    pub fn fdata(&self) -> Files<'_> { self.files.global::<Files>() }

    /// Brings the window up to date.
    pub fn redraw_sides(&self) {
        let desk = &mut *self.desk.borrow_mut();
        if desk.sides.is_empty() {
            return;
        }
        let marks = self.store.borrow().memory.marks.clone();
        let mut rows = vec![];
        let mut n = 0;
        for side in &desk.sides {
            let strip = side.tabs.iter().map(|t| {
                n += 1;
                Tab { id: t.id, title: t.title().into(), number: n, state: t.state, color: 0, news: false, start: false, locked: false, hint: t.session.as_ref().map(shell::address_of).unwrap_or_default().replace("ssh://", "sftp://").into() }
            });
            put(&side.strip, strip.collect());
            let Some(t) = side.tabs.get(side.current) else { continue };
            let old = desk.side_rows.iter().find(|r| r.id == side.id).unwrap_or_default();
            // A list that did not change keeps its model, so that the row stays equal.
            let keep = |old: ModelRc<SharedString>, new: Vec<String>| if old.iter().map(|o| o.to_string()).eq(new.iter().cloned()) { old } else { texts(new) };
            rows.push(Side {
                id: side.id, tabs: side.strip.clone().into(), current: side.current as i32, local: t.is_local(), state: t.state,
                path: t.shown_path(&t.path).into(), note: t.note.as_str().into(), rows: t.rows.clone().into(), sort: t.sort, down: t.down,
                can_back: !t.back.is_empty(), can_forward: !t.forward.is_empty(), view: t.view, history: keep(old.history, t.visited.clone()),
                marks: keep(old.marks, marks.get(&t.shelf()).cloned().unwrap_or_default()), filter: t.filter.clone().unwrap_or_default().into(),
                filtering: t.filter.is_some(), cursor: t.cursor, busy: t.busy,
            });
        }
        put(&desk.side_rows, rows);
        let data = self.fdata();
        data.set_focus(desk.focus);
        let server = desk.server();
        data.set_mode(server.map_or(0, |t| t.mode));
        data.set_encoding(server.and_then(|t| t.session.as_ref()).map_or("UTF-8".into(), |s| s.values.session().text("files.encoding")).into());
        let ftp = server.and_then(|t| match &t.place { Some(Place::Ftp(f)) => Some(f.passive.load(Relaxed)), _ => None });
        data.set_ftp(ftp.is_some());
        data.set_passive(ftp.unwrap_or_default());
        if self.files.global::<Fui>().get_pane_tree() {
            let (focus, rows) = (desk.focus, desk.folder_rows.clone());
            if let Some(t) = desk.front_mut(focus) { self.draw_tree(t, &rows) }
        }
        data.set_synced(desk.synced);
        let Some(t) = desk.front(desk.focus) else { return };
        data.set_connected(!t.is_local() && t.state == 1);
        data.set_remote(!t.is_local());
        data.set_window_title(format!("{} - Zftp", t.title()).into());
        let address = t.session.as_ref().map(shell::address_of).unwrap_or_default().replace("ssh://", "sftp://");
        if data.get_address() != address && t.session.is_some() { data.set_address(address.into()) }
        let chosen = t.chosen();
        let (count, size) = if chosen.is_empty() {
            let all: Vec<&Entry> = t.shown.iter().filter(|e| e.name.0 != b"..").collect();
            let folders = all.iter().filter(|e| e.kind.is_folder()).count();
            (format!("File: {} Folder: {folders}", all.len() - folders), all.iter().filter(|e| !e.kind.is_folder()).map(|e| e.size).sum())
        } else {
            (format!("{} Object(s) are selected", chosen.len()), chosen.iter().filter(|e| !e.kind.is_folder()).map(|e| e.size).sum::<u64>())
        };
        data.set_count(count.into());
        data.set_total(remote::size(size).into());
    }

    /// Adds a line to the log, in front of it the tab it is about.
    pub fn log_line(&self, tab: i32, text: &str) {
        let line = {
            let desk = self.desk.borrow();
            match desk.tab(tab) { Some(t) => format!("[#{} of '{}'] {text}", desk.number(tab), t.name.clone().or(t.session.as_ref().map(|s| s.name.clone())).unwrap_or("Local".into())), None => text.to_string() }
        };
        let (most, file) = self.prefs(|p| (p.number("files.log-lines").clamp(10.0, 100_000.0) as usize, p.on("files.save-log").then(|| p.text("files.log-folder"))));
        let log = self.desk.borrow().log.clone();
        while log.row_count() >= most { log.remove(0); }
        log.push(line.as_str().into());
        if let Some(folder) = file {
            use std::io::Write;
            let now = clock::short(clock::seconds());
            let dir = store::expand(&folder);
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::fs::File::options().create(true).append(true).open(dir.join(format!("{}.log", &now[..10]))).and_then(|mut f| writeln!(f, "{now}  {line}"));
        }
    }

    // --- tabs

    fn new_file_tab(&self, session: Option<Session>, secrets: Option<Secrets>) -> FileTab {
        let id = self.next.get() as i32 + 1;
        self.next.set(id as u32);
        let mode = session.as_ref().map_or(0, |s| match s.values.session().text("files.mode").as_str() { "ASCII" => 1, "Auto" => 2, _ => 0 });
        FileTab {
            id, mode, tree: Default::default(), then: None, name: None, state: if session.is_some() { 0 } else { 1 }, place: session.is_none().then_some(Place::Local), session,
            secrets: secrets.unwrap_or_default(), note: String::new(), details: Details::default(), path: Raw::default(), back: vec![], forward: vec![], visited: vec![],
            all: vec![], shown: vec![], picked: HashSet::new(), cursor: 0, anchor: 0, sort: 0, down: false, view: 0, filter: None,
            turn: 0, busy: false, stale: false, loaded: Instant::now(), rows: Rc::default(),
        }
    }

    fn new_side(&self, tabs: Vec<FileTab>) -> SideState {
        let id = self.next.get() as i32 + 1;
        self.next.set(id as u32);
        SideState { id, tabs, current: 0, strip: Rc::default() }
    }

    fn start_folder(&self) -> Raw {
        let wanted = store::expand(&self.prefs(|p| p.text("files.start-in")));
        Raw::from_path(if wanted.is_dir() { &wanted } else { std::path::Path::new("/") })
    }

    /// The first look of the window: one tab with the files of this computer.
    pub fn start_files(self: &Rc<Self>) {
        if self.desk.borrow().sides.is_empty() {
            let tab = self.new_file_tab(None, None);
            let id = tab.id;
            let side = self.new_side(vec![tab]);
            {
                let mut desk = self.desk.borrow_mut();
                desk.focus = side.id;
                desk.sides.push(side);
            }
            self.look_into(id, Some(self.start_folder()), false);
        }
        self.redraw_sides();
        self.show_jobs();
    }

    /// What happens when Zftp was started by itself.
    pub fn greet_files(self: &Rc<Self>) {
        let wanted: Vec<String> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).collect();
        wanted.iter().for_each(|w| self.connect_files(w, "", ""));
        if wanted.is_empty() && self.prefs(|p| p.on("files.show-sessions-at-start")) { self.greet(Owner::Files, 0) }
    }

    fn local_tab(self: &Rc<Self>, side: i32, path: Option<Raw>) {
        let tab = self.new_file_tab(None, None);
        let id = tab.id;
        {
            let mut desk = self.desk.borrow_mut();
            let at = desk.side_at(side);
            let s = &mut desk.sides[at];
            s.tabs.push(tab);
            s.current = s.tabs.len() - 1;
            desk.focus = desk.sides[at].id;
        }
        self.look_into(id, Some(path.unwrap_or_else(|| self.start_folder())), false);
        self.redraw_sides();
    }

    /// Opens the files of a server, at the right half if there is only one side.
    pub fn open_files(self: &Rc<Self>, session: Session, secrets: Option<Secrets>, folder: Option<Raw>) { self.open_file_tab(session, secrets, folder); }

    /// The same, and tells which tab it is.
    pub fn open_file_tab(self: &Rc<Self>, session: Session, secrets: Option<Secrets>, folder: Option<Raw>) -> i32 {
        if session.protocol() == "Local shell" {
            return -1;
        }
        self.show_window(Owner::Files);
        let saved = session.id;
        let mut tab = self.new_file_tab(Some(session), secrets);
        tab.path = folder.unwrap_or_default();
        let id = tab.id;
        {
            let mut desk = self.desk.borrow_mut();
            let at = desk.side_at(desk.focus);
            if desk.sides.len() == 1 && desk.sides[0].tabs.iter().all(FileTab::is_local) {
                let side = self.new_side(vec![tab]);
                desk.focus = side.id;
                desk.sides.push(side);
            } else {
                let here = desk.sides[at].tabs.iter().any(|t| !t.is_local());
                let at = if here { at } else { desk.sides.iter().rposition(|s| s.tabs.iter().any(|t| !t.is_local())).unwrap_or(desk.sides.len() - 1) };
                let side = &mut desk.sides[at];
                side.tabs.push(tab);
                side.current = side.tabs.len() - 1;
                desk.focus = side.id;
            }
        }
        if saved > 0 { self.store.borrow_mut().used(saved) }
        self.refresh_sessions();
        self.connect_tab(id);
        self.grab_files();
        id
    }

    /// Moves the keyboard to a side that may be new. The closing menu gives it back to the old side first.
    fn focus_side(&self, side: i32) {
        Timer::single_shot(Duration::from_millis(40), move || if let Some(a) = app() {
            a.desk.borrow_mut().focus = side;
            a.redraw_sides();
            a.grab_files();
        });
    }

    pub fn grab_files(&self) { let f = self.files.global::<Fui>(); f.set_grab(f.get_grab() + 1) }

    fn connect_tab(self: &Rc<Self>, id: i32) {
        let (session, secrets, turn) = {
            let mut desk = self.desk.borrow_mut();
            let Some(t) = desk.tab_mut(id) else { return };
            let Some(session) = t.session.clone() else { return };
            t.turn += 1;
            (t.state, t.busy, t.place) = (0, true, None);
            t.note = format!("Connecting to {}...", session.address());
            (session, t.secrets.clone(), t.turn)
        };
        self.redraw_sides();
        let talk: ssh::Talk = Arc::new(move |text: &str| { let text = text.to_string(); later(move |a| a.log_line(id, &text)) });
        let out = Outlet { pane: id as u64, send: Arc::new(|tab, news| later(move |a| a.file_news(tab as i32, news))) };
        let v = session.values.session();
        let program = v.on("sftp.use-another-sftp-program-on-the-server").then(|| v.text("sftp.program-path")).filter(|p| !p.trim().is_empty());
        // An SCP session asks for it by its name.
        let over = match session.protocol().as_str() { "SSH" => v.text("ssh.files-over"), p => p.to_string() };
        let encoding = plan::encoding(&v.text("files.encoding"));
        let home = self.prefs(|p| p.on("files.home"));
        let start = v.text("sftp.start-there");
        let started = self.store_plan(&session);
        let old = self.desk.borrow().tab(id).map(|t| t.path.clone()).filter(|p| !p.0.is_empty());
        let work = async move {
            let place = match started? {
                Way::Ftp(mut plan) => {
                    plan.password = secrets.lock().unwrap().given.clone();
                    let ftp = ftp::connect(*plan, &talk, &out, &secrets).await.map_err(|f| f.text())?;
                    // A reconnect does not have to ask again.
                    secrets.lock().unwrap().given = ftp.password();
                    Place::Ftp(ftp)
                }
                Way::Ssh(plan) => {
                    let base = Arc::new(ssh::connect(&plan, &talk, &out, &secrets).await.map_err(|f| f.text())?);
                    out.tell(News::Details(base.details.clone()));
                    talk("Opening the file service...");
                    let opened = Place::over(base.clone(), &over, program.as_deref(), &*talk).await;
                    if opened.is_err() { base.leave().await }
                    opened?
                }
            };
            if let Some(n) = place.names() { n.set(encoding) }
            // The folder of a link, or the one from before a lost connection.
            let wanted = old.or((!start.trim().is_empty()).then(|| Raw::from(start.trim())));
            let path = match wanted {
                Some(p) => match folder_at(&place, &p).await {
                    Some(p) => p,
                    None => {
                        let text = format!("{p} is not there. This is the home folder.");
                        talk(&text);
                        later(move |a| a.say(Owner::Files, &text));
                        place.home().await?
                    }
                },
                None if home => place.home().await?,
                None => "/".into(),
            };
            Ok::<_, String>((place, path))
        };
        self.wait_for(work, move |a, done| {
            let gone = a.desk.borrow().tab(id).is_none_or(|t| t.turn != turn);
            if gone {
                // The tab was closed meanwhile.
                if let Ok((place, _)) = done { a.let_go(place) }
                return;
            }
            match done {
                Ok((place, path)) => {
                    if let Some(t) = a.desk.borrow_mut().tab_mut(id) {
                        (t.state, t.place, t.note) = (1, Some(place), String::new());
                    }
                    a.log_line(id, "Connected.");
                    if let Some(s) = a.desk.borrow().tab(id).and_then(|t| t.session.clone()) { a.note_connection(&s, Status::Open) }
                    a.look_into(id, Some(path), false);
                    a.pump();
                    let then = a.desk.borrow_mut().tab_mut(id).and_then(|t| Some((t.then.take()?, t.place.clone()?)));
                    if let Some((then, place)) = then { then(a, place) }
                }
                Err(e) => {
                    if let Some(t) = a.desk.borrow_mut().tab_mut(id) {
                        (t.state, t.busy, t.note) = (2, false, e.clone());
                        t.all.clear();
                        t.shown.clear();
                        t.show_rows();
                    }
                    a.log_line(id, &e);
                }
            }
            a.redraw_sides();
        });
    }

    /// Lets a connection end once nothing uses it any more.
    fn let_go(&self, place: Place) {
        if let Some(base) = place.base().cloned() {
            self.runtime.spawn(async move {
                drop(place);
                base.leave().await;
            });
        }
    }

    fn store_plan(&self, session: &Session) -> Result<Way, String> {
        let store = self.store.borrow();
        match session.protocol().as_str() {
            "FTP" => plan::ftp(&store, session).map(|p| Way::Ftp(Box::new(p))),
            "SSH" | "SFTP" | "SCP" => plan::server(&store, session).map(|p| Way::Ssh(Box::new(p))),
            p => Err(format!("{p} cannot move files. SFTP and FTP can.")),
        }
    }

    fn file_news(self: &Rc<Self>, id: i32, news: News) {
        match news {
            News::Ask(ask) => if self.desk.borrow().tab(id).is_some() { self.ask(Owner::Files, id, ask) },
            News::Details(d) => if let Some(t) = self.desk.borrow_mut().tab_mut(id) { t.details = d },
            News::Notice(text) => { self.log_line(id, &text); self.say(Owner::Files, &text) }
            News::SaveFailed(text) => self.tell(Owner::Files, 1, "Could not remember the passphrase.", &text),
            News::User(name) => {
                let session = self.desk.borrow().tab(id).and_then(|t| t.session.as_ref().map(|s| s.id));
                if let Some(s) = session { self.keep_user(s, &name) }
            }
            _ => {}
        }
    }

    /// Ends the connection of a tab but leaves the tab.
    fn cut_off(self: &Rc<Self>, id: i32) {
        self.forget_questions(id);
        let place = {
            let mut desk = self.desk.borrow_mut();
            let Some(t) = desk.tab_mut(id) else { return };
            if t.is_local() || t.state >= 2 { return }
            t.turn += 1;
            (t.state, t.busy) = (3, false);
            t.note = "Disconnected.".into();
            t.all.clear();
            t.shown.clear();
            t.show_rows();
            t.place.take()
        };
        if let Some(p) = place { self.stop_jobs_of(&p); self.let_go(p) }
        self.log_line(id, "Disconnected.");
        self.redraw_sides();
    }

    fn close_file_tabs(self: &Rc<Self>, ids: &[i32]) {
        for id in ids {
            self.cut_off(*id);
            let mut desk = self.desk.borrow_mut();
            let Some((s, t)) = desk.place_of(*id) else { continue };
            let side = &mut desk.sides[s];
            side.tabs.remove(t);
            if side.current > t || side.current >= side.tabs.len() { side.current = side.current.saturating_sub(1) }
            if side.tabs.is_empty() {
                let gone = desk.sides.remove(s).id;
                if desk.focus == gone { desk.focus = desk.sides.get(s.saturating_sub(1)).map_or(0, |s| s.id) }
            }
        }
        if self.desk.borrow().sides.is_empty() { self.start_files() }
        self.redraw_sides();
        self.grab_files();
    }

    fn ask_close_files(self: &Rc<Self>, ids: Vec<i32>) {
        let busy = {
            let desk = self.desk.borrow();
            let places: Vec<Place> = ids.iter().filter_map(|id| desk.tab(*id)).filter(|t| !t.is_local()).filter_map(|t| t.place.clone()).collect();
            desk.queue.uses(&places)
        };
        if busy == 0 { return self.close_file_tabs(&ids) }
        let note = if busy == 1 { "One transfer still uses this connection. It will be stopped.".to_string() } else { format!("{busy} transfers still use this connection. They will be stopped.") };
        self.confirm(Owner::Files, "Close with transfers running?", &note, &["Close"], move |a, _| a.close_file_tabs(&ids));
    }

    pub fn close_files(self: &Rc<Self>) {
        self.stop_all_jobs();
        let ids: Vec<i32> = self.desk.borrow().tabs().map(|t| t.id).collect();
        ids.iter().for_each(|id| self.cut_off(*id));
        self.clean_edits();
        let log = self.desk.borrow().log.clone();
        let (rows, jobs) = { let d = self.desk.borrow(); (d.side_rows.clone(), d.queue.rows.clone()) };
        rows.set_vec(vec![]);
        jobs.set_vec(vec![]);
        let mut desk = Desk { log, side_rows: rows, ..Desk::new() };
        desk.queue.rows = jobs;
        *self.desk.borrow_mut() = desk;
    }

    /// The window was asked to close. False when the user has to answer first.
    pub fn leave_files(self: &Rc<Self>) -> bool {
        let (open, busy) = { let d = self.desk.borrow(); (d.tabs().filter(|t| !t.is_local() && t.state == 1).count(), d.queue.active()) };
        if busy > 0 || open > 0 && self.prefs(|p| p.on("files.ask-before-leaving")) {
            let note = match (busy, open) {
                (0, 1) => "One connection is still open. It will be closed.".to_string(),
                (0, n) => format!("{n} connections are still open. They will be closed."),
                (1, _) => "One transfer is not finished. It will be stopped.".into(),
                (n, _) => format!("{n} transfers are not finished. They will be stopped."),
            };
            self.confirm(Owner::Files, "Leave Zftp?", &note, &["Leave"], |a, _| a.window_gone(Owner::Files));
            return false;
        }
        self.window_gone(Owner::Files);
        true
    }

    // --- folders

    /// Shows a folder in a tab, or the same one again.
    pub fn look_into(self: &Rc<Self>, id: i32, path: Option<Raw>, moves: bool) {
        let (place, now, turn) = {
            let mut desk = self.desk.borrow_mut();
            let Some(t) = desk.tab_mut(id) else { return };
            let Some(place) = t.place.clone() else { return };
            t.turn += 1;
            (t.busy, t.stale, t.loaded) = (true, false, Instant::now());
            (place, t.path.clone(), t.turn)
        };
        let hidden = self.prefs(|p| p.on("files.show-hidden-files"));
        let work = async move {
            let path = match path { Some(p) => place.real(&p).await.map_err(|e| format!("{p}: {e}"))?, None => now };
            let all = place.list(&path).await.map_err(|e| format!("{path}: {e}"))?;
            Ok::<_, String>((path, all))
        };
        self.wait_for(work, move |a, done| {
            let mut problem = None;
            {
                let mut desk = a.desk.borrow_mut();
                let Some(t) = desk.tab_mut(id).filter(|t| t.turn == turn) else { return };
                t.busy = false;
                match done {
                    Ok((path, all)) => {
                        t.note.clear();
                        t.tree.learn(&path, &all, hidden);
                        t.tree.reach(&path);
                        if path != t.path {
                            let from = t.path.clone();
                            if moves && !from.0.is_empty() { t.back.push(from.clone()); t.forward.clear(); }
                            t.path = path;
                            let text = t.shown_path(&t.path);
                            store::latest(&mut t.visited, &text, 20);
                            t.picked.clear();
                            if t.filter.is_some() { t.filter = Some(String::new()) }
                            t.all = all;
                            a.arrange_tab(t);
                            // Going up leaves the cursor on the folder one came from.
                            let at = if from.parent() == t.path { t.shown.iter().position(|e| e.name == from.name()) } else { None };
                            if at.is_some() { t.picked.insert(from.name()); }
                            (t.cursor, t.anchor) = (at.unwrap_or(0) as i32, at.unwrap_or(0) as i32);
                            t.show_rows();
                        } else {
                            t.all = all;
                            a.arrange_tab(t);
                        }
                    }
                    Err(e) => { if t.all.is_empty() { t.note = e.clone() } problem = Some(e) }
                }
            }
            if let Some(e) = problem {
                a.log_line(id, &e);
                a.say(Owner::Files, &e);
            }
            a.redraw_sides();
            a.grow(id);
        });
        self.redraw_sides();
    }

    fn arrange_tab(&self, t: &mut FileTab) {
        let (order, hidden) = self.prefs(|p| (p.on("files.natural-order"), p.on("files.show-hidden-files")));
        let hide = t.session.as_ref().map(|s| s.values.session().text("files.hide")).unwrap_or_default();
        let hide: Vec<String> = hide.lines().map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect();
        t.arrange(order, hidden, &hide);
    }

    fn arrange_side(&self, side: i32, change: impl FnOnce(&mut FileTab)) {
        if let Some(t) = self.desk.borrow_mut().front_mut(side) { change(t); self.arrange_tab(t) }
        self.redraw_sides();
    }

    fn go(self: &Rc<Self>, side: i32, path: Raw) {
        let Some((id, path)) = self.desk.borrow().front(side).map(|t| {
            let text = path.to_string();
            let path = if t.is_local() { Raw::from_path(&store::expand(&text)) } else { path };
            // What is not a whole path starts in this folder.
            (t.id, if path.0.starts_with(b"/") || path.0.starts_with(b"~") { path } else { t.path.join(&path) })
        }) else { return };
        self.look_into(id, Some(path), true);
    }

    /// Goes one folder down or up, together with the other side if both move as one.
    fn step_into(self: &Rc<Self>, side: i32, name: &Raw) {
        let (synced, other) = { let d = self.desk.borrow(); (d.synced, d.other(side)) };
        for (n, side) in [Some(side), other.filter(|_| synced)].into_iter().flatten().enumerate() {
            let target = {
                let desk = self.desk.borrow();
                let Some(t) = desk.front(side) else { continue };
                if name.0 == b".." { Some((t.id, t.path.parent())) }
                else if n == 0 || t.shown.iter().any(|e| e.name == *name && e.kind.is_folder()) { Some((t.id, t.path.join(name))) }
                else { None }
            };
            match target {
                Some((id, path)) => self.look_into(id, Some(path), true),
                None => self.say(Owner::Files, &format!("The other side has no folder {name}.")),
            }
        }
    }

    fn enter(self: &Rc<Self>, side: i32, row: i32) {
        let Some((entry, local)) = self.desk.borrow().front(side).and_then(|t| Some((t.shown.get(row.max(0) as usize)?.clone(), t.is_local()))) else { return };
        if entry.kind.is_folder() {
            return self.step_into(side, &entry.name);
        }
        let what = self.prefs(|p| p.text(if local { "files.double-click-here" } else { "files.double-click-there" }));
        match what.as_str() {
            "Open" => self.side_act("run", side, 0),
            "Edit" => self.side_act("edit", side, 0),
            "Properties" => self.side_act("facts", side, 0),
            "Nothing" => {}
            _ => self.side_act("transfer", side, 0),
        }
    }

    fn choose_row(&self, side: i32, row: i32, ctrl: bool, shift: bool) {
        {
            let mut desk = self.desk.borrow_mut();
            desk.focus = side;
            let Some(t) = desk.front_mut(side) else { return };
            match t.shown.get(row.max(0) as usize).map(|e| e.name.clone()) {
                Some(name) if row >= 0 => {
                    if shift {
                        let (from, to) = (t.anchor.min(row).max(0) as usize, t.anchor.max(row) as usize);
                        if !ctrl { t.picked.clear() }
                        let names: Vec<Raw> = t.shown[from..=to.min(t.shown.len() - 1)].iter().map(|e| e.name.clone()).collect();
                        t.picked.extend(names);
                    } else {
                        if !ctrl { t.picked.clear() }
                        if !(ctrl && t.picked.remove(&name)) { t.picked.insert(name); }
                        t.anchor = row;
                    }
                    t.cursor = row;
                }
                _ => if !ctrl && !shift { t.picked.clear() },
            }
            t.show_rows();
        }
        self.redraw_sides();
    }

    /// Keys in a list of files. Returns false for keys that mean something else.
    fn file_key(self: &Rc<Self>, side: i32, text: &str, m: &slint::language::KeyboardModifiers) -> bool {
        if self.files.global::<Fui>().get_blocked() {
            return true;
        }
        let Some((cursor, count, filtering)) = self.desk.borrow().front(side).map(|t| (t.cursor, t.shown.len() as i32, t.filter.is_some())) else { return false };
        let step = match text {
            "\u{F700}" | "\u{F702}" => Some(cursor - 1),
            "\u{F701}" | "\u{F703}" => Some(cursor + 1),
            "\u{F72C}" => Some(cursor - 15),
            "\u{F72D}" => Some(cursor + 15),
            "\u{F729}" => Some(0),
            "\u{F72B}" => Some(count - 1),
            _ => None,
        };
        if m.alt {
            match text { "\u{F702}" => self.side_act("back", side, 0), "\u{F703}" => self.side_act("forward", side, 0), "\u{F700}" => self.side_act("up", side, 0), "\n" => self.side_act("facts", side, 0), _ => return false }
            return true;
        }
        if let Some(to) = step {
            if count > 0 { self.choose_row(side, to.clamp(0, count - 1), false, m.shift) }
            return true;
        }
        match text.to_lowercase().as_str() {
            "\n" => self.enter(side, cursor),
            "\u{8}" => self.side_act("up", side, 0),
            "\u{7f}" => self.side_act("delete", side, 0),
            "\u{F705}" => self.side_act("rename", side, 0),
            "\u{F706}" => self.side_act("find", side, 0),
            "\u{F708}" => self.side_act("reload", side, 0),
            "\u{1b}" if filtering => self.side_act("filter", side, 0),
            "\t" => {
                let next = { let d = self.desk.borrow(); let at = d.side_at(side); d.sides[(at + 1) % d.sides.len()].id };
                self.side_act("focus", next, 0);
                self.grab_files();
            }
            " " => self.choose_row(side, cursor, true, false),
            "a" if m.control => self.side_act("select-all", side, 0),
            "c" if m.control => self.side_act("copy", side, 0),
            "v" if m.control => self.side_act("paste", side, 0),
            "f" if m.control => self.side_act("filter", side, 0),
            "r" if m.control => self.side_act("reload", side, 0),
            // A letter goes to the next name that begins with it.
            letter if !m.control && !m.meta && letter.chars().count() == 1 && !letter.chars().any(|c| c.is_control() || ('\u{F700}'..='\u{F8FF}').contains(&c)) => {
                let at = {
                    let desk = self.desk.borrow();
                    let t = desk.front(side).unwrap();
                    (1..=count).map(|n| (cursor + n).rem_euclid(count)).find(|i| t.shown[*i as usize].name.to_string().to_lowercase().starts_with(letter))
                };
                if let Some(at) = at { self.choose_row(side, at, false, false) }
            }
            _ => return false,
        }
        true
    }

    // --- commands

    /// What a tab in front needs for most commands: number, place, folder and chosen files.
    pub fn handles(&self, side: i32) -> Option<(i32, Place, Raw, Vec<Entry>)> {
        let desk = self.desk.borrow();
        let t = desk.front(side)?;
        Some((t.id, t.place.clone()?, t.path.clone(), t.chosen()))
    }

    /// Does something with files in the background, then shows the folder again.
    pub fn change_files(self: &Rc<Self>, tab: i32, story: &str, work: impl Future<Output = Result<(), String>> + Send + 'static) {
        self.log_line(tab, story);
        self.wait_for(work, move |a, done| {
            if let Err(e) = done {
                a.log_line(tab, &e);
                a.tell(Owner::Files, 1, "This did not work.", &e);
            }
            a.look_into(tab, None, false);
        });
    }

    /// Everything a side can do. `side` is its number.
    pub fn side_act(self: &Rc<Self>, name: &str, side: i32, n: i32) {
        const ME: Owner = Owner::Files;
        if self.is_locked() { return }
        let side = { let d = self.desk.borrow(); match d.sides.get(d.side_at(side)) { Some(s) => s.id, None => return } };
        match name {
            "focus" => { self.desk.borrow_mut().focus = side; return self.redraw_sides() }
            "local" => return self.local_tab(side, None),
            "view" => { if let Some(t) = self.desk.borrow_mut().front_mut(side) { t.view = n } return self.redraw_sides() }
            "sort" => return self.arrange_side(side, |t| { t.down = t.sort == n && !t.down; t.sort = n }),
            "filter" => return self.arrange_side(side, |t| t.filter = if t.filter.is_some() { None } else { Some(String::new()) }),
            "select-all" => {
                if let Some(t) = self.desk.borrow_mut().front_mut(side) { t.picked = t.shown.iter().filter(|e| e.name.0 != b"..").map(|e| e.name.clone()).collect(); t.show_rows() }
                return self.redraw_sides();
            }
            "reconnect" => { let id = self.desk.borrow().front(side).filter(|t| t.state >= 2).map(|t| t.id); if let Some(id) = id { self.connect_tab(id) } return }
            _ => {}
        }
        let Some((tab, place, path, chosen)) = self.handles(side) else { return self.say(ME, "This tab is not connected.") };
        let one = || chosen.first().cloned();
        match name {
            "reload" => self.look_into(tab, None, false),
            "up" => self.step_into(side, &"..".into()),
            "back" | "forward" => {
                let target = {
                    let mut desk = self.desk.borrow_mut();
                    let t = desk.tab_mut(tab).unwrap();
                    let now = t.path.clone();
                    let (from, to) = if name == "back" { (&mut t.back, &mut t.forward) } else { (&mut t.forward, &mut t.back) };
                    from.pop().inspect(|_| to.push(now))
                };
                if let Some(p) = target { self.look_into(tab, Some(p), false) }
            }
            "mark" | "unmark" => {
                let shelf = self.desk.borrow().tab(tab).unwrap().shelf();
                self.remember(|m| {
                    let marks = m.marks.entry(shelf).or_default();
                    marks.retain(|p| *p != path.to_string());
                    if name == "mark" { marks.push(path.to_string()) }
                });
                self.redraw_sides();
                self.say(ME, if name == "mark" { "This folder is bookmarked." } else { "The bookmark is gone." });
            }
            "copy-path" => {
                let text = if chosen.is_empty() { path.to_string() } else { chosen.iter().map(|e| path.join(&e.name).to_string()).collect::<Vec<_>>().join("\n") };
                self.clip.borrow_mut().set(text, false);
            }
            "copy" => {
                if chosen.is_empty() { return self.say(ME, "Select some files first.") }
                self.say(ME, &format!("{} copied. Paste {} in any folder.", count(chosen.len()), if chosen.len() == 1 { "it" } else { "them" }));
                self.desk.borrow_mut().copied = Some(Copied { place, files: chosen.into_iter().map(|e| (path.join(&e.name), e)).collect() });
            }
            "paste" => {
                let Some(copied) = self.desk.borrow().copied.clone() else { return self.say(ME, "Nothing was copied yet.") };
                let batch = self.new_batch();
                for (from, e) in copied.files {
                    // A copy beside the original gets a new name.
                    let how = (same(&copied.place, &place) && from.parent() == path).then_some(Exists::Rename);
                    let up = copied.place.is_local() || !place.is_local();
                    let job = self.add_job(copied.place.clone(), from, place.clone(), path.join(&e.name), &e, up, how);
                    self.job(job, |j| j.batch = batch);
                }
                self.pump();
            }
            "transfer" | "queue" => {
                let Some(other) = self.desk.borrow().other(side) else { return self.say(ME, "Open a server first, so there is a place to send this to.") };
                self.send_files(side, other, &chosen, name == "queue");
            }
            "download" => {
                let folder = self.desk.borrow().tab(tab).and_then(|t| t.session.as_ref().map(|s| s.values.session().text("terminal-file-transfer.folder"))).unwrap_or_default();
                let to = Raw::from_path(&store::expand(&folder));
                let batch = self.new_batch();
                for e in &chosen {
                    let job = self.add_job(place.clone(), path.join(&e.name), Place::Local, to.join(&e.name), e, false, None);
                    self.job(job, |j| j.batch = batch);
                }
                self.pump();
            }
            "run" | "edit" => match one() {
                Some(e) if e.kind.is_folder() => self.step_into(side, &e.name),
                Some(e) => self.open_file(tab, place, path.join(&e.name), &e, name == "edit"),
                None => {}
            },
            "new-folder" | "new-file" => {
                let folder = name == "new-folder";
                let (title, start) = if folder { ("New Folder", "New Folder") } else { ("New File", "new.txt") };
                self.prompt(ME, title, "Name:", start, "", move |a, text| {
                    let new = Raw::from(text);
                    if !new.is_name() { return Err("This name cannot be used.".into()) }
                    let (place, target) = (place.clone(), path.join(&new));
                    a.change_files(tab, &format!("Creating {target}"), async move { if folder { place.make_folder(&target).await } else { place.make_file(&target).await } });
                    Ok(())
                });
            }
            "rename" => if let Some(e) = one() {
                self.prompt(ME, "Rename", "Name:", &e.name.to_string(), "", move |a, text| {
                    let new = Raw::from(text);
                    if !new.is_name() { return Err("This name cannot be used.".into()) }
                    if new == e.name { return Ok(()) }
                    let (place, from, to) = (place.clone(), path.join(&e.name), path.join(&new));
                    a.change_files(tab, &format!("Renaming {from} to {new}"), async move { place.rename(&from, &to).await });
                    Ok(())
                });
            },
            "delete" => {
                if chosen.is_empty() { return }
                let heading = match &chosen[..] { [e] => format!("Delete {}?", e.name), all => format!("Delete {}?", count(all.len())) };
                let go = move |a: &Rc<App>| {
                    let (place, path, chosen) = (place.clone(), path.clone(), chosen.clone());
                    let tell = move |p: &Raw| { let text = format!("Deleting {p}"); later(move |a| a.log_line(tab, &text)) };
                    a.change_files(tab, &format!("Deleting {} in {path}", count(chosen.len())), async move {
                        for e in &chosen { place.remove(&path.join(&e.name), e.kind, &tell).await.map_err(|t| format!("{}: {t}", e.name))? }
                        Ok(())
                    });
                };
                if self.prefs(|p| p.on("files.ask-before-deleting")) { self.confirm(ME, &heading, "Folders go with everything in them. This cannot be undone.", &["Delete"], move |a, _| go(a)) } else { go(self) }
            }
            "access" => if !chosen.is_empty() { self.access_window(tab, place, path, chosen) },
            "facts" => {
                let e = match one() { Some(e) => e, None => Entry { name: if path.0 == b"/" { "/".into() } else { path.name() }, kind: Kind::Folder, size: 0, modified: 0, mode: None, owner: String::new() } };
                let folder = if chosen.is_empty() { path.parent() } else { path };
                let mut facts = vec![("Type", type_of(&e)), ("Location", folder.to_string())];
                if !e.kind.is_folder() { facts.push(("Size", format!("{} ({} bytes)", remote::size(e.size), e.size))) }
                if e.modified > 0 { facts.push(("Modified", clock::short(e.modified))) }
                if let Some(m) = e.mode { facts.push(("Permission", format!("{} ({m:o})", remote::letters(e.kind, m)))) }
                if !e.owner.is_empty() { facts.push(("Owner", e.owner.clone())) }
                self.facts(ME, &e.name.to_string(), kind_number(e.kind), &facts);
            }
            "find" => self.find_window(side, tab, place, path),
            _ => {}
        }
    }

    /// Sends files from one side to the folder of another.
    pub fn send_files(self: &Rc<Self>, from: i32, to: i32, files: &[Entry], held: bool) {
        let (Some((_, place, path, _)), Some((_, target, folder, _))) = (self.handles(from), self.handles(to)) else { return self.say(Owner::Files, "Both sides have to be connected.") };
        if files.is_empty() { return self.say(Owner::Files, "Select some files first.") }
        self.send_to(&place, &path, &target, &folder, !target.is_local(), files, held);
    }

    #[allow(clippy::too_many_arguments)]
    fn send_to(self: &Rc<Self>, place: &Place, path: &Raw, target: &Place, folder: &Raw, up: bool, files: &[Entry], held: bool) {
        if same(place, target) && path == folder { return self.say(Owner::Files, "Both sides show the same folder.") }
        let batch = self.new_batch();
        for e in files {
            let job = self.add_job(place.clone(), path.join(&e.name), target.clone(), folder.join(&e.name), e, up, None);
            self.job(job, |j| (j.batch, j.held) = (batch, held));
        }
        self.pump();
    }

    fn file_tab_act(self: &Rc<Self>, name: &str, id: i32) {
        let Some((s, t, side)) = self.desk.borrow().place_of(id).map(|(s, t)| (s, t, self.desk.borrow().sides[s].id)) else { return };
        match name {
            "local" => self.local_tab(side, None),
            "close" => self.ask_close_files(vec![id]),
            "close-all" => { let ids = self.desk.borrow().tabs().map(|t| t.id).collect(); self.ask_close_files(ids) }
            "reconnect" => { self.cut_off(id); self.connect_tab(id) }
            // A double click opens it once more, or again when it was lost.
            "double" => {
                let (remote, open) = { let d = self.desk.borrow(); let t = d.tab(id).unwrap(); (t.session.is_some(), t.state == 1) };
                if remote { self.file_tab_act(if open { "duplicate" } else { "reconnect" }, id) }
            }
            "duplicate" => {
                let (session, secrets, path) = { let d = self.desk.borrow(); let t = d.tab(id).unwrap(); (t.session.clone(), t.secrets.clone(), t.path.clone()) };
                if session.is_none() { return self.local_tab(side, Some(path)) }
                let mut tab = self.new_file_tab(session, Some(secrets));
                tab.path = path;
                let new = tab.id;
                { let mut d = self.desk.borrow_mut(); let s = &mut d.sides[s]; s.tabs.push(tab); s.current = s.tabs.len() - 1; d.focus = side; }
                self.connect_tab(new);
            }
            "rename" => {
                let title = { let d = self.desk.borrow(); let t = d.tab(id).unwrap(); t.name.clone().or(t.session.as_ref().map(|s| s.name.clone())).unwrap_or("Local".into()) };
                self.prompt(Owner::Files, "Rename Tab", "Name:", &title, "Leave it empty to use the name of the session.", move |a, text| {
                    if let Some(t) = a.desk.borrow_mut().tab_mut(id) { t.name = Some(text.to_string()).filter(|n| !n.is_empty()) }
                    a.redraw_sides();
                    Ok(())
                });
            }
            _ => {
                {
                    let mut desk = self.desk.borrow_mut();
                    let count = desk.sides.len();
                    let alone = desk.sides[s].tabs.len() == 1;
                    let target = match name {
                        "next-group" if s + 1 < count => Some(s + 1),
                        "previous-group" if s > 0 => Some(s - 1),
                        "group" if !alone => None,
                        _ => {
                            if let Some(to) = name.strip_prefix("move-").and_then(|n| n.parse::<usize>().ok()) {
                                let side = &mut desk.sides[s];
                                let tab = side.tabs.remove(t);
                                let to = to.min(side.tabs.len());
                                side.tabs.insert(to, tab);
                                side.current = to;
                            }
                            drop(desk);
                            return self.redraw_sides();
                        }
                    };
                    let side = &mut desk.sides[s];
                    let tab = side.tabs.remove(t);
                    if side.current > t || side.current >= side.tabs.len() { side.current = side.current.saturating_sub(1) }
                    match target {
                        Some(to) => {
                            let other = &mut desk.sides[to];
                            other.tabs.push(tab);
                            other.current = other.tabs.len() - 1;
                            desk.focus = other.id;
                        }
                        None => {
                            let new = self.new_side(vec![tab]);
                            desk.focus = new.id;
                            desk.sides.insert(s + 1, new);
                        }
                    }
                    desk.sides.retain(|s| !s.tabs.is_empty());
                }
                self.redraw_sides();
                self.focus_side(self.desk.borrow().focus);
            }
        }
    }

    /// Everything the menus and buttons of the window can do.
    fn files_act(self: &Rc<Self>, name: &str, n: i32) {
        const ME: Owner = Owner::Files;
        if self.is_locked() { return }
        let focus = self.desk.borrow().focus;
        let front = self.desk.borrow().front(focus).map(|t| (t.id, t.session.clone(), t.secrets.clone()));
        let Some((tab, session, secrets)) = front else { return };
        match name {
            "new" => self.edit_session(ME, None, String::new()),
            "open" => self.sessions_window(ME),
            "close" => self.file_tab_act("close", tab),
            "close-all" => self.file_tab_act("close-all", tab),
            "group" => {
                let alone = self.desk.borrow().sides[self.desk.borrow().side_at(focus)].tabs.len() == 1;
                if !alone { return self.file_tab_act("group", tab) }
                let new = self.new_file_tab(None, None);
                let id = new.id;
                let side = self.new_side(vec![new]);
                { let mut d = self.desk.borrow_mut(); let at = d.side_at(focus); d.focus = side.id; d.sides.insert(at + 1, side); }
                self.look_into(id, Some(self.start_folder()), false);
                self.focus_side(self.desk.borrow().focus);
            }
            "local" => self.local_tab(focus, None),
            "disconnect" => self.cut_off(tab),
            "reconnect" => self.side_act("reconnect", focus, 0),
            "reconnect-all" => {
                let ids: Vec<i32> = self.desk.borrow().tabs().filter(|t| t.state >= 2).map(|t| t.id).collect();
                ids.into_iter().for_each(|id| self.connect_tab(id));
            }
            "save-session" => if let Some(old) = session {
                self.prompt(ME, "Save As", "Name:", &old.name.clone(), "Saves the session of this tab under a new name.", move |a, name| {
                    let id = a.store.borrow_mut().save(Session { id: -1, uid: store::new_uid(), name: name.into(), ..old.clone() })?;
                    let saved = a.store.borrow().session(id).cloned();
                    if let Some(t) = a.desk.borrow_mut().tab_mut(tab) { t.session = saved }
                    a.refresh_sessions();
                    a.redraw_sides();
                    Ok(())
                });
            },
            "import" => self.import_sessions(ME),
            "export" => self.export_sessions(ME),
            "properties" => match session {
                Some(s) if n == 0 && s.id > 0 => self.edit_session(ME, Some(s.id), String::new()),
                Some(s) if n == 0 => self.session_window(ME, s, move |a, new, _| {
                    if let Some(t) = a.desk.borrow_mut().tab_mut(tab) { t.session = Some(new) }
                    a.redraw_sides();
                    Ok(())
                }),
                _ => self.edit_default(ME),
            },
            "to-left" | "to-right" => {
                let sides: Vec<i32> = self.desk.borrow().sides.iter().map(|s| s.id).collect();
                let at = sides.iter().position(|s| *s == focus).unwrap_or(0) as i32;
                let step = if name == "to-left" { -1 } else { 1 };
                // With two sides the direction says it all, whichever side has the keyboard.
                let from = if sides.len() == 2 { (step < 0) as i32 } else { at };
                let to = usize::try_from(from + step).ok().and_then(|i| sides.get(i));
                match to {
                    Some(to) => { let from = sides[from as usize]; let files = self.handles(from).map(|h| h.3).unwrap_or_default(); self.send_files(from, *to, &files, false) }
                    None => self.say(ME, "There is no tab group on that side."),
                }
            }
            "terminal" => match session {
                Some(mut s) if matches!(s.protocol().as_str(), "SSH" | "SFTP" | "SCP") => {
                    s.values.set("connection.protocol", "SSH");
                    self.show_window(Owner::Shell);
                    self.open_terminal(s, secrets);
                }
                _ => { self.show_window(Owner::Shell); self.open_session(sessions::local_shell()) }
            },
            "sync" => self.sync_window(),
            "synced" => { let on = { let mut d = self.desk.borrow_mut(); d.synced = !d.synced; d.synced }; self.redraw_sides(); self.say(ME, if on { "Both sides now move together." } else { "Each side moves by itself." }) }
            "mode" => {
                let id = self.desk.borrow().server().map(|t| t.id);
                match id { Some(id) => if let Some(t) = self.desk.borrow_mut().tab_mut(id) { t.mode = n }, None => self.say(ME, "Open a server first. Each one has its own transfer type.") }
            }
            "agent" => self.agent_window(ME),
            "profiles" => self.profiles(ME, None),
            "master" => self.master_window(ME),
            "schedule" => self.schedules(ME),
            "encoding" => self.encode_files(options::ENCODINGS.get(n.max(0) as usize).copied().unwrap_or("UTF-8")),
            "passive" => {
                let ftp = self.desk.borrow().server().and_then(|t| match &t.place { Some(Place::Ftp(f)) => Some(f.clone()), _ => None });
                if let Some(f) = ftp { f.passive.store(n == 1, Relaxed); self.say(ME, if n == 1 { "The server waits for the connections of transfers." } else { "This computer waits for the connections of transfers." }) }
            }
            "ftp-command" => self.ftp_command(),
            "tree" => {
                let fui = self.files.global::<Fui>();
                fui.set_pane_tree(!fui.get_pane_tree());
                self.save_view();
                self.redraw_sides();
                self.grow(tab);
            }
            "theme" => self.choose_theme(ME, n),
            "cloud" => self.cloud_sync(ME),
            "options" => self.preferences(ME),
            "about" => self.about(ME),
            "update" => self.check_updates(ME),
            "host-keys" => self.host_keys(ME),
            "user-keys" => self.user_keys(ME, None),
            "new-key" => self.new_key(ME, |a, name| a.tell(ME, 2, &format!("The key {name} is ready."), "Copy its public key to your servers, with Tools, User Key Manager.")),
            "folder" => { let dir = self.store.borrow().sessions_dir(); self.open_with_desktop(ME, &dir.to_string_lossy()) }
            "add-link" => self.add_link(ME),
            "raise" => self.raise(ME),
            "exit" => { self.leave_files(); }
            _ => {}
        }
        self.redraw_sides();
    }

    /// Reads and writes the names on the server anew, in another encoding.
    fn encode_files(self: &Rc<Self>, name: &str) {
        let id = {
            let mut desk = self.desk.borrow_mut();
            let Some(id) = desk.server().map(|t| t.id) else { return };
            let Some(t) = desk.tab_mut(id) else { return };
            if let Some(s) = &mut t.session { s.values.set("files.encoding", name) }
            if let Some(names) = t.place.as_ref().and_then(Place::names) { t.path = names.change(plan::encoding(name), &t.path) }
            // All of these were read in the old one.
            t.back.clear();
            t.forward.clear();
            t.visited.clear();
            t.tree = Default::default();
            id
        };
        self.look_into(id, None, false);
    }

    /// Asks for a command and shows what the FTP server says to it.
    fn ftp_command(self: &Rc<Self>) {
        const ME: Owner = Owner::Files;
        let Some((id, ftp)) = self.desk.borrow().server().and_then(|t| match &t.place { Some(Place::Ftp(f)) => Some((t.id, f.clone())), _ => None }) else {
            return self.say(ME, "Commands are for FTP sessions, and there is none in front.");
        };
        self.prompt(ME, "FTP Command", "Command:", "", "Such as SITE HELP, STAT or MDTM file.txt. It is sent as it is, and runs in the folder that is shown.", move |a, text| {
            if text.trim().is_empty() { return Err("Type a command.".into()) }
            let (ftp, text) = (ftp.clone(), text.trim().to_string());
            let folder = a.desk.borrow().tab(id).map(|t| t.path.clone()).unwrap_or_default();
            // A password does not belong in the log.
            let shown = if text.to_uppercase().starts_with("PASS ") { "PASS ****".to_string() } else { text.clone() };
            a.wait_for(async move { ftp.command(&text, &folder).await }, move |a, done| {
                let reply = done.unwrap_or_else(|e| e);
                a.log_line(id, &format!("{shown}: {}", reply.lines().next().unwrap_or_default()));
                a.tell(ME, 2, &shown, &reply);
                if let Some(t) = a.desk.borrow_mut().tab_mut(id) { t.stale = true }
            });
            Ok(())
        });
    }

    /// The address row: an address, and a name and password for it.
    pub fn connect_files(self: &Rc<Self>, text: &str, user: &str, password: &str) {
        let text = text.trim();
        // Without a protocol, files are meant here.
        let saved = { let s = self.store.borrow(); s.by_place(text).is_some() || s.by_name(text).is_some() };
        let address = if text.contains("://") || saved || text.is_empty() { text.to_string() } else { format!("sftp://{text}") };
        let link = config::link(&address);
        let mut session = match self.read_address(&link.place) {
            Ok(Some(s)) => s,
            Ok(None) => return,
            Err(e) => return self.say(Owner::Files, &e),
        };
        if !user.trim().is_empty() { session.values.set("sign-in.user-name", user.trim()) }
        self.remember(|m| store::latest(&mut m.addresses, &link.plain, 20));
        self.refresh_history();
        let password = Some(password.to_string()).filter(|p| !p.is_empty()).or(link.password);
        self.open_files(session, password.map(|p| Arc::new(Mutex::new(ssh::Typed::with_password(&p)))), link.folder.map(Raw));
    }

    /// Runs a few times a second.
    pub fn tick_files(self: &Rc<Self>) {
        if self.desk.borrow().sides.is_empty() && self.desk.borrow().queue.is_empty() {
            return;
        }
        let (mut lost, mut again) = (vec![], vec![]);
        for t in self.desk.borrow().tabs() {
            let broken = t.place.as_ref().and_then(Place::base).is_some_and(|b| b.server.is_closed());
            if t.state == 1 && broken { lost.push(t.id) }
            let every = t.session.as_ref().map(|s| s.values.session()).filter(|v| v.on("files.reload")).map(|v| Duration::from_secs_f64(v.number("files.reload-every").clamp(0.1, 1440.0) * 60.0));
            if !t.busy && t.state == 1 && (t.stale || every.is_some_and(|e| t.loaded.elapsed() > e)) { again.push(t.id) }
        }
        for id in lost {
            if let Some(t) = self.desk.borrow_mut().tab_mut(id) {
                (t.state, t.busy, t.place, t.note) = (2, false, None, "The connection was lost.".into());
                t.turn += 1;
                t.all.clear();
                t.shown.clear();
                t.show_rows();
            }
            self.log_line(id, "The connection was lost.");
            self.redraw_sides();
        }
        again.into_iter().for_each(|id| self.look_into(id, None, false));
        self.tick_jobs();
    }

    pub fn wire_files(self: &Rc<Self>) {
        let data = self.fdata();
        {
            let desk = self.desk.borrow();
            data.set_sides(desk.side_rows.clone().into());
            data.set_jobs(desk.queue.rows.clone().into());
            data.set_log(desk.log.clone().into());
            data.set_folders(desk.folder_rows.clone().into());
            data.set_encodings(texts(options::ENCODINGS));
        }
        on!(data, on_act, |a, name, n| a.files_act(&name, n));
        on!(data, on_folder_act, |a, name, row| a.tree_pane_act(&name, row));
        on!(data, on_side_act, |a, name, side, n| a.side_act(&name, side, n));
        on!(data, on_tab_act, |a, name, id| a.file_tab_act(&name, id));
        on!(data, on_connect, |a, text, user, password| a.connect_files(&text, &user, &password));
        on!(data, on_go, |a, side, path| { a.go(side, path.as_str().into()); a.grab_files() });
        on!(data, on_narrow, |a, side, text| a.arrange_side(side, |t| t.filter = Some(text.to_string())));
        on!(data, on_sort, |a, side, n| a.side_act("sort", side, n));
        on!(data, on_choose, |a, side, row, ctrl, shift| a.choose_row(side, row, ctrl, shift));
        on!(data, on_enter, |a, side, row| a.enter(side, row));
        data.on_key(|side, text, m| app().is_some_and(|a| a.file_key(side, &text, &m)));
        on!(data, on_drop_on, |a, from, to, row| {
            let outside = (from == dropped::OUTSIDE).then(|| a.dropped_files());
            let Some((_, target, folder, _)) = a.handles(to) else { return a.say(Owner::Files, "This tab is not connected.") };
            // Dropped onto a folder, files go into it.
            let into = a.desk.borrow().front(to).filter(|_| row >= 0).and_then(|t| t.shown.get(row as usize).cloned()).filter(|e| e.kind.is_folder() && e.name.0 != b"..");
            if let Some(files) = outside { return a.dropped_on_side(to, into.map(|e| e.name), files) }
            let Some((_, place, path, files)) = a.handles(from) else { return };
            let folder = into.map_or(folder.clone(), |e| folder.join(&e.name));
            a.send_to(&place, &path, &target, &folder, !target.is_local(), &files, false);
        });
        on!(data, on_select_tab, |a, side, i| {
            {
                let mut desk = a.desk.borrow_mut();
                let at = desk.side_at(side);
                let Some(s) = desk.sides.get_mut(at) else { return };
                s.current = (i.max(0) as usize).min(s.tabs.len().saturating_sub(1));
                desk.focus = side;
            }
            a.redraw_sides();
            a.grab_files();
        });
        on!(data, on_job_pick, |a, i, ctrl, shift| a.job_pick(i, ctrl, shift));
        on!(data, on_job_act, |a, name, n| a.job_act(&name, n));
        on!(data, on_view_changed, |a| a.save_view());
        self.files.window().on_close_requested(|| match app() {
            Some(a) if !a.leave_files() => slint::CloseRequestResponse::KeepWindowShown,
            _ => slint::CloseRequestResponse::HideWindow,
        });
    }
}

/// How a server is reached.
enum Way { Ssh(Box<ssh::Plan>), Ftp(Box<ftp::Plan>) }

pub fn count(n: usize) -> String { if n == 1 { "1 item".into() } else { format!("{n} items") } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_count_by_value() {
        let mut names = vec!["file10", "file2", "file1", "file02b", "a"];
        names.sort_by(|a, b| natural(a, b));
        assert_eq!(names, ["a", "file1", "file2", "file02b", "file10"]);
    }
}

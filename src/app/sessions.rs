//! Saved sessions: the tree in both windows, the Sessions window, and the settings of a session.

use super::*;
use crate::tunnel::Rule;

/// A session, or a folder by its path.
#[derive(Clone, PartialEq, Debug)]
pub enum Item { Session(i32), Folder(String) }

/// What was cut or copied.
pub struct Held { item: Item, cut: bool }

/// A Sessions window that is open.
pub struct Browser { sheet: u32, fill: Rc<dyn Fn(&App)> }

/// The number of the top of the tree. Folders come below it.
const TOP: i32 = -1;

pub fn local_shell() -> Session {
    Session { id: 0, ..plan::shell() }
}

fn kind_of(s: &Session) -> i32 {
    match s.protocol().as_str() { "SFTP" | "SCP" | "FTP" => 1, "Local shell" => 2, _ => 0 }
}

fn port_of(protocol: &str) -> &'static str {
    match protocol { "FTP" => "21", "Telnet" => "23", "Rlogin" => "513", "Remote desktop" => "3389", _ => "22" }
}

fn parent(folder: &str) -> &str { folder.rsplit_once('/').map_or("", |(p, _)| p) }
fn last(folder: &str) -> &str { folder.rsplit('/').next().unwrap_or(folder) }
fn joined(folder: &str, name: &str) -> String { if folder.is_empty() { name.into() } else { format!("{folder}/{name}") } }

impl App {
    /// Folders are numbered by where they are in the list, so the numbers change with it.
    fn folder_number(&self, path: &str) -> i32 {
        if path.is_empty() { TOP } else { self.store.borrow().folders.iter().position(|f| f == path).map_or(TOP, |i| -2 - i as i32) }
    }

    fn item(&self, id: i32) -> Option<Item> {
        match id {
            TOP => Some(Item::Folder(String::new())),
            i if i < TOP => self.store.borrow().folders.get((-2 - i) as usize).cloned().map(Item::Folder),
            i => self.store.borrow().session(i).map(|s| Item::Session(s.id)),
        }
    }

    /// The folder something new goes into when this is chosen.
    fn folder_near(&self, id: i32) -> String {
        match self.item(id) {
            Some(Item::Folder(f)) => f,
            Some(Item::Session(s)) => self.store.borrow().session(s).map(|s| s.folder.clone()).unwrap_or_default(),
            None => String::new(),
        }
    }

    fn tree_rows(&self, filter: &str) -> Vec<TreeRow> {
        let filter = filter.trim().to_lowercase();
        let store = self.store.borrow();
        let shell = self.shell.borrow();
        let fits = |s: &Session| filter.is_empty() || s.name.to_lowercase().contains(&filter) || s.address().to_lowercase().contains(&filter);
        let closed = |f: &str| filter.is_empty() && store.memory.closed_folders.iter().any(|c| c == f);
        let mut rows = vec![TreeRow { id: TOP, folder: true, open: !closed("/"), depth: 0, name: "All Sessions".into(), kind: 0, state: 0, last: true, lines: 0 }];
        if closed("/") {
            return rows;
        }
        let session = |s: &Session, depth: i32| TreeRow { id: s.id, folder: false, open: false, depth, name: s.name.as_str().into(), kind: kind_of(s), state: shell.state_of(s.id), last: false, lines: 0 };
        for (i, f) in store.folders.iter().enumerate() {
            let above = f.match_indices('/').any(|(at, _)| closed(&f[..at]));
            let inside = |s: &&Session| s.folder == *f || s.folder.starts_with(&format!("{f}/"));
            if above || (!filter.is_empty() && !store.sessions.iter().filter(inside).any(fits)) {
                continue;
            }
            let depth = 1 + f.matches('/').count() as i32;
            rows.push(TreeRow { id: -2 - i as i32, folder: true, open: !closed(f), depth, name: last(f).into(), kind: 0, state: 0, last: false, lines: 0 });
            if !closed(f) {
                // Deeper folders follow in the list, and they stand above the sessions of this one.
                let own: Vec<TreeRow> = store.sessions.iter().filter(|s| s.folder == *f && fits(s)).map(|s| session(s, depth + 1)).collect();
                let deeper = store.folders.get(i + 1).is_some_and(|n| n.starts_with(&format!("{f}/")));
                if deeper { rows.extend(own.into_iter().map(|mut r| { r.state |= 1 << 8; r })) } else { rows.extend(own) }
            }
        }
        rows.extend(store.sessions.iter().filter(|s| s.folder.is_empty() && fits(s)).map(|s| session(s, 1)));
        let mut rows = sink(rows);
        draw_lines(&mut rows);
        rows
    }

    /// Brings every list of sessions up to date.
    pub fn refresh_sessions(self: &Rc<Self>) {
        let (data, files) = (self.ui.global::<Data>(), self.files.global::<Files>());
        let [one, two] = self.filters.borrow().clone();
        put_in(data.get_tree(), self.tree_rows(&one), |m| data.set_tree(m));
        put_in(files.get_tree(), self.tree_rows(&two), |m| files.set_tree(m));
        let links = {
            let store = self.store.borrow();
            let link = |s: &Session| Link { id: s.id, folder: false, name: s.name.as_str().into(), kind: kind_of(s) };
            let known: Vec<Link> = store.sessions.iter().map(|s| Link { name: s.place().into(), ..link(s) }).collect();
            let recent: Vec<Link> = store.memory.recent.iter().filter_map(|p| store.by_place(p)).map(link).collect();
            let shown: Vec<Link> = store.memory.links.iter().filter_map(|p| store.by_place(p)).map(link).collect();
            (known, recent, shown)
        };
        put_in(data.get_known(), links.0, |m| data.set_known(m));
        put_in(files.get_recent(), links.1.clone(), |m| files.set_recent(m));
        put_in(data.get_recent(), links.1, |m| data.set_recent(m));
        put_in(files.get_links(), links.2.clone(), |m| files.set_links(m));
        put_in(data.get_links(), links.2, |m| data.set_links(m));
        self.show_facts();
        let mut open = self.browsers.borrow_mut();
        open.retain(|b| self.sheets.borrow().iter().any(|s| s.id == b.sheet));
        let fills: Vec<_> = open.iter().map(|b| b.fill.clone()).collect();
        drop(open);
        fills.iter().for_each(|f| f(self));
    }

    /// Whether nothing is open above the main windows, except for Sessions windows.
    pub fn only_sessions(&self) -> bool {
        let browsers = self.browsers.borrow();
        self.sheets.borrow().iter().all(|s| browsers.iter().any(|b| b.sheet == s.id))
    }

    /// The table below the tree.
    fn show_facts(&self) {
        let facts = |id: i32| -> Vec<Pair> {
            let store = self.store.borrow();
            let pairs: Vec<(&str, String)> = match store.session(id) {
                Some(s) => {
                    let v = s.values.session();
                    vec![("Name", s.name.clone()), ("Host", v.text("connection.host")), ("User Name", v.text("sign-in.user-name")), ("Protocol", s.protocol()),
                        ("Port", v.text("connection.port")), ("Description", v.text("connection.description").lines().next().unwrap_or_default().into())]
                }
                None => {
                    let folder = match id { TOP => None, i => store.folders.get((-2 - i).max(0) as usize) };
                    let name = folder.map_or("All Sessions", |f| last(f)).to_string();
                    let inside = folder.map(String::as_str).unwrap_or_default();
                    let count = store.sessions.iter().filter(|s| s.folder == inside).count() + store.folders.iter().filter(|f| parent(f) == inside).count();
                    vec![("Name", name), ("Type", "Folder".into()), ("Sub items", count.to_string()), ("Host", String::new()), ("User Name", String::new()), ("Protocol", String::new()), ("Port", String::new()), ("Description", String::new())]
                }
            };
            pairs.into_iter().map(|(n, v)| Pair { name: n.into(), value: v.into() }).collect()
        };
        let (data, files) = (self.ui.global::<Data>(), self.files.global::<Files>());
        put_in(data.get_props(), facts(data.get_picked()), |m| data.set_props(m));
        put_in(files.get_props(), facts(files.get_picked()), |m| files.set_props(m));
        let row = |rows: ModelRc<TreeRow>, id: i32| rows.iter().position(|r| r.id == id).unwrap_or_default() as i32;
        data.set_picked_row(row(data.get_tree(), data.get_picked()));
        files.set_picked_row(row(files.get_tree(), files.get_picked()));
        data.set_can_paste(self.held.borrow().is_some());
        files.set_can_paste(self.held.borrow().is_some());
    }

    /// Reads what was typed into an address field: an address, or the name of a saved session.
    pub fn read_address(&self, text: &str) -> Result<Option<Session>, String> {
        let text = text.trim();
        let text = text.strip_prefix("ssh ").unwrap_or(text).trim();
        if text.is_empty() {
            return Ok(None);
        }
        if text.starts_with("local:") {
            return Ok(Some(local_shell()));
        }
        let store = self.store.borrow();
        if let Some(s) = store.by_place(text).or_else(|| store.by_name(text)) {
            return Ok(Some(s.clone()));
        }
        let (protocol, rest) = match text.split_once("://") {
            Some((p, rest)) if p.eq_ignore_ascii_case("rdp") => ("Remote desktop".to_string(), rest),
            Some((p, rest)) => (options::PROTOCOLS.iter().find(|n| n.eq_ignore_ascii_case(p)).ok_or(format!("Zshell does not know the protocol {p}."))?.to_string(), rest),
            None => (store.prefs.preferences().text("general.protocol-when-none-is-typed"), text),
        };
        let Some((user, host, port)) = config::address(rest) else {
            return Err("This is not an address. Try user@host or user@host:port.".into());
        };
        let mut quick = plan::quick(user.as_deref(), &host, port.or_else(|| port_of(&protocol).parse().ok()));
        quick.values.set("connection.protocol", protocol.as_str());
        // A saved session for this address brings its settings along.
        let same = |s: &&Session| s.protocol() == protocol && s.address() == quick.address();
        Ok(Some(store.sessions.iter().find(same).cloned().unwrap_or(quick)))
    }

    fn open_id(self: &Rc<Self>, owner: Owner, id: i32) {
        let Some(s) = self.store.borrow().session(id).cloned() else { return };
        self.open_from(owner, s);
    }

    /// Opens a session in the window it was chosen in.
    pub fn open_from(self: &Rc<Self>, owner: Owner, s: Session) {
        if owner == Owner::Files && kind_of(&s) != 2 { self.open_files(s, None, None) } else { self.open_session(s) }
    }

    /// Opens a session, or all sessions of a folder.
    fn open_item(self: &Rc<Self>, owner: Owner, id: i32) {
        let Some(Item::Folder(f)) = self.item(id) else { return self.open_id(owner, id) };
        let ids: Vec<i32> = self.store.borrow().sessions.iter().filter(|s| s.folder == f).map(|s| s.id).collect();
        if ids.len() < 8 {
            return ids.into_iter().for_each(|id| self.open_id(owner, id));
        }
        self.confirm(owner, &format!("Open {} sessions?", ids.len()), "", &["Open"], move |a, _| ids.iter().for_each(|id| a.open_id(owner, *id)));
    }

    /// Commands for a session or folder, from the tree and the Sessions window.
    /// Moves through the tree with the arrow keys.
    fn walk_tree(self: &Rc<Self>, owner: Owner, step: &str, id: i32) {
        let (data, files) = (self.ui.global::<Data>(), self.files.global::<Files>());
        let rows: Vec<TreeRow> = match owner { Owner::Shell => data.get_tree(), Owner::Files => files.get_tree() }.iter().collect();
        let Some(at) = rows.iter().position(|r| r.id == id) else { return };
        let row = &rows[at];
        let fold = || match owner { Owner::Shell => data.invoke_fold(id), Owner::Files => files.invoke_fold(id) };
        let to = match step {
            "up" => at.saturating_sub(1),
            "down" => at + 1,
            "first" => 0,
            "last" => rows.len() - 1,
            "left" if row.folder && row.open => return fold(),
            "left" => rows[..at].iter().rposition(|r| r.depth < row.depth).unwrap_or(0),
            "right" if row.folder && !row.open => return fold(),
            "right" if row.folder => at + 1,
            _ => return,
        };
        let Some(next) = rows.get(to) else { return };
        match owner { Owner::Shell => data.invoke_pick(next.id), Owner::Files => files.invoke_pick(next.id) }
    }

    fn session_act(self: &Rc<Self>, owner: Owner, name: &str, id: i32) {
        if let Some(step) = name.strip_prefix("go-") {
            return self.walk_tree(owner, step, id);
        }
        let item = self.item(id);
        match name {
            "new" => return self.edit_session(owner, None, self.folder_near(id)),
            "new-folder" => {
                let near = self.folder_near(id);
                return self.prompt(owner, "New Folder", "Name:", "New Folder", "", move |a, text| {
                    let path = joined(&near, text);
                    if a.store.borrow().folders.contains(&path) {
                        return Err(format!("There is already a folder called {text}."));
                    }
                    a.store.borrow_mut().add_folder(&path)?;
                    a.remember(|m| m.closed_folders.retain(|f| *f != near));
                    a.refresh_sessions();
                    Ok(())
                });
            }
            "expand" => { self.remember(|m| m.closed_folders.clear()); return self.refresh_sessions() }
            "collapse" => {
                let all = self.store.borrow().folders.clone();
                self.remember(|m| m.closed_folders = all);
                return self.refresh_sessions();
            }
            "folder" => {
                let dir = self.store.borrow().sessions_dir().join(self.folder_near(id));
                return self.open_with_desktop(owner, &dir.to_string_lossy());
            }
            "paste" => {
                let to = self.folder_near(id);
                let held = self.held.borrow_mut().take();
                let Some(Held { item, cut }) = held else { return };
                let done = self.put_item(&item, &to, cut);
                if !cut { *self.held.borrow_mut() = Some(Held { item, cut }) }
                self.refresh_sessions();
                return if let Err(e) = done { self.tell(owner, 1, "This did not work.", &e) };
            }
            _ => {}
        }
        let Some(item) = item else { return };
        match (name, item) {
            ("open", _) => self.open_item(owner, id),
            ("open-other", Item::Session(_)) => self.open_id(if owner == Owner::Shell { Owner::Files } else { Owner::Shell }, id),
            ("open-window", Item::Session(id)) => {
                let Some((place, files)) = self.store.borrow().session(id).map(|s| (s.place(), kind_of(s) == 2)) else { return };
                self.another(owner, files || owner == Owner::Files, Some(place));
            }
            ("edit", Item::Session(_)) => self.edit_session(owner, Some(id), String::new()),
            ("copy-path", item) => {
                let path = match item { Item::Folder(f) => f, Item::Session(id) => self.store.borrow().session(id).map(Session::place).unwrap_or_default() };
                self.clip.borrow_mut().set(path, false);
            }
            ("cut" | "copy", item) if item != Item::Folder(String::new()) => { *self.held.borrow_mut() = Some(Held { item, cut: name == "cut" }); self.refresh_sessions() }
            ("duplicate", Item::Session(id)) => {
                let made = self.store.borrow_mut().duplicate(id);
                if let Err(e) = made { self.tell(owner, 1, "This did not work.", &e) }
                self.refresh_sessions();
            }
            ("copy-as", Item::Session(id)) => {
                let Some(old) = self.store.borrow().session(id).cloned() else { return };
                self.prompt(owner, "Save As", "Name:", &old.name.clone(), "", move |a, text| {
                    a.store.borrow_mut().save(Session { id: -1, uid: store::new_uid(), name: text.into(), ..old.clone() })?;
                    a.refresh_sessions();
                    Ok(())
                });
            }
            ("rename", Item::Session(id)) => {
                let Some(old) = self.store.borrow().session(id).cloned() else { return };
                self.prompt(owner, "Rename", "Name:", &old.name.clone(), "", move |a, text| {
                    a.save_moved(Session { name: text.into(), ..old.clone() })?;
                    a.refresh_sessions();
                    Ok(())
                });
            }
            ("rename", Item::Folder(f)) if !f.is_empty() => {
                let now = last(&f).to_string();
                self.prompt(owner, "Rename", "Name:", &now, "", move |a, text| {
                    let new = joined(parent(&f), text);
                    if new != f { a.move_folder(&f, &new)? }
                    a.refresh_sessions();
                    Ok(())
                });
            }
            ("delete", item) if item != Item::Folder(String::new()) => {
                let (heading, note) = match &item {
                    Item::Session(id) => (format!("Delete {}?", self.store.borrow().session(*id).map(|s| s.name.clone()).unwrap_or_default()), "Its saved password goes too."),
                    Item::Folder(f) => (format!("Delete the folder {}?", last(f)), "Every session in it goes too, with its saved password."),
                };
                self.confirm(owner, &heading, note, &["Delete"], move |a, _| a.delete(owner, &item));
            }
            ("shortcut", Item::Session(id)) => {
                let Some(s) = self.store.borrow().session(id).cloned() else { return };
                self.wait_for(os::shortcut(s.name.clone(), s.place()), move |a, done| match done {
                    Ok(path) => a.say(owner, &format!("Saved {}", store::shorten(&path))),
                    Err(e) => a.say(owner, &e),
                });
            }
            _ => {}
        }
    }

    /// Saves a session under a new name or folder, and lets lists that mention it follow.
    fn save_moved(&self, s: Session) -> Result<i32, String> {
        let old = self.store.borrow().session(s.id).map(Session::place);
        let new = s.place();
        let id = self.store.borrow_mut().save(s)?;
        if let Some(old) = old.filter(|o| *o != new) { self.places_moved(|p| if p == old { new.clone() } else { p.into() }) }
        Ok(id)
    }

    fn move_folder(&self, old: &str, new: &str) -> Result<(), String> {
        self.store.borrow_mut().move_folder(old, new)?;
        self.places_moved(|p| p.strip_prefix(&format!("{old}/")).map_or_else(|| p.to_string(), |rest| format!("{new}/{rest}")));
        Ok(())
    }

    fn places_moved(&self, change: impl Fn(&str) -> String) {
        self.remember(|m| {
            m.recent.iter_mut().chain(&mut m.links).for_each(|p| *p = change(p));
            m.open_tabs.iter_mut().for_each(|t| t.place = change(&t.place));
        });
    }

    fn put_item(&self, item: &Item, to: &str, cut: bool) -> Result<(), String> {
        match item {
            Item::Session(id) => {
                let s = self.store.borrow().session(*id).cloned().ok_or("This session is gone.")?;
                if cut {
                    return self.save_moved(Session { folder: to.into(), ..s }).map(drop);
                }
                let free = |n: &str| self.store.borrow().by_place(&joined(to, n)).is_none();
                let name = if free(&s.name) { s.name.clone() } else { (2..).map(|n| format!("{} {n}", s.name)).find(|n| free(n)).unwrap() };
                self.store.borrow_mut().save(Session { id: -1, uid: store::new_uid(), folder: to.into(), name, ..s }).map(drop)
            }
            Item::Folder(f) => {
                let new = joined(to, last(f));
                if new == *f { Ok(()) } else { self.move_folder(f, &new) }
            }
        }
    }

    fn delete(self: &Rc<Self>, owner: Owner, item: &Item) {
        let done = {
            let mut store = self.store.borrow_mut();
            match item {
                Item::Session(id) => { let uid = store.session(*id).map(|s| s.uid.clone()); store.remove(*id).map(|()| uid.into_iter().collect()) }
                Item::Folder(f) => store.remove_folder(f),
            }
        };
        self.refresh_sessions();
        match done {
            Ok(uids) => { self.runtime.spawn(async move { for uid in uids { let _ = secrets::forget(&uid).await; } }); }
            Err(e) => self.tell(owner, 1, "This did not work.", &e),
        }
    }

    // --- the Sessions window

    pub fn sessions_window(self: &Rc<Self>, owner: Owner) { self.browser(owner, "Sessions", None) }

    /// Lets the user choose a session. `then` gets its number and its place.
    pub fn pick_session(self: &Rc<Self>, owner: Owner, then: impl Fn(i32, &str) + 'static) {
        self.browser(owner, "Choose a Session", Some(Rc::new(then)));
    }

    #[allow(clippy::type_complexity)]
    fn browser(self: &Rc<Self>, owner: Owner, name: &str, chosen: Option<Rc<dyn Fn(i32, &str)>>) {
        let d = Rc::new(SessionsWindow::new().expect("a dialog"));
        d.set_name(name.into());
        let key = if owner == Owner::Files { "files.show-sessions-at-start" } else { "general.show-sessions-at-start" };
        d.set_at_start(self.prefs(|p| p.on(key)));
        // The folder that is open.
        let here = Rc::new(RefCell::new(String::new()));
        let weak = d.as_weak();
        let fill: Rc<dyn Fn(&App)> = { let here = here.clone(); Rc::new(move |a: &App| {
            let Some(d) = weak.upgrade() else { return };
            let mut here = here.borrow_mut();
            if !here.is_empty() && !a.store.borrow().folders.contains(&here) {
                here.clear();
            }
            let search = d.get_search().trim().to_lowercase();
            let mut rows: Vec<(bool, Vec<String>, i32, i32)> = vec![];
            {
                let store = a.store.borrow();
                for (i, f) in store.folders.iter().enumerate() {
                    if if search.is_empty() { parent(f) == *here } else { last(f).to_lowercase().contains(&search) } {
                        rows.push((false, vec![last(f).into(), String::new(), String::new(), String::new(), String::new(), String::new(), String::new()], -2 - i as i32, 0));
                    }
                }
                for s in &store.sessions {
                    let v = s.values.session();
                    let cells = vec![s.name.clone(), v.text("connection.host"), v.text("sign-in.user-name"), s.protocol(), v.text("connection.port"),
                        v.text("connection.description").lines().next().unwrap_or_default().into(), if s.changed > 0 { clock::short(s.changed) } else { String::new() }];
                    // Searching looks everywhere, not only in this folder.
                    if if search.is_empty() { s.folder == *here } else { cells.iter().any(|c| c.to_lowercase().contains(&search)) } {
                        rows.push((true, cells, s.id, kind_of(s)));
                    }
                }
            }
            let (column, down) = ((d.get_sorted().unsigned_abs() as usize).clamp(1, 7) - 1, d.get_sorted() < 0);
            rows.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| {
                let by = if column == 4 { a.1[4].parse::<u32>().unwrap_or(0).cmp(&b.1[4].parse().unwrap_or(0)) } else { a.1[column].to_lowercase().cmp(&b.1[column].to_lowercase()) };
                if down { by.reverse() } else { by }
            }));
            if !rows.iter().any(|r| r.2 == d.get_picked()) { d.set_picked(-1) }
            d.set_rows(model(rows.into_iter().map(|(session, cells, id, kind)| SessionRow { id, folder: !session, kind, cells: texts(cells) }).collect()));
            d.set_path(if here.is_empty() { "All Sessions".to_string() } else { format!("All Sessions/{here}") }.into());
            d.set_can_up(!here.is_empty());
            d.set_can_paste(a.held.borrow().is_some());
        }) };
        fill(self);
        if let Some(first) = d.get_rows().row_data(0) { d.set_picked(first.id) }
        let id = self.open_sheet(owner, d.clone(), |_| {});
        self.browsers.borrow_mut().push(Browser { sheet: id, fill: fill.clone() });
        let enter = { let (here, fill, weak) = (here.clone(), fill.clone(), d.as_weak()); move |a: &App, folder: String| {
            *here.borrow_mut() = folder;
            if let Some(d) = weak.upgrade() { d.set_search("".into()); d.set_picked(-1) }
            fill(a);
        }};
        on!(d, on_opened, |a, row| match a.item(row) {
            Some(Item::Folder(f)) => enter(&a, f),
            Some(Item::Session(s)) => {
                let place = a.store.borrow().session(s).map(Session::place).unwrap_or_default();
                a.close_sheet(id);
                match &chosen { Some(then) => then(s, &place), None => a.open_id(owner, s) }
            }
            None => {}
        });
        {
            let (here, fill) = (here.clone(), fill.clone());
            on!(d, on_act, |a, name, row| match name.as_str() {
                "up" => { let up = parent(&here.borrow()).to_string(); *here.borrow_mut() = up; fill(&a) }
                "sort" => fill(&a),
                // Without a row, the open folder is meant.
                "new" | "new-folder" | "paste" | "folder" => { let at = a.folder_number(&here.borrow()); a.session_act(owner, &name, at) }
                _ => a.session_act(owner, &name, row),
            });
        }
        on!(d, on_searched, |a, _text| fill(&a));
        let weak = d.as_weak();
        on!(d, on_start_changed, |a| if let Some(d) = weak.upgrade() { a.change_preference(owner, key, d.get_at_start()) });
    }

    // --- settings of a session

    /// A new session in this folder when there is no id.
    pub fn edit_session(self: &Rc<Self>, owner: Owner, id: Option<i32>, folder: String) {
        let session = match id {
            Some(id) => { let Some(s) = self.store.borrow().session(id).cloned() else { return }; s }
            None => {
                let mut s = Session::new("", &folder);
                s.values = self.store.borrow().default.clone();
                if owner == Owner::Files { s.values.set("connection.protocol", "SFTP") }
                s
            }
        };
        self.session_window(owner, session, move |a, mut new, connect| {
            if new.name.is_empty() { new.name = "New Session".into() }
            let id = a.save_moved(new)?;
            a.restyle();
            a.refresh_sessions();
            if connect {
                let a = a.clone();
                // The window of the settings goes first.
                Timer::single_shot(Duration::ZERO, move || a.open_id(owner, id));
            }
            Ok(())
        });
    }

    /// What new sessions start with.
    pub fn edit_default(self: &Rc<Self>, owner: Owner) {
        let mut s = Session::new("", "");
        s.values = self.store.borrow().default.clone();
        self.session_window(owner, s, |a, mut new, _| {
            for key in ["connection.host", "connection.name", "sign-in.password"] { new.values.unset(key) }
            a.store.borrow_mut().save_default(new.values)
        });
    }

    pub fn session_window(self: &Rc<Self>, owner: Owner, session: Session, then: impl Fn(&Rc<App>, Session, bool) -> Result<(), String> + 'static) {
        let lists = self.lists();
        let files = owner == Owner::Files;
        let pages = if files { options::files_session(&lists) } else { options::session(&lists) };
        session.values.apply(&pages);
        // The key and the way to the server can be gone by now, which the menus must not hide.
        for key in ["sign-in.key", "sign-in.sign-in-profile", options::PROXY] {
            let wanted = session.values.session().text(key);
            if options::value(&pages, key) != wanted { options::edit(&pages, key, |o| options::choose(o, &wanted)) }
        }
        options::edit(&pages, "connection.name", |o| o.text = session.name.as_str().into());
        let pages = options::mark(pages, plan::SESSION);
        let title = if session.name.is_empty() { "New Session Properties".to_string() } else { format!("{} Properties", session.name) };
        let uid = session.uid.clone();
        // The two windows differ, but do the same.
        type Notice = Rc<dyn Fn(&str, Option<i32>)>;
        let shared = pages.clone();
        let finish = move |a: &Rc<App>, connect: bool, sheet: u32, notice: &Notice| {
            let text = |key: &str| options::value(&shared, key).trim().to_string();
            let mut new = session.clone();
            new.values.read_session(&shared);
            // These two have places of their own.
            new.values.unset("connection.name");
            let (host, port) = (text("connection.host"), text("connection.port"));
            new.name = if !text("connection.name").is_empty() { text("connection.name") } else if session.name.is_empty() { host.clone() } else { session.name.clone() };
            let server = new.protocol() != "Local shell";
            if server && host.is_empty() && connect {
                return notice("Fill in the host first.", Some(0));
            }
            if server && !port.is_empty() && port.parse::<u16>().ok().filter(|p| *p > 0).is_none() {
                return notice("The port has to be a number from 1 to 65535.", Some(0));
            }
            let (uid, name) = (new.uid.clone(), new.name.clone());
            if let Err(e) = then(a, new, connect) {
                return notice(&e, None);
            }
            for (key, what) in [("sign-in.password", secrets::PASSWORD), ("sign-in.key-password", secrets::KEY_PASSWORD), ("sign-in.pin", secrets::PIN)] {
                let secret = Zeroizing::new(options::value(&shared, key).to_string());
                if !secret.is_empty() {
                    options::edit(&shared, key, |o| o.text = "".into());
                    let (uid, name) = (uid.clone(), name.clone());
                    a.wait_for(async move { secrets::set(&uid, what, &name, &secret).await }, move |a, done| if let Err(e) = done { a.say(owner, &format!("The password was not saved. {e}")) });
                }
            }
            a.close_sheet(sheet);
        };
        let press = { let pages = pages.clone(); move |a: &Rc<App>, key: &str, which: i32, row: i32| a.session_button(owner, &pages, &uid, key, which, row) };
        let changed = { let pages = pages.clone(); move |key: &str| if key == "connection.protocol" {
            // The usual port follows the protocol, and one of the user's own stays.
            let port = options::value(&pages, "connection.port");
            if port.is_empty() || options::PROTOCOLS.iter().any(|p| port == port_of(p)) {
                let new = port_of(&options::value(&pages, "connection.protocol"));
                options::edit(&pages, "connection.port", |o| o.text = new.into());
            }
        }};
        if files {
            let d = Rc::new(TabsWindow::new().expect("a dialog"));
            d.set_name(title.into());
            Dialog::window(&*d).set_size(slint::LogicalSize::new(433.0, 626.0));
            d.set_label_width(110.0);
            d.set_tabs(texts(pages.iter().map(|p| p.title.to_string())));
            d.set_pages(model(pages));
            d.set_actions(options::list(&["OK", "Connect", "Cancel"]));
            let sheet = self.open_sheet(owner, d.clone(), |_| {});
            let weak = d.as_weak();
            let notice: Notice = Rc::new(move |text, page| if let Some(d) = weak.upgrade() { d.set_notice(text.into()); if let Some(p) = page { d.set_current(p) } });
            let act = Rc::new(move |n: i32| if let Some(a) = app() { if n == 2 { a.close_sheet(sheet) } else { finish(&a, n == 1, sheet, &notice) } });
            d.on_act({ let act = act.clone(); move |n| act(n) });
            d.page().on_enter(move || act(0));
            let weak = d.as_weak();
            on!(d.page(), on_press, |a, key, which, row| match weak.upgrade() {
                Some(d) if key == "connection.protocol" => d.set_current(1),
                _ => press(&a, &key, which, row),
            });
            d.page().on_changed(move |key| changed(&key));
            return;
        }
        let d = Rc::new(SessionWindow::new().expect("a dialog"));
        d.set_name(title.into());
        d.set_pages(model(pages.clone()));
        let sheet = self.open_sheet(owner, d.clone(), |_| {});
        let weak = d.as_weak();
        let notice: Notice = Rc::new(move |text, page| if let Some(d) = weak.upgrade() { d.set_notice(text.into()); if let Some(p) = page { d.set_current(p) } });
        let ok = Rc::new(move |connect: bool| if let Some(a) = app() { finish(&a, connect, sheet, &notice) });
        d.on_ok({ let ok = ok.clone(); move || ok(false) });
        d.on_connect({ let ok = ok.clone(); move || ok(true) });
        d.page().on_enter(move || ok(false));
        on!(d.page(), on_press, |a, key, which, row| press(&a, &key, which, row));
        let weak = d.as_weak();
        let show = move |a: &App| if let Some(d) = weak.upgrade() {
            let mut values = Values::default();
            values.read_session(&pages);
            d.page().set_preview(a.preview(&values, Dialog::window(&d).scale_factor()));
        };
        show(self);
        on!(d.page(), on_changed, |a, key| {
            changed(&key);
            if key.starts_with("look.") || key.starts_with("tab-and-window.extra") { show(&a) }
        });
    }

    /// Buttons beside settings of a session.
    fn session_button(self: &Rc<Self>, owner: Owner, pages: &[OptPage], uid: &str, key: &str, which: i32, row: i32) {
        let all = pages.to_vec();
        match key {
            "sign-in.key" => self.user_keys(owner, Some(Rc::new(move |name| options::edit(&all, "sign-in.key", |o| options::choose(o, name))))),
            "sign-in.sign-in-profile" => self.profiles(owner, Some(Rc::new(move |name| options::edit(&all, "sign-in.sign-in-profile", |o| options::choose(o, name))))),
            options::PROXY => self.proxies(owner, Some(Rc::new(move |name| options::edit(&all, options::PROXY, |o| options::choose(o, name))))),
            "highlights.highlight-set" => self.highlight_sets(Some(Rc::new(move |name| options::edit(&all, "highlights.highlight-set", |o| options::choose(o, name))))),
            "extras.command-set-on-the-button-bar" => self.commands_window(),
            "forget" => {
                let uid = uid.to_string();
                self.wait_for(async move { secrets::forget(&uid).await }, move |a, done| match done {
                    Ok(()) => a.tell(owner, 2, "The saved passwords of this session are gone.", ""),
                    Err(e) => a.tell(owner, 1, "The passwords could not be removed.", &e),
                });
            }
            "look.color-scheme" => {
                let now = options::value(pages, key);
                self.schemes(owner, &now, move |_, name| options::edit(&all, "look.color-scheme", |o| options::choose(o, name)));
            }
            "sign-in.methods" => options::edit(pages, key, |o| line_button(o, which - 9, row)),
            "logging.path" => {
                let start = self.prefs(|p| p.text("logs.folder"));
                self.choose_path(owner, Pick::Save, "Write the log to", &format!("{start}/%n_%Y-%m-%d_%t.log"), move |_, path| options::edit(&all, "logging.path", |o| o.text = store::shorten(&path).into()));
            }
            "login-steps.steps" => match which {
                10 | 11 => {
                    let old = (which == 11).then(|| options::find(pages, key).and_then(|(o, i)| o.row_data(i)?.choices.row_data(row.max(0) as usize))).flatten();
                    if which == 11 && old.is_none() { return }
                    let (expect, send) = old.as_ref().and_then(|l| l.split_once('\t')).unwrap_or_default();
                    let opts = vec![options::text("expect", "Expect:", expect), options::text("send", "Send:", send), options::words("Sends the second text when the first one appears. Enter is pressed after it.")];
                    self.form(owner, "Expect and Send", opts, "OK", move |_, form, _, _| {
                        let part = |key: &str| options::value(form, key).replace('\t', " ");
                        if part("expect").is_empty() {
                            return Err("Fill in the text to wait for.".into());
                        }
                        put_line(&all, "login-steps.steps", (which == 11).then_some(row), &format!("{}\t{}", part("expect"), part("send")));
                        Ok(true)
                    });
                }
                _ => options::edit(pages, key, |o| line_button(o, which - 12, row)),
            },
            options::TUNNELS => match which {
                10 | 11 => {
                    let old = (which == 11).then(|| options::find(pages, key).and_then(|(o, i)| o.row_data(i)?.choices.row_data(row.max(0) as usize)?.parse::<Rule>().ok())).flatten();
                    if which == 11 && old.is_none() { return }
                    self.edit_tunnel(owner, old, false, move |_, rule, _| { put_line(&all, options::TUNNELS, (which == 11).then_some(row), &rule.to_string()); Ok(()) });
                }
                _ => options::edit(pages, key, |o| line_button(o, which - 12, row)),
            },
            _ if key.starts_with("encryption.") => {
                let Some(o) = options::find(pages, key).and_then(|(o, i)| o.row_data(i)) else { return };
                if which == 100 {
                    // The whole list, as it is when nothing was changed.
                    let usual = options::find(&options::session(&Lists::default()), key).and_then(|(o, i)| o.row_data(i)).unwrap_or_default();
                    return options::edit(pages, key, |o| { o.choices = usual.choices; o.value = usual.value });
                }
                if which > 100 {
                    return options::edit(pages, key, |o| o.value = 1 << (which - 101));
                }
                let key = key.to_string();
                let names: Vec<SharedString> = o.choices.iter().collect();
                let names: Vec<&str> = names.iter().map(SharedString::as_str).collect();
                let list = Opt { tall: 9, actions: options::list(&["Move Up", "Move Down"]), ..options::order("order", "", &names, o.value) };
                let opts = vec![options::words("The first ticked entry that the server knows too is used."), list];
                self.form(owner, o.label.trim_end_matches(':'), opts, "OK", move |_, form, _, _| {
                    let Some(new) = options::find(form, "order").and_then(|(o, i)| o.row_data(i)) else { return Ok(true) };
                    if new.value == 0 {
                        return Err("At least one has to stay ticked.".into());
                    }
                    options::edit(&all, &key, |o| { o.choices = new.choices; o.value = new.value });
                    Ok(true)
                });
            }
            _ => self.browse_for(owner, all, key, |_, _| {}),
        }
    }

    // --- links, import and export

    pub fn add_link(self: &Rc<Self>, owner: Owner) {
        let picked = match owner { Owner::Shell => self.ui.global::<Data>().get_picked(), Owner::Files => self.files.global::<Files>().get_picked() };
        let add = |a: &Rc<App>, id: i32| {
            let Some(place) = a.store.borrow().session(id).map(Session::place) else { return };
            a.remember(|m| if !m.links.contains(&place) { m.links.push(place) });
            a.refresh_sessions();
        };
        let shown = match owner { Owner::Shell => self.ui.global::<Ui>().get_pane_sessions(), Owner::Files => self.files.global::<Fui>().get_pane_sessions() };
        if picked > 0 && shown { add(self, picked) } else { self.pick_session(owner, move |id, _| if let Some(a) = app() { add(&a, id) }) }
    }

    pub fn import_sessions(self: &Rc<Self>, owner: Owner) {
        let folders: Vec<String> = std::iter::once("All Sessions".to_string()).chain(self.store.borrow().folders.clone()).collect();
        let folders: Vec<&str> = folders.iter().map(String::as_str).collect();
        let opts = vec![
            options::radio("from", "", &["Hosts of OpenSSH, from ~/.ssh/config", "Session files of Zshell (.toml)", "Session files of Xshell (.xsh)"]),
            options::menu("to", "Into the folder:", &folders),
            options::check("number", "Keep both when a name is taken", false),
        ];
        self.form(owner, "Import", opts, "Import", move |a, pages, _, sheet| {
            let row = |key: &str| options::find(pages, key).and_then(|(o, i)| o.row_data(i)).unwrap_or_default();
            let (from, number) = (row("from").value, row("number").on);
            let folder = if row("to").value == 0 { String::new() } else { options::value(pages, "to").to_string() };
            if from == 0 {
                let config = config::load();
                let hosts = config.hosts().into_iter().map(|host| {
                    let found = config.lookup(&host);
                    // The rest keeps coming from the file, so changes there still count.
                    plan::quick(found.user.as_deref(), &host, found.port.filter(|p| *p != 22))
                });
                let text = a.take_in(hosts.collect(), &folder, number);
                a.close_sheet(sheet);
                a.tell(owner, 2, "Import", &text);
                return Ok(false);
            }
            a.choose_paths(owner, Pick::Several, "Choose session files", "~", move |a, files| {
                let mut problems = vec![];
                let sessions = files.iter().filter_map(|f| {
                    let name = f.file_stem()?.to_string_lossy().into_owned();
                    let read = std::fs::read(f).map_err(|e| e.to_string()).and_then(|data| if from == 1 { store::read_session(&name, &String::from_utf8_lossy(&data)) } else { read_xsh(&name, &data) });
                    read.map_err(|e| problems.push(format!("{name}: {e}"))).ok()
                });
                let sessions = sessions.collect();
                let mut text = a.take_in(sessions, &folder, number);
                problems.truncate(5);
                if !problems.is_empty() { text = format!("{text}\n{}", problems.join("\n")) }
                a.close_sheet(sheet);
                a.tell(owner, 2, "Import", &text);
            });
            Ok(false)
        });
    }

    fn take_in(self: &Rc<Self>, sessions: Vec<Session>, folder: &str, number: bool) -> String {
        let (mut made, mut skipped, mut problem) = (0, 0, None);
        for mut s in sessions {
            s.folder = folder.into();
            let taken = |n: &str| self.store.borrow().by_place(&joined(folder, n)).is_some();
            if taken(&s.name) {
                if !number {
                    skipped += 1;
                    continue;
                }
                s.name = (2..).map(|n| format!("{} {n}", s.name)).find(|n| !taken(n)).unwrap();
            }
            let saved = self.store.borrow_mut().save(s);
            match saved { Ok(_) => made += 1, Err(e) => problem = Some(e) }
        }
        self.refresh_sessions();
        let count = |n: i32| if n == 1 { "1 session".to_string() } else { format!("{n} sessions") };
        match (problem, made, skipped) {
            (Some(e), ..) => e,
            (None, 0, 0) => "Nothing was found.".into(),
            (None, n, 0) => format!("{} added.", count(n)),
            (None, n, s) => format!("{} added, {s} skipped because the name is taken.", count(n)),
        }
    }

    pub fn export_sessions(self: &Rc<Self>, owner: Owner) {
        self.choose_path(owner, Pick::Folder, "Copy all sessions into this folder", "~", move |a, dir| {
            let store = a.store.borrow();
            let (mut n, mut problem) = (0, None);
            for s in &store.sessions {
                match store.session_text(s).and_then(|t| store::write_file(&dir.join(format!("{}.toml", s.place())), &t).map_err(|e| e.to_string())) {
                    Ok(()) => n += 1,
                    Err(e) => problem = Some(e),
                }
            }
            drop(store);
            match problem {
                Some(e) => a.tell(owner, 1, "Not every session was copied.", &e),
                None => a.tell(owner, 2, "Export", &format!("{n} sessions copied to {}.\nPasswords are not in these files.", store::shorten(&dir))),
            }
        });
    }

    /// Both windows have the same tree.
    pub fn wire_sessions(self: &Rc<Self>) {
        macro_rules! wire {
            ($owner:expr, $from:expr) => {{
                let g = $from;
                on!(g, on_pick, |a, id| { match $owner { Owner::Shell => a.ui.global::<Data>().set_picked(id), Owner::Files => a.files.global::<Files>().set_picked(id) } a.show_facts() });
                on!(g, on_open, |a, id| a.open_item($owner, id));
                on!(g, on_fold, |a, id| {
                    let f = match a.item(id) { Some(Item::Folder(f)) if f.is_empty() => "/".to_string(), Some(Item::Folder(f)) => f, _ => return };
                    a.remember(|m| if m.closed_folders.contains(&f) { m.closed_folders.retain(|c| *c != f) } else { m.closed_folders.push(f) });
                    a.refresh_sessions();
                });
                on!(g, on_filter, |a, text| { a.filters.borrow_mut()[$owner as usize] = text.to_string(); a.refresh_sessions() });
                on!(g, on_tree_act, |a, name, id| a.session_act($owner, &name, id));
            }};
        }
        wire!(Owner::Shell, self.ui.global::<Data>());
        wire!(Owner::Files, self.files.global::<Files>());
    }
}

/// Moves the sessions of a folder below the folders in it. They are marked with a bit in their state.
fn sink(rows: Vec<TreeRow>) -> Vec<TreeRow> {
    let mut out: Vec<TreeRow> = Vec::with_capacity(rows.len());
    // Sessions that wait for the end of their folder.
    let mut waiting: Vec<TreeRow> = vec![];
    for mut row in rows {
        if row.state >> 8 & 1 == 1 {
            row.state &= 0xff;
            waiting.push(row);
            continue;
        }
        while let Some(depth) = waiting.last().map(|w| w.depth).filter(|d| row.depth < *d) {
            let from = waiting.iter().position(|w| w.depth == depth).unwrap();
            out.extend(waiting.drain(from..));
        }
        out.push(row);
    }
    while let Some(depth) = waiting.last().map(|w| w.depth) {
        let from = waiting.iter().position(|w| w.depth == depth).unwrap();
        out.extend(waiting.drain(from..));
    }
    out
}

/// Tells every row of the tree which of the lines in front of it go on further down.
fn draw_lines(rows: &mut [TreeRow]) {
    // The depths that come again below, in the same folder.
    let mut more = 0;
    for row in rows.iter_mut().rev() {
        let here = 1 << row.depth.clamp(0, 30);
        row.last = more & here == 0;
        row.lines = more & (here - 1);
        more = row.lines | here;
    }
}

/// Changes a line in a table of settings, or adds one.
fn put_line(pages: &[OptPage], key: &str, at: Option<i32>, line: &str) {
    options::edit(pages, key, |o| match at {
        Some(at) => {
            let mut all: Vec<SharedString> = o.choices.iter().collect();
            if let Some(l) = all.get_mut(at.max(0) as usize) { *l = line.into() }
            o.choices = model(all);
        }
        None => add_line(o, line),
    });
}

/// Reads what matters from a session file of Xshell: a list of "Key=Value" lines under headings.
/// Passwords in it are locked to the other computer, so they are left out.
fn read_xsh(name: &str, data: &[u8]) -> Result<Session, String> {
    let text = match data {
        [0xff, 0xfe, rest @ ..] => String::from_utf16_lossy(&rest.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect::<Vec<_>>()),
        _ => String::from_utf8_lossy(data).into_owned(),
    };
    let (mut heading, mut found) = (String::new(), HashMap::new());
    for line in text.lines().map(str::trim) {
        if let Some(h) = line.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
            heading = h.to_uppercase();
        } else if let Some((k, v)) = line.split_once('=') {
            found.insert(format!("{heading}/{}", k.to_uppercase()), v.to_string());
        }
    }
    let get = |key: &str| found.get(key).map(String::as_str).unwrap_or_default();
    let host = get("CONNECTION/HOST");
    if host.is_empty() {
        return Err("This is not a session file with a host.".into());
    }
    let mut s = Session::new(name, "");
    s.values.set("connection.host", host);
    let protocol = get("CONNECTION/PROTOCOL");
    if let Some(p) = options::PROTOCOLS.iter().find(|p| p.eq_ignore_ascii_case(protocol)) { s.values.set("connection.protocol", *p) }
    if get("CONNECTION/PORT").parse::<u16>().is_ok_and(|p| p != 22) { s.values.set("connection.port", get("CONNECTION/PORT")) }
    for (from, to) in [("CONNECTION/DESCRIPTION", "connection.description"), ("CONNECTION:AUTHENTICATION/USERNAME", "sign-in.user-name")] {
        if !get(from).is_empty() { s.values.set(to, get(from)) }
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_other_session_files() {
        let text = "[CONNECTION]\r\nPort=2200\r\nHost=box.example\r\nProtocol=SSH\r\n[CONNECTION:AUTHENTICATION]\r\nUserName=ann\r\nPassword=x\r\n";
        let wide: Vec<u8> = [0xff, 0xfe].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        for data in [text.as_bytes(), &wide] {
            assert_eq!(read_xsh("box", data).unwrap().address(), "ann@box.example:2200");
        }
        assert!(read_xsh("box", b"nothing").is_err());
    }

    #[test]
    fn sessions_stand_below_folders() {
        let row = |name: &str, depth: i32, late: bool| TreeRow { name: name.into(), depth, state: (late as i32) << 8, ..Default::default() };
        let rows = vec![row("a", 1, false), row("a1", 2, true), row("a/b", 2, false), row("b1", 3, false), row("c", 1, false), row("top", 1, false)];
        let names: Vec<String> = sink(rows).iter().map(|r| r.name.to_string()).collect();
        assert_eq!(names, ["a", "a/b", "b1", "a1", "c", "top"]);
    }

    #[test]
    fn lines_move_and_go() {
        let mut o = options::order("k", "", &["a", "b", "c"], 0b101);
        line_button(&mut o, 2, 0);
        assert_eq!((o.choices.iter().collect::<Vec<_>>().join(""), o.value), ("bac".into(), 0b110));
        line_button(&mut o, 0, 1);
        assert_eq!((o.choices.iter().collect::<Vec<_>>().join(""), o.value), ("bc".into(), 0b10));
    }

    #[test]
    fn tree_lines_end_with_their_folder() {
        // All > (a > (b > (one), two), three)
        let mut rows: Vec<TreeRow> = [0, 1, 2, 3, 2, 1].map(|depth| TreeRow { depth, ..Default::default() }).into();
        draw_lines(&mut rows);
        assert_eq!(rows.iter().map(|r| r.last).collect::<Vec<_>>(), [true, false, false, true, true, true]);
        // "one" has the lines of a and b beside it, "two" only the one of a.
        assert_eq!(rows.iter().map(|r| r.lines).collect::<Vec<_>>(), [0, 0, 0b10, 0b110, 0b10, 0]);
    }
}

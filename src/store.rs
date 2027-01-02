//! Sessions, preferences and saved commands on disk.
//! A file holds only what differs from the defaults. Passwords never go into these files.

pub mod portable;

use crate::os;
use crate::options::{self, Def, Lists};
use crate::scheme::Named;
use crate::OptPage;
use serde::{Deserialize, Serialize};
use slint::{Model, ModelRc, SharedString, VecModel};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

static SESSION: LazyLock<HashMap<String, Def>> = LazyLock::new(|| {
    let mut all = options::definitions(&options::files_session(&Lists::default()));
    all.extend(options::definitions(&options::session(&Lists::default())));
    all
});
static PREFS: LazyLock<HashMap<String, Def>> = LazyLock::new(|| options::definitions(&options::all_preferences()));

pub fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

/// Turns a leading `~` into the home folder.
pub fn expand(path: &str) -> PathBuf {
    match path.strip_prefix("~/").or_else(|| path.strip_prefix(&format!("~{}", std::path::MAIN_SEPARATOR))) {
        Some(rest) => home().join(rest),
        None if path == "~" => home(),
        None => PathBuf::from(path),
    }
}

/// The home folder as `~`, for showing a path.
pub fn shorten(path: &Path) -> String {
    match path.strip_prefix(home()) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) => format!("~{}{}", std::path::MAIN_SEPARATOR, rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// Settings that differ from their defaults: page, then setting.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Values(BTreeMap<String, BTreeMap<String, toml::Value>>);

impl Values {
    fn get(&self, key: &str) -> Option<&toml::Value> {
        let (page, item) = key.split_once('.')?;
        self.0.get(page)?.get(item)
    }

    pub fn set(&mut self, key: &str, value: impl Into<toml::Value>) {
        let (page, item) = key.split_once('.').expect("a page and a setting");
        self.0.entry(page.into()).or_default().insert(item.into(), value.into());
    }

    /// Sets a list with ticks, these first and the others behind them without one.
    pub fn set_ticked(&mut self, key: &str, names: &[String]) {
        self.set(key, names.iter().map(|n| toml::Value::from(n.as_str())).collect::<Vec<_>>());
    }

    /// Fills the pages with these values.
    pub fn apply(&self, pages: &[OptPage]) {
        for page in pages {
            for i in 0..page.opts.row_count() {
                let mut opt = page.opts.row_data(i).unwrap();
                let Some(value) = self.get(&opt.key) else { continue };
                match value {
                    toml::Value::Boolean(on) if opt.kind == options::kind::CHECK => opt.on = *on,
                    toml::Value::String(text) if options::is_text(opt.kind) => opt.text = text.into(),
                    toml::Value::String(choice) if options::is_choice(opt.kind) => {
                        let mut all: Vec<SharedString> = opt.choices.iter().collect();
                        let at = all.iter().position(|c| c == choice.as_str()).unwrap_or_else(|| {
                            // Something that is gone now, such as a deleted key, still shows its name.
                            all.push(choice.into());
                            all.len() - 1
                        });
                        opt.choices = ModelRc::new(VecModel::from(all));
                        opt.value = at as i32;
                    }
                    toml::Value::Array(saved) if options::is_list(opt.kind) => {
                        let saved: Vec<(bool, String)> = saved.iter().filter_map(|v| v.as_str()).map(tick).collect();
                        let known: Vec<SharedString> = opt.choices.iter().collect();
                        let all: Vec<(bool, SharedString)> = if opt.kind == options::kind::TICKS {
                            known.iter().map(|c| (saved.iter().any(|(on, s)| *on && c == s.as_str()), c.clone())).collect()
                        } else {
                            let new = known.iter().filter(|c| !saved.iter().any(|(_, s)| *c == s.as_str()));
                            saved.iter().map(|(on, s)| (*on, s.into())).chain(new.map(|c| (false, c.clone()))).collect()
                        };
                        // Ticks are kept as bits, so there is room for 30 of them.
                        opt.value = all.iter().take(30).enumerate().filter(|(_, (on, _))| *on).map(|(i, _)| 1 << i).sum();
                        opt.choices = ModelRc::new(VecModel::from(all.into_iter().map(|(_, c)| c).collect::<Vec<_>>()));
                    }
                    _ => continue,
                }
                options::settle(&mut opt);
                page.opts.set_row_data(i, opt);
            }
        }
    }

    /// Takes over what the pages say and leaves all other settings alone.
    fn read(&mut self, pages: &[OptPage], defaults: &HashMap<String, Def>) {
        for opt in pages.iter().flat_map(|p| p.opts.iter().collect::<Vec<_>>()).filter(options::holds) {
            // Secrets go to the keyring instead. The name is the name of the file.
            if opt.kind == options::kind::SECRET || opt.key == "connection.name" {
                continue;
            }
            let now = Def::from(&opt).value();
            self.unset(&opt.key);
            if defaults.get(opt.key.as_str()).is_none_or(|d| d.value() != now) {
                self.set(&opt.key, now);
            }
        }
    }

    pub fn unset(&mut self, key: &str) {
        let Some((page, item)) = key.split_once('.') else { return };
        if let Some(items) = self.0.get_mut(page) {
            items.remove(item);
            if items.is_empty() {
                self.0.remove(page);
            }
        }
    }

    pub fn read_session(&mut self, pages: &[OptPage]) { self.read(pages, &SESSION) }
    pub fn read_preferences(&mut self, pages: &[OptPage]) { self.read(pages, &PREFS) }
    pub fn session(&self) -> Reader<'_> { Reader { values: self, defaults: &SESSION } }
    pub fn preferences(&self) -> Reader<'_> { Reader { values: self, defaults: &PREFS } }
}

/// "!name" is a name without a tick.
fn tick(text: &str) -> (bool, String) {
    match text.strip_prefix('!') {
        Some(rest) => (false, rest.into()),
        None => (true, text.into()),
    }
}

/// Looks settings up by name and falls back to their defaults.
#[derive(Clone, Copy)]
pub struct Reader<'a> {
    values: &'a Values,
    defaults: &'static HashMap<String, Def>,
}

impl Reader<'_> {
    fn default(&self, key: &str) -> toml::Value {
        self.defaults.get(key).unwrap_or_else(|| panic!("there is no setting called {key}")).value()
    }
    fn value(&self, key: &str) -> toml::Value {
        let default = self.default(key);
        match self.values.get(key) {
            Some(v) if v.same_type(&default) => v.clone(),
            _ => default,
        }
    }
    /// Whether the user chose something else than the default.
    pub fn changed(&self, key: &str) -> bool { self.values.get(key).is_some() }
    pub fn on(&self, key: &str) -> bool { self.value(key).as_bool().unwrap_or_default() }
    pub fn text(&self, key: &str) -> String { self.value(key).as_str().unwrap_or_default().to_string() }
    pub fn number(&self, key: &str) -> f64 {
        let parse = |v: toml::Value| v.as_str().and_then(|s| s.trim().parse::<f64>().ok()).filter(|n| n.is_finite());
        parse(self.value(key)).or_else(|| parse(self.default(key))).unwrap_or_default()
    }
    /// All entries of a list, in order, with their ticks.
    pub fn entries(&self, key: &str) -> Vec<(bool, String)> {
        self.value(key).as_array().map(|a| a.iter().filter_map(|v| v.as_str()).map(tick).collect()).unwrap_or_default()
    }
    pub fn ticked(&self, key: &str) -> Vec<String> {
        self.entries(key).into_iter().filter(|(on, _)| *on).map(|(_, s)| s).collect()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct SessionFile {
    /// Stays the same when the session is renamed. Saved passwords are filed under it.
    #[serde(default)]
    id: String,
    #[serde(flatten)]
    values: Values,
}

/// Reads a session from the text of its file, as a new one.
pub fn read_session(name: &str, text: &str) -> Result<Session, String> {
    let file: SessionFile = toml::from_str(text).map_err(|e| e.message().to_string())?;
    Ok(Session { values: file.values, ..Session::new(name, "") })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Session {
    pub id: i32,
    /// Folder names joined with "/", empty at the top.
    pub folder: String,
    pub name: String,
    pub uid: String,
    pub values: Values,
    /// When the file was last written, in seconds since 1970.
    pub changed: i64,
}

impl Session {
    pub fn new(name: &str, folder: &str) -> Session {
        Session { id: -1, folder: folder.into(), name: name.into(), uid: new_uid(), values: Values::default(), changed: 0 }
    }
    pub fn place(&self) -> String {
        if self.folder.is_empty() { self.name.clone() } else { format!("{}/{}", self.folder, self.name) }
    }
    pub fn protocol(&self) -> String { self.values.session().text("connection.protocol") }
    /// "user@host:port", without what is standard.
    pub fn address(&self) -> String {
        let v = self.values.session();
        if self.protocol() == "Local shell" {
            return "This computer".into();
        }
        let (user, host, port) = (v.text("sign-in.user-name"), v.text("connection.host"), v.text("connection.port"));
        let user = if user.is_empty() { String::new() } else { format!("{user}@") };
        let host = if host.contains(':') && port != "22" { format!("[{host}]") } else { host };
        if port == "22" || port.is_empty() { format!("{user}{host}") } else { format!("{user}{host}:{port}") }
    }
}

pub fn new_uid() -> String {
    let bytes: [u8; 8] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A saved command for the button bar.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Command {
    pub name: String,
    pub text: String,
    #[serde(default = "yes")]
    pub enter: bool,
    /// The set it belongs to. Empty for the first one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub set: String,
}
fn yes() -> bool { true }

/// Things the user keeps besides sessions, for all of them to use.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Extras {
    pub proxy: Vec<ProxyEntry>,
    pub highlight: Vec<HighlightSet>,
    pub trigger: Vec<Trigger>,
    pub profile: Vec<Profile>,
    pub key: Vec<KeyEntry>,
    pub schedule: Vec<Schedule>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyEntry {
    pub name: String,
    pub uid: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    /// The id of a saved session that says how to reach a jump host. Empty to use what is above.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub session: String,
    /// The proxy after this one, for jump hosts.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub next: String,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HighlightSet {
    pub name: String,
    pub word: Vec<Word>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Word {
    pub text: String,
    pub regex: bool,
    pub case: bool,
    /// Colors as "#rrggbb". Empty to leave them.
    pub color: String,
    pub back: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub off: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Trigger {
    pub name: String,
    pub text: String,
    pub regex: bool,
    pub case: bool,
    /// Names of sessions, with * for any text. Empty for all.
    pub sessions: String,
    /// One of `TRIGGER_ACTS`.
    pub act: String,
    pub value: String,
    pub off: bool,
}

/// How to sign in, for several sessions at once.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub name: String,
    pub uid: String,
    pub user: String,
    pub key: String,
    pub key_file: String,
    pub methods: Vec<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyEntry {
    pub key: String,
    /// One of `KEY_ACTS`.
    pub act: String,
    pub value: String,
}

/// A transfer that starts by itself.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Schedule {
    pub name: String,
    /// The place of a session.
    pub session: String,
    pub up: bool,
    pub from: String,
    pub to: String,
    /// "Once", "Every day" or "Every week".
    pub every: String,
    /// "2026-12-31 23:30", "23:30", or "Mon 23:30".
    pub at: String,
    pub off: bool,
    /// What to do with files that are there already.
    pub exists: String,
    /// Seconds since 1970, to run each time only once.
    pub last: i64,
}

pub const TRIGGER_ACTS: [&str; 6] = ["Send text", "Show a message", "Ring the bell", "Run a script", "Start a program", "Disconnect"];
pub const KEY_ACTS: [&str; 5] = ["Menu command", "Send text", "Quick command", "Run a script", "Pass to the terminal"];

#[derive(Default, Serialize, Deserialize)]
struct Commands {
    #[serde(default)]
    command: Vec<Command>,
}

/// What both programs remember between runs without being asked.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Memory {
    pub recent: Vec<String>,
    pub closed_folders: Vec<String>,
    /// Sessions on the links bar.
    pub links: Vec<String>,
    pub addresses: Vec<String>,
    pub composed: Vec<String>,
    pub searched: Vec<String>,
    /// Bars and panes that differ from how they are at first.
    pub view: BTreeMap<String, toml::Value>,
    /// Folders marked in Zftp, on this computer and on servers by session.
    pub marks: BTreeMap<String, Vec<String>>,
    pub open_tabs: Vec<OpenTab>,
}

/// A tab to open again: the group it was in and the place of its session.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenTab {
    pub group: i32,
    pub place: String,
}

/// Puts an entry first in a list of the latest ones.
pub fn latest(list: &mut Vec<String>, entry: &str, most: usize) {
    let entry = entry.trim();
    if !entry.is_empty() {
        list.retain(|e| e != entry);
        list.insert(0, entry.into());
        list.truncate(most);
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Schemes {
    #[serde(default)]
    scheme: Vec<Named>,
}

pub struct Store {
    config: PathBuf,
    state: PathBuf,
    pub sessions: Vec<Session>,
    /// All folders, also empty ones.
    pub folders: Vec<String>,
    pub prefs: Values,
    pub commands: Vec<Command>,
    pub schemes: Vec<Named>,
    pub extras: Extras,
    /// What new sessions and typed addresses start with.
    pub default: Values,
    pub memory: Memory,
    /// Files that could not be read, to tell the user once.
    pub problems: Vec<String>,
    next: i32,
}

fn read_file<T: serde::de::DeserializeOwned + Default>(path: &Path, problems: &mut Vec<String>) -> T {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return T::default(),
        Err(e) => {
            problems.push(format!("{}: {e}", path.display()));
            return T::default();
        }
    };
    toml::from_str(&text).unwrap_or_else(|e| {
        problems.push(format!("{}: {}", path.display(), e.message()));
        // Saving later must not destroy what the user wrote by hand.
        let _ = std::fs::copy(path, path.with_extension("toml.broken"));
        T::default()
    })
}

/// Writes a private file completely or not at all.
pub fn write_file(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.new", std::process::id()));
    let draft = path.with_file_name(name);
    let written = (|| {
        let mut file = os::files::private(std::fs::OpenOptions::new().write(true).create(true).truncate(true)).open(&draft)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&draft, path)
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&draft);
    }
    written
}

/// Why a name cannot be used for a session or folder, if so.
pub fn bad_name(name: &str) -> Option<&'static str> {
    if name.trim().is_empty() {
        Some("Give the session a name.")
    } else if name.contains('/') || name.starts_with('.') || name.chars().any(char::is_control) {
        Some("A name cannot contain / or start with a dot.")
    } else if os::files::name(name) != name {
        Some("Windows does not take this name for a file. Leave out \\ : * ? \" < > | and dots at the end.")
    } else if name.len() > 200 {
        Some("This name is too long.")
    } else {
        None
    }
}

impl Store {
    pub fn open() -> Store {
        Store::at(os::config(), os::state())
    }

    pub fn at(config: PathBuf, state: PathBuf) -> Store {
        let mut problems = Vec::new();
        let prefs: Values = read_file(&config.join("preferences.toml"), &mut problems);
        let commands: Commands = read_file(&config.join("commands.toml"), &mut problems);
        let schemes: Schemes = read_file(&config.join("schemes.toml"), &mut problems);
        let extras = read_file(&config.join("tools.toml"), &mut problems);
        let default = read_file(&config.join("default.toml"), &mut problems);
        let memory = read_file(&state.join("memory.toml"), &mut problems);
        let mut store = Store {
            config, state, sessions: vec![], folders: vec![], prefs, commands: commands.command, schemes: schemes.scheme, extras, default, memory, problems, next: 0,
        };
        store.load();
        store.jump_hosts_become_proxies();
        store
    }

    /// Sessions used to name the session they go through. Now that is an entry in the list of proxies.
    fn jump_hosts_become_proxies(&mut self) {
        const OLD: &str = "proxy-and-jump-hosts.connect-through";
        let mut added = false;
        let mut now = |old: &str, uid: &str, sessions: &[Session], proxies: &mut Vec<ProxyEntry>| -> Option<String> {
            if let Some(name) = old.strip_prefix("Proxy: ") { return Some(name.into()) }
            let hop = sessions.iter().find(|s| s.place() == old).or_else(|| sessions.iter().find(|s| s.name == old))?;
            // No server is the way to itself.
            if hop.uid == uid { return None }
            if let Some(known) = proxies.iter().find(|p| p.session == hop.uid) { return Some(known.name.clone()) }
            let name = (1..).map(|n| if n == 1 { old.to_string() } else { format!("{old} {n}") }).find(|n| proxies.iter().all(|p| p.name != *n))?;
            proxies.push(ProxyEntry { name: name.clone(), uid: new_uid(), kind: "Jump Host".into(), port: 22, session: hop.uid.clone(), ..Default::default() });
            added = true;
            Some(name)
        };
        let mut change = |values: &mut Values, uid: &str, sessions: &[Session], proxies: &mut Vec<ProxyEntry>| {
            let Some(old) = values.get(OLD).and_then(|v| v.as_str()).map(String::from) else { return false };
            values.unset(OLD);
            if let Some(name) = now(&old, uid, sessions, proxies) { values.set(options::PROXY, name) }
            true
        };
        let mut changed = vec![];
        for i in 0..self.sessions.len() {
            let mut s = self.sessions[i].clone();
            if change(&mut s.values, &s.uid, &self.sessions, &mut self.extras.proxy) { changed.push(s) }
        }
        let mut default = self.default.clone();
        let default_too = change(&mut default, "", &self.sessions, &mut self.extras.proxy);
        // The list first: sessions without their proxy could not connect. What cannot be written is tried again next time.
        if added && self.save_extras().is_err() { return }
        for s in changed { let _ = self.save(s); }
        if default_too { let _ = self.save_default(default); }
    }

    /// Follows a new name of a proxy.
    pub fn proxy_renamed(&mut self, old: &str, new: &str) -> Result<(), String> {
        for p in self.extras.proxy.iter_mut().filter(|p| p.next == old) { p.next = new.into() }
        self.save_extras()?;
        let users: Vec<Session> = self.sessions.iter().filter(|s| s.values.session().text(options::PROXY) == old).cloned().collect();
        for mut s in users {
            s.values.set(options::PROXY, new);
            self.save(s)?;
        }
        Ok(())
    }

    pub fn sessions_dir(&self) -> PathBuf {
        let prefs = self.prefs.preferences();
        if prefs.changed("general.session-folder") { expand(&prefs.text("general.session-folder")) } else { self.config.join("sessions") }
    }

    /// The certificates of FTP servers the user trusts.
    pub fn certificates(&self) -> PathBuf { self.config.join("trusted-certificates") }

    /// Reads every session file again.
    pub fn load(&mut self) {
        self.sessions.clear();
        self.folders.clear();
        self.walk(&self.sessions_dir(), "", 0);
        self.sort();
    }

    fn sort(&mut self) {
        self.sessions.sort_by_cached_key(|s| (s.folder.to_lowercase(), s.name.to_lowercase()));
        // By parts, so that everything inside a folder comes right after it.
        self.folders.sort_by_cached_key(|f| f.to_lowercase().split('/').map(String::from).collect::<Vec<_>>());
        self.folders.dedup();
    }

    /// Lists a folder together with the ones it is in.
    fn add_known(&mut self, folder: &str) {
        let ends = folder.match_indices('/').map(|(i, _)| i).chain([folder.len()]);
        self.folders.extend(ends.map(|end| folder[..end].to_string()).filter(|f| !f.is_empty()));
    }

    fn walk(&mut self, dir: &Path, folder: &str, depth: usize) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let (path, name) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
            if name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                if depth < 8 {
                    let folder = if folder.is_empty() { name } else { format!("{folder}/{name}") };
                    self.folders.push(folder.clone());
                    self.walk(&path, &folder, depth + 1);
                }
            } else if let Some(name) = name.strip_suffix(".toml") {
                let before = self.problems.len();
                let mut file: SessionFile = read_file(&path, &mut self.problems);
                if self.problems.len() > before {
                    continue;
                }
                if file.id.is_empty() {
                    file.id = new_uid();
                }
                let changed = path.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_secs() as i64);
                self.next += 1;
                self.sessions.push(Session {
                    id: self.next, folder: folder.into(), name: name.into(), uid: file.id, values: file.values, changed,
                });
            }
        }
    }

    pub fn session(&self, id: i32) -> Option<&Session> { self.sessions.iter().find(|s| s.id == id) }
    pub fn by_place(&self, place: &str) -> Option<&Session> { self.sessions.iter().find(|s| s.place() == place) }
    pub fn by_uid(&self, uid: &str) -> Option<&Session> { self.sessions.iter().find(|s| s.uid == uid) }
    pub fn by_name(&self, name: &str) -> Option<&Session> { self.sessions.iter().find(|s| s.name == name) }

    fn path(&self, folder: &str, name: &str) -> PathBuf {
        self.sessions_dir().join(folder).join(format!("{name}.toml"))
    }

    /// A session as it is written to its file.
    pub fn session_text(&self, s: &Session) -> Result<String, String> {
        toml::to_string_pretty(&SessionFile { id: s.uid.clone(), values: s.values.clone() }).map_err(|e| e.to_string())
    }

    /// Saves a session, new when its id is -1, and moves its file when it was renamed.
    pub fn save(&mut self, mut session: Session) -> Result<i32, String> {
        if let Some(problem) = bad_name(&session.name).or_else(|| session.folder.split('/').filter(|f| !f.is_empty()).find_map(bad_name)) {
            return Err(problem.into());
        }
        let old = self.session(session.id).map(|s| (s.path_key(), self.path(&s.folder, &s.name)));
        let path = self.path(&session.folder, &session.name);
        let moved = old.as_ref().is_none_or(|(key, _)| *key != session.path_key());
        if moved && path.exists() {
            return Err(format!("There is already a session called {} in this folder.", session.name));
        }
        let text = self.session_text(&session)?;
        write_file(&path, &text).map_err(|e| format!("Could not save {}: {e}", path.display()))?;
        if let (true, Some((_, old))) = (moved, old) {
            let _ = std::fs::remove_file(old);
        }
        self.add_known(&session.folder);
        if session.id < 0 {
            self.next += 1;
            session.id = self.next;
        }
        let id = session.id;
        session.changed = crate::clock::seconds();
        self.sessions.retain(|s| s.id != id);
        self.sessions.push(session);
        self.sort();
        Ok(id)
    }

    pub fn remove(&mut self, id: i32) -> Result<(), String> {
        let Some(s) = self.session(id) else { return Ok(()) };
        let path = self.path(&s.folder, &s.name);
        std::fs::remove_file(&path).map_err(|e| format!("Could not delete {}: {e}", path.display()))?;
        self.sessions.retain(|s| s.id != id);
        Ok(())
    }

    /// Saves a copy under a free name.
    pub fn duplicate(&mut self, id: i32) -> Result<i32, String> {
        let Some(s) = self.session(id).cloned() else { return Err("This session is gone.".into()) };
        let name = (2..).map(|n| format!("{} {n}", s.name)).find(|n| !self.path(&s.folder, n).exists()).unwrap();
        self.save(Session { id: -1, name, uid: new_uid(), ..s })
    }

    pub fn add_folder(&mut self, name: &str) -> Result<(), String> {
        if let Some(problem) = name.split('/').find_map(bad_name) {
            return Err(problem.into());
        }
        std::fs::create_dir_all(self.sessions_dir().join(name)).map_err(|e| format!("Could not create the folder: {e}"))?;
        self.add_known(name);
        self.sort();
        Ok(())
    }

    /// Removes a folder with everything in it, and returns the ids of the passwords that belonged to it.
    pub fn remove_folder(&mut self, name: &str) -> Result<Vec<String>, String> {
        let inside = |f: &str| f == name || f.starts_with(&format!("{name}/"));
        let ids: Vec<i32> = self.sessions.iter().filter(|s| inside(&s.folder)).map(|s| s.id).collect();
        let mut uids = Vec::new();
        for id in ids {
            uids.extend(self.session(id).map(|s| s.uid.clone()));
            self.remove(id)?;
        }
        let mut folders: Vec<String> = self.folders.iter().filter(|f| inside(f)).cloned().collect();
        folders.sort_by_key(|f| std::cmp::Reverse(f.len()));
        for folder in folders {
            // Only empty folders go. Files that do not belong to Zshell stay where they are.
            std::fs::remove_dir(self.sessions_dir().join(&folder)).map_err(|_| format!("The folder {folder} holds other files, so it was left there."))?;
            self.folders.retain(|f| *f != folder);
        }
        Ok(uids)
    }

    /// Renames or moves a folder. Both names are complete paths.
    pub fn move_folder(&mut self, old: &str, new: &str) -> Result<(), String> {
        if let Some(problem) = new.split('/').find_map(bad_name) {
            return Err(problem.into());
        }
        if new.starts_with(&format!("{old}/")) {
            return Err("A folder cannot move into itself.".into());
        }
        let dir = self.sessions_dir();
        if dir.join(new).exists() {
            return Err(format!("There is already a folder called {new}."));
        }
        if let Some(parent) = dir.join(new).parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::rename(dir.join(old), dir.join(new)).map_err(|e| format!("Could not move the folder: {e}"))?;
        let moved = |f: &str| match f.strip_prefix(old) {
            Some("") => new.to_string(),
            Some(rest) if rest.starts_with('/') => format!("{new}{rest}"),
            _ => f.to_string(),
        };
        self.folders.iter_mut().for_each(|f| *f = moved(f));
        self.add_known(new);
        self.sessions.iter_mut().for_each(|s| s.folder = moved(&s.folder));
        self.memory.closed_folders.iter_mut().for_each(|f| *f = moved(f));
        self.sort();
        Ok(())
    }

    fn save_toml(&self, path: PathBuf, value: &impl Serialize) -> Result<(), String> {
        let text = toml::to_string_pretty(value).map_err(|e| e.to_string())?;
        write_file(&path, &text).map_err(|e| format!("Could not save {}: {e}", path.display()))
    }

    pub fn save_preferences(&mut self, prefs: Values) -> Result<(), String> {
        if prefs == self.prefs {
            return Ok(());
        }
        let elsewhere = prefs.get("general.session-folder") != self.prefs.get("general.session-folder");
        self.prefs = prefs;
        self.save_toml(self.config.join("preferences.toml"), &self.prefs)?;
        if elsewhere {
            self.load();
        }
        Ok(())
    }

    pub fn save_commands(&self) -> Result<(), String> {
        self.save_toml(self.config.join("commands.toml"), &Commands { command: self.commands.clone() })
    }

    pub fn config_dir(&self) -> &Path { &self.config }
    pub fn state_dir(&self) -> &Path { &self.state }
    /// The file of a session.
    pub fn file_of(&self, s: &Session) -> PathBuf { self.sessions_dir().join(&s.folder).join(format!("{}.toml", s.name)) }

    pub fn save_extras(&self) -> Result<(), String> { self.save_toml(self.config.join("tools.toml"), &self.extras) }

    /// The names of the command sets, the first one without a name.
    pub fn command_sets(&self) -> Vec<String> {
        let mut all = vec![String::new()];
        for c in &self.commands { if !all.contains(&c.set) { all.push(c.set.clone()) } }
        all
    }

    pub fn save_schemes(&self) -> Result<(), String> {
        self.save_toml(self.config.join("schemes.toml"), &Schemes { scheme: self.schemes.clone() })
    }

    pub fn save_default(&mut self, values: Values) -> Result<(), String> {
        self.default = values;
        self.save_toml(self.config.join("default.toml"), &self.default)
    }

    pub fn save_memory(&self) {
        if let Err(e) = self.save_toml(self.state.join("memory.toml"), &self.memory) {
            eprintln!("{e}");
        }
    }

    pub fn used(&mut self, id: i32) {
        let Some(place) = self.session(id).map(Session::place) else { return };
        latest(&mut self.memory.recent, &place, 10);
        self.save_memory();
    }
}

impl Session {
    fn path_key(&self) -> (String, String) { (self.folder.clone(), self.name.clone()) }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A fresh folder below the build output that disappears afterwards.
    pub struct Temp(pub PathBuf);
    impl Temp {
        pub fn new(name: &str) -> Temp {
            let dir = std::env::temp_dir().join(format!("zshell-test-{name}-{}", new_uid()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Temp(dir)
        }
        pub fn store(&self) -> Store { Store::at(self.0.join("config"), self.0.join("state")) }
    }
    impl Drop for Temp {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    use crate::options::edit as change;

    fn read(pages: &[OptPage]) -> Values {
        let mut values = Values::default();
        values.read_session(pages);
        values
    }

    #[test]
    fn untouched_pages_save_nothing() {
        assert_eq!(read(&options::session(&Lists::default())), Values::default());
        let mut prefs = Values::default();
        prefs.read_preferences(&options::all_preferences());
        assert_eq!(prefs, Values::default());
    }

    #[test]
    fn saves_and_reads_back() {
        let temp = Temp::new("store");
        let mut store = temp.store();
        let pages = options::session(&Lists::default());
        change(&pages, "connection.host", |o| o.text = "example.net".into());
        change(&pages, "connection.reconnect-automatically", |o| o.on = true);
        change(&pages, "look.shape", |o| o.value = 1);
        change(&pages, "encryption.ciphers", |o| o.value = 1);
        change(&pages, "sign-in.password", |o| o.text = "hunter2".into());
        let mut s = Session::new("web", "Work/Lab");
        s.values = read(&pages);
        let id = store.save(s).unwrap();
        let text = std::fs::read_to_string(temp.0.join("config/sessions/Work/Lab/web.toml")).unwrap();
        assert!(!text.contains("hunter2"), "passwords stay out of files");
        assert!(text.contains("host = \"example.net\""), "{text}");

        let again = temp.store();
        let s = &again.sessions[0];
        assert_eq!((s.folder.as_str(), s.name.as_str()), ("Work/Lab", "web"));
        let r = s.values.session();
        assert_eq!(r.text("look.shape"), "Vertical Line");
        assert!(r.on("connection.reconnect-automatically"));
        assert_eq!(r.ticked("encryption.ciphers"), ["chacha20-poly1305"]);
        assert_eq!(r.text("connection.port"), "22", "falls back to the default");
        let pages = options::session(&Lists::default());
        s.values.apply(&pages);
        assert_eq!(read(&pages), s.values, "showing and saving changes nothing");
        assert_eq!(s.address(), "example.net");

        // Renaming moves the file and keeps the id for saved passwords.
        let mut renamed = store.session(id).unwrap().clone();
        let uid = renamed.uid.clone();
        renamed.name = "web-1".into();
        renamed.folder.clear();
        store.save(renamed).unwrap();
        let again = temp.store();
        assert_eq!(again.sessions.len(), 1);
        assert_eq!((again.sessions[0].place(), &again.sessions[0].uid), ("web-1".into(), &uid));
        let copy = store.duplicate(id).unwrap();
        assert_ne!(store.session(copy).unwrap().uid, uid);
        assert!(store.save(Session::new("web-1", "")).is_err(), "never overwrites another session");
        assert!(store.save(Session::new("../x", "")).is_err());
        store.add_folder("Work/Lab/Deep").unwrap();
        store.move_folder("Work/Lab", "Lab").unwrap();
        assert_eq!(store.folders, ["Lab", "Lab/Deep", "Work"]);
        assert!(store.move_folder("Lab", "Lab/Deep/x").is_err());
        store.remove(copy).unwrap();
        assert_eq!(temp.store().sessions.len(), 1);
        let mut inner = Session::new("inner", "Lab/Deep");
        inner.values.set("connection.host", "h");
        store.save(inner).unwrap();
        assert_eq!(store.remove_folder("Lab").unwrap().len(), 1);
        assert_eq!((temp.store().sessions.len(), temp.store().folders), (1, vec!["Work".to_string()]));
    }

    #[test]
    fn broken_files_are_kept() {
        let temp = Temp::new("broken");
        let file = temp.0.join("config/preferences.toml");
        write_file(&file, "[look\nwindow = 3").unwrap();
        let mut store = temp.store();
        assert_eq!(store.problems.len(), 1);
        let mut prefs = Values::default();
        prefs.set("look.window", "Dark");
        store.save_preferences(prefs).unwrap();
        assert!(std::fs::read_to_string(temp.0.join("config/preferences.toml.broken")).unwrap().contains("[look\n"));
        assert_eq!(temp.store().prefs.preferences().text("look.window"), "Dark");
    }

    #[test]
    fn wrong_types_fall_back() {
        let mut v = Values::default();
        v.set("connection.port", 7);
        assert_eq!(v.session().text("connection.port"), "22");
        v.set("terminal.scrollback", "many");
        assert_eq!(v.session().number("terminal.scrollback"), 10240.0);
    }
}

//! Lists the user keeps for all sessions: proxies, highlight sets, triggers, sign-in profiles and keys.

use super::*;
use crate::keymap::Key;
use crate::options::With;
use crate::store::{Extras, HighlightSet, KEY_ACTS, KeyEntry, Profile, ProxyEntry, TRIGGER_ACTS, Trigger, Word};
use dialogs::Chosen;

pub type Save<T> = Rc<dyn Fn(&Rc<App>, T) -> Result<(), String>>;
/// Opens the window for one entry, or for a new one.
pub type Edit<T> = Rc<dyn Fn(&Rc<App>, Option<T>, Save<T>)>;
/// The list inside of everything that is kept.
pub type Place<T> = Rc<dyn Fn(&mut Extras) -> Option<&mut Vec<T>>>;

/// How a list is shown and changed.
pub struct Kept<T: 'static> {
    pub title: String,
    pub columns: &'static [&'static str],
    pub widths: &'static [f32],
    pub note: &'static str,
    pub list: Place<T>,
    pub cells: fn(&T) -> Vec<String>,
    pub edit: Edit<T>,
    /// Buttons of its own, and what they do with the chosen entry.
    pub more: &'static [&'static str],
    pub act: fn(&Rc<App>, &str, &T),
    /// Where its passwords are filed.
    pub uid: fn(&T) -> &str,
}

pub fn rows(all: impl IntoIterator<Item = Vec<String>>) -> ModelRc<ToolRow> {
    model(all.into_iter().map(|cells| ToolRow { cells: texts(cells) }).collect())
}

/// What menus and keys can do, with the usual key: key, words, name of the command, number.
pub const COMMANDS: &[(&str, &str, &str, i32)] = &[
    ("Alt+N", "New session", "new", 0), ("Alt+O", "Open the list of sessions", "open", 0), ("Alt+P", "Session properties", "properties", 0),
    ("Alt+C", "Disconnect", "disconnect", 0), ("Ctrl+Shift+R", "Reconnect", "reconnect", 0), ("Ctrl+Alt+T", "New terminal", "shell", 0),
    ("Ctrl+Alt+F", "New file transfer", "files", 0), ("Ctrl+Alt+N", "New window", "window", 0), ("Alt+Shift+N", "New tab", "new-tab", 0),
    ("Ctrl+Shift+F4", "Close the tab", "close-tab", 0), ("Ctrl+Shift+T", "Show or hide the tabs", "", 0), ("Alt+1 to Alt+0", "Go to tab 1 to 10", "", 0),
    ("Alt+Left", "Previous tab", "go", -1), ("Alt+Right", "Next tab", "go", 1), ("Ctrl+Shift+Tab", "Next tab group", "next-group", 0),
    ("", "Duplicate the session", "duplicate", 0), ("", "Duplicate the SSH channel", "duplicate", 1), ("", "Rename the tab", "rename-tab", 0),
    ("", "Split beside", "split", 0), ("", "Split below", "split", 1), ("", "Arrange as tiles", "arrange", 0), ("", "Merge all tab groups", "arrange", 3),
    ("Ctrl+Shift+C", "Copy", "copy", 0), ("Ctrl+Shift+V", "Paste", "paste", 0), ("Alt+Insert", "Paste the selection", "paste-selection", 0),
    ("", "Select all", "select-all", 0), ("", "Select the screen", "select-screen", 0), ("Ctrl+Shift+F", "Find", "find", 0),
    ("Ctrl+Shift+L", "Clear the screen", "clear-screen", 0), ("Ctrl+Shift+B", "Clear the scrollback", "clear-history", 0), ("Ctrl+Shift+A", "Clear both", "clear-both", 0),
    ("", "Reset the terminal", "reset", 0), ("", "Send a break", "break", 0), ("Ctrl+Plus", "Larger text", "bigger", 0), ("Ctrl+Minus", "Smaller text", "smaller", 0),
    ("Ctrl+0", "Normal text size", "normal", 0), ("Shift+Page Up, Page Down", "Scroll back and forth", "", 0), ("Alt+M", "Session manager", "", 0),
    ("Alt+I", "Compose bar", "compose", 0), ("Alt+S", "Simple view", "", 0), ("Alt+A", "Always on top", "", 0), ("Alt+Enter", "Full screen", "full-screen", 0),
    ("", "Transparent window", "see-through", 0), ("", "Lock the screen", "lock", 0), ("", "Start logging", "log-start", 0), ("", "Stop logging", "log-stop", 0),
    ("", "Print the screen", "print", 0), ("", "Send a file with ZMODEM", "zmodem-send", 0), ("", "Run a script", "script-run", 0), ("", "Stop the script", "script-stop", 0),
    ("", "Options", "options", 0),
];

fn colors(name: &str) -> String { Some(name.trim()).filter(|n| scheme::color(n).is_some()).unwrap_or_default().to_string() }

/// Text of a small form.
fn field(pages: &[OptPage], key: &str) -> String { options::value(pages, key).trim().to_string() }
fn on(pages: &[OptPage], key: &str) -> bool { options::find(pages, key).and_then(|(o, i)| o.row_data(i)).is_some_and(|o| o.on) }

/// A name that no other entry has.
pub fn free(name: &str, before: Option<&str>, all: impl Iterator<Item = String>) -> Result<(), String> {
    if name.is_empty() { return Err("Give it a name.".into()) }
    if before != Some(name) && all.into_iter().any(|n| n == name) { return Err(format!("There is already one called {name}.")) }
    Ok(())
}

impl App {
    /// A window for one of the lists. With `chosen` it is there to pick one by its name, the first cell.
    pub fn keep<T: Clone + 'static>(self: &Rc<Self>, owner: Owner, kept: Kept<T>, chosen: Option<Chosen>) -> (Rc<ToolWindow>, u32) {
        let kept = Rc::new(kept);
        let read = { let kept = kept.clone(); move |a: &App| (kept.list)(&mut a.store.borrow_mut().extras).map(|l| l.clone()).unwrap_or_default() };
        let fill = {
            let (kept, read) = (kept.clone(), read.clone());
            move |a: &App, d: &ToolWindow, row: i32| {
                let all = read(a);
                d.set_rows(rows(all.iter().map(kept.cells)));
                d.set_current(row.min(all.len() as i32 - 1));
            }
        };
        let picks = chosen.is_some();
        let act = {
            let (kept, fill) = (kept.clone(), fill.clone());
            move |a: &Rc<App>, d: &ToolWindow, id: u32, name: &str, row: i32| {
                let (weak, at) = (d.as_weak(), row.max(0) as usize);
                let old = read(a).get(at).cloned();
                // Changes the list, saves it, and shows it again.
                let change = {
                    let (kept, fill) = (kept.clone(), fill.clone());
                    move |a: &Rc<App>, now: i32, work: &dyn Fn(&mut Vec<T>)| {
                        let done = {
                            let mut store = a.store.borrow_mut();
                            if let Some(list) = (kept.list)(&mut store.extras) { work(list) }
                            store.save_extras()
                        };
                        if let Some(d) = weak.upgrade() { fill(a, &d, now); d.set_notice(done.clone().err().unwrap_or_default().into()) }
                        a.extras_changed();
                        done
                    }
                };
                match (name, old) {
                    ("Add...", _) => (kept.edit)(a, None, Rc::new(move |a, new| change(a, i32::MAX, &|l| l.push(new.clone())))),
                    ("open", Some(old)) if picks => {
                        if let Some(f) = &chosen { f((kept.cells)(&old).first().map(String::as_str).unwrap_or_default()) }
                        a.close_sheet(id);
                    }
                    ("Edit..." | "open", Some(old)) => (kept.edit)(a, Some(old), Rc::new(move |a, new| change(a, row, &|l| if let Some(e) = l.get_mut(at) { *e = new.clone() }))),
                    ("Remove", Some(old)) => {
                        let uid = (kept.uid)(&old).to_string();
                        if !uid.is_empty() { a.wait_for(async move { secrets::forget(&uid).await }, |_, _| {}) }
                        let _ = change(a, row, &|l| if at < l.len() { l.remove(at); });
                    }
                    ("Move Up", Some(_)) if at > 0 => { let _ = change(a, row - 1, &|l| l.swap(at, at - 1)); }
                    ("Move Down", Some(_)) => { let _ = change(a, row + 1, &|l| if at + 1 < l.len() { l.swap(at, at + 1) }); }
                    (name, Some(old)) if kept.more.contains(&name) => (kept.act)(a, name, &old),
                    _ => {}
                }
            }
        };
        let actions = [&["Add...", "Edit...", "Remove", "", "Move Up", "Move Down"][..], if kept.more.is_empty() { &[] } else { &[""] }, kept.more].concat();
        let d = self.tool(owner, &kept.title, kept.columns, kept.widths, &actions, 1, act);
        d.set_note(kept.note.into());
        fill(self, &d, -1);
        let id = self.sheets.borrow().last().map_or(0, |s| s.id);
        if picks {
            d.set_feet(options::list(&["OK", "Cancel"]));
            let weak = d.as_weak();
            d.on_foot(move |n| if let (Some(a), Some(d)) = (app(), weak.upgrade()) {
                if n == 0 && d.get_current() >= 0 { d.invoke_act("open".into(), d.get_current()) } else { a.close_sheet(id) }
            });
        }
        (d, id)
    }

    /// Puts changed highlights, triggers and keys into effect.
    fn extras_changed(self: &Rc<Self>) { self.restyle() }

    /// Saves a password in the keyring, unless the field was left empty.
    fn keep_secret(self: &Rc<Self>, owner: Owner, pages: &[OptPage], key: &str, what: &'static str, uid: &str, name: &str) {
        let secret = Zeroizing::new(options::value(pages, key).to_string());
        if secret.is_empty() { return }
        let (uid, name) = (uid.to_string(), name.to_string());
        self.wait_for(async move { secrets::set(&uid, what, &name, &secret).await }, move |a, done| if let Err(e) = done { a.say(owner, &format!("The password was not saved. {e}")) });
    }

    pub fn proxies(self: &Rc<Self>, owner: Owner, chosen: Option<Chosen>) {
        let edit = move |a: &Rc<App>, old: Option<ProxyEntry>, save: Save<ProxyEntry>| {
            let before = old.as_ref().map(|o| o.name.clone());
            let old = old.unwrap_or(ProxyEntry { uid: store::new_uid(), kind: "SOCKS5".into(), port: 1080, ..Default::default() });
            let kinds: Vec<&str> = net::KINDS.iter().map(|k| k.0).collect();
            // Sessions that can be a jump host, by their ids.
            let (sessions, others): (Vec<(String, String)>, Vec<String>) = {
                let store = a.store.borrow();
                (store.sessions.iter().filter(|s| s.protocol() == "SSH").map(|s| (s.uid.clone(), s.place())).collect(),
                    store.extras.proxy.iter().map(|p| p.name.clone()).filter(|n| Some(n) != before.as_ref()).collect())
            };
            let places: Vec<&str> = sessions.iter().map(|s| s.1.as_str()).collect();
            let mut next = options::own("next", "Next Proxy:", options::DIRECT, &others).button("Browse...");
            options::choose(&mut next, &old.next);
            let opts = vec![
                options::text("name", "Name:", &old.name),
                options::menu("kind", "Type:", &kinds).at(kinds.iter().position(|k| *k == old.kind).unwrap_or(2) as i32),
                options::text("host", "Host:", &old.host),
                options::number("port", "Port:", &old.port.to_string(), ""),
                options::text("user", "User Name:", &old.user),
                options::secret("password", "Password:"),
                options::check("saved", "Use a saved session for the jump host", !old.session.is_empty()),
                options::menu("session", "Session:", &places).at(sessions.iter().position(|s| s.0 == old.session).unwrap_or(0) as i32).needs(1),
                next,
                options::words("The password goes into the keyring of your desktop. Leave it empty to keep the old one."),
            ];
            let was = old.clone();
            let d = a.form(owner, "Proxy Settings", opts, "OK", move |a, pages, _, _| {
                let jump = net::kind(&field(pages, "kind")) == net::Kind::Jump;
                let place = field(pages, "session");
                let session = (jump && on(pages, "saved")).then(|| sessions.iter().find(|s| s.1 == place).map(|s| s.0.clone()).ok_or("There is no saved SSH session yet.")).transpose()?;
                let new = ProxyEntry {
                    name: field(pages, "name"), uid: was.uid.clone(), kind: field(pages, "kind"), host: field(pages, "host"),
                    port: field(pages, "port").parse().ok().filter(|p| *p > 0).ok_or("The port has to be a number from 1 to 65535.")?, user: field(pages, "user"),
                    session: session.unwrap_or_default(), next: Some(field(pages, "next")).filter(|n| jump && n != options::DIRECT).unwrap_or_default(),
                };
                if new.name == options::DIRECT { return Err("Give it another name.".into()) }
                {
                    let store = a.store.borrow();
                    free(&new.name, before.as_deref(), store.extras.proxy.iter().map(|p| p.name.clone()))?;
                    // The list must come to an end.
                    let mut at = new.next.clone();
                    for _ in 0..=store.extras.proxy.len() {
                        if at == new.name || Some(&at) == before.as_ref() { return Err("The next proxies lead back to this one.".into()) }
                        at = store.extras.proxy.iter().find(|p| p.name == at).map(|p| p.next.clone()).unwrap_or_default();
                    }
                }
                if new.host.is_empty() && new.session.is_empty() { return Err("Fill in the host.".into()) }
                a.keep_secret(owner, pages, "password", secrets::PASSWORD, &new.uid, &new.name);
                let renamed = before.as_ref().filter(|b| **b != new.name).map(|b| (b.clone(), new.name.clone()));
                save(a, new)?;
                if let Some((old, new)) = renamed { a.store.borrow_mut().proxy_renamed(&old, &new)? }
                Ok(true)
            });
            let pages = vec![OptPage { opts: d.get_opts(), ..Default::default() }];
            // Only what the type needs can be filled in, and the usual port comes along with it.
            let fit = move |pages: &[OptPage]| {
                let kind = field(pages, "kind");
                let jump = net::kind(&kind) == net::Kind::Jump;
                let saved = jump && on(pages, "saved");
                for (key, off) in [("host", saved), ("port", saved), ("user", saved), ("password", saved), ("saved", !jump), ("session", !saved), ("next", !jump)] {
                    if options::find(pages, key).and_then(|(o, i)| o.row_data(i)).is_some_and(|o| o.later != off) { options::edit(pages, key, |o| o.later = off) }
                }
            };
            fit(&pages);
            let shared = pages.clone();
            on!(d.page(), on_changed, |_a, key| {
                if key == "kind" {
                    let (port, usual) = (field(&shared, "port"), net::KINDS.iter().find(|k| k.0 == field(&shared, "kind")).map_or(1080, |k| k.2));
                    if port.is_empty() || net::KINDS.iter().any(|k| k.2.to_string() == port) { options::edit(&shared, "port", |o| o.text = usual.to_string().into()) }
                }
                if key == "kind" || key == "saved" { fit(&shared) }
            });
            on!(d.page(), on_press, |a, key, _which, _row| if key == "next" {
                let all = pages.clone();
                a.proxies(owner, Some(Rc::new(move |name| options::edit(&all, "next", |o| options::choose(o, name)))));
            });
        };
        let _ = self.keep(owner, Kept {
            title: "Proxy List".into(), columns: &["Name", "Type", "Host", "Port", "User Name", "Next Proxy"], widths: &[78.0, 98.0, 112.0, 42.0, 72.0, 74.0],
            note: "Proxies and jump hosts between this computer and the servers. Choose one in the session properties under Proxy.",
            list: Rc::new(|x| Some(&mut x.proxy)), cells: |p| {
                let next = if p.next.is_empty() { options::DIRECT.to_string() } else { p.next.clone() };
                if p.session.is_empty() { return vec![p.name.clone(), p.kind.clone(), p.host.clone(), p.port.to_string(), p.user.clone(), next] }
                let place = app().and_then(|a| a.store.borrow().by_uid(&p.session).map(|s| format!("Session {}", s.place()))).unwrap_or_else(|| "(its session is gone)".into());
                vec![p.name.clone(), p.kind.clone(), place, String::new(), String::new(), next]
            },
            edit: Rc::new(edit), more: &[], act: |_, _, _| {}, uid: |p| &p.uid,
        }, chosen);
    }

    pub fn profiles(self: &Rc<Self>, owner: Owner, chosen: Option<Chosen>) {
        let edit = move |a: &Rc<App>, old: Option<Profile>, save: Save<Profile>| {
            let before = old.as_ref().map(|o| o.name.clone());
            let old = old.unwrap_or(Profile { uid: store::new_uid(), ..Default::default() });
            let lists = a.lists();
            let mut order = options::order("methods", "Method:", &options::METHODS, 7);
            if !old.methods.is_empty() { options::set_ticks(&mut order, &old.methods) }
            let mut key = options::own("key", "User Key:", options::ANY_KEY, &lists.keys);
            if !old.key.is_empty() { options::choose(&mut key, &old.key) }
            let opts = vec![
                options::text("name", "Name:", &old.name), options::text("user", "User Name:", &old.user), options::secret("password", "Password:"),
                Opt { tall: 4, actions: options::list(&["Move Up", "Move Down"]), ..order },
                key, options::text("key-file", "Other key file:", &old.key_file).button("..."), options::secret("key-password", "Passphrase:"),
                options::words("Passwords go into the keyring of your desktop. Leave them empty to keep the old ones."),
            ];
            a.form(owner, "Authentication Profile", opts, "OK", move |a, pages, _, _| {
                let methods = options::find(pages, "methods").and_then(|(o, i)| o.row_data(i)).map(|o| options::ticks_of(&o)).unwrap_or_default();
                let key = Some(field(pages, "key")).filter(|k| k != options::ANY_KEY).unwrap_or_default();
                let new = Profile { name: field(pages, "name"), uid: old.uid.clone(), user: field(pages, "user"), key, key_file: field(pages, "key-file"), methods };
                free(&new.name, before.as_deref(), a.store.borrow().extras.profile.iter().map(|p| p.name.clone()))?;
                a.keep_secret(owner, pages, "password", secrets::PASSWORD, &new.uid, &new.name);
                a.keep_secret(owner, pages, "key-password", secrets::KEY_PASSWORD, &new.uid, &new.name);
                save(a, new)?;
                Ok(true)
            });
        };
        let _ = self.keep(owner, Kept {
            title: "Authentication Profiles".into(), columns: &["Name", "User", "Key", "Methods"], widths: &[110.0, 90.0, 110.0, 170.0],
            note: "One way to sign in, for several sessions. Choose it in the session properties under Authentication.",
            list: Rc::new(|x| Some(&mut x.profile)), cells: |p| vec![p.name.clone(), p.user.clone(), if p.key_file.is_empty() { p.key.clone() } else { p.key_file.clone() }, p.methods.join(", ")],
            edit: Rc::new(edit), more: &[], act: |_, _, _| {}, uid: |p| &p.uid,
        }, chosen);
    }

    pub fn highlight_sets(self: &Rc<Self>, chosen: Option<Chosen>) {
        const ME: Owner = Owner::Shell;
        let edit = |a: &Rc<App>, old: Option<HighlightSet>, save: Save<HighlightSet>| {
            let before = old.as_ref().map(|o| o.name.clone());
            let old = old.unwrap_or_default();
            a.prompt(ME, "Highlight Set", "Name:", &old.name.clone(), "The words of the set are behind the button Words.", move |a, name| {
                free(name, before.as_deref(), a.store.borrow().extras.highlight.iter().map(|p| p.name.clone()))?;
                save(a, HighlightSet { name: name.into(), ..old.clone() })
            });
        };
        let _ = self.keep(ME, Kept {
            title: "Highlight Sets".into(), columns: &["Name", "Words"], widths: &[140.0, 280.0], note: "Words of a set stand out in the terminals of the sessions that use it.",
            list: Rc::new(|x| Some(&mut x.highlight)), cells: |s| vec![s.name.clone(), s.word.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(", ")],
            edit: Rc::new(edit), more: &["Words...", "Use in This Session"],
            act: |a, name, set| if name == "Words..." { a.words(&set.name) } else { a.use_highlight(&set.name) },
            uid: |_| "",
        }, chosen);
    }

    fn use_highlight(self: &Rc<Self>, name: &str) {
        if self.change_current("highlights.highlight-set", name) { self.say(Owner::Shell, &format!("This session uses {name} now.")) }
    }

    /// The words of one highlight set.
    fn words(self: &Rc<Self>, set: &str) {
        const ME: Owner = Owner::Shell;
        let edit = |a: &Rc<App>, old: Option<Word>, save: Save<Word>| {
            let old = old.unwrap_or(Word { color: "#ff5555".into(), bold: true, ..Default::default() });
            let opts = vec![
                options::text("text", "Keyword:", &old.text), options::check("regex", "Regular expression", old.regex), options::check("case", "Match upper and lower case", old.case),
                options::text("color", "Text Color:", &old.color), options::text("back", "Background:", &old.back).beside(),
                options::check("bold", "Bold", old.bold), options::check("italic", "Italic", old.italic).beside(),
                options::check("underline", "Underline", old.underline), options::check("strike", "Strikethrough", old.strike).beside(),
                options::words("Colors look like #ff5555. An empty field leaves the color as it is."), options::check("off", "Switched off", old.off),
            ];
            a.form(ME, "Highlight Keyword", opts, "OK", move |a, pages, _, _| {
                let new = Word {
                    text: options::value(pages, "text").to_string(), regex: on(pages, "regex"), case: on(pages, "case"), color: colors(&field(pages, "color")), back: colors(&field(pages, "back")),
                    bold: on(pages, "bold"), italic: on(pages, "italic"), underline: on(pages, "underline"), strike: on(pages, "strike"), off: on(pages, "off"),
                };
                if new.text.is_empty() { return Err("Fill in the keyword.".into()) }
                plan::pattern(&new.text, new.regex, new.case).map_err(|e| format!("The expression is not right: {e}"))?;
                save(a, new)?;
                Ok(true)
            });
        };
        let name = set.to_string();
        let _ = self.keep(ME, Kept {
            title: format!("Words of {set}"), columns: &["Keyword", "Color", "Background", "Style", "On"], widths: &[160.0, 70.0, 80.0, 90.0, 40.0], note: "Where two words overlap, the lower one wins.",
            list: Rc::new(move |x| x.highlight.iter_mut().find(|s| s.name == name).map(|s| &mut s.word)),
            cells: |w| {
                let style = [(w.bold, "Bold"), (w.italic, "Italic"), (w.underline, "Underline"), (w.strike, "Strike")];
                vec![w.text.clone(), w.color.clone(), w.back.clone(), style.iter().filter(|s| s.0).map(|s| s.1).collect::<Vec<_>>().join(", "), if w.off { "No" } else { "Yes" }.into()]
            },
            edit: Rc::new(edit), more: &[], act: |_, _, _| {}, uid: |_| "",
        }, None);
    }

    pub fn triggers(self: &Rc<Self>) {
        const ME: Owner = Owner::Shell;
        let edit = |a: &Rc<App>, old: Option<Trigger>, save: Save<Trigger>| {
            let old = old.unwrap_or(Trigger { act: TRIGGER_ACTS[0].into(), ..Default::default() });
            let opts = vec![
                options::text("name", "Name:", &old.name), options::text("text", "Wait for:", &old.text),
                options::check("regex", "Regular expression", old.regex), options::check("case", "Match upper and lower case", old.case),
                options::text("sessions", "Sessions:", &old.sessions), options::words("Names of sessions, separated by commas. * stands for any text. Empty for all sessions."),
                options::menu("act", "Then:", &TRIGGER_ACTS).at(TRIGGER_ACTS.iter().position(|t| *t == old.act).unwrap_or(0) as i32), options::text("value", "With:", &old.value),
                options::words("The text to send or show (\\n is Enter), or the script or program to start. $0 stands for the text that was found."), options::check("off", "Switched off", old.off),
            ];
            a.form(ME, "Trigger", opts, "OK", move |a, pages, _, _| {
                let new = Trigger {
                    name: field(pages, "name"), text: options::value(pages, "text").to_string(), regex: on(pages, "regex"), case: on(pages, "case"), sessions: field(pages, "sessions"),
                    act: field(pages, "act"), value: options::value(pages, "value").to_string(), off: on(pages, "off"),
                };
                if new.text.is_empty() { return Err("Fill in the text to wait for.".into()) }
                plan::pattern(&new.text, new.regex, new.case).map_err(|e| format!("The expression is not right: {e}"))?;
                save(a, if new.name.is_empty() { Trigger { name: new.text.clone(), ..new } } else { new })?;
                Ok(true)
            });
        };
        let _ = self.keep(ME, Kept {
            title: "Triggers".into(), columns: &["Name", "Wait for", "Then", "With", "On"], widths: &[100.0, 120.0, 100.0, 110.0, 40.0], note: "Does something as soon as a text appears in a terminal.",
            list: Rc::new(|x| Some(&mut x.trigger)), cells: |t| vec![t.name.clone(), t.text.clone(), t.act.clone(), t.value.clone(), if t.off { "No" } else { "Yes" }.into()],
            edit: Rc::new(edit), more: &[], act: |_, _, _| {}, uid: |_| "",
        }, None);
    }

    /// A trigger found its text in this pane.
    pub fn triggered(self: &Rc<Self>, pane: i32, screen: &Arc<screen::Screen>, trigger: &Trigger, found: &str) {
        let value = trigger.value.replace("$0", found);
        match trigger.act.as_str() {
            "Show a message" => self.tell(Owner::Shell, 2, if value.is_empty() { found } else { &value }, &format!("Trigger {}", trigger.name)),
            "Ring the bell" => { self.runtime.spawn(os::bell()); },
            "Run a script" => self.run_script(pane, &store::expand(&trigger.value), ""),
            "Start a program" => self.launch(Owner::Shell, &value, ""),
            "Disconnect" => screen.tell(screen::ToLink::Disconnect),
            _ => screen.send(ssh::unescape(&value)),
        }
    }

    // --- finding text in every tab

    pub fn find_everywhere(self: &Rc<Self>) {
        const ME: Owner = Owner::Shell;
        let ui = self.ui.global::<Ui>();
        let opts = vec![
            options::text("text", "Find:", &ui.get_search()), options::check("case", "Match case", ui.get_search_case()), options::check("regex", "Regular expression", ui.get_search_regex()),
        ];
        self.form(ME, "Find in All Tabs", opts, "Find", |a, pages, _, _| {
            let text = options::value(pages, "text").to_string();
            if text.is_empty() { return Err("Fill in the text to look for.".into()) }
            let (is_regex, case) = (on(pages, "regex"), on(pages, "case"));
            let regex = plan::pattern(&text, is_regex, case).map_err(|e| format!("The expression is not right: {e}"))?;
            let all: Vec<_> = a.shell.borrow().terminals().into_iter().flat_map(|(pane, name, screen)| screen.lines_with(&regex, 500).into_iter().map(move |(line, words)| (pane, name.clone(), line, words))).collect();
            if all.is_empty() { return Err("Not found in any tab.".into()) }
            a.remember(|m| store::latest(&mut m.searched, &text, 30));
            a.refresh_history();
            later(move |a| a.show_found(&text, is_regex, case, all));
            Ok(true)
        });
    }

    fn show_found(self: &Rc<Self>, text: &str, regex: bool, case: bool, all: Vec<(i32, String, usize, String)>) {
        let rows_ = table(all.iter().map(|(_, tab, line, words)| [tab.clone(), line.to_string(), words.clone()]));
        let (n, what) = (all.len(), text.to_string());
        let act = move |a: &Rc<App>, _: &ToolWindow, id: u32, _: &str, row: i32| {
            let Some((pane, _, line, _)) = all.get(row.max(0) as usize) else { return };
            a.close_sheet(id);
            a.show_pane(*pane);
            let Some(screen) = a.shell.borrow().pane(*pane).map(|p| p.screen.clone()) else { return };
            screen.show_line(*line);
            let _ = screen.mark_all(Some((&what, regex, case)));
        };
        let d = self.tool(Owner::Shell, "Find in All Tabs", &["Tab", "Line", "Text"], &[110.0, 50.0, 330.0], &["Go to"], 0, act);
        d.set_note(if n == 1 { "One line has this text.".into() } else { format!("{n} lines have this text.").into() });
        d.set_rows(rows_);
    }

    // --- keys

    pub fn keys_window(self: &Rc<Self>) {
        const ME: Owner = Owner::Shell;
        let edit = |a: &Rc<App>, old: Option<KeyEntry>, save: Save<KeyEntry>| {
            let before = old.as_ref().map(|k| k.key.clone());
            let old = old.unwrap_or(KeyEntry { act: KEY_ACTS[0].into(), ..Default::default() });
            let menus: Vec<&str> = COMMANDS.iter().filter(|c| !c.2.is_empty()).map(|c| c.1).collect();
            let now = menus.iter().position(|m| *m == old.value).unwrap_or(0) as i32;
            let opts = vec![
                options::text("key", "Key:", &old.key), options::words("Write it like Ctrl+Shift+F5, Alt+Page Up or Ctrl+K."),
                options::menu("act", "Type:", &KEY_ACTS).at(KEY_ACTS.iter().position(|k| *k == old.act).unwrap_or(0) as i32),
                options::menu("menu", "Command:", &menus).at(now), options::text("value", "Text or file:", if old.act == KEY_ACTS[0] { "" } else { &old.value }),
                options::words("The text to send (\\n is Enter, \\e is Escape), the label of a quick command, or the file of a script."),
            ];
            a.form(ME, "Key", opts, "OK", move |a, pages, _, _| {
                let key = Key::parse(&field(pages, "key")).ok_or("This key is not known. Write it like Ctrl+Shift+F5.")?;
                if key.is_plain() { return Err("This key is needed for typing. Add Ctrl or Alt to it.".into()) }
                let act = field(pages, "act");
                let value = if act == KEY_ACTS[0] { field(pages, "menu") } else { options::value(pages, "value").to_string() };
                if act != KEY_ACTS[4] && value.is_empty() { return Err("Fill in the text or file.".into()) }
                let key = key.to_string();
                if before.as_ref() != Some(&key) && a.store.borrow().extras.key.iter().any(|k| k.key == key) { return Err(format!("{key} is in the list already.")) }
                save(a, KeyEntry { key, act, value })?;
                Ok(true)
            });
        };
        let (d, id) = self.keep(ME, Kept {
            title: "Key Mapping".into(), columns: &["Key", "Type", "Does"], widths: &[130.0, 130.0, 200.0],
            note: "Your own keys come first, also before the keys of the menus. Usual Keys shows those.",
            list: Rc::new(|x| Some(&mut x.key)), cells: |k| vec![k.key.clone(), k.act.clone(), k.value.clone()],
            edit: Rc::new(edit), more: &[], act: |_, _, _| {}, uid: |_| "",
        }, None);
        d.set_feet(options::list(&["Close", "Usual Keys..."]));
        d.on_foot(move |n| if let Some(a) = app() { if n == 0 { a.close_sheet(id) } else { a.usual_keys() } });
    }

    pub fn usual_keys(self: &Rc<Self>) {
        let d = self.tool(Owner::Shell, "Usual Keys", &["Key", "Action"], &[190.0, 300.0], &[], 0, |_, _, _, _, _| {});
        d.set_note("Alt with another key goes to the terminal. To send these too, tick \"Use the left Alt key as Meta key\" in the session properties under Terminal, Keyboard.".into());
        d.set_rows(table(COMMANDS.iter().filter(|c| !c.0.is_empty()).map(|(k, words, ..)| [k.to_string(), words.to_string()])));
    }

    /// Does what the user chose for this key. False if that is nothing.
    pub fn mapped(self: &Rc<Self>, key: &Key) -> bool {
        if self.ui.global::<Ui>().get_blocked() { return false }
        let Some(entry) = self.store.borrow().extras.key.iter().find(|k| Key::parse(&k.key).as_ref() == Some(key)).cloned() else { return false };
        let key = key.clone();
        // Not in the middle of handling the key.
        later(move |a| a.do_mapped(&key, &entry));
        true
    }

    fn do_mapped(self: &Rc<Self>, key: &Key, entry: &KeyEntry) {
        match KEY_ACTS.iter().position(|k| *k == entry.act) {
            Some(0) => if let Some((.., act, n)) = COMMANDS.iter().find(|c| c.1 == entry.value) { self.act(act, *n) },
            Some(2) => {
                let command = self.store.borrow().commands.iter().find(|c| c.name == entry.value).cloned();
                match command { Some(c) => self.send(&c.text, 0, c.enter), None => self.say(Owner::Shell, &format!("There is no quick command {}.", entry.value)) }
            }
            Some(3) => { let pane = self.focused_pane(); self.run_script(pane, &store::expand(&entry.value), "") }
            // The key goes on its way, but not to the menus.
            Some(4) => self.to_terminal(key),
            _ => self.send_raw(&ssh::unescape(&entry.value)),
        }
    }
}

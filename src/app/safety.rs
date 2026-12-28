//! Keeping others out: the master password, locking the windows, locked tabs, and the keys of the agent.

use super::*;
use russh::keys::agent::client::{AgentClient, AgentStream};

/// The windows show nothing until this password is given.
pub enum Lock { Master, Own(vault::Print) }

impl App {
    // --- the master password

    /// Asks for the master password, for a connection that needs a saved one. `done` runs in any case.
    pub fn ask_master(self: &Rc<Self>, done: tokio::sync::oneshot::Sender<()>) {
        // The window that is open, and the one in use if both are.
        let owner = if self.open[0].get() && !(self.open[1].get() && window::has_keyboard(self.files.window())) { Owner::Shell } else { Owner::Files };
        let opts = vec![options::words("The saved passwords are locked. Zshell asks for this once each time it runs."), options::secret("password", "Master Password:")];
        let done = Rc::new(RefCell::new(Some(done)));
        let d = self.form(owner, "Master Password", opts, "OK", move |a, pages, d, id| {
            let password = Zeroizing::new(options::value(pages, "password").to_string());
            let (weak, done) = (d.as_weak(), done.clone());
            a.wait_for(async move { tokio::task::spawn_blocking(move || vault::open(&password)).await }, move |a, right| if right.unwrap_or_default() {
                if let Some(done) = done.borrow_mut().take() { let _ = done.send(()); }
                a.close_sheet(id);
            } else if let Some(d) = weak.upgrade() { d.set_notice("This is not the master password.".into()) });
            Ok(false)
        });
        drop(d);
    }

    pub fn master_window(self: &Rc<Self>, owner: Owner) {
        let has = vault::is_set();
        let mut opts = vec![options::words(if has {
            "All saved passwords are locked with it. Leave the new one empty to go on without."
        } else {
            "Locks all saved passwords once more, beside the keyring of the desktop. If you forget it, the saved passwords are lost."
        })];
        if has { opts.push(options::secret("old", "Current:")) }
        opts.extend([options::secret("new", "New:"), options::secret("again", "Again:")]);
        self.form(owner, "Master Password", opts, "OK", move |a, pages, d, id| {
            let text = |key: &str| Zeroizing::new(options::value(pages, key).to_string());
            let (old, new) = (text("old"), text("new"));
            if *new != *text("again") { return Err("The two new passwords are not the same.".into()) }
            if !has && new.is_empty() { return Err("Fill in a password.".into()) }
            let work = async move {
                if has && !tokio::task::spawn_blocking(move || vault::open(&old)).await.unwrap_or_default() { return Err("The current password is not right.".to_string()) }
                let gone = new.is_empty();
                secrets::change_master((!gone).then_some(new)).await.map(|()| gone)
            };
            let weak = d.as_weak();
            d.set_notice("One moment...".into());
            a.wait_for(work, move |a, done| match done {
                Ok(gone) => { a.close_sheet(id); a.say(owner, if gone { "There is no master password any more." } else { "The master password is set." }) }
                Err(e) => if let Some(d) = weak.upgrade() { d.set_notice(e.into()) },
            });
            Ok(false)
        });
    }

    // --- locking the windows

    pub fn is_locked(&self) -> bool { self.lock.borrow().is_some() }

    /// Hides everything until a password is given.
    pub fn lock_screen(self: &Rc<Self>, owner: Owner) {
        if self.is_locked() { return }
        if vault::is_set() { return self.lock_with(Lock::Master) }
        let opts = vec![options::words("The connections stay open. This password shows them again."), options::secret("new", "Password:"), options::secret("again", "Again:")];
        self.form(owner, "Lock Screen", opts, "Lock", |a, pages, _, id| {
            let new = Zeroizing::new(options::value(pages, "new").to_string());
            if new.is_empty() { return Err("Fill in a password.".into()) }
            if *new != *options::value(pages, "again") { return Err("The two passwords are not the same.".into()) }
            a.wait_for(async move { tokio::task::spawn_blocking(move || vault::Print::new(&new)).await }, move |a, print| {
                a.close_sheet(id);
                if let Ok(Ok(p)) = print { a.lock_with(Lock::Own(p)) }
            });
            Ok(false)
        });
    }

    fn lock_with(self: &Rc<Self>, how: Lock) {
        // Dialogs could show or change something.
        loop {
            // The list must be free again before the window goes.
            let Some(id) = self.sheets.borrow().last().map(|s| s.id) else { break };
            self.leave_sheet(id);
        }
        *self.lock.borrow_mut() = Some(how);
        self.show_lock(true, "");
    }

    fn show_lock(&self, on: bool, note: &str) {
        let (u, f) = (self.ui.global::<Ui>(), self.files.global::<Fui>());
        u.set_locked(on);
        f.set_locked(on);
        u.set_blocked(on);
        f.set_blocked(on);
        u.set_lock_note(note.into());
        f.set_lock_note(note.into());
    }

    pub fn unlock(self: &Rc<Self>, password: &str) {
        let password = Zeroizing::new(password.to_string());
        let Some(lock) = self.lock.borrow_mut().take() else { return };
        self.show_lock(true, "One moment...");
        // Nobody else may think it is open while the password is looked at.
        *self.lock.borrow_mut() = Some(Lock::Master);
        let work = async move { tokio::task::spawn_blocking(move || {
            let right = match &lock { Lock::Master => vault::open(&password), Lock::Own(p) => p.is(&password) };
            (right, lock)
        }).await };
        self.wait_for(work, |a, end| {
            let Ok((right, lock)) = end else { return };
            if !right {
                *a.lock.borrow_mut() = Some(lock);
                return a.show_lock(true, "This is not the password.");
            }
            *a.lock.borrow_mut() = None;
            window::touch();
            a.show_lock(false, "");
            // Something may have asked a question in the meantime.
            for owner in [Owner::Shell, Owner::Files] { if a.sheets.borrow().iter().any(|s| s.owner == owner) { a.block(owner, true) } }
            let (u, f) = (a.ui.global::<Ui>(), a.files.global::<Fui>());
            u.set_grab(u.get_grab() + 1);
            f.set_grab(f.get_grab() + 1);
        });
    }

    /// Locks the windows after a while without input, if the user wants that.
    pub fn tick_lock(self: &Rc<Self>) {
        let after = self.prefs(|p| p.on("safety.lock-by-itself").then(|| p.number("safety.after").max(1.0)));
        if let Some(minutes) = after && !self.is_locked() && vault::is_set() && window::quiet_for().as_secs_f64() > minutes * 60.0 { self.lock_with(Lock::Master) }
    }

    // --- the agent

    /// The keys the agent of the desktop holds.
    pub fn agent_window(self: &Rc<Self>, owner: Owner) {
        fn fill(a: &Rc<App>, d: slint::Weak<ToolWindow>, held: Held) {
            a.wait_for(agent_keys(), move |_, found| {
                let Some(d) = d.upgrade() else { return };
                let (all, note) = match found { Ok(all) => (all, String::new()), Err(e) => (vec![], e) };
                d.set_rows(table(all.iter().map(|k| [k.comment().to_string(), known::kind_name(k.algorithm().as_str()), k.fingerprint(russh::keys::HashAlg::Sha256).to_string()])));
                d.set_current(-1);
                if !note.is_empty() { d.set_notice(note.into()) }
                *held.borrow_mut() = all;
            });
        }
        type Held = Rc<RefCell<Vec<russh::keys::PublicKey>>>;
        let held: Held = Rc::default();
        let keys = held.clone();
        let act = move |a: &Rc<App>, d: &ToolWindow, _: u32, name: &str, row: i32| {
            let (weak, held) = (d.as_weak(), keys.clone());
            let key = keys.borrow().get(row.max(0) as usize).cloned();
            let after = move |a: &Rc<App>, done: Result<(), String>| { if let Some(d) = weak.upgrade() { d.set_notice(done.err().unwrap_or_default().into()) } fill(a, weak.clone(), held.clone()) };
            match (name, key) {
                ("Add...", _) => a.user_keys(owner, Some(Rc::new(move |name| if let Some(a) = app() { a.add_to_agent(owner, &store::home().join(".ssh").join(name), after.clone()) }))),
                ("Remove All", _) => a.wait_for(async { agent().await?.remove_all_identities().await.map_err(|e| e.to_string()) }, after),
                ("Remove", Some(key)) => a.wait_for(async move { agent().await?.remove_identity(&key).await.map_err(|e| e.to_string()) }, after),
                ("Copy Public Key", Some(key)) => { a.clip.borrow_mut().set(key.to_openssh().unwrap_or_default(), false); d.set_notice("Copied.".into()) }
                _ => {}
            }
        };
        let d = self.tool(owner, "Agent", &["Comment", "Type", "Fingerprint"], &[130.0, 70.0, 280.0], &["Add...", "Remove All", "", "Remove", "Copy Public Key"], 2, act);
        d.set_note("Keys in the SSH agent of the desktop. They work without asking for their passphrase, until you sign out.".into());
        fill(self, d.as_weak(), held);
    }

    fn add_to_agent(self: &Rc<Self>, owner: Owner, path: &std::path::Path, then: impl Fn(&Rc<App>, Result<(), String>) + Clone + 'static) {
        let add = |path: std::path::PathBuf, word: Option<Zeroizing<String>>| async move {
            let key = russh::keys::load_secret_key(&path, word.as_ref().map(|w| w.as_str())).map_err(|_| if word.is_some() { "This passphrase does not open the key." } else { "The key could not be read." }.to_string())?;
            agent().await?.add_identity(&key, &[]).await.map(drop).map_err(|e| e.to_string())
        };
        let path = path.to_path_buf();
        if !keys::locked(&path) { return self.wait_for(add(path, None), then) }
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.form(owner, "Passphrase", vec![options::words(&format!("{name} is locked.")), options::secret("word", "Passphrase:")], "OK", move |a, pages, d, id| {
            let word = Zeroizing::new(options::value(pages, "word").to_string());
            let (weak, then) = (d.as_weak(), then.clone());
            a.wait_for(add(path.clone(), Some(word)), move |a, done| match done {
                Err(e) if e.starts_with("This passphrase") => if let Some(d) = weak.upgrade() { d.set_notice(e.into()) },
                done => { a.close_sheet(id); then(a, done) }
            });
            Ok(false)
        });
    }
}

async fn agent() -> Result<AgentClient<Box<dyn AgentStream + Send + Unpin>>, String> { os::agent::client().await.ok_or_else(|| os::agent::MISSING.into()) }

async fn agent_keys() -> Result<Vec<russh::keys::PublicKey>, String> {
    let all = agent().await?.request_identities().await.map_err(|e| e.to_string())?;
    // Keys added here come back without a comment: the file that holds them says who they are.
    let files: Vec<_> = all.iter().any(|k| k.comment().is_empty()).then(keys::list).into_iter().flatten()
        .filter_map(|f| Some((crate::ssh::public_of(&f)?, f.file_name()?.to_string_lossy().into_owned()))).collect();
    Ok(all.iter().map(|k| {
        let mut key = k.public_key().into_owned();
        let name = files.iter().find(|(p, _)| p.key_data() == key.key_data()).map_or("", |(_, name)| name);
        key.set_comment(if k.comment().is_empty() { name } else { k.comment() });
        key
    }).collect())
}

//! Tools > Cloud Sync in both windows.
use super::*;
use crate::cloud::{self, Connection, Job, Profile, Provider, Request, ResultOfSync, oauth};
use crate::options::With;

#[derive(Default)]
pub(super) struct State {
    busy: Slot<bool>,
    next: Slot<i64>,
    paused: Slot<bool>,
}

const CLOUD: i32 = -3801;
const SETUP: [&str; 3] = ["Connect or create", "Recover with a key", "Upgrade an old ZS01 folder"];

fn checked(pages: &[OptPage], key: &str) -> bool {
    options::find(pages, key).and_then(|(m, i)| m.row_data(i)).is_some_and(|o| o.on)
}

fn new_phrase(pages: &[OptPage]) -> Result<Zeroizing<String>, String> {
    let phrase = Zeroizing::new(options::value(pages, "phrase").to_string());
    cloud::check_phrase(&phrase)?;
    if phrase.as_str() != options::value(pages, "repeat").as_str() { return Err("The passphrases differ.".into()) }
    Ok(phrase)
}

fn strength(text: &str) -> &'static str {
    let phrase = text.trim();
    let length = phrase.chars().count();
    if length < 16 { return "Too short. Use at least 16 characters or generate a passphrase." }
    if phrase.chars().collect::<std::collections::HashSet<_>>().len() < 6 ||
        (1..=8).any(|n| phrase.len().is_multiple_of(n) && phrase.as_bytes().chunks(n).all(|part| part == &phrase.as_bytes()[..n])) {
        return "Weak. Avoid repeated words and predictable patterns."
    }
    if length < 24 { "Meets the minimum length. More unrelated words would help." }
    else { "Long passphrase. Make sure it is unique and unpredictable." }
}

fn phrase_fields(label: &str) -> Vec<Opt> {
    vec![
        options::secret("phrase", label), options::secret("repeat", "Repeat:"),
        options::opt(options::kind::WORDS, "strength", strength("")),
        options::buttons("generate", "", &["Generate Passphrase..."]),
    ]
}

impl App {
    pub(super) fn tick_sync(self: &Rc<Self>) {
        let now = clock::seconds();
        if self.sync.busy.get() || self.sync.paused.get() || self.is_locked() || now < self.sync.next.get() ||
            !self.sheets.borrow().is_empty() || (vault::is_set() && !vault::is_open()) { return }
        self.sync.next.set(now + 300);
        let Ok(Some(profile)) = Profile::load(self.store.borrow().config_dir()) else { return };
        if profile.automatic && !profile.paused {
            let owner = if self.open[0].get() { Owner::Shell } else { Owner::Files };
            self.sync_start(owner, profile, Request::Sync, None, true);
        }
    }

    pub(super) fn cloud_sync(self: &Rc<Self>, owner: Owner) {
        if self.sync.busy.get() { return self.say(owner, "Cloud Sync is already running.") }
        let dir = self.store.borrow().config_dir().to_owned();
        let profile = match Profile::load(&dir) {
            Ok(Some(profile)) => profile,
            Ok(None) => return self.sync_setup(owner),
            Err(e) => return self.tell(owner, 1, "Could not read the cloud settings.", &e),
        };
        let last = if profile.last == 0 { "Never".into() } else { clock::short(profile.last) };
        let automatic = if self.sync.paused.get() || profile.paused { "Paused" } else if profile.automatic { "Every 5 minutes" } else { "Off" };
        let rows = table([["Storage".into(), profile.provider.title().into()], ["Last sync".into(), last], ["Automatic sync".into(), automatic.into()],
            ["Encryption".into(), if profile.upgraded() { "ZS02 • AES-256-GCM".into() } else { "Upgrade pending".into() }]]);
        let d = self.tool(owner, "Cloud Sync", &["Setting", "Value"], &[148.0, 270.0],
            &["Sync Now", "History...", "Undo Restore", "", "Change Passphrase...", "Recovery Key...", "", "Disconnect..."], 8, move |a, _, id, action, _| {
            a.close_sheet(id);
            match action {
                "Change Passphrase..." => a.change_sync_phrase(owner, profile.clone()),
                "Recovery Key..." => a.create_sync_recovery(owner, profile.clone()),
                "Disconnect..." => {
                    let (uid, dir) = (profile.uid.clone(), dir.clone());
                    a.confirm(owner, "Disconnect this device?", "This removes local sync settings. Sessions and cloud versions are kept.", &["Disconnect"], move |a, _| {
                        let stop = || {
                            let _lock = cloud::lock(&dir)?;
                            if Profile::load(&dir)?.is_none_or(|p| p.uid != uid) { return Err("Cloud settings changed.".to_string()) }
                            Profile::remove(&dir)
                        };
                        if let Err(e) = stop() { return a.tell(owner, 1, "Could not disconnect.", &e) }
                        a.sync.paused.set(true);
                        if profile.automatic {
                            let uid = uid.clone();
                            a.wait_for(async move { secrets::forget(&uid).await }, move |a, result| {
                                if let Err(e) = result { a.tell(owner, 1, "Remove the saved sync passphrase from your keyring.", &e) }
                            });
                        }
                        a.say(owner, "Cloud Sync disconnected.");
                    });
                }
                "Undo Restore" => {
                    let p = profile.clone();
                    a.confirm(owner, "Restore the previous local settings?", "This replaces the current sessions and settings with the local backup.", &["Restore"], move |a, _| {
                        a.sync_unlock(owner, p.clone(), Request::Undo);
                    });
                }
                "History..." => a.sync_unlock(owner, profile.clone(), Request::History),
                _ => a.sync_unlock(owner, profile.clone(), Request::Sync),
            }
        });
        d.set_rows(rows);
        d.set_note("Settings are encrypted on this device. Saved passwords, SSH keys and provider credentials stay here.".into());
    }

    fn phrase_controls(self: &Rc<Self>, owner: Owner, d: &FormWindow) {
        let pages = vec![OptPage { opts: d.get_opts(), ..Default::default() }];
        let edit = pages.clone();
        d.page().on_changed(move |key| {
            if key == "phrase" {
                let label = strength(&options::value(&edit, "phrase"));
                options::edit(&edit, "strength", |o| o.label = label.into());
            }
        });
        on!(d.page(), on_press, |a, key, _which, _row| {
            if key != "generate" { return a.browse_for(owner, pages.clone(), &key, |_, _| {}) }
            let generated = match cloud::generate_phrase() {
                Ok(s) => s, Err(e) => return a.tell(owner, 1, "Could not generate a passphrase.", &e),
            };
            let target = pages.clone();
            let opts = vec![
                options::words("Save this random passphrase in a password manager. You will need it to connect another device."),
                options::text("generated", "", &generated),
                options::check("saved", "I saved the passphrase", false),
            ];
            let show = a.form(owner, "Generated Passphrase", opts, "Use Passphrase", move |_, fields, _, _| {
                if !checked(fields, "saved") || options::value(fields, "generated").as_str() != generated.as_str() {
                    return Err("Save the original passphrase and confirm.".into())
                }
                for id in ["phrase", "repeat"] {
                    options::edit(&target, id, |o| o.text = generated.as_str().into());
                }
                options::edit(&target, "strength", |o| o.label = "Strong. Generated with 24 random bytes.".into());
                Ok(true)
            });
            show.set_broad(500.);
        });
    }

    fn change_sync_phrase(self: &Rc<Self>, owner: Owner, profile: Profile) {
        let mut opts = vec![
            options::words("Other devices must reconnect with the new passphrase. If you use a recovery key, create a new one after this change."),
            options::secret("current", "Current passphrase:"),
        ];
        opts.extend(phrase_fields("New passphrase:"));
        let d = self.form(owner, "Change Sync Passphrase", opts, "Change", move |a, pages, _, _| {
            let old = Zeroizing::new(options::value(pages, "current").to_string());
            let new = new_phrase(pages)?;
            if old.is_empty() || old == new { return Err("Enter your current passphrase and a different new one.".into()) }
            a.sync_start(owner, profile.clone(), Request::Change(new), Some(old), false);
            Ok(true)
        });
        d.set_label_width(155.);
        d.set_broad(540.);
        self.phrase_controls(owner, &d);
    }

    fn create_sync_recovery(self: &Rc<Self>, owner: Owner, profile: Profile) {
        let code = match cloud::generate_recovery() {
            Ok(key) => key, Err(e) => return self.tell(owner, 1, "Could not generate a recovery key.", &e),
        };
        let opts = vec![
            options::words("Save this key offline before activating it. Anyone with this key and access to your storage can recover your synced data."),
            options::text("code", "", &code),
            options::check("saved", "I saved the new key and want to replace any previous one", false),
            options::secret("current", "Sync passphrase:"),
        ];
        let d = self.form(owner, "Create Recovery Key", opts, "Activate", move |a, pages, _, _| {
            if !checked(pages, "saved") || options::value(pages, "code").as_str() != code.as_str() {
                return Err("Save the original recovery key and confirm.".into())
            }
            let phrase = Zeroizing::new(options::value(pages, "current").to_string());
            if phrase.is_empty() { return Err("Enter your sync passphrase.".into()) }
            a.sync_start(owner, profile.clone(), Request::Recovery(code.clone()), Some(phrase), false);
            Ok(true)
        });
        d.set_broad(560.);
        d.set_label_width(145.);
    }

    fn sync_setup(self: &Rc<Self>, owner: Owner) {
        let providers = Provider::ALL.map(Provider::title);
        let opts = vec![
            options::words("Sync Zshell and Zftp sessions and settings across devices. No Zshell account is needed."),
            options::menu("provider", "Storage:", &providers),
            options::menu("mode", "Action:", &SETUP),
            options::words("Files are encrypted before upload. Passwords, SSH private keys and open tabs stay on this computer."),
        ];
        let d = self.form(owner, "Cloud Sync", opts, "Next", move |a, pages, _, id| {
            let name = options::value(pages, "provider");
            let provider = Provider::ALL.into_iter().find(|p| p.title() == name.as_str()).ok_or("Choose a provider.")?;
            a.close_sheet(id);
            let mode = SETUP.iter().position(|s| *s == options::value(pages, "mode").as_str()).unwrap_or(0);
            a.sync_connection(owner, provider, mode);
            Ok(false)
        });
        d.set_broad(500.);
    }

    fn sync_connection(self: &Rc<Self>, owner: Owner, p: Provider, mode: usize) {
        let client = oauth::client_id(p);
        let mut opts = match p {
            Provider::Folder => vec![
                options::text("sync.folder", "Sync folder:", "").button("..."),
                options::words("Choose an existing folder. A desktop sync app or a network share can carry its encrypted files to other devices."),
            ],
            Provider::Sftp | Provider::Ftps => vec![
                options::text("host", "Host:", ""),
                options::text("port", "Port:", if p == Provider::Ftps { "21" } else { "22" }),
                options::text("user", "User name:", ""),
                options::secret("secret", "Password:"),
                options::text("path", "Remote folder:", "/"),
            ],
            Provider::WebDav => vec![
                options::text("path", "Folder URL:", "https://"),
                options::text("user", "User name:", ""),
                options::secret("secret", "App password:"),
                options::words("Use the HTTPS WebDAV address of an existing folder."),
            ],
            Provider::S3 => vec![
                options::text("path", "Bucket URL:", "https://"),
                options::text("region", "Region:", "us-east-1"),
                options::text("user", "Access key ID:", ""),
                options::secret("secret", "Secret key:"),
                options::words("Include the bucket in the HTTPS address. Use auto for Cloudflare R2 or the bucket region for AWS and Backblaze B2."),
            ],
            _ => {
                let mut fields = vec![options::words("Sign in with your provider in the browser. Zshell requests access to its own app folder.")];
                if client.is_empty() {
                    fields.push(options::text("client", if p == Provider::Dropbox { "App key:" } else { "Client ID:" }, ""));
                    fields.push(options::words("This build has no registered app ID for this provider. See the cloud sync setup guide."));
                }
                fields
            }
        };
        if p == Provider::Sftp { opts.push(options::text("key", "SSH key file:", "").button("...")); }
        opts.push(options::group("Encryption"));
        match mode {
            1 => opts.extend([
                options::words("Recovery changes the cloud passphrase and retires the current recovery key. Other devices will need to reconnect."),
                options::secret("previous", "Recovery key:"),
            ]),
            2 => opts.push(options::secret("previous", "ZS01 passphrase:")),
            _ => opts.push(options::words("Use the same passphrase on every device. Set up a recovery key in Cloud Sync after connecting.")),
        }
        opts.extend(phrase_fields(if mode == 0 { "Sync passphrase:" } else { "New passphrase:" }));
        opts.push(options::check("auto", "Save the passphrase locally and sync every 5 minutes", false));
        let d = self.form(owner, &format!("Cloud Sync — {}", p.title()), opts, if p.oauth() { "Sign In" } else { "Sync Now" }, move |a, pages, _, _| {
            let get = |k| options::value(pages, k).trim().to_string();
            let phrase = new_phrase(pages)?;
            let previous = Zeroizing::new(options::value(pages, "previous").to_string());
            let request = match mode {
                1 => { cloud::recovery_key(&previous)?; Request::Recover(previous) }
                2 if previous.is_empty() => return Err("Enter the previous ZS01 passphrase.".into()),
                2 => Request::Upgrade(previous),
                _ => Request::Sync,
            };
            let automatic = checked(pages, "auto");
            let mut c = Connection {
                location: get(if p == Provider::Folder { "sync.folder" } else { "path" }),
                host: get("host"), port: get("port").parse().unwrap_or_default(), user: get("user"), region: get("region"),
                secret: options::value(pages, "secret").to_string(), key_file: get("key"),
                client_id: if client.is_empty() { get("client") } else { client.clone() },
            };
            if p.oauth() {
                if c.client_id.is_empty() { return Err("Enter the registered application ID.".into()) }
            } else if p == Provider::Folder {
                if !store::expand(&c.location).is_absolute() || !store::expand(&c.location).is_dir() { return Err("Choose an existing folder.".into()) }
            } else {
                if c.user.is_empty() { return Err("Enter the user name or access key.".into()) }
                if matches!(p, Provider::Sftp | Provider::Ftps) {
                    if c.host.is_empty() || c.port == 0 || !c.location.starts_with('/') { return Err("Enter a host, port and absolute folder path.".into()) }
                } else {
                    cloud::check_endpoint(&c.location)?;
                    if p == Provider::S3 && c.region.is_empty() { return Err("Enter the bucket region.".into()) }
                }
                if c.secret.is_empty() && p != Provider::Sftp { return Err("Enter the storage password or secret key.".into()) }
            }
            if a.sync.busy.replace(true) { return Err("Already syncing.".into()) }
            a.say(owner, if p.oauth() { "Complete sign-in in your browser." } else { "Setting up Cloud Sync…" });
            let work = async move {
                let copy = phrase.clone();
                let profile = tokio::task::spawn_blocking(move || {
                    if p.oauth() { c.secret = oauth::authorize(p, &c.client_id)? }
                    Profile::new(p, automatic, &c, &copy)
                }).await.map_err(|e| e.to_string())??;
                Ok::<_, String>((profile, phrase))
            };
            a.wait_for(work, move |a, result| {
                a.sync.busy.set(false);
                match result {
                    Ok((profile, phrase)) => a.sync_start(owner, profile, request, Some(phrase), false),
                    Err(e) => a.tell(owner, 1, "Cloud Sync setup failed.", &e),
                }
            });
            Ok(true)
        });
        d.set_broad(540.);
        d.set_label_width(145.);
        self.phrase_controls(owner, &d);
    }

    fn sync_unlock(self: &Rc<Self>, owner: Owner, profile: Profile, request: Request) {
        if profile.automatic {
            return self.sync_start(owner, profile, request, None, false)
        }
        self.form(owner, "Cloud Sync", vec![options::secret("phrase", "Passphrase:")], "Continue", move |a, pages, _, _| {
            let phrase = Zeroizing::new(options::value(pages, "phrase").to_string());
            if phrase.is_empty() { return Err("Enter the sync passphrase.".into()) }
            a.sync_start(owner, profile.clone(), request.clone(), Some(phrase), false);
            Ok(true)
        });
    }

    fn sync_start(self: &Rc<Self>, owner: Owner, profile: Profile, request: Request, phrase: Option<Zeroizing<String>>, background: bool) {
        if self.sync.busy.get() { return self.say(owner, "Cloud Sync is already running.") }
        let dir = self.store.borrow().config_dir().to_owned();
        let state = self.store.borrow().state_dir().to_owned();
        let local = match self.store.borrow().snapshot() {
            Ok(data) => data,
            Err(e) => return self.say(owner, &e),
        };
        self.sync.busy.set(true);
        self.sync.next.set(clock::seconds() + 300);
        if !background { self.say(owner, "Syncing with cloud storage…") }
        let out = Outlet { pane: 0, send: Arc::new(move |_, news| {
            if !background && let News::Ask(ask) = news { later(move |a| a.ask(owner, CLOUD, ask)) }
        }) };
        let task = async move {
            let phrase = match phrase {
                Some(p) => p,
                None => secrets::get(&profile.uid, cloud::PHRASE).await.ok_or("Could not unlock the saved sync passphrase.")?,
            };
            let enrolling = profile.creating && profile.automatic;
            let mut profile = profile;
            if enrolling { profile.automatic = false }
            let (mut job, result) = tokio::task::spawn_blocking(move || {
                let mut job = Job { dir, state, local, profile, request, phrase, out, guard: None };
                let result = job.run()?;
                Ok::<_, String>((job, result))
            }).await.map_err(|_| "The sync worker stopped.")??;
            if enrolling {
                secrets::set(&job.profile.uid, cloud::PHRASE, "Cloud Sync", &job.phrase).await.map_err(|e|
                    format!("Connected with manual sync. Could not save the passphrase. {e}"))?;
                job.profile.automatic = true;
                if let Err(e) = job.profile.save(&job.dir) {
                    let _ = secrets::forget(&job.profile.uid).await;
                    return Err(e)
                }
            }
            if let Request::Change(new) = &job.request && job.profile.automatic &&
                secrets::set(&job.profile.uid, cloud::PHRASE, "Cloud Sync", new).await.is_err() {
                job.profile.automatic = false;
                job.profile.save(&job.dir)?;
                let _ = secrets::forget(&job.profile.uid).await;
                return Ok((job, ResultOfSync::Security("Passphrase changed. Automatic sync was turned off because the new passphrase could not be saved.")))
            }
            Ok::<_, String>((job, result))
        };
        self.wait_for(task, move |a, result| {
            a.sync.busy.set(false);
            a.forget_questions(CLOUD);
            let done = result.and_then(|(job, outcome)| a.sync_finish(owner, job, outcome, background));
            if let Err(error) = done {
                if background || a.is_locked() { a.say(owner, &format!("Cloud Sync failed. {error}")) }
                else { a.tell(owner, 1, "Cloud Sync failed.", &error) }
            }
        });
    }

    fn sync_finish(self: &Rc<Self>, owner: Owner, job: Job, outcome: ResultOfSync, background: bool) -> Result<(), String> {
        let Job { local, dir, mut profile, phrase, request, guard: _guard, .. } = job;
        if self.is_locked() { return Err("The window is locked. Sync again after unlocking.".into()) }
        let message = match outcome {
            ResultOfSync::Security(message) => {
                self.tell(owner, 2, "Cloud encryption updated.", message);
                return Ok(())
            }
            ResultOfSync::Done(message) => message,
            ResultOfSync::Apply(data) => {
                if !self.sheets.borrow().is_empty() { return Err("Close other dialogs and sync again.".into()) }
                self.store.borrow_mut().restore_snapshot(&local, &data)?;
                self.refresh_sessions();
                self.refresh_commands();
                self.apply_preferences();
                if matches!(request, Request::Undo) {
                    self.sync.paused.set(true);
                    profile.paused = true;
                    profile.save(&dir)?;
                    self.say(owner, "Local backup restored. Sync manually to resume.");
                    return Ok(())
                }
                "Cloud settings restored."
            }
            ResultOfSync::History(names) => {
                if names.is_empty() { self.tell(owner, 2, "No cloud versions yet.", "Use Sync Now to create the first one."); return Ok(()) }
                let rows = table(names.iter().rev().map(|name| [
                    cloud::version(name).to_string(), name[23..31].to_string(), if profile.current(name) { "Last synced".into() } else { String::new() }
                ]));
                let d = self.tool(owner, "Cloud History", &["Version", "ID", "On this device"], &[90., 130., 160.], &["Restore..."], 0,
                    move |a, _, id, _, row| {
                        let Some(name) = names.iter().rev().nth(row as usize).cloned() else { return };
                        a.close_sheet(id);
                        let (profile, phrase, list) = (profile.clone(), phrase.clone(), names.clone());
                        a.confirm(owner, "Restore this version?", "This replaces local sessions and settings. An older version becomes the new cloud version. Existing cloud versions are kept.", &["Restore"], move |a, _| {
                            a.sync_start(owner, profile.clone(), Request::Restore(name.clone(), list.clone()), Some(phrase.clone()), false);
                        });
                    });
                d.set_rows(rows);
                d.set_note("Newest first. Restoring a version also saves a local backup for Undo Restore.".into());
                return Ok(())
            }
            ResultOfSync::Conflict(names, count) => {
                self.sync.paused.set(true);
                profile.paused = true;
                profile.save(&dir)?;
                if background || !self.sheets.borrow().is_empty() {
                    self.say(owner, "Cloud Sync paused. Open Tools → Cloud Sync to choose a version.");
                    return Ok(())
                }
                let note = format!("This device has {} sessions. The latest cloud version has {count}. Keep Local uploads this device as a new version. Use Cloud replaces local settings. History lets you choose an earlier version.", local.count());
                self.pick(owner, "Choose which settings to keep", &note, &["Keep Local", "Use Cloud", "History", "Cancel"], move |a, i| {
                    let request = match i {
                        0 => Request::KeepLocal(names),
                        1 => Request::Restore(names.last().unwrap().clone(), names),
                        2 => Request::History,
                        _ => return,
                    };
                    a.sync_start(owner, profile, request, Some(phrase), false);
                });
                return Ok(())
            }
        };
        profile.paused = false;
        profile.last = clock::seconds();
        profile.save(&dir)?;
        self.sync.paused.set(false);
        if !background || message != "Already in sync." { self.say(owner, message) }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passphrase_feedback() {
        assert!(strength("a short phrase").starts_with("Too short"));
        assert!(strength("abcdefghabcdefgh").starts_with("Weak"));
        assert!(strength("sixteen unicode字").starts_with("Meets"));
        assert!(strength("word word word word word word").starts_with("Weak"));
        assert!(strength("a longer example with several words").starts_with("Long"));
    }
}

//! The allowlist for cloud sync. Never copy the configuration directory wholesale:
//! it can contain the local password vault, device state and provider credentials.

use super::*;
use std::collections::BTreeSet;
use std::fs;

const LOCATION: &str = "general.session-folder";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    folders: Vec<String>,
    sessions: BTreeMap<String, SessionFile>,
    prefs: Values,
    default: Values,
    commands: Vec<Command>,
    schemes: Vec<Named>,
    extras: Extras,
    links: Vec<String>,
    marks: BTreeMap<String, Vec<String>>,
}

impl Snapshot {
    pub fn count(&self) -> usize { self.sessions.len() }

    pub fn validate(&self) -> Result<(), String> {
        let mut folders = BTreeSet::new();
        let mut paths = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let valid = |name: &str| bad_name(name).is_none() && !name.contains(['\\', ':']);
        for folder in &self.folders {
            if folder.split('/').count() > 8 || !folder.split('/').all(valid) ||
                !folders.insert(folder.as_str()) || !paths.insert(folder.to_lowercase()) {
                return Err("An invalid or duplicate session folder was found.".into())
            }
        }
        let parent_ok = |p: &str| p.rsplit_once('/').is_none_or(|(dir, _)| folders.contains(dir));
        if self.folders.iter().any(|f| !parent_ok(f)) || self.prefs.get(LOCATION).is_some() {
            return Err("The session folder layout is invalid.".into())
        }
        for (path, file) in &self.sessions {
            if !parent_ok(path) || !valid(path.rsplit('/').next().unwrap_or_default()) ||
                !paths.insert(format!("{}.toml", path.to_lowercase())) || file.id.is_empty() ||
                !file.id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') || !ids.insert(&file.id) {
                return Err("A session name or identifier is invalid or duplicated.".into())
            }
        }
        Ok(())
    }

    // On a new device, scheduled transfers need explicit local activation.
    fn files(&self, store: &Store) -> Result<BTreeMap<PathBuf, String>, String> {
        let mut files = BTreeMap::new();
        let text = |r: Result<String, toml::ser::Error>| r.map_err(|e| e.to_string());
        let root = store.sessions_dir();
        for (place, file) in &self.sessions {
            files.insert(root.join(format!("{place}.toml")), text(toml::to_string_pretty(file))?);
        }
        let mut prefs = self.prefs.clone();
        if let Some(here) = store.prefs.get(LOCATION) { prefs.set(LOCATION, here.clone()) }
        let mut extras = self.extras.clone();
        for job in &mut extras.schedule {
            job.last = 0;
            job.off = true;
            if let Some(old) = store.extras.schedule.iter().find(|s| {
                let mut local = (*s).clone();
                local.last = 0;
                local.off = true;
                &local == job
            }) {
                *job = old.clone();
            }
        }
        for (name, content) in [
            ("preferences", toml::to_string_pretty(&prefs)),
            ("default", toml::to_string_pretty(&self.default)),
            ("commands", toml::to_string_pretty(&Commands { command: self.commands.clone() })),
            ("schemes", toml::to_string_pretty(&Schemes { scheme: self.schemes.clone() })),
            ("tools", toml::to_string_pretty(&extras)),
        ] {
            if files.insert(store.config.join(format!("{name}.toml")), text(content)?).is_some() {
                return Err("A session file overlaps the configuration files.".into())
            }
        }
        let mut memory = store.memory.clone();
        memory.links = self.links.clone();
        memory.marks = self.marks.clone();
        if files.insert(store.state.join("memory.toml"), text(toml::to_string_pretty(&memory))?).is_some() {
            return Err("A session overlaps local window state.".into())
        }
        Ok(files)
    }
}

impl Store {
    pub fn snapshot(&self) -> Result<Snapshot, String> {
        if !self.problems.is_empty() { return Err("Fix unreadable settings before syncing.".into()) }
        let mut prefs = self.prefs.clone();
        prefs.unset(LOCATION);
        let mut extras = self.extras.clone();
        for job in &mut extras.schedule { job.last = 0; job.off = true; }
        let data = Snapshot {
            sessions: self.sessions.iter().map(|s| (s.place(), SessionFile { id: s.uid.clone(), values: s.values.clone() })).collect(),
            folders: self.folders.clone(), prefs, default: self.default.clone(), extras,
            commands: self.commands.clone(), schemes: self.schemes.clone(),
            links: self.memory.links.clone(), marks: self.memory.marks.clone(),
        };
        data.validate()?;
        Ok(data)
    }

    /// Check the files again before replacing anything. Keep the numeric ids of
    /// sessions already in open tabs. Only remove empty directories we owned.
    pub fn restore_snapshot(&mut self, expected: &Snapshot, new: &Snapshot) -> Result<(), String> {
        new.validate()?;
        let changed = "Settings changed during sync. Reload and sync again.";
        if &self.snapshot()? != expected { return Err(changed.into()) }
        let disk = Self::at(self.config.clone(), self.state.clone());
        if &disk.snapshot()? != expected { return Err(changed.into()) }
        let root = self.sessions_dir();
        if root == self.config || root == self.state { return Err("Use a dedicated session folder before syncing.".into()) }
        let before = expected.files(self)?;
        let after = new.files(self)?;
        let mut undo = vec![];
        for dir in expected.folders.iter().chain(&new.folders) {
            let p = root.join(dir);
            if p.is_symlink() || (p.exists() && !p.is_dir()) { return Err(format!("Cannot use folder {}.", p.display())) }
        }
        for path in before.keys().chain(after.keys().filter(|p| !before.contains_key(*p))) {
            if before.get(path) == after.get(path) { continue }
            if path.is_symlink() || (!before.contains_key(path) && path.try_exists().map_err(|e| e.to_string())?) {
                return Err(format!("Cannot replace {}.", path.display()))
            }
            let old = match fs::read_to_string(path) {
                Ok(s) => Some(s),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.to_string()),
            };
            undo.push((path.clone(), old));
        }
        let mut done = 0;
        let mut apply = || -> std::io::Result<()> {
            for folder in &new.folders { fs::create_dir_all(root.join(folder))? }
            for (path, _) in &undo {
                match after.get(path) {
                    Some(text) => write_file(path, text)?,
                    None => fs::remove_file(path)?,
                }
                done += 1;
            }
            for f in expected.folders.iter().rev().filter(|f| !new.folders.contains(f)) {
                fs::remove_dir(root.join(f))?;
            }
            Ok(())
        };
        if let Err(e) = apply() {
            for f in &expected.folders { let _ = fs::create_dir_all(root.join(f)); }
            for (path, old) in undo[..done].iter().rev() {
                let _ = match old { Some(s) => write_file(path, s), None => fs::remove_file(path) };
            }
            for f in new.folders.iter().rev().filter(|f| !expected.folders.contains(f)) { let _ = fs::remove_dir(root.join(f)); }
            return Err(format!("Could not restore settings. Check the local backup. {e}"))
        }
        let mut updated = Self::at(self.config.clone(), self.state.clone());
        updated.next = self.next;
        for s in &mut updated.sessions {
            s.id = self.by_uid(&s.uid).map_or_else(|| { updated.next += 1; updated.next }, |old| old.id);
        }
        updated.memory = self.memory.clone();
        updated.memory.links = new.links.clone();
        updated.memory.marks = new.marks.clone();
        *self = updated;
        if &self.snapshot()? != new { return Err("The restored files differ from the cloud copy. Check the local backup.".into()) }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::Temp;

    #[test]
    fn only_portable_settings_travel() {
        let a = Temp::new("cloud-one");
        let b = Temp::new("cloud-two");
        let mut source = a.store();
        let mut prefs = Values::default();
        prefs.set(LOCATION, a.0.join("elsewhere").to_string_lossy().to_string());
        source.save_preferences(prefs).unwrap();
        source.save(Session::new("example", "My servers")).unwrap();
        source.memory.addresses.push("local history".into());
        source.extras.schedule.push(Schedule { name: "task".into(), last: 89, ..Default::default() });
        source.save_extras().unwrap();
        let portable = source.snapshot().unwrap();
        assert_eq!(portable.prefs.get(LOCATION), None);
        let mut target = b.store();
        target.memory.composed.push("device history".into());
        let previous = target.snapshot().unwrap();
        target.restore_snapshot(&previous, &portable).unwrap();
        assert!(target.extras.schedule[0].off);
        assert_eq!(target.extras.schedule[0].last, 0);
        assert_eq!(target.memory.composed, ["device history"]);
        assert!(target.memory.addresses.is_empty());
        assert!(b.0.join("config/sessions/My servers/example.toml").is_file());
        assert_eq!(b.store().snapshot().unwrap(), portable);
    }

    #[test]
    fn refuses_unexpected_paths_and_local_changes() {
        let temp = Temp::new("cloud-validate");
        let mut store = temp.store();
        store.save(Session::new("valid", "")).unwrap();
        let before = store.snapshot().unwrap();
        for name in ["../escape", "/outside", "folder/../file", "C:\\folder", ".hidden", ""] {
            let mut bad = before.clone();
            bad.folders.push(name.into());
            assert!(bad.validate().is_err(), "{name}");
        }
        let mut after = before.clone();
        after.sessions.clear();
        let mut another = temp.store();
        another.save(Session::new("changed", "")).unwrap();
        assert!(store.restore_snapshot(&before, &after).is_err());
        assert_eq!(temp.store().sessions.len(), 2);
    }
}

//! One encrypted history for all storage providers. Writers only add immutable
//! revisions. Simultaneous uploads remain visible until the user picks a copy.
mod crypto;
mod keys;
pub use crypto::{generate_phrase, generate_recovery, recovery_key};
mod backend;
mod web;
pub use web::endpoint as check_endpoint;
pub mod oauth;
mod s3;

use crate::{link::Outlet, remote::Done, store::{self, portable::Snapshot}, vault};
use backend::Backend;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{fs, path::{Path, PathBuf}};
use zeroize::{Zeroize, Zeroizing};

const LIMIT: usize = 8 * 1024 * 1024;
const PROFILE: &str = "cloud.toml";
pub const PHRASE: &str = "sync passphrase";

pub fn check_phrase(phrase: &str) -> Done<()> {
    if phrase.trim().chars().count() < 16 { return Err("Use at least 16 characters for the sync passphrase.".into()) }
    if phrase.starts_with("ZS02-") { return Err("Use a separate passphrase. Enter a recovery key only in the recovery field.".into()) }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Provider { Folder, Sftp, Ftps, WebDav, Google, Microsoft, Dropbox, S3 }

impl Provider {
    pub const ALL: [Self; 8] = [Self::Folder, Self::Sftp, Self::Ftps, Self::WebDav, Self::Google, Self::Microsoft, Self::Dropbox, Self::S3];

    pub fn title(self) -> &'static str {
        match self {
            Self::Folder => "Local or network folder", Self::Sftp => "SFTP", Self::Ftps => "FTPS (explicit TLS)",
            Self::WebDav => "WebDAV (HTTPS)", Self::Google => "Google Drive", Self::Microsoft => "OneDrive",
            Self::Dropbox => "Dropbox", Self::S3 => "S3 compatible (AWS, R2, B2)",
        }
    }

    pub fn oauth(self) -> bool { matches!(self, Self::Google | Self::Microsoft | Self::Dropbox) }
}

/// Only stored inside a local encrypted profile.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Connection {
    pub location: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub key_file: String,
    pub region: String,
    pub client_id: String,
    pub secret: String,
}

impl Drop for Connection {
    fn drop(&mut self) { self.secret.zeroize(); }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    #[serde(skip)]
    pub creating: bool,
    #[serde(default)]
    own_backup: bool,
    pub uid: String,
    pub provider: Provider,
    pub automatic: bool,
    #[serde(default)]
    pub paused: bool,
    #[serde(default)]
    key_file: String,
    connection: String,
    base: String,
    digest: String,
    pub last: i64,
}

impl Profile {
    pub fn upgraded(&self) -> bool { !self.key_file.is_empty() }

    pub fn current(&self, name: &str) -> bool { self.base == name }

    pub fn load(dir: &Path) -> Done<Option<Self>> {
        match fs::read_to_string(dir.join(PROFILE)) {
            Ok(text) => {
                let profile: Self = toml::from_str(&text).map_err(|_| "Unreadable cloud.toml.")?;
                if !profile.uid.starts_with("sync-") || profile.uid.len() != 21 || !profile.uid[5..].bytes().all(|b| b.is_ascii_hexdigit()) {
                    return Err("Invalid cloud profile identifier.".into())
                }
                Ok(Some(profile))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn save(&self, dir: &Path) -> Done<()> {
        store::write_file(&dir.join(PROFILE), &toml::to_string(self).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
    }

    pub fn remove(dir: &Path) -> Done<()> {
        fs::remove_file(dir.join(PROFILE)).map_err(|e| e.to_string())
    }

    pub fn new(provider: Provider, automatic: bool, connection: &Connection, phrase: &str) -> Done<Self> {
        check_phrase(phrase)?;
        let mut profile = Self {
            creating: true, own_backup: true, uid: format!("sync-{}", store::new_uid()), provider, automatic, paused: false, connection: String::new(),
            key_file: String::new(), base: String::new(), digest: String::new(), last: 0,
        };
        profile.set_connection(connection, phrase)?;
        Ok(profile)
    }

    fn backup(&self, dir: &Path) -> PathBuf {
        if self.own_backup { dir.join(format!("cloud-before-restore-{}.sync", self.uid)) }
        else { dir.join("cloud-before-restore.sync") }
    }

    fn context(&self) -> String { format!("local/{}/{:?}", self.uid, self.provider) }

    fn set_connection(&mut self, connection: &Connection, phrase: &str) -> Done<()> {
        self.connection = STANDARD.encode(crypto::seal(phrase, self.context().as_bytes(), connection)?);
        Ok(())
    }

    fn connection(&self, phrase: &str) -> Done<Connection> {
        crypto::open(phrase, self.context().as_bytes(), &STANDARD.decode(&self.connection).map_err(|_| "Invalid sync profile.")?)
    }
}

#[derive(Serialize, Deserialize)]
struct Revision {
    seen: Vec<String>,
    data: Snapshot,
}

#[derive(Clone)]
pub enum Request {
    Sync,
    History,
    KeepLocal(Vec<String>),
    Restore(String, Vec<String>),
    Undo,
    Change(Zeroizing<String>),
    Recovery(Zeroizing<String>),
    Recover(Zeroizing<String>),
    Upgrade(Zeroizing<String>),
}

pub enum ResultOfSync {
    Done(&'static str),
    Security(&'static str),
    Apply(Box<Snapshot>),
    History(Vec<String>),
    Conflict(Vec<String>, usize),
}

pub struct Job {
    pub dir: PathBuf,
    pub state: PathBuf,
    pub profile: Profile,
    pub phrase: Zeroizing<String>,
    pub local: Snapshot,
    pub request: Request,
    pub out: Outlet,
    pub guard: Option<fs::File>,
}

fn digest(snapshot: &Snapshot) -> Done<String> {
    use sha2::{Digest, Sha256};
    let bytes = Zeroizing::new(serde_json::to_vec(snapshot).map_err(|e| e.to_string())?);
    Ok(vault::hex(&Sha256::digest(&bytes)))
}

pub fn version(name: &str) -> u64 { number(name).unwrap_or(0) }

fn number(name: &str) -> Option<u64> { sequence(name, ".sync") }

fn sequence(name: &str, suffix: &str) -> Option<u64> {
    let (seq, id) = name.strip_prefix("zshell-v1-")?.strip_suffix(suffix)?.split_once('-')?;
    if seq.len() != 12 || !seq.bytes().all(|b| b.is_ascii_digit()) || id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) { return None }
    seq.parse().ok()
}

impl Job {
    // Run on a blocking worker. Network and KDF work never block the UI.
    pub fn run(&mut self) -> Done<ResultOfSync> {
        use ResultOfSync::*;
        self.guard = Some(lock(&self.dir)?);
        // Do not persist setup credentials until the remote key has been verified.
        let creating = self.profile.creating;
        let mut current = match (Profile::load(&self.dir)?, creating) {
            (None, true) => self.profile.clone(),
            (Some(profile), false) => profile,
            (Some(_), true) => return Err("Another window has already connected Cloud Sync.".into()),
            (None, false) => return Err("Sync was disconnected.".into()),
        };
        current.creating = false;
        if current.uid != self.profile.uid || current.base != self.profile.base || current.key_file != self.profile.key_file {
            return Err("Another window synced first. Reopen Cloud Sync.".into())
        }
        if !matches!(self.request, Request::History) {
            let disk = store::Store::at(self.dir.clone(), self.state.clone());
            if disk.snapshot()? != self.local {
                return Err("Settings on disk changed. Reopen Zshell or Zftp before syncing.".into())
            }
        }
        let mut conn = current.connection(&self.phrase)?;
        if matches!(self.request, Request::Undo) {
            let bytes = fs::read(current.backup(&self.dir)).map_err(|_| "No local backup is available.")?;
            let data: Snapshot = crypto::open(&self.phrase, b"local-backup", &STANDARD.decode(bytes).map_err(|_| "Invalid local backup.")?)?;
            data.validate()?;
            return self.apply(data)
        }
        let mut changed = false;
        if !matches!(self.request, Request::Change(_)) {
            check_phrase(&self.phrase).map_err(|_| "Open Cloud Sync and choose Change Passphrase to upgrade this older profile.")?;
            if crypto::legacy(&STANDARD.decode(&current.connection).map_err(|_| "Invalid profile.")?) {
                current.set_connection(&conn, &self.phrase)?;
                changed = true;
            }
        }
        let mut access_token = None;
        if current.provider.oauth() {
            let (access, refresh) = oauth::refresh(current.provider, &conn)?;
            if let Some(refresh) = refresh {
                conn.secret.zeroize();
                conn.secret = refresh;
                current.set_connection(&conn, &self.phrase)?;
                if !creating { current.save(&self.dir)? }
            }
            access_token = Some(access);
        }
        // Prepare all local changes before publishing the new key record.
        let mut local_change = None;
        if let Request::Change(new) = &self.request {
            check_phrase(new)?;
            let mut update = current.clone();
            update.set_connection(&conn, new)?;
            let path = self.profile.backup(&self.dir);
            let backup = if path.try_exists().map_err(|e| e.to_string())? {
                let old = STANDARD.decode(fs::read(&path).map_err(|e| e.to_string())?).map_err(|_| "Invalid local backup.")?;
                let data: Snapshot = crypto::open(&self.phrase, b"local-backup", &old)?;
                Some(STANDARD.encode(crypto::seal(new, b"local-backup", &data)?))
            } else { None };
            local_change = Some((update, backup));
        }
        if let Some(token) = access_token {
            conn.secret.zeroize();
            conn.secret = token;
        }
        self.profile = current;
        let mut backend = Backend::connect(self.profile.provider, conn, &self.dir, &self.out)?;
        let mut names = backend.list()?;
        names.retain(|n| number(n).is_some() || keys::number(n).is_some());
        names.sort();
        if names.windows(2).any(|a| a[0] == a[1]) { return Err("Duplicate cloud revisions. Check the sync folder.".into()) }
        if !self.profile.base.is_empty() && !names.iter().any(|n| number(n).is_some()) {
            return Err("The remote history disappeared. Check the destination before reconnecting.".into())
        }
        let before = self.profile.key_file.clone();
        let ring = keys::Ring::load(self, &backend, &names)?;
        names.retain(|n| number(n).is_some());
        if let Some((mut update, saved)) = local_change {
            update.key_file = self.profile.key_file.clone();
            update.save(&self.dir).map_err(|e| format!("The cloud passphrase changed. Reconnect with the new passphrase. {e}"))?;
            self.profile = update;
            if let Some(encoded) = saved {
                store::write_file(&self.profile.backup(&self.dir), &encoded)
                    .map_err(|e| format!("Passphrase changed, but the local backup still uses the old one. {e}"))?;
            }
            return Ok(Security("Passphrase changed. Reconnect other devices and create a new recovery key if needed."))
        }
        if creating || changed || before != self.profile.key_file { self.profile.save(&self.dir)? }
        if matches!(self.request, Request::Recovery(_)) { return Ok(Security("The new recovery key is active.")) }
        if matches!(self.request, Request::History) { return Ok(History(names)) }
        let local = digest(&self.local)?;
        let mut restored = None;
        match &self.request {
            Request::Restore(_, list) | Request::KeepLocal(list) if list != &names =>
                return Err("The remote history changed. Sync again before choosing a copy.".into()),
            Request::Restore(name, _) => {
                if !names.contains(name) { return Err("The revision is missing.".into()) }
                let revision = self.read(&ring, &backend, name)?;
                let data = revision.data;
                if Some(name) == names.last() && revision.seen == names[..names.len()-1] {
                    self.profile.base = name.clone();
                    self.profile.digest = digest(&data)?;
                    return self.apply(data)
                }
                restored = Some(data);
            }
            Request::Sync | Request::Recover(_) | Request::Upgrade(_) => {
                if let Some(last) = names.last() {
                    let revision = self.read(&ring, &backend, last)?;
                    if revision.seen != names[..names.len()-1] ||
                        (!self.profile.base.is_empty() && !names.contains(&self.profile.base)) {
                        return Ok(Conflict(names, revision.data.count()))
                    }
                    if self.local == revision.data {
                        self.profile.base = last.clone();
                        self.profile.digest = local;
                        return Ok(Done("Already in sync."))
                    }
                    if &self.profile.base != last {
                        if local != self.profile.digest { return Ok(Conflict(names, revision.data.count())) }
                        self.profile.base = last.clone();
                        self.profile.digest = digest(&revision.data)?;
                        return self.apply(revision.data)
                    }
                } else if !self.profile.base.is_empty() {
                    return Err("The remote history disappeared. Check the destination before reconnecting.".into())
                }
            }
            Request::KeepLocal(_) => {}
            Request::Undo | Request::History | Request::Change(_) | Request::Recovery(_) => unreachable!(),
        }
        let upload = restored.as_ref().unwrap_or(&self.local);
        let seq = names.last().and_then(|n| number(n)).unwrap_or(0) + 1;
        if seq > 999_999_999_999 { return Err("The version number is too large.".into()) }
        let name = format!("zshell-v1-{seq:012}-{}.sync", vault::hex(&vault::random::<16>()?));
        let revision = Revision { seen: names, data: upload.clone() };
        let bytes = ring.write(&name, &revision)?;
        backend.put(&name, &bytes)?;
        self.profile.base = name;
        self.profile.digest = digest(upload)?;
        if let Some(data) = restored { self.apply(data) } else { Ok(Done("Encrypted settings uploaded.")) }
    }

    fn read(&self, ring: &keys::Ring, backend: &Backend, name: &str) -> Done<Revision> {
        let data = crypto::read_revision(ring, name, &backend.get(name)?)?;
        data.data.validate()?;
        Ok(data)
    }

    fn apply(&self, data: Snapshot) -> Done<ResultOfSync> {
        let bytes = crypto::seal(&self.phrase, b"local-backup", &self.local)?;
        let path = self.profile.backup(&self.dir);
        store::write_file(&path, &STANDARD.encode(bytes)).map_err(|e| e.to_string())?;
        Ok(ResultOfSync::Apply(Box::new(data)))
    }
}

pub fn lock(dir: &Path) -> Done<fs::File> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let f = fs::OpenOptions::new().write(true).create(true).truncate(false).open(dir.join("cloud.lock")).map_err(|e| e.to_string())?;
    f.try_lock().map_err(|_| "Another window is syncing.".to_string())?;
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Session, Store, tests::Temp};
    use std::sync::Arc;

    const PASS: &str = "cloud example passphrase";

    fn setup(store: &Store, folder: &Path) {
        setup_with(store, folder, PASS)
    }

    fn setup_with(store: &Store, folder: &Path, pass: &str) {
        let mut c = Connection::default();
        c.location = folder.to_string_lossy().into_owned();
        c.secret = "local login".into();
        let p = Profile::new(Provider::Folder, false, &c, pass).unwrap();
        p.save(store.config_dir()).unwrap();
        let config = fs::read_to_string(store.config_dir().join(PROFILE)).unwrap();
        assert!(!config.contains(pass) && !config.contains(&c.secret));
    }

    fn run(store: &mut Store, request: Request) -> Done<ResultOfSync> {
        run_with(store, request, PASS)
    }

    fn run_with(store: &mut Store, request: Request, pass: &str) -> Done<ResultOfSync> {
        let dir = store.config_dir().to_path_buf();
        let profile = Profile::load(&dir)?.unwrap();
        run_profile(store, request, pass, profile)
    }

    fn run_profile(store: &mut Store, request: Request, pass: &str, profile: Profile) -> Done<ResultOfSync> {
        let dir = store.config_dir().to_path_buf();
        let local = store.snapshot()?;
        let out = Outlet { pane: 0, send: Arc::new(|_, _| {}) };
        let mut job = Job { local, profile, dir, state: store.state_dir().to_owned(), phrase: Zeroizing::new(pass.to_string()), out, request, guard: None };
        let result = job.run()?;
        if let ResultOfSync::Apply(data) = &result { store.restore_snapshot(&job.local, data)? }
        if matches!(result, ResultOfSync::Apply(_) | ResultOfSync::Done(_)) { job.profile.save(&job.dir)? }
        Ok(result)
    }

    #[test]
    fn authenticated_and_separated() {
        let value = "sensitive test message".to_string();
        let mut bytes = crypto::seal(PASS, b"one", &value).unwrap();
        assert_ne!(bytes, crypto::seal(PASS, b"one", &value).unwrap());
        assert!(!String::from_utf8_lossy(&bytes).contains(&value));
        assert_eq!(crypto::open::<String>(PASS, b"one", &bytes).unwrap(), value);
        assert!(crypto::open::<String>(PASS, b"two", &bytes).is_err());
        assert!(crypto::open::<String>("wrong", b"one", &bytes).is_err());
        *bytes.last_mut().unwrap() ^= 1;
        assert!(crypto::open::<String>(PASS, b"one", &bytes).is_err());
        assert!(crypto::open::<String>(PASS, b"one", &bytes[..10]).is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_devices() {
        tokio::task::spawn_blocking(|| {
            let (one, two, shared) = (Temp::new("a"), Temp::new("b"), Temp::new("cloud"));
            let (mut a, mut b) = (one.store(), two.store());
            a.save(Session::new("private server", "servers")).unwrap();
            a.add_folder("empty").unwrap();
            a.memory.links.push("servers/private server".into());
            a.save_memory();
            let mut prefs = a.prefs.clone();
            prefs.set("look.window", "Dark");
            a.save_preferences(prefs).unwrap();
            setup(&a, &shared.0);
            setup(&b, &shared.0);
            assert!(matches!(run(&mut a, Request::Sync).unwrap(), ResultOfSync::Done(_)));
            let path = fs::read_dir(&shared.0).unwrap().next().unwrap().unwrap().path();
            assert!(!String::from_utf8_lossy(&fs::read(&path).unwrap()).contains("private server"));
            let ResultOfSync::Conflict(first, 1) = run(&mut b, Request::Sync).unwrap() else { panic!() };
            run(&mut b, Request::Restore(first[0].clone(), first.clone())).unwrap();
            assert_eq!(a.snapshot().unwrap(), two.store().snapshot().unwrap());
            b.save(Session::new("next", "")).unwrap();
            run(&mut b, Request::Sync).unwrap();
            run(&mut a, Request::Sync).unwrap();
            assert_eq!(b.snapshot().unwrap(), one.store().snapshot().unwrap());
            a.save(Session::new("local-a", "")).unwrap();
            b.save(Session::new("local-b", "")).unwrap();
            run(&mut a, Request::Sync).unwrap();
            let ResultOfSync::Conflict(names, 3) = run(&mut b, Request::Sync).unwrap() else { panic!() };
            assert_eq!(names.len(), 3);
            assert!(run(&mut b, Request::KeepLocal(first)).is_err());
            assert!(b.by_place("local-b").is_some());
            run(&mut b, Request::KeepLocal(names)).unwrap();
            let ResultOfSync::History(names) = run(&mut a, Request::History).unwrap() else { panic!() };
            assert_eq!(names.len(), 4);
            run(&mut a, Request::Restore(names[0].clone(), names)).unwrap();
            assert_eq!(a.sessions.len(), 1);
            run(&mut a, Request::Undo).unwrap();
            assert!(a.by_place("local-a").is_some());
            assert_eq!(fs::read_dir(&shared.0).unwrap().count(), 6);
        }).await.unwrap();
    }

    #[test]
    fn revision_names_are_flat() {
        assert_eq!(version("zshell-v1-000000000010-0123456789abcdef0123456789abcdef.sync"), 10);
        for name in ["../settings", "zshell-v1-000000000001-/etc.sync", "zshell-v1-000000000010-0123456789abcdef0123456789abcdef.sync.part"] {
            assert_eq!(number(name), None);
        }
    }

    fn legacy_bytes(context: &[u8], value: &impl Serialize, phrase: &str) -> Vec<u8> {
        use aes_gcm::{Aes256Gcm, KeyInit, aead::{Aead, Payload}};
        use flate2::{Compression, write::ZlibEncoder};
        use std::io::Write;
        let salt = vault::random::<16>().unwrap();
        let nonce = vault::random::<12>().unwrap();
        let mut key = [0; 32];
        argon2::Argon2::default().hash_password_into(phrase.as_bytes(), &salt, &mut key).unwrap();
        let mut zip = ZlibEncoder::new(Vec::new(), Compression::fast());
        zip.write_all(&serde_json::to_vec(value).unwrap()).unwrap();
        let cipher = Aes256Gcm::new_from_slice(&key).unwrap();
        let payload = cipher.encrypt((&nonce).into(), Payload { msg: &zip.finish().unwrap(), aad: context }).unwrap();
        [&b"ZS01"[..], &salt, &nonce, &payload].concat()
    }

    #[test]
    fn generated_values_and_limits() {
        let a = generate_phrase().unwrap();
        assert_ne!(a, generate_phrase().unwrap());
        assert_eq!(a.len(), 32);
        assert!(check_phrase(&a).is_ok());
        assert!(check_phrase("123456789012345  ").is_err());
        assert!(check_phrase("1234567890123456").is_ok());
        let code = generate_recovery().unwrap();
        assert_eq!(recovery_key(&code).unwrap().len(), 32);
        assert!(recovery_key("ZS02-x").is_err());
        assert!(check_phrase(&code).is_err());
        for len in 0..=170 {
            let mut broken = b"ZS02P".to_vec();
            broken.resize(len, 1);
            assert!(crypto::open::<String>(PASS, b"context", &broken).is_err());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn migrate_and_rotate_without_rewriting_snapshots() {
        tokio::task::spawn_blocking(|| {
            let (one, shared) = (Temp::new("legacy"), Temp::new("cloud-old"));
            let mut a = one.store();
            a.save(Session::new("legacy server", "")).unwrap();
            let old = "old password";
            let name = "zshell-v1-000000000001-12345678901234567890123456789012.sync";
            let r = Revision { data: a.snapshot().unwrap(), seen: vec![] };
            let legacy = legacy_bytes(name.as_bytes(), &r, old);
            fs::write(shared.0.join(name), &legacy).unwrap();
            let mut c = Connection::default();
            c.location = shared.0.to_string_lossy().into_owned();
            let mut p = Profile::new(Provider::Folder, false, &c, PASS).unwrap();
            p.own_backup = false;
            p.connection = STANDARD.encode(legacy_bytes(p.context().as_bytes(), &c, old));
            p.save(a.config_dir()).unwrap();
            store::write_file(&p.backup(a.config_dir()), &STANDARD.encode(legacy_bytes(b"local-backup", &r.data, old))).unwrap();
            assert!(run_with(&mut a, Request::Sync, old).is_err());
            run_with(&mut a, Request::Change(Zeroizing::new(PASS.into())), old).unwrap();
            assert_eq!(fs::read(shared.0.join(name)).unwrap(), legacy);
            assert!(run_with(&mut a, Request::Sync, old).is_err());
            run(&mut a, Request::Sync).unwrap();
            a.save(Session::new("new server", "")).unwrap();
            run(&mut a, Request::Sync).unwrap();
            let ResultOfSync::History(names) = run(&mut a, Request::History).unwrap() else { panic!() };
            assert_eq!(names.len(), 2);
            let second = shared.0.join(&names[1]);
            let v2 = fs::read(&second).unwrap();
            assert!(v2.starts_with(b"ZS02D"));
            let next = "a different sync passphrase";
            run(&mut a, Request::Change(Zeroizing::new(next.into()))).unwrap();
            assert_eq!(fs::read(&second).unwrap(), v2);
            run_with(&mut a, Request::Undo, next).unwrap();
            assert_eq!(a.sessions.len(), 1);
            run_with(&mut a, Request::Restore(name.into(), names), next).unwrap();
            assert_eq!(a.snapshot().unwrap(), r.data);
        }).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn recovery_on_another_device() {
        tokio::task::spawn_blocking(|| {
            let (one, two, shared) = (Temp::new("key-a"), Temp::new("key-b"), Temp::new("cloud-key"));
            let (mut a, mut b) = (one.store(), two.store());
            setup(&a, &shared.0);
            a.save(Session::new("recovered server", "")).unwrap();
            run(&mut a, Request::Sync).unwrap();
            let code = generate_recovery().unwrap();
            run(&mut a, Request::Recovery(code.clone())).unwrap();
            let next = "new passphrase for recovery";
            let mut c = Connection::default();
            c.location = shared.0.to_string_lossy().into_owned();
            let joining = Profile::new(Provider::Folder, false, &c, next).unwrap();
            let count = || fs::read_dir(&shared.0).unwrap().count();
            assert_eq!(count(), 3);
            assert!(run_profile(&mut b, Request::Recover(generate_recovery().unwrap()), next, joining.clone()).is_err());
            assert!(Profile::load(b.config_dir()).unwrap().is_none());
            assert_eq!(count(), 3);
            let ResultOfSync::Conflict(names, 1) = run_profile(&mut b, Request::Recover(code.clone()), next, joining).unwrap() else { panic!() };
            assert!(run_with(&mut b, Request::Recover(code), next).is_err());
            run_with(&mut b, Request::Restore(names[0].clone(), names), next).unwrap();
            assert_eq!(a.snapshot().unwrap(), b.snapshot().unwrap());
            b.save(Session::new("after recovery", "")).unwrap();
            run_with(&mut b, Request::Sync, next).unwrap();
            assert!(run(&mut a, Request::Sync).is_err());
            let latest = Profile::load(b.config_dir()).unwrap().unwrap().key_file;
            fs::remove_file(shared.0.join(latest)).unwrap();
            assert!(run_with(&mut b, Request::Sync, next).is_err());
        }).await.unwrap();
    }
}

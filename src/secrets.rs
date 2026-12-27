//! Passwords in the place the system has for them: the keyring of a Linux desktop, the keychain of macOS, or the
//! credentials of Windows. They are filed under the id of a session, so renaming the session keeps them.
//! With a master password they are locked once more, and a desktop without a keyring gets a file for them.

use crate::os::keyring;
use crate::vault;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tokio::sync::oneshot;
use zeroize::Zeroizing;

pub const PASSWORD: &str = "password";
pub const KEY_PASSWORD: &str = "key password";
pub const PIN: &str = "card pin";

type Asker = Box<dyn Fn() -> oneshot::Receiver<()> + Send + Sync>;

/// Asks the user for the master password.
static ASKER: OnceLock<Asker> = OnceLock::new();
/// One question is enough, however many connections wait for it.
static ASKING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
/// The passwords of a desktop without a keyring, always locked.
static FILE: OnceLock<PathBuf> = OnceLock::new();
static WRITING: Mutex<()> = Mutex::new(());

pub fn start(file: PathBuf, asker: Asker) {
    let _ = FILE.set(file);
    let _ = ASKER.set(asker);
}

/// Makes sure that the master password is known, if there is one.
pub async fn ready() -> Result<(), String> {
    if !vault::is_set() || vault::is_open() { return Ok(()) }
    let _one = ASKING.lock().await;
    if !vault::is_open() && let Some(ask) = ASKER.get() { let _ = ask().await; }
    if vault::is_open() { Ok(()) } else { Err("The master password is missing.".into()) }
}

type Notes = BTreeMap<String, String>;
fn notes() -> Notes { FILE.get().and_then(|f| std::fs::read_to_string(f).ok()).and_then(|t| toml::from_str(&t).ok()).unwrap_or_default() }
fn change_notes(change: impl FnOnce(&mut Notes)) -> Result<(), String> {
    let _one = WRITING.lock().unwrap();
    let Some(file) = FILE.get() else { return Err("There is no place for passwords.".into()) };
    let (old, mut all) = (notes(), notes());
    change(&mut all);
    if all == old { return Ok(()) }
    crate::store::write_file(file, &toml::to_string(&all).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

/// The secret as it is kept, maybe locked.
async fn raw(uid: &str, what: &str) -> Option<Zeroizing<String>> {
    keyring::get(uid, what).await.or_else(|| notes().remove(&format!("{uid} {what}")).map(Zeroizing::new))
}

pub async fn get(uid: &str, what: &str) -> Option<Zeroizing<String>> {
    if uid.is_empty() {
        return None;
    }
    let secret = raw(uid, what).await?;
    if !vault::is_sealed(&secret) { return Some(secret) }
    ready().await.ok()?;
    vault::unseal(&secret).ok()
}

/// The same, and says so when the keyring keeps the user waiting.
pub async fn look_up(uid: &str, what: &str, out: &crate::link::Outlet) -> Option<Zeroizing<String>> {
    let work = get(uid, what);
    tokio::pin!(work);
    match tokio::time::timeout(Duration::from_millis(1500), &mut work).await {
        Ok(found) => found,
        Err(_) => {
            out.tell(crate::link::News::Notice("Waiting for the keyring of the desktop. It may want to be unlocked.".into()));
            work.await
        }
    }
}

pub async fn set(uid: &str, what: &str, session: &str, secret: &str) -> Result<(), String> {
    ready().await?;
    let sealed = if vault::is_set() { Zeroizing::new(vault::seal(secret)?) } else { Zeroizing::new(secret.to_string()) };
    let done = keyring::set(uid, what, &format!("Zshell: {what} for {session}"), &sealed).await;
    match done {
        Err(_) if vault::is_set() => change_notes(|n| { n.insert(format!("{uid} {what}"), sealed.to_string()); }),
        Err(e) => Err(format!("{e} With a master password, Zshell keeps passwords in a file of its own.")),
        Ok(()) => Ok(()),
    }
}

pub async fn forget(uid: &str) -> Result<(), String> {
    let front = format!("{uid} ");
    let had = notes().keys().any(|k| k.starts_with(&front));
    change_notes(|n| n.retain(|k, _| !k.starts_with(&front)))?;
    let done = keyring::forget(uid).await;
    if had { Ok(()) } else { done }
}

/// Changes or removes the master password, and locks all saved passwords again. The old one has to be open.
pub async fn change_master(new: Option<Zeroizing<String>>) -> Result<(), String> {
    ready().await?;
    let ring = keyring::all().await;
    let clear = |text: &str| if vault::is_sealed(text) { vault::unseal(text) } else { Ok(Zeroizing::new(text.to_string())) };
    // Everything is opened before anything changes, so that a problem leaves it all as it was.
    let mut items = vec![];
    for item in ring.unwrap_or_default() {
        let text = clear(&item.secret)?;
        items.push((item, text));
    }
    let kept: Vec<(String, Zeroizing<String>)> = notes().into_iter().map(|(k, v)| Ok((k, clear(&v)?))).collect::<Result<_, String>>()?;
    if new.is_none() && !kept.is_empty() { return Err("This desktop has no keyring, so the passwords cannot be kept without a master password.".into()) }
    tokio::task::spawn_blocking(move || vault::change(new.as_ref().map(|p| p.as_str()))).await.map_err(|e| e.to_string())??;
    let lock = |text: &str| if vault::is_set() { vault::seal(text).map(Zeroizing::new) } else { Ok(Zeroizing::new(text.to_string())) };
    for (item, text) in &items {
        item.change(&lock(text)?).await?;
    }
    let mut again = Notes::new();
    for (k, v) in &kept { again.insert(k.clone(), lock(v)?.to_string()); }
    change_notes(|n| *n = again)
}

/// Locks or opens a text for a script.
pub async fn code(text: &str, lock: bool) -> Result<String, String> {
    ready().await?;
    let own = FILE.get().ok_or("There is no place for the key.")?.with_file_name("script-key");
    vault::code(text, lock, &own)
}

//! The master password. It locks the saved passwords once more, before they go into the keyring. Without it
//! nobody can read them, not even programs that may open the keyring. Only a salt and a test value are kept.

use aes_gcm::aead::Aead;
use aes_gcm::{Aes256Gcm, KeyInit};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use zeroize::Zeroizing;

type Key = Zeroizing<[u8; 32]>;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Head { salt: String, check: String }

struct Vault { file: PathBuf, head: Option<Head>, key: Option<Key> }

static VAULT: Mutex<Option<Vault>> = Mutex::new(None);

const MARK: &str = "zshell-1:";
const CHECK: &str = "Zshell";

pub(crate) fn random<const N: usize>() -> Result<[u8; N], String> {
    use rand::TryRng;
    let mut bytes = [0; N];
    rand::rngs::SysRng.try_fill_bytes(&mut bytes).map_err(|e| e.to_string())?;
    Ok(bytes)
}

pub(crate) fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }
fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) { return None }
    text.as_bytes().chunks(2).map(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()).collect()
}

/// Takes a while on purpose, so that nobody can try many passwords.
fn stretch(password: &str, salt: &[u8]) -> Result<Key, String> {
    let mut key = Zeroizing::new([0; 32]);
    argon2::Argon2::default().hash_password_into(password.as_bytes(), salt, &mut key[..]).map_err(|e| e.to_string())?;
    Ok(key)
}

fn seal_with(key: &Key, text: &str) -> Result<String, String> {
    let nonce: [u8; 12] = random()?;
    let cipher = Aes256Gcm::new_from_slice(&key[..]).map_err(|e| e.to_string())?;
    let sealed = cipher.encrypt(&nonce.into(), text.as_bytes()).map_err(|e| e.to_string())?;
    Ok(format!("{MARK}{}{}", hex(&nonce), hex(&sealed)))
}

fn unseal_with(key: &Key, text: &str) -> Option<Zeroizing<String>> {
    let bytes = unhex(text.strip_prefix(MARK)?)?;
    let (nonce, sealed) = bytes.split_at_checked(12)?;
    let nonce: [u8; 12] = nonce.try_into().ok()?;
    let clear = Aes256Gcm::new_from_slice(&key[..]).ok()?.decrypt(&nonce.into(), sealed).ok()?;
    String::from_utf8(clear).ok().map(Zeroizing::new)
}

/// Reads whether there is a master password.
pub fn start(config: &Path) {
    let file = config.join("master.toml");
    let head = std::fs::read_to_string(&file).ok().and_then(|t| toml::from_str(&t).ok());
    *VAULT.lock().unwrap() = Some(Vault { file, head, key: None });
}

pub fn is_set() -> bool { VAULT.lock().unwrap().as_ref().is_some_and(|v| v.head.is_some()) }
pub fn is_open() -> bool { VAULT.lock().unwrap().as_ref().is_some_and(|v| v.key.is_some()) }
pub fn is_sealed(text: &str) -> bool { text.starts_with(MARK) }

/// Whether this is the master password. The right one also opens the passwords. Slow.
pub fn open(password: &str) -> bool {
    let Some(head) = VAULT.lock().unwrap().as_ref().and_then(|v| v.head.clone()) else { return false };
    let Some(key) = unhex(&head.salt).and_then(|salt| stretch(password, &salt).ok()) else { return false };
    if unseal_with(&key, &head.check).is_none_or(|t| *t != CHECK) { return false }
    if let Some(v) = &mut *VAULT.lock().unwrap() { v.key = Some(key) }
    true
}

fn key() -> Result<Key, String> { VAULT.lock().unwrap().as_ref().and_then(|v| v.key.clone()).ok_or("The master password is needed for this.".into()) }

pub fn seal(text: &str) -> Result<String, String> { seal_with(&key()?, text) }
pub fn unseal(text: &str) -> Result<Zeroizing<String>, String> { unseal_with(&key()?, text).ok_or("This was locked with another master password.".into()) }

/// A new master password, or none. Whoever calls this locks what is saved once more. Slow.
pub fn change(password: Option<&str>) -> Result<(), String> {
    let new = match password {
        Some(p) => {
            let salt: [u8; 16] = random()?;
            let key = stretch(p, &salt)?;
            Some((Head { salt: hex(&salt), check: seal_with(&key, CHECK)? }, key))
        }
        None => None,
    };
    let mut vault = VAULT.lock().unwrap();
    let v = vault.as_mut().ok_or("There is no place for it.")?;
    match &new {
        Some((head, _)) => crate::store::write_file(&v.file, &toml::to_string(head).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?,
        None => if let Err(e) = std::fs::remove_file(&v.file) && e.kind() != std::io::ErrorKind::NotFound { return Err(e.to_string()) },
    }
    (v.head, v.key) = match new { Some((h, k)) => (Some(h), Some(k)), None => (None, None) };
    Ok(())
}

/// Remembers a password only well enough to know it again, for locking the window.
pub struct Print { salt: [u8; 16], key: Key }

impl Print {
    pub fn new(password: &str) -> Result<Print, String> { let salt = random()?; Ok(Print { salt, key: stretch(password, &salt)? }) }
    pub fn is(&self, password: &str) -> bool { stretch(password, &self.salt).is_ok_and(|k| k[..].iter().zip(&self.key[..]).fold(0, |d, (a, b)| d | (a ^ b)) == 0) }
}

/// Text for scripts, locked with the master password or else with a key that stays on this computer.
pub fn code(text: &str, lock: bool, own: &Path) -> Result<String, String> {
    let key = match key() {
        Ok(k) => k,
        Err(e) if is_set() => return Err(e),
        Err(_) => {
            let found = std::fs::read_to_string(own).ok().and_then(|t| unhex(t.trim())).and_then(|b| <[u8; 32]>::try_from(b).ok());
            match found { Some(k) => Zeroizing::new(k), None => { let k = random()?; crate::store::write_file(own, &hex(&k)).map_err(|e| e.to_string())?; Zeroizing::new(k) } }
        }
    };
    if lock { seal_with(&key, text) } else { unseal_with(&key, text).map(|t| t.to_string()).ok_or("This text was not made here with Encrypt.".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_password_opens() {
        let folder = std::env::temp_dir().join(format!("zshell-vault-{}", crate::store::new_uid()));
        start(&folder);
        assert!(!is_set() && !open("x"));
        let own = folder.join("key");
        let coded = code("hello", true, &own).unwrap();
        assert_eq!(code(&coded, false, &own).unwrap(), "hello");
        change(Some("first")).unwrap();
        let sealed = seal("secret").unwrap();
        assert!(is_sealed(&sealed) && !sealed.contains("secret"));
        assert_ne!(sealed, seal("secret").unwrap());
        start(&folder);
        assert!(is_set() && !is_open() && unseal(&sealed).is_err() && !open("second") && !is_open() && open("first"));
        assert_eq!(*unseal(&sealed).unwrap(), "secret");
        assert!(unseal(&sealed.replace("1:", "1:00")).is_err());
        change(None).unwrap();
        assert!(!is_set() && !folder.join("master.toml").exists());
        let print = Print::new("a").unwrap();
        assert!(print.is("a") && !print.is("b"));
        let _ = std::fs::remove_dir_all(folder);
    }
}

//! Passwords in the keychain of the user. macOS may ask whether this program is allowed to read them.

use security_framework::base::Error;
use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
use security_framework::passwords::{PasswordOptions, delete_generic_password, get_generic_password, set_generic_password_options};
use zeroize::Zeroizing;

const SERVICE: &str = "Zshell";
/// There is no such entry.
const MISSING: i32 = -25300;

/// One password that is kept.
pub struct Kept { account: String, label: String, pub secret: Zeroizing<String> }

fn account(uid: &str, what: &str) -> String { format!("{uid}/{what}") }
fn fault(e: Error) -> String { format!("The keychain did not do it: {e}") }

/// The keychain may show a window of its own, so this must not hold up anything else.
async fn aside<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> { tokio::task::spawn_blocking(work).await.map_err(|e| e.to_string())? }

fn read(account: &str) -> Option<Zeroizing<String>> {
    let bytes = Zeroizing::new(get_generic_password(SERVICE, account).ok()?);
    std::str::from_utf8(&bytes).ok().map(|s| Zeroizing::new(s.to_string()))
}

fn write(account: &str, label: &str, secret: &str) -> Result<(), String> {
    let mut options = PasswordOptions::new_generic_password(SERVICE, account);
    options.set_label(&format!("Zshell: {label}"));
    set_generic_password_options(secret.as_bytes(), options).map_err(fault)
}

/// Account and label of all entries. Their passwords have to be asked for one by one.
fn list() -> Result<Vec<(String, String)>, String> {
    let found = ItemSearchOptions::new().class(ItemClass::generic_password()).service(SERVICE).limit(Limit::All).load_attributes(true).search();
    let found = match found { Err(e) if e.code() == MISSING => vec![], found => found.map_err(fault)? };
    Ok(found.iter().filter_map(|f| {
        let mut all = f.simplify_dict()?;
        let label = all.remove("labl").unwrap_or_default();
        Some((all.remove("acct")?, label.strip_prefix("Zshell: ").unwrap_or(&label).to_string()))
    }).collect())
}

pub async fn get(uid: &str, what: &str) -> Option<Zeroizing<String>> {
    let account = account(uid, what);
    aside(move || Ok(read(&account))).await.ok()?
}

pub async fn set(uid: &str, what: &str, label: &str, secret: &str) -> Result<(), String> {
    let (account, label, secret) = (account(uid, what), label.to_string(), Zeroizing::new(secret.to_string()));
    aside(move || write(&account, &label, &secret)).await
}

/// Everything of one session.
pub async fn forget(uid: &str) -> Result<(), String> {
    let front = account(uid, "");
    aside(move || {
        for (account, _) in list()?.iter().filter(|(a, _)| a.starts_with(&front)) {
            match delete_generic_password(SERVICE, account) { Err(e) if e.code() != MISSING => return Err(fault(e)), _ => {} }
        }
        Ok(())
    }).await
}

pub async fn all() -> Result<Vec<Kept>, String> {
    aside(|| Ok(list()?.into_iter().filter_map(|(account, label)| Some(Kept { secret: read(&account)?, account, label })).collect())).await
}

impl Kept {
    pub async fn change(&self, secret: &str) -> Result<(), String> {
        let (account, label, secret) = (self.account.clone(), self.label.clone(), Zeroizing::new(secret.to_string()));
        aside(move || write(&account, &label, &secret)).await
    }
}

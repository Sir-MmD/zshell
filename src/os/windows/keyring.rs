//! Passwords in the credentials of Windows, which only this user can open.

use super::wide;
use windows_sys::Win32::Foundation::{ERROR_NOT_FOUND, GetLastError};
use windows_sys::Win32::Security::Credentials::{CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredEnumerateW, CredFree, CredReadW, CredWriteW};
use zeroize::Zeroizing;

/// One password that is kept.
pub struct Kept { name: String, label: String, pub secret: Zeroizing<String> }

fn name(uid: &str, what: &str) -> String { format!("Zshell/{uid}/{what}") }
fn fault() -> String { format!("The credentials of Windows did not take it: {}", std::io::Error::last_os_error()) }

/// # Safety
/// `c` has to come from Windows and not be freed yet.
unsafe fn kept(c: *const CREDENTIALW) -> Kept {
    // SAFETY: Windows fills all fields, and says how long the secret is. Texts end with a zero.
    unsafe {
        let text = |p: *const u16| if p.is_null() { String::new() } else { String::from_utf16_lossy(&(0..).map(|i| p.add(i).read_unaligned()).take_while(|c| *c != 0).collect::<Vec<_>>()) };
        // Nobody promises that the entries of a list begin where such things usually do.
        let c = c.read_unaligned();
        let secret = if c.CredentialBlob.is_null() { &[][..] } else { std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize) };
        Kept { name: text(c.TargetName), label: text(c.UserName), secret: Zeroizing::new(String::from_utf8_lossy(secret).into_owned()) }
    }
}

fn write(name: &str, label: &str, secret: &str) -> Result<(), String> {
    if secret.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize { return Err("This is too long for the credentials of Windows.".into()) }
    let (mut name, mut label) = (wide(name), wide(label));
    let mut secret = Zeroizing::new(secret.as_bytes().to_vec());
    // SAFETY: zero is fine for every field of this plain structure.
    let mut c: CREDENTIALW = unsafe { std::mem::zeroed() };
    (c.Type, c.Persist) = (CRED_TYPE_GENERIC, CRED_PERSIST_LOCAL_MACHINE);
    (c.TargetName, c.UserName) = (name.as_mut_ptr(), label.as_mut_ptr());
    (c.CredentialBlob, c.CredentialBlobSize) = (secret.as_mut_ptr(), secret.len() as u32);
    // SAFETY: everything `c` points to lives until the call is over.
    if unsafe { CredWriteW(&c, 0) } != 0 { Ok(()) } else { Err(fault()) }
}

fn delete(name: &str) -> Result<(), String> {
    let name = wide(name);
    // SAFETY: the name ends with a zero, and the error is read before anything else happens.
    if unsafe { CredDeleteW(name.as_ptr(), CRED_TYPE_GENERIC, 0) != 0 || GetLastError() == ERROR_NOT_FOUND } { Ok(()) } else { Err(fault()) }
}

fn find(filter: &str) -> Result<Vec<Kept>, String> {
    let filter = wide(filter);
    let (mut n, mut all) = (0, std::ptr::null_mut());
    // SAFETY: Windows writes the number and the list, which is read only for that many entries and freed once.
    unsafe {
        if CredEnumerateW(filter.as_ptr(), 0, &mut n, &mut all) == 0 { return if GetLastError() == ERROR_NOT_FOUND { Ok(vec![]) } else { Err(fault()) } }
        let found = std::slice::from_raw_parts(all, n as usize).iter().map(|c| kept(*c)).collect();
        CredFree(all.cast());
        Ok(found)
    }
}

pub async fn get(uid: &str, what: &str) -> Option<Zeroizing<String>> {
    let name = wide(&name(uid, what));
    let mut c = std::ptr::null_mut();
    // SAFETY: the name ends with a zero. What Windows returns is read before it is freed, once.
    unsafe {
        if CredReadW(name.as_ptr(), CRED_TYPE_GENERIC, 0, &mut c) == 0 { return None }
        let found = kept(c);
        CredFree(c.cast());
        Some(found.secret)
    }
}

pub async fn set(uid: &str, what: &str, label: &str, secret: &str) -> Result<(), String> { write(&name(uid, what), label, secret) }

/// Everything of one session.
pub async fn forget(uid: &str) -> Result<(), String> { find(&format!("Zshell/{uid}/*"))?.iter().try_for_each(|k| delete(&k.name)) }

pub async fn all() -> Result<Vec<Kept>, String> { find("Zshell/*") }

impl Kept {
    pub async fn change(&self, secret: &str) -> Result<(), String> { write(&self.name, &self.label, secret) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn passwords_come_and_go() {
        let uid = crate::store::new_uid();
        set(&uid, "password", "a test", "pä$$").await.unwrap();
        set(&uid, "card pin", "a test", "1234").await.unwrap();
        assert_eq!(get(&uid, "password").await.unwrap().as_str(), "pä$$");
        let mine: Vec<_> = all().await.unwrap().into_iter().filter(|k| k.name.contains(&uid)).collect();
        assert_eq!(mine.len(), 2);
        mine[0].change("new").await.unwrap();
        forget(&uid).await.unwrap();
        assert!(get(&uid, "password").await.is_none() && get(&uid, "card pin").await.is_none());
        forget(&uid).await.unwrap();
    }
}

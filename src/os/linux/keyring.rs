//! Passwords in the keyring of the desktop: KWallet, GNOME Keyring and others.

use oo7::{Item, Keyring};
use std::time::Duration;
use zeroize::Zeroizing;

/// One password that is kept.
pub struct Kept { item: Item, pub secret: Zeroizing<String> }

fn labels<'a>(uid: &'a str, what: &'a str) -> Vec<(&'a str, &'a str)> { vec![("application", "zshell"), ("session", uid), ("kind", what)] }

/// The keyring may show its own window to be unlocked, so this waits patiently.
async fn patient<T>(work: impl Future<Output = oo7::Result<T>>) -> Result<T, String> {
    match tokio::time::timeout(Duration::from_secs(120), work).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(format!("The desktop keyring did not answer: {e}")),
        Err(_) => Err("The desktop keyring did not answer in time.".into()),
    }
}

fn text(secret: &oo7::Secret) -> Option<Zeroizing<String>> { std::str::from_utf8(secret.as_bytes()).ok().map(|s| Zeroizing::new(s.to_string())) }

pub async fn get(uid: &str, what: &str) -> Option<Zeroizing<String>> {
    let found = patient(async {
        let ring = Keyring::new().await?;
        let Some(item) = ring.search_items(&labels(uid, what)).await?.into_iter().next() else { return Ok(None) };
        if item.is_locked().await? { item.unlock().await? }
        item.secret().await.map(Some)
    });
    text(&found.await.ok()??)
}

pub async fn set(uid: &str, what: &str, label: &str, secret: &str) -> Result<(), String> {
    patient(async {
        let ring = Keyring::new().await?;
        ring.unlock().await?;
        ring.create_item(label, &labels(uid, what), secret, true).await
    })
    .await
}

/// Everything of one session.
pub async fn forget(uid: &str) -> Result<(), String> {
    patient(async {
        let ring = Keyring::new().await?;
        ring.unlock().await?;
        ring.delete(&vec![("application", "zshell"), ("session", uid)]).await
    })
    .await
}

pub async fn all() -> Result<Vec<Kept>, String> {
    patient(async {
        let ring = Keyring::new().await?;
        ring.unlock().await?;
        let mut all = vec![];
        for item in ring.search_items(&vec![("application", "zshell")]).await? {
            if let Some(secret) = text(&item.secret().await?) { all.push(Kept { item, secret }) }
        }
        Ok(all)
    })
    .await
}

impl Kept {
    pub async fn change(&self, secret: &str) -> Result<(), String> { patient(async { self.item.set_secret(secret).await }).await }
}

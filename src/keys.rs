//! The user's own keys in `~/.ssh`.

use russh::keys::ssh_key::{Algorithm, EcdsaCurve, LineEnding, PrivateKey, private::{KeypairData, RsaKeypair}};
use crate::os;
use std::io::Write;
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// Private key files, found by their first line.
pub fn list() -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(crate::store::home().join(".ssh")) else { return vec![] };
    let private = |p: &PathBuf| {
        use std::io::Read;
        let mut start = [0u8; 40];
        let read = std::fs::File::open(p).and_then(|mut f| f.read(&mut start)).unwrap_or(0);
        let start = String::from_utf8_lossy(&start[..read]).into_owned();
        p.is_file() && (start.starts_with("-----BEGIN ") && start.contains("PRIVATE KEY") || start.starts_with("PuTTY-User-Key-File-"))
    };
    let mut keys: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(private).collect();
    keys.sort();
    keys
}

pub fn locked(path: &Path) -> bool {
    let text = Zeroizing::new(std::fs::read_to_string(path).unwrap_or_default());
    matches!(russh::keys::decode_secret_key(&text, None), Err(russh::keys::Error::KeyIsEncrypted))
}

/// Makes a key pair in `~/.ssh`. `kind`: 0 ED25519, 1 ECDSA, 2 RSA.
pub fn create(name: &str, kind: i32, comment: &str, password: &str) -> Result<(), String> {
    if let Some(problem) = crate::store::bad_name(name) {
        return Err(problem.replace("the session", "the key"));
    }
    let dir = crate::store::home().join(".ssh");
    let (path, public) = (dir.join(name), dir.join(format!("{name}.pub")));
    if path.exists() || public.exists() {
        return Err(format!("There is already a file called {name} in ~/.ssh."));
    }
    let failed = |e: russh::keys::ssh_key::Error| format!("Could not create the key: {e}");
    let mut rng = russh::keys::key::safe_rng();
    let mut key = match kind {
        2 => PrivateKey::new(KeypairData::from(RsaKeypair::random(&mut rng, 4096).map_err(failed)?), comment).map_err(failed)?,
        k => {
            let algorithm = if k == 1 { Algorithm::Ecdsa { curve: EcdsaCurve::NistP256 } } else { Algorithm::Ed25519 };
            PrivateKey::random(&mut rng, algorithm).map_err(failed)?
        }
    };
    key.set_comment(comment);
    let shared = key.public_key().to_openssh().map_err(failed)?;
    if !password.is_empty() {
        key = key.encrypt(&mut rng, password).map_err(failed)?;
    }
    let text = key.to_openssh(LineEnding::LF).map_err(failed)?;
    if !dir.exists() {
        os::files::private_folder(&dir).map_err(|e| format!("Could not create ~/.ssh: {e}"))?;
    }
    // create_new makes sure that nothing is ever overwritten.
    let write = |path: &Path, text: &str| {
        let file = os::files::private(std::fs::OpenOptions::new().write(true).create_new(true)).open(path);
        file.and_then(|mut f| f.write_all(text.as_bytes())).map_err(|e| format!("Could not write {}: {e}", path.display()))
    };
    write(&path, &text)?;
    write(&public, &format!("{}\n", shared.trim()))?;
    let _ = os::files::set_mode(&public, 0o644);
    Ok(())
}

/// Deletes a key pair.
pub fn remove(path: &Path) -> Result<(), String> {
    std::fs::remove_file(path).map_err(|e| format!("Could not delete {}: {e}", path.display()))?;
    let mut public = path.as_os_str().to_os_string();
    public.push(".pub");
    let _ = std::fs::remove_file(public);
    Ok(())
}

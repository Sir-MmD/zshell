//! Host keys the user has trusted, shared with OpenSSH in `~/.ssh/known_hosts`.

use hmac::{Hmac, KeyInit, Mac};
use russh::keys::ssh_key::known_hosts::{Entry, HostPatterns, Marker};
use russh::keys::{HashAlg, PublicKey};
use std::path::PathBuf;

#[derive(Debug, PartialEq)]
pub enum Verdict {
    Known,
    Unknown,
    /// Another key of the same type is on file. Holds its fingerprint.
    Changed(String),
    Revoked,
}

pub fn file() -> PathBuf {
    crate::store::home().join(".ssh/known_hosts")
}

/// The user's file and the system's.
pub fn read_all() -> String {
    let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
    format!("{}\n{}", read(file()), read(crate::os::KNOWN_HOSTS.into()))
}

fn label(host: &str, port: u16) -> String {
    let host = host.to_ascii_lowercase();
    if port == 22 { host } else { format!("[{host}]:{port}") }
}

/// Matches `*` and `?` the way OpenSSH does.
pub fn glob(pattern: &str, text: &str) -> bool {
    fn step(p: &[u8], t: &[u8]) -> bool {
        match p.split_first() {
            None => t.is_empty(),
            Some((b'*', rest)) => (0..=t.len()).any(|i| step(rest, &t[i..])),
            Some((b'?', rest)) => !t.is_empty() && step(rest, &t[1..]),
            Some((c, rest)) => t.first().is_some_and(|x| x.eq_ignore_ascii_case(c)) && step(rest, &t[1..]),
        }
    }
    // Repeated stars mean the same as one, and would only cost time.
    let mut short = String::new();
    pattern.chars().for_each(|c| if c != '*' || !short.ends_with('*') { short.push(c) });
    step(short.as_bytes(), text.as_bytes())
}

fn matches(patterns: &HostPatterns, label: &str) -> bool {
    match patterns {
        HostPatterns::Patterns(list) => {
            let mut hit = false;
            for p in list {
                match p.strip_prefix('!') {
                    Some(p) if glob(p, label) => return false,
                    Some(_) => {}
                    None => hit |= glob(p, label),
                }
            }
            hit
        }
        HostPatterns::HashedName { salt, hash } => Hmac::<sha1::Sha1>::new_from_slice(salt)
            .is_ok_and(|mac| mac.chain_update(label).verify_slice(hash).is_ok()),
    }
}

fn entries(text: &str) -> impl Iterator<Item = (usize, Entry)> {
    text.lines().enumerate().filter_map(|(i, line)| {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        // Tabs and repeated spaces are allowed between the parts.
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        line.parse().ok().map(|e| (i, e))
    })
}

pub fn check(text: &str, host: &str, port: u16, key: &PublicKey) -> Verdict {
    let label = label(host, port);
    let mut verdict = Verdict::Unknown;
    for (_, entry) in entries(text).filter(|(_, e)| matches(e.host_patterns(), &label)) {
        let same = entry.public_key().key_data() == key.key_data();
        match entry.marker() {
            Some(Marker::Revoked) if same => return Verdict::Revoked,
            Some(_) => {}
            None if same => verdict = Verdict::Known,
            None if verdict == Verdict::Unknown && entry.public_key().algorithm() == key.algorithm() => {
                verdict = Verdict::Changed(entry.public_key().fingerprint(HashAlg::Sha256).to_string());
            }
            None => {}
        }
    }
    verdict
}

/// Names of the key types on file for a host, so the server can be asked for one of those.
pub fn types(text: &str, host: &str, port: u16) -> Vec<String> {
    let label = label(host, port);
    entries(text)
        .filter(|(_, e)| e.marker().is_none() && matches(e.host_patterns(), &label))
        .map(|(_, e)| e.public_key().algorithm().to_string())
        .collect()
}

/// Adds a key. With `replace`, other keys of this type for the host are removed first.
pub fn trust(host: &str, port: u16, key: &PublicKey, replace: bool) -> Result<(), String> {
    let path = file();
    let label = label(host, port);
    let old = std::fs::read_to_string(&path).unwrap_or_default();
    let mut lines: Vec<&str> = old.lines().collect();
    if replace {
        let gone: Vec<usize> = entries(&old)
            .filter(|(_, e)| e.marker().is_none() && matches(e.host_patterns(), &label) && e.public_key().algorithm() == key.algorithm())
            .map(|(i, _)| i)
            .collect();
        lines = lines.into_iter().enumerate().filter(|(i, _)| !gone.contains(i)).map(|(_, l)| l).collect();
    }
    let mut plain = key.clone();
    plain.set_comment("");
    let line = format!("{label} {}", plain.to_openssh().map_err(|e| e.to_string())?.trim());
    lines.push(&line);
    save(&old, &(lines.join("\n") + "\n"))
}

/// Everything on file: line number, hosts, type and fingerprint.
pub fn list() -> Vec<(usize, String, String, String)> {
    let text = std::fs::read_to_string(file()).unwrap_or_default();
    entries(&text)
        .map(|(i, e)| {
            let hosts = match e.host_patterns() {
                HostPatterns::Patterns(p) => p.join(", "),
                HostPatterns::HashedName { .. } => "(hidden name)".into(),
            };
            let kind = e.public_key().algorithm();
            (i, hosts, kind_name(kind.as_str()), e.public_key().fingerprint(HashAlg::Sha256).to_string())
        })
        .collect()
}

pub fn kind_name(algorithm: &str) -> String {
    match algorithm {
        "ssh-ed25519" => "ED25519".into(),
        a if a.starts_with("ecdsa-sha2-nistp") => format!("ECDSA {}", &a[16..]),
        a if a.contains("rsa") => "RSA".into(),
        a => a.to_uppercase(),
    }
}

/// Forgets one line, if it still has this fingerprint.
pub fn forget(line: usize, print: &str) -> Result<(), String> {
    let old = std::fs::read_to_string(file()).map_err(|e| e.to_string())?;
    let same = entries(&old).any(|(i, e)| i == line && e.public_key().fingerprint(HashAlg::Sha256).to_string() == print);
    if !same {
        return Err("The list has changed. Open it again.".into());
    }
    let rest: String = old.lines().enumerate().filter(|(i, _)| *i != line).map(|(_, l)| format!("{l}\n")).collect();
    save(&old, &rest)
}

fn save(old: &str, new: &str) -> Result<(), String> {
    let path = file();
    let dir = path.parent().unwrap();
    if !dir.exists() {
        crate::os::files::private_folder(dir).map_err(|e| format!("Could not create {}: {e}", dir.display()))?;
    }
    // Follow a link, so a known_hosts kept elsewhere stays a link.
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    let write = |p: &std::path::Path, t: &str| crate::store::write_file(p, t).map_err(|e| format!("Could not save {}: {e}", p.display()));
    // Lines disappear only with a copy left behind, like ssh-keygen does.
    if !new.starts_with(old.trim_end()) {
        write(&path.with_file_name("known_hosts.old"), old)?;
    }
    write(&path, new)
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";
    const B: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G1sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X";

    fn key(s: &str) -> PublicKey { s.parse().unwrap() }

    #[test]
    fn checks_hosts() {
        let file = format!("# note\nweb.example.net,10.0.0.1\t{A}\n[alt.example.net]:2222 {A} comment\n*.lab,!bad.lab {A}\n@revoked * {B}\n");
        assert_eq!(check(&file, "WEB.example.net", 22, &key(A)), Verdict::Known);
        assert_eq!(check(&file, "10.0.0.1", 22, &key(A)), Verdict::Known);
        assert_eq!(check(&file, "alt.example.net", 2222, &key(A)), Verdict::Known);
        assert_eq!(check(&file, "alt.example.net", 22, &key(A)), Verdict::Unknown);
        assert_eq!(check(&file, "x.lab", 22, &key(A)), Verdict::Known);
        assert_eq!(check(&file, "bad.lab", 22, &key(A)), Verdict::Unknown);
        assert_eq!(check(&file, "web.example.net", 22, &key(B)), Verdict::Revoked);
        let file = format!("web.example.net {A}\n");
        assert!(matches!(check(&file, "web.example.net", 22, &key(B)), Verdict::Changed(p) if p.starts_with("SHA256:")));
        assert_eq!(types(&file, "web.example.net", 22), ["ssh-ed25519"]);
    }

    #[test]
    fn reads_hidden_names() {
        // Made with: ssh-keygen -H for "web.example.net".
        let salt = [7u8; 20];
        let hash = Hmac::<sha1::Sha1>::new_from_slice(&salt).unwrap().chain_update("web.example.net").finalize().into_bytes();
        let p = HostPatterns::HashedName { salt: salt.to_vec(), hash: hash.into() };
        assert!(matches(&p, "web.example.net"));
        assert!(!matches(&p, "db.example.net"));
    }

    #[test]
    fn patterns() {
        assert!(glob("*.example.*", "a.example.net"));
        assert!(glob("web-?", "web-1"));
        assert!(!glob("web-?", "web-10"));
        assert!(!glob(&"*a".repeat(40), &"b".repeat(200)));
    }
}

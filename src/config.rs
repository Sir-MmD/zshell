//! Reads `~/.ssh/config`, for importing sessions and for filling in what a session leaves empty.

use crate::known::glob;
use std::path::{Path, PathBuf};

/// The patterns after `Host`, and the settings below it.
type Block = (Vec<String>, Vec<(String, String)>);

#[derive(Debug, Default)]
pub struct Config {
    blocks: Vec<Block>,
}

/// What the file says about one host. The first value found wins, like in OpenSSH.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Found {
    pub host: Option<String>,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub keys: Vec<PathBuf>,
    pub only_these_keys: bool,
    pub jump: Vec<String>,
}

pub fn load() -> Config {
    let mut config = Config::default();
    config.blocks.push((vec!["*".into()], vec![]));
    config.read(&crate::store::home().join(".ssh/config"), 0);
    config
}

impl Config {
    fn read(&mut self, path: &Path, depth: usize) {
        if let Ok(text) = std::fs::read_to_string(path) {
            self.parse(&text, depth);
        }
    }

    fn parse(&mut self, text: &str, depth: usize) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let split = line.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(line.len());
            let word = line[..split].to_ascii_lowercase();
            let rest = line[split..].trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim();
            match word.as_str() {
                "host" => self.blocks.push((words(rest), vec![])),
                // Conditions other than the host name are not understood, so such a part never applies.
                "match" if rest.eq_ignore_ascii_case("all") => self.blocks.push((vec!["*".into()], vec![])),
                "match" => self.blocks.push((vec![], vec![])),
                "include" if depth < 8 => {
                    let within = self.blocks.last().map(|b| b.0.clone()).unwrap_or_default();
                    for path in words(rest).iter().flat_map(|p| included(p)) {
                        self.read(&path, depth + 1);
                    }
                    // What follows belongs to the part the include was in.
                    self.blocks.push((within, vec![]));
                }
                _ => {
                    if let Some(block) = self.blocks.last_mut() {
                        block.1.push((word, rest.to_string()));
                    }
                }
            }
        }
    }

    /// Host names that are not patterns, in file order.
    pub fn hosts(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for name in self.blocks.iter().flat_map(|b| &b.0) {
            if !name.contains(['*', '?', '!']) && !out.contains(name) {
                out.push(name.clone());
            }
        }
        out
    }

    pub fn lookup(&self, alias: &str) -> Found {
        let mut f = Found::default();
        let mut jump: Option<String> = None;
        let mut only = None;
        for (patterns, options) in &self.blocks {
            let refused = patterns.iter().filter_map(|p| p.strip_prefix('!')).any(|p| glob(p, alias));
            if refused || !patterns.iter().any(|p| !p.starts_with('!') && glob(p, alias)) {
                continue;
            }
            for (word, value) in options {
                let one = || words(value).into_iter().next().unwrap_or_default();
                match word.as_str() {
                    "hostname" => { f.host.get_or_insert_with(|| one().replace("%h", alias)); }
                    "user" => { f.user.get_or_insert_with(one); }
                    "port" => f.port = f.port.or(one().parse().ok()),
                    "identityfile" if one() != "none" => f.keys.push(crate::store::expand(&one().replace("%d", "~"))),
                    "identitiesonly" => { only.get_or_insert(one().eq_ignore_ascii_case("yes")); }
                    "proxyjump" => { jump.get_or_insert_with(one); }
                    _ => {}
                }
            }
        }
        f.only_these_keys = only.unwrap_or(false);
        f.jump = jump.filter(|j| j != "none").map(|j| j.split(',').map(|s| s.trim().to_string()).collect()).unwrap_or_default();
        f
    }
}

/// Splits at spaces, keeping quoted parts together.
fn words(text: &str) -> Vec<String> {
    let (mut out, mut word, mut quoted, mut any) = (vec![], String::new(), false, false);
    for c in text.chars() {
        match c {
            '"' => { quoted = !quoted; any = true; }
            c if c.is_whitespace() && !quoted => {
                if any { out.push(std::mem::take(&mut word)); }
                any = false;
            }
            '#' if !quoted && !any => return out,
            c => { word.push(c); any = true; }
        }
    }
    if any { out.push(word); }
    out
}

fn included(pattern: &str) -> Vec<PathBuf> {
    let path = crate::store::expand(pattern);
    let path = if path.is_absolute() { path } else { crate::store::home().join(".ssh").join(path) };
    let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if !name.contains(['*', '?']) {
        return vec![path];
    }
    let Some(entries) = path.parent().and_then(|p| std::fs::read_dir(p).ok()) else { return vec![] };
    let mut found: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| { let n = e.file_name(); let n = n.to_string_lossy(); !n.starts_with('.') && glob(&name, &n) })
        .map(|e| e.path())
        .collect();
    found.sort();
    found
}

/// Splits "user@host:port", also with "ssh://" in front and IPv6 in brackets.
pub fn address(text: &str) -> Option<(Option<String>, String, Option<u16>)> {
    let text = text.trim().trim_start_matches("ssh://").trim_end_matches('/');
    let (user, rest) = match text.rsplit_once('@') {
        Some((u, r)) => (Some(u.to_string()).filter(|u| !u.is_empty()), r),
        None => (None, text),
    };
    let (host, port) = if let Some(rest) = rest.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        (host, after.strip_prefix(':'))
    } else if rest.matches(':').count() == 1 {
        let (host, port) = rest.split_once(':')?;
        (host, Some(port))
    } else {
        (rest, None)
    };
    let port = match port {
        Some(p) => Some(p.parse().ok().filter(|p| *p > 0)?),
        None => None,
    };
    let fine = !host.is_empty() && !host.starts_with('-') && !host.contains(|c: char| c.is_whitespace() || c.is_control() || c == '/');
    fine.then(|| (user, host.to_string(), port))
}

/// A typed address, or a link as other programs hand it over: "sftp://user:password@host:port/folder".
#[derive(Debug, Default, PartialEq)]
pub struct Link {
    /// What to connect to, without the folder and the password.
    pub place: String,
    /// The whole link without its password, which must not end up in a list or a file.
    pub plain: String,
    pub password: Option<String>,
    pub folder: Option<Vec<u8>>,
}

pub fn link(text: &str) -> Link {
    let text = text.trim();
    let Some((protocol, rest)) = text.split_once("://") else {
        return Link { place: text.into(), plain: text.into(), ..Link::default() };
    };
    let (server, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (user, host) = server.rsplit_once('@').map_or((None, server), |(u, h)| (Some(u), h));
    let (user, password) = match user.map(|u| u.split_once(':').unwrap_or((u, ""))) {
        Some((u, p)) => (Some(u), Some(p).filter(|p| !p.is_empty())),
        None => (None, None),
    };
    let readable = |t: &str| String::from_utf8_lossy(&unescape(t)).into_owned();
    let at = |user: Option<String>| user.map_or(host.to_string(), |u| format!("{u}@{host}"));
    // "/~" is the home folder, and so is no folder at all.
    let folder = path.strip_prefix("/~").filter(|p| p.is_empty() || p.starts_with('/')).map_or(path, |p| p.trim_start_matches('/'));
    Link {
        place: format!("{protocol}://{}", at(user.map(readable))),
        plain: format!("{protocol}://{}{path}", at(user.map(String::from))),
        password: password.map(readable),
        folder: Some(unescape(folder)).filter(|f| !f.is_empty() && f != b"/"),
    }
}

/// Turns "%20" back into a space, and so on.
pub fn unescape(text: &str) -> Vec<u8> {
    let (bytes, mut out, mut i) = (text.as_bytes(), vec![], 0);
    while i < bytes.len() {
        let code = bytes.get(i + 1..i + 3).filter(|c| bytes[i] == b'%' && c.iter().all(u8::is_ascii_hexdigit));
        match code.and_then(|c| u8::from_str_radix(std::str::from_utf8(c).ok()?, 16).ok()) {
            Some(b) => { out.push(b); i += 3 }
            None => { out.push(bytes[i]); i += 1 }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links() {
        let l = link("sftp://ann:p%40ss@box:2222/srv/my%20files");
        assert_eq!((l.place.as_str(), l.password.as_deref(), l.folder.as_deref()), ("sftp://ann@box:2222", Some("p@ss"), Some(&b"/srv/my files"[..])));
        assert_eq!(l.plain, "sftp://ann@box:2222/srv/my%20files");
        let l = link("ftp://ann%40home.org@box/~/docs");
        assert_eq!((l.place.as_str(), l.password, l.folder.as_deref()), ("ftp://ann@home.org@box", None, Some(&b"docs"[..])));
        for home in ["sftp://box", "sftp://box/", "sftp://box/~", "sftp://box/~/"] {
            let l = link(home);
            assert_eq!((l.place.as_str(), l.folder), ("sftp://box", None), "{home}");
        }
        assert_eq!(link("sftp://box/~ann/100%/%zz").folder.as_deref(), Some(&b"/~ann/100%/%zz"[..]));
        assert_eq!(link(" me@host:22 "), Link { place: "me@host:22".into(), plain: "me@host:22".into(), ..Link::default() });
        assert_eq!(link("ssh://[fe80::1]:22/").place, "ssh://[fe80::1]:22");
    }

    #[test]
    fn reads_hosts() {
        let mut c = Config::default();
        c.blocks.push((vec!["*".into()], vec![]));
        c.parse(
            "Host web db\n  HostName %h.example.net\n  User deploy\n  Port=2222\n  IdentityFile \"/keys/my key\"\n\
             Host *.lab !bad.lab\n\tProxyJump gate,ops@second:22\nMatch exec \"true\"\n User wrong\n\
             Host *\n User fallback\n IdentityFile /keys/other\n IdentitiesOnly yes\n",
            0,
        );
        assert_eq!(c.hosts(), ["web", "db"]);
        let web = c.lookup("web");
        assert_eq!((web.host.as_deref(), web.user.as_deref(), web.port), (Some("web.example.net"), Some("deploy"), Some(2222)));
        assert_eq!(web.keys, [PathBuf::from("/keys/my key"), "/keys/other".into()]);
        assert!(web.only_these_keys);
        let lab = c.lookup("x.lab");
        assert_eq!((lab.user.as_deref(), lab.jump.as_slice()), (Some("fallback"), &["gate".to_string(), "ops@second:22".into()][..]));
        assert!(c.lookup("bad.lab").jump.is_empty());
    }

    #[test]
    fn addresses() {
        assert_eq!(address("ssh://me@host:2200/"), Some((Some("me".into()), "host".into(), Some(2200))));
        assert_eq!(address("host"), Some((None, "host".into(), None)));
        assert_eq!(address("a@b@host"), Some((Some("a@b".into()), "host".into(), None)));
        assert_eq!(address("[fe80::1]:22"), Some((None, "fe80::1".into(), Some(22))));
        assert_eq!(address("fe80::1"), Some((None, "fe80::1".into(), None)));
        assert_eq!(address("host:99999"), None);
        assert_eq!(address("-oProxyCommand=x"), None);
        assert_eq!(address(""), None);
    }
}

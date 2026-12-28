//! Newer versions: asks GitHub which one is the latest, and fetches the file for this computer.
//! `os::install::renew` then puts it in the place of this one.

use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio_rustls::rustls::crypto::aws_lc_rs;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};

/// The version of this program.
pub const NOW: &str = env!("CARGO_PKG_VERSION");
const HOME: &str = env!("CARGO_PKG_REPOSITORY");

/// The end of the name of the file for a computer, if there is one. `app`: it runs out of an app of macOS.
fn kind(system: &str, processor: &str, app: bool) -> Option<String> {
    let processor = match processor { "x86_64" => "amd64", "aarch64" => "arm64", _ => return None };
    Some(match system {
        "linux" => format!("linux-{processor}"),
        "windows" => format!("windows-{processor}-setup.exe"),
        "macos" => if app { "macos-apps.zip" } else { "macos" }.into(),
        _ => return None,
    })
}

/// What a file of a release is called. packaging/release.sh gives these names, and README.md links to them.
fn name(version: &str, kind: &str) -> String { format!("zshell-{version}-{kind}") }

/// Whether both are names of release files, of the same kind.
#[cfg_attr(windows, allow(dead_code))]
pub fn alike(a: &str, b: &str) -> bool {
    let kind = |n: &str| n.strip_prefix("zshell-").and_then(|n| n.split_once('-')).filter(|(v, _)| numbers(v).is_some()).map(|(_, k)| k.to_string());
    kind(a).is_some_and(|k| kind(b) == Some(k))
}

/// The latest version, as far as it matters here.
#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    /// Without the "v" in front.
    pub version: String,
    /// What is new, as plain text.
    pub notes: String,
    pub page: String,
    /// The file for this computer, if there is one.
    pub file: Option<Asset>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Asset { pub name: String, pub url: String, pub size: u64, pub sum: String }

impl Release {
    pub fn is_newer(&self) -> bool { newer(&self.version, NOW) }
}

// The answer of GitHub.
#[derive(Deserialize)]
struct Answer {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<Entry>,
}
#[derive(Deserialize)]
struct Entry {
    name: String,
    browser_download_url: String,
    size: u64,
    /// "sha256:" and the sum, which GitHub makes itself when a file is uploaded.
    #[serde(default)]
    digest: Option<String>,
}

fn numbers(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.split('.').map(|p| p.parse().ok());
    let all = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(all)
}

/// Whether `a` came after `b`. Anything that is no version is never newer.
fn newer(a: &str, b: &str) -> bool { numbers(a).zip(numbers(b)).is_some_and(|(a, b)| a > b) }

/// Notes are written in Markdown. This leaves the words of it.
fn plain(notes: &str) -> String {
    let mut out: Vec<String> = vec![];
    for line in notes.lines().map(str::trim_end) {
        // A table says nothing in a narrow window, and it is mostly the list of files.
        if line.starts_with(['|', '<']) { continue }
        let line = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).map_or_else(|| line.trim_start_matches('#').trim_start().to_string(), |rest| format!("• {rest}"));
        let line = links(&line.replace("**", "").replace('`', ""));
        if line.is_empty() && out.last().is_none_or(String::is_empty) { continue }
        out.push(line);
    }
    out.join("\n").trim_end().chars().take(8000).collect()
}

/// "[text](address)" becomes "text".
fn links(line: &str) -> String {
    let (mut out, mut rest) = (String::new(), line);
    while let Some(open) = rest.find('[') {
        let found = rest[open..].find("](").and_then(|m| Some((open + m, open + m + rest[open + m..].find(')')?)));
        let Some((middle, end)) = found else { break };
        out += &rest[..open];
        out += &rest[open + 1..middle];
        rest = &rest[end + 1..];
    }
    out + rest
}

fn read(answer: Answer, kind: Option<&str>) -> Result<Release, String> {
    let version = answer.tag_name.trim_start_matches('v').to_string();
    if numbers(&version).is_none() { return Err(format!("The latest release has no version number: {}", answer.tag_name)) }
    let wanted = kind.map(|k| name(&version, k));
    let file = answer.assets.into_iter().find(|a| wanted.as_deref() == Some(a.name.as_str())).and_then(|a| {
        // Without a sum nobody could tell whether the file arrived whole.
        let sum = a.digest?.strip_prefix("sha256:")?.to_ascii_lowercase();
        Some(Asset { name: a.name, url: a.browser_download_url, size: a.size, sum })
    });
    Ok(Release { version, notes: plain(&answer.body.unwrap_or_default()), page: answer.html_url, file })
}

/// Where the latest release is described.
fn source() -> String {
    // Builds for trying things out can be sent to releases that do not exist.
    #[cfg(debug_assertions)]
    if let Ok(other) = std::env::var("ZSHELL_RELEASES") { return other }
    format!("https://api.github.com/repos/{}/releases/latest", HOME.trim_start_matches("https://github.com/"))
}

/// Certificates are checked by the system. Its proxy is used too, where one is set.
fn agent() -> ureq::Agent {
    let tls = TlsConfig::builder().provider(TlsProvider::Rustls).root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(aws_lc_rs::default_provider())).build();
    ureq::Agent::config_builder().tls_config(tls).https_only(!cfg!(debug_assertions)).user_agent(format!("Zshell/{NOW}"))
        .timeout_resolve(Some(Duration::from_secs(10))).timeout_connect(Some(Duration::from_secs(10))).timeout_recv_response(Some(Duration::from_secs(15)))
        .timeout_per_read(Some(Duration::from_secs(30))).build().into()
}

fn reason(e: ureq::Error) -> String {
    match e {
        ureq::Error::StatusCode(403 | 429) => "GitHub answers only so many questions from one address. Try again in an hour.".into(),
        ureq::Error::StatusCode(404) => "There is no release.".into(),
        ureq::Error::StatusCode(n) => format!("GitHub answered with error {n}."),
        ureq::Error::HostNotFound => "GitHub was not found. Is there a connection to the internet?".into(),
        e => format!("GitHub could not be reached: {e}"),
    }
}

/// Asks for the latest version. This takes a moment.
pub fn look() -> Result<Release, String> {
    #[cfg(target_os = "macos")]
    let app = crate::os::install::around(crate::os::program()).is_some();
    #[cfg(not(target_os = "macos"))]
    let app = false;
    look_at(&source(), kind(std::env::consts::OS, std::env::consts::ARCH, app).as_deref())
}

fn look_at(source: &str, kind: Option<&str>) -> Result<Release, String> {
    let mut answer = agent().get(source).header("Accept", "application/vnd.github+json").call().map_err(reason)?;
    let text = answer.body_mut().read_to_string().map_err(reason)?;
    read(serde_json::from_str(&text).map_err(|e| format!("The answer of GitHub makes no sense: {e}"))?, kind)
}

/// Fetches a file into this folder and compares it with its sum. `told` hears how many bytes are there.
/// Stops without a message when `stop` is set.
pub fn fetch(file: &Asset, folder: &Path, stop: &AtomicBool, told: impl Fn(u64)) -> Result<PathBuf, String> {
    let at = folder.join(&file.name);
    let written = |e: std::io::Error| format!("Could not write {}: {e}", at.display());
    let mut from = agent().get(&file.url).call().map_err(reason)?.into_body().into_reader();
    let mut to: File = crate::os::files::private(OpenOptions::new().write(true).create_new(true)).open(&at).map_err(written)?;
    let (mut sum, mut have, mut shown, mut buffer) = (Sha256::new(), 0u64, 0u64, vec![0; 1 << 16]);
    loop {
        if stop.load(Ordering::Relaxed) { return Err(String::new()) }
        let n = from.read(&mut buffer).map_err(|e| format!("The download broke off: {e}"))?;
        if n == 0 { break }
        have += n as u64;
        if have > file.size { break }
        sum.update(&buffer[..n]);
        to.write_all(&buffer[..n]).map_err(written)?;
        if have - shown > file.size / 200 { told(have); shown = have }
    }
    to.sync_all().map_err(written)?;
    let sum: String = sum.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if have != file.size || sum != file.sum { return Err("The file did not arrive as it was sent, so it is not used. Try again.".into()) }
    Ok(at)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn versions() {
        for (a, b) in [("0.1.1", "0.1.0"), ("0.2.0", "0.1.9"), ("0.10.0", "0.9.9"), ("1.0.0", "0.99.99")] {
            assert!(newer(a, b) && !newer(b, a) && !newer(a, a), "{a} {b}");
        }
        for odd in ["", "1", "1.2", "1.2.3.4", "1.2.x", "nightly", "-1.0.0"] { assert!(!newer(odd, "0.0.1"), "{odd}") }
        assert!(numbers(NOW).is_some(), "this version can be compared");
    }

    /// The updater, the release files and the links have to agree about the names. release.sh compares its files with
    /// README.md as well.
    #[test]
    fn names_of_files() {
        let readme = include_str!("../README.md");
        for (system, processor, app, kind_) in [
            ("linux", "x86_64", false, "linux-amd64"), ("linux", "aarch64", false, "linux-arm64"),
            ("windows", "x86_64", false, "windows-amd64-setup.exe"), ("windows", "aarch64", false, "windows-arm64-setup.exe"),
            ("macos", "aarch64", true, "macos-apps.zip"), ("macos", "x86_64", false, "macos"),
        ] {
            assert_eq!(kind(system, processor, app).as_deref(), Some(kind_));
            let link = format!("[`{0}`]({HOME}/releases/download/v{NOW}/{0})", name(NOW, kind_));
            assert!(readme.contains(&link), "README.md has no link {link}");
        }
        assert!(kind(std::env::consts::OS, std::env::consts::ARCH, false).is_some(), "there is a file for this computer");
        assert_eq!((kind("linux", "riscv64", false), kind("freebsd", "x86_64", false)), (None, None));
        for part in readme.split("zshell-").skip(1) {
            let version = part.split('-').next().unwrap();
            assert!(numbers(version).is_none() || version == NOW, "README.md still names version {version}");
        }
        for part in readme.split("/releases/").skip(1) { assert!(part.starts_with(&format!("download/v{NOW}/")), "README.md leads to another version: {}", &part[..30]) }
        assert!(alike("zshell-0.1.1-linux-amd64", "zshell-0.10.2-linux-amd64"));
        for other in ["zshell", "zshell-linux-amd64", "zshell-0.1.1-linux-arm64", "zshell-0.1.1-linux-amd64 (1)", "zshell-old-linux-amd64"] {
            assert!(!alike(other, "zshell-0.1.2-linux-amd64"), "{other}");
        }
        assert!(!alike("zshell", "zshell"));
    }

    #[test]
    fn notes_without_marks() {
        let notes = "The **first** one.\r\n\r\n| a | b |\r\n|---|---|\r\n\r\n### News\r\n\r\n- See the [README](https://x/#y) and `that`\r\n* [open\r\n";
        assert_eq!(plain(notes), "The first one.\n\nNews\n\n• See the README and that\n• [open");
        assert_eq!(links("[a](b) [c] [d](e"), "a [c] [d](e");
    }

    /// Answers each connection with the next of these bodies.
    fn serve(bodies: Vec<(&'static str, Vec<u8>)>) -> String {
        let door = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/", door.local_addr().unwrap());
        std::thread::spawn(move || for (status, body) in bodies {
            let (mut line, _) = door.accept().unwrap();
            let mut asked = vec![];
            while !asked.ends_with(b"\r\n\r\n") { let mut one = [0]; line.read_exact(&mut one).unwrap(); asked.push(one[0]) }
            assert!(String::from_utf8_lossy(&asked).to_lowercase().contains("user-agent: zshell/"));
            let _ = line.write_all(format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes());
            let _ = line.write_all(&body);
        });
        address
    }

    #[test]
    fn reads_what_github_says() {
        let text = r#"{"tag_name":"v9.8.7","html_url":"https://p","body":null,"draft":false,"assets":[
            {"name":"other","browser_download_url":"https://o","size":1,"digest":"sha256:00"},
            {"name":"zshell-9.8.6-mine","browser_download_url":"https://old","size":7,"digest":"sha256:AB"},
            {"name":"zshell-mine","browser_download_url":"https://none","size":7,"digest":"sha256:AB"},
            {"name":"zshell-9.8.7-mine","browser_download_url":"https://m","size":7,"digest":"sha256:AB"},
            {"name":"zshell-9.8.7-bare","browser_download_url":"https://b","size":7,"digest":null}]}"#;
        let at = serve(vec![("200 OK", text.into()), ("200 OK", text.into()), ("403 Forbidden", b"{}".into()), ("200 OK", b"<html>".into())]);
        let found = look_at(&at, Some("mine")).unwrap();
        assert!(found.is_newer() && found.notes.is_empty());
        assert_eq!(found.file, Some(Asset { name: "zshell-9.8.7-mine".into(), url: "https://m".into(), size: 7, sum: "ab".into() }));
        assert_eq!(look_at(&at, Some("bare")).unwrap().file, None, "nothing without a sum");
        assert!(look_at(&at, None).unwrap_err().contains("in an hour"));
        assert!(look_at(&at, None).unwrap_err().contains("no sense"));
    }

    #[test]
    fn takes_only_whole_files() {
        let folder = std::env::temp_dir().join(format!("zshell-fetch-{}", crate::store::new_uid()));
        crate::os::files::private_folder(&folder).unwrap();
        let body: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
        let at = serve(vec![("200 OK", body.clone()), ("200 OK", body.clone()), ("200 OK", body[..9].to_vec()), ("200 OK", body.clone())]);
        let sum: String = Sha256::digest(&body).iter().map(|b| format!("{b:02x}")).collect();
        let good = Asset { name: "good".into(), url: at, size: body.len() as u64, sum };
        let (on, off) = (AtomicBool::new(false), AtomicBool::new(true));
        let most = std::cell::Cell::new(0);
        assert_eq!(std::fs::read(fetch(&good, &folder, &on, |n| most.set(n)).unwrap()).unwrap(), body);
        assert!(most.get() > 200_000);
        for bad in [Asset { name: "sum".into(), sum: "00".into(), ..good.clone() }, Asset { name: "short".into(), ..good.clone() }] {
            assert!(fetch(&bad, &folder, &on, |_| {}).unwrap_err().contains("as it was sent"));
        }
        assert_eq!(fetch(&Asset { name: "stopped".into(), ..good }, &folder, &off, |_| {}).unwrap_err(), "");
        std::fs::remove_dir_all(folder).unwrap();
    }
}

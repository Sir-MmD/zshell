//! Files on this computer and on servers, seen the same way.

use crate::ftp::{self, Ftp};
use crate::os;
use crate::scp::{Scp, ScpReader, ScpWriter};
use crate::ssh::Base;
use futures_util::StreamExt;
use futures_util::stream::FuturesOrdered;
use russh::ChannelMsg;
use russh_sftp::client::{Config, RawSftpSession, error::Error as SftpError, rawsession::{Limits, PendingWrite}};
use russh_sftp::protocol::{FileAttributes, OpenFlags, SftpHandle, StatusCode};
use std::collections::VecDeque;
use std::pin::Pin;
use encoding_rs::Encoding;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

/// A path or a name exactly as the other side wrote it, which is not always readable text.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Raw(pub Vec<u8>);

impl From<&str> for Raw {
    fn from(t: &str) -> Raw { Raw(t.as_bytes().to_vec()) }
}
impl From<String> for Raw {
    fn from(t: String) -> Raw { Raw(t.into_bytes()) }
}
impl std::fmt::Display for Raw {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&String::from_utf8_lossy(&self.0)) }
}

impl Raw {
    pub fn from_path(p: &std::path::Path) -> Raw { Raw(os::files::to_bytes(p)) }
    pub fn local(&self) -> std::path::PathBuf { os::files::to_path(&self.0) }
    /// A path of this computer, as its people write it.
    pub fn shown(&self) -> String { os::files::shown(&self.0) }

    pub fn join(&self, name: &Raw) -> Raw {
        let mut all = self.0.clone();
        if !all.ends_with(b"/") {
            all.push(b'/');
        }
        all.extend(&name.0);
        Raw(all)
    }

    /// The folder this is in. The root is its own parent.
    pub fn parent(&self) -> Raw {
        let path = self.0.strip_suffix(b"/").unwrap_or(&self.0);
        match path.iter().rposition(|b| *b == b'/') {
            None | Some(0) => Raw(b"/".to_vec()),
            Some(at) => Raw(path[..at].to_vec()),
        }
    }

    pub fn name(&self) -> Raw {
        let path = self.0.strip_suffix(b"/").unwrap_or(&self.0);
        Raw(path[path.iter().rposition(|b| *b == b'/').map_or(0, |at| at + 1)..].to_vec())
    }

    /// Whether this is one plain name, which cannot lead out of its folder.
    pub fn is_name(&self) -> bool {
        !self.0.is_empty() && self.0 != b"." && self.0 != b".." && !self.0.contains(&b'/') && !self.0.contains(&0)
    }

    /// What follows the folder `base`, for something inside it.
    pub fn below(&self, base: &Raw) -> String {
        let rest = self.0.strip_prefix(&base.0[..]).unwrap_or(&self.0);
        String::from_utf8_lossy(rest.strip_prefix(b"/").unwrap_or(rest)).into_owned()
    }
}

/// How a server writes the names of files. On this side they are always UTF-8, or bytes that are no text at all.
pub struct Names(Mutex<&'static Encoding>);

impl Default for Names {
    fn default() -> Names { Names(Mutex::new(encoding_rs::UTF_8)) }
}

impl Names {
    pub fn get(&self) -> &'static Encoding { *self.0.lock().unwrap() }
    pub fn set(&self, e: &'static Encoding) { *self.0.lock().unwrap() = e }

    /// A name for the server.
    fn out(&self, name: &Raw) -> Done<Raw> {
        let e = self.get();
        let Some(text) = std::str::from_utf8(&name.0).ok().filter(|t| e != encoding_rs::UTF_8 && !t.is_ascii()) else { return Ok(name.clone()) };
        let (bytes, _, lost) = e.encode(text);
        if lost { Err(format!("{name} has letters that {} does not know.", e.name())) } else { Ok(Raw(bytes.into_owned())) }
    }

    /// A name from the server.
    fn back(&self, name: Raw) -> Raw {
        let e = self.get();
        if e == encoding_rs::UTF_8 || name.0.is_ascii() { return name }
        Raw(e.decode_without_bom_handling(&name.0).0.into_owned().into_bytes())
    }

    /// The same path after the server's encoding was chosen anew.
    pub fn change(&self, e: &'static Encoding, path: &Raw) -> Raw {
        let raw = self.out(path).unwrap_or_else(|_| path.clone());
        self.set(e);
        self.back(raw)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind { Folder, LinkToFolder, File, Link, Other }

impl Kind {
    pub fn is_folder(self) -> bool { matches!(self, Kind::Folder | Kind::LinkToFolder) }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: Raw,
    pub kind: Kind,
    pub size: u64,
    /// Seconds since 1970.
    pub modified: i64,
    pub mode: Option<u32>,
    pub owner: String,
}

/// "rwxr-xr-x" with the letter of the kind in front.
pub fn letters(kind: Kind, mode: u32) -> String {
    let mut out = String::from(match kind { Kind::Folder => "d", Kind::LinkToFolder | Kind::Link => "l", Kind::File => "-", Kind::Other => "?" });
    for (i, c) in "rwxrwxrwx".chars().enumerate() {
        let on = mode >> (8 - i) & 1 == 1;
        let special = match i { 2 => mode & 0o4000, 5 => mode & 0o2000, 8 => mode & 0o1000, _ => 0 } != 0;
        out.push(match (special, on, i == 8) {
            (true, true, false) => 's', (true, false, false) => 'S', (true, true, true) => 't', (true, false, true) => 'T',
            (false, true, _) => c,
            (false, false, _) => '-',
        });
    }
    out
}

pub type Done<T> = Result<T, String>;

pub struct Sftp {
    raw: RawSftpSession,
    read: u32,
    write: usize,
    /// Keeps the connection open for as long as files use it.
    pub base: Arc<Base>,
    pub names: Names,
}

#[derive(Clone)]
pub enum Place {
    Local,
    Sftp(Arc<Sftp>),
    Ftp(Arc<Ftp>),
    Scp(Arc<Scp>),
}

fn plain(e: SftpError) -> String {
    match e {
        SftpError::Status(s) => match s.status_code {
            StatusCode::NoSuchFile => "This does not exist.".into(),
            StatusCode::PermissionDenied => "Permission denied.".into(),
            StatusCode::OpUnsupported => "The server cannot do this.".into(),
            // Servers say "Failure" for everything else, which helps nobody.
            _ if s.error_message.is_empty() || s.error_message.eq_ignore_ascii_case("failure") => "The server refused this.".into(),
            _ => format!("{}.", s.error_message.trim_end_matches('.')),
        },
        SftpError::Timeout => "The server did not answer in time.".into(),
        SftpError::IO(_) | SftpError::UnexpectedBehavior(_) => "The connection was lost.".into(),
        e => format!("{e}."),
    }
}

pub fn io_text(e: std::io::Error) -> String {
    use std::io::ErrorKind as K;
    match e.kind() {
        K::NotFound => "This does not exist.".into(),
        K::PermissionDenied => "Permission denied.".into(),
        K::AlreadyExists => "There is already something with this name.".into(),
        K::StorageFull => "The disk is full.".into(),
        K::DirectoryNotEmpty => "The folder is not empty.".into(),
        _ => format!("{e}."),
    }
}

impl Sftp {
    /// Opens the file service of a server. `program` replaces the usual one.
    pub async fn open(base: Arc<Base>, program: Option<&str>) -> Done<Arc<Sftp>> {
        let lost = |_| "The server did not open a channel for files.".to_string();
        let mut channel = base.server.channel_open_session().await.map_err(lost)?;
        match program {
            Some(p) => channel.exec(true, p).await.map_err(lost)?,
            None => channel.request_subsystem(true, "sftp").await.map_err(lost)?,
        }
        // A server without files says so. The stream below would only hear silence.
        let answer = async {
            loop {
                match channel.wait().await {
                    Some(ChannelMsg::Success) => break true,
                    Some(ChannelMsg::Failure | ChannelMsg::Close | ChannelMsg::Eof) | None => break false,
                    _ => {}
                }
            }
        };
        if !tokio::time::timeout(Duration::from_secs(20), answer).await.unwrap_or(false) {
            return Err("The server has no SFTP service.".into());
        }
        let config = Config { max_concurrent_reads: 64, max_concurrent_writes: 64, max_write_packet_len: 262_144, request_timeout_secs: 60, ..Default::default() };
        let mut raw = RawSftpSession::new_with_config(channel.into_stream(), config);
        let version = raw.init().await.map_err(|_| "The server has no SFTP service.".to_string())?;
        let mut limits = Limits::default();
        if version.extensions.contains_key("limits@openssh.com")
            && let Ok(told) = raw.limits().await
        {
            limits = Limits::from(told);
            raw.set_limits(limits);
        }
        // 32 KB is what every server has to take.
        let size = |limit: Option<u64>| limit.unwrap_or(32_768).clamp(1024, 131_072);
        Ok(Arc::new(Sftp { read: size(limits.read_len) as u32, write: size(limits.write_len) as usize, raw, base, names: Names::default() }))
    }

    /// Why something new could not be made. Servers do not tell that its name is taken.
    async fn taken(&self, path: &Raw, e: SftpError) -> String {
        if self.raw.lstat(&path.0).await.is_ok() { "There is already something with this name.".into() } else { plain(e) }
    }

    async fn list(&self, path: &Raw) -> Done<Vec<Entry>> {
        let handle = self.raw.opendir(&path.0).await.map_err(plain)?.handle;
        let mut found = Vec::new();
        let end = loop {
            match self.raw.readdir(handle.clone()).await {
                Ok(some) => found.extend(some.files),
                Err(SftpError::Status(s)) if s.status_code == StatusCode::Eof => break Ok(()),
                Err(e) => break Err(plain(e)),
            }
        };
        let _ = self.raw.close(handle).await;
        end?;
        let mut all: Vec<Entry> = Vec::with_capacity(found.len());
        for f in found {
            let name = Raw(f.filename.into_bytes());
            // A server must not be able to name files outside of the folder it was asked about.
            if !name.is_name() {
                continue;
            }
            // "drwxr-xr-x  2 user group 4096 ...", which is the only place where names of owners are.
            let mut words = f.longname.split_whitespace().skip(2);
            let owner = match (words.next(), words.next()) {
                (Some(u), Some(g)) => format!("{u} {g}"),
                _ => format!("{} {}", f.attrs.uid.unwrap_or_default(), f.attrs.gid.unwrap_or_default()),
            };
            all.push(entry(name, &f.attrs, owner));
        }
        // Links look like folders when they lead to one.
        let links: Vec<(usize, Raw)> = all.iter().enumerate().filter(|(_, e)| e.kind == Kind::Link).map(|(i, e)| (i, path.join(&e.name))).collect();
        let mut asked = futures_util::stream::iter(links).map(|(i, p)| async move { (i, self.raw.stat(&p.0).await) }).buffer_unordered(32);
        let mut targets = Vec::new();
        while let Some((i, attrs)) = asked.next().await {
            targets.extend(attrs.ok().map(|a| (i, a.attrs)));
        }
        drop(asked);
        for (i, attrs) in targets {
            if attrs.is_dir() {
                all[i].kind = Kind::LinkToFolder;
            } else {
                all[i].size = attrs.size.unwrap_or(all[i].size);
            }
        }
        Ok(all)
    }
}

fn entry(name: Raw, a: &FileAttributes, owner: String) -> Entry {
    let kind = if a.is_dir() { Kind::Folder } else if a.is_symlink() { Kind::Link } else if a.is_regular() || a.permissions.is_none() { Kind::File } else { Kind::Other };
    Entry { name, kind, size: a.size.unwrap_or_default(), modified: a.mtime.unwrap_or_default() as i64, mode: a.permissions.map(|p| p & 0o7777), owner }
}

/// When a file was changed, in seconds since 1970.
pub fn changed(m: &std::fs::Metadata) -> i64 {
    m.modified().map_or(0, |t| match t.duration_since(std::time::UNIX_EPOCH) { Ok(d) => d.as_secs() as i64, Err(e) => -(e.duration().as_secs() as i64) })
}

fn local_entry(name: Raw, m: &std::fs::Metadata, path: &std::path::Path) -> Entry {
    let mut size = m.len();
    let kind = if m.is_dir() { Kind::Folder } else if m.is_symlink() {
        match std::fs::metadata(path) {
            Ok(t) if t.is_dir() => Kind::LinkToFolder,
            Ok(t) => { size = t.len(); Kind::Link }
            Err(_) => Kind::Link,
        }
    } else if m.is_file() { Kind::File } else { Kind::Other };
    Entry { name, kind, size, modified: changed(m), mode: os::files::mode(m), owner: os::files::owner(m) }
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> std::io::Result<T> + Send + 'static) -> Done<T> {
    tokio::task::spawn_blocking(work).await.map_err(|_| "This stopped halfway.".to_string())?.map_err(io_text)
}

impl Place {
    pub fn is_local(&self) -> bool { matches!(self, Place::Local) }

    /// A path as people write it there.
    pub fn text(&self, path: &Raw) -> String { if self.is_local() { path.shown() } else { path.to_string() } }

    /// The files of an SSH server, over whatever it offers. `how` is "SFTP", "SCP" or "Auto".
    pub async fn over(base: Arc<Base>, how: &str, program: Option<&str>, talk: &(dyn Fn(&str) + Sync)) -> Done<Place> {
        if how == "SCP" { return Scp::open(base).await.map(Place::Scp) }
        match Sftp::open(base.clone(), program).await {
            Ok(s) => Ok(Place::Sftp(s)),
            Err(e) if how == "Auto" => {
                talk(&format!("{e} Trying SCP instead."));
                Scp::open(base).await.map(Place::Scp).map_err(|_| e)
            }
            Err(e) => Err(e),
        }
    }

    pub fn names(&self) -> Option<&Names> {
        match self { Place::Local => None, Place::Sftp(s) => Some(&s.names), Place::Ftp(f) => Some(&f.names), Place::Scp(s) => Some(&s.names) }
    }
    fn out(&self, path: &Raw) -> Done<Raw> { self.names().map_or_else(|| Ok(path.clone()), |n| n.out(path)) }
    fn back(&self, name: Raw) -> Raw { match self.names() { Some(n) => n.back(name), None => name } }

    /// The SSH connection this uses.
    pub fn base(&self) -> Option<&Arc<Base>> {
        match self { Place::Sftp(s) => Some(&s.base), Place::Scp(s) => Some(&s.base), _ => None }
    }

    pub async fn list(&self, path: &Raw) -> Done<Vec<Entry>> {
        let path = &self.out(path)?;
        let mut all = self.list_there(path).await?;
        for e in &mut all { e.name = self.back(std::mem::take(&mut e.name)) }
        // No encoding may turn a name into a path.
        all.retain(|e| e.name.is_name());
        Ok(all)
    }

    async fn list_there(&self, path: &Raw) -> Done<Vec<Entry>> {
        match self {
            Place::Local => {
                if path.0 == b"/" && let Some(drives) = os::files::drives() {
                    let drive = |name: String| Entry { name: name.into(), kind: Kind::Folder, size: 0, modified: 0, mode: None, owner: String::new() };
                    return Ok(drives.into_iter().map(drive).collect());
                }
                let dir = path.local();
                blocking(move || {
                    let one = |e: std::fs::DirEntry| Some(local_entry(Raw::from_path(e.file_name().as_ref()), &e.metadata().ok()?, &e.path()));
                    Ok(std::fs::read_dir(&dir)?.flatten().filter_map(one).collect())
                })
                .await
            }
            Place::Sftp(s) => s.list(path).await,
            Place::Ftp(f) => f.list(path).await,
            Place::Scp(s) => s.list(path).await,
        }
    }

    /// The complete path without links and dots. Also tells if it is there at all.
    pub async fn real(&self, path: &Raw) -> Done<Raw> { self.real_there(&self.out(path)?).await.map(|p| self.back(p)) }

    async fn real_there(&self, path: &Raw) -> Done<Raw> {
        match self {
            Place::Local => {
                if path.0 == b"/" && os::files::drives().is_some() { return Ok(path.clone()) }
                let path = path.local();
                // Links stay in the path, like in every file manager. Only the dots go.
                blocking(move || {
                    std::fs::metadata(&path)?;
                    Ok(Raw::from_path(&os::files::whole(&path)?))
                })
                .await
            }
            Place::Sftp(s) => {
                let found = s.raw.realpath(&path.0).await.map_err(plain)?;
                found.files.into_iter().next().map(|f| Raw(f.filename.into_bytes())).ok_or_else(|| "The server did not answer.".into())
            }
            Place::Ftp(f) => f.real(path).await,
            Place::Scp(s) => s.real(path).await,
        }
    }

    pub async fn home(&self) -> Done<Raw> {
        match self {
            Place::Local => Ok(Raw::from_path(&crate::store::home())),
            Place::Sftp(_) => self.real(&".".into()).await,
            Place::Ftp(f) => f.home().await.map(|p| self.back(p)),
            Place::Scp(_) => self.real(&"~".into()).await,
        }
    }

    /// Facts about one file. Follows links. `None` when it is not there.
    pub async fn stat(&self, path: &Raw) -> Done<Option<Entry>> {
        Ok(self.stat_there(&self.out(path)?).await?.map(|e| Entry { name: path.name(), ..e }))
    }

    async fn stat_there(&self, path: &Raw) -> Done<Option<Entry>> {
        match self {
            Place::Local => {
                let (p, name) = (path.local(), path.name());
                match blocking(move || Ok(std::fs::metadata(&p).map(|m| local_entry(name, &m, &p)).map_err(|e| (e.kind(), e)))).await? {
                    Ok(e) => Ok(Some(e)),
                    Err((std::io::ErrorKind::NotFound, _)) => Ok(None),
                    Err((_, e)) => Err(io_text(e)),
                }
            }
            Place::Sftp(s) => match s.raw.stat(&path.0).await {
                Ok(a) => Ok(Some(entry(path.name(), &a.attrs, String::new()))),
                Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(None),
                Err(e) => Err(plain(e)),
            },
            Place::Ftp(f) => f.stat(path).await,
            Place::Scp(s) => s.stat(path).await,
        }
    }

    pub async fn make_folder(&self, path: &Raw) -> Done<()> {
        let path = &self.out(path)?;
        match self {
            Place::Local => { let p = path.local(); blocking(move || std::fs::create_dir(p)).await }
            Place::Sftp(s) => match s.raw.mkdir(&path.0, FileAttributes::empty()).await { Ok(_) => Ok(()), Err(e) => Err(s.taken(path, e).await) },
            Place::Ftp(f) => f.simple("MKD", path).await,
            Place::Scp(s) => s.make_folder(path).await,
        }
    }

    /// An empty file, only where there is none yet.
    pub async fn make_file(&self, path: &Raw) -> Done<()> {
        let path = &self.out(path)?;
        match self {
            Place::Local => { let p = path.local(); blocking(move || std::fs::File::create_new(p).map(drop)).await }
            Place::Sftp(s) => {
                let flags = OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::EXCLUDE;
                let made = match s.raw.open(&path.0, flags, FileAttributes::empty()).await { Ok(m) => m, Err(e) => return Err(s.taken(path, e).await) };
                s.raw.close(made.handle).await.map(drop).map_err(plain)
            }
            Place::Ftp(f) => {
                if f.stat(path).await?.is_some() {
                    return Err("There is already something with this name.".into());
                }
                f.write(path, 0).await?.finish().await
            }
            Place::Scp(s) => s.make_file(path).await,
        }
    }

    /// Renames or moves within the same place. Never replaces anything.
    pub async fn rename(&self, from: &Raw, to: &Raw) -> Done<()> {
        let (from, to) = (&self.out(from)?, &self.out(to)?);
        match self {
            Place::Local => {
                let (a, b) = (from.local(), to.local());
                blocking(move || if std::fs::symlink_metadata(&b).is_ok() { Err(std::io::ErrorKind::AlreadyExists.into()) } else { std::fs::rename(a, b) }).await
            }
            Place::Sftp(s) => {
                if s.raw.lstat(&to.0).await.is_ok() {
                    return Err("There is already something with this name.".into());
                }
                s.raw.rename(&from.0, &to.0).await.map(drop).map_err(plain)
            }
            Place::Ftp(f) => {
                if f.stat(to).await?.is_some() {
                    return Err("There is already something with this name.".into());
                }
                f.rename(from, to).await
            }
            Place::Scp(s) => s.rename(from, to).await,
        }
    }

    /// Removes one file or link, or an empty folder.
    async fn remove_one(&self, path: &Raw, folder: bool) -> Done<()> {
        let path = &self.out(path)?;
        match self {
            Place::Local => {
                let p = path.local();
                blocking(move || {
                    // Windows has links that are folders themselves.
                    let folder = folder || cfg!(windows) && std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_symlink()) && p.is_dir();
                    if folder { std::fs::remove_dir(p) } else { std::fs::remove_file(p) }
                })
                .await
            }
            Place::Sftp(s) => if folder { s.raw.rmdir(&path.0).await } else { s.raw.remove(&path.0).await }.map(drop).map_err(plain),
            Place::Ftp(f) => f.simple(if folder { "RMD" } else { "DELE" }, path).await,
            Place::Scp(s) => s.remove(path, folder).await,
        }
    }

    /// Removes something with everything inside. Links are removed, never followed.
    pub async fn remove(&self, path: &Raw, kind: Kind, tell: &(dyn Fn(&Raw) + Sync)) -> Done<()> {
        let mut found = vec![(path.clone(), kind)];
        let mut at = 0;
        while at < found.len() {
            if found[at].1 == Kind::Folder {
                let dir = found[at].0.clone();
                let inside = self.list(&dir).await.map_err(|e| format!("{dir}: {e}"))?;
                found.extend(inside.into_iter().map(|e| (dir.join(&e.name), e.kind)));
            }
            at += 1;
        }
        // Whatever is inside a folder was found after it.
        for (path, kind) in found.iter().rev() {
            tell(path);
            self.remove_one(path, *kind == Kind::Folder).await.map_err(|e| format!("{path}: {e}"))?;
        }
        Ok(())
    }

    pub async fn set_mode(&self, path: &Raw, mode: u32) -> Done<()> {
        let path = &self.out(path)?;
        match self {
            Place::Local => { let p = path.local(); blocking(move || os::files::set_mode(&p, mode)).await }
            Place::Sftp(s) => {
                let attrs = FileAttributes { permissions: Some(mode), ..FileAttributes::empty() };
                s.raw.setstat(&path.0, attrs).await.map(drop).map_err(plain)
            }
            Place::Ftp(f) => f.simple(&format!("SITE CHMOD {mode:03o}"), path).await,
            Place::Scp(s) => s.set_mode(path, mode).await,
        }
    }

    pub async fn set_time(&self, path: &Raw, modified: i64) -> Done<()> {
        let path = &self.out(path)?;
        match self {
            Place::Local => {
                let p = path.local();
                blocking(move || {
                    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(modified.max(0) as u64);
                    std::fs::File::options().write(true).open(p)?.set_modified(time)
                })
                .await
            }
            Place::Sftp(s) => {
                let time = Some(modified.clamp(0, u32::MAX as i64) as u32);
                s.raw.setstat(&path.0, FileAttributes { atime: time, mtime: time, ..FileAttributes::empty() }).await.map(drop).map_err(plain)
            }
            Place::Ftp(f) => f.set_time(path, modified).await,
            Place::Scp(s) => s.set_time(path, modified).await,
        }
    }

    pub async fn read(&self, path: &Raw, from: u64) -> Done<Reader> {
        let path = &self.out(path)?;
        match self {
            Place::Local => {
                let mut file = tokio::fs::File::open(path.local()).await.map_err(io_text)?;
                if file.metadata().await.is_ok_and(|m| m.is_dir()) {
                    return Err("This is a folder.".into());
                }
                file.seek(std::io::SeekFrom::Start(from)).await.map_err(io_text)?;
                Ok(Reader::Local(file))
            }
            Place::Sftp(s) => {
                let handle = s.raw.open(&path.0, OpenFlags::READ, FileAttributes::empty()).await.map_err(plain)?.handle;
                Ok(Reader::Sftp(SftpReader { sftp: s.clone(), handle, next: from, asked: FuturesOrdered::new(), end: false }))
            }
            Place::Ftp(f) => Ok(Reader::Ftp(f.read(path, from).await?)),
            Place::Scp(s) => Ok(Reader::Scp(s.read(path, from).await?)),
        }
    }

    /// Writes a file from this position on. From 0 on it replaces what was there.
    pub async fn write(&self, path: &Raw, from: u64) -> Done<Writer> {
        let path = &self.out(path)?;
        match self {
            Place::Local => {
                let mut file = tokio::fs::File::options().write(true).create(true).truncate(from == 0).open(path.local()).await.map_err(io_text)?;
                if from > 0 {
                    file.set_len(from).await.map_err(io_text)?;
                    file.seek(std::io::SeekFrom::Start(from)).await.map_err(io_text)?;
                }
                Ok(Writer::Local(file))
            }
            Place::Sftp(s) => {
                let flags = if from == 0 { OpenFlags::WRITE | OpenFlags::CREATE | OpenFlags::TRUNCATE } else { OpenFlags::WRITE };
                let handle = s.raw.open(&path.0, flags, FileAttributes::empty()).await.map_err(plain)?.handle;
                Ok(Writer::Sftp(SftpWriter { sftp: s.clone(), handle, at: from, sent: VecDeque::new() }))
            }
            Place::Ftp(f) => Ok(Writer::Ftp(f.write(path, from).await?)),
            Place::Scp(s) => Ok(Writer::Scp(s.write(path, from).await?)),
        }
    }
}

type Asked = Pin<Box<dyn Future<Output = (u64, u32, Result<Vec<u8>, SftpError>)> + Send>>;

pub struct SftpReader {
    sftp: Arc<Sftp>,
    handle: SftpHandle,
    next: u64,
    /// Requests on their way, oldest first. Many at once keep a long line busy.
    asked: FuturesOrdered<Asked>,
    end: bool,
}

impl SftpReader {
    fn ask(&self, from: u64, len: u32) -> Asked {
        let (sftp, handle) = (self.sftp.clone(), self.handle.clone());
        Box::pin(async move { (from, len, sftp.raw.read(handle, from, len).await.map(|d| d.data)) })
    }

    async fn next(&mut self) -> Done<Option<Vec<u8>>> {
        while !self.end && self.asked.len() < 24 {
            let ask = self.ask(self.next, self.sftp.read);
            self.asked.push_back(ask);
            self.next += self.sftp.read as u64;
        }
        match self.asked.next().await {
            None => Ok(None),
            Some((from, len, Ok(data))) => {
                if data.is_empty() {
                    return Err("The server sent an empty answer.".into());
                }
                // Servers may send less than asked for. The rest has to come before everything else.
                if (data.len() as u32) < len && !self.end {
                    let rest = self.ask(from + data.len() as u64, len - data.len() as u32);
                    self.asked.push_front(rest);
                }
                Ok(Some(data))
            }
            Some((_, _, Err(SftpError::Status(s)))) if s.status_code == StatusCode::Eof => {
                // Whatever was asked for later lies behind the end as well.
                self.end = true;
                self.asked = FuturesOrdered::new();
                Ok(None)
            }
            Some((_, _, Err(e))) => Err(plain(e)),
        }
    }
}

impl Drop for SftpReader {
    fn drop(&mut self) { close(&self.sftp, &self.handle) }
}

/// Gives a handle back to the server without waiting.
fn close(sftp: &Arc<Sftp>, handle: &SftpHandle) {
    let (sftp, handle) = (sftp.clone(), handle.clone());
    if let Ok(runtime) = tokio::runtime::Handle::try_current() {
        runtime.spawn(async move { let _ = sftp.raw.close(handle).await; });
    }
}

pub struct SftpWriter {
    sftp: Arc<Sftp>,
    handle: SftpHandle,
    at: u64,
    sent: VecDeque<PendingWrite>,
}

impl SftpWriter {
    async fn settle(&mut self, leave: usize) -> Done<()> {
        while self.sent.len() > leave {
            self.sent.pop_front().unwrap().await.map_err(plain)?;
        }
        Ok(())
    }
}

impl Drop for SftpWriter {
    fn drop(&mut self) {
        if !self.handle.as_bytes().is_empty() {
            close(&self.sftp, &self.handle);
        }
    }
}

pub enum Reader {
    Local(tokio::fs::File),
    Sftp(SftpReader),
    Ftp(ftp::Data),
    Scp(ScpReader),
}

impl Reader {
    /// The next piece, or `None` at the end.
    pub async fn next(&mut self) -> Done<Option<Vec<u8>>> {
        match self {
            Reader::Local(file) => {
                let mut piece = Vec::with_capacity(131_072);
                file.read_buf(&mut piece).await.map_err(io_text)?;
                Ok((!piece.is_empty()).then_some(piece))
            }
            Reader::Sftp(r) => r.next().await,
            Reader::Ftp(d) => d.next().await,
            Reader::Scp(r) => r.next().await,
        }
    }
}

pub enum Writer {
    Local(tokio::fs::File),
    Sftp(SftpWriter),
    Ftp(ftp::Data),
    Scp(ScpWriter),
}

impl Writer {
    pub async fn put(&mut self, piece: &[u8]) -> Done<()> {
        match self {
            Writer::Local(file) => file.write_all(piece).await.map_err(io_text),
            Writer::Sftp(w) => {
                for part in piece.chunks(w.sftp.write) {
                    let sent = w.sftp.raw.write_nowait(&w.handle, w.at, part).map_err(plain)?;
                    w.sent.push_back(sent);
                    w.at += part.len() as u64;
                    w.settle(24).await?;
                }
                Ok(())
            }
            Writer::Ftp(d) => d.put(piece).await,
            Writer::Scp(w) => w.put(piece).await,
        }
    }

    /// Waits until everything has arrived. Without this the file may be incomplete.
    pub async fn finish(mut self) -> Done<()> {
        match &mut self {
            Writer::Local(file) => file.flush().await.map_err(io_text),
            Writer::Sftp(w) => {
                w.settle(0).await?;
                let handle = std::mem::take(&mut w.handle);
                w.sftp.raw.close(handle).await.map(drop).map_err(plain)
            }
            Writer::Ftp(d) => d.finish().await,
            Writer::Scp(w) => w.finish().await,
        }
    }
}

/// "1.4 MB", like the lists show it.
pub fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{:.0} KB", (bytes as f64 / 1024.0).ceil()),
        1_048_576..1_073_741_824 => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
        _ => format!("{:.2} GB", bytes as f64 / 1_073_741_824.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Everything one can do with files, in an empty folder.
    async fn exercise(place: &Place, folder: &Raw) {
        let at = |name: &str| folder.join(&name.into());
        let listed = || async { let mut l = place.list(folder).await.unwrap(); l.sort_by(|a, b| a.name.cmp(&b.name)); l };
        let sub = at("sub it's \"x\"");
        // Windows forbids some of these letters, and gets a line in their place.
        let there = |name: String| if cfg!(windows) && matches!(place, Place::Local) { name.replace(['*', '"'], "_") } else { name };
        place.make_folder(&sub).await.unwrap();
        assert!(place.make_folder(&sub).await.is_err());
        place.make_file(&at("empty")).await.unwrap();
        assert_eq!(place.make_file(&at("empty")).await.unwrap_err(), "There is already something with this name.");
        let data: Vec<u8> = (0..700_000u32).flat_map(|n| (n.wrapping_mul(2_654_435_761)).to_be_bytes()).collect();
        let name = at("data $HOME ş*.bin");
        let mut w = place.write(&name, 0).await.unwrap();
        for piece in data[..1_000_000].chunks(100_000) { w.put(piece).await.unwrap() }
        w.finish().await.unwrap();
        // The rest of a file that came only halfway.
        let mut w = place.write(&name, 1_000_000).await.unwrap();
        w.put(&data[1_000_000..]).await.unwrap();
        w.finish().await.unwrap();
        for from in [0, 1_234_567, data.len() as u64] {
            let (mut r, mut back) = (place.read(&name, from).await.unwrap(), vec![]);
            while let Some(p) = r.next().await.unwrap() { back.extend(p) }
            assert!(back == data[from as usize..], "{} bytes from {from}", back.len());
        }
        place.set_mode(&name, 0o640).await.unwrap();
        place.set_time(&name, 1_600_000_020).await.unwrap();
        let e = place.stat(&name).await.unwrap().unwrap();
        assert_eq!((e.name.clone(), e.kind, e.size, e.mode), (name.name(), Kind::File, data.len() as u64, cfg!(unix).then_some(0o640)));
        // Simple servers only tell the day of old files.
        assert!(e.modified == 1_600_000_020 || e.modified == 1_600_000_020 / 86_400 * 86_400, "{}", e.modified);
        assert!(place.stat(&at("nothing")).await.unwrap().is_none());
        assert_eq!(place.stat(&sub).await.unwrap().unwrap().kind, Kind::Folder);
        assert_eq!(listed().await.iter().map(|e| (e.name.to_string(), e.kind, e.size)).filter(|e| e.1 == Kind::File).collect::<Vec<_>>(), [(there(name.name().to_string()), Kind::File, data.len() as u64), ("empty".into(), Kind::File, 0)]);
        assert_eq!(place.rename(&name, &at("empty")).await.unwrap_err(), "There is already something with this name.");
        place.rename(&name, &sub.join(&"inside".into())).await.unwrap();
        assert_eq!(place.real(&sub).await.unwrap().to_string(), there(sub.to_string()));
        assert!(place.read(&at("nothing"), 0).await.is_err() || { let mut r = place.read(&at("nothing"), 0).await.unwrap(); r.next().await.is_err() });
        assert!(place.list(&at("nothing")).await.is_err());
        for e in listed().await { place.remove(&folder.join(&e.name), e.kind, &|_| {}).await.unwrap() }
        assert!(listed().await.is_empty());
    }

    #[tokio::test]
    async fn files_of_this_computer() {
        let dir = std::env::temp_dir().join(format!("zshell-place-{}", crate::store::new_uid()));
        std::fs::create_dir_all(&dir).unwrap();
        exercise(&Place::Local, &Raw::from_path(&dir.canonicalize().unwrap())).await;
        std::fs::remove_dir(&dir).unwrap();
    }

    /// Needs a server: ZSHELL_TEST_SSH="port user password", and optionally ZSHELL_TEST_OVER.
    #[tokio::test]
    async fn files_of_a_server() {
        let Ok(server) = std::env::var("ZSHELL_TEST_SSH") else { return };
        let [port, user, password] = server.split(' ').collect::<Vec<_>>()[..] else { panic!("port user password") };
        let plan = crate::ssh::Plan {
            host: "127.0.0.1".into(), port: port.parse().unwrap(), user: user.into(), methods: vec![crate::ssh::Method::Password], trust_new_hosts: true, ..Default::default()
        };
        let typed = Arc::new(std::sync::Mutex::new(crate::ssh::Typed::with_password(password)));
        let out = crate::link::Outlet { pane: 0, send: Arc::new(|_, _| {}) };
        let talk: crate::ssh::Talk = Arc::new(|t: &str| println!("{t}"));
        let base = Arc::new(crate::ssh::connect(&plan, &talk, &out, &typed).await.map_err(|f| f.text()).unwrap());
        for how in std::env::var("ZSHELL_TEST_OVER").unwrap_or("SFTP,SCP".into()).split(',') {
            println!("{how}");
            let place = Place::over(base.clone(), how, None, &*talk).await.unwrap();
            let folder = place.home().await.unwrap().join(&"test folder".into());
            place.make_folder(&folder).await.unwrap();
            exercise(&place, &folder).await;
            place.remove(&folder, Kind::Folder, &|_| {}).await.unwrap();
        }
    }

    #[test]
    fn names_in_other_encodings() {
        let n = Names::default();
        let turkish = Raw(b"/srv/\xddstanbul \xfe".to_vec());
        assert_eq!(n.back(turkish.clone()), turkish);
        n.set(encoding_rs::WINDOWS_1254);
        assert_eq!(n.back(turkish.clone()).to_string(), "/srv/İstanbul ş");
        assert_eq!(n.out(&"/srv/İstanbul ş".into()).unwrap(), turkish);
        assert!(n.out(&"漢".into()).is_err());
        assert_eq!(n.change(encoding_rs::UTF_8, &"/srv/ş".into()), Raw(b"/srv/\xfe".to_vec()));
        for b in 128..=255u8 { n.set(encoding_rs::WINDOWS_1254); assert_eq!(n.out(&n.back(Raw(vec![b]))).unwrap(), Raw(vec![b])) }
    }

    #[test]
    fn paths_and_names() {
        let p: Raw = "/srv/www/".into();
        assert_eq!((p.parent().to_string(), p.name().to_string()), ("/srv".into(), "www".into()));
        assert_eq!(Raw::from("/srv").parent().to_string(), "/");
        assert_eq!(Raw::from("/").parent().to_string(), "/");
        assert_eq!(Raw::from("/").join(&"a".into()).to_string(), "/a");
        assert_eq!(Raw::from("/a/b/c").below(&"/a".into()), "b/c");
        for bad in ["", ".", "..", "a/b", "/etc", "a\0b"] {
            assert!(!Raw::from(bad).is_name(), "{bad:?}");
        }
        assert_eq!(letters(Kind::Folder, 0o1755), "drwxr-xr-t");
        assert_eq!(letters(Kind::File, 0o4644), "-rwSr--r--");
        assert_eq!((size(5), size(1025), size(1_572_864)), ("5 B".into(), "2 KB".into(), "1.5 MB".into()));
    }

    #[tokio::test]
    async fn local_files() {
        let temp = crate::store::tests::Temp::new("remote");
        std::fs::create_dir_all(&temp.0).unwrap();
        let (root, place) = (Raw::from_path(&temp.0), Place::Local);
        let dir = root.join(&"dir".into());
        place.make_folder(&dir).await.unwrap();
        let file = dir.join(&"a".into());
        let mut w = place.write(&file, 0).await.unwrap();
        w.put(b"hello world").await.unwrap();
        w.finish().await.unwrap();
        let mut w = place.write(&file, 6).await.unwrap();
        w.put(b"there").await.unwrap();
        w.finish().await.unwrap();
        assert_eq!(std::fs::read(file.local()).unwrap(), b"hello there");
        assert_eq!(place.read(&file, 6).await.unwrap().next().await.unwrap().unwrap(), b"there");
        assert!(place.make_file(&file).await.is_err());
        #[cfg(unix)]
        std::os::unix::fs::symlink("/", dir.join(&"root".into()).local()).unwrap();
        // Links need special rights on Windows, so a folder stands in there.
        #[cfg(windows)]
        std::fs::create_dir(dir.join(&"root".into()).local()).unwrap();
        std::fs::write(root.join(&"b".into()).local(), "").unwrap();
        assert!(place.rename(&root.join(&"b".into()), &file).await.is_err(), "nothing is replaced");
        let mut kinds: Vec<_> = place.list(&dir).await.unwrap().into_iter().map(|e| (e.name.to_string(), e.kind)).collect();
        kinds.sort();
        assert_eq!(kinds, [("a".into(), Kind::File), ("root".into(), if cfg!(unix) { Kind::LinkToFolder } else { Kind::Folder })]);
        place.remove(&dir, Kind::Folder, &|_| {}).await.unwrap();
        assert!(place.stat(&dir).await.unwrap().is_none());
        assert!(std::path::Path::new("/").read_dir().unwrap().next().is_some(), "links are not followed");
        // Other systems may take the dots away before they look.
        #[cfg(target_os = "linux")]
        assert!(place.real(&Raw(format!("{root}/x/../.").into_bytes())).await.is_err());
        assert_eq!(place.real(&Raw(format!("{root}/./b").into_bytes())).await.unwrap(), root.join(&"b".into()));
    }
}

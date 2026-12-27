//! Files of a server without an SFTP service, handled with the commands of its shell, like scp does.

use crate::ftp::{civil, human_line};
use crate::remote::{Done, Entry, Kind, Names, Raw};
use crate::ssh::Base;
use russh::ChannelMsg;
use russh::{ChannelReadHalf, ChannelWriteHalf};
use std::sync::Arc;
use std::time::Duration;

/// Everything a login script prints comes before this line.
const MARK: &[u8] = b"zshell:begin\n";
/// The codes our own scripts end with.
const GONE: u32 = 44;
const TAKEN: u32 = 45;
const CHANGED: u32 = 46;

pub struct Scp {
    /// Keeps the connection open for as long as files use it.
    pub base: Arc<Base>,
    pub names: Names,
    /// The `find` of GNU, which tells everything exactly.
    gnu: bool,
}

/// A word that the shell takes as it is.
fn quote(word: &[u8]) -> Vec<u8> {
    let mut out = vec![b'\''];
    for b in word {
        if *b == b'\'' { out.extend(b"'\\''") } else { out.push(*b) }
    }
    out.push(b'\'');
    out
}

/// Puts words of the user into a script, each `?` standing for the next one.
fn script(text: &str, words: &[&Raw]) -> Vec<u8> {
    let mut words = words.iter();
    let mut out = Vec::new();
    for b in text.bytes() {
        match b { b'?' => out.extend(quote(&words.next().expect("a word for each place").0)), b => out.push(b) }
    }
    out
}

/// What went wrong, from the last thing the command said.
fn problem(code: Option<u32>, said: &[u8]) -> String {
    match code {
        Some(GONE) => return "This does not exist.".into(),
        Some(TAKEN) => return "There is already something with this name.".into(),
        Some(CHANGED) => return "The file has changed meanwhile.".into(),
        None => return "The connection was lost.".into(),
        _ => {}
    }
    let said = String::from_utf8_lossy(said);
    let last = said.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or_default();
    let last = last.rsplit(": ").next().unwrap_or_default().trim().trim_end_matches('.');
    match last {
        "" => "The server refused this.".into(),
        "No such file or directory" => "This does not exist.".into(),
        "File exists" => problem(Some(TAKEN), b""),
        last => format!("{last}."),
    }
}

/// A running command on the server.
struct Run {
    read: ChannelReadHalf,
    write: Option<ChannelWriteHalf<russh::client::Msg>>,
    /// What came before the mark, until it was there.
    before: Option<Vec<u8>>,
    said: Vec<u8>,
    code: Option<u32>,
}

impl Run {
    async fn start(base: &Base, script: &[u8]) -> Done<Run> {
        let lost = |_| "The server did not open a channel for files.".to_string();
        let channel = base.server.channel_open_session().await.map_err(lost)?;
        // The own shell of the user may be of another kind.
        let whole = [b"LC_ALL=C; export LC_ALL; printf 'zshell:begin\\n'; ", script].concat();
        channel.exec(true, [b"exec /bin/sh -c ".to_vec(), quote(&whole)].concat()).await.map_err(lost)?;
        let (read, write) = channel.split();
        Ok(Run { read, write: Some(write), before: Some(vec![]), said: vec![], code: None })
    }

    /// Takes one message in. Returns what the command wrote, or nothing for other news.
    fn take(&mut self, message: ChannelMsg) -> Result<Vec<u8>, String> {
        match message {
            ChannelMsg::Data { data } => match &mut self.before {
                None => return Ok(data.to_vec()),
                Some(before) => {
                    before.extend(&data[..]);
                    if let Some(at) = before.windows(MARK.len()).position(|w| w == MARK) {
                        let rest = before.split_off(at + MARK.len());
                        self.before = None;
                        return Ok(rest);
                    }
                    if before.len() > 1 << 20 { return Err("The login script of the server prints too much.".into()) }
                }
            },
            ChannelMsg::ExtendedData { data, .. } if self.said.len() < 65_536 => self.said.extend(&data[..]),
            ChannelMsg::ExitStatus { exit_status } => self.code = Some(exit_status),
            ChannelMsg::Failure => return Err("The server does not run commands.".into()),
            _ => {}
        }
        Ok(vec![])
    }

    /// The next piece of what the command writes, or nothing at its end.
    async fn next(&mut self) -> Done<Option<Vec<u8>>> {
        while let Some(message) = self.read.wait().await {
            let piece = self.take(message)?;
            if !piece.is_empty() { return Ok(Some(piece)) }
        }
        self.write = None;
        match self.code {
            Some(0) if self.before.is_none() => Ok(None),
            Some(0) => Err("The server does not run commands.".into()),
            code => Err(problem(code, &self.said)),
        }
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        // A command that is still running ends when its channel closes.
        let Some(write) = self.write.take() else { return };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() { runtime.spawn(async move { let _ = write.close().await; }); }
    }
}

pub struct ScpReader(Run);
impl ScpReader {
    pub async fn next(&mut self) -> Done<Option<Vec<u8>>> { self.0.next().await }
}

pub struct ScpWriter(Run);
impl ScpWriter {
    pub async fn put(&mut self, piece: &[u8]) -> Done<()> {
        let Some(write) = self.0.write.take() else { return Err("The connection was lost.".into()) };
        let done = {
            let sending = write.data_bytes(piece.to_vec());
            tokio::pin!(sending);
            loop {
                tokio::select! {
                    done = &mut sending => break done.map_err(|_| None),
                    // A full disk ends the command, and then nobody takes the rest.
                    message = self.0.read.wait() => match message {
                        Some(m) => {
                            let over = matches!(m, ChannelMsg::ExitStatus { .. } | ChannelMsg::Close);
                            if let Err(e) = self.0.take(m) { break Err(Some(e)) }
                            if over { break Err(None) }
                        }
                        None => break Err(None),
                    },
                }
            }
        };
        self.0.write = Some(write);
        done.map_err(|e| e.unwrap_or_else(|| problem(self.0.code, &self.0.said)))
    }

    pub async fn finish(&mut self) -> Done<()> {
        if let Some(write) = &self.0.write { let _ = write.eof().await; }
        while self.0.next().await?.is_some() {}
        Ok(())
    }
}

/// "d d 4096 1767323045.12 755 ann users name", as `find` was told to write it. The second letter is what a link leads to.
fn exact(line: &[u8]) -> Option<Entry> {
    let mut parts = line.splitn(8, |b| *b == b' ');
    let mut word = || parts.next().and_then(|p| std::str::from_utf8(p).ok());
    let (kind, to) = (word()?, word()?);
    let (size, time, mode, user, group) = (word()?.parse().ok()?, word()?, word()?, word()?, word()?);
    let owner = format!("{user} {group}");
    let kind = match (kind, to) { ("d", _) => Kind::Folder, ("l", "d") => Kind::LinkToFolder, ("l", _) => Kind::Link, ("f", _) => Kind::File, _ => Kind::Other };
    Some(Entry {
        name: Raw(parts.next()?.to_vec()), kind, size, modified: time.split('.').next()?.parse().ok()?,
        mode: u32::from_str_radix(mode, 8).ok(), owner,
    })
}

const FORMAT: &str = "-printf '%y %Y %s %T@ %m %u %g %f\\0'";

impl Scp {
    pub async fn open(base: Arc<Base>) -> Done<Arc<Scp>> {
        let mut scp = Scp { base, names: Names::default(), gnu: false };
        let (code, out, said) = scp.ask(script("find / -prune -printf 'exact' 2>/dev/null; exit 0", &[])).await?;
        if code != 0 { return Err(problem(Some(code), &said)) }
        scp.gnu = out == b"exact";
        Ok(Arc::new(scp))
    }

    /// Runs a script. Gives its code, what it wrote and what it said about problems.
    async fn ask(&self, script: Vec<u8>) -> Done<(u32, Vec<u8>, Vec<u8>)> {
        let work = async {
            let mut run = Run::start(&self.base, &script).await?;
            if let Some(write) = &run.write { let _ = write.eof().await; }
            let mut out = Vec::new();
            while let Some(message) = run.read.wait().await {
                out.extend(run.take(message)?);
                if out.len() > 256 << 20 { return Err("This list is too long.".into()) }
            }
            run.write = None;
            match run.code {
                Some(0) if run.before.is_some() => Err("The server does not run commands.".into()),
                Some(code) => Ok((code, out, std::mem::take(&mut run.said))),
                None => Err("The connection was lost.".into()),
            }
        };
        tokio::time::timeout(Duration::from_secs(120), work).await.map_err(|_| "The server did not answer in time.".to_string())?
    }

    /// Runs a script that has to work.
    async fn must(&self, text: &str, words: &[&Raw]) -> Done<Vec<u8>> {
        match self.ask(script(text, words)).await? { (0, out, _) => Ok(out), (code, _, said) => Err(problem(Some(code), &said)) }
    }

    pub async fn list(&self, path: &Raw) -> Done<Vec<Entry>> {
        let mut all: Vec<Entry> = if self.gnu {
            // Without "-prune" it would go down into the folders.
            let out = self.must(&format!("cd ? && ls >/dev/null && {{ find . ! -name . -prune {FORMAT} 2>/dev/null; exit 0; }}"), &[path]).await?;
            out.split(|b| *b == 0).filter_map(exact).collect()
        } else {
            let year = crate::clock::now().year as i64;
            let out = self.must("cd ? && ls -la", &[path]).await?;
            out.split(|b| *b == b'\n').filter_map(|l| human_line(l, year)).collect()
        };
        // A server must not be able to name files outside of the folder it was asked about.
        all.retain(|e| e.name.is_name());
        let links: Vec<usize> = (0..all.len()).filter(|i| all[*i].kind == Kind::Link).collect();
        for some in links.chunks(500) {
            // Tells for each link whether it leads to a folder, or how large the file is.
            let mut text = script("cd ? || exit 1; for f in", &[path]);
            some.iter().for_each(|i| { text.push(b' '); text.extend(quote(&[b"./", &all[*i].name.0[..]].concat())) });
            text.extend(b"; do if [ -d \"$f\" ]; then echo d; elif [ -f \"$f\" ] && [ -r \"$f\" ]; then wc -c < \"$f\"; else echo; fi; done");
            let (_, out, _) = self.ask(text).await?;
            for (i, line) in some.iter().zip(String::from_utf8_lossy(&out).lines()) {
                match line.trim() { "d" => all[*i].kind = Kind::LinkToFolder, n => if let Ok(size) = n.parse() { all[*i].size = size } }
            }
        }
        Ok(all)
    }

    /// The complete path. "~" stands for the home folder.
    pub async fn real(&self, path: &Raw) -> Done<Raw> {
        let end = b"; printf '%s' \"$PWD\"";
        let mut text = b"cd".to_vec();
        match path.0.strip_prefix(b"~") {
            Some([]) => {}
            Some([b'/', rest @ ..]) => { text.extend(b" && cd "); text.extend(quote(&[b"./", rest].concat())) }
            _ if path.0.starts_with(b"/") => { text.extend(b" "); text.extend(quote(&path.0)) }
            _ => { text.extend(b" && cd "); text.extend(quote(&[b"./", &path.0[..]].concat())) }
        }
        text.extend(b" || exit 1");
        text.extend(end);
        match self.ask(text).await? { (0, out, _) => Ok(Raw(out)), (code, _, said) => Err(problem(Some(code), &said)) }
    }

    pub async fn stat(&self, path: &Raw) -> Done<Option<Entry>> {
        let look = if self.gnu { format!("find -L ? -prune {FORMAT}") } else { "ls -ladL ?".into() };
        let done = self.must(&format!("[ -e ? ] || [ -L ? ] || exit {GONE}; {look}"), &[path, path, path]).await;
        let out = match done { Ok(out) => out, Err(e) if e == problem(Some(GONE), b"") => return Ok(None), Err(e) => return Err(e) };
        let found = if self.gnu { exact(out.strip_suffix(b"\0").unwrap_or(&out)) } else { human_line(out.trim_ascii_end(), crate::clock::now().year as i64) };
        found.map(|e| Some(Entry { name: path.name(), ..e })).ok_or_else(|| "The server did not answer.".into())
    }

    pub async fn make_folder(&self, path: &Raw) -> Done<()> { self.must("mkdir ?", &[path]).await.map(drop) }

    pub async fn make_file(&self, path: &Raw) -> Done<()> {
        self.must(&format!("if [ -e ? ] || [ -L ? ]; then exit {TAKEN}; fi; : > ?"), &[path; 3]).await.map(drop)
    }

    pub async fn rename(&self, from: &Raw, to: &Raw) -> Done<()> {
        self.must(&format!("if [ -e ? ] || [ -L ? ]; then exit {TAKEN}; fi; mv ? ? </dev/null"), &[to, to, from, to]).await.map(drop)
    }

    pub async fn remove(&self, path: &Raw, folder: bool) -> Done<()> { self.must(if folder { "rmdir ?" } else { "rm -f ?" }, &[path]).await.map(drop) }

    pub async fn set_mode(&self, path: &Raw, mode: u32) -> Done<()> { self.must(&format!("chmod {mode:03o} ?"), &[path]).await.map(drop) }

    pub async fn set_time(&self, path: &Raw, modified: i64) -> Done<()> {
        let (y, m, d) = civil(modified.div_euclid(86_400));
        let s = modified.rem_euclid(86_400);
        self.must(&format!("TZ=UTC0 touch -t {y:04}{m:02}{d:02}{:02}{:02}.{:02} ?", s / 3600, s / 60 % 60, s % 60), &[path]).await.map(drop)
    }

    pub async fn read(&self, path: &Raw, from: u64) -> Done<ScpReader> {
        let how = if from == 0 { "exec cat < ?".to_string() } else { format!("exec tail -c +{} < ?", from + 1) };
        let text = script(&format!("if [ -d ? ]; then echo 'x: This is a folder' >&2; exit 1; fi; {how}"), &[path, path]);
        let run = Run::start(&self.base, &text).await?;
        if let Some(write) = &run.write { let _ = write.eof().await; }
        Ok(ScpReader(run))
    }

    pub async fn write(&self, path: &Raw, from: u64) -> Done<ScpWriter> {
        let text = if from == 0 { script("cat > ?", &[path]) } else {
            script(&format!("[ $(wc -c < ?) -eq {from} ] || exit {CHANGED}; cat >> ?"), &[path, path])
        };
        Ok(ScpWriter(Run::start(&self.base, &text).await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_and_lines() {
        assert_eq!(script("mv ? ?", &[&"a b".into(), &"it's".into()]), b"mv 'a b' 'it'\\''s'");
        let e = exact(b"l d 7 1767323045.5000000 777 ann users my  link").unwrap();
        assert_eq!((e.name.to_string().as_str(), e.kind, e.size, e.modified, e.mode, e.owner.as_str()), ("my  link", Kind::LinkToFolder, 7, 1_767_323_045, Some(0o777), "ann users"));
        assert!(exact(b"").is_none());
        assert_eq!(problem(Some(1), b"mkdir: cannot create directory 'x': Permission denied\n"), "Permission denied.");
        assert_eq!(problem(Some(2), b"sh: 1: cannot open /x: No such file\n"), "No such file.");
        assert_eq!(problem(Some(GONE), b""), "This does not exist.");
    }
}

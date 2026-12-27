//! Moves files and whole folders from one place to another, and looks through folders.

use crate::known::glob;
use crate::remote::{Done, Entry, Kind, Place, Raw};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use tokio::sync::{Notify, oneshot};

/// What to do with a file that is there already.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Exists { #[default] Ask, Overwrite, Newer, Resume, Rename, Skip }

impl Exists {
    pub fn from(choice: &str) -> Exists {
        match choice {
            "Overwrite" => Exists::Overwrite,
            "Overwrite if newer" => Exists::Newer,
            "Resume" => Exists::Resume,
            "Rename" => Exists::Rename,
            "Skip" => Exists::Skip,
            _ => Exists::Ask,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rules {
    pub exists: Exists,
    pub keep_time: bool,
    pub keep_mode: bool,
    /// How often a file is tried again.
    pub tries: u32,
    /// 0 as it is, 1 text gets the line ends of Linux, 2 only for names that look like text.
    pub text: i32,
}

#[derive(Clone)]
pub struct Task {
    pub from: Place,
    pub from_path: Raw,
    pub to: Place,
    pub to_path: Raw,
    pub kind: Kind,
}

pub struct Conflict {
    pub from: Raw,
    pub to: Raw,
    pub here: Entry,
    pub there: Entry,
}

/// The answer to a conflict: what to do, the new name, and if it holds for the rest too.
pub struct Choice { pub how: Exists, pub name: String, pub all: bool }

pub enum Tell {
    Log(String),
    Ask(Conflict, oneshot::Sender<Choice>),
}

/// What a job got done, for when it is tried again.
#[derive(Default, Clone)]
struct Past {
    arrived: HashSet<Raw>,
    /// Files that came only in part, and what they are called at the other side.
    partial: HashMap<Raw, Raw>,
}

/// How a running transfer is watched and steered from outside.
#[derive(Default)]
pub struct Control {
    pub done: AtomicU64,
    pub total: AtomicU64,
    pub files: AtomicU32,
    pub skipped: AtomicU32,
    /// What it works on now, below the name of the job.
    pub now: Mutex<String>,
    past: Mutex<Past>,
    pause: AtomicBool,
    stop: AtomicBool,
    wake: Notify,
}

const STOPPED: &str = "Stopped.";

impl Control {
    /// For another try of the same job, which goes on where this one ended.
    pub fn next(&self) -> Control { Control { past: Mutex::new(self.past.lock().unwrap().clone()), ..Default::default() } }

    pub fn pause(&self, on: bool) { self.pause.store(on, Relaxed); self.wake.notify_waiters(); }
    pub fn stop(&self) { self.stop.store(true, Relaxed); self.wake.notify_waiters(); }
    pub fn stopped(&self) -> bool { self.stop.load(Relaxed) }

    /// Waits while paused. Fails when the transfer was stopped.
    async fn go_on(&self) -> Done<()> {
        loop {
            if self.stopped() {
                return Err(STOPPED.into());
            }
            if !self.pause.load(Relaxed) {
                return Ok(());
            }
            // Asking again after a while covers a wake-up that came between the look and the wait.
            let _ = tokio::time::timeout(std::time::Duration::from_millis(250), self.wake.notified()).await;
        }
    }
}

const TEXT: &[&str] = &[
    "txt", "md", "csv", "log", "ini", "conf", "cfg", "xml", "json", "yml", "yaml", "toml", "html", "htm", "css", "js", "ts", "php", "py", "pl",
    "rb", "sh", "bat", "ps1", "sql", "c", "h", "cpp", "hpp", "cs", "java", "go", "rs", "tex",
];

/// Turns the line ends of Windows into those of Linux, also when a pair is split between two pieces.
#[derive(Default)]
struct LineEnds { held: bool }

impl LineEnds {
    fn pass(&mut self, piece: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(piece.len() + 1);
        for b in piece {
            if std::mem::take(&mut self.held) && *b != b'\n' {
                out.push(b'\r');
            }
            if *b == b'\r' { self.held = true } else { out.push(*b) }
        }
        out
    }
}

struct Work<'a> {
    task: &'a Task,
    rules: Rules,
    control: &'a Control,
    tell: &'a (dyn Fn(Tell) + Send + Sync),
}

/// Runs one job. The error is a sentence for the user.
pub async fn run(task: &Task, rules: Rules, control: &Control, tell: &(dyn Fn(Tell) + Send + Sync)) -> Done<()> {
    if let (Place::Ftp(a), Place::Ftp(b)) = (&task.from, &task.to) && Arc::ptr_eq(a, b) && a.is_alone() {
        return Err("This session uses only one connection, which cannot read and write at once.".into());
    }
    let mut work = Work { task, rules, control, tell };
    if !task.kind.is_folder() {
        let entry = task.from.stat(&task.from_path).await?.ok_or("The file is gone.")?;
        control.total.store(entry.size, Relaxed);
        return work.file(&task.from_path, &task.to_path, &entry).await;
    }
    if task.from.is_local() == task.to.is_local() && task.to_path.0.starts_with(&[&task.from_path.0[..], b"/"].concat()) {
        return Err("A folder cannot be copied into itself.".into());
    }
    // The whole list first, so the progress means something.
    let mut folders = vec![(task.from_path.clone(), task.to_path.clone(), None)];
    let mut files = Vec::new();
    let mut at = 0;
    while at < folders.len() {
        control.go_on().await?;
        let (from, to, _) = folders[at].clone();
        *control.now.lock().unwrap() = from.below(&task.from_path);
        for e in task.from.list(&from).await.map_err(|e| format!("{from}: {e}"))? {
            let (a, b) = (from.join(&e.name), to.join(&e.name));
            match e.kind {
                Kind::Folder => folders.push((a, b, e.mode)),
                Kind::File | Kind::Link => { control.total.fetch_add(e.size, Relaxed); files.push((a, b, e)); }
                // Following links to folders could go around in circles.
                Kind::LinkToFolder => tell(Tell::Log(format!("Left out {a}: it is a link to a folder."))),
                Kind::Other => tell(Tell::Log(format!("Left out {a}: it is not a normal file."))),
            }
        }
        at += 1;
    }
    for (_, to, _) in &folders {
        control.go_on().await?;
        match task.to.stat(to).await? {
            Some(e) if e.kind.is_folder() => {}
            Some(_) => return Err(format!("{to} is a file and not a folder.")),
            None => task.to.make_folder(to).await.map_err(|e| format!("{to}: {e}"))?,
        }
    }
    // One bad file does not keep the others from arriving.
    let mut failed = Vec::new();
    for (from, to, entry) in &files {
        *control.now.lock().unwrap() = from.below(&task.from_path);
        let before = control.done.load(Relaxed);
        if let Err(e) = work.file(from, to, entry).await {
            if control.stopped() {
                return Err(e);
            }
            tell(Tell::Log(format!("{from}: {e}")));
            failed.push(format!("{}: {e}", from.below(&task.from_path)));
            control.done.store(before + entry.size, Relaxed);
        }
    }
    if rules.keep_mode {
        for (_, to, mode) in folders.iter().rev() {
            if let Some(mode) = mode { let _ = task.to.set_mode(to, *mode).await; }
        }
    }
    match failed.len() {
        0 => Ok(()),
        1 => Err(failed.remove(0)),
        n => Err(format!("{n} files did not arrive. The first: {}", failed[0])),
    }
}

/// "name (2).txt", or the next number that is free.
async fn free_name(place: &Place, path: &Raw) -> Done<Raw> {
    let (dir, name) = (path.parent(), path.name());
    let dot = name.0.iter().rposition(|b| *b == b'.').filter(|at| *at > 0).unwrap_or(name.0.len());
    for n in 2..1000 {
        let new = dir.join(&Raw([&name.0[..dot], format!(" ({n})").as_bytes(), &name.0[dot..]].concat()));
        if place.stat(&new).await?.is_none() {
            return Ok(new);
        }
    }
    Err("No free name was found.".into())
}

impl Work<'_> {
    async fn file(&mut self, from: &Raw, to: &Raw, entry: &Entry) -> Done<()> {
        self.control.go_on().await?;
        let task = self.task;
        let mut to = to.clone();
        let mut start = 0;
        let name = to.name().to_string().to_lowercase();
        let looks = name.rsplit_once('.').is_some_and(|(_, end)| TEXT.contains(&end));
        let text = task.to.is_local() && !task.from.is_local() && (self.rules.text == 1 || self.rules.text == 2 && looks);
        if self.control.past.lock().unwrap().arrived.contains(from) {
            self.control.done.fetch_add(entry.size, Relaxed);
            return Ok(());
        }
        let half = self.control.past.lock().unwrap().partial.get(from).cloned();
        if let Some(half) = &half {
            to = half.clone();
            start = task.to.stat(&to).await?.map_or(0, |e| e.size);
            if text || start > entry.size { start = 0 }
        }
        while half.is_none() && let Some(there) = task.to.stat(&to).await? {
            if there.kind.is_folder() {
                return Err(format!("{to} is a folder."));
            }
            let mut how = self.rules.exists;
            let mut renamed = None;
            if how == Exists::Ask {
                let (reply, answer) = oneshot::channel();
                (self.tell)(Tell::Ask(Conflict { from: from.clone(), to: to.clone(), here: entry.clone(), there: there.clone() }, reply));
                let choice = answer.await.map_err(|_| { self.control.stop(); STOPPED.to_string() })?;
                how = choice.how;
                if choice.all {
                    self.rules.exists = how;
                } else if how == Exists::Rename {
                    let new = Raw::from(choice.name);
                    if !new.is_name() {
                        return Err("This name cannot be used.".into());
                    }
                    renamed = Some(to.parent().join(&new));
                }
            }
            match how {
                Exists::Overwrite | Exists::Ask => break,
                Exists::Newer if entry.modified > there.modified => break,
                Exists::Resume if text => break,
                Exists::Resume if there.size < entry.size => { start = there.size; break; }
                Exists::Rename => {
                    to = match renamed { Some(new) => new, None => free_name(&task.to, &to).await? };
                    // A name the user typed may be taken as well, which asks again.
                    if self.rules.exists != Exists::Ask { break }
                }
                Exists::Skip | Exists::Newer | Exists::Resume => {
                    self.control.skipped.fetch_add(1, Relaxed);
                    self.control.done.fetch_add(entry.size, Relaxed);
                    (self.tell)(Tell::Log(format!("Skipped {to}: it is there already.")));
                    return Ok(());
                }
            }
        }
        self.control.past.lock().unwrap().partial.insert(from.clone(), to.clone());
        let before = self.control.done.load(Relaxed);
        let mut tries = 0;
        loop {
            self.control.done.store(before + start, Relaxed);
            match self.copy(from, &to, start, text).await {
                Ok(()) => break,
                Err(e) if self.control.stopped() || tries >= self.rules.tries => return Err(e),
                Err(e) => {
                    tries += 1;
                    (self.tell)(Tell::Log(format!("{from}: {e} Trying again ({tries} of {}).", self.rules.tries)));
                    // What arrived so far stays, and the next try goes on behind it.
                    if !text && let Ok(Some(half)) = task.to.stat(&to).await && half.size <= entry.size { start = half.size }
                    self.control.done.store(before + start, Relaxed);
                    tokio::time::sleep(std::time::Duration::from_millis(700 * tries as u64)).await;
                }
            }
        }
        {
            let mut past = self.control.past.lock().unwrap();
            past.partial.remove(from);
            past.arrived.insert(from.clone());
        }
        if self.rules.keep_mode && let Some(mode) = entry.mode {
            let _ = task.to.set_mode(&to, mode & 0o777).await;
        }
        // Not every server lets others set the time, and the file itself is fine without it.
        if self.rules.keep_time && entry.modified > 0 {
            let _ = task.to.set_time(&to, entry.modified).await;
        }
        self.control.files.fetch_add(1, Relaxed);
        Ok(())
    }

    async fn copy(&self, from: &Raw, to: &Raw, start: u64, text: bool) -> Done<()> {
        let mut reader = self.task.from.read(from, start).await?;
        let mut writer = self.task.to.write(to, start).await?;
        let mut ends = LineEnds::default();
        while let Some(piece) = reader.next().await? {
            self.control.go_on().await?;
            if text { writer.put(&ends.pass(&piece)).await? } else { writer.put(&piece).await? }
            self.control.done.fetch_add(piece.len() as u64, Relaxed);
        }
        if ends.held {
            writer.put(b"\r").await?;
        }
        writer.finish().await
    }
}

/// Looks for names in a folder and everything below it. A pattern with * or ? has to fit the whole name.
pub async fn search(
    place: &Place, root: &Raw, pattern: &str, case: bool, stop: &AtomicBool, found: &(dyn Fn(Raw, Entry) + Send + Sync),
) -> Done<()> {
    let fold = |t: String| if case { t } else { t.to_lowercase() };
    let pattern = fold(pattern.into());
    let whole = pattern.contains(['*', '?']);
    let mut left = vec![root.clone()];
    while let Some(dir) = left.pop() {
        if stop.load(Relaxed) {
            break;
        }
        // Folders that may not be read are common, so they do not end the search.
        let Ok(all) = place.list(&dir).await else { continue };
        for e in all {
            let name = fold(e.name.to_string());
            if e.kind == Kind::Folder {
                left.push(dir.join(&e.name));
            }
            if if whole { glob(&pattern, &name) } else { name.contains(&pattern) } {
                found(dir.clone(), e);
            }
        }
    }
    Ok(())
}

/// Everything below a folder, by its path inside of it. Links to folders are left out.
pub async fn everything(place: &Place, root: &Raw, deep: bool, stop: &AtomicBool) -> Done<BTreeMap<Raw, Entry>> {
    let mut all = BTreeMap::new();
    let mut left = vec![(root.clone(), Raw::default())];
    while let Some((dir, inside)) = left.pop() {
        if stop.load(Relaxed) {
            return Err(STOPPED.into());
        }
        for e in place.list(&dir).await.map_err(|e| format!("{dir}: {e}"))? {
            let path = if inside.0.is_empty() { e.name.clone() } else { inside.join(&e.name) };
            if e.kind == Kind::Folder && deep {
                left.push((dir.join(&e.name), path.clone()));
            }
            if matches!(e.kind, Kind::File | Kind::Link) || e.kind == Kind::Folder && deep {
                all.insert(path, e);
            }
        }
    }
    Ok(all)
}

/// What makes two folders equal. `None` for things that are the same.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Step { Same, ToRight, ToLeft, DropLeft, DropRight, Unclear }

/// `way`: 0 both ways, 1 to the right, 2 to the left, 3 and 4 the same with deleting what is too much.
pub fn step(left: Option<&Entry>, right: Option<&Entry>, way: i32, by_time: bool, by_size: bool) -> Step {
    match (left, right) {
        (Some(_), None) => match way { 2 => Step::Same, 4 => Step::DropLeft, _ => Step::ToRight },
        (None, Some(_)) => match way { 1 => Step::Same, 3 => Step::DropRight, _ => Step::ToLeft },
        (Some(l), Some(r)) if l.kind.is_folder() != r.kind.is_folder() => Step::Unclear,
        (Some(l), Some(r)) if !l.kind.is_folder() => {
            // Some servers only keep even seconds, and lists for people only minutes.
            let gap = l.modified - r.modified;
            let time = by_time && gap.abs() > 2;
            if !time && !(by_size && l.size != r.size) {
                return Step::Same;
            }
            match way {
                1 | 3 => Step::ToRight,
                2 | 4 => Step::ToLeft,
                _ if !time => Step::Unclear,
                _ if gap > 0 => Step::ToRight,
                _ => Step::ToLeft,
            }
        }
        _ => Step::Same,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::Temp;

    fn rules(exists: Exists) -> Rules { Rules { exists, keep_time: true, ..Default::default() } }

    #[tokio::test]
    async fn folders_and_conflicts() {
        let temp = Temp::new("transfer");
        let at = |p: &str| temp.0.join(p);
        std::fs::create_dir_all(at("a/deep/er")).unwrap();
        std::fs::write(at("a/one"), "first").unwrap();
        std::fs::write(at("a/deep/er/two"), vec![7u8; 400_000]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/", at("a/root")).unwrap();
        let raw = |p: &str| Raw::from_path(&at(p));
        let task = |a: &str, b: &str, kind| Task { from: Place::Local, from_path: raw(a), to: Place::Local, to_path: raw(b), kind };
        let control = Control::default();
        let lines = Mutex::new(vec![]);
        let tell = |t: Tell| if let Tell::Log(l) = t { lines.lock().unwrap().push(l) };
        run(&task("a", "b", Kind::Folder), rules(Exists::Ask), &control, &tell).await.unwrap();
        assert_eq!(std::fs::read(at("b/deep/er/two")).unwrap().len(), 400_000);
        assert_eq!((control.done.load(Relaxed), control.total.load(Relaxed), control.files.load(Relaxed)), (400_005, 400_005, 2));
        assert!(!at("b/root").exists() && lines.lock().unwrap().len() == usize::from(cfg!(unix)));
        assert!(run(&task("a", "a/deep/x", Kind::Folder), rules(Exists::Ask), &control, &tell).await.is_err());

        // Resume adds the rest, skip and newer leave things alone, rename finds a free name.
        std::fs::write(at("part"), "fi").unwrap();
        let one = |how| { let t = task("a/one", "part", Kind::File); async move { run(&t, rules(how), &Control::default(), &|_| {}).await } };
        one(Exists::Resume).await.unwrap();
        assert_eq!(std::fs::read_to_string(at("part")).unwrap(), "first");
        std::fs::write(at("part"), "mine").unwrap();
        one(Exists::Skip).await.unwrap();
        one(Exists::Newer).await.unwrap();
        one(Exists::Rename).await.unwrap();
        assert_eq!(std::fs::read_to_string(at("part")).unwrap(), "mine");
        assert_eq!(std::fs::read_to_string(at("part (2)")).unwrap(), "first");
        let answer = |t: Tell| if let Tell::Ask(c, reply) = t {
            assert_eq!((c.here.size, c.there.size), (5, 4));
            let _ = reply.send(Choice { how: Exists::Overwrite, name: String::new(), all: false });
        };
        run(&task("a/one", "part", Kind::File), rules(Exists::Ask), &Control::default(), &answer).await.unwrap();
        assert_eq!(std::fs::read_to_string(at("part")).unwrap(), "first");
        let stopped = Control::default();
        stopped.stop();
        assert!(run(&task("a", "c", Kind::Folder), rules(Exists::Ask), &stopped, &tell).await.is_err());

        // Another try takes the rest of what came in part, and leaves alone what arrived.
        let first = Control::default();
        first.past.lock().unwrap().partial.insert(raw("a/one"), raw("half"));
        first.past.lock().unwrap().arrived.insert(raw("a/deep/er/two"));
        std::fs::write(at("half"), "fir").unwrap();
        run(&task("a", "d", Kind::Folder), rules(Exists::Ask), &first.next(), &tell).await.unwrap();
        assert_eq!(std::fs::read_to_string(at("half")).unwrap(), "first");
        assert!(!at("d/one").exists() && !at("d/deep/er/two").exists());

        let hits = Mutex::new(vec![]);
        search(&Place::Local, &raw("a"), "T?O", false, &AtomicBool::new(false), &|_, e| hits.lock().unwrap().push(e.name.to_string())).await.unwrap();
        assert_eq!(*hits.lock().unwrap(), ["two"]);
        let all = everything(&Place::Local, &raw("a"), true, &AtomicBool::new(false)).await.unwrap();
        assert_eq!(all.keys().map(|k| k.to_string()).collect::<Vec<_>>(), ["deep", "deep/er", "deep/er/two", "one"]);
    }

    #[test]
    fn steps_and_line_ends() {
        let e = |size, modified| Entry { name: "x".into(), kind: Kind::File, size, modified, mode: None, owner: String::new() };
        let (old, new) = (e(1, 100), e(2, 200));
        assert_eq!(step(Some(&new), Some(&old), 0, true, true), Step::ToRight);
        assert_eq!(step(Some(&old), Some(&new), 0, true, true), Step::ToLeft);
        assert_eq!(step(Some(&old), Some(&new), 0, false, true), Step::Unclear);
        assert_eq!(step(Some(&old), Some(&e(1, 101)), 0, true, true), Step::Same);
        assert_eq!(step(None, Some(&new), 1, true, true), Step::Same);
        assert_eq!(step(None, Some(&new), 3, true, true), Step::DropRight);
        let mut ends = LineEnds::default();
        assert_eq!([ends.pass(b"a\r"), ends.pass(b"\nb\rc\r\n")].concat(), b"a\nb\rc\n");
    }
}

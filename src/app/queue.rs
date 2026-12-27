//! The transfer queue of Zftp, files opened for editing, and questions about files that exist already.

use super::*;
use crate::remote::{self, Entry, Kind, Place, Raw};
use crate::transfer::{self, Choice, Conflict, Control, Exists, Rules, Task, Tell};
use std::sync::atomic::Ordering::Relaxed;
use tokio::sync::oneshot;

const WAITING: i32 = 0;
const RUNNING: i32 = 1;
const PAUSED: i32 = 2;
const DONE: i32 = 3;
const FAILED: i32 = 4;
const SKIPPED: i32 = 5;

type Finish = Box<dyn FnOnce(&Rc<App>, bool)>;

pub struct JobState {
    id: i32,
    task: Task,
    up: bool,
    state: i32,
    /// Waits until the user starts it.
    pub held: bool,
    error: String,
    control: Arc<Control>,
    began: Option<Instant>,
    spent: Duration,
    /// How much had arrived at which moment, to tell the speed.
    pace: VecDeque<(Instant, u64)>,
    size: u64,
    exists: Option<Exists>,
    pub batch: i32,
    /// The tab with the server, if there is one.
    tab: i32,
    /// How many may run at the same time.
    most: usize,
    /// Text files get their line ends changed: 0 no, 1 yes, 2 by name.
    mode: i32,
    picked: bool,
    cells: Vec<SharedString>,
    pub then: Option<Finish>,
    /// The window that asked for it, for questions and news.
    pub owner: Owner,
}

#[derive(Default)]
pub struct Queue {
    jobs: Vec<JobState>,
    pub rows: Rc<VecModel<Job>>,
    anchor: usize,
    after: i32,
    /// Answers that hold for all files of one command.
    answers: HashMap<i32, Exists>,
    conflicts: VecDeque<(i32, Conflict, oneshot::Sender<Choice>)>,
    asking: bool,
    edits: Vec<Edit>,
}

/// A file from a server that is open in an editor.
struct Edit { tab: i32, place: Place, remote: Raw, copy: std::path::PathBuf, seen: Option<std::time::SystemTime>, sending: bool }

impl Queue {
    pub fn is_empty(&self) -> bool { self.jobs.is_empty() && self.edits.is_empty() }
    pub fn active(&self) -> usize { self.jobs.iter().filter(|j| matches!(j.state, WAITING | RUNNING | PAUSED) && !j.held).count() }
    /// How many unfinished jobs need one of these connections.
    pub fn uses(&self, places: &[Place]) -> usize {
        let uses = |j: &JobState| places.iter().any(|p| files::same(p, &j.task.from) || files::same(p, &j.task.to));
        self.jobs.iter().filter(|j| matches!(j.state, WAITING | RUNNING | PAUSED) && uses(j)).count()
    }
    fn job(&mut self, id: i32) -> Option<&mut JobState> { self.jobs.iter_mut().find(|j| j.id == id) }
}

impl JobState {
    fn elapsed(&self) -> Duration { self.spent + self.began.filter(|_| self.state == RUNNING).map(|b| b.elapsed()).unwrap_or_default() }

    /// Bytes per second over the last moments.
    fn speed(&self) -> f64 {
        match (self.pace.front(), self.pace.back()) {
            (Some(a), Some(b)) if self.state == RUNNING && b.0 > a.0 => (b.1.saturating_sub(a.1)) as f64 / (b.0 - a.0).as_secs_f64(),
            _ => 0.0,
        }
    }

    fn row(&mut self) -> Job {
        let (done, total) = (self.control.done.load(Relaxed), self.control.total.load(Relaxed).max(self.size));
        let part = if self.state == DONE { 1.0 } else if total == 0 { 0.0 } else { (done as f64 / total as f64).min(1.0) as f32 };
        let status = match self.state {
            WAITING if self.held => "Queued".to_string(),
            WAITING => "Waiting".into(),
            RUNNING => "Transferring".into(),
            PAUSED => "Paused".into(),
            DONE => "Finished".into(),
            SKIPPED => "Skipped".into(),
            _ => format!("Error: {}", self.error),
        };
        let now = self.control.now.lock().unwrap().clone();
        let mut name = self.task.from_path.name().to_string();
        if self.state == RUNNING && !now.is_empty() { name = format!("{name}/{now}") }
        let (from, to) = (self.task.from.text(&self.task.from_path), self.task.to.text(&self.task.to_path));
        let (here, there) = if self.up { (from, to) } else { (to, from) };
        let speed = self.speed();
        let rest = if speed > 1.0 { clock::span(((total.saturating_sub(done)) as f64 / speed) as u64) } else { String::new() };
        let new = [
            name, status, String::new(), remote::size(total), here, String::new(), there,
            if speed > 0.0 { format!("{}/s", remote::size(speed as u64)) } else { String::new() }, rest,
            if self.elapsed().is_zero() { String::new() } else { clock::span(self.elapsed().as_secs()) },
        ];
        if !new.iter().map(String::as_str).eq(self.cells.iter().map(SharedString::as_str)) { self.cells = new.iter().map(Into::into).collect() }
        Job { id: self.id, up: self.up, state: self.state, part, cells: Default::default(), picked: self.picked }
    }
}

impl App {
    /// Changes a job that was just added.
    pub fn job(&self, id: i32, change: impl FnOnce(&mut JobState)) {
        if let Some(j) = self.desk.borrow_mut().queue.job(id) { change(j) }
    }

    /// Jobs that belong together share the answers to questions.
    pub fn new_batch(&self) -> i32 {
        self.next.set(self.next.get() + 1);
        self.next.get() as i32
    }

    /// Puts a transfer at the end of the queue. It starts with the next call of `pump`.
    #[allow(clippy::too_many_arguments)]
    pub fn add_job(self: &Rc<Self>, from: Place, from_path: Raw, to: Place, to_path: Raw, e: &Entry, up: bool, exists: Option<Exists>) -> i32 {
        let id = self.new_batch();
        let mut desk = self.desk.borrow_mut();
        let server = if to.is_local() { &from } else { &to };
        let tab = desk.sides.iter().flat_map(|s| &s.tabs).find(|t| !t.is_local() && t.place.as_ref().is_some_and(|p| files::same(p, server)));
        let most = tab.and_then(|t| t.session.as_ref()).map_or(2.0, |s| s.values.session().number("files.at-once")).clamp(1.0, 10.0) as usize;
        let (tab, mode) = (tab.map_or(-1, |t| t.id), tab.map_or(0, |t| t.mode));
        desk.queue.jobs.push(JobState {
            id, up, state: WAITING, held: false, error: String::new(), control: Arc::default(), began: None, spent: Duration::ZERO, pace: VecDeque::new(),
            size: if e.kind.is_folder() { 0 } else { e.size }, exists, batch: id, tab, most, mode, picked: false, cells: vec![], then: None, owner: Owner::Files,
            task: Task { from, from_path, to, to_path, kind: e.kind },
        });
        id
    }

    /// Starts as many waiting jobs as may run together.
    pub fn pump(self: &Rc<Self>) {
        loop {
            let start = {
                let mut desk = self.desk.borrow_mut();
                let q = &mut desk.queue;
                let running = q.jobs.iter().filter(|j| j.state == RUNNING).count();
                let Some(j) = q.jobs.iter_mut().find(|j| j.state == WAITING && !j.held).filter(|j| running < j.most) else { break };
                j.state = RUNNING;
                j.control = Arc::new(j.control.next());
                j.began = Some(Instant::now());
                j.error.clear();
                j.pace.clear();
                (j.id, j.task.clone(), j.control.clone(), j.exists, j.up, j.tab, j.mode)
            };
            let (id, task, control, exists, up, tab, mode) = start;
            let rules = self.prefs(|p| Rules {
                exists: exists.unwrap_or_else(|| Exists::from(&p.text(if up { "files.when-it-exists-up" } else { "files.when-it-exists-down" }))),
                keep_time: p.on("files.keep-times"), keep_mode: p.on("files.keep-access"), tries: p.number("files.tries").clamp(0.0, 99.0) as u32, text: mode,
            });
            self.log_line(tab, &format!("{} {} to {}", if up { "Sending" } else { "Fetching" }, task.from.text(&task.from_path), task.to.text(&task.to_path.parent())));
            let work = async move {
                let tell = |t: Tell| match t {
                    Tell::Log(text) => later(move |a| a.log_line(tab, &text)),
                    Tell::Ask(c, reply) => later(move |a| a.conflict(id, c, reply)),
                };
                transfer::run(&task, rules, &control, &tell).await
            };
            self.wait_for(work, move |a, done| a.job_done(id, done));
        }
        self.show_jobs();
    }

    fn job_done(self: &Rc<Self>, id: i32, done: Result<(), String>) {
        let remove = self.prefs(|p| p.on("files.remove-finished"));
        let (then, fine, task, line, tab, owner) = {
            let mut desk = self.desk.borrow_mut();
            let q = &mut desk.queue;
            let Some(j) = q.job(id) else { return };
            if j.state == RUNNING { j.spent += j.began.map(|b| b.elapsed()).unwrap_or_default() }
            j.began = None;
            let name = j.task.from_path.name();
            let (files, skipped) = (j.control.files.load(Relaxed), j.control.skipped.load(Relaxed));
            let fine = done.is_ok();
            let line = match &done {
                Ok(()) if files == 0 && skipped > 0 => { j.state = SKIPPED; format!("{name}: skipped.") }
                Ok(()) => { j.state = DONE; format!("{name}: {} in {}.", remote::size(j.control.done.load(Relaxed)), if j.spent.as_secs() == 0 { "a moment".into() } else { clock::span(j.spent.as_secs()) }) }
                Err(e) => { j.state = FAILED; j.error = e.clone(); format!("{name}: {e}") }
            };
            let (then, task, tab, state, owner) = (j.then.take(), j.task.clone(), j.tab, j.state, j.owner);
            if remove && matches!(state, DONE | SKIPPED) { q.jobs.retain(|j| j.id != id) }
            (then, fine, task, line, tab, owner)
        };
        self.log_line(tab, &line);
        if owner == Owner::Shell { self.say(owner, &line) }
        // The folder it went to shows the new file soon.
        for t in self.desk.borrow_mut().sides.iter_mut().flat_map(|s| &mut s.tabs) {
            if t.path == task.to_path.parent() && t.place.as_ref().is_some_and(|p| files::same(p, &task.to)) { t.stale = true }
        }
        if let Some(f) = then { f(self, fine) }
        self.pump();
        let (left, after) = { let d = self.desk.borrow(); (d.queue.active(), d.queue.after) };
        if left == 0 && after > 0 {
            self.desk.borrow_mut().queue.after = 0;
            self.fdata().set_after(0);
            if after == 1 { self.fdata().invoke_act("disconnect".into(), 0) } else { self.window_gone(Owner::Files) }
        }
    }

    pub fn show_jobs(&self) {
        let desk = &mut *self.desk.borrow_mut();
        let rows = desk.queue.rows.clone();
        while rows.row_count() > desk.queue.jobs.len() { rows.remove(rows.row_count() - 1); }
        for (i, j) in desk.queue.jobs.iter_mut().enumerate() {
            let old = rows.row_data(i);
            let mut row = j.row();
            row.cells = match &old { Some(o) if o.cells.iter().eq(j.cells.iter().cloned()) => o.cells.clone(), _ => model(j.cells.clone()) };
            match old { Some(o) if o == row => {} Some(_) => rows.set_row_data(i, row), None => rows.push(row) }
        }
    }

    pub fn tick_jobs(self: &Rc<Self>) {
        let moving = {
            let mut desk = self.desk.borrow_mut();
            for j in desk.queue.jobs.iter_mut().filter(|j| j.state == RUNNING) {
                j.pace.push_back((Instant::now(), j.control.done.load(Relaxed)));
                while j.pace.len() > 2 && j.pace[0].0.elapsed() > Duration::from_secs(4) { j.pace.pop_front(); }
            }
            desk.queue.jobs.iter().any(|j| j.state == RUNNING)
        };
        self.pump();
        if moving { self.show_jobs() }
        self.watch_edits();
    }

    pub fn job_pick(&self, i: i32, ctrl: bool, shift: bool) {
        {
            let mut desk = self.desk.borrow_mut();
            let q = &mut desk.queue;
            let Ok(i) = usize::try_from(i) else {
                q.jobs.iter_mut().for_each(|j| j.picked = false);
                drop(desk);
                return self.show_jobs();
            };
            if i >= q.jobs.len() { return }
            if shift {
                let (a, b) = (q.anchor.min(i), q.anchor.max(i));
                q.jobs.iter_mut().enumerate().for_each(|(n, j)| j.picked = (a..=b).contains(&n) || ctrl && j.picked);
            } else {
                if ctrl { q.jobs[i].picked ^= true } else { q.jobs.iter_mut().enumerate().for_each(|(n, j)| j.picked = n == i) }
                q.anchor = i;
            }
        }
        self.show_jobs();
    }

    /// Puts a job that ended or was paused back in line. The server may have been reached anew since.
    fn job_again(&self, ids: &[i32]) {
        let mut desk = self.desk.borrow_mut();
        let places: HashMap<i32, Place> = desk.sides.iter().flat_map(|s| &s.tabs).filter_map(|t| Some((t.id, t.place.clone()?))).collect();
        for j in desk.queue.jobs.iter_mut().filter(|j| ids.contains(&j.id) && j.state != RUNNING) {
            if let Some(p) = places.get(&j.tab) {
                if !j.task.from.is_local() { j.task.from = p.clone() }
                if !j.task.to.is_local() { j.task.to = p.clone() }
            }
            if j.state == PAUSED && j.began.is_some() {
                j.control.pause(false);
                (j.state, j.began) = (RUNNING, Some(Instant::now()));
                continue;
            }
            // All of it once more.
            if matches!(j.state, DONE | SKIPPED) { (j.exists, j.control) = (Some(Exists::Overwrite), Arc::default()) }
            (j.state, j.held) = (WAITING, false);
        }
    }

    pub fn job_act(self: &Rc<Self>, name: &str, n: i32) {
        let ids = |want: &dyn Fn(&JobState) -> bool| -> Vec<i32> { self.desk.borrow().queue.jobs.iter().filter(|j| want(j)).map(|j| j.id).collect() };
        let picked = ids(&|j| j.picked);
        let first = self.desk.borrow().queue.jobs.iter().find(|j| j.picked).map(|j| (j.task.clone(), j.up, j.state));
        match name {
            "open" | "folder" => if let Some((task, up, _)) = first {
                let here = if up { task.from_path } else { task.to_path };
                if (if up { &task.from } else { &task.to }).is_local() {
                    let path = if name == "open" { here } else { here.parent() };
                    self.open_with_desktop(Owner::Files, &path.local().to_string_lossy());
                }
            },
            "now" => {
                self.job_again(&picked);
                // These go to the front of the line.
                let q = &mut self.desk.borrow_mut().queue;
                q.jobs.sort_by_key(|j| if j.state == RUNNING { 0 } else if j.picked { 1 } else { 2 });
            }
            "pause" | "pause-all" => {
                let all = name == "pause-all";
                for j in self.desk.borrow_mut().queue.jobs.iter_mut().filter(|j| (all || j.picked) && matches!(j.state, WAITING | RUNNING)) {
                    j.control.pause(true);
                    if j.state == RUNNING { j.spent += j.began.map(|b| b.elapsed()).unwrap_or_default() }
                    j.state = PAUSED;
                }
            }
            "resume" => self.job_again(&ids(&|j| j.picked && (j.state == PAUSED || j.held))),
            "resume-all" => self.job_again(&ids(&|j| j.state == PAUSED || j.held)),
            "retry-all" => self.job_again(&ids(&|j| j.state == FAILED)),
            "again" => self.job_again(&picked),
            "remove" | "remove-all" | "remove-done" => {
                let q = &mut self.desk.borrow_mut().queue;
                q.jobs.retain(|j| {
                    let goes = match name { "remove" => j.picked, "remove-all" => true, _ => matches!(j.state, DONE | SKIPPED) };
                    if goes { j.control.stop() }
                    !goes
                });
            }
            "status" => if let Some((task, _, _)) = first {
                let facts = {
                    let desk = self.desk.borrow();
                    let j = desk.queue.jobs.iter().find(|j| j.picked).unwrap();
                    vec![
                        ("Status", j.cells.get(1).map(ToString::to_string).unwrap_or_default()), ("From", task.from.text(&task.from_path)), ("To", task.to.text(&task.to_path)),
                        ("Done", format!("{} of {}", remote::size(j.control.done.load(Relaxed)), remote::size(j.control.total.load(Relaxed).max(j.size)))),
                        ("Files", j.control.files.load(Relaxed).to_string()), ("Skipped", j.control.skipped.load(Relaxed).to_string()), ("Elapsed", clock::span(j.elapsed().as_secs())),
                    ]
                };
                self.facts(Owner::Files, &task.from_path.name().to_string(), if task.kind.is_folder() { 1 } else { 3 }, &facts);
            },
            "after" => { self.desk.borrow_mut().queue.after = n; self.fdata().set_after(n) }
            _ => {}
        }
        self.pump();
    }

    /// The connection goes away, so its transfers cannot go on.
    pub fn stop_jobs_of(&self, place: &Place) {
        for j in self.desk.borrow_mut().queue.jobs.iter_mut().filter(|j| files::same(place, &j.task.from) && !place.is_local() || files::same(place, &j.task.to) && !place.is_local()) {
            j.control.stop();
            if j.state == WAITING { (j.state, j.error) = (FAILED, "Disconnected.".into()) }
        }
        self.show_jobs();
    }

    pub fn stop_all_jobs(&self) {
        let mut desk = self.desk.borrow_mut();
        desk.queue.jobs.iter().for_each(|j| j.control.stop());
        desk.queue.jobs.clear();
        desk.queue.conflicts.clear();
    }

    // --- files that exist already

    fn conflict(self: &Rc<Self>, job: i32, c: Conflict, reply: oneshot::Sender<Choice>) {
        self.desk.borrow_mut().queue.conflicts.push_back((job, c, reply));
        self.next_conflict();
    }

    fn next_conflict(self: &Rc<Self>) {
        let (job, batch, owner, c, reply) = loop {
            let q = &mut self.desk.borrow_mut().queue;
            if q.asking { return }
            let Some((job, c, reply)) = q.conflicts.pop_front() else { return };
            if reply.is_closed() { continue }
            let (batch, owner) = q.job(job).map_or((0, Owner::Files), |j| (j.batch, j.owner));
            match q.answers.get(&batch) {
                Some(how) => { let _ = reply.send(Choice { how: *how, name: String::new(), all: true }); }
                None => { q.asking = true; break (job, batch, owner, c, reply) }
            }
        };
        let facts = |e: &Entry| format!("{}, {}", remote::size(e.size), clock::short(e.modified));
        let d = Rc::new(ConflictWindow::new().expect("a dialog"));
        let name = c.to.name().to_string();
        d.set_file(name.as_str().into());
        d.set_there(facts(&c.there).into());
        d.set_here(facts(&c.here).into());
        d.set_there_path(c.to.to_string().into());
        d.set_here_path(c.from.to_string().into());
        d.set_can_resume(c.there.size < c.here.size);
        let (stem, end) = match name.rsplit_once('.') { Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")), _ => (name.clone(), String::new()) };
        d.set_new_name(format!("{stem} (2){end}").into());
        let done = |a: &Rc<App>| { a.desk.borrow_mut().queue.asking = false; Timer::single_shot(Duration::ZERO, || if let Some(a) = app() { a.next_conflict() }) };
        let id = self.open_sheet(owner, d.clone(), move |a| {
            // Without an answer the whole command ends.
            for j in a.desk.borrow().queue.jobs.iter().filter(|j| j.id == job || j.batch == batch) { j.control.stop() }
            a.desk.borrow_mut().queue.jobs.retain(|j| j.batch != batch || j.state == RUNNING);
            done(a);
        });
        let (weak, reply) = (d.as_weak(), RefCell::new(Some(reply)));
        on!(d, on_ok, |a| {
            let (Some(d), Some(reply)) = (weak.upgrade(), reply.borrow_mut().take()) else { return };
            let how = [Exists::Overwrite, Exists::Skip, Exists::Rename, Exists::Resume][d.get_way().clamp(0, 3) as usize];
            if d.get_all() { a.desk.borrow_mut().queue.answers.insert(batch, how); }
            let _ = reply.send(Choice { how, name: d.get_new_name().trim().to_string(), all: d.get_all() });
            a.close_sheet(id);
            done(&a);
        });
    }

    // --- opening and editing

    fn open_in(self: &Rc<Self>, program: Option<&str>, file: &std::path::Path) {
        let file = file.to_string_lossy();
        match program { Some(p) => self.launch(Owner::Files, p, &file), None => self.open_with_desktop(Owner::Files, &file) }
    }

    /// Opens a file in its program. Files of a server are fetched first, and edited ones are sent back.
    pub fn open_file(self: &Rc<Self>, tab: i32, place: Place, path: Raw, e: &Entry, edit: bool) {
        let program = edit.then(|| self.prefs(|p| p.text("files.editor")));
        if place.is_local() {
            return self.open_in(program.as_deref(), &path.local());
        }
        if e.kind == Kind::Other { return self.say(Owner::Files, "This is not a normal file.") }
        let known = self.desk.borrow().queue.edits.iter().find(|x| x.remote == path && files::same(&x.place, &place)).map(|x| x.copy.clone());
        if let Some(copy) = known { return self.open_in(program.as_deref(), &copy) }
        let dir = std::env::temp_dir().join(format!("zftp-{}", store::new_uid()));
        // Only this user may look inside.
        if let Err(e) = os::files::private_folder(&dir) { return self.say(Owner::Files, &format!("Could not create a folder for the file: {e}")) }
        let copy = dir.join(path.name().local());
        let job = self.add_job(place.clone(), path.clone(), Place::Local, Raw::from_path(&copy), e, false, Some(Exists::Overwrite));
        self.job(job, |j| j.then = Some(Box::new(move |a, fine| {
            if !fine { let _ = std::fs::remove_dir_all(&dir); return }
            let seen = copy.metadata().and_then(|m| m.modified()).ok();
            a.open_in(program.as_deref(), &copy);
            a.desk.borrow_mut().queue.edits.push(Edit { tab, place, remote: path, copy, seen, sending: false });
        })));
        self.pump();
    }

    /// Sends edited files back whenever they were saved.
    fn watch_edits(self: &Rc<Self>) {
        let mut send = vec![];
        {
            let mut desk = self.desk.borrow_mut();
            let places: HashMap<i32, Place> = desk.sides.iter().flat_map(|s| &s.tabs).filter_map(|t| Some((t.id, t.place.clone()?))).collect();
            for x in desk.queue.edits.iter_mut().filter(|x| !x.sending) {
                let Ok(m) = x.copy.metadata() else { continue };
                let when = m.modified().ok();
                // Editors may still be writing, so a file has to rest for a moment.
                let rested = when.is_some_and(|w| w.elapsed().is_ok_and(|e| e > Duration::from_millis(400)));
                if when == x.seen || !rested { continue }
                if let Some(p) = places.get(&x.tab) { x.place = p.clone() }
                (x.sending, x.seen) = (true, when);
                send.push((x.copy.clone(), x.place.clone(), x.remote.clone(), m.len()));
            }
        }
        for (copy, place, remote, size) in send {
            let e = Entry { name: remote.name(), kind: Kind::File, size, modified: 0, mode: None, owner: String::new() };
            let job = self.add_job(Place::Local, Raw::from_path(&copy), place, remote.clone(), &e, true, Some(Exists::Overwrite));
            self.job(job, |j| j.then = Some(Box::new(move |a, fine| {
                if let Some(x) = a.desk.borrow_mut().queue.edits.iter_mut().find(|x| x.copy == copy) {
                    x.sending = false;
                    if !fine { x.seen = None }
                }
                a.say(Owner::Files, &if fine { format!("{} is saved on the server.", remote.name()) } else { format!("{} could not be saved on the server.", remote.name()) });
            })));
        }
    }

    /// Removes the copies of files that were open. What did not reach the server stays.
    pub fn clean_edits(&self) {
        for x in std::mem::take(&mut self.desk.borrow_mut().queue.edits) {
            let same = x.copy.metadata().and_then(|m| m.modified()).ok() == x.seen && !x.sending;
            if let (true, Some(dir)) = (same, x.copy.parent()) { let _ = std::fs::remove_dir_all(dir); }
        }
    }
}

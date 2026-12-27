//! Larger windows of Zftp: finding files, comparing two folders, and permissions.

use super::*;
use crate::remote::{self, Entry, Kind, Place, Raw};
use crate::transfer::{self, Exists, Step};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// One line of a comparison: path, what is at both sides, what to do, and if it is ticked.
type Line = (Raw, Option<Entry>, Option<Entry>, Step, bool);

impl App {
    pub fn find_window(self: &Rc<Self>, side: i32, tab: i32, place: Place, path: Raw) {
        let d = Rc::new(FindWindow::new().expect("a dialog"));
        d.set_place(path.to_string().into());
        let rows: Rc<VecModel<ToolRow>> = Rc::default();
        d.set_rows(rows.clone().into());
        let found: Rc<RefCell<Vec<(Raw, Entry)>>> = Rc::default();
        // Set to end the search that is running.
        let stop: Rc<RefCell<Arc<AtomicBool>>> = Rc::default();
        let ends = stop.clone();
        let id = self.open_sheet(Owner::Files, d.clone(), move |_| ends.borrow().store(true, Relaxed));
        let weak = d.as_weak();
        {
            let (place, path, found, rows, weak) = (place.clone(), path.clone(), found.clone(), rows.clone(), weak.clone());
            on!(d, on_search, |a| {
                let Some(d) = weak.upgrade() else { return };
                stop.borrow().store(true, Relaxed);
                if d.get_busy() { return }
                if d.get_pattern().trim().is_empty() { return }
                found.borrow_mut().clear();
                rows.set_vec(vec![]);
                let flag: Arc<AtomicBool> = Arc::default();
                *stop.borrow_mut() = flag.clone();
                d.set_busy(true);
                d.set_current(-1);
                d.set_notice("Searching...".into());
                let (place, root, pattern, case) = (place.clone(), path.clone(), d.get_pattern().trim().to_string(), d.get_match_case());
                // What was found waits here until the window takes it, a few times a second.
                let box_: Arc<Mutex<Vec<(Raw, Entry)>>> = Arc::default();
                let put = box_.clone();
                let work = async move { transfer::search(&place, &root, &pattern, case, &flag, &move |dir, e| put.lock().unwrap().push((dir, e))).await };
                let timer = Rc::new(Timer::default());
                let take = { let (found, rows, weak, root) = (found.clone(), rows.clone(), weak.clone(), path.clone()); Rc::new(move || {
                    for (dir, e) in std::mem::take(&mut *box_.lock().unwrap()) {
                        if found.borrow().len() >= 20_000 { break }
                        let inside = dir.below(&root);
                        let cells = [e.name.to_string(), if inside.is_empty() { ".".into() } else { inside }, if e.kind.is_folder() { String::new() } else { remote::size(e.size) }, clock::short(e.modified)];
                        rows.push(ToolRow { cells: texts(cells) });
                        found.borrow_mut().push((dir, e));
                    }
                    if let Some(d) = weak.upgrade() { d.set_notice(format!("{} found", files::count(rows.row_count())).into()) }
                }) };
                timer.start(TimerMode::Repeated, Duration::from_millis(200), { let take = take.clone(); move || take() });
                let weak = weak.clone();
                a.wait_for(work, move |_, _| { timer.stop(); take(); if let Some(d) = weak.upgrade() { d.set_busy(false) } });
            });
        }
        let list = found.clone();
        on!(d, on_goto, |a, row| {
            let Some((dir, e)) = list.borrow().get(row.max(0) as usize).cloned() else { return };
            a.leave_sheet(id);
            a.look_into(tab, Some(if e.kind == Kind::Folder { dir.join(&e.name) } else { dir }), true);
        });
        on!(d, on_fetch, |a, row| {
            let Some((dir, e)) = found.borrow().get(row.max(0) as usize).cloned() else { return };
            let target = a.desk.borrow().other(side).and_then(|s| a.handles(s));
            let Some((_, to, folder, _)) = target else { return if let Some(d) = weak.upgrade() { d.set_notice("There is no other side to send it to.".into()) } };
            let up = !to.is_local();
            a.add_job(place.clone(), dir.join(&e.name), to, folder.join(&e.name), &e, up, None);
            a.pump();
            if let Some(d) = weak.upgrade() { d.set_notice(format!("{} is in the queue.", e.name).into()) }
        });
    }

    pub fn access_window(self: &Rc<Self>, tab: i32, place: Place, path: Raw, chosen: Vec<Entry>) {
        let d = Rc::new(AccessWindow::new().expect("a dialog"));
        let bits = chosen[0].mode.unwrap_or(0o644) as i32 & 0o777;
        d.set_file(if chosen.len() == 1 { chosen[0].name.to_string() } else { files::count(chosen.len()) }.into());
        d.set_bits(bits);
        d.set_number(format!("{bits:03o}").into());
        d.set_has_folder(chosen.iter().any(|e| e.kind == Kind::Folder));
        let id = self.open_sheet(Owner::Files, d.clone(), |_| {});
        let weak = d.as_weak();
        d.on_ticked(move |bit| if let Some(d) = weak.upgrade() { d.set_bits(d.get_bits() ^ bit); d.set_number(format!("{:03o}", d.get_bits()).into()) });
        let weak = d.as_weak();
        d.on_typed(move |t| if let (Some(d), Ok(n)) = (weak.upgrade(), i32::from_str_radix(&t, 8)) && n <= 0o777 { d.set_bits(n) });
        let weak = d.as_weak();
        on!(d, on_ok, |a| {
            let Some(d) = weak.upgrade() else { return };
            // Four digits also set the special bits.
            let Some(mode) = u32::from_str_radix(d.get_number().trim(), 8).ok().filter(|m| *m <= 0o7777) else { return };
            let deep = d.get_deep();
            a.close_sheet(id);
            let (place, path, chosen) = (place.clone(), path.clone(), chosen.clone());
            a.change_files(tab, &format!("Changing the permission of {} to {mode:03o}", files::count(chosen.len())), async move {
                for e in chosen {
                    let target = path.join(&e.name);
                    if deep && e.kind == Kind::Folder {
                        for (inside, _) in transfer::everything(&place, &target, true, &AtomicBool::new(false)).await?.into_iter().rev().filter(|(_, e)| e.kind != Kind::Link) {
                            place.set_mode(&target.join(&inside), mode).await.map_err(|t| format!("{inside}: {t}"))?;
                        }
                    }
                    place.set_mode(&target, mode).await.map_err(|t| format!("{}: {t}", e.name))?;
                }
                Ok(())
            });
        });
    }

    pub fn sync_window(self: &Rc<Self>) {
        let sides: Vec<i32> = self.desk.borrow().sides.iter().map(|s| s.id).collect();
        let (Some(left), Some(right)) = (sides.first().and_then(|s| self.handles(*s)), sides.get(1).and_then(|s| self.handles(*s))) else {
            return self.tell(Owner::Files, 2, "Two folders are needed.", "Open a server or a second local tab group first. Both sides are then compared.");
        };
        let d = Rc::new(SyncWindow::new().expect("a dialog"));
        let title = |tab: i32| self.desk.borrow().tab(tab).map(|t| t.title()).unwrap_or_default();
        d.set_left_name(title(left.0).into());
        d.set_right_name(title(right.0).into());
        d.set_left_path(left.2.to_string().into());
        d.set_right_path(right.2.to_string().into());
        d.set_notice("Nothing changes before Transfer. Hidden files count only while the lists show them.".into());
        let stop: Rc<RefCell<Arc<AtomicBool>>> = Rc::default();
        let ends = stop.clone();
        let id = self.open_sheet(Owner::Files, d.clone(), move |_| ends.borrow().store(true, Relaxed));
        let lines: Rc<RefCell<Vec<Line>>> = Rc::default();
        // Which line each visible row stands for.
        let shown: Rc<RefCell<Vec<usize>>> = Rc::default();
        let fill = { let (lines, shown, weak) = (lines.clone(), shown.clone(), d.as_weak()); Rc::new(move || {
            let Some(d) = weak.upgrade() else { return };
            let text = |e: &Option<Entry>| e.as_ref().map_or(String::new(), |e| if e.kind.is_folder() { "Folder".into() } else { format!("{}, {}", remote::size(e.size), clock::short(e.modified)) });
            let (mut rows, mut at, mut counts) = (vec![], vec![], [0; 3]);
            for (i, (path, l, r, step, on)) in lines.borrow().iter().enumerate() {
                let (action, group, wanted) = match step {
                    Step::Same => (0, 0, d.get_show_same()),
                    Step::ToRight => (1, 1, d.get_show_copies()),
                    Step::ToLeft => (2, 1, d.get_show_copies()),
                    Step::DropLeft => (3, 2, d.get_show_deletes()),
                    Step::DropRight => (4, 2, d.get_show_deletes()),
                    Step::Unclear => (5, 1, d.get_show_copies()),
                };
                if *on || group == 0 { counts[group] += 1 }
                if wanted {
                    rows.push(SyncRow { name: path.to_string().into(), left: text(l).into(), right: text(r).into(), action, on: *on });
                    at.push(i);
                }
            }
            *shown.borrow_mut() = at;
            d.set_rows(model(rows));
            d.set_ready(counts[1] + counts[2] > 0);
            d.set_notice(if counts[1] + counts[2] == 0 { "Nothing is left to do.".to_string() } else { format!("{} to copy, {} to delete, {} the same", counts[1], counts[2], counts[0]) }.into());
        }) };
        {
            let (lines, fill, weak, left, right) = (lines.clone(), fill.clone(), d.as_weak(), left.clone(), right.clone());
            on!(d, on_compare, |a| {
                let Some(d) = weak.upgrade() else { return };
                stop.borrow().store(true, Relaxed);
                if d.get_busy() { return }
                let flag: Arc<AtomicBool> = Arc::default();
                *stop.borrow_mut() = flag.clone();
                d.set_busy(true);
                d.set_ready(false);
                d.set_notice("Comparing...".into());
                let (l, r, deep) = ((left.1.clone(), left.2.clone()), (right.1.clone(), right.2.clone()), d.get_deep());
                let work = async move { tokio::try_join!(transfer::everything(&l.0, &l.1, deep, &flag), transfer::everything(&r.0, &r.1, deep, &flag)) };
                let (lines, fill, weak) = (lines.clone(), fill.clone(), weak.clone());
                a.wait_for(work, move |a, both| {
                    let Some(d) = weak.upgrade() else { return };
                    let hidden = a.prefs(|p| p.on("files.show-hidden-files"));
                    d.set_busy(false);
                    match both {
                        Ok((l, r)) => { *lines.borrow_mut() = compare(l, r, d.get_way(), d.get_by_time(), d.get_by_size()); if !hidden { leave_hidden(&mut lines.borrow_mut()) } fill() }
                        Err(e) => d.set_notice(e.into()),
                    }
                });
            });
        }
        d.on_refilter({ let fill = fill.clone(); move || fill() });
        d.on_toggle({ let (lines, fill) = (lines.clone(), fill.clone()); move |row| {
            let Some(at) = shown.borrow().get(row.max(0) as usize).copied() else { return };
            if let Some(l) = lines.borrow_mut().get_mut(at).filter(|l| !matches!(l.3, Step::Same | Step::Unclear)) { l.4 = !l.4 }
            fill();
        }});
        on!(d, on_transfer, |a| {
            let all: Vec<Line> = lines.borrow().iter().filter(|l| l.4).cloned().collect();
            let drops = all.iter().filter(|l| matches!(l.3, Step::DropLeft | Step::DropRight)).count();
            let (left, right) = (left.clone(), right.clone());
            let go = move |a: &Rc<App>| { a.close_sheet(id); a.sync(&all, &left, &right) };
            if drops == 0 { return go(&a) }
            a.confirm(Owner::Files, &format!("Delete {}?", files::count(drops)), "The comparison marked them because the other side does not have them. This cannot be undone.", &["Transfer and Delete"], move |a, _| go(a));
        });
    }

    fn sync(self: &Rc<Self>, lines: &[Line], left: &(i32, Place, Raw, Vec<Entry>), right: &(i32, Place, Raw, Vec<Entry>)) {
        // Folders are made and things are deleted first, then the files follow through the queue.
        let (mut folders, mut drops, mut files) = (vec![], vec![], vec![]);
        for (path, l, r, step, _) in lines {
            let (from, to, e) = match step { Step::ToRight => (left, right, l), Step::ToLeft => (right, left, r), Step::DropLeft => (right, left, l), Step::DropRight => (left, right, r), _ => continue };
            let Some(e) = e.clone() else { continue };
            if matches!(step, Step::DropLeft | Step::DropRight) { drops.push((to.1.clone(), to.2.join(path), e.kind)) }
            else if e.kind.is_folder() { folders.push((to.1.clone(), to.2.join(path))) }
            else { files.push((from.1.clone(), from.2.join(path), to.1.clone(), to.2.join(path), e)) }
        }
        let tab = right.0;
        self.log_line(tab, &format!("Synchronizing {} and {}", left.2, right.2));
        let work = async move {
            for (place, path) in folders { place.make_folder(&path).await.map_err(|e| format!("{path}: {e}"))? }
            for (place, path, kind) in drops {
                // It can be gone already, together with its folder.
                if place.stat(&path).await?.is_some() { place.remove(&path, kind, &|_| {}).await.map_err(|e| format!("{path}: {e}"))? }
            }
            Ok::<_, String>(())
        };
        let other = left.0;
        self.wait_for(work, move |a, done| {
            if let Err(e) = done { a.log_line(tab, &e); return a.tell(Owner::Files, 1, "The folders could not be made equal.", &e) }
            for (from, path, to, target, e) in files {
                let up = !to.is_local();
                a.add_job(from, path, to, target, &e, up, Some(Exists::Overwrite));
            }
            a.pump();
            for t in [tab, other] { a.look_into(t, None, false) }
        });
    }
}

/// What the lists do not show is neither copied nor deleted.
fn leave_hidden(lines: &mut Vec<Line>) { lines.retain(|l| !l.0.0.split(|b| *b == b'/').any(|part| part.starts_with(b"."))) }

fn compare(left: BTreeMap<Raw, Entry>, mut right: BTreeMap<Raw, Entry>, way: i32, by_time: bool, by_size: bool) -> Vec<Line> {
    let mut all: Vec<Line> = left.into_iter().map(|(path, l)| { let r = right.remove(&path); (path, Some(l), r, Step::Same, false) }).collect();
    all.extend(right.into_iter().map(|(path, r)| (path, None, Some(r), Step::Same, false)));
    all.sort_by(|a, b| a.0.cmp(&b.0));
    for l in &mut all {
        l.3 = transfer::step(l.1.as_ref(), l.2.as_ref(), way, by_time, by_size);
        l.4 = !matches!(l.3, Step::Same | Step::Unclear);
    }
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn comparing_leaves_hidden_files_alone() {
        let line = |p: &str| (Raw::from(p.to_string()), None, None, Step::ToRight, true);
        let mut lines = vec![line(".ssh"), line(".ssh/known_hosts"), line("www/.git/config"), line("www/a.b.txt"), line("notes")];
        leave_hidden(&mut lines);
        assert_eq!(lines.iter().map(|l| l.0.to_string()).collect::<Vec<_>>(), ["www/a.b.txt", "notes"]);
    }
}

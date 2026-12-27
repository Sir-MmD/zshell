//! Transfers that start by themselves at a certain time.

use super::extras::{Kept, Save, free};
use super::*;
use crate::clock;
use crate::options::With;
use crate::remote::{Place, Raw};
use crate::store::Schedule;
use crate::transfer::Exists;

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const EVERY: [&str; 3] = ["Once", "Every day", "Every week"];
/// Later than this, a time counts as missed, for example because the computer was off.
const LATE: i64 = 300;

/// Hours and minutes.
fn hour(text: &str) -> Option<(i32, i32)> {
    let (h, m) = text.trim().split_once(':')?;
    let (h, m) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m) && text.trim().len() >= 4).then_some((h, m))
}

/// The last moment up to `now` this was planned for, and the next one after it.
fn planned(every: &str, at: &str, now: i64) -> Option<(Option<i64>, Option<i64>)> {
    let today = clock::local(now);
    let on = |days: i32, h, m| clock::moment(today.year, today.month, today.day + days, h, m);
    match every {
        "Every day" => {
            let (h, m) = hour(at)?;
            Some(if on(0, h, m) <= now { (Some(on(0, h, m)), Some(on(1, h, m))) } else { (Some(on(-1, h, m)), Some(on(0, h, m))) })
        }
        "Every week" => {
            let (day, time) = at.trim().split_once(' ')?;
            let day = DAYS.iter().position(|d| day.len() >= 3 && day.is_char_boundary(3) && d.eq_ignore_ascii_case(&day[..3]))? as i32;
            let (h, m) = hour(time)?;
            let ahead = (day - clock::weekday(now)).rem_euclid(7);
            Some(if on(ahead, h, m) <= now { (Some(on(ahead, h, m)), Some(on(ahead + 7, h, m))) } else { (Some(on(ahead - 7, h, m)), Some(on(ahead, h, m))) })
        }
        _ => {
            let (date, time) = at.trim().split_once(' ')?;
            let d: Vec<i32> = date.split('-').map(|p| p.parse().ok()).collect::<Option<_>>()?;
            let [y, mo, d] = d[..] else { return None };
            let (h, m) = hour(time)?;
            if !(1970..9999).contains(&y) || !(1..=12).contains(&mo) || !(1..=31).contains(&d) { return None }
            let then = clock::moment(y, mo, d, h, m);
            // The 31st of a short month would be another day.
            if clock::local(then).day != d { return None }
            Some(if then <= now { (Some(then), None) } else { (None, Some(then)) })
        }
    }
}

fn is_due(s: &Schedule, now: i64) -> bool {
    !s.off && matches!(planned(&s.every, &s.at, now), Some((Some(then), _)) if then > s.last && now - then < LATE)
}

fn next(s: &Schedule) -> String {
    match planned(&s.every, &s.at, clock::seconds()) {
        _ if s.off => "Off".into(),
        Some((_, Some(then))) => clock::short(then),
        Some(_) => "Over".into(),
        None => "Never".into(),
    }
}

impl App {
    pub fn schedules(self: &Rc<Self>, owner: Owner) {
        let edit = move |a: &Rc<App>, old: Option<Schedule>, save: Save<Schedule>| {
            let before = old.as_ref().map(|o| o.name.clone());
            let old = old.unwrap_or_else(|| {
                // What is in front is most likely what is meant.
                let desk = a.desk.borrow();
                let server = desk.tabs().find(|t| t.session.as_ref().is_some_and(|s| s.id > 0));
                let here = desk.tabs().find(|t| t.is_local());
                Schedule {
                    session: server.and_then(|t| t.session.as_ref()).map(Session::place).unwrap_or_default(), up: true,
                    from: here.map(|t| t.path.shown()).unwrap_or_default(), to: server.map(|t| t.path.to_string()).unwrap_or_default(),
                    every: EVERY[1].into(), at: "23:30".into(), exists: "Overwrite".into(), ..Default::default()
                }
            });
            let places: Vec<String> = a.store.borrow().sessions.iter().filter(|s| matches!(s.protocol().as_str(), "SSH" | "SFTP" | "SCP" | "FTP")).map(Session::place).collect();
            if places.is_empty() { return a.tell(owner, 1, "There is no saved session yet.", "Save the session of the server first. A scheduled transfer signs in with it.") }
            let mut session = options::own("session", "Session:", &places[0], &places[1..]);
            if !old.session.is_empty() { options::choose(&mut session, &old.session) }
            let at = |all: &[&str], now: &str| all.iter().position(|e| *e == now).unwrap_or(0) as i32;
            let exists = ["Overwrite", "Overwrite if newer", "Rename", "Skip"];
            let (local, remote) = if old.up { (&old.from, &old.to) } else { (&old.to, &old.from) };
            let opts = vec![
                options::text("name", "Name:", &old.name), session,
                options::menu("way", "Direction:", &["Upload", "Download"]).at(!old.up as i32),
                options::text("local", "Local path:", local), options::text("remote", "Remote path:", remote),
                options::words("What is to be sent may be a file or a folder. The other path is the folder it goes into."),
                options::menu("exists", "If it exists:", &exists).at(at(&exists, &old.exists)),
                options::menu("every", "Repeat:", &EVERY).at(at(&EVERY, &old.every)),
                options::text("at", "Time:", &old.at),
                options::words("Once: 2026-12-31 23:30. Every day: 23:30. Every week: Mon 23:30. Zshell or Zftp has to be running then."),
                options::check("on", "Active", !old.off),
            ];
            a.form(owner, "Scheduled Transfer", opts, "OK", move |a, pages, _, _| {
                let get = |key: &str| options::value(pages, key).trim().to_string();
                let up = get("way") == "Upload";
                let (local, remote) = (get("local"), get("remote"));
                let new = Schedule {
                    name: get("name"), session: get("session"), up, every: get("every"), at: get("at"), exists: get("exists"),
                    from: if up { local.clone() } else { remote.clone() }, to: if up { remote } else { local },
                    off: options::find(pages, "on").and_then(|(o, i)| o.row_data(i)).is_some_and(|o| !o.on), last: clock::seconds(),
                };
                free(&new.name, before.as_deref(), a.store.borrow().extras.schedule.iter().map(|s| s.name.clone()))?;
                if new.from.is_empty() || new.to.is_empty() { return Err("Fill in both paths.".into()) }
                if !(if up { &new.to } else { &new.from }).starts_with('/') { return Err("The path on the server has to be a complete one, such as /srv/www.".into()) }
                match planned(&new.every, &new.at, clock::seconds()) {
                    None => return Err("The time does not fit. See the examples below it.".into()),
                    Some((_, None)) if !new.off => return Err("This time has passed.".into()),
                    _ => {}
                }
                save(a, new)?;
                Ok(true)
            });
        };
        let _ = self.keep(owner, Kept {
            title: "Scheduled Transfer".into(), columns: &["Name", "Next", "Repeat", "Session", "Direction", "From", "To"], widths: &[80.0, 110.0, 70.0, 80.0, 65.0, 130.0, 130.0],
            note: "Transfers that start by themselves while Zshell or Zftp is running. The session needs a saved password or a key.",
            list: Rc::new(|x| Some(&mut x.schedule)),
            cells: |s| vec![s.name.clone(), next(s), s.every.clone(), s.session.clone(), if s.up { "Upload".into() } else { "Download".into() }, s.from.clone(), s.to.clone()],
            edit: Rc::new(edit), more: &["Transfer Now"], act: |a, _, s| a.run_schedule(s), uid: |_| "",
        }, None);
    }

    /// Starts what is due.
    pub fn tick_schedule(self: &Rc<Self>) {
        let now = clock::seconds();
        if self.scheduled.replace(now / 5) == now / 5 { return }
        let due: Vec<Schedule> = self.store.borrow().extras.schedule.iter().filter(|s| is_due(s, now)).cloned().collect();
        if due.is_empty() { return }
        {
            // First of all, so that nothing starts twice whatever happens.
            let mut store = self.store.borrow_mut();
            store.extras.schedule.iter_mut().filter(|s| is_due(s, now)).for_each(|s| s.last = now);
            if let Err(e) = store.save_extras() { drop(store); self.say(Owner::Files, &e); }
        }
        due.iter().for_each(|s| self.run_schedule(s));
    }

    fn run_schedule(self: &Rc<Self>, s: &Schedule) {
        let Some(session) = self.store.borrow().by_place(&s.session).cloned() else {
            let text = format!("Scheduled transfer {}: the session {} is not there any more.", s.name, s.session);
            self.log_line(-1, &text);
            return self.say(Owner::Files, &text);
        };
        let open = self.desk.borrow().tabs().find(|t| t.state == 1 && t.session.as_ref().is_some_and(|x| x.id == session.id)).and_then(|t| Some((t.id, t.place.clone()?)));
        let s = s.clone();
        match open {
            Some((tab, place)) => self.send_schedule(tab, place, &s),
            None => {
                let tab = self.open_file_tab(session, None, None);
                if let Some(t) = self.desk.borrow_mut().tab_mut(tab) { t.then = Some(Box::new(move |a, place| a.send_schedule(tab, place, &s))) }
            }
        }
    }

    fn send_schedule(self: &Rc<Self>, tab: i32, server: Place, s: &Schedule) {
        self.log_line(tab, &format!("Scheduled transfer {} begins.", s.name));
        let here = |text: &str| Raw::from_path(&store::expand(text));
        let (from, to) = if s.up { (Place::Local, server) } else { (server, Place::Local) };
        let (source, folder) = if s.up { (here(&s.from), Raw::from(s.to.as_str())) } else { (Raw::from(s.from.as_str()), here(&s.to)) };
        let (a, b, path, into) = (from.clone(), to.clone(), source.clone(), folder.clone());
        let look = async move {
            let entry = a.stat(&path).await?.ok_or_else(|| format!("{path} does not exist."))?;
            match b.stat(&into).await? {
                Some(e) if e.kind.is_folder() => {}
                Some(_) => return Err(format!("{into} is not a folder.")),
                None => b.make_folder(&into).await.map_err(|e| format!("{into}: {e}"))?,
            }
            Ok(entry)
        };
        let (name, up, exists) = (s.name.clone(), s.up, Exists::from(if s.exists.is_empty() { "Overwrite" } else { &s.exists }));
        self.wait_for(look, move |a, found: Result<_, String>| match found {
            Ok(e) => {
                let path = Raw(source.0.strip_suffix(b"/").filter(|p| !p.is_empty()).unwrap_or(&source.0).to_vec());
                // The folder may be new.
                for t in a.desk.borrow_mut().sides.iter_mut().flat_map(|s| &mut s.tabs) { if t.path == folder.parent() { t.stale = true } }
                a.add_job(from, path.clone(), to, folder.join(&path.name()), &e, up, Some(exists));
                a.pump();
            }
            Err(e) => {
                let text = format!("Scheduled transfer {name}: {e}");
                a.log_line(tab, &text);
                a.say(Owner::Files, &text);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        // A Wednesday.
        let now = clock::moment(2026, 12, 30, 12, 0);
        let show = |e: &str, a: &str| planned(e, a, now).map(|(l, n)| (l.map(clock::short), n.map(clock::short)));
        let both = |l: &str, n: &str| Some((Some(l.to_string()).filter(|t| !t.is_empty()), Some(n.to_string()).filter(|t| !t.is_empty())));
        assert_eq!(show("Every day", "11:59"), both("2026-12-30 11:59", "2026-12-31 11:59"));
        assert_eq!(show("Every day", "12:01"), both("2026-12-29 12:01", "2026-12-30 12:01"));
        assert_eq!(show("Every week", "Mon 23:30"), both("2026-12-28 23:30", "2027-01-04 23:30"));
        assert_eq!(show("Every week", "wednesday 12:00"), both("2026-12-30 12:00", "2027-01-06 12:00"));
        assert_eq!(show("Every week", "Wed 12:30"), both("2026-12-23 12:30", "2026-12-30 12:30"));
        assert_eq!(show("Once", "2026-12-31 23:30"), both("", "2026-12-31 23:30"));
        assert_eq!(show("Once", "2026-12-01 08:05"), both("2026-12-01 08:05", ""));
        for (e, a) in [("Once", "2026-02-31 10:00"), ("Once", "23:30"), ("Every day", "24:00"), ("Every day", "7"), ("Every week", "23:30"), ("Every week", "Foo 10:00"), ("Every week", "ŞŞ 10:00")] {
            assert_eq!(show(e, a), None, "{e} {a}");
        }
        let s = Schedule { every: "Every day".into(), at: "11:58".into(), last: now - 86_400, ..Default::default() };
        assert!(is_due(&s, now));
        assert!(!is_due(&Schedule { last: now - 60, ..s.clone() }, now));
        assert!(!is_due(&Schedule { off: true, ..s.clone() }, now));
        // The computer was off.
        assert!(!is_due(&s, now + 3600));
    }
}

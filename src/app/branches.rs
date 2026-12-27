//! The folder tree of Zftp: the folders of the tab that has the keyboard, as branches.

use super::files::FileTab;
use super::*;
use crate::remote::{Entry, Raw};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub struct Tree {
    /// The folders inside each folder that was looked into.
    known: HashMap<Raw, Vec<Raw>>,
    open: HashSet<Raw>,
    /// What each row stands for.
    rows: Vec<Raw>,
}

fn root() -> Raw { "/".into() }

/// The folder `path` is in, right below `above`.
fn step(above: &Raw, path: &Raw) -> Option<Raw> {
    let rest = path.0.strip_prefix(&above.0[..])?;
    let rest = if above.0 == b"/" { rest } else { rest.strip_prefix(b"/")? };
    let name = rest.split(|b| *b == b'/').next().filter(|n| !n.is_empty())?;
    Some(Raw(name.to_vec()))
}

fn sort(names: &mut [Raw]) { names.sort_by(|a, b| files::natural(&a.to_string().to_lowercase(), &b.to_string().to_lowercase())) }

impl Tree {
    /// Remembers which folders are inside this one.
    pub fn learn(&mut self, path: &Raw, all: &[Entry], hidden: bool) {
        let mut names: Vec<Raw> = all.iter().filter(|e| e.kind.is_folder() && (hidden || !e.name.0.starts_with(b"."))).map(|e| e.name.clone()).collect();
        sort(&mut names);
        self.known.insert(path.clone(), names);
    }

    /// Opens everything that leads to this folder.
    pub fn reach(&mut self, path: &Raw) {
        self.open.insert(root());
        let mut at = path.clone();
        while at.0 != b"/" && !at.0.is_empty() {
            at = at.parent();
            self.open.insert(at.clone());
        }
    }

    /// An open folder nobody has looked into yet, the outermost one first.
    fn missing(&self) -> Option<Raw> { self.open.iter().filter(|p| !self.known.contains_key(p)).min_by_key(|p| p.0.len()).cloned() }

    /// All rows, and the one for `now`.
    pub fn show(&mut self, now: &Raw) -> (Vec<TreeRow>, i32) {
        let mut out = vec![];
        self.rows.clear();
        if !now.0.is_empty() { self.add(&mut out, root(), root(), 0, true, 0, now) }
        (out, self.rows.iter().position(|r| r == now).map_or(-1, |i| i as i32))
    }

    #[allow(clippy::too_many_arguments)]
    fn add(&mut self, out: &mut Vec<TreeRow>, path: Raw, name: Raw, depth: i32, last: bool, lines: i32, now: &Raw) {
        let known = self.known.get(&path);
        let mut inside = known.cloned().unwrap_or_default();
        // The way to the folder in front is always there, also through hidden folders.
        if let Some(next) = step(&path, now) && !inside.contains(&next) { inside.push(next); sort(&mut inside) }
        let open = self.open.contains(&path);
        out.push(TreeRow { id: out.len() as i32, folder: known.is_none() || !inside.is_empty(), open, depth, name: name.to_string().into(), kind: 0, state: 0, last, lines });
        self.rows.push(path.clone());
        if !open { return }
        // The numbers of the window are exact up to here.
        let below = if last || depth >= 23 { lines } else { lines | 1 << depth };
        let count = inside.len();
        for (i, n) in inside.into_iter().enumerate() { self.add(out, path.join(&n), n, depth + 1, i + 1 == count, below, now) }
    }
}

impl App {
    /// Looks into all open folders of the tree that are not known yet, one after the other.
    pub fn grow(self: &Rc<Self>, id: i32) {
        if !self.files.global::<Fui>().get_pane_tree() { return }
        let hidden = self.prefs(|p| p.on("files.show-hidden-files"));
        let Some((place, path)) = self.desk.borrow().tab(id).and_then(|t| Some((t.place.clone()?, t.tree.missing()?))) else { return };
        let asked = path.clone();
        self.wait_for(async move { place.list(&asked).await }, move |a, found| {
            if let Some(t) = a.desk.borrow_mut().tab_mut(id) { t.tree.learn(&path, &found.unwrap_or_default(), hidden) }
            a.redraw_sides();
            a.grow(id);
        });
    }

    /// The rows of the tree for the tab in front.
    pub fn draw_tree(&self, t: &mut FileTab, rows: &VecModel<TreeRow>) {
        let now = if t.state == 1 { t.path.clone() } else { Raw::default() };
        let (mut new, at) = t.tree.show(&now);
        if t.is_local() && let Some(top) = new.first_mut() { top.name = root().shown().into() }
        put(rows, new);
        self.fdata().set_folder_row(at);
    }

    pub fn tree_pane_act(self: &Rc<Self>, name: &str, row: i32) {
        let target = {
            let mut desk = self.desk.borrow_mut();
            let focus = desk.focus;
            let Some(t) = desk.front_mut(focus) else { return };
            let Some(path) = t.tree.rows.get(row.max(0) as usize).cloned() else { return };
            let open = t.tree.open.contains(&path);
            match name {
                "go" => Some((t.id, path)),
                // To the left: closes a folder, or goes to the one it is in.
                "left" if !open => Some((t.id, path.parent())),
                "right" if open => return,
                _ => { if open { t.tree.open.remove(&path); } else { t.tree.open.insert(path); } let id = t.id; drop(desk); self.redraw_sides(); return self.grow(id) }
            }
        };
        if let Some((id, path)) = target { self.look_into(id, Some(path), true) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::remote::Kind;

    fn folders(names: &[&str]) -> Vec<Entry> {
        names.iter().map(|n| Entry { name: (*n).into(), kind: Kind::Folder, size: 0, modified: 0, mode: None, owner: String::new() }).collect()
    }

    #[test]
    fn rows() {
        let mut t = Tree::default();
        let now: Raw = "/srv/.www/a".into();
        t.reach(&now);
        assert_eq!(t.missing(), Some(root()));
        t.learn(&root(), &folders(&["usr", "etc", "srv", ".git"]), false);
        assert_eq!(t.missing(), Some("/srv".into()));
        t.learn(&"/srv".into(), &folders(&["b10", "b2"]), false);
        let (rows, at) = t.show(&now);
        let seen: Vec<_> = rows.iter().map(|r| (r.name.to_string(), r.depth, r.open, r.last, r.lines)).collect();
        let row = |n: &str, d, o, l, b| (n.to_string(), d, o, l, b);
        assert_eq!(seen, [
            row("/", 0, true, true, 0), row("etc", 1, false, false, 0), row("srv", 1, true, false, 0), row(".www", 2, true, false, 2), row("a", 3, false, true, 6),
            row("b2", 2, false, false, 2), row("b10", 2, false, true, 2), row("usr", 1, false, true, 0),
        ]);
        assert_eq!(at, 4);
    }
}

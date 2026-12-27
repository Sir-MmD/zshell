//! How tab groups share the window: a tree of cuts, with a group at the end of every branch.

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Group(i32),
    /// `across`: `a` is at the left and `b` at the right, else above each other. `part` belongs to `a`.
    Split { across: bool, part: f32, a: Box<Node>, b: Box<Node> },
}

/// Parts of the whole, from 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

const ALL: Place = Place { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

/// A line between two parts. Lines are counted from the root on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line { pub across: bool, pub at: Place }

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Side { Right, Bottom, Top, Left }

impl Side {
    pub fn from(n: i32) -> Side {
        match n { 1 => Side::Bottom, 2 => Side::Top, 3 => Side::Left, _ => Side::Right }
    }
}

/// Where a dragged tab goes when it is let go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Goal { Beside(i32, Side), Into(i32) }

fn cut(across: bool, part: f32, p: Place) -> (Place, Place) {
    if across {
        (Place { w: p.w * part, ..p }, Place { x: p.x + p.w * part, w: p.w * (1.0 - part), ..p })
    } else {
        (Place { h: p.h * part, ..p }, Place { y: p.y + p.h * part, h: p.h * (1.0 - part), ..p })
    }
}

impl Node {
    fn walk(&self, at: Place, groups: &mut Vec<(i32, Place)>, lines: &mut Vec<Line>) {
        match self {
            Node::Group(id) => groups.push((*id, at)),
            Node::Split { across, part, a, b } => {
                let (first, second) = cut(*across, *part, at);
                let line = if *across { Place { x: second.x, w: 0.0, ..at } } else { Place { y: second.y, h: 0.0, ..at } };
                lines.push(Line { across: *across, at: line });
                a.walk(first, groups, lines);
                b.walk(second, groups, lines);
            }
        }
    }

    pub fn places(&self) -> (Vec<(i32, Place)>, Vec<Line>) {
        let (mut groups, mut lines) = (vec![], vec![]);
        self.walk(ALL, &mut groups, &mut lines);
        (groups, lines)
    }

    /// Where a tab of the group `from` would go at this point, and the room it would take. Over the tabs of another group,
    /// which are `strip` high, it joins them. Else it takes the half at the nearest edge. A tab that is `alone` cannot
    /// split its own group.
    pub fn goal(&self, x: f32, y: f32, strip: f32, from: i32, alone: bool) -> Option<(Goal, Place)> {
        let (id, p) = self.places().0.into_iter().find(|(_, p)| x >= p.x && x < p.x + p.w && y >= p.y && y < p.y + p.h)?;
        if y - p.y < strip { return (id != from).then_some((Goal::Into(id), p)) }
        if id == from && alone { return None }
        let (x, y) = ((x - p.x) / p.w, (y - p.y) / p.h);
        let edges = [(x, Side::Left), (1.0 - x, Side::Right), (y, Side::Top), (1.0 - y, Side::Bottom)];
        let side = edges.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?.1;
        let (first, second) = cut(matches!(side, Side::Left | Side::Right), 0.5, p);
        Some((Goal::Beside(id, side), if matches!(side, Side::Left | Side::Top) { first } else { second }))
    }

    /// Puts a new group beside an existing one.
    pub fn add(&mut self, beside: i32, new: i32, side: Side) {
        match self {
            Node::Group(id) if *id == beside => {
                let (old, new) = (Box::new(Node::Group(*id)), Box::new(Node::Group(new)));
                let across = matches!(side, Side::Left | Side::Right);
                let (a, b) = if matches!(side, Side::Left | Side::Top) { (new, old) } else { (old, new) };
                *self = Node::Split { across, part: 0.5, a, b };
            }
            Node::Group(_) => {}
            Node::Split { a, b, .. } => {
                a.add(beside, new, side);
                b.add(beside, new, side);
            }
        }
    }

    /// Takes a group away. Its neighbour gets the room. The last group always stays.
    pub fn remove(&mut self, group: i32) {
        if let Node::Split { a, b, .. } = self {
            if **a == Node::Group(group) {
                *self = (**b).clone();
            } else if **b == Node::Group(group) {
                *self = (**a).clone();
            } else {
                a.remove(group);
                b.remove(group);
            }
        }
    }

    /// Moves a line to this part of the whole width or height.
    pub fn drag(&mut self, line: usize, to: f32) {
        fn go(node: &mut Node, at: Place, left: &mut usize, to: f32) -> bool {
            let Node::Split { across, part, a, b } = node else { return false };
            if *left == 0 {
                let inside = if *across { (to - at.x) / at.w } else { (to - at.y) / at.h };
                *part = inside.clamp(0.08, 0.92);
                return true;
            }
            *left -= 1;
            let (first, second) = cut(*across, *part, at);
            go(a, first, left, to) || go(b, second, left, to)
        }
        let mut left = line;
        go(self, ALL, &mut left, to);
    }

    /// Equal parts in one line.
    pub fn line(ids: &[i32], across: bool) -> Node {
        Node::even(ids.iter().map(|id| Node::Group(*id)).collect(), across)
    }

    fn even(mut nodes: Vec<Node>, across: bool) -> Node {
        let n = nodes.len();
        let mut last = nodes.pop().unwrap_or(Node::Group(0));
        // Built from the end, so every part comes out equally large.
        for i in (1..n).rev() {
            let part = 1.0 / (n - i + 1) as f32;
            last = Node::Split { across, part, a: Box::new(nodes.pop().unwrap()), b: Box::new(last) };
        }
        last
    }

    /// Rows and columns, as square as possible.
    pub fn tiles(ids: &[i32]) -> Node {
        let columns = (ids.len() as f32).sqrt().ceil().max(1.0) as usize;
        let rows = ids.chunks(columns.max(1)).map(|row| Node::line(row, true)).collect();
        Node::even(rows, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragged_tabs_go_to_the_nearest_edge() {
        let mut n = Node::Group(1);
        let side = |n: &Node, x: f32, y: f32| match n.goal(x, y, 0.03, 1, false) { Some((Goal::Beside(1, side), _)) => side, other => panic!("{other:?}") };
        for (x, y, want) in [(0.19, 0.15, Side::Top), (0.19, 0.3, Side::Left), (0.31, 0.25, Side::Top), (0.5, 0.53, Side::Bottom), (0.44, 0.48, Side::Left), (0.97, 0.53, Side::Right)] {
            assert_eq!(side(&n, x, y), want, "at {x}, {y}");
        }
        assert_eq!(n.goal(0.3, 0.01, 0.03, 1, false), None, "its own tabs only change their order");
        assert_eq!(n.goal(0.3, 0.5, 0.03, 1, true), None, "a tab alone stays");
        assert_eq!(n.goal(1.2, 0.5, 0.03, 1, false), None);
        n.add(1, 2, Side::Bottom);
        let below = Place { x: 0.0, y: 0.5, w: 1.0, h: 0.5 };
        assert_eq!(n.goal(0.3, 0.51, 0.03, 1, true), Some((Goal::Into(2), below)));
        assert_eq!(n.goal(0.9, 0.7, 0.03, 1, true), Some((Goal::Beside(2, Side::Right), Place { x: 0.5, w: 0.5, ..below })));
    }

    #[test]
    fn groups_fill_the_window() {
        let mut n = Node::Group(1);
        n.add(1, 2, Side::Right);
        n.add(2, 3, Side::Top);
        let (groups, lines) = n.places();
        assert_eq!(groups.iter().map(|g| g.0).collect::<Vec<_>>(), [1, 3, 2]);
        assert_eq!(groups[1].1, Place { x: 0.5, y: 0.0, w: 0.5, h: 0.5 });
        assert_eq!((lines.len(), lines[0].across, lines[1].across), (2, true, false));
        n.drag(1, 0.8);
        assert!((n.places().0[1].1.h - 0.8).abs() < 1e-6);
        n.remove(1);
        assert!((n.places().0[0].1.w - 1.0).abs() < 1e-6);
        n.remove(2);
        n.remove(3);
        assert_eq!(n, Node::Group(3), "the last one stays");
        for count in 1..8 {
            let ids: Vec<i32> = (1..=count).collect();
            for node in [Node::tiles(&ids), Node::line(&ids, true)] {
                let (groups, _) = node.places();
                assert_eq!(groups.len(), ids.len());
                assert!((groups.iter().map(|g| g.1.w * g.1.h).sum::<f32>() - 1.0).abs() < 1e-5);
            }
        }
    }
}

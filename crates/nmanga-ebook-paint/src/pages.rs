//! Cuts a document that is laid out as one long column into pages, and the text of a box into its columns.
//!
//! A page ends between two lines or boxes and never in one, so a page is only a part of the column and
//! nothing has to be laid out again.

use std::collections::HashMap;
use std::rc::Rc;

use crate::PaintError;
use crate::layout::{Fragment, Look, Piece, Rect, Slice};
use crate::style::{BorderStyle, BoxDecorationBreak, Break, Display, Position, Style};

/// Less than what can be seen, for sums that are not quite the same.
const TINY: f64 = 0.01;

/// How bad it is to end a page somewhere, the best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum How {
    Free,
    /// Only a few lines of a text would be on their own.
    Few,
    /// The book does not want it.
    Avoid,
    /// It goes through something that has text next to it.
    Through,
    /// The book wants it, so nothing after it is on this page.
    Forced,
}

/// A place where a page can end.
#[derive(Debug, Clone, Copy)]
struct Cut {
    /// Where the last thing on the page ends, and where the first one on the next page starts. Margins
    /// between the two are left out.
    end: f64,
    start: f64,
    how: How,
    room: Room,
    /// Whether the page can also end anywhere between the two, as there is nothing in a box there.
    open: bool,
}

/// What the borders and paddings that a box has again on each page need, where one page ends and where the
/// next one starts.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct Room {
    end: f64,
    start: f64,
}

impl Room {
    /// Of a box in one that is `around` wide.
    fn of(style: &Style, around: f64) -> Self {
        if style.box_decoration_break != BoxDecorationBreak::Clone {
            return Self::default();
        }
        let (border, padding) = (style.border(), style.padding(around));
        Self {
            end: border[2] + padding[2],
            start: border[0] + padding[0],
        }
    }

    /// What is left for the boxes in one that takes this much.
    fn without(self, own: Self) -> Self {
        Self {
            end: (self.end - own.end).max(0.0),
            start: (self.start - own.start).max(0.0),
        }
    }
}

/// How wide the inside of a box is.
fn inside(fragment: &Fragment, around: f64) -> f64 {
    let (border, padding) = (fragment.style.border(), fragment.style.padding(around));
    fragment.rect.width - border[1] - border[3] - padding[1] - padding[3]
}

/// A part of the column that is one page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    pub from: f64,
    pub to: f64,
    /// Where the next page starts. What is between the two still belongs to this one.
    next: f64,
    /// What is above `from` and below `to` on the page.
    room: Room,
    how: How,
    is_column: bool,
}

impl Part {
    /// How far down something of the whole column is on the page.
    pub fn down(&self, y: f64) -> f64 {
        y - self.from + self.room.start
    }

    pub fn has(&self, y: f64) -> bool {
        y < self.next - TINY
    }
}

/// How high the first row of columns can be where a box starts, and those on the pages after that. The key
/// is the box and how many other parts of it with columns are before that.
pub type Rooms = HashMap<(usize, usize), (f64, f64)>;

/// The rows of columns in a box, up to something in it that is as wide as all of them.
struct Rows {
    key: (usize, usize),
    top: f64,
    /// Of the first one.
    height: f64,
    count: usize,
    /// Whether they are as high as they can be, and not as low.
    fills: bool,
    /// Whether the book wants all of it on one page.
    is_whole: bool,
    room: Room,
}

#[derive(Default)]
struct Cuts {
    is_column: bool,
    /// The places of what cannot be cut, for columns.
    things: Vec<(f64, f64)>,
    rows: Vec<Rows>,
    height: f64,
    all: Vec<Cut>,
    /// Where the last thing ends that cannot be cut, and how many there were.
    last: Option<f64>,
    count: usize,
    /// Where the last thing ends that can be seen.
    end: f64,
    /// Where the first box starts that has nothing in it yet.
    opening: Option<f64>,
    /// The margin above that, which a page keeps if the book wants one to start there.
    margin: f64,
    /// What the edges of boxes since the last thing say.
    edge: Option<Break>,
    /// How many things there were before each box around that does not want to be cut.
    whole: Vec<usize>,
    /// The same for each box around that has its borders on each page, with the room for them.
    clones: Vec<(usize, Room)>,
    /// Where each float starts and ends. They are next to other things, so they are not in the order.
    floats: Vec<(f64, f64)>,
}

impl Cuts {
    fn edge(&mut self, found: Break) {
        let found = found.of(self.is_column);
        self.edge = match (self.edge, found) {
            (Some(Break::Always), _) | (_, Break::Always) => Some(Break::Always),
            (Some(Break::Avoid), _) | (_, Break::Avoid) => Some(Break::Avoid),
            _ => self.edge,
        };
    }

    /// What the boxes around need where the page ends now.
    fn room(&self) -> Room {
        // Only those that have something on the page before are cut here.
        let cut = self.clones.iter().filter(|one| self.count > one.0);
        cut.fold(Room::default(), |all, (_, one)| Room {
            end: all.end + one.end,
            start: all.start + one.start,
        })
    }

    fn is_whole(&self) -> bool {
        self.whole.first().is_some_and(|&count| self.count > count)
    }

    /// The inside of a box from `top` to `bottom` without anything there.
    fn open(&mut self, top: f64, bottom: f64) {
        self.all.push(Cut {
            end: top,
            start: bottom,
            how: if self.is_whole() {
                How::Avoid
            } else {
                How::Free
            },
            room: self.room(),
            open: true,
        });
        self.end = self.end.max(bottom);
        self.last = Some(bottom);
    }

    /// Something from `top` to `bottom` that stays on one page.
    fn place(&mut self, top: f64, bottom: f64, few: bool) -> Result<(), PaintError> {
        let start = self.opening.take().unwrap_or(top).min(top);
        let room = self.room();
        if self.is_column {
            self.things.push((top, bottom));
        }
        if room != Room::default() && room.start + bottom - top + room.end > self.height - 1.0 {
            let what = "the borders on each page of `box-decoration-break` leave no room on a page";
            return Err(PaintError::Size(what.into()));
        }
        if let Some(end) = self.last {
            let how = match self.edge {
                Some(Break::Always) => How::Forced,
                Some(Break::Avoid) => How::Avoid,
                _ if self.is_whole() => How::Avoid,
                _ if few => How::Few,
                _ => How::Free,
            };
            let margin = if how == How::Forced { self.margin } else { 0.0 };
            let start = start - margin.max(0.0);
            self.all.push(Cut {
                end,
                start,
                how,
                room,
                open: false,
            });
        }
        self.margin = 0.0;
        self.edge = None;
        self.count += 1;
        self.end = self.end.max(bottom);
        self.last = Some(self.last.map_or(bottom, |last| last.max(bottom)));
        Ok(())
    }

    /// Looks for all places in a box. `y` is where the one around it starts, and `around` how wide that is.
    fn look(&mut self, fragment: &Fragment, y: f64, around: f64) -> Result<(), PaintError> {
        let style = &fragment.style;
        if style.is_out() {
            return Ok(());
        }
        let top = y + fragment.rect.y;
        let bottom = top + fragment.rect.height;
        if fragment.is_float() {
            self.floats.push((top, bottom));
            if self.is_column {
                self.things.push((top, bottom));
            }
            self.end = self.end.max(bottom);
            return Ok(());
        }
        self.edge(style.break_before);
        self.opening = Some(self.opening.map_or(top, |opening| opening.min(top)));
        let margin = style.margin_top.map_or(0.0, |margin| margin.of(around));
        self.margin = self.margin.max(margin);
        if !can_be_cut(fragment) {
            if style.display == Display::Row && fragment.rect.height > self.height + TINY {
                let what = "a row of a table, `flex` or `grid` is higher than a page";
                return Err(PaintError::Size(what.into()));
            }
            match empty(fragment, around).filter(|_| self.is_column) {
                Some((from, to)) if style.break_inside.of(true) != Break::Avoid => {
                    self.place(top, top + from, false)?;
                    self.open(top + from, top + to);
                    self.last = Some(bottom);
                    self.end = self.end.max(bottom);
                }
                _ if fragment.rect.height > 0.0 => self.place(top, bottom, false)?,
                _ => {}
            }
            self.edge(style.break_after);
            return Ok(());
        }

        // What is turned only looks right as one, so it is only cut if it is higher than a page.
        let is_whole =
            style.break_inside.of(self.is_column) == Break::Avoid || style.has_transform();
        if is_whole {
            self.whole.push(self.count);
        }
        self.clones.push((self.count, Room::of(style, around)));
        let below = style.border()[2] + style.padding(around)[2];
        let around = inside(fragment, around);
        self.rows(fragment, top);
        let mut pieces = fragment.pieces.iter().peekable();
        while let Some(piece) = pieces.next() {
            match piece {
                Piece::Block(child) => self.look(child, top, around)?,
                &Piece::Line(above, below, _) => {
                    let mut lines = vec![(above, below)];
                    while let Some(piece) = pieces.next_if(|one| !matches!(one, Piece::Block(_))) {
                        if let &Piece::Line(above, below, _) = piece {
                            lines.push((above, below));
                        }
                    }
                    for (at, &(above, below)) in lines.iter().enumerate() {
                        if below - above > self.height + TINY {
                            return Err(PaintError::Size("a line is higher than a page".into()));
                        }
                        let few =
                            |lines: usize, least: i32| lines > 0 && (lines as i64) < least.into();
                        // Chromium cuts a text that is too short for both of these in columns.
                        let is_short = self.is_column && at as i64 == i64::from(style.orphans);
                        let few = few(at, style.orphans)
                            || few(lines.len() - at, style.widows) && !is_short;
                        self.place(top + above, top + below, at > 0 && few)?;
                    }
                }
                _ => {}
            }
        }
        // It can say that it is higher than what is in it.
        let is_high = style.height.is_some() || style.min_height.is_some();
        if self.is_column
            && is_high
            && let Some(last) = self.last.filter(|last| bottom - below > last + TINY)
        {
            self.open(last.max(top), bottom - below);
        }
        if is_whole {
            self.whole.pop();
        }
        self.clones.pop();
        if let Some(last) = &mut self.last
            && fragment.rect.height > 0.0
        {
            *last = last.max(bottom);
        }
        if style.border()[2] > 0.0 || style.has_background() {
            self.end = self.end.max(bottom);
        }
        self.edge(style.break_after);
        Ok(())
    }
}

/// The rows of columns in a box, from its first one.
impl Cuts {
    fn rows(&mut self, fragment: &Fragment, top: f64) {
        let Some(node) = fragment.node.filter(|_| fragment.style.has_columns()) else {
            return;
        };
        let mut is_new = true;
        let from = self.rows.len();
        for piece in &fragment.pieces {
            let row = match piece {
                Piece::Block(child) if is_row(child) => child,
                Piece::Block(child) if !child.style.is_out() => {
                    is_new = true;
                    continue;
                }
                _ => continue,
            };
            if !std::mem::take(&mut is_new)
                && let Some(rows) = self.rows.last_mut()
            {
                rows.count += 1;
                continue;
            }
            let room = self
                .clones
                .iter()
                .fold(Room::default(), |all, (_, one)| Room {
                    end: all.end + one.end,
                    start: all.start + one.start,
                });
            self.rows.push(Rows {
                key: (node, self.rows.len() - from),
                top: top + row.rect.y,
                height: row.rect.height,
                count: 1,
                fills: fragment.style.column_fills,
                is_whole: !self.whole.is_empty(),
                room,
            });
        }
    }
}

/// Whether this is a row of columns, which is not from the document.
fn is_row(fragment: &Fragment) -> bool {
    fragment.node.is_none() && fragment.style.display == Display::Row
}

/// Where the inside of a box starts and ends that has nothing in it but a height.
fn empty(fragment: &Fragment, around: f64) -> Option<(f64, f64)> {
    let (border, padding) = (fragment.style.border(), fragment.style.padding(around));
    let (top, bottom) = (border[0] + padding[0], border[2] + padding[2]);
    let end = fragment.rect.height - bottom;
    let is_empty = fragment.pieces.is_empty() && !fragment.style.has_transform();
    (is_empty && end > top + TINY).then_some((top, end))
}

/// Whether a box is not an image, a drawing or something else that only makes sense as one.
fn can_be_cut(fragment: &Fragment) -> bool {
    let is_part = |piece: &Piece| matches!(piece, Piece::Block(_) | Piece::Line(..));
    // The cells of a row are next to each other, and rows that share a cell are a row with more than one.
    let is_row = fragment.style.display == Display::Row && fragment.pieces.len() > 1;
    !is_row && fragment.pieces.iter().any(is_part)
}

/// Where the column in `page` can be cut for pages of this height, or for columns.
fn cuts(page: &Fragment, height: f64, is_column: bool) -> Result<Cuts, PaintError> {
    let mut cuts = Cuts {
        height,
        is_column,
        ..Cuts::default()
    };
    for piece in &page.pieces {
        if let Piece::Block(root) = piece {
            cuts.look(root, 0.0, page.rect.width)?;
        }
    }
    for cut in &mut cuts.all {
        let is_in = |&(top, bottom): &(f64, f64)| top < cut.start - TINY && bottom > cut.end + TINY;
        if cuts.floats.iter().any(is_in) {
            cut.how = cut.how.max(How::Through);
        }
    }
    Ok(cuts)
}

/// The pages of the column in `page`, which has pages of this height.
pub fn parts(page: &Fragment, height: f64) -> Result<Vec<Part>, PaintError> {
    let cuts = cuts(page, height, false)?;
    let parts = split(&cuts, height);
    match cuts.cuts_float(&parts, |_| height) {
        true => Err(PaintError::Size("a `float` does not fit on a page".into())),
        false => Ok(parts),
    }
}

fn split(cuts: &Cuts, height: f64) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut walk = Walk::default();
    while !walk.is_done {
        parts.push(cuts.step(&mut walk, height).0);
    }
    parts
}

/// How much room the columns in boxes have on the pages where they start, by where they are now. It is the
/// same as `old` for those that are fine.
pub fn rooms(page: &Fragment, height: f64, old: &Rooms) -> Result<Rooms, PaintError> {
    let cuts = cuts(page, height, false)?;
    if cuts.rows.is_empty() {
        return Ok(old.clone());
    }
    let parts = split(&cuts, height);
    let mut rooms = Rooms::new();
    for rows in &cuts.rows {
        let rest = height - rows.room.start - rows.room.end;
        let room = |part: &Part| height - part.down(rows.top) - rows.room.end;
        let at = parts.iter().rposition(|part| part.from <= rows.top + TINY);
        let mut at = at.unwrap_or(0);
        let mut first = room(&parts[at]);
        // They are on the next page if they did not fit as they were, but maybe some of them do.
        while !rows.is_whole
            && at > 0
            && parts[at - 1].how != How::Forced
            && room(&parts[at - 1]) > TINY
        {
            at -= 1;
            first = room(&parts[at]);
        }
        let fits = rows.count == 1 && rows.height <= first + TINY && !rows.fills;
        match old.get(&rows.key) {
            Some(&old) if fits => rooms.insert(rows.key, old),
            None if fits => None,
            _ => rooms.insert(rows.key, (first, rest)),
        };
    }
    Ok(rooms)
}

/// How far a column is cut.
#[derive(Debug, Clone, Default)]
pub struct Walk {
    at: usize,
    from: f64,
    /// What the cut before needs at the start of this page.
    above: f64,
    pub is_done: bool,
}

impl Cuts {
    /// The next page, and how much higher it would have to be for more to be on it.
    fn step(&self, walk: &mut Walk, height: f64) -> (Part, f64) {
        let from = walk.from;
        let full = from + height - walk.above;
        let limit = full + TINY;
        let rest = &self.all[walk.at..];
        let fits = |cut: &&Cut| cut.end + cut.room.end <= limit;
        let fitting = rest.iter().take_while(fits).count();
        let mut found = rest[..fitting]
            .iter()
            .position(|cut| cut.how == How::Forced);
        if found.is_none() && self.end > limit {
            let best = rest[..fitting].iter().map(|cut| cut.how).min();
            found = rest[..fitting]
                .iter()
                .rposition(|cut| Some(cut.how) == best && cut.start > from);
            if found.is_none() && self.is_column {
                // What does not fit goes out of its column at the bottom.
                found = rest.iter().position(|cut| cut.start > from);
            }
        }
        let is_forced = found.is_some_and(|at| rest[at].how == How::Forced);
        let mut lack = match rest.get(fitting) {
            _ if is_forced => f64::INFINITY,
            Some(cut) => cut.end + cut.room.end - full,
            None if self.end > limit => self.end - full,
            None => f64::INFINITY,
        };
        let (to, next, room, how) = match found {
            Some(at) => {
                let cut = rest[at];
                let is_open = cut.open && cut.start + cut.room.end > limit;
                walk.at += at + usize::from(!is_open);
                if is_open {
                    lack = lack.min(1.0);
                    let to = (full - cut.room.end).max(cut.end).max(from);
                    (to, to, cut.room, cut.how)
                } else if cut.open {
                    (cut.start, cut.start, cut.room, cut.how)
                } else {
                    (cut.end, cut.start, cut.room, cut.how)
                }
            }
            None if self.end <= limit || self.is_column => {
                let to = self.end.max(full);
                (to, f64::INFINITY, Room::default(), How::Free)
            }
            // A box that is higher than a page and has nothing in it.
            None => (full, full, Room::default(), How::Free),
        };
        let part = Part {
            from,
            to,
            next,
            room: Room {
                end: room.end,
                start: walk.above,
            },
            how,
            is_column: self.is_column,
        };
        walk.is_done = next == f64::INFINITY;
        (walk.from, walk.above) = (next, room.start);
        (part, lack)
    }

    /// Whether a float does not fit in the part where it starts, as it is only there.
    fn cuts_float(&self, parts: &[Part], height: impl Fn(usize) -> f64) -> bool {
        self.floats.iter().any(|&(top, bottom)| {
            let at = parts.iter().rposition(|part| part.from <= top + TINY);
            at.is_some_and(|at| parts[at].down(bottom) > height(at) + TINY)
        })
    }
}

/// How often the height of columns is changed to find the best one.
const TRIES: usize = 1000;

/// The text of a box, before it goes into columns.
pub struct Strip {
    column: Fragment,
    cuts: Cuts,
}

impl Strip {
    pub fn new(column: Fragment) -> Result<Self, PaintError> {
        let cuts = cuts(&column, f64::INFINITY, true)?;
        Ok(Self { column, cuts })
    }

    /// The next column, if it has this height.
    pub fn step(&self, walk: &mut Walk, height: f64) -> Part {
        self.cuts.step(walk, height).0
    }

    /// How high a column has to be for what is in it.
    pub fn height(&self, part: &Part) -> f64 {
        let end = if part.next == f64::INFINITY {
            self.cuts.end
        } else {
            part.to
        };
        part.down(end) + part.room.end
    }

    pub fn cuts_float(&self, parts: &[Part], height: impl Fn(usize) -> f64) -> bool {
        self.cuts.cuts_float(parts, height)
    }

    /// What is in a column.
    pub fn pieces(&self, part: Part) -> Vec<Piece> {
        let mut pieces = Vec::new();
        for piece in &self.column.pieces {
            if let Piece::Block(root) = piece
                && let Some(mut found) = cut(root, 0.0, part, self.column.rect.width)
            {
                found.rect.y = part.down(found.rect.y);
                pieces.push(Piece::Block(found));
            }
        }
        pieces
    }

    /// The lowest height with which what is left fits in this many columns, but not more than `most`.
    pub fn balanced(&self, walk: &Walk, count: usize, most: f64) -> f64 {
        let things = self.cuts.things.iter();
        let things = things.filter(|one| one.0 >= walk.from - TINY);
        let highest = things.map(|one| one.1 - one.0).fold(0.0, f64::max);
        let mut height = self.share(walk, count).max(highest).min(most);
        // The first one that fits, but only as something is cut that should not be.
        let mut worse = None;
        // shortcut: this is not the lowest height any more after so many tries. Start closer to it if a book
        // needs more of them.
        for _ in 0..TRIES {
            let mut walk = walk.clone();
            let (mut least, mut is_bad) = (f64::INFINITY, false);
            for _ in 0..count {
                let (part, lack) = self.cuts.step(&mut walk, height);
                least = least.min(lack);
                is_bad |= matches!(part.how, How::Avoid | How::Through);
                if walk.is_done {
                    break;
                }
            }
            if walk.is_done && !is_bad {
                return height;
            }
            if walk.is_done {
                worse.get_or_insert(height);
            }
            if height >= most || least == f64::INFINITY {
                break;
            }
            height = (height + least).min(most);
        }
        worse.unwrap_or(height)
    }

    /// How high each column would be if a text could be cut anywhere.
    fn share(&self, walk: &Walk, count: usize) -> f64 {
        let mut runs = Vec::new();
        let mut from = walk.from - walk.above;
        for cut in &self.cuts.all[walk.at..] {
            if cut.how == How::Forced {
                runs.push((cut.end + cut.room.end - from, 1.0));
                from = cut.start - cut.room.start;
            }
        }
        // The margin of the last box is a part of it, but does not have to fit.
        let end = self.cuts.end.max(self.column.rect.height);
        runs.push((end - from, 1.0));
        let share = |run: &(f64, f64)| run.0 / run.1;
        let highest = |one: &usize, other: &usize, runs: &[(f64, f64)]| {
            share(&runs[*one]).total_cmp(&share(&runs[*other]))
        };
        for _ in runs.len()..count.min(TRIES) {
            let at = (0..runs.len()).max_by(|one, other| highest(one, other, &runs));
            runs[at.unwrap_or(0)].1 += 1.0;
        }
        runs.iter().map(share).fold(0.0, f64::max)
    }
}

/// What is on one page, with its place on the page. `corner` is where the column starts there.
pub fn page(column: &Fragment, part: Part, view: (f64, f64), corner: (f64, f64)) -> Fragment {
    let mut pieces = Vec::new();
    for piece in &column.pieces {
        let Piece::Block(root) = piece else {
            continue;
        };
        let style = &root.style;
        // shortcut: one that does not say how far down it is has no place that is the same on each page,
        // so it is only where it would have been. Repeat it if a book needs that.
        if style.position == Position::Fixed && (style.top.is_some() || style.bottom.is_some()) {
            let mut found = root.clone();
            found.rect.x += corner.0;
            found.rect.y += corner.1;
            pieces.push(Piece::Block(found));
        } else if let Some(mut found) = cut(root, 0.0, part, column.rect.width) {
            found.rect.x += corner.0;
            found.rect.y += corner.1 - part.from + part.room.start;
            pieces.push(Piece::Block(found));
        }
    }
    let mut page = Fragment {
        node: None,
        style: Rc::clone(&column.style),
        rect: Rect {
            x: 0.0,
            y: 0.0,
            width: view.0,
            height: view.1,
        },
        look: Look::default(),
        pieces,
    };
    mirror(&mut page);
    page
}

/// Puts the last line of `vertical-lr` where the first one is, and so on. Until then it is laid out as
/// `vertical-rl`. Lines are only moved, as what is over a text is on its right in both.
pub fn mirror(fragment: &mut Fragment) {
    if !fragment.style.is_mirrored() {
        return;
    }
    let whole = fragment.rect.height;
    let other = |rect: Rect| whole - 2.0 * rect.y - rect.height;
    let mut line = None;
    let pieces = std::mem::take(&mut fragment.pieces).into_iter();
    let turned = pieces.map(|mut piece| {
        let by = match &mut piece {
            Piece::Block(child) => {
                line = None;
                mirror(child);
                other(child.rect)
            }
            Piece::Line(.., middle) => *line.insert(whole - 2.0 * *middle),
            // An image, or the marker of a list.
            Piece::Atom(Fragment { rect, .. })
            | Piece::Turned(rect, _)
            | Piece::Edge(_, rect, _) => line.unwrap_or(other(*rect)),
            _ => line.unwrap_or(0.0),
        };
        moved(piece, by)
    });
    fragment.pieces = turned.collect();
    if let Some(slice) = &mut fragment.look.slice {
        slice.above = slice.height - slice.above - whole;
        slice.border = (slice.border.1, slice.border.0);
    }
    if let Some(legend) = &mut fragment.look.legend {
        legend.less = (legend.less.1, legend.less.0);
        legend.gap.y = whole - legend.gap.y - legend.gap.height;
    }
    fragment.style = Rc::new(fragment.style.mirrored());
}

/// The part of a box that is on a page. The room of `part` is what this box and those in it have for borders.
fn cut(fragment: &Fragment, y: f64, part: Part, around: f64) -> Option<Fragment> {
    let top = y + fragment.rect.y;
    let bottom = top + fragment.rect.height;
    let is_first = part.from <= 0.0;
    let starts = |top: f64| (is_first || top >= part.from - TINY) && top < part.next - TINY;
    let is_apart = fragment.style.is_out() || fragment.is_float();
    let is_open = part.is_column && empty(fragment, around).is_some();
    if is_apart || !can_be_cut(fragment) && !is_open {
        return starts(top).then(|| fragment.clone());
    }

    let (above, below) = (top < part.from - TINY, bottom > part.to + TINY);
    let room = part.room;
    let start = if above { part.from - room.start } else { top };
    let end = if below { part.to + room.end } else { bottom };
    let inner = Part {
        room: room.without(Room::of(&fragment.style, around)),
        ..part
    };
    let around = inside(fragment, around);
    let by = top - start;
    // How far a border between two rows that is at the end of a page goes past that.
    let reach = |at: f64| {
        let halves = fragment.pieces.iter().filter_map(|piece| match piece {
            Piece::Edge(_, rect, sides) if sides[0] > 0.0 => {
                let half = rect.height / 2.0;
                ((top + rect.y + half - at).abs() <= TINY).then_some(half)
            }
            _ => None,
        });
        halves.fold(0.0, f64::max)
    };
    let mut pieces = Vec::new();
    let mut line = None;
    for piece in &fragment.pieces {
        match piece {
            Piece::Block(child) => {
                line = None;
                if let Some(mut child) = cut(child, top, inner, around) {
                    child.rect.y += by;
                    pieces.push(Piece::Block(child));
                }
            }
            Piece::Line(above, ..) => {
                line = Some(starts(top + above));
                if line == Some(true) {
                    pieces.push(moved(piece.clone(), by));
                }
            }
            Piece::Edge(style, rect, sides) => {
                let (from, to) = (top + rect.y, top + rect.y + rect.height);
                let is_across = sides[0] > 0.0;
                let middle = (from + to) / 2.0;
                let is_after = is_first || middle >= part.from - TINY;
                if is_across && is_after && middle <= part.to + TINY {
                    pieces.push(moved(piece.clone(), by));
                } else if !is_across && from < part.to && to > part.from {
                    // Up to the outside of the line across that is there.
                    let from = if above {
                        from.max(start - reach(start))
                    } else {
                        from
                    };
                    let to = if below { to.min(end + reach(end)) } else { to };
                    let rect = Rect {
                        y: from - start,
                        height: to - from,
                        ..*rect
                    };
                    pieces.push(Piece::Edge(Rc::clone(style), rect, *sides));
                }
            }
            // What is before all lines is the marker of a list, on the page where that starts.
            _ => {
                if line.unwrap_or_else(|| starts(top)) {
                    pieces.push(moved(piece.clone(), by));
                }
            }
        }
    }
    if pieces.is_empty() && (end <= start || top >= part.next - TINY) {
        return None;
    }
    let mut style = Rc::clone(&fragment.style);
    let mut look = fragment.look.clone();
    look.legend = look.legend.filter(|_| !above);
    if (above || below) && style.box_decoration_break != BoxDecorationBreak::Clone {
        let style: &mut Style = Rc::make_mut(&mut style);
        let [top, _, bottom, _] = style.border();
        look.slice = Some(Box::new(Slice {
            above: by.abs(),
            height: fragment.rect.height,
            border: (top, bottom),
        }));
        if above {
            style.border_top_style = BorderStyle::None;
            style.top_left = [crate::style::px(0.0); 2];
            style.top_right = [crate::style::px(0.0); 2];
        }
        if below {
            style.border_bottom_style = BorderStyle::None;
            style.bottom_left = [crate::style::px(0.0); 2];
            style.bottom_right = [crate::style::px(0.0); 2];
        }
    }
    Some(Fragment {
        node: fragment.node,
        style,
        rect: Rect {
            y: start - y,
            height: (end - start).max(0.0),
            ..fragment.rect
        },
        look,
        pieces,
    })
}

/// A piece that is not a block, further down.
pub fn moved(mut piece: Piece, by: f64) -> Piece {
    let down = |rect: Rect| Rect {
        y: rect.y + by,
        ..rect
    };
    match &mut piece {
        Piece::Block(fragment) | Piece::Atom(fragment) => fragment.rect = down(fragment.rect),
        Piece::Inline(_, rect, _, _)
        | Piece::Edge(_, rect, _)
        | Piece::Dot(_, _, rect)
        | Piece::Triangle(_, rect, _) => {
            *rect = down(*rect);
        }
        Piece::Turned(rect, _) => *rect = down(*rect),
        Piece::Svg(_, rect, clip) => (*rect, *clip) = (down(*rect), down(*clip)),
        Piece::Picture(picture) => {
            picture.rect = down(picture.rect);
            picture.clip = picture.clip.map(down);
        }
        Piece::Text(text) => {
            text.baseline += by;
            for (_, _, y) in &mut text.glyphs {
                *y += by;
            }
        }
        Piece::Line(above, below, middle) => {
            *above += by;
            *below += by;
            *middle += by;
        }
    }
    piece
}

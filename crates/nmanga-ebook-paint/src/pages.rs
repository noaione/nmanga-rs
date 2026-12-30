//! Cuts a document that is laid out as one long column into pages.
//!
//! A page ends between two lines or boxes and never in one, so a page is only a part of the column and
//! nothing has to be laid out again.

use std::rc::Rc;

use crate::PaintError;
use crate::layout::{Fragment, Piece, Rect};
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
}

/// A part of the column that is one page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Part {
    pub from: f64,
    pub to: f64,
    /// Where the next page starts. What is between the two still belongs to this one.
    next: f64,
}

#[derive(Default)]
struct Cuts {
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
    /// Where each float starts and ends. They are next to other things, so they are not in the order.
    floats: Vec<(f64, f64)>,
}

impl Cuts {
    fn edge(&mut self, found: Break) {
        self.edge = match (self.edge, found) {
            (Some(Break::Always), _) | (_, Break::Always) => Some(Break::Always),
            (Some(Break::Avoid), _) | (_, Break::Avoid) => Some(Break::Avoid),
            _ => self.edge,
        };
    }

    /// Something from `top` to `bottom` that stays on one page.
    fn place(&mut self, top: f64, bottom: f64, few: bool) {
        let start = self.opening.take().unwrap_or(top).min(top);
        if let Some(end) = self.last {
            let inside = self.whole.first().is_some_and(|&count| self.count > count);
            let how = match self.edge {
                Some(Break::Always) => How::Forced,
                Some(Break::Avoid) => How::Avoid,
                _ if inside => How::Avoid,
                _ if few => How::Few,
                _ => How::Free,
            };
            let margin = if how == How::Forced { self.margin } else { 0.0 };
            let start = start - margin.max(0.0);
            self.all.push(Cut { end, start, how });
        }
        self.margin = 0.0;
        self.edge = None;
        self.count += 1;
        self.end = self.end.max(bottom);
        self.last = Some(self.last.map_or(bottom, |last| last.max(bottom)));
    }

    /// Looks for all places in a box. `y` is where the one around it starts.
    fn look(&mut self, fragment: &Fragment, y: f64) -> Result<(), PaintError> {
        let style = &fragment.style;
        if style.is_out() {
            return Ok(());
        }
        let top = y + fragment.rect.y;
        let bottom = top + fragment.rect.height;
        if fragment.is_float() {
            self.floats.push((top, bottom));
            self.end = self.end.max(bottom);
            return Ok(());
        }
        self.edge(style.break_before);
        self.opening = Some(self.opening.map_or(top, |opening| opening.min(top)));
        let margin = style.margin_top.map_or(0.0, |margin| margin.of(0.0));
        self.margin = self.margin.max(margin);
        if !can_be_cut(fragment) {
            if style.display == Display::Row && fragment.rect.height > self.height + TINY {
                let what = "a row of a table, `flex` or `grid` is higher than a page";
                return Err(PaintError::Size(what.into()));
            }
            if fragment.rect.height > 0.0 {
                self.place(top, bottom, false);
            }
            self.edge(style.break_after);
            return Ok(());
        }

        if style.break_inside == Break::Avoid {
            self.whole.push(self.count);
        }
        let mut pieces = fragment.pieces.iter().peekable();
        while let Some(piece) = pieces.next() {
            match piece {
                Piece::Block(child) => self.look(child, top)?,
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
                        let few = few(at, style.orphans) || few(lines.len() - at, style.widows);
                        self.place(top + above, top + below, at > 0 && few);
                    }
                }
                _ => {}
            }
        }
        if style.break_inside == Break::Avoid {
            self.whole.pop();
        }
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

/// Whether a box is not an image, a drawing or something else that only makes sense as one.
fn can_be_cut(fragment: &Fragment) -> bool {
    let is_part = |piece: &Piece| matches!(piece, Piece::Block(_) | Piece::Line(..));
    // The cells of a row are next to each other, and rows that share a cell are a row with more than one.
    let is_row = fragment.style.display == Display::Row && fragment.pieces.len() > 1;
    !is_row
        && fragment.style.transform.is_empty()
        && fragment.style.opacity >= 1.0
        && fragment.pieces.iter().any(is_part)
}

/// The pages of the column in `page`, which has pages of this height.
pub fn parts(page: &Fragment, height: f64) -> Result<Vec<Part>, PaintError> {
    let mut cuts = Cuts {
        height,
        ..Cuts::default()
    };
    for piece in &page.pieces {
        if let Piece::Block(root) = piece {
            cuts.look(root, 0.0)?;
        }
    }
    for cut in &mut cuts.all {
        let is_in = |&(top, bottom): &(f64, f64)| top < cut.start - TINY && bottom > cut.end + TINY;
        if cuts.floats.iter().any(is_in) {
            cut.how = cut.how.max(How::Through);
        }
    }
    let parts = split(&cuts, height);
    // A float is only on the page where it starts.
    let is_cut = |&(top, bottom): &(f64, f64)| {
        let part = parts.iter().rfind(|part| part.from <= top + TINY);
        bottom - part.map_or(0.0, |part| part.from) > height + TINY
    };
    match cuts.floats.iter().any(is_cut) {
        true => Err(PaintError::Size("a `float` does not fit on a page".into())),
        false => Ok(parts),
    }
}

fn split(cuts: &Cuts, height: f64) -> Vec<Part> {
    let end = cuts.end;
    let mut parts = Vec::new();
    let mut from = 0.0;
    let mut rest = cuts.all.as_slice();
    loop {
        let limit = from + height + TINY;
        let fitting = rest.iter().take_while(|cut| cut.end <= limit).count();
        let mut found = rest[..fitting]
            .iter()
            .position(|cut| cut.how == How::Forced);
        if found.is_none() && end > limit {
            let best = rest[..fitting].iter().map(|cut| cut.how).min();
            found = rest[..fitting]
                .iter()
                .rposition(|cut| Some(cut.how) == best && cut.start > from);
        }
        let (to, next) = match found {
            Some(at) => {
                let cut = rest[at];
                rest = &rest[at + 1..];
                (cut.end, cut.start)
            }
            None if end <= limit => {
                let (to, next) = (end.max(from + height), f64::INFINITY);
                parts.push(Part { from, to, next });
                return parts;
            }
            // A box that is higher than a page and has nothing in it.
            None => (from + height, from + height),
        };
        parts.push(Part { from, to, next });
        from = next;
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
        } else if let Some(mut found) = cut(root, 0.0, part) {
            found.rect.x += corner.0;
            found.rect.y += corner.1 - part.from;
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
    fragment.style = Rc::new(fragment.style.mirrored());
}

/// The part of a box that is on a page.
fn cut(fragment: &Fragment, y: f64, part: Part) -> Option<Fragment> {
    let top = y + fragment.rect.y;
    let bottom = top + fragment.rect.height;
    let is_first = part.from <= 0.0;
    let starts = |top: f64| (is_first || top >= part.from - TINY) && top < part.next - TINY;
    let is_apart = fragment.style.is_out() || fragment.is_float();
    if is_apart || !can_be_cut(fragment) {
        return starts(top).then(|| fragment.clone());
    }

    let (above, below) = (top < part.from - TINY, bottom > part.to + TINY);
    let start = if above { part.from } else { top };
    let end = if below { part.to } else { bottom };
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
                if let Some(mut child) = cut(child, top, part) {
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
    if (above || below) && style.box_decoration_break != BoxDecorationBreak::Clone {
        let style: &mut Style = Rc::make_mut(&mut style);
        if above {
            style.border_top_style = BorderStyle::None;
            style.top_left = [crate::style::px(0.0); 2];
            style.top_right = [crate::style::px(0.0); 2];
            // Do not repeat `no-repeat` backgrounds on continuation pages.
            if !style.background_image.is_empty() {
                let keep: Vec<_> = style
                    .background_image
                    .iter()
                    .enumerate()
                    .filter(|(at, _)| {
                        style
                            .background_repeat
                            .iter()
                            .cycle()
                            .nth(*at)
                            .is_none_or(|r| r[1] != crate::style::Repeat::Once)
                    })
                    .collect();
                if keep.len() != style.background_image.len() {
                    let imgs: Vec<_> = keep.iter().map(|(_, img)| (*img).clone()).collect();
                    let sizes: Vec<_> = keep
                        .iter()
                        .filter_map(|(at, _)| {
                            style.background_size.iter().cycle().nth(*at).copied()
                        })
                        .collect();
                    let pos: Vec<_> = keep
                        .iter()
                        .filter_map(|(at, _)| {
                            style.background_position.iter().cycle().nth(*at).copied()
                        })
                        .collect();
                    let reps: Vec<_> = keep
                        .iter()
                        .filter_map(|(at, _)| {
                            style.background_repeat.iter().cycle().nth(*at).copied()
                        })
                        .collect();
                    style.background_image = imgs.into();
                    style.background_size = sizes.into();
                    style.background_position = pos.into();
                    style.background_repeat = reps.into();
                }
            }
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

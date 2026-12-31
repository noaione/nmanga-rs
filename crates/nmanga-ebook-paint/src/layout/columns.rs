//! Text in columns. What is in them is laid out as one that goes on, and then cut as pages are.

use std::rc::Rc;

use super::{
    Baseline, Child, Content, Edges, Fragment, Free, Layout, Look, Margin, Piece, Rect, TINY,
    is_table, resolve,
};
use crate::PaintError;
use crate::pages::{Part, Strip, Walk};
use crate::style::{BoxSizing, Break, Clear, Display, Style};

/// More are only there by mistake, such as in a box that is 1 pixel high.
const MAX_COLUMNS: usize = 1000;

/// What the rules of a box make of its width.
#[derive(Clone, Copy)]
struct Columns {
    count: usize,
    width: f64,
    gap: f64,
}

impl Columns {
    fn of(style: &Style, whole: f64) -> Self {
        let gap = style.column_gap.map_or(style.em(), |gap| gap.of(whole));
        let most = style
            .column_count
            .map_or(usize::MAX, |count| count as usize);
        let count = match style.column_width {
            None => most,
            // As many as fit with at least this width.
            Some(width) => most.min(((whole + gap) / (width.of(whole).max(1.0) + gap)) as usize),
        };
        let count = count.max(1);
        let width = (whole - (count - 1) as f64 * gap) / count as f64;
        Self {
            count,
            width: width.max(0.0),
            gap,
        }
    }
}

/// What goes into columns together, up to something that is as wide as all of them.
struct Group {
    /// The box, and how many of these it has before.
    key: (usize, usize),
    children: Vec<Child>,
    /// Of the inside of the box.
    size: (f64, Option<f64>),
    /// Where it starts there, and the most that the box can be high.
    top: f64,
    most: f64,
    /// How high the box is even without all of this, if nothing comes after it.
    least: f64,
}

/// Columns that are next to each other, and where they are.
struct Row {
    parts: Vec<(Part, f64)>,
    y: f64,
}

impl Row {
    /// Where something in the text is that was at `y` of it, if it is in this row.
    fn place(&self, y: f64) -> Option<(f64, f64)> {
        let (part, x) = self.parts.iter().find(|(part, _)| part.has(y))?;
        Some((*x, self.y + part.down(y)))
    }
}

impl Layout<'_> {
    /// Everything in a box with columns, whose inside is `width` wide.
    pub(super) fn columns(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
        edges: &Edges,
    ) -> Result<Content, PaintError> {
        if self.in_columns {
            return Err(self.unsupported(node, "columns in columns"));
        }
        self.in_columns = true;
        let found = self.fill_columns(node, (width, height), edges);
        self.in_columns = false;
        found
    }

    fn fill_columns(
        &mut self,
        node: usize,
        (width, height): (f64, Option<f64>),
        edges: &Edges,
    ) -> Result<Content, PaintError> {
        let style = self.style(node);
        let columns = Columns::of(&style, width);
        let less = match style.box_sizing {
            BoxSizing::Content => 0.0,
            BoxSizing::Border => edges.high(),
        };
        let of = |side| resolve(side, None).map(|side: f64| (side - less).max(0.0));
        let most = of(style.max_height).unwrap_or(f64::INFINITY);
        let most = most.min(height.unwrap_or(f64::INFINITY));
        let least = of(style.min_height)
            .unwrap_or(0.0)
            .max(height.unwrap_or(0.0));

        let mut out = Content {
            empty: true,
            ..Content::default()
        };
        let (mut y, mut margin) = (0.0, Margin::default());
        let mut parts = 0;
        let mut children = self.children(node)?.into_iter().peekable();
        while children.peek().is_some() {
            let is_span =
                |child: &Child| matches!(child, &Child::Block(one) if self.style(one).column_span);
            let mut group = Vec::new();
            while let Some(child) = children.next_if(|child| !is_span(child)) {
                group.push(child);
            }
            if !group.is_empty() {
                let top = y + margin.sum();
                let group = Group {
                    key: (node, parts),
                    children: group,
                    size: (width, height),
                    top,
                    most,
                    least: if children.peek().is_none() {
                        least
                    } else {
                        0.0
                    },
                };
                let high = self.columns_of(group, columns, edges, &mut out)?;
                if high > 0.0 {
                    parts += 1;
                    (y, margin) = (top + high, Margin::default());
                }
            }
            if let Some(Child::Block(child)) = children.next() {
                let placed = self.block(child, width, height)?;
                y += margin.and(placed.top).sum();
                let mut fragment = placed.fragment;
                let high = fragment.rect.height;
                fragment.rect.x += edges.left();
                fragment.rect.y += edges.top() + y;
                let (left, top) = (fragment.rect.x, fragment.rect.y);
                let free = placed.free.into_iter().map(|free| free.from(left, top));
                out.free.extend(free);
                out.first = out.first.or(placed.first.map(|line| line.down(top)));
                out.baseline = placed.baseline.map(|line| line.down(top)).or(out.baseline);
                out.pieces.push(Piece::Block(fragment));
                out.empty = false;
                y += high;
                margin = placed.bottom;
            }
        }
        out.height = (y + margin.sum()).max(0.0);
        Ok(out)
    }

    /// Puts a part of what is in the box below the rest, and gives back how high it is.
    fn columns_of(
        &mut self,
        group: Group,
        columns: Columns,
        edges: &Edges,
        out: &mut Content,
    ) -> Result<f64, PaintError> {
        let Group { key, top, most, .. } = group;
        let (width, height) = group.size;
        let node = key.0;
        let style = self.style(node);
        let floats = std::mem::take(&mut self.floats);
        let flow = std::mem::take(&mut self.flow);
        self.part = Some(group.children);
        let (none, near) = (Edges::default(), Default::default());
        let mut text = self.content(node, columns.width, height, &none, (false, false), near)?;
        text.height = text.height.max(self.floats_end(Clear::Both));
        (self.floats, self.flow) = (floats, flow);
        let plain = |display| {
            Rc::new(Style {
                writing_mode: style.writing_mode,
                direction: style.direction,
                display,
                ..Style::default()
            })
        };
        let whole = Rect {
            x: 0.0,
            y: 0.0,
            width: columns.width,
            height: text.height,
        };
        let around = |display, rect, pieces| Fragment {
            node: None,
            style: plain(display),
            rect,
            look: Look::default(),
            pieces,
        };
        let root = around(Display::FlowRoot, whole, text.pieces);
        let strip = Strip::new(around(Display::Block, whole, vec![Piece::Block(root)]))?;

        // On a page, a row is not higher than the room there.
        let is_page = self.book.flows && self.vertical == self.style(0).is_vertical();
        let page = if is_page { self.view.1 } else { f64::INFINITY };
        let (first, rest) = self.rooms.get(&key).copied().unwrap_or((page, page));
        let mut room = first;
        let mut walk = Walk::default();
        let mut rows = Vec::new();
        let mut y = 0.0;
        while text.height > 0.0 && !walk.is_done {
            let left = (most - top - y).max(1.0);
            let is_cut = room < left;
            let limit = left.min(room);
            let high = match style.column_fills {
                true => limit,
                false => strip.balanced(&walk, columns.count, limit),
            };
            let mut parts = Vec::new();
            let mut next = walk.clone();
            while !next.is_done && (!is_cut || parts.len() < columns.count) {
                let before = next.clone();
                let part = strip.step(&mut next, high);
                if is_cut && strip.height(&part) > high + TINY {
                    // It is on the next page.
                    next = before;
                    break;
                }
                parts.push(part);
                if parts.len() > MAX_COLUMNS {
                    return Err(self.unsupported(node, "so many columns"));
                }
            }
            if parts.is_empty() {
                if room < rest {
                    room = rest;
                    continue;
                }
                return Err(PaintError::Size(
                    "something in columns is higher than a page".into(),
                ));
            }
            if strip.cuts_float(&parts, |_| high) {
                return Err(self.unsupported(node, "a `float` that does not fit in a column"));
            }
            let used = parts
                .iter()
                .map(|part| strip.height(part))
                .fold(0.0, f64::max);
            // Without a height, it is as high as what is in it.
            let is_open = style.column_fills && next.is_done && (is_cut || limit.is_infinite());
            let mut tall = if is_open { used } else { high };
            if next.is_done {
                tall = tall.max((group.least - top - y).min(limit));
            }
            let place = |at: usize| {
                let x = at as f64 * (columns.width + columns.gap);
                if style.is_rtl() {
                    width - columns.width - x
                } else {
                    x
                }
            };
            let mut pieces = Vec::new();
            pieces.extend((1..parts.len()).filter_map(|at| rule(&style, columns, place(at), tall)));
            for (at, &part) in parts.iter().enumerate() {
                let rect = Rect {
                    x: place(at),
                    y: 0.0,
                    width: columns.width,
                    height: tall,
                };
                pieces.push(Piece::Block(around(
                    Display::Block,
                    rect,
                    strip.pieces(part),
                )));
            }
            let row = Rect {
                x: edges.left(),
                y: edges.top() + top + y,
                width,
                height: tall,
            };
            out.pieces
                .push(Piece::Block(around(Display::Row, row, pieces)));
            let place = |(at, part)| (part, edges.left() + place(at));
            rows.push(Row {
                parts: parts.into_iter().enumerate().map(place).collect(),
                y: row.y,
            });
            out.empty = false;
            y += tall;
            walk = next;
            room = rest;
        }

        let place = |y: f64| rows.iter().find_map(|row| row.place(y));
        let line = |line: Baseline| match place(line.y) {
            Some((_, y)) => line.down(y - line.y),
            None => line.down(edges.top() + top),
        };
        out.first = out.first.or(text.first.map(line));
        out.baseline = text.baseline.map(line).or(out.baseline);
        out.free.extend(text.free.into_iter().map(|free| {
            let (x, y) = place(free.y).unwrap_or((edges.left(), edges.top() + top + free.y));
            Free {
                x: x + free.x,
                y,
                ..free
            }
        }));
        Ok(y)
    }

    /// The narrowest and widest that a box with columns gets, from what its text needs.
    pub(super) fn column_widths(&self, node: usize, (least, most): (f64, f64)) -> (f64, f64) {
        let style = self.style(node);
        let own = style.column_width.and_then(|own| resolve(Some(own), None));
        let own = own.unwrap_or(0.0);
        let count = f64::from(style.column_count.unwrap_or(1));
        let gap = style.column_gap.map_or(style.em(), |gap| gap.of(0.0));
        let all = |one: f64| one.max(own) * count + gap * (count - 1.0);
        match style.column_width {
            // It can have fewer of them.
            Some(_) => (least.max(own), all(most)),
            None => (all(least), all(most)),
        }
    }

    /// Whether a box in columns wants something that is not done yet.
    pub(super) fn check_in_columns(&self, node: usize) -> Result<(), PaintError> {
        let style = self.style(node);
        if style.column_span && !self.spans(node) {
            return Err(self.unsupported(node, "`column-span` deeper in columns"));
        }
        let is_page = [style.break_before, style.break_after].contains(&Break::Page);
        match is_page && self.book.flows {
            true => Err(self.unsupported(node, "a new page in columns")),
            false => Ok(()),
        }
    }

    /// Whether a box goes over all columns of the one around it.
    pub(super) fn spans(&self, node: usize) -> bool {
        let parent = self.document.nodes[node].parent;
        self.style(node).column_span && parent.is_some_and(|parent| self.has_columns(parent))
    }

    pub(super) fn has_columns(&self, node: usize) -> bool {
        let style = self.style(node);
        style.has_columns() && !is_table(style.display) && !style.display.has_boxes()
    }
}

/// The line before the column at `x`.
fn rule(style: &Style, columns: Columns, x: f64, height: f64) -> Option<Piece> {
    let mut line = Style {
        color: style.color,
        visibility: style.visibility,
        writing_mode: style.writing_mode,
        border_left_width: style.column_rule_width,
        border_left_style: style.column_rule_style,
        border_left_color: style.column_rule_color,
        ..Style::default()
    };
    let width = line.border()[3];
    if width == 0.0 {
        return None;
    }
    line.display = Display::Block;
    let middle = match style.is_rtl() {
        true => x + columns.width + columns.gap / 2.0,
        false => x - columns.gap / 2.0,
    };
    Some(Piece::Block(Fragment {
        node: None,
        style: Rc::new(line),
        rect: Rect {
            // As Chromium, which starts it at a whole pixel.
            x: (middle - width / 2.0).round(),
            y: 0.0,
            width,
            height,
        },
        look: Look::default(),
        pieces: Vec::new(),
    }))
}

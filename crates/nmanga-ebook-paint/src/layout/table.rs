//! Tables: which cell is where, how wide and high they are, and which borders are left if they become one.

use std::collections::HashMap;
use std::rc::Rc;

use super::{Baseline, Content, Edges, Fragment, Free, Layout, Look, Piece, Placed, Rect, moved};
use crate::PaintError;
use crate::doc::{Document, Kind};
use crate::style::{
    BorderStyle, CaptionSide, Collapse, Color, Display, Position, Style, Styles, TableLayout, Unit,
    VerticalAlign, WritingMode, px,
};

/// The most that browsers take for `colspan` and `rowspan`.
const MAX_COLUMNS: usize = 1000;
const MAX_ROWS: usize = 65_534;

/// The tables of a document by their element.
pub type Tables = HashMap<usize, Rc<Table>>;

/// Which cell is where in a table.
pub struct Table {
    captions: Vec<usize>,
    groups: Vec<Group>,
    /// The element of each row, and none for cells that are not in one.
    rows: Vec<Option<usize>>,
    cells: Vec<Cell>,
    columns: usize,
    /// The elements that say something about each column, which can be more than there are.
    said: Vec<Said>,
    /// If its borders become one.
    borders: Option<Borders>,
}

/// Rows that belong together, up to `end`.
struct Group {
    node: Option<usize>,
    kind: Display,
    start: usize,
    end: usize,
}

struct Cell {
    node: usize,
    row: usize,
    column: usize,
    rows: usize,
    columns: usize,
}

/// `col` and the `colgroup` around it, with whether the column is the first and last one of that.
#[derive(Clone, Default)]
struct Said {
    column: Option<usize>,
    group: Option<(usize, bool, bool)>,
}

/// A border between two cells.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Border {
    style: BorderStyle,
    width: f64,
    color: [u8; 4],
}

const NO_BORDER: Border = Border {
    style: BorderStyle::None,
    width: 0.0,
    color: [0; 4],
};

impl Border {
    fn of(style: &Style, side: usize) -> Self {
        Self {
            style: style.border_styles()[side],
            width: style.border()[side],
            color: style.border_colors()[side],
        }
    }

    /// The one of two that is left. The first one is if nothing else says so.
    fn or(self, other: Self) -> Self {
        // `hidden` also hides those of others.
        let order = |one: Self| {
            let kind = match one.style {
                BorderStyle::Hidden => return (f64::INFINITY, 0),
                BorderStyle::None => 0,
                BorderStyle::Inset => 1,
                BorderStyle::Groove => 2,
                BorderStyle::Outset => 3,
                BorderStyle::Ridge => 4,
                BorderStyle::Dotted => 5,
                BorderStyle::Dashed => 6,
                BorderStyle::Solid => 7,
                BorderStyle::Double => 8,
            };
            (one.width, kind)
        };
        if order(other) > order(self) {
            other
        } else {
            self
        }
    }
}

/// The borders of a table where those of its cells become one.
struct Borders {
    columns: usize,
    /// Above each cell from the left, row after row, and at last below the last one.
    across: Vec<Border>,
    /// On the left of each cell, and at last on the right of the last one of each row.
    down: Vec<Border>,
}

impl Borders {
    fn across(&self, row: usize, column: usize) -> Border {
        self.across[row * self.columns + column]
    }

    fn down(&self, row: usize, column: usize) -> Border {
        self.down[row * (self.columns + 1) + column]
    }

    /// The widest one on each side of what is in these rows and columns.
    fn around(&self, rows: (usize, usize), columns: (usize, usize)) -> [f64; 4] {
        let widest =
            |all: &mut dyn Iterator<Item = Border>| all.map(|one| one.width).fold(0.0, f64::max);
        let across = |row| widest(&mut (columns.0..columns.1).map(|at| self.across(row, at)));
        let down = |column| widest(&mut (rows.0..rows.1).map(|at| self.down(at, column)));
        [
            across(rows.0),
            down(columns.1),
            across(rows.1),
            down(columns.0),
        ]
    }
}

pub fn is_table(display: Display) -> bool {
    matches!(display, Display::Table | Display::InlineTable)
}

/// Finds all tables, and gives their parts the look that they have next to each other.
pub fn tables(document: &Document, styles: &mut Styles) -> Result<Tables, PaintError> {
    let mut all = Tables::new();
    let display = |styles: &Styles, at: usize| match document.element(at) {
        Some(_) => styles[at].as_ref().map(|style| style.display),
        None => None,
    };
    for at in 0..document.nodes.len() {
        let Some(found) = display(styles, at) else {
            continue;
        };
        if is_table(found) {
            let table = Table::new(document, styles, at)?;
            all.insert(at, Rc::new(table));
            continue;
        }
        let around = document.nodes[at].parent;
        let around = around.and_then(|parent| display(styles, parent));
        let is_group = |one| matches!(one, Display::Rows | Display::Header | Display::Footer);
        let fits = |around: Display| match found {
            Display::Cell => around == Display::Row || is_group(around) || is_table(around),
            Display::Row => is_group(around) || is_table(around),
            Display::Column => around == Display::Columns || is_table(around),
            Display::Caption | Display::Columns => is_table(around),
            one if is_group(one) => is_table(around),
            _ => true,
        };
        if !around.is_none_or(fits) {
            return Err(PaintError::Unsupported {
                what: "a part of a table that is not in one".into(),
                element: document.tag(at),
            });
        }
    }
    Ok(all)
}

/// A number of `colspan` and the like.
fn count(document: &Document, node: usize, name: &str) -> Option<usize> {
    document.element(node)?.get(name)?.trim().parse().ok()
}

impl Table {
    fn new(document: &Document, styles: &mut Styles, node: usize) -> Result<Self, PaintError> {
        let unsupported = |node: usize, what: &str| PaintError::Unsupported {
            what: what.to_owned(),
            element: document.tag(node),
        };
        // What is in a part of a table, with its kind.
        let inside = |styles: &Styles, node: usize| {
            let mut all = Vec::new();
            for &child in &document.nodes[node].children {
                let Some(style) = &styles[child] else {
                    continue;
                };
                match &document.nodes[child].kind {
                    Kind::Text(text) if text.chars().all(super::is_space) => {}
                    Kind::Text(_) => {
                        return Err(unsupported(node, "text next to the cells"));
                    }
                    Kind::Element(_) => all.push((child, style.display)),
                }
            }
            Ok(all)
        };

        let mut captions = Vec::new();
        let mut said = Vec::new();
        // The rows of each group with their cells.
        type Rows = Vec<(Option<usize>, Vec<usize>)>;
        let mut groups: Vec<(Option<usize>, Display, Rows)> = Vec::new();
        let add_to = |rows: &mut Rows, styles: &Styles, node: usize, kind: Display, new: bool| {
            match kind {
                Display::Row => {
                    let mut cells = Vec::new();
                    for (cell, kind) in inside(styles, node)? {
                        if kind != Display::Cell {
                            return Err(unsupported(cell, "something next to the cells"));
                        }
                        cells.push(cell);
                    }
                    rows.push((Some(node), cells));
                }
                Display::Cell => match rows.last_mut() {
                    // Cells without a row are in one with those next to them.
                    Some((None, cells)) if !new => cells.push(node),
                    _ => rows.push((None, vec![node])),
                },
                _ => return Err(unsupported(node, "something next to the cells")),
            }
            Ok(())
        };
        let mut last = None;
        for (child, kind) in inside(styles, node)? {
            let is_new = last != Some(Display::Cell);
            match kind {
                Display::Caption => captions.push(child),
                Display::Column => {
                    let span = count(document, child, "span").unwrap_or(1);
                    let one = Said {
                        column: Some(child),
                        group: None,
                    };
                    said.resize(said.len() + span.clamp(1, MAX_COLUMNS), one);
                }
                Display::Columns => {
                    let start = said.len();
                    for (column, kind) in inside(styles, child)? {
                        if kind != Display::Column {
                            return Err(unsupported(column, "something next to the columns"));
                        }
                        let span = count(document, column, "span").unwrap_or(1);
                        let one = Said {
                            column: Some(column),
                            group: None,
                        };
                        said.resize(said.len() + span.clamp(1, MAX_COLUMNS), one);
                    }
                    if said.len() == start {
                        let span = count(document, child, "span").unwrap_or(1);
                        said.resize(start + span.clamp(1, MAX_COLUMNS), Said::default());
                    }
                    let end = said.len();
                    for (at, one) in said.iter_mut().enumerate().skip(start) {
                        one.group = Some((child, at == start, at + 1 == end));
                    }
                }
                Display::Rows | Display::Header | Display::Footer => {
                    let mut rows = Rows::new();
                    let mut last = None;
                    for (row, kind) in inside(styles, child)? {
                        let is_new = last != Some(Display::Cell);
                        add_to(&mut rows, styles, row, kind, is_new)?;
                        last = Some(kind);
                    }
                    groups.push((Some(child), kind, rows));
                }
                _ => {
                    if !matches!(groups.last(), Some((None, ..))) {
                        groups.push((None, Display::Rows, Rows::new()));
                    }
                    let rows = &mut groups.last_mut().expect("one was added").2;
                    add_to(rows, styles, child, kind, is_new)?;
                }
            }
            last = Some(kind);
        }
        // Only the first header is at the top, and only the first footer at the bottom.
        for kind in [Display::Header, Display::Footer] {
            let all = groups.iter_mut().filter(|one| one.1 == kind);
            all.skip(1).for_each(|one| one.1 = Display::Rows);
        }
        groups.sort_by_key(|one| match one.1 {
            Display::Header => 0,
            Display::Footer => 2,
            _ => 1,
        });

        let mut table = Self {
            captions,
            groups: Vec::new(),
            rows: Vec::new(),
            cells: Vec::new(),
            columns: 0,
            said,
            borders: None,
        };
        for (node, kind, rows) in groups {
            let start = table.rows.len();
            let end = start + rows.len();
            // How many rows from this one on each column is taken in.
            let mut taken: Vec<usize> = Vec::new();
            for (row, cells) in rows {
                let at = table.rows.len();
                let mut column = 0;
                for cell in cells {
                    while taken.get(column).is_some_and(|&rows| rows > 0) {
                        column += 1;
                    }
                    let columns = count(document, cell, "colspan").unwrap_or(1);
                    let columns = columns.clamp(1, MAX_COLUMNS);
                    let rows = match count(document, cell, "rowspan").unwrap_or(1) {
                        0 => MAX_ROWS,
                        rows => rows.min(MAX_ROWS),
                    };
                    let rows = rows.min(end - at);
                    if taken.len() < column + columns {
                        taken.resize(column + columns, 0);
                    }
                    for one in &mut taken[column..column + columns] {
                        *one = (*one).max(rows);
                    }
                    table.cells.push(Cell {
                        node: cell,
                        row: at,
                        column,
                        rows,
                        columns,
                    });
                    column += columns;
                }
                taken
                    .iter_mut()
                    .for_each(|one| *one = one.saturating_sub(1));
                table.rows.push(row);
                table.columns = table.columns.max(taken.len());
            }
            table.groups.push(Group {
                node,
                kind,
                start,
                end,
            });
        }
        let style = styles[node].clone().unwrap_or_default();
        if style.table_layout == TableLayout::Fixed && style.width.is_some() {
            table.columns = table.columns.max(table.said.len());
        }
        if style.is_rtl() && table.columns > 1 {
            let cols = table.columns;
            for cell in &mut table.cells {
                cell.column = cols.saturating_sub(cell.column + cell.columns);
            }
            table.said.resize(cols, Said::default());
            table.said.reverse();
        }
        // One that is a block has a box around it that they can be in.
        let is_lone = style.display == Display::InlineTable || style.is_out();
        if let Some(&caption) = table.captions.first().filter(|_| is_lone) {
            return Err(unsupported(caption, "a table in a line with a caption"));
        }
        if style.border_collapse == Collapse::Collapse {
            table.borders = Some(table.collapsed(styles, &style));
        }
        table.dress(document, styles, node)?;
        Ok(table)
    }

    /// Which border is left between each two cells.
    fn collapsed(&self, styles: &Styles, table: &Style) -> Borders {
        const TOP: usize = 0;
        const RIGHT: usize = 1;
        const BOTTOM: usize = 2;
        const LEFT: usize = 3;
        let (rows, columns) = (self.rows.len(), self.columns);
        // The number of the cell at each place.
        let mut places: Vec<Option<usize>> = vec![None; rows * columns];
        for (at, cell) in self.cells.iter().enumerate() {
            for row in cell.row..cell.row + cell.rows {
                let start = row * columns + cell.column;
                places[start..start + cell.columns].fill(Some(at));
            }
        }
        let of = |node: Option<usize>, side: usize| {
            let style = node.and_then(|node| styles[node].as_ref());
            style.map_or(NO_BORDER, |style| Border::of(style, side))
        };
        let cell = |row: usize, column: usize| places[row * columns + column];
        let of_cell = |cell: Option<usize>, side| of(cell.map(|at| self.cells[at].node), side);
        let group = |row: usize| {
            self.groups
                .iter()
                .find(|one| (one.start..one.end).contains(&row))
        };
        let of_group = |row: usize, side: usize, is_edge: &dyn Fn(&Group) -> bool| {
            let found = group(row).filter(|one| is_edge(one));
            of(found.and_then(|one| one.node), side)
        };
        let none = Said::default();
        let said = |column: usize| self.said.get(column).unwrap_or(&none);
        let of_table = |side| Border::of(table, side);

        // From the innermost to the outermost, which only counts if they are the same otherwise.
        let mut across = Vec::with_capacity((rows + 1) * columns);
        for row in 0..=rows {
            for column in 0..columns {
                let above = row.checked_sub(1);
                let below = (row < rows).then_some(row);
                let cells = (
                    above.and_then(|row| cell(row, column)),
                    below.and_then(|row| cell(row, column)),
                );
                if cells.0.is_some() && cells.0 == cells.1 {
                    across.push(NO_BORDER);
                    continue;
                }
                let mut all = vec![of_cell(cells.0, BOTTOM), of_cell(cells.1, TOP)];
                all.extend(above.map(|row| of(self.rows[row], BOTTOM)));
                all.extend(below.map(|row| of(self.rows[row], TOP)));
                all.extend(above.map(|one| of_group(one, BOTTOM, &|group| group.end == row)));
                all.extend(below.map(|one| of_group(one, TOP, &|group| group.start == row)));
                let sides = [(above.is_none(), TOP), (below.is_none(), BOTTOM)];
                for (_, side) in sides.into_iter().filter(|one| one.0) {
                    let one = said(column);
                    all.push(of(one.column, side));
                    all.push(of(one.group.map(|group| group.0), side));
                    all.push(of_table(side));
                }
                across.push(all.into_iter().reduce(Border::or).unwrap_or(NO_BORDER));
            }
        }
        let mut down = Vec::with_capacity(rows * (columns + 1));
        for (row, &node) in self.rows.iter().enumerate() {
            for column in 0..=columns {
                let before = column.checked_sub(1);
                let after = (column < columns).then_some(column);
                let cells = (
                    before.and_then(|column| cell(row, column)),
                    after.and_then(|column| cell(row, column)),
                );
                if cells.0.is_some() && cells.0 == cells.1 {
                    down.push(NO_BORDER);
                    continue;
                }
                let mut all = vec![of_cell(cells.0, RIGHT), of_cell(cells.1, LEFT)];
                let sides = [(before.is_none(), LEFT), (after.is_none(), RIGHT)];
                let sides = sides.into_iter().filter(|one| one.0);
                let sides: Vec<usize> = sides.map(|one| one.1).collect();
                all.extend(sides.iter().map(|&side| of(node, side)));
                all.extend(sides.iter().map(|&side| of_group(row, side, &|_| true)));
                all.extend(before.map(|column| of(said(column).column, RIGHT)));
                all.extend(after.map(|column| of(said(column).column, LEFT)));
                let last = before.and_then(|column| said(column).group);
                all.push(of(last.filter(|one| one.2).map(|one| one.0), RIGHT));
                let first = after.and_then(|column| said(column).group);
                all.push(of(first.filter(|one| one.1).map(|one| one.0), LEFT));
                all.extend(sides.iter().map(|&side| of_table(side)));
                down.push(all.into_iter().reduce(Border::or).unwrap_or(NO_BORDER));
            }
        }
        Borders {
            columns,
            across,
            down,
        }
    }

    /// What is behind rows and columns is only seen behind their cells, so those get it. Half of a border
    /// that is for two cells is room in each of them.
    fn dress(
        &self,
        document: &Document,
        styles: &mut Styles,
        node: usize,
    ) -> Result<(), PaintError> {
        let behind = |styles: &Styles, node: Option<usize>| {
            let style = node.and_then(|node| styles[node].clone());
            style.map_or([0; 4], |style| style.rgba(style.background_color))
        };
        for cell in &self.cells {
            let said = self.said.get(cell.column).cloned().unwrap_or_default();
            let group = self.groups.iter();
            let group = group.rev().find(|one| one.start <= cell.row);
            let colors = [
                behind(styles, said.group.map(|group| group.0)),
                behind(styles, said.column),
                behind(styles, group.and_then(|group| group.node)),
                behind(styles, self.rows[cell.row]),
                behind(styles, Some(cell.node)),
            ];
            let halves = self.borders.as_ref().map(|borders| {
                let rows = (cell.row, cell.row + cell.rows);
                borders.around(rows, (cell.column, cell.column + cell.columns))
            });
            let Some(style) = &mut styles[cell.node] else {
                continue;
            };
            let style = Rc::make_mut(style);
            let color = colors.into_iter().reduce(over).unwrap_or_default();
            style.background_color = Color::Rgba(color);
            without_margins(style);
            if let Some(halves) = halves {
                pad(style, halves.map(|width| width / 2.0), true);
            }
        }
        let groups = self.groups.iter().filter_map(|one| one.node);
        let parts: Vec<usize> = groups.chain(self.rows.iter().copied().flatten()).collect();
        for part in parts {
            let Some(style) = &mut styles[part] else {
                continue;
            };
            if !style.background_image.is_empty() {
                return Err(PaintError::Unsupported {
                    what: "`linear-gradient` behind more than one cell".into(),
                    element: document.tag(part),
                });
            }
            let style = Rc::make_mut(style);
            without_margins(style);
            pad(style, [0.0; 4], false);
            style.background_color = Color::Rgba([0; 4]);
        }
        if let (Some(borders), Some(style)) = (&self.borders, &mut styles[node]) {
            let around = borders.around((0, self.rows.len()), (0, self.columns));
            let style = Rc::make_mut(style);
            pad(style, around.map(|width| width / 2.0), false);
            style.border_spacing = [px(0.0); 2];
        }
        Ok(())
    }

    /// Whether a cell is on both sides of the line above a row.
    fn is_joined(&self, row: usize) -> bool {
        let mut cells = self.cells.iter();
        cells.any(|cell| cell.row < row && row < cell.row + cell.rows)
    }
}

fn without_margins(style: &mut Style) {
    style.margin_top = Some(px(0.0));
    style.margin_right = Some(px(0.0));
    style.margin_bottom = Some(px(0.0));
    style.margin_left = Some(px(0.0));
}

/// Takes the borders away, and gives it this much room, `more` than it has or instead.
fn pad(style: &mut Style, room: [f64; 4], more: bool) {
    let has = if more { style.padding(0.0) } else { [0.0; 4] };
    style.border_top_style = BorderStyle::None;
    style.border_right_style = BorderStyle::None;
    style.border_bottom_style = BorderStyle::None;
    style.border_left_style = BorderStyle::None;
    style.border_image = None;
    style.padding_top = px(has[0] + room[0]);
    style.padding_right = px(has[1] + room[1]);
    style.padding_bottom = px(has[2] + room[2]);
    style.padding_left = px(has[3] + room[3]);
}

/// One color with another one on top of it.
fn over(under: [u8; 4], top: [u8; 4]) -> [u8; 4] {
    let part = |color: [u8; 4]| f64::from(color[3]) / 255.0;
    let (a, b) = (part(top), part(under) * (1.0 - part(top)));
    if a + b <= 0.0 {
        return [0; 4];
    }
    let mix = |at: usize| (f64::from(top[at]) * a + f64::from(under[at]) * b) / (a + b);
    [mix(0), mix(1), mix(2), (a + b) * 255.0].map(|one| one.round() as u8)
}

/// How wide a column can be.
#[derive(Debug, Clone, Copy, Default)]
struct Track {
    least: f64,
    most: f64,
    /// 1.0 is all of the table.
    part: Option<f64>,
    /// Whether a rule says how wide it is.
    fixed: bool,
}

/// How wide each column is if all of them have `whole`. None is narrower than it can be.
fn share(tracks: &[Track], whole: f64) -> Vec<f64> {
    // First the columns that are a part of the table get what they want, then those with a width, and then
    // the others.
    let guess = |level: usize| -> Vec<f64> {
        let all = tracks.iter().map(|track| match (track.part, track.fixed) {
            (Some(part), _) if level >= 1 => (part * whole).max(track.least),
            (None, true) if level >= 2 => track.most,
            (None, false) if level >= 3 => track.most,
            _ => track.least,
        });
        all.collect()
    };
    let mut before = guess(0);
    let mut sum: f64 = before.iter().sum();
    if whole <= sum {
        return before;
    }
    for level in 1..4 {
        let next = guess(level);
        let next_sum = next.iter().sum();
        if whole < next_sum {
            let times = (whole - sum) / (next_sum - sum);
            let all = before.iter().zip(next);
            return all.map(|(&one, next)| one + (next - one) * times).collect();
        }
        (before, sum) = (next, next_sum);
    }
    let rest = whole - sum;
    let kind = |track: &Track| match (track.part, track.fixed) {
        (None, false) => 0,
        (None, true) => 1,
        _ => 2,
    };
    let first = tracks.iter().map(kind).min();
    let weights: Vec<f64> = tracks
        .iter()
        .map(|track| match kind(track) {
            one if Some(one) != first => 0.0,
            2 => track.part.unwrap_or(0.0),
            _ => track.most,
        })
        .collect();
    let all: f64 = weights.iter().sum();
    let count = tracks.iter().filter(|one| Some(kind(one)) == first).count();
    for ((width, weight), track) in before.iter_mut().zip(weights).zip(tracks) {
        if all > 0.0 {
            *width += rest * weight / all;
        } else if Some(kind(track)) == first {
            *width += rest / count as f64;
        }
    }
    before
}

/// Makes some rows higher, by how high they are.
fn grow(heights: &mut [f64], fixed: &[bool], rest: f64) {
    let is_free = |at: usize| heights[at] > 0.0 && !fixed[at];
    let mut chosen: Vec<usize> = (0..heights.len()).filter(|&at| is_free(at)).collect();
    if chosen.is_empty() {
        chosen = (0..heights.len()).filter(|&at| heights[at] > 0.0).collect();
    }
    let sum: f64 = chosen.iter().map(|&at| heights[at]).sum();
    for &at in &chosen {
        heights[at] += rest * heights[at] / sum;
    }
    if let (true, Some(last)) = (chosen.is_empty(), heights.last_mut()) {
        *last += rest;
    }
}

/// A cell before it is known how high its row is.
struct Filled {
    content: Content,
    edges: Edges,
    /// How high it has to be.
    height: f64,
    /// Where its first line is, if it is next to those of others.
    baseline: Option<f64>,
}

impl Layout<'_> {
    /// The room between the columns and between the rows.
    fn spacing(&self, node: usize) -> (f64, f64) {
        let [across, down] = self.style(node).border_spacing;
        (across.value, down.value)
    }

    fn table_of(&self, node: usize) -> Rc<Table> {
        Rc::clone(&self.tables[&node])
    }

    /// How wide the columns can be.
    fn tracks(&mut self, node: usize) -> Result<Vec<Track>, PaintError> {
        let table = self.table_of(node);
        let style = self.style(node);
        let is_fixed = style.table_layout == TableLayout::Fixed && style.width.is_some();
        let gap = self.spacing(node).0;
        let mut all = vec![Track::default(); table.columns];
        for (track, said) in all.iter_mut().zip(&table.said) {
            let width = |node: usize| self.style(node).width;
            let own = said.column.and_then(width);
            match own.or(said.group.and_then(|group| width(group.0))) {
                Some(width) if width.unit == Unit::Percent => track.part = Some(width.value),
                Some(width) if !width.has_part() => {
                    (track.most, track.fixed) = (width.value, true);
                }
                // As if it said nothing if it is only partly a part of the table.
                _ => {}
            }
        }
        let mut wide = Vec::new();
        for cell in &table.cells {
            if is_fixed && cell.row > 0 {
                continue;
            }
            let columns = cell.column..cell.column + cell.columns;
            let found = self.track(cell.node, is_fixed)?;
            if is_fixed {
                // What a column says itself is stronger.
                let count = cell.columns as f64;
                for track in &mut all[columns] {
                    if track.part.is_none() && !track.fixed {
                        track.part = found.part.map(|part| part / count);
                        if found.fixed {
                            track.fixed = true;
                            track.most = (found.most - gap * (count - 1.0)).max(0.0) / count;
                        }
                    }
                }
            } else if cell.columns == 1 {
                let track = &mut all[cell.column];
                track.least = track.least.max(found.least);
                // A cell with a width is what counts, and not how long the text of others is.
                track.most = match (track.fixed, found.fixed) {
                    (true, false) => track.most,
                    (false, true) => found.most,
                    _ => track.most.max(found.most),
                };
                track.fixed |= found.fixed;
                track.part = match (track.part, found.part) {
                    (Some(one), Some(other)) => Some(one.max(other)),
                    (one, other) => one.or(other),
                };
            } else {
                wide.push((columns, found));
            }
        }
        for track in &mut all {
            track.most = track.most.max(track.least);
        }
        wide.sort_by_key(|(columns, _)| columns.len());
        for (columns, found) in wide {
            let gaps = gap * (columns.len() - 1) as f64;
            let tracks = &mut all[columns];
            let has: f64 = tracks.iter().filter_map(|one| one.part).sum();
            let free: Vec<usize> = (0..tracks.len())
                .filter(|&at| tracks[at].part.is_none())
                .collect();
            let rest = found.part.map_or(0.0, |part| part - has);
            if rest > 0.0 {
                let sum: f64 = free.iter().map(|&at| tracks[at].most).sum();
                for &at in &free {
                    let part = match sum > 0.0 {
                        true => tracks[at].most / sum,
                        false => 1.0 / free.len() as f64,
                    };
                    tracks[at].part = Some(rest * part);
                }
            }
            let least = found.least - gaps;
            if least > tracks.iter().map(|one| one.least).sum() {
                for (at, width) in share(tracks, least).into_iter().enumerate() {
                    tracks[at].least = tracks[at].least.max(width);
                    tracks[at].most = tracks[at].most.max(width);
                }
            }
            let most = found.most - gaps;
            if most > tracks.iter().map(|one| one.most).sum() {
                for (at, width) in share(tracks, most).into_iter().enumerate() {
                    tracks[at].most = tracks[at].most.max(width);
                }
            }
        }
        // Together they are not more than all of the table.
        let mut left = 1.0;
        for part in all.iter_mut().filter_map(|one| one.part.as_mut()) {
            *part = part.clamp(0.0, left);
            left -= *part;
        }
        Ok(all)
    }

    /// How wide a cell can be, from the outside of its border.
    fn track(&mut self, node: usize, is_fixed: bool) -> Result<Track, PaintError> {
        let style = self.style(node);
        let edges = Edges::of(&style, 0.0);
        let own = |side: crate::style::Auto| {
            let side = side.filter(|side| !side.has_part());
            side.map(|side| edges.inside(&style, side.value) + edges.wide())
        };
        let (mut least, mut most) = match is_fixed {
            true => (0.0, 0.0),
            false => self.inside_widths(node)?,
        };
        least = (least + edges.wide()).max(own(style.min_width).unwrap_or(0.0));
        most = (most + edges.wide()).min(own(style.max_width).unwrap_or(f64::INFINITY));
        let width = own(style.width);
        Ok(Track {
            least,
            most: width.unwrap_or(most).max(least),
            part: style.width.and_then(|width| match width.unit {
                Unit::Percent => Some(width.value),
                _ => None,
            }),
            fixed: width.is_some(),
        })
    }

    /// The narrowest and widest that the inside of a table gets.
    pub(super) fn table_widths(&mut self, node: usize) -> Result<(f64, f64), PaintError> {
        let tracks = self.tracks(node)?;
        let gaps = match tracks.len() {
            0 => 0.0,
            count => self.spacing(node).0 * (count + 1) as f64,
        };
        let sum = |all: &mut dyn Iterator<Item = f64>| all.sum::<f64>();
        let least = sum(&mut tracks.iter().map(|one| one.least));
        let mut most = sum(&mut tracks.iter().map(|one| one.most));
        let parts = sum(&mut tracks.iter().filter_map(|one| one.part));
        let others = tracks.iter().filter(|one| one.part.is_none());
        let others = sum(&mut others.map(|one| one.most));
        for one in &tracks {
            if let Some(part) = one.part.filter(|&part| part > 0.0) {
                most = most.max(one.most / part);
            }
        }
        if parts > 0.0 && others > 0.0 {
            most = most.max(others / (1.0 - parts).max(1e-6));
        }
        Ok((least + gaps, most.max(least) + gaps))
    }

    pub(super) fn has_caption(&self, node: usize) -> bool {
        !self.table_of(node).captions.is_empty()
    }

    /// Makes a table as wide as it has to be if it `shrinks`, and never less than it can be.
    pub(super) fn fit_table(
        &mut self,
        node: usize,
        shrinks: bool,
        inside: &mut f64,
    ) -> Result<(), PaintError> {
        let style = self.style(node);
        let edges = Edges::of(&style, 0.0);
        let (mut least, most) = self.inside_widths(node)?;
        if shrinks {
            *inside = inside.min(most.max(self.limit_width(&style, &edges, 0.0, 0.0)));
        }
        for &caption in &self.table_of(node).captions {
            let (caption, _) = self.outside_widths(caption)?;
            least = least.max(caption - edges.wide());
        }
        *inside = inside.max(least);
        Ok(())
    }

    fn fill(&mut self, cell: &Cell, width: f64) -> Result<Filled, PaintError> {
        let style = self.style(cell.node);
        let edges = Edges::of(&style, 0.0);
        let own = self.own_height(&style, &edges, None);
        let inside = (width - edges.wide()).max(0.0);
        let content = self.alone(cell.node, inside, own, &edges)?;
        let tall = own.unwrap_or(0.0).max(content.height);
        let tall = self
            .limit_height(&style, &edges, (tall, content.height), None)
            .max(content.height);
        let is_apart = matches!(
            style.vertical_align,
            VerticalAlign::Top | VerticalAlign::Middle | VerticalAlign::Bottom
        );
        let baseline = content
            .first
            .map_or(edges.top() + content.height, |line| line.y);
        Ok(Filled {
            height: tall + edges.high(),
            baseline: (!is_apart).then_some(baseline),
            content,
            edges,
        })
    }

    /// The rows of a table whose inside is `width` wide and at least `height` high.
    pub(super) fn table(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
        edges: &Edges,
    ) -> Result<Content, PaintError> {
        let table = self.table_of(node);
        let style = self.style(node);
        let (gap, line) = self.spacing(node);
        let mut out = Content::default();
        if table.rows.is_empty() {
            out.height = height.unwrap_or(0.0);
            return Ok(out);
        }
        let tracks = self.tracks(node)?;
        let count = tracks.len();
        let widths = share(&tracks, width - gap * (count + 1) as f64);
        // From the start of the first column to that of each one, and one more after the last one.
        let mut lefts = vec![0.0];
        for width in &widths {
            lefts.push(lefts[lefts.len() - 1] + width + gap);
        }
        let wide = |from: usize, count: usize| (lefts[from + count] - lefts[from] - gap).max(0.0);

        let mut filled = Vec::with_capacity(table.cells.len());
        for cell in &table.cells {
            filled.push(self.fill(cell, wide(cell.column, cell.columns))?);
        }
        // Without a baseline, a row is next to other text with the lowest text in it.
        let first = table.cells.iter().zip(&filled).filter(|one| one.0.row == 0);
        let under = first.map(|one| one.1.edges.bottom());
        let under = under.reduce(f64::min).unwrap_or(0.0);
        let (heights, baselines) = self.row_heights(&table, &filled, line, height);
        let mut tops = vec![0.0];
        for height in &heights {
            tops.push(tops[tops.len() - 1] + height + line);
        }

        let (left, top) = (edges.left() + gap, edges.top() + line);
        let across = wide(0, count);
        let mode = style.writing_mode;
        let mut cells = table.cells.iter().zip(filled).peekable();
        for group in table.groups.iter().filter(|one| one.start < one.end) {
            let start = tops[group.start];
            let place = Rect {
                x: left,
                y: top + start,
                width: across,
                height: tops[group.end] - line - start,
            };
            let mut pieces: Vec<Piece> = Vec::new();
            let mut free: Vec<Free> = Vec::new();
            for row in group.start..group.end {
                let rect = Rect {
                    x: 0.0,
                    y: tops[row] - start,
                    width: across,
                    height: heights[row],
                };
                let mut found = (Vec::new(), Vec::new());
                while let Some((cell, filled)) = cells.next_if(|one| one.0.row == row) {
                    let rect = Rect {
                        x: lefts[cell.column],
                        y: 0.0,
                        width: wide(cell.column, cell.columns),
                        height: tops[row + cell.rows] - line - tops[row],
                    };
                    let (one, more) = self.cell(cell.node, filled, rect, baselines[row])?;
                    found.0.push(Piece::Block(one));
                    found.1.extend(more);
                }
                let plain = Rc::new(Style {
                    display: Display::Row,
                    writing_mode: mode,
                    ..Style::default()
                });
                let (mut one, more) = self.part(table.rows[row], rect, found, &plain)?;
                free.extend(more);
                // Rows with a cell in more than one of them stay together.
                if table.is_joined(row)
                    && let Some(Piece::Block(before)) = pieces.last_mut()
                {
                    if !table.is_joined(row - 1) || row - 1 == group.start {
                        let first = Fragment {
                            node: None,
                            style: Rc::clone(&plain),
                            rect: before.rect,
                            look: Look::default(),
                            pieces: Vec::new(),
                        };
                        let mut first = std::mem::replace(before, first);
                        first.rect = Rect {
                            x: 0.0,
                            y: 0.0,
                            ..first.rect
                        };
                        before.pieces.push(Piece::Block(first));
                    }
                    one.rect.y -= before.rect.y;
                    before.rect.height = one.rect.y + one.rect.height;
                    before.pieces.push(Piece::Block(one));
                } else {
                    pieces.push(Piece::Block(one));
                }
            }
            let plain = Rc::new(Style {
                writing_mode: mode,
                ..Style::default()
            });
            let (one, more) = self.part(group.node, place, (pieces, free), &plain)?;
            out.free.extend(more);
            out.pieces.push(Piece::Block(one));
        }
        if let Some(borders) = &table.borders {
            let lefts: Vec<f64> = lefts.iter().map(|x| x + left).collect();
            let tops: Vec<f64> = tops.iter().map(|y| y + top).collect();
            out.pieces.extend(borders.pieces(&lefts, &tops, mode));
        }
        out.height = tops[table.rows.len()] + line;
        let first = Baseline {
            y: top + baselines[0].unwrap_or(heights[0] - under),
            middle: top + heights[0] / 2.0,
        };
        (out.first, out.baseline) = (Some(first), Some(first));
        Ok(out)
    }

    /// How high each row is, and where its baseline is.
    fn row_heights(
        &self,
        table: &Table,
        filled: &[Filled],
        line: f64,
        height: Option<f64>,
    ) -> (Vec<f64>, Vec<Option<f64>>) {
        let own = |node: Option<usize>| {
            let height = self.style(node?).height?;
            (!height.has_part()).then_some(height.value)
        };
        let mut heights: Vec<f64> = table
            .rows
            .iter()
            .map(|&row| own(row).unwrap_or(0.0))
            .collect();
        let mut fixed: Vec<bool> = table.rows.iter().map(|&row| own(row).is_some()).collect();
        // The highest that something is above the baseline of each row, and below it.
        let mut around: Vec<Option<(f64, f64)>> = vec![None; heights.len()];
        for (cell, filled) in table.cells.iter().zip(filled) {
            let row = cell.row;
            if let Some(above) = filled.baseline {
                let below = if cell.rows == 1 {
                    filled.height - above
                } else {
                    0.0
                };
                let (most, least) = around[row].unwrap_or((0.0, 0.0));
                around[row] = Some((above.max(most), below.max(least)));
            }
            if cell.rows == 1 {
                heights[row] = heights[row].max(filled.height);
                fixed[row] |= own(Some(cell.node)).is_some();
            }
        }
        for (height, around) in heights.iter_mut().zip(&around) {
            let (above, below) = around.unwrap_or((0.0, 0.0));
            *height = height.max(above + below);
        }
        let mut high: Vec<_> = table
            .cells
            .iter()
            .zip(filled)
            .filter(|one| one.0.rows > 1)
            .collect();
        high.sort_by_key(|one| one.0.rows);
        for (cell, filled) in high {
            let rows = cell.row..cell.row + cell.rows;
            let sum: f64 = heights[rows.clone()].iter().sum();
            let rest = filled.height - sum - line * (cell.rows - 1) as f64;
            if rest > 0.0 {
                grow(&mut heights[rows.clone()], &fixed[rows], rest);
            }
        }
        let sum: f64 = heights.iter().sum();
        let rest = height.unwrap_or(0.0) - sum - line * (heights.len() + 1) as f64;
        if rest > 0.0 {
            // A header and a footer stay as they are if there is something between them.
            let body = |one: &&Group| one.kind == Display::Rows && one.start < one.end;
            let start = table.groups.iter().find(body).map_or(0, |one| one.start);
            let end = table
                .groups
                .iter()
                .rfind(body)
                .map_or(heights.len(), |one| one.end);
            grow(&mut heights[start..end], &fixed[start..end], rest);
        }
        let baselines = around.into_iter().map(|one| one.map(|one| one.0));
        (heights, baselines.collect())
    }

    /// Puts what is in a cell where it says in the height of its row.
    fn cell(
        &mut self,
        node: usize,
        filled: Filled,
        mut rect: Rect,
        baseline: Option<f64>,
    ) -> Result<(Fragment, Vec<Free>), PaintError> {
        let style = self.style(node);
        let Filled { content, edges, .. } = filled;
        let rest = rect.height - content.height - edges.high();
        let by = match (style.vertical_align, filled.baseline) {
            (VerticalAlign::Middle, _) => rest / 2.0,
            (VerticalAlign::Bottom, _) => rest,
            (VerticalAlign::Top, _) => 0.0,
            (_, own) => baseline.unwrap_or(0.0) - own.or(baseline).unwrap_or(0.0),
        };
        if style.position == Position::Relative {
            let (x, y) = moved(&style, rect.width, None);
            rect.x += x;
            rect.y += y;
        }
        let pieces = content.pieces.into_iter();
        let pieces = pieces.map(|piece| crate::pages::moved(piece, by)).collect();
        let free = content.free.into_iter().map(|one| Free {
            y: one.y + by,
            ..one
        });
        let free = free.collect();
        let mut fragment = Fragment {
            node: Some(node),
            style,
            rect,
            look: Look::default(),
            pieces,
        };
        let free = self.settle(&mut fragment, &edges, free)?;
        Ok((fragment, outside(free, rect)))
    }

    /// A row or a group of them, and what is free in it for the box around it.
    fn part(
        &mut self,
        node: Option<usize>,
        mut rect: Rect,
        (pieces, free): (Vec<Piece>, Vec<Free>),
        plain: &Rc<Style>,
    ) -> Result<(Fragment, Vec<Free>), PaintError> {
        let style = node.map_or_else(|| Rc::clone(plain), |node| self.style(node));
        if style.position == Position::Relative {
            let (x, y) = moved(&style, rect.width, None);
            rect.x += x;
            rect.y += y;
        }
        let edges = Edges::of(&style, 0.0);
        let mut fragment = Fragment {
            node,
            style,
            rect,
            look: Look::default(),
            pieces,
        };
        let free = self.settle(&mut fragment, &edges, free)?;
        Ok((fragment, outside(free, rect)))
    }

    /// A table with its captions around it.
    pub(super) fn table_block(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
    ) -> Result<Placed, PaintError> {
        let mut placed = self.block(node, width, height)?;
        let captions = self.table_of(node).captions.clone();
        if captions.is_empty() {
            return Ok(placed);
        }
        let own = Rc::clone(&placed.fragment.style);
        let whole = placed.fragment.rect;
        let out = Fragment {
            node: None,
            style: Rc::new(Style {
                writing_mode: own.writing_mode,
                margin_top: own.margin_top,
                break_before: own.break_before,
                break_after: own.break_after,
                break_inside: own.break_inside,
                ..Style::default()
            }),
            rect: Rect {
                height: 0.0,
                ..whole
            },
            look: Look::default(),
            pieces: Vec::new(),
        };
        let table = std::mem::replace(&mut placed.fragment, out);
        let inside = std::mem::take(&mut placed.free);

        let is_under = |one: &usize| self.style(*one).caption_side == CaptionSide::Bottom;
        let (under, above): (Vec<usize>, Vec<usize>) = captions.into_iter().partition(is_under);
        for caption in above {
            self.add_caption(caption, &mut placed)?;
        }
        let rect = Rect {
            x: 0.0,
            y: placed.fragment.rect.height,
            ..whole
        };
        placed.fragment.rect.height += whole.height;
        let table = Fragment { rect, ..table };
        placed.fragment.pieces.push(Piece::Block(table));
        placed.free.extend(outside(inside, rect));
        placed.first = placed.first.map(|line| line.down(rect.y));
        for caption in under {
            self.add_caption(caption, &mut placed)?;
        }
        Ok(placed)
    }

    fn add_caption(&mut self, node: usize, placed: &mut Placed) -> Result<(), PaintError> {
        let around = &mut placed.fragment;
        let mut one = self.block(node, around.rect.width, None)?;
        one.fragment.rect.y += around.rect.height + one.top.sum();
        let rect = one.fragment.rect;
        placed.free.extend(outside(one.free, rect));
        around.rect.height = rect.y + rect.height + one.bottom.sum();
        around.pieces.push(Piece::Block(one.fragment));
        Ok(())
    }
}

/// What is free in a box, from the corner of the one around it.
fn outside(free: Vec<Free>, rect: Rect) -> Vec<Free> {
    let all = free.into_iter().map(|one| Free {
        x: one.x + rect.x,
        y: one.y + rect.y,
        ..one
    });
    all.collect()
}

impl Borders {
    /// `lefts` and `tops` are where the lines between the columns and rows are.
    fn pieces(&self, lefts: &[f64], tops: &[f64], mode: WritingMode) -> Vec<Piece> {
        let (rows, columns) = (tops.len() - 1, self.columns);
        let across = |row: usize, column: Option<usize>| match column {
            Some(column) if column < columns => self.across(row, column),
            _ => NO_BORDER,
        };
        let down = |row: Option<usize>, column: usize| match row {
            Some(row) if row < rows => self.down(row, column),
            _ => NO_BORDER,
        };
        // How far one goes past the middle of the place where four of them meet. Only the widest one is in
        // the corner.
        let corner = |own: Border, row: usize, column: usize, is_across: bool| {
            let level = [
                across(row, column.checked_sub(1)),
                across(row, Some(column)),
            ];
            let steep = [down(row.checked_sub(1), column), down(Some(row), column)];
            let widest = |all: [Border; 2]| all[0].width.max(all[1].width);
            let (along, other) = match is_across {
                true => (widest(level), widest(steep)),
                false => (widest(steep), widest(level)),
            };
            match own.width >= along.max(other) {
                true => other / 2.0,
                false => -other / 2.0,
            }
        };
        let mut all = Vec::new();
        for (row, &y) in tops.iter().enumerate() {
            let mut column = 0;
            while column < columns {
                let (own, start) = (self.across(row, column), column);
                while column < columns && self.across(row, column) == own {
                    column += 1;
                }
                let from = lefts[start] - corner(own, row, start, true);
                let to = lefts[column] + corner(own, row, column, true);
                let rect = Rect {
                    x: from,
                    y: y - own.width / 2.0,
                    width: to - from,
                    height: own.width,
                };
                all.extend(own.piece(rect, true, mode));
            }
        }
        for (column, &x) in lefts.iter().enumerate() {
            let mut row = 0;
            while row < rows {
                let (own, start) = (self.down(row, column), row);
                while row < rows && self.down(row, column) == own {
                    row += 1;
                }
                let from = tops[start] - corner(own, start, column, false);
                let to = tops[row] + corner(own, row, column, false);
                let rect = Rect {
                    x: x - own.width / 2.0,
                    y: from,
                    width: own.width,
                    height: to - from,
                };
                all.extend(own.piece(rect, false, mode));
            }
        }
        all
    }
}

impl Border {
    fn piece(self, rect: Rect, is_across: bool, mode: WritingMode) -> Option<Piece> {
        if self.width <= 0.0 || rect.width <= 0.0 || rect.height <= 0.0 {
            return None;
        }
        let color = Color::Rgba(self.color);
        // There is no inside and outside between two cells.
        let kind = match self.style {
            BorderStyle::Inset => BorderStyle::Ridge,
            BorderStyle::Outset => BorderStyle::Groove,
            kind => kind,
        };
        let mut style = Style {
            writing_mode: mode,
            ..Style::default()
        };
        let mut sides = [0.0; 4];
        if is_across {
            (style.border_top_style, style.border_top_color) = (kind, color);
            sides[0] = self.width;
        } else {
            (style.border_left_style, style.border_left_color) = (kind, color);
            sides[3] = self.width;
        }
        Some(Piece::Edge(Rc::new(style), rect, sides))
    }
}

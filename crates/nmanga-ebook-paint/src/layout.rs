//! Finds a place for each box, line of text and image, as CSS 2.1 says.
//!
//! All sizes are in CSS pixels, and each place is from the corner of the box around it.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use icu_segmenter::LineSegmenter;
use icu_segmenter::options::{LineBreakOptions, LineBreakStrictness, LineBreakWordOption};
use nmanga_image::codec::{self, Image};

use crate::css::FontFace;
use crate::doc::{Document, Kind};
use crate::font::{Face, Fonts, Line, Metrics, Stack, TextKind};
use crate::style::{
    Auto, BoxSizing, Display, LineBreak, LineHeight, ListPlace, ListStyle, ObjectFit, OverflowWrap,
    Position, Style, Styles, TextAlign, TextTransform, VerticalAlign, WordBreak,
};
use crate::svg::{self, Svg};
use crate::{Files, PaintError, open};

/// Elements that show something which is not drawn yet, or never.
const UNDRAWN: &[&str] = &[
    "button", "canvas", "embed", "iframe", "input", "math", "meter", "object", "progress",
    "select", "textarea", "video",
];

/// Less than what can be seen, for sums that are not quite the same.
const TINY: f64 = 0.01;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// A box that is in its place, from the outside of its border.
#[derive(Clone)]
pub struct Fragment {
    /// The element, and none for the page itself.
    pub node: Option<usize>,
    pub style: Rc<Style>,
    pub rect: Rect,
    pub pieces: Vec<Piece>,
}

#[derive(Clone)]
pub enum Piece {
    Block(Fragment),
    /// A box in a line of text.
    Atom(Fragment),
    /// The background and borders of an element in a line of text.
    Inline(Rc<Style>, Rect, [f64; 4]),
    Text(Text),
    Picture(Picture),
    /// An SVG that has more in it than images, in a place and cut off at another one.
    Svg(Rc<Svg>, Rect, Rect),
    /// What is in front of a part of a list.
    Dot(Rc<Style>, ListStyle, Rect),
    /// The next pieces up to another one of these or a block are in a line, from its top to its bottom.
    Line(f64, f64),
}

/// Letters of one element with the same font, in one line.
#[derive(Clone)]
pub struct Text {
    pub style: Rc<Style>,
    pub face: Arc<Face>,
    pub size: f64,
    /// The number of each glyph and where its baseline starts.
    pub glyphs: Vec<(u32, f64, f64)>,
    pub x: f64,
    pub width: f64,
    pub baseline: f64,
    pub metrics: Metrics,
    pub lines: Vec<(Line, [u8; 4])>,
    pub words: Vec<Word>,
    /// Of the elements around it that are in the same line.
    pub opacity: f64,
}

/// Where a word is.
#[derive(Debug, Clone)]
pub struct Word {
    pub text: String,
    pub x: f64,
    pub width: f64,
}

/// An image, by its number in [`Layout::images`].
#[derive(Clone)]
pub struct Picture {
    pub image: usize,
    pub rect: Rect,
    /// What it is cut off at.
    pub clip: Option<Rect>,
}

/// Margins that touch become one: the largest, less the most negative.
#[derive(Debug, Clone, Copy, Default)]
struct Margin {
    most: f64,
    least: f64,
}

impl Margin {
    fn of(margin: f64) -> Self {
        Self {
            most: margin.max(0.0),
            least: margin.min(0.0),
        }
    }

    fn and(self, other: Self) -> Self {
        Self {
            most: self.most.max(other.most),
            least: self.least.min(other.least),
        }
    }

    fn sum(self) -> f64 {
        self.most + self.least
    }
}

/// An element that is placed freely, and where it would be if it were not.
struct Free {
    node: usize,
    x: f64,
    y: f64,
}

/// The inside of a box.
#[derive(Default)]
struct Content {
    pieces: Vec<Piece>,
    height: f64,
    /// The margins of the first and last box in it that go outside of it.
    top: Margin,
    bottom: Margin,
    /// Whether it has nothing with a height, so that both of these touch.
    empty: bool,
    /// Of the first line and the last one.
    first: Option<f64>,
    baseline: Option<f64>,
    free: Vec<Free>,
}

/// A box with what the ones around it need to know.
struct Placed {
    fragment: Fragment,
    top: Margin,
    bottom: Margin,
    empty: bool,
    first: Option<f64>,
    baseline: Option<f64>,
    free: Vec<Free>,
}

enum Child {
    Block(usize),
    Free(usize),
    /// Texts and elements that are in lines together.
    Lines(Vec<usize>),
}

/// Some lines, before it is known how wide they are.
struct Units {
    all: Vec<Unit>,
    /// Whether the text lets a line end before each of them.
    breaks: Vec<bool>,
}

/// A piece of a line, before it has a place.
enum Unit {
    Open(usize),
    Close(usize),
    /// The text in an element, which [`Layout::shaped`] makes letters of.
    Text(usize, String),
    /// Letters that belong together.
    Letters(Letters),
    Break,
    Atom(usize),
    Free(usize),
}

struct Letters {
    /// The element that the text is in.
    node: usize,
    face: Arc<Face>,
    /// The number of each glyph and its place from the start of this.
    glyphs: Vec<(u32, f64, f64)>,
    width: f64,
    text: String,
    /// A space that is not there at the start and end of a line.
    space: bool,
    /// How wide the hyphen is that a word gets if a line ends here. It is only there then.
    hyphen: Option<f64>,
}

/// How high a piece of a line is around the baseline of the line.
#[derive(Debug, Clone, Copy)]
struct Height {
    /// How far its own baseline is above that of the line.
    shift: f64,
    ascent: f64,
    descent: f64,
}

/// What a document has around it.
#[derive(Clone, Copy)]
pub struct Around<'a> {
    pub faces: &'a [FontFace],
    /// The style sheets as text, for `usvg`.
    pub css: &'a str,
    pub files: &'a Files<'a>,
    pub fonts: &'a Fonts,
    /// The path of the document.
    pub path: &'a str,
    /// Of the book, for text that does not say its own.
    pub language: &'a str,
    /// Whether the text goes on as many pages as it needs, so the document has no size.
    pub flows: bool,
}

/// What a file that is an image has in it.
#[derive(Clone)]
enum Source {
    /// By its number in [`Layout::images`].
    Pixels(usize),
    Svg(Rc<Document>),
}

pub struct Layout<'a> {
    pub document: &'a Document,
    pub styles: &'a Styles,
    pub book: Around<'a>,
    pub view: (f64, f64),
    pub images: Vec<(String, Image)>,
    svgs: HashMap<String, Rc<Document>>,
    units: HashMap<usize, Rc<Units>>,
    stacks: HashMap<usize, Rc<Stack>>,
    /// The narrowest and widest that the inside of an element gets.
    widths: HashMap<usize, (f64, f64)>,
}

impl<'a> Layout<'a> {
    pub fn new(
        document: &'a Document,
        styles: &'a Styles,
        book: Around<'a>,
        view: (f64, f64),
    ) -> Self {
        Self {
            document,
            styles,
            book,
            view,
            images: Vec::new(),
            svgs: HashMap::new(),
            units: HashMap::new(),
            stacks: HashMap::new(),
            widths: HashMap::new(),
        }
    }

    /// The whole page.
    ///
    /// Of a document that flows it is one that is as high as it has to be, for [`crate::pages`].
    pub fn page(&mut self) -> Result<Fragment, PaintError> {
        let (width, height) = self.view;
        let mut page = Fragment {
            node: None,
            style: Rc::new(Style::default()),
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            pieces: Vec::new(),
        };
        if self.styles[0].is_none() {
            return Ok(page);
        }
        let mut root = self.block(0, width, Some(height))?;
        root.fragment.rect.y += root.top.sum();
        let (x, y) = (root.fragment.rect.x, root.fragment.rect.y);
        page.pieces.push(Piece::Block(root.fragment));
        for free in root.free {
            let free = Free {
                x: free.x + x,
                y: free.y + y,
                ..free
            };
            let placed = self.free(&free, page.rect)?;
            page.pieces.push(Piece::Block(placed));
        }
        Ok(page)
    }

    fn style(&self, node: usize) -> Rc<Style> {
        self.styles[node].clone().unwrap_or_default()
    }

    fn name(&self, node: usize) -> &'a str {
        self.document.element(node).map_or("", |one| &one.name)
    }

    fn unsupported(&self, node: usize, what: impl Into<String>) -> PaintError {
        PaintError::Unsupported {
            what: what.into(),
            element: self.document.tag(node),
        }
    }

    fn is_replaced(&self, node: usize) -> bool {
        matches!(self.name(node), "img" | "svg")
    }

    fn is_block(&self, node: usize) -> bool {
        let style = self.style(node);
        style.position != Position::Absolute
            && matches!(style.display, Display::Block | Display::ListItem)
    }

    fn is_atom(&self, node: usize) -> bool {
        self.is_replaced(node) || self.style(node).display == Display::InlineBlock
    }

    /// Whether an element that is in a line has a block in it.
    fn has_block(&self, node: usize) -> bool {
        self.children_of(node).iter().any(|&child| {
            self.is_block(child)
                || self.document.element(child).is_some()
                    && self.style(child).position != Position::Absolute
                    && !self.is_atom(child)
                    && self.has_block(child)
        })
    }

    /// The children that are there.
    fn children_of(&self, node: usize) -> Vec<usize> {
        let all = self.document.nodes[node].children.iter().copied();
        all.filter(|&child| self.styles[child].is_some()).collect()
    }

    fn is_blank(&self, node: usize) -> bool {
        let keeps = self.style(node).white_space.keeps_spaces();
        match &self.document.nodes[node].kind {
            Kind::Text(text) => !keeps && text.chars().all(is_space),
            Kind::Element(_) => self.style(node).position == Position::Absolute,
        }
    }

    fn children(&self, node: usize) -> Result<Vec<Child>, PaintError> {
        let mut all = Vec::new();
        let mut line = Vec::new();
        self.gather(node, &mut all, &mut line)?;
        self.end_line(&mut all, &mut line);
        Ok(all)
    }

    fn gather(
        &self,
        node: usize,
        all: &mut Vec<Child>,
        line: &mut Vec<usize>,
    ) -> Result<(), PaintError> {
        for child in self.children_of(node) {
            if self.document.element(child).is_none() {
                line.push(child);
                continue;
            }
            let (name, style) = (self.name(child), self.style(child));
            let sound = name == "audio" && self.document.nodes[child].children.is_empty();
            if UNDRAWN.contains(&name) || sound {
                return Err(self.unsupported(child, "the element"));
            }
            if self.is_block(child) {
                self.end_line(all, line);
                all.push(Child::Block(child));
            } else if style.position != Position::Absolute
                && !self.is_atom(child)
                && self.has_block(child)
            {
                // A browser cuts such an element in two around the block, which only shows if it has
                // a look of its own.
                let plain = Style::default();
                let looks = style.background_color != plain.background_color
                    || style.border() != [0.0; 4]
                    || style.padding(0.0) != [0.0; 4]
                    || style.margin() != plain.margin()
                    || style.opacity < 1.0
                    || style.is_positioned();
                if looks {
                    return Err(self.unsupported(child, "a block in an element with its own look"));
                }
                self.gather(child, all, line)?;
            } else {
                line.push(child);
            }
        }
        Ok(())
    }

    fn end_line(&self, all: &mut Vec<Child>, line: &mut Vec<usize>) {
        let line = std::mem::take(line);
        if line.iter().all(|&one| self.is_blank(one)) {
            let free = line.into_iter();
            let free = free.filter(|&one| self.document.element(one).is_some());
            all.extend(free.map(Child::Free));
        } else {
            all.push(Child::Lines(line));
        }
    }

    /// A box in the flow of a page, in one that is `width` wide. Its `y` is where it starts without its
    /// margin at the top.
    fn block(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
    ) -> Result<Placed, PaintError> {
        let style = self.style(node);
        let [_, right, _, left] = style.margin();
        let edges = Edges::of(&style, width);
        let of = |margin: Auto| margin.map_or(0.0, |margin| margin.of(width));

        let replaced = match self.is_replaced(node) {
            true => Some(self.replaced(node, width, height, width)?),
            false => None,
        };
        let own = replaced
            .map(|(width, _)| width)
            .or(style.width.map(|own| edges.inside(&style, own.of(width))));
        let fill = width - of(left) - of(right) - edges.wide();
        let inside = self.limit_width(&style, &edges, own.unwrap_or(fill), width);
        // What is left goes into the margins that are `auto`.
        let rest = width - inside - edges.wide() - of(left) - of(right);
        let x = match (left, right) {
            (None, None) => (rest / 2.0).max(0.0),
            (None, Some(_)) => rest.max(0.0),
            _ => of(left),
        };
        let (margin_top, margin_bottom) = (of(style.margin_top), of(style.margin_bottom));

        // Its margins stay in it if something is between them and those of its children.
        let apart = style.clips()
            || node == 0
            || self.is_replaced(node)
            || style.display == Display::InlineBlock;
        let own = self.own_height(&style, &edges, height);
        let own = replaced.map(|(_, height)| height).or(own);
        let least = style.min_height.is_none_or(|least| least.value == 0.0);
        let collapse = (
            !apart && edges.top() == 0.0,
            !apart && edges.bottom() == 0.0 && own.is_none() && least,
        );
        let mut content = match replaced {
            Some(size) => self.picture(node, size, &edges)?,
            None => self.content(node, inside, own, &edges, collapse)?,
        };
        if style.display == Display::ListItem {
            self.mark(node, &edges, &mut content)?;
        }
        let tall = own.unwrap_or(content.height);
        let tall = self.limit_height(&style, &edges, tall, height);
        let empty = content.empty && !apart && tall == 0.0 && edges.high() == 0.0;

        let mut rect = Rect {
            x,
            y: 0.0,
            width: inside + edges.wide(),
            height: tall + edges.high(),
        };
        if style.position == Position::Relative {
            let (x, y) = moved(&style, width, height);
            rect.x += x;
            rect.y += y;
        }
        let free = std::mem::take(&mut content.free);
        let mut fragment = Fragment {
            node: Some(node),
            style: Rc::clone(&style),
            rect,
            pieces: content.pieces,
        };
        let free = self.settle(&mut fragment, &edges, free)?;
        Ok(Placed {
            fragment,
            top: Margin::of(margin_top).and(content.top),
            bottom: Margin::of(margin_bottom).and(content.bottom),
            empty,
            first: content.first,
            baseline: content.baseline,
            free,
        })
    }

    /// The number of a part of a list, as text.
    fn number(&self, node: usize, kind: ListStyle) -> String {
        let is_part = |&one: &usize| self.style(one).display == Display::ListItem;
        let value = |one: usize, name: &str| {
            let element = self.document.element(one)?;
            element.get(name)?.trim().parse::<i64>().ok()
        };
        let mut number = 1;
        if let Some(list) = self.document.nodes[node].parent {
            let parts: Vec<usize> = self.children_of(list).into_iter().filter(is_part).collect();
            let back = self.document.element(list);
            let back = back.is_some_and(|list| list.get("reversed").is_some());
            let step = if back { -1 } else { 1 };
            let first = if back { parts.len() as i64 } else { 1 };
            number = value(list, "start").unwrap_or(first) - step;
            for part in parts {
                number = value(part, "value").unwrap_or(number.saturating_add(step));
                if part == node {
                    break;
                }
            }
        }
        format!("{}. ", counted(number, kind))
    }

    /// Puts the marker of a part of a list next to its first line.
    fn mark(
        &mut self,
        node: usize,
        edges: &Edges,
        content: &mut Content,
    ) -> Result<(), PaintError> {
        let style = self.style(node);
        let kind = style.list_style;
        if kind == ListStyle::None {
            return Ok(());
        }
        if style.list_place == ListPlace::Inside {
            return match self.children(node)?.first() {
                Some(Child::Lines(_)) => Ok(()),
                _ => Err(self.unsupported(node, "a marker inside of a list with no line")),
            };
        }
        let metrics = self.metrics(node)?;
        let (above, below) = leaded(&style, metrics);
        let baseline = *content.first.get_or_insert(edges.top() + above);
        if content.empty {
            content.empty = false;
            content.height = above + below;
        }
        if matches!(
            kind,
            ListStyle::Disc | ListStyle::Circle | ListStyle::Square
        ) {
            // The sizes are those of Chromium.
            let part = (metrics.ascent * 2.0 / 3.0).floor();
            let side = ((part + 1.0) / 2.0).floor();
            let rect = Rect {
                x: edges.left() - part - 8.0,
                y: baseline - metrics.ascent + (3.0 * (metrics.ascent - part) / 2.0).floor(),
                width: side,
                height: side,
            };
            content.pieces.insert(0, Piece::Dot(style, kind, rect));
            return Ok(());
        }
        let units = self.shaped(vec![Unit::Text(node, self.number(node, kind))])?;
        let letters = units.iter().filter_map(|unit| match unit {
            Unit::Letters(letters) => Some(letters),
            _ => None,
        });
        // It is at the start, so that it is on the page of the first line.
        let mut marker = Vec::new();
        let mut x = edges.left() - letters.clone().map(|one| one.width).sum::<f64>();
        for one in letters {
            self.write(node, one, (x, baseline), &mut marker);
            x += one.width;
        }
        // It is not a part of the text of the book.
        for piece in &mut marker {
            if let Piece::Text(text) = piece {
                text.words.clear();
            }
        }
        content.pieces.splice(0..0, marker);
        Ok(())
    }

    /// Places what is free in a box that it is placed from, and gives back what is for one around it.
    fn settle(
        &mut self,
        fragment: &mut Fragment,
        edges: &Edges,
        free: Vec<Free>,
    ) -> Result<Vec<Free>, PaintError> {
        let style = Rc::clone(&fragment.style);
        if !style.is_positioned() && style.transform.is_empty() {
            if let (Some(node), Some(_), true) = (fragment.node, free.first(), style.opacity < 1.0)
            {
                return Err(self.unsupported(node, "`opacity` around an absolute position"));
            }
            return Ok(free);
        }
        let [top, right, bottom, left] = edges.border;
        let area = Rect {
            x: left,
            y: top,
            width: fragment.rect.width - left - right,
            height: fragment.rect.height - top - bottom,
        };
        for free in free {
            let placed = self.free(&free, area)?;
            fragment.pieces.push(Piece::Block(placed));
        }
        Ok(Vec::new())
    }

    /// An element with an absolute position in `area`.
    fn free(&mut self, free: &Free, area: Rect) -> Result<Fragment, PaintError> {
        let node = free.node;
        let style = self.style(node);
        let edges = Edges::of(&style, area.width);
        let [top, right, bottom, left] =
            style.margin().map(|one| one.map(|one| one.of(area.width)));
        let place = |side: Auto, whole: f64| side.map(|side| side.of(whole));
        let from_left = place(style.left, area.width);
        let from_right = place(style.right, area.width);
        let from_top = place(style.top, area.height);
        let from_bottom = place(style.bottom, area.height);
        let height = Some(area.height);
        let margins = left.unwrap_or(0.0) + right.unwrap_or(0.0);
        let sides = from_left.unwrap_or(0.0) + from_right.unwrap_or(0.0);
        let room = (area.width - sides - margins).max(0.0);

        let replaced = match self.is_replaced(node) {
            true => Some(self.replaced(node, area.width, height, room)?),
            false => None,
        };
        let own = style
            .width
            .map(|own| edges.inside(&style, own.of(area.width)));
        let own = replaced.map(|(width, _)| width).or(own);
        let margins = left.unwrap_or(0.0) + right.unwrap_or(0.0) + edges.wide();
        let inside = match (own, from_left, from_right) {
            (Some(own), ..) => own,
            (None, Some(left), Some(right)) => (area.width - left - right - margins).max(0.0),
            _ => {
                let start = match (from_left, from_right) {
                    (None, None) => free.x - area.x,
                    _ => from_left.or(from_right).unwrap_or(0.0),
                };
                let (least, most) = self.inside_widths(node)?;
                most.min((area.width - start - margins).max(least))
            }
        };
        let inside = self.limit_width(&style, &edges, inside, area.width);

        let own = self.own_height(&style, &edges, height);
        let own = replaced.map(|(_, height)| height).or(own);
        let margins = top.unwrap_or(0.0) + bottom.unwrap_or(0.0) + edges.high();
        let between = match (from_top, from_bottom) {
            (Some(top), Some(bottom)) => Some((area.height - top - bottom - margins).max(0.0)),
            _ => None,
        };
        let own = own.or(between);
        let mut content = match replaced {
            Some(size) => self.picture(node, size, &edges)?,
            None => self.content(node, inside, own, &edges, (false, false))?,
        };
        let tall = own.unwrap_or(content.height);
        let tall = self.limit_height(&style, &edges, tall, height);

        let (width, height) = (inside + edges.wide(), tall + edges.high());
        // Along one side: from the start, from the end, and how the rest is shared.
        let along = |start: Auto2, end: Auto2, margins: (Auto2, Auto2), whole: f64, size: f64| {
            let (before, after) = (margins.0.unwrap_or(0.0), margins.1.unwrap_or(0.0));
            match (start, end) {
                (Some(start), Some(end)) => {
                    let rest = whole - start - end - size - before - after;
                    Some(match margins {
                        (None, None) => start + rest / 2.0,
                        (None, Some(_)) => start + rest,
                        _ => start + before,
                    })
                }
                (Some(start), None) => Some(start + before),
                (None, Some(end)) => Some(whole - end - after - size),
                (None, None) => None,
            }
        };
        let x = along(from_left, from_right, (left, right), area.width, width);
        let y = along(from_top, from_bottom, (top, bottom), area.height, height);
        let rect = Rect {
            x: x.map_or(free.x + left.unwrap_or(0.0), |x| area.x + x),
            y: y.map_or(free.y + top.unwrap_or(0.0), |y| area.y + y),
            width,
            height,
        };
        let inner = std::mem::take(&mut content.free);
        let mut fragment = Fragment {
            node: Some(node),
            style,
            rect,
            pieces: content.pieces,
        };
        self.settle(&mut fragment, &edges, inner)?;
        Ok(fragment)
    }

    /// A box in a line of text, with its margins as part of its height.
    fn atom(&mut self, node: usize, width: f64, height: Option<f64>) -> Result<Placed, PaintError> {
        let style = self.style(node);
        let edges = Edges::of(&style, width);
        let replaced = match self.is_replaced(node) {
            true => Some(self.replaced(node, width, height, width)?),
            false => None,
        };
        let [top, right, bottom, left] = style
            .margin()
            .map(|one| one.map_or(0.0, |one| one.of(width)));
        let own = style.width.map(|own| edges.inside(&style, own.of(width)));
        let inside = match replaced.map(|(width, _)| width).or(own) {
            Some(own) => own,
            None => {
                let (least, most) = self.inside_widths(node)?;
                most.min((width - left - right - edges.wide()).max(least))
            }
        };
        let inside = self.limit_width(&style, &edges, inside, width);
        let own = self.own_height(&style, &edges, height);
        let own = replaced.map(|(_, height)| height).or(own);
        let mut content = match replaced {
            Some(size) => self.picture(node, size, &edges)?,
            None => self.content(node, inside, own, &edges, (false, false))?,
        };
        let tall = own.unwrap_or(content.height);
        let tall = self.limit_height(&style, &edges, tall, height);
        let inner = std::mem::take(&mut content.free);
        let mut fragment = Fragment {
            node: Some(node),
            style: Rc::clone(&style),
            rect: Rect {
                x: left,
                y: top,
                width: inside + edges.wide(),
                height: tall + edges.high(),
            },
            pieces: content.pieces,
        };
        if style.position == Position::Relative {
            let (x, y) = moved(&style, width, height);
            fragment.rect.x += x;
            fragment.rect.y += y;
        }
        let whole = top + tall + edges.high() + bottom;
        let baseline = content.baseline.filter(|_| !style.clips());
        let free = self.settle(&mut fragment, &edges, inner)?;
        Ok(Placed {
            fragment,
            top: Margin::of(right),
            bottom: Margin::of(whole),
            empty: false,
            first: None,
            baseline: baseline.map(|baseline| top + baseline),
            free,
        })
    }

    fn own_height(&self, style: &Style, edges: &Edges, around: Option<f64>) -> Option<f64> {
        let own = resolve(style.height, around)?;
        Some(match style.box_sizing {
            BoxSizing::Content => own,
            BoxSizing::Border => (own - edges.high()).max(0.0),
        })
    }

    fn limit_width(&self, style: &Style, edges: &Edges, width: f64, around: f64) -> f64 {
        let of = |side: Auto| side.map(|side| edges.inside(style, side.of(around)));
        let most = of(style.max_width).unwrap_or(f64::INFINITY);
        width.min(most).max(of(style.min_width).unwrap_or(0.0))
    }

    fn limit_height(&self, style: &Style, edges: &Edges, height: f64, around: Option<f64>) -> f64 {
        let less = match style.box_sizing {
            BoxSizing::Content => 0.0,
            BoxSizing::Border => edges.high(),
        };
        let of = |side| resolve(side, around).map(|side| (side - less).max(0.0));
        let most = of(style.max_height).unwrap_or(f64::INFINITY);
        height.min(most).max(of(style.min_height).unwrap_or(0.0))
    }

    /// Everything in a box whose inside is `width` wide. `collapse` is whether the margins of the first
    /// and last box in it go outside of it.
    fn content(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
        edges: &Edges,
        collapse: (bool, bool),
    ) -> Result<Content, PaintError> {
        let style = self.style(node);
        if style.clips() && style.is_round() {
            return Err(self.unsupported(node, "`border-radius` with `overflow`"));
        }
        let (left, top) = (edges.left(), edges.top());
        let mut out = Content {
            empty: true,
            ..Content::default()
        };
        let mut y = 0.0;
        let mut margin = Margin::default();
        for child in self.children(node)? {
            match child {
                Child::Block(child) => {
                    let mut placed = self.block(child, width, height)?;
                    let start = margin.and(placed.top);
                    if placed.empty {
                        margin = start.and(placed.bottom);
                    } else {
                        if out.empty && collapse.0 {
                            out.top = start;
                        } else {
                            y += start.sum();
                        }
                        out.empty = false;
                        margin = placed.bottom;
                    }
                    placed.fragment.rect.x += left;
                    placed.fragment.rect.y += top + y;
                    let rect = placed.fragment.rect;
                    out.free.extend(placed.free.into_iter().map(|free| Free {
                        x: free.x + rect.x,
                        y: free.y + rect.y,
                        ..free
                    }));
                    if let Some(first) = placed.first {
                        out.first.get_or_insert(rect.y + first);
                    }
                    if let Some(baseline) = placed.baseline {
                        out.baseline = Some(rect.y + baseline);
                    }
                    if !placed.empty {
                        // Not from `rect`, which `position: relative` moves.
                        y += rect.height;
                    }
                    out.pieces.push(Piece::Block(placed.fragment));
                }
                Child::Free(node) => out.free.push(Free {
                    node,
                    x: left,
                    y: top
                        + y
                        + if out.empty && collapse.0 {
                            0.0
                        } else {
                            margin.sum()
                        },
                }),
                Child::Lines(nodes) => {
                    let start = if out.empty && collapse.0 {
                        0.0
                    } else {
                        margin.sum()
                    };
                    let lines = self.lines(node, &nodes, width, height, (left, top + y + start))?;
                    out.free.extend(lines.free);
                    if lines.height == 0.0 {
                        continue;
                    }
                    if out.empty && collapse.0 {
                        out.top = margin;
                    }
                    y += start + lines.height;
                    margin = Margin::default();
                    out.empty = false;
                    out.pieces.extend(lines.pieces);
                    out.first = out.first.or(lines.first);
                    out.baseline = lines.baseline.or(out.baseline);
                }
            }
        }
        if out.empty && collapse.0 {
            out.top = margin;
        } else if collapse.1 {
            out.bottom = margin;
        } else {
            y += margin.sum();
        }
        out.height = y.max(0.0);
        Ok(out)
    }

    fn stack(&mut self, node: usize) -> Result<Rc<Stack>, PaintError> {
        if let Some(stack) = self.stacks.get(&node) {
            return Ok(Rc::clone(stack));
        }
        let (style, kind) = (self.style(node), self.text_kind(node));
        let stack = self
            .book
            .fonts
            .stack(&style, kind, self.book.faces, self.book.files)?;
        let stack = Rc::new(stack);
        self.stacks.insert(node, Rc::clone(&stack));
        Ok(stack)
    }

    fn text_kind(&self, node: usize) -> TextKind<'a> {
        let around = std::iter::successors(Some(node), |&at| self.document.nodes[at].parent);
        let mut around = around.filter_map(|at| self.document.element(at));
        let language = around.find_map(|one| one.get("lang").or_else(|| one.get("xml:lang")));
        TextKind {
            language: language.unwrap_or(self.book.language),
            flows: self.book.flows,
        }
    }

    /// Takes the texts and elements of lines apart, in the lines of `container`.
    fn units(&mut self, container: usize, nodes: &[usize]) -> Result<Rc<Units>, PaintError> {
        let first = nodes.first().copied().unwrap_or(container);
        if let Some(units) = self.units.get(&first) {
            return Ok(Rc::clone(units));
        }
        let mut units = Vec::new();
        let style = self.style(container);
        let parent = self.document.nodes[container].children.first();
        let is_first = parent.is_some_and(|&start| start <= first)
            && !self
                .children_of(container)
                .iter()
                .any(|&one| one < first && !self.is_blank(one));
        if style.display == Display::ListItem && style.list_place == ListPlace::Inside && is_first {
            // shortcut: a dot of the font, while Chromium draws one that is a little larger.
            let text = match style.list_style {
                ListStyle::Disc => "\u{2022} ".to_owned(),
                ListStyle::Circle => "\u{25E6} ".to_owned(),
                ListStyle::Square => "\u{25AA} ".to_owned(),
                kind => self.number(container, kind),
            };
            units.push(Unit::Text(container, text));
        }
        // Not only left out later: a font can have another shape for a letter after a space.
        let mut space = true;
        for &node in nodes {
            self.take_apart(container, node, &mut units, &mut space)?;
        }
        let units = self.shaped(units)?;
        let units = Rc::new(Units {
            breaks: self.breaks(&units),
            all: units,
        });
        self.units.insert(first, Rc::clone(&units));
        Ok(units)
    }

    /// `space` is whether a space would be left out, as after another one or at the start of a line.
    fn take_apart(
        &mut self,
        container: usize,
        node: usize,
        units: &mut Vec<Unit>,
        space: &mut bool,
    ) -> Result<(), PaintError> {
        if let Kind::Text(text) = &self.document.nodes[node].kind {
            let parent = self.document.nodes[node].parent.unwrap_or(container);
            return self.letters(parent, text, units, space);
        }
        let (name, style) = (self.name(node), self.style(node));
        if UNDRAWN.contains(&name) {
            return Err(self.unsupported(node, "the element"));
        }
        if style.position == Position::Absolute {
            units.push(Unit::Free(node));
        } else if name == "br" {
            units.push(Unit::Break);
            *space = true;
        } else if self.is_atom(node) {
            units.push(Unit::Atom(node));
            *space = false;
        } else {
            let (x, y) = moved(&style, 0.0, None);
            if style.position == Position::Relative && (x, y) != (0.0, 0.0) {
                return Err(self.unsupported(node, "`position: relative` in a line"));
            }
            units.push(Unit::Open(node));
            for child in self.children_of(node) {
                self.take_apart(container, child, units, space)?;
            }
            units.push(Unit::Close(node));
        }
        Ok(())
    }

    fn letters(
        &mut self,
        node: usize,
        text: &str,
        units: &mut Vec<Unit>,
        space: &mut bool,
    ) -> Result<(), PaintError> {
        let style = self.style(node);
        let kept = style.white_space;
        let text = transformed(text, style.text_transform);
        for (number, line) in text.split('\n').enumerate() {
            if number > 0 && kept.keeps_lines() {
                units.push(Unit::Break);
                *space = true;
            }
            let mut out = String::new();
            if number > 0 && !kept.keeps_lines() && !*space {
                out.push(' ');
                *space = true;
            }
            for letter in line.chars() {
                match letter {
                    _ if is_space(letter) && !kept.keeps_spaces() => {
                        if !*space {
                            out.push(' ');
                        }
                        *space = true;
                    }
                    // shortcut: 8 spaces and not up to the next stop, do that when a book has one.
                    '\t' => out.push_str("        "),
                    '\r' => {}
                    _ => {
                        out.push(letter);
                        *space = false;
                    }
                }
            }
            if !out.is_empty() {
                units.push(Unit::Text(node, out));
            }
        }
        Ok(())
    }

    /// Finds the glyphs for all texts. Those that look the same are one text also if an element starts or
    /// ends between them, as letters move closer together there too.
    fn shaped(&mut self, units: Vec<Unit>) -> Result<Vec<Unit>, PaintError> {
        let mut out = Vec::with_capacity(units.len());
        let mut units = units.into_iter().peekable();
        while let Some(unit) = units.next() {
            let Unit::Text(first, mut text) = unit else {
                out.push(unit);
                continue;
            };
            // Where each element with a text starts in it, and what else is between them.
            let mut nodes = vec![(0, first)];
            let mut edges = Vec::new();
            while let Some(next) = units.next_if(|next| match next {
                Unit::Text(node, _) => self.looks_same(first, *node),
                Unit::Open(node) => self.side(*node, 0.0, true) == 0.0,
                Unit::Close(node) => self.side(*node, 0.0, false) == 0.0,
                _ => false,
            }) {
                match next {
                    Unit::Text(node, more) => {
                        nodes.push((text.len(), node));
                        text.push_str(&more);
                    }
                    edge => edges.push((text.len(), edge)),
                }
            }
            let mut edges = edges.into_iter().peekable();
            for (at, letters) in self.shape(&text, &nodes)? {
                while let Some((_, edge)) = edges.next_if(|&(place, _)| place <= at) {
                    out.push(edge);
                }
                out.push(Unit::Letters(letters));
            }
            out.extend(edges.map(|(_, edge)| edge));
        }
        Ok(out)
    }

    fn looks_same(&self, one: usize, other: usize) -> bool {
        let (a, b) = (self.style(one), self.style(other));
        one == other
            || a.font_family == b.font_family
                && a.font_size == b.font_size
                && a.font_weight == b.font_weight
                && a.font_style == b.font_style
                && a.letter_spacing == b.letter_spacing
                && a.word_spacing == b.word_spacing
                && a.white_space == b.white_space
                && self.text_kind(one) == self.text_kind(other)
    }

    /// The letters of a text with their places in it. `nodes` are the elements that parts of it are in.
    fn shape(
        &mut self,
        text: &str,
        nodes: &[(usize, usize)],
    ) -> Result<Vec<(usize, Letters)>, PaintError> {
        let node_at = |at: usize| {
            let before = nodes.iter().rev().find(|(start, _)| *start <= at);
            before.map_or(0, |&(_, node)| node)
        };
        let node = node_at(0);
        let style = self.style(node);
        let style = &*style;
        let mut out = Vec::with_capacity(text.len());
        let stack = self.stack(node)?;
        let mut runs: Vec<(usize, Arc<Face>)> = Vec::new();
        for (at, letter) in text.char_indices() {
            let last = runs.last().map(|(_, face)| face);
            let face = match last {
                Some(last) if joins(letter) => Arc::clone(last),
                _ => {
                    let found = stack.iter().find(|face| face.has(letter));
                    let blank = letter.is_whitespace() || letter.is_control() || joins(letter);
                    match found {
                        Some(found) => Arc::clone(found),
                        None if blank => Arc::clone(last.unwrap_or(&stack[0])),
                        None => {
                            let kind = self.text_kind(node);
                            let other = self.book.fonts.other(letter, style, kind);
                            other.ok_or_else(|| {
                                PaintError::Font(format!(
                                    "no font has `{letter}` (U+{:04X}) in {}",
                                    u32::from(letter),
                                    self.document.tag(node_at(at))
                                ))
                            })?
                        }
                    }
                }
            };
            if last.is_none_or(|last| !Arc::ptr_eq(last, &face)) {
                runs.push((at, face));
            }
        }

        let spacing = style.letter_spacing.value;
        for (number, (start, face)) in runs.iter().enumerate() {
            let end = runs.get(number + 1).map_or(text.len(), |(start, _)| *start);
            let run = &text[*start..end];
            let glyphs = face.shape(run, style.em(), spacing == 0.0)?;
            let mut glyphs = glyphs.iter().peekable();
            while let Some(first) = glyphs.next() {
                let mut width = first.advance;
                let mut placed = vec![(first.id, first.x, -first.y)];
                while let Some(more) = glyphs.next_if(|one| one.at == first.at) {
                    placed.push((more.id, width + more.x, -more.y));
                    width += more.advance;
                }
                let end = glyphs.peek().map_or(run.len(), |next| next.at);
                let letters = run.get(first.at..end).unwrap_or_default();
                if placed.iter().any(|&(glyph, ..)| face.is_drawing(glyph)) {
                    let node = node_at(*start + first.at);
                    return Err(self.unsupported(node, format!("`{letters}` in colors")));
                }
                if letters == " " || letters == "\u{A0}" {
                    width += style.word_spacing.value;
                }
                let mut hyphen = None;
                if letters == "\u{AD}" {
                    let dash = face.shape("-", style.em(), false)?;
                    placed = dash.iter().map(|one| (one.id, one.x, -one.y)).collect();
                    hyphen = Some(dash.iter().map(|one| one.advance).sum());
                }
                let one = Letters {
                    node: node_at(*start + first.at),
                    face: Arc::clone(face),
                    glyphs: placed,
                    width: if hyphen.is_some() {
                        0.0
                    } else {
                        width + spacing
                    },
                    text: letters.to_owned(),
                    space: letters == " " && !style.white_space.keeps_spaces(),
                    hyphen,
                };
                out.push((*start + first.at, one));
            }
        }
        Ok(out)
    }

    /// Where the rules of Unicode let a line end, for each unit.
    fn breaks(&self, units: &[Unit]) -> Vec<bool> {
        let mut text = String::new();
        // Where each unit starts, and the element that says how its text is broken.
        let mut places: Vec<Option<(usize, usize)>> = Vec::with_capacity(units.len());
        for unit in units {
            let (part, node) = match unit {
                Unit::Letters(letters) => (letters.text.as_str(), letters.node),
                // What stands for an object in a text.
                Unit::Atom(node) => ("\u{FFFC}", self.document.nodes[*node].parent.unwrap_or(0)),
                Unit::Break => ("\n", 0),
                Unit::Open(_) | Unit::Close(_) | Unit::Free(_) | Unit::Text(..) => {
                    places.push(None);
                    continue;
                }
            };
            places.push(Some((text.len(), node)));
            text.push_str(part);
        }
        let mut found: Vec<((WordBreak, LineBreak), Vec<usize>)> = Vec::new();
        let mut last = None;
        let mut out = Vec::with_capacity(units.len());
        for place in places {
            let Some((at, node)) = place else {
                out.push(false);
                continue;
            };
            // What is before a place decides about it.
            let style = self.style(last.replace(node).unwrap_or(node));
            let key = (style.word_break, style.line_break);
            if !found.iter().any(|(one, _)| *one == key) {
                found.push((key, line_ends(&text, key)));
            }
            let ends = found.iter().find(|(one, _)| *one == key);
            out.push(at > 0 && ends.is_some_and(|(_, ends)| ends.binary_search(&at).is_ok()));
        }
        out
    }

    /// Whether a line can end before the unit at `at`.
    fn can_break(&self, units: &Units, at: usize) -> bool {
        let Units { all: units, breaks } = units;
        // An element starts and ends together with what is in it.
        let mut before = units[..at].iter().rev();
        let before = match units[at] {
            Unit::Close(_) | Unit::Free(_) | Unit::Break => return false,
            _ => before.find(|unit| !matches!(unit, Unit::Close(_) | Unit::Free(_))),
        };
        let mut after = units[at..].iter().enumerate();
        let after = after.find(|(_, unit)| !matches!(unit, Unit::Open(_) | Unit::Free(_)));
        let Some((_, after)) = after.filter(|&(more, _)| breaks[at + more]) else {
            return false;
        };
        let wraps = |node: usize| self.style(node).white_space.wraps();
        match (before, after) {
            (Some(Unit::Letters(before)), Unit::Letters(after)) => {
                wraps(before.node)
                    && (before.node == after.node || before.space || wraps(after.node))
            }
            (Some(Unit::Letters(letters)), Unit::Atom(_))
            | (Some(Unit::Atom(_)), Unit::Letters(letters)) => wraps(letters.node),
            (Some(Unit::Atom(first)), Unit::Atom(_)) => {
                let around = self.document.nodes[*first].parent;
                around.is_none_or(wraps)
            }
            _ => false,
        }
    }

    /// The width of an edge of an element in a line.
    fn side(&self, node: usize, width: f64, left: bool) -> f64 {
        let style = self.style(node);
        let edges = Edges::of(&style, width);
        let of = |margin: Auto| margin.map_or(0.0, |margin| margin.of(width));
        match left {
            true => edges.left() + of(style.margin_left),
            false => edges.right() + of(style.margin_right),
        }
    }

    /// The texts and elements in `nodes` as lines. `place` is where the first one starts.
    fn lines(
        &mut self,
        container: usize,
        nodes: &[usize],
        width: f64,
        height: Option<f64>,
        place: (f64, f64),
    ) -> Result<Content, PaintError> {
        let units = self.units(container, nodes)?;
        let style = self.style(container);
        let mut atoms = HashMap::new();
        for unit in &units.all {
            if let Unit::Atom(node) = *unit {
                atoms.insert(node, self.atom(node, width, height)?);
            }
        }
        let wide = |unit: &Unit| match unit {
            Unit::Open(node) => self.side(*node, width, true),
            Unit::Close(node) => self.side(*node, width, false),
            Unit::Letters(letters) => letters.width,
            // `atom` puts its margin on the right in `top`.
            Unit::Atom(node) => atoms.get(node).map_or(0.0, |atom| {
                let left = self.style(*node).margin_left;
                let left = left.map_or(0.0, |left| left.of(width));
                left + atom.fragment.rect.width + atom.top.sum()
            }),
            Unit::Break | Unit::Free(_) | Unit::Text(..) => 0.0,
        };
        let sizes: Vec<f64> = units.all.iter().map(wide).collect();

        let mut out = Content::default();
        let mut open: Vec<usize> = Vec::new();
        let mut start = 0;
        let mut y = 0.0;
        while start < units.all.len() {
            let indent = if start == 0 {
                style.text_indent.of(width)
            } else {
                0.0
            };
            let (end, forced) = self.line_end(&units, &sizes, start, width - indent);
            let line = Row {
                container,
                units: &units.all[start..end],
                sizes: &sizes[start..end],
                width,
                indent,
                last: forced || end == units.all.len(),
                place: (place.0, place.1 + y),
            };
            y += self.row(&line, &mut atoms, &mut open, &mut out)?;
            start = end;
        }
        out.height = y;
        Ok(out)
    }

    /// Where the line that starts at `start` ends, and whether that is with a `br`.
    fn line_end(&self, lines: &Units, sizes: &[f64], start: usize, width: f64) -> (usize, bool) {
        let units = &lines.all;
        let mut wide = 0.0;
        let mut last = None;
        let mut has_letters = false;
        for at in start..units.len() {
            if matches!(units[at], Unit::Break) {
                return (at + 1, true);
            }
            let is_space = matches!(&units[at], Unit::Letters(letters) if letters.space);
            if is_space && !has_letters {
                continue;
            }
            if at > start && has_letters && self.can_break(lines, at) {
                if wide > width + TINY {
                    return (at, false);
                }
                let hyphen = match &units[at - 1] {
                    Unit::Letters(letters) => letters.hyphen.unwrap_or(0.0),
                    _ => 0.0,
                };
                if wide + hyphen <= width + TINY {
                    last = Some(at);
                }
            }
            if wide + sizes[at] > width + TINY && !is_space && sizes[at] > 0.0 {
                if let Some(last) = last {
                    return (last, false);
                }
                if let Unit::Letters(letters) = &units[at]
                    && has_letters
                    && breaks_words(&self.style(letters.node))
                    && self.style(letters.node).white_space.wraps()
                {
                    return (at, false);
                }
            }
            has_letters |= matches!(units[at], Unit::Letters(_) | Unit::Atom(_));
            wide += sizes[at];
        }
        (units.len(), false)
    }

    fn heights(&mut self, container: usize, node: usize) -> Result<(Height, Metrics), PaintError> {
        let style = self.style(node);
        let metrics = self.metrics(node)?;
        let (ascent, descent) = leaded(&style, metrics);
        if node == container {
            let shift = 0.0;
            return Ok((
                Height {
                    shift,
                    ascent,
                    descent,
                },
                metrics,
            ));
        }
        let parent = self.document.nodes[node].parent.unwrap_or(container);
        let (around, outer) = self.heights(container, parent)?;
        let em = self.style(parent).em();
        let shift = match style.vertical_align {
            VerticalAlign::Baseline => 0.0,
            // What Chromium has for these, as fonts often say something odd.
            VerticalAlign::Sub => -(em / 5.0 + 1.0),
            VerticalAlign::Super => em / 3.0 + 1.0,
            VerticalAlign::Middle => outer.x_height / 2.0 - (ascent - descent) / 2.0,
            VerticalAlign::TextTop => outer.ascent - ascent,
            VerticalAlign::TextBottom => descent - outer.descent,
            VerticalAlign::By(length) => length.of(line_height(&style, metrics)),
            VerticalAlign::Top | VerticalAlign::Bottom => {
                return Err(self.unsupported(node, "`vertical-align: top` or `bottom` of a text"));
            }
        };
        Ok((
            Height {
                shift: around.shift + shift,
                ascent,
                descent,
            },
            metrics,
        ))
    }

    fn metrics(&mut self, node: usize) -> Result<Metrics, PaintError> {
        let size = self.style(node).em();
        Ok(self.stack(node)?[0].metrics(size))
    }

    /// Puts one line in its place, and gives its height.
    fn row(
        &mut self,
        row: &Row,
        atoms: &mut HashMap<usize, Placed>,
        open: &mut Vec<usize>,
        out: &mut Content,
    ) -> Result<f64, PaintError> {
        let is_shown = |unit: &Unit| match unit {
            Unit::Letters(letters) => !letters.space,
            Unit::Atom(_) => true,
            _ => false,
        };
        let first = row.units.iter().position(is_shown);
        let last = row.units.iter().rposition(is_shown);
        let broken = matches!(row.units.last(), Some(Unit::Break));
        // Spaces at the start and end of a line are not there.
        let is_there = |at: usize| match (&row.units[at], first, last) {
            (Unit::Letters(_), Some(first), Some(last)) => (first..=last).contains(&at),
            (Unit::Letters(_), ..) => false,
            _ => true,
        };
        // A soft hyphen is only there where a word is broken.
        let hyphen = last
            .filter(|_| !row.last)
            .and_then(|at| match &row.units[at] {
                Unit::Letters(letters) => letters.hyphen,
                _ => None,
            });
        let sizes = row.sizes.iter().enumerate();
        let used: f64 = sizes
            .map(|(at, size)| if is_there(at) { *size } else { 0.0 })
            .sum::<f64>()
            + hyphen.unwrap_or(0.0);
        let style = self.style(row.container);
        let rest = row.width - row.indent - used;
        // What a line that is justified gets wider after.
        let shown = (0..row.units.len()).filter(|&at| is_there(at));
        let mut letters = shown.filter_map(|at| match &row.units[at] {
            Unit::Letters(one) => Some((at, one.text.as_str())),
            Unit::Atom(_) => Some((at, "")),
            _ => None,
        });
        let mut gaps = HashSet::new();
        let mut before = letters.next();
        for next in letters {
            let is_wide = |text: &str| text.chars().next().is_some_and(is_wide);
            gaps.extend(before.and_then(|(at, text)| {
                (is_gap(text) || is_wide(text) || is_wide(next.1)).then_some(at)
            }));
            before = Some(next);
        }
        let align = match (style.text_align_last, style.text_align) {
            (Some(align), _) if row.last => align,
            (None, TextAlign::Justify) if row.last => TextAlign::Start,
            (_, align) => align,
        };
        let mut gap = 0.0;
        let mut x = row.indent
            + match align {
                TextAlign::Start | TextAlign::Left => 0.0,
                TextAlign::Center => (rest / 2.0).max(0.0),
                TextAlign::Right | TextAlign::End => rest.max(0.0),
                TextAlign::Justify => {
                    if !gaps.is_empty() && rest > 0.0 {
                        gap = rest / gaps.len() as f64;
                    }
                    0.0
                }
            };

        // A line with nothing in it has no height, but what is free still gets its place from it.
        let has_edges = row
            .units
            .iter()
            .zip(row.sizes)
            .any(|(unit, &size)| matches!(unit, Unit::Open(_) | Unit::Close(_)) && size != 0.0);
        let is_real = first.is_some() || broken || has_edges;
        let (strut, _) = self.heights(row.container, row.container)?;
        let (mut top, mut bottom) = (strut.ascent, strut.descent);
        let mut high = |height: Height| {
            top = top.max(height.shift + height.ascent);
            bottom = bottom.max(height.descent - height.shift);
        };
        let mut edge: Vec<(usize, f64)> = Vec::new();
        for (at, unit) in row.units.iter().enumerate() {
            match unit {
                Unit::Letters(letters) if is_there(at) => {
                    let (height, primary) = self.heights(row.container, letters.node)?;
                    high(height);
                    let style = self.style(letters.node);
                    let own = letters.face.metrics(style.em());
                    if style.line_height == LineHeight::Normal && own != primary {
                        let (ascent, descent) = leaded(&style, own);
                        high(Height {
                            ascent,
                            descent,
                            ..height
                        });
                    }
                }
                Unit::Open(node) if row.sizes[at] != 0.0 => {
                    high(self.heights(row.container, *node)?.0);
                }
                Unit::Atom(node) => {
                    let Some(atom) = atoms.get(node) else {
                        continue;
                    };
                    let whole = atom.bottom.sum();
                    let ascent = atom.baseline.unwrap_or(whole);
                    let parent = self.document.nodes[*node].parent.unwrap_or(row.container);
                    let (around, outer) = self.heights(row.container, parent)?;
                    let em = self.style(parent).em();
                    let style = self.style(*node);
                    let shift = match style.vertical_align {
                        VerticalAlign::Baseline => 0.0,
                        VerticalAlign::Sub => -(em / 5.0 + 1.0),
                        VerticalAlign::Super => em / 3.0 + 1.0,
                        VerticalAlign::Middle => outer.x_height / 2.0 + whole / 2.0 - ascent,
                        VerticalAlign::TextTop => outer.ascent - ascent,
                        VerticalAlign::TextBottom => whole - ascent - outer.descent,
                        VerticalAlign::By(length) => {
                            let metrics = self.metrics(*node)?;
                            length.of(line_height(&style, metrics))
                        }
                        VerticalAlign::Top | VerticalAlign::Bottom => {
                            edge.push((*node, whole));
                            continue;
                        }
                    };
                    let height = Height {
                        shift: around.shift + shift,
                        ascent,
                        descent: whole - ascent,
                    };
                    high(height);
                    edge.push((*node, height.shift));
                }
                _ => {}
            }
        }
        // Those that are at an edge of the line only make it higher if they do not fit.
        for &(node, whole) in &edge {
            match self.style(node).vertical_align {
                VerticalAlign::Top => bottom = bottom.max(whole - top),
                VerticalAlign::Bottom => top = top.max(whole - bottom),
                _ => {}
            }
        }
        let edge: HashMap<usize, f64> = edge.into_iter().collect();

        let baseline = row.place.1 + top;
        let mut back = Vec::new();
        let mut front: Vec<Piece> = Vec::new();
        // Where each element that is open started, and whether that was in this line.
        let mut started: Vec<(usize, f64, bool)> =
            open.iter().map(|&node| (node, x, false)).collect();
        for (at, unit) in row.units.iter().enumerate() {
            match unit {
                Unit::Open(node) => {
                    let margin = self.style(*node).margin_left;
                    let margin = margin.map_or(0.0, |margin| margin.of(row.width));
                    started.push((*node, x + margin, true));
                    open.push(*node);
                    x += row.sizes[at];
                }
                Unit::Close(node) => {
                    x += row.sizes[at];
                    let margin = self.style(*node).margin_right;
                    let margin = margin.map_or(0.0, |margin| margin.of(row.width));
                    open.pop();
                    if let Some((node, start, first)) = started.pop() {
                        let sides = (first, true);
                        let span = (start, x - margin);
                        back.push(self.behind(row, node, span, baseline, sides)?);
                    }
                }
                Unit::Letters(letters)
                    if is_there(at)
                        && (letters.hyphen.is_none() || hyphen.is_some() && last == Some(at)) =>
                {
                    let (height, _) = self.heights(row.container, letters.node)?;
                    let place = (row.place.0 + x, baseline - height.shift);
                    self.write(row.container, letters, place, &mut front);
                    x += letters.width;
                    if gaps.contains(&at) {
                        x += gap;
                    }
                }
                Unit::Atom(node) => {
                    let Some(atom) = atoms.remove(node) else {
                        continue;
                    };
                    let whole = atom.bottom.sum();
                    let above = match self.style(*node).vertical_align {
                        VerticalAlign::Top => top,
                        VerticalAlign::Bottom => whole - bottom,
                        _ => {
                            let shift = edge.get(node).copied().unwrap_or(0.0);
                            shift + atom.baseline.unwrap_or(whole)
                        }
                    };
                    let mut fragment = atom.fragment;
                    if self.opacity(row.container, *node) < 1.0 {
                        return Err(self.unsupported(*node, "`opacity` of a line around"));
                    }
                    fragment.rect.x += row.place.0 + x;
                    fragment.rect.y += baseline - above;
                    out.free.extend(atom.free.into_iter().map(|free| Free {
                        x: free.x + fragment.rect.x,
                        y: free.y + fragment.rect.y,
                        ..free
                    }));
                    front.push(Piece::Atom(fragment));
                    x += row.sizes[at];
                    if gaps.contains(&at) {
                        x += gap;
                    }
                }
                Unit::Free(node) => {
                    // A block would start on the next line.
                    out.free.push(Free {
                        node: *node,
                        x: row.place.0 + x,
                        y: row.place.1,
                    });
                }
                Unit::Letters(_) | Unit::Break | Unit::Text(..) => {}
            }
        }
        for (node, start, first) in started.into_iter().rev() {
            back.push(self.behind(row, node, (start, x), baseline, (first, false))?);
        }
        if !is_real {
            return Ok(0.0);
        }
        let above = row.place.1;
        out.pieces.push(Piece::Line(above, above + top + bottom));
        // The outer elements are behind the inner ones, which end first.
        out.pieces.extend(back.into_iter().rev().flatten());
        out.pieces.extend(front);
        out.first.get_or_insert(baseline);
        out.baseline = Some(baseline);
        Ok(top + bottom)
    }

    /// The background and borders of an element in a line.
    fn behind(
        &mut self,
        row: &Row,
        node: usize,
        (start, end): (f64, f64),
        baseline: f64,
        (first, last): (bool, bool),
    ) -> Result<Option<Piece>, PaintError> {
        let style = self.style(node);
        let edges = Edges::of(&style, row.width);
        if style.rgba(style.background_color)[3] == 0 && edges.border == [0.0; 4] {
            return Ok(None);
        }
        let (height, metrics) = self.heights(row.container, node)?;
        let rect = Rect {
            x: row.place.0 + start,
            y: baseline - height.shift - metrics.ascent - edges.top(),
            width: end - start,
            height: metrics.ascent + metrics.descent + edges.high(),
        };
        let mut border = edges.border;
        if !last {
            border[1] = 0.0;
        }
        if !first {
            border[3] = 0.0;
        }
        Ok(Some(Piece::Inline(style, rect, border)))
    }

    /// Of all elements around `node` that are in the same line.
    fn opacity(&self, container: usize, node: usize) -> f64 {
        let mut opacity = 1.0;
        let mut around = self.document.nodes[node].parent;
        while let Some(one) = around.filter(|&one| one != container) {
            opacity *= self.style(one).opacity;
            around = self.document.nodes[one].parent;
        }
        opacity
    }

    /// The lines that go with a text, which all elements around it can say.
    fn decorations(&self, node: usize, face: &Face, size: f64) -> Vec<(Line, [u8; 4])> {
        let mut all = Vec::new();
        let mut around = Some(node);
        while let Some(one) = around {
            let style = self.style(one);
            let [under, over, through] = style.text_decoration;
            let color = style.rgba(style.color);
            if under {
                all.push((face.underline(size), color));
            }
            if over {
                let line = face.underline(size);
                let top = -face.metrics(size).ascent;
                all.push((Line { top, ..line }, color));
            }
            if through {
                all.push((face.strike(size), color));
            }
            if style.position == Position::Absolute || style.display == Display::InlineBlock {
                break;
            }
            around = self.document.nodes[one].parent;
        }
        all
    }

    /// Adds letters to the text before them, or as a new one.
    fn write(&self, container: usize, letters: &Letters, place: (f64, f64), out: &mut Vec<Piece>) {
        let (x, baseline) = place;
        let style = self.style(letters.node);
        let fits = |piece: &Piece| {
            matches!(piece, Piece::Text(text) if Rc::ptr_eq(&text.style, &style)
                && Arc::ptr_eq(&text.face, &letters.face)
                && text.baseline == baseline)
        };
        if !out.last().is_some_and(fits) {
            let size = style.em();
            let own = if container == letters.node {
                1.0
            } else {
                style.opacity
            };
            out.push(Piece::Text(Text {
                face: Arc::clone(&letters.face),
                size,
                glyphs: Vec::new(),
                x,
                width: 0.0,
                baseline,
                metrics: letters.face.metrics(size),
                lines: self.decorations(letters.node, &letters.face, size),
                words: Vec::new(),
                opacity: own * self.opacity(container, letters.node),
                style,
            }));
        }
        let Some(Piece::Text(text)) = out.last_mut() else {
            return;
        };
        let glyphs = letters.glyphs.iter();
        text.glyphs
            .extend(glyphs.map(|&(id, left, down)| (id, x + left, baseline + down)));
        let end = x + letters.width;
        if letters.text.chars().all(char::is_whitespace) {
            text.words.push(Word {
                text: String::new(),
                x: end,
                width: 0.0,
            });
        } else if let Some(word) = text.words.last_mut() {
            if word.text.is_empty() {
                // A space can be wider than its letter in a justified line.
                word.x = x;
            }
            word.text.push_str(&letters.text);
            word.width = end - word.x;
        } else {
            text.words.push(Word {
                text: letters.text.clone(),
                x,
                width: letters.width,
            });
        }
        text.width = end - text.x;
    }

    /// The narrowest and widest that the inside of a box gets.
    fn inside_widths(&mut self, node: usize) -> Result<(f64, f64), PaintError> {
        if let Some(&widths) = self.widths.get(&node) {
            return Ok(widths);
        }
        let mut widths: (f64, f64) = (0.0, 0.0);
        for child in self.children(node)? {
            let (least, most) = match child {
                Child::Free(_) => continue,
                Child::Block(child) => self.outside_widths(child)?,
                Child::Lines(nodes) => self.line_widths(node, &nodes)?,
            };
            widths = (widths.0.max(least), widths.1.max(most));
        }
        self.widths.insert(node, widths);
        Ok(widths)
    }

    fn outside_widths(&mut self, node: usize) -> Result<(f64, f64), PaintError> {
        let style = self.style(node);
        let edges = Edges::of(&style, 0.0);
        // A part of a width that is not known yet is nothing.
        let fixed = |side: Auto| side.and_then(|side| resolve(Some(side), None));
        let own = fixed(style.width).map(|own| edges.inside(&style, own));
        let (least, most) = match own {
            Some(own) => (own, own),
            None if self.is_replaced(node) => {
                let (width, _) = self.replaced(node, f64::INFINITY, None, f64::INFINITY)?;
                (width, width)
            }
            None => self.inside_widths(node)?,
        };
        let of = |side: Auto| fixed(side).map(|side| edges.inside(&style, side));
        let limit = |width: f64| {
            let most = of(style.max_width).unwrap_or(f64::INFINITY);
            width.min(most).max(of(style.min_width).unwrap_or(0.0))
        };
        let margins: f64 = [style.margin_left, style.margin_right]
            .into_iter()
            .filter_map(fixed)
            .sum();
        let around = margins + edges.wide();
        Ok((limit(least) + around, limit(most) + around))
    }

    fn line_widths(&mut self, container: usize, nodes: &[usize]) -> Result<(f64, f64), PaintError> {
        let units = self.units(container, nodes)?;
        let (mut least, mut most) = (0.0_f64, 0.0_f64);
        // The width of the line and of its last part that cannot be broken, with and without the spaces
        // at their end.
        let (mut line, mut part, mut spaces) = (0.0, 0.0, 0.0);
        for at in 0..units.all.len() {
            let size = match &units.all[at] {
                Unit::Open(node) => self.side(*node, 0.0, true),
                Unit::Close(node) => self.side(*node, 0.0, false),
                Unit::Letters(letters) if letters.space => {
                    if line > 0.0 {
                        spaces += letters.width;
                    }
                    continue;
                }
                Unit::Letters(letters) => letters.width,
                Unit::Atom(node) => {
                    let (narrow, wide) = self.outside_widths(*node)?;
                    least = least.max(narrow);
                    wide
                }
                Unit::Break => {
                    most = most.max(line);
                    least = least.max(part);
                    (line, part, spaces) = (0.0, 0.0, 0.0);
                    continue;
                }
                Unit::Free(_) | Unit::Text(..) => continue,
            };
            if at > 0 && self.can_break(&units, at) {
                least = least.max(part);
                part = 0.0;
            } else {
                part += spaces;
            }
            line += spaces + size;
            spaces = 0.0;
            if !matches!(units.all[at], Unit::Atom(_)) {
                part += size;
            }
        }
        Ok((least.max(part), most.max(line)))
    }

    fn image(&mut self, node: usize, link: &str) -> Result<Source, PaintError> {
        let link = link.trim();
        if link.is_empty() {
            return Err(self.unsupported(node, "an image without an address"));
        }
        let missing = || PaintError::File(format!("the image {link} cannot be read"));
        // A `data:` link has all of its data in the name.
        let is_known = |path: &str| path == link && link.starts_with("data:");
        if let Some(at) = self.images.iter().position(|(path, _)| is_known(path)) {
            return Ok(Source::Pixels(at));
        }
        let file = open(self.book.files, self.book.path, link).ok_or_else(missing)?;
        if let Some(at) = self.images.iter().position(|(path, _)| *path == file.path) {
            return Ok(Source::Pixels(at));
        }
        if let Some(found) = self.svgs.get(&file.path) {
            return Ok(Source::Svg(Rc::clone(found)));
        }
        if svg::is_svg(&file.data) {
            let found = Rc::new(Document::read(&String::from_utf8_lossy(&file.data))?);
            self.svgs.insert(file.path, Rc::clone(&found));
            return Ok(Source::Svg(found));
        }
        let image = codec::open_bytes(file.data).map_err(|error| PaintError::Image {
            path: file.path.clone(),
            error,
        })?;
        self.images.push((file.path, image));
        Ok(Source::Pixels(self.images.len() - 1))
    }

    /// The width and height that an image has without any rules, and their ratio.
    fn natural(&mut self, node: usize) -> Result<(Auto2, Auto2, Auto2), PaintError> {
        let Some(element) = self.document.element(node) else {
            return Ok((None, None, None));
        };
        if element.name == "img" {
            let link = element.get("src").unwrap_or_default();
            return Ok(match self.image(node, link)? {
                Source::Pixels(at) => {
                    let (width, height) = self.size(at);
                    (Some(width), Some(height), Some(width / height))
                }
                Source::Svg(found) => svg::natural(&found),
            });
        }
        let ratio = view_box(element.get("viewBox")).map(|[_, _, width, height]| width / height);
        Ok((None, None, ratio))
    }

    fn size(&self, image: usize) -> (f64, f64) {
        let (width, height) = self.images[image].1.size();
        (f64::from(width), f64::from(height))
    }

    /// The width and height of the inside of an image. `room` is how wide it can be on the outside, which
    /// an SVG without a size is.
    fn replaced(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
        room: f64,
    ) -> Result<(f64, f64), PaintError> {
        let style = self.style(node);
        let around = if width.is_finite() { width } else { 0.0 };
        let edges = Edges::of(&style, around);
        let (natural_width, natural_height, ratio) = self.natural(node)?;
        let own_width = resolve(style.width, width.is_finite().then_some(width))
            .map(|own| edges.inside(&style, own));
        let own_height = self.own_height(&style, &edges, height);
        let by_ratio = |other: f64, times: f64| other * times;
        let mut wide = own_width
            .or(own_height
                .zip(ratio)
                .map(|(high, ratio)| by_ratio(high, ratio)))
            .or(natural_width)
            .unwrap_or(match (ratio, room.is_finite()) {
                (Some(_), true) => (room - edges.wide()).max(0.0),
                _ => 300.0,
            });
        let mut high = own_height
            .or(ratio.map(|ratio| wide / ratio))
            .or(natural_height)
            .unwrap_or(150.0);
        let limited = self.limit_width(&style, &edges, wide, around);
        if limited != wide {
            wide = limited;
            if let (None, Some(ratio)) = (own_height, ratio) {
                high = wide / ratio;
            }
        }
        let limited = self.limit_height(&style, &edges, high, height);
        if limited != high {
            high = limited;
            if let (None, Some(ratio)) = (own_width, ratio) {
                let less = self.limit_width(&style, &edges, high * ratio, around);
                wide = less.min(wide.max(less));
            }
        }
        if self.book.flows && room.is_finite() && wide > 0.0 && high > 0.0 {
            // Nobody could see what does not fit on a page.
            let mut high_around = edges.high();
            if !self.is_block(node) {
                // The line that it is in goes below it.
                let parent = self.document.nodes[node].parent.unwrap_or(0);
                let (_, below) = leaded(&self.style(parent), self.metrics(parent)?);
                high_around += below.max(0.0);
            }
            let most = (room - edges.wide(), self.view.1 - high_around);
            let times = (most.0 / wide).min(most.1 / high).clamp(0.0, 1.0);
            (wide, high) = (wide * times, high * times);
        }
        Ok((wide, high))
    }

    /// What is in an `img` or `svg`.
    fn picture(
        &mut self,
        node: usize,
        (width, height): (f64, f64),
        edges: &Edges,
    ) -> Result<Content, PaintError> {
        if self.style(node).is_round() {
            return Err(self.unsupported(node, "`border-radius` of an image"));
        }
        let area = Rect {
            x: edges.left(),
            y: edges.top(),
            width,
            height,
        };
        let mut pieces = Vec::new();
        if let Some(element) = self.document.element(node) {
            if element.name == "img" {
                let link = element.get("src").unwrap_or_default();
                let fit = self.style(node).object_fit;
                match self.image(node, link)? {
                    Source::Pixels(image) => {
                        let rect = fitted(self.size(image), area, fit);
                        let clip = (fit != ObjectFit::Fill).then_some(area);
                        pieces.push(Piece::Picture(Picture { image, rect, clip }));
                    }
                    Source::Svg(found) => {
                        let rect = fitted(svg::size_of(&found), area, fit);
                        let size = (rect.width, rect.height);
                        let drawing = Svg::new(&found, 0, size, "", link)?;
                        pieces.push(Piece::Svg(Rc::new(drawing), rect, area));
                    }
                }
            } else if !self.is_only_images(node)? {
                let size = (width, height);
                let (css, path) = (self.book.css, self.book.path);
                let drawing = Svg::new(self.document, node, size, css, path)?;
                pieces.push(Piece::Svg(Rc::new(drawing), area, area));
            } else {
                let align = element.get("preserveAspectRatio");
                let view = view_box(element.get("viewBox"));
                let map = Map::new(view, align, area);
                self.drawing(node, map, area, &mut pieces)?;
            }
        }
        Ok(Content {
            pieces,
            height,
            ..Content::default()
        })
    }

    /// Whether an `svg` has nothing but images with pixels, which books put around a page. Those keep
    /// their pixels, see `paint::draw`.
    fn is_only_images(&mut self, node: usize) -> Result<bool, PaintError> {
        for child in self.children_of(node) {
            let Some(element) = self.document.element(child) else {
                continue;
            };
            let look = [
                "clip-path",
                "filter",
                "mask",
                "opacity",
                "style",
                "transform",
            ];
            let is_plain = match element.name.as_str() {
                "title" | "desc" | "metadata" => true,
                _ if look.iter().any(|name| element.get(name).is_some()) => false,
                "g" | "a" => self.is_only_images(child)?,
                "image" => {
                    let link = element.link().unwrap_or_default();
                    matches!(self.image(child, link)?, Source::Pixels(_))
                }
                _ => false,
            };
            if !is_plain {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The images in an `svg` that has nothing else, see [`Self::is_only_images`].
    fn drawing(
        &mut self,
        node: usize,
        map: Map,
        area: Rect,
        pieces: &mut Vec<Piece>,
    ) -> Result<(), PaintError> {
        for child in self.children_of(node) {
            let Some(element) = self.document.element(child) else {
                continue;
            };
            match element.name.as_str() {
                "g" | "a" => self.drawing(child, map, area, pieces)?,
                "image" => {
                    let link = element.link().unwrap_or_default();
                    let Source::Pixels(image) = self.image(child, link)? else {
                        continue;
                    };
                    let (width, height) = self.size(image);
                    let size = |name: &str, whole: f64, first: f64| {
                        let found = element.get(name).and_then(|text| number(text, whole));
                        found.unwrap_or(first)
                    };
                    let (whole_x, whole_y) = map.inside;
                    let own = Rect {
                        x: size("x", whole_x, 0.0),
                        y: size("y", whole_y, 0.0),
                        width: size("width", whole_x, width),
                        height: size("height", whole_y, height),
                    };
                    let own = map.place(own);
                    let view = Some([0.0, 0.0, width, height]);
                    let fit = Map::new(view, element.get("preserveAspectRatio"), own);
                    let rect = fit.place(Rect {
                        x: 0.0,
                        y: 0.0,
                        width,
                        height,
                    });
                    pieces.push(Piece::Picture(Picture {
                        image,
                        rect,
                        clip: Some(area),
                    }));
                }
                _ => {}
            }
        }
        Ok(())
    }
}

type Auto2 = Option<f64>;

/// One line of text and what it needs.
struct Row<'a> {
    container: usize,
    units: &'a [Unit],
    sizes: &'a [f64],
    width: f64,
    indent: f64,
    /// Whether it is the end of a paragraph, which is not justified.
    last: bool,
    place: (f64, f64),
}

/// The space between the outside of a box and what is in it.
struct Edges {
    border: [f64; 4],
    padding: [f64; 4],
}

impl Edges {
    fn of(style: &Style, width: f64) -> Self {
        Self {
            border: style.border(),
            padding: style.padding(width),
        }
    }

    fn top(&self) -> f64 {
        self.border[0] + self.padding[0]
    }

    fn right(&self) -> f64 {
        self.border[1] + self.padding[1]
    }

    fn bottom(&self) -> f64 {
        self.border[2] + self.padding[2]
    }

    fn left(&self) -> f64 {
        self.border[3] + self.padding[3]
    }

    fn wide(&self) -> f64 {
        self.left() + self.right()
    }

    fn high(&self) -> f64 {
        self.top() + self.bottom()
    }

    /// The width of the inside, for one that a rule says.
    fn inside(&self, style: &Style, width: f64) -> f64 {
        match style.box_sizing {
            BoxSizing::Content => width,
            BoxSizing::Border => (width - self.wide()).max(0.0),
        }
    }
}

/// How the numbers in an `svg` become places on the page.
#[derive(Clone, Copy)]
struct Map {
    from: (f64, f64),
    times: (f64, f64),
    to: (f64, f64),
    inside: (f64, f64),
}

impl Map {
    fn new(view: Option<[f64; 4]>, align: Option<&str>, area: Rect) -> Self {
        let Some([x, y, width, height]) = view else {
            return Self {
                from: (0.0, 0.0),
                times: (1.0, 1.0),
                to: (area.x, area.y),
                inside: (area.width, area.height),
            };
        };
        let align = align.unwrap_or("xMidYMid meet");
        let all = (area.width / width, area.height / height);
        let times = if align.contains("none") {
            all
        } else {
            let one = match align.contains("slice") {
                true => all.0.max(all.1),
                false => all.0.min(all.1),
            };
            (one, one)
        };
        let part = |least: &str, most: &str| {
            if align.contains(least) {
                0.0
            } else if align.contains(most) {
                1.0
            } else {
                0.5
            }
        };
        Self {
            from: (x, y),
            times,
            to: (
                area.x + (area.width - width * times.0) * part("xMin", "xMax"),
                area.y + (area.height - height * times.1) * part("YMin", "YMax"),
            ),
            inside: (width, height),
        }
    }

    fn place(&self, rect: Rect) -> Rect {
        Rect {
            x: self.to.0 + (rect.x - self.from.0) * self.times.0,
            y: self.to.1 + (rect.y - self.from.1) * self.times.1,
            width: rect.width * self.times.0,
            height: rect.height * self.times.1,
        }
    }
}

fn fitted((width, height): (f64, f64), area: Rect, fit: ObjectFit) -> Rect {
    let (x, y) = (area.width / width, area.height / height);
    let times = match fit {
        ObjectFit::Fill => return area,
        ObjectFit::Contain => x.min(y),
        ObjectFit::Cover => x.max(y),
        ObjectFit::None => 1.0,
        ObjectFit::ScaleDown => x.min(y).min(1.0),
    };
    middle(area, width * times, height * times)
}

fn middle(area: Rect, width: f64, height: f64) -> Rect {
    Rect {
        x: area.x + (area.width - width) / 2.0,
        y: area.y + (area.height - height) / 2.0,
        width,
        height,
    }
}

pub fn view_box(text: Option<&str>) -> Option<[f64; 4]> {
    let parts = text?.split([' ', ',', '\n', '\t', '\r']);
    let parts = parts.filter(|part| !part.is_empty());
    let all: Vec<f64> = parts.map(str::parse).collect::<Result<_, _>>().ok()?;
    let all = <[f64; 4]>::try_from(all).ok()?;
    let is_valid = all.iter().all(|one| one.is_finite()) && all[2] > 0.0 && all[3] > 0.0;
    is_valid.then_some(all)
}

/// A number in an attribute, which can be a part of `whole`.
fn number(text: &str, whole: f64) -> Option<f64> {
    let text = text.trim();
    let found = match text.strip_suffix('%') {
        Some(part) => part.trim().parse::<f64>().ok()? / 100.0 * whole,
        None => text.trim_end_matches("px").trim().parse().ok()?,
    };
    Some(found).filter(|found: &f64| found.is_finite())
}

/// A size, or none for a part of something that has none.
fn resolve(size: Auto, whole: Option<f64>) -> Option<f64> {
    let size = size?;
    match (size.unit, whole) {
        (crate::style::Unit::Percent, None) => None,
        _ => Some(size.of(whole.unwrap_or(0.0))),
    }
}

/// How far `position: relative` moves a box.
fn moved(style: &Style, width: f64, height: Option<f64>) -> (f64, f64) {
    let x = style.left.map(|left| left.of(width));
    let x = x.or(style.right.map(|right| -right.of(width)));
    let y = resolve(style.top, height);
    let y = y.or(resolve(style.bottom, height).map(|bottom| -bottom));
    (x.unwrap_or(0.0), y.unwrap_or(0.0))
}

fn line_height(style: &Style, metrics: Metrics) -> f64 {
    match style.line_height {
        LineHeight::Normal => metrics.ascent + metrics.descent + metrics.gap,
        LineHeight::Times(times) => times * style.em(),
        LineHeight::Is(length) => length.value,
    }
}

/// How high a line is above and below the baseline. Chromium also rounds half of what is added.
fn leaded(style: &Style, metrics: Metrics) -> (f64, f64) {
    let height = line_height(style, metrics);
    let half = (height - metrics.ascent - metrics.descent) / 2.0;
    let ascent = metrics.ascent + half.floor();
    (ascent, height - ascent)
}

/// The white space of CSS, which `&nbsp;` is not.
fn is_space(letter: char) -> bool {
    matches!(letter, ' ' | '\t' | '\n' | '\r' | '\u{C}')
}

/// What gets wider in a line that is justified.
fn is_gap(text: &str) -> bool {
    text == " " || text == "\u{A0}"
}

/// Whether a character is drawn with the one before it.
fn joins(letter: char) -> bool {
    matches!(
        u32::from(letter),
        0x300..=0x36F | 0x200C | 0x200D | 0x20D0..=0x20FF | 0x3099 | 0x309A | 0xFE00..=0xFE0F | 0xE0100..=0xE01EF
    )
}

/// Whether a character is as wide as it is high, and can be next to the end of a line.
fn is_wide(letter: char) -> bool {
    matches!(
        u32::from(letter),
        0x1100..=0x11FF | 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF01..=0xFF60 | 0x20000..=0x3FFFF
    )
}

/// Whether a line can end in a word that is wider than it.
fn breaks_words(style: &Style) -> bool {
    style.overflow_wrap != OverflowWrap::Normal || style.word_break == WordBreak::BreakWord
}

/// Every place in a text where a line can end, by its byte.
fn line_ends(text: &str, (word, line): (WordBreak, LineBreak)) -> Vec<usize> {
    let mut options = LineBreakOptions::default();
    options.strictness = Some(match line {
        LineBreak::Auto | LineBreak::Strict => LineBreakStrictness::Strict,
        LineBreak::Normal => LineBreakStrictness::Normal,
        LineBreak::Loose => LineBreakStrictness::Loose,
        LineBreak::Anywhere => LineBreakStrictness::Anywhere,
    });
    options.word_option = Some(match word {
        WordBreak::Normal | WordBreak::BreakWord => LineBreakWordOption::Normal,
        WordBreak::BreakAll => LineBreakWordOption::BreakAll,
        WordBreak::KeepAll => LineBreakWordOption::KeepAll,
    });
    // shortcut: text in Thai, Khmer and such is only broken at spaces, as that needs a dictionary.
    let segmenter = LineSegmenter::new_for_non_complex_scripts(options);
    segmenter.segment_str(text).collect()
}

/// A number as the marker of a list has it.
fn counted(number: i64, kind: ListStyle) -> String {
    let letters = |first: u8| {
        let mut rest = number;
        let mut out = Vec::new();
        while rest > 0 {
            out.push(char::from(first + ((rest - 1) % 26) as u8));
            rest = (rest - 1) / 26;
        }
        out.iter().rev().collect::<String>()
    };
    let roman = || {
        let parts = [
            (1000, "m"),
            (900, "cm"),
            (500, "d"),
            (400, "cd"),
            (100, "c"),
            (90, "xc"),
            (50, "l"),
            (40, "xl"),
            (10, "x"),
            (9, "ix"),
            (5, "v"),
            (4, "iv"),
            (1, "i"),
        ];
        let mut rest = number;
        let mut out = String::new();
        for (value, text) in parts {
            while rest >= value {
                out.push_str(text);
                rest -= value;
            }
        }
        out
    };
    match kind {
        ListStyle::LowerAlpha | ListStyle::LowerLatin if number > 0 => letters(b'a'),
        ListStyle::UpperAlpha | ListStyle::UpperLatin if number > 0 => letters(b'A'),
        ListStyle::LowerRoman if (1..4000).contains(&number) => roman(),
        ListStyle::UpperRoman if (1..4000).contains(&number) => roman().to_uppercase(),
        ListStyle::DecimalZero => format!("{number:02}"),
        _ => number.to_string(),
    }
}

fn transformed(text: &str, how: TextTransform) -> String {
    match how {
        TextTransform::None => text.to_owned(),
        TextTransform::Uppercase => text.to_uppercase(),
        TextTransform::Lowercase => text.to_lowercase(),
        TextTransform::Capitalize => {
            let mut out = String::with_capacity(text.len());
            let mut inside = false;
            for letter in text.chars() {
                match letter.is_alphanumeric() && !inside {
                    true => out.extend(letter.to_uppercase()),
                    false => out.push(letter),
                }
                inside = letter.is_alphanumeric() || (inside && matches!(letter, '\'' | '’'));
            }
            out
        }
    }
}

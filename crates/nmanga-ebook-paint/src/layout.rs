//! Finds a place for each box, line of text and image, as CSS 2.1 says.
//!
//! All sizes are in CSS pixels, and each place is from the corner of the box around it.

mod columns;
mod flex;
mod sticky;
pub mod table;

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use icu_locale_core::{LanguageIdentifier, langid};
use icu_properties::CodePointMapData;
use icu_properties::props::{GeneralCategory, VerticalOrientation};
use icu_segmenter::LineSegmenter;
use icu_segmenter::options::{LineBreakOptions, LineBreakStrictness, LineBreakWordOption};
use unicode_bidi::{BidiInfo, Level};

use crate::css::FontFace;
use crate::doc::{Document, Kind};
use crate::font::{Face, Fonts, Glyph, Line, Metrics, Stack, Stand, TextKind};
use crate::pages::Rooms;
use crate::paint::BgMap;
use crate::pixels::{Drawn, Images, Loaded};
use crate::style::{
    Auto, BasicShape, BgBox, BgImage, BoxDecorationBreak, BoxSizing, Caps, Case, Clear, Color,
    Display, Float, Hyphens, Length, LineBreak, LineHeight, LineStyle, ListPlace, ListStyle,
    ObjectFit, OverflowWrap, Position, RubyAlign, RubyOverhang, RubyPosition, Say, SkipInk, Style,
    Styles, TabSize, TextAlign, TextAutospace, TextCombine, TextOrientation, TextSpacingTrim,
    TextWrapMode, TextWrapStyle, UnicodeBidi, Unit as LengthUnit, VerticalAlign, WhiteSpace,
    WordBreak, WritingMode, px,
};
use crate::svg::{self, Svg};
use crate::{Files, PaintError, open};
use table::{Tables, is_table};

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
    pub look: Look,
    pub pieces: Vec<Piece>,
}

/// What a box looks like that its style does not say.
#[derive(Debug, Clone, Default)]
pub struct Look {
    // Few boxes have these, and boxes in each other need room on the stack.
    pub slice: Option<Box<Slice>>,
    pub legend: Option<Box<Legend>>,
}

/// What a `<legend>` does with the border of the `<fieldset>` that it is on.
#[derive(Debug, Clone, Copy)]
pub struct Legend {
    /// How far the border and the background start from the top and end from the bottom.
    pub less: (f64, f64),
    /// Where there is no border.
    pub gap: Rect,
}

/// Which part of a box is on this page. What is behind it goes on from one page to the next.
#[derive(Debug, Clone, Copy)]
pub struct Slice {
    /// How much of it is on the pages before.
    pub above: f64,
    /// Of all of it.
    pub height: f64,
    /// Its borders at the top and the bottom.
    pub border: (f64, f64),
}

impl Fragment {
    pub fn is_float(&self) -> bool {
        self.style.float != Float::None
    }
}

#[derive(Clone)]
pub enum Piece {
    Block(Fragment),
    /// A box in a line of text.
    Atom(Fragment),
    /// The background and borders of an element in a line of text.
    /// The fourth field is the cumulative horizontal background offset for sliced wrapped inlines.
    Inline(Rc<Style>, Rect, [f64; 4], f64),
    /// A border that is for the cells on both sides of it. It is on both pages if one ends there.
    Edge(Rc<Style>, Rect, [f64; 4]),
    Text(Text),
    Picture(Picture),
    /// An SVG that has more in it than images, in a place and cut off at another one.
    Svg(Rc<Svg>, Rect, Rect),
    /// A box whose lines go another way than those around it, in its place.
    Turned(Rect, Fragment),
    /// What is in front of a part of a list.
    Dot(Rc<Style>, ListStyle, Rect),
    /// Disclosure triangle for `<summary>` inside `<details>` (`true` = open/down, `false` = closed/right).
    Triangle(Rc<Style>, Rect, bool),
    /// The next pieces up to another one of these or a block are in a line, from its top to its bottom. Its
    /// middle is without the notes next to it.
    Line(f64, f64, f64),
}

/// Letters of one element with the same font, in one line.
#[derive(Clone)]
pub struct Text {
    pub style: Rc<Style>,
    pub face: Arc<Face>,
    pub size: f64,
    pub stand: Stand,
    /// The number of each glyph and where its baseline starts.
    pub glyphs: Vec<(u32, f64, f64)>,
    pub x: f64,
    pub width: f64,
    pub baseline: f64,
    pub metrics: Metrics,
    pub lines: Vec<(Line, [u8; 4])>,
    pub words: Vec<Word>,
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
    /// Which part of its own size is before that place, which is more than 0 if `flex` or `grid` has it in
    /// the middle or at the end.
    share: (f64, f64),
}

impl Free {
    /// The same for the box around the one that it is in, which has that one at `x` and `y`.
    fn from(self, x: f64, y: f64) -> Self {
        Self {
            x: self.x + x,
            y: self.y + y,
            ..self
        }
    }
}

/// Where the text of a line is, and the middle of the line.
#[derive(Debug, Clone, Copy)]
struct Baseline {
    y: f64,
    middle: f64,
}

impl Baseline {
    fn down(self, by: f64) -> Self {
        Self {
            y: self.y + by,
            middle: self.middle + by,
        }
    }
}

/// Tracks per-inline state across wrapped lines within a single block container.
#[derive(Default)]
struct RowState {
    inline_slice: HashMap<usize, f64>,
    rel_boxes: HashMap<usize, Rect>,
    rel_free: Vec<(usize, Free)>,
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
    first: Option<Baseline>,
    baseline: Option<Baseline>,
    notes: Notes,
    free: Vec<Free>,
    floats: Vec<Piece>,
}

/// Where a float is with its margins, from the box that keeps it in.
#[derive(Clone)]
struct Floated {
    is_left: bool,
    rect: Rect,
    shape: Option<BasicShape>,
}

/// How far a box is laid out.
#[derive(Default)]
struct Flow {
    y: f64,
    margin: Margin,
    /// How far the notes of the last line go down.
    below: f64,
    is_lines: bool,
    /// An empty box has no room, and hides that of the line before.
    has_room: bool,
    /// Whether the last box is an empty one below a float, whose margin stays in this one.
    ends_cleared: bool,
    /// Whether the margin of the block that comes now goes out of this one, and how many floats are before it.
    is_first: bool,
    floats: usize,
}

impl Flow {
    /// How far below the last box the next one starts that has this margin.
    fn above(&self, own: Margin) -> f64 {
        // That of the first box is outside of the one around it.
        match self.is_first {
            true => 0.0,
            false => self.margin.and(own).sum(),
        }
    }
}

/// Where a block goes next to floats.
struct Place {
    /// From where it would be without them.
    x: f64,
    /// From the box that keeps the floats in.
    y: f64,
    room: f64,
    /// The margin above it that this is for.
    start: f64,
}

/// How far the small texts next to lines go out of a box, as they must not touch other lines.
#[derive(Debug, Clone, Copy, Default)]
struct Notes {
    above: f64,
    /// Less than 0 if there is room that others can use.
    below: f64,
    /// Whether the first line is in a box in this one. It does not get the room of the line before.
    is_deep: bool,
}

/// Where a small text next to another one is, from the baseline of that.
#[derive(Clone, Copy)]
struct Far {
    /// Down to its own.
    baseline: f64,
    /// How far it goes up and down.
    above: f64,
    below: f64,
}

/// How much more room than `gap` what comes after `below` needs.
fn pushed(below: f64, gap: f64, above: f64) -> f64 {
    (below.max(0.0) + above.min(0.0)).max(0.0) + (above + below.min(0.0) - gap).max(0.0)
}

/// A box with what the ones around it need to know.
struct Placed {
    fragment: Fragment,
    top: Margin,
    bottom: Margin,
    empty: bool,
    first: Option<Baseline>,
    baseline: Option<Baseline>,
    notes: Notes,
    free: Vec<Free>,
}

#[derive(Clone, Copy)]
struct Split {
    node: usize,
    first: bool,
    last: bool,
    start: usize,
    end: Option<usize>,
}

enum Child {
    Block(usize),
    Free(usize),
    /// Texts and elements that are in lines together, with any split inline ancestors (outermost first).
    Lines(Vec<usize>, Vec<Split>),
}

/// Some lines, before it is known how wide they are.
struct Units {
    all: Vec<Unit>,
    /// Whether the text lets a line end before each of them.
    breaks: Vec<bool>,
    /// Resolved UAX #9 bidi embedding level for each unit (empty when all-LTR).
    levels: Vec<u8>,
    /// Split inline ancestors wrapping this line run.
    splits: Vec<Split>,
    /// Whether the paragraph's base direction is right-to-left.
    para_rtl: bool,
}

/// A piece of a line, before it has a place.
enum Unit {
    Open(usize),
    Close(usize),
    /// The text in an element, which [`Layout::shaped`] makes letters of.
    Text(usize, String),
    /// Letters that belong together.
    Letters(Letters),
    /// What a note is for starts here, and how far that is moved to be closer to what is before it.
    Noted(f64),
    /// It ends here.
    Note(Note),
    /// With the floats that the next line has to be below of.
    Break(Clear),
    Atom(usize),
    /// Inline image from mixed `content` or `list-style: inside <image>`.
    Picture(InlinePic),
    Free(usize),
    Float(usize),
}

/// An inline image unit that does not have its own document node.
struct InlinePic {
    node: usize,
    width: f64,
    height: f64,
    content: InlinePicKind,
}

enum InlinePicKind {
    Pixels(usize),
    Svg(Rc<Svg>),
}

/// The small text next to another one, which `rt` is.
struct Note {
    node: usize,
    letters: Vec<Letters>,
    /// How far what comes next is moved to be closer.
    less: f64,
}

#[derive(Clone)]
struct Letters {
    /// The element that the text is in.
    node: usize,
    /// Smaller than the text around it for a small capital that the font does not have.
    size: f64,
    face: Arc<Face>,
    stand: Stand,
    /// The number of each glyph and its place from the start of this.
    glyphs: Vec<(u32, f64, f64)>,
    width: f64,
    text: String,
    /// A space that is not there at the start and end of a line.
    space: bool,
    /// A space of `white-space: pre-wrap`, which can go over the end of a line.
    hangs: bool,
    /// How wide the hyphen is that a word gets if a line ends here. It is only there then.
    hyphen: Option<f64>,
    /// The tab stop interval in pixels if this is a preserved tab character.
    tab_stop: Option<f64>,
    /// All of a text that is upright next to each other in vertical text.
    combined: bool,
    /// The empty half of a bracket that was cut off at its start, which it still has at the start of a line.
    cut: f64,
    /// The empty part that a bracket has at its end, which is cut off if a line has no room for it.
    spare: f64,
    /// Resolved UAX #9 bidi embedding level (even = LTR, odd = RTL).
    bidi_level: u8,
}

impl Letters {
    /// Adds room on both sides.
    fn widen(&mut self, before: f64, after: f64) {
        for (_, x, _) in &mut self.glyphs {
            *x += before;
        }
        self.width += before + after;
    }
}

/// How large the triangle of `<summary>` and of such a list is.
const TRIANGLE: f64 = 0.66;

/// How large a small capital is that is made from a normal one, as in browsers.
const SMALL: f64 = 0.7;

/// Characters of Japanese and Chinese that are as wide as others, but have an empty half.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Punctuation {
    None,
    Open,
    Close,
    /// The dot in the middle, which only makes those next to it narrower.
    Middle,
}

impl Punctuation {
    fn of(text: &str, centered: bool) -> Self {
        match text.chars().next().unwrap_or_default() {
            '「' | '『' | '（' | '【' | '〈' | '《' | '〔' | '［' | '｛' | '〖' | '〘' | '〚'
            | '｟' | '〝' => Self::Open,
            '」' | '』' | '）' | '】' | '〉' | '》' | '〕' | '］' | '｝' | '〗' | '〙' | '〛'
            | '｠' | '〟' => Self::Close,
            '、' | '。' | '，' | '．' if !centered => Self::Close,
            '・' => Self::Middle,
            _ => Self::None,
        }
    }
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
    pub images: &'a dyn Images,
    pub fonts: &'a Fonts,
    /// The path of the document.
    pub path: &'a str,
    /// Of the book, for text that does not say its own.
    pub language: &'a str,
    /// Whether the text goes on as many pages as it needs, so the document has no size.
    pub flows: bool,
    /// `::first-line` styles keyed by block element node.
    pub first_lines: &'a HashMap<usize, Rc<Style>>,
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
    tables: &'a Tables,
    pub book: Around<'a>,
    /// On its side if the text is vertical, as all places are.
    pub view: (f64, f64),
    vertical: bool,
    /// Which way the lines go that are laid out now.
    mode: WritingMode,
    pub images: Vec<Loaded>,
    /// Loaded background images keyed by `(base, link)`.
    /// Each background image by `(base, link)`, pointing into `images` plus ratio-only SVG flag.
    pub bg_images: BgMap,
    svgs: HashMap<String, Rc<Document>>,
    units: HashMap<usize, Rc<Units>>,
    stacks: HashMap<usize, Rc<Stack>>,
    /// The narrowest and widest that the inside of an element gets.
    widths: HashMap<usize, (f64, f64)>,
    /// How high what is in `flex` or `grid` is on the inside with a width, and its first line.
    heights_of: HashMap<(usize, u32), (f64, Option<Baseline>)>,
    /// What the marks next to the text of an element look like.
    marks: HashMap<usize, Rc<Mark>>,
    /// How far the notes before the next block go down, and the margin after them.
    near: (f64, Margin),
    /// All floats so far in the box that keeps them in, and where the box in it that is laid out now is.
    floats: Vec<Floated>,
    flow: (f64, f64),
    /// How many boxes around are laid out again as they are not where they were expected.
    again: usize,
    /// How much room columns have on their page, which is only known when all is laid out.
    pub rooms: Rooms,
    in_columns: bool,
    /// What [`Self::content`] is for, if not for all children.
    part: Option<Vec<Child>>,
    /// Temporary style and font-stack overrides active while laying out line 1 of a `::first-line`.
    fl_overrides: Option<FlOverrides>,
}

struct FlOverrides {
    styles: HashMap<usize, Rc<Style>>,
    stacks: HashMap<usize, Rc<Stack>>,
}

/// The mark next to each character of a text.
struct Mark {
    style: Rc<Style>,
    letters: Vec<Letters>,
}

impl<'a> Layout<'a> {
    pub fn new(
        document: &'a Document,
        styles: &'a Styles,
        tables: &'a Tables,
        book: Around<'a>,
        view: (f64, f64),
    ) -> Self {
        Self {
            document,
            styles,
            tables,
            book,
            view,
            vertical: styles[0].as_ref().is_some_and(|root| root.is_vertical()),
            mode: styles[0]
                .as_ref()
                .map_or(WritingMode::Horizontal, |root| root.writing_mode),
            images: Vec::new(),
            bg_images: BgMap::new(),
            svgs: HashMap::new(),
            units: HashMap::new(),
            stacks: HashMap::new(),
            widths: HashMap::new(),
            heights_of: HashMap::new(),
            marks: HashMap::new(),
            near: Default::default(),
            floats: Vec::new(),
            flow: (0.0, 0.0),
            again: 0,
            rooms: Rooms::new(),
            in_columns: false,
            part: None,
            fl_overrides: None,
        }
    }

    /// The whole of a document that flows, with columns that fit on its pages.
    pub fn column(&mut self) -> Result<Fragment, PaintError> {
        let mut page = self.page()?;
        // Each time it is right for one more box with columns that is on more than one page.
        // shortcut: after so many of them, columns can be on the next page that would fit on this one.
        for _ in 0..50 {
            let rooms = crate::pages::rooms(&page, page.rect.height, &self.rooms)?;
            if rooms == self.rooms {
                break;
            }
            self.rooms = rooms;
            page = self.page()?;
        }
        Ok(page)
    }

    /// The whole page.
    ///
    /// Of a document that flows it is one that is as high as it has to be, for [`crate::pages`].
    pub fn page(&mut self) -> Result<Fragment, PaintError> {
        let (width, height) = self.view;
        let mut page = Fragment {
            node: None,
            style: Rc::new(Style {
                writing_mode: self.style(0).writing_mode,
                ..Style::default()
            }),
            rect: Rect {
                x: 0.0,
                y: 0.0,
                width,
                height,
            },
            look: Look::default(),
            pieces: Vec::new(),
        };
        if self.styles[0].is_none() {
            return Ok(page);
        }
        let mut root = self.block(0, width, Some(height))?;
        root.fragment.rect.y += root.top.sum();
        let (x, y) = (root.fragment.rect.x, root.fragment.rect.y);
        page.pieces.push(Piece::Block(root.fragment));
        let free = root.free.into_iter().map(|free| free.from(x, y));
        let mut free: VecDeque<Free> = free.collect();
        while let Some(one) = free.pop_front() {
            let (placed, more) = self.free(&one, page.rect)?;
            page.pieces.push(Piece::Block(placed));
            free.extend(more);
        }
        self.stick(&mut page)?;
        self.load_backgrounds()?;
        Ok(page)
    }

    fn load_backgrounds(&mut self) -> Result<(), PaintError> {
        let mut needed: Vec<(usize, Rc<str>, Rc<str>)> = Vec::new();
        for (node, style) in self.styles.iter().enumerate() {
            let Some(style) = style else {
                continue;
            };
            if self.document.element(node).is_none() {
                continue;
            }
            for image in style.background_image.iter() {
                if let BgImage::Url { link, base } = image {
                    needed.push((node, Rc::clone(base), Rc::clone(link)));
                }
            }
            let others = [
                style.list_style_image.as_ref(),
                style.border_image.as_deref(),
            ];
            for image in others.into_iter().flatten() {
                let BgImage::Url { link, base } = image else {
                    continue;
                };
                needed.push((node, Rc::clone(base), Rc::clone(link)));
            }
        }
        for (node, base, link) in needed {
            let key = (base.to_string(), link.to_string());
            if self.bg_images.contains_key(&key) {
                continue;
            }
            let from = if base.is_empty() {
                self.book.path
            } else {
                &*base
            };
            let source = self.image_from(node, from, &link)?;
            match source {
                Source::Pixels(at) => {
                    let size = self.images[at].1.size();
                    let size = (f64::from(size.0), f64::from(size.1));
                    self.bg_images.insert(key, (at, size, None));
                }
                Source::Svg(found) => {
                    let (nw, nh, ratio) = svg::natural(&found);
                    let ratio_only = if nw.is_none() && nh.is_none() {
                        ratio
                    } else {
                        None
                    };
                    let (sw, sh) = svg::size_of(&found);
                    // As sharp as a page of 300 DPI needs it, up to this size.
                    let scale = (1024.0 / sw.max(sh).max(1.0)).clamp(1.0, 4.0);
                    let (w, h) = (
                        (sw * scale).round().clamp(1.0, 1024.0),
                        (sh * scale).round().clamp(1.0, 1024.0),
                    );
                    // One without a `viewBox` does not get larger with its size.
                    let drawing = Svg::of_file(&found, &link, (sw, sh), self.svg_book(node))?;
                    let scale = (w / sw, h / sh);
                    let size = (w as u32, h as u32);
                    let image = Drawn(drawing.to_image(self.book.images, scale, size)?);
                    let at = self.images.len();
                    self.images.push((link.to_string(), Arc::new(image)));
                    self.bg_images.insert(key, (at, (sw, sh), ratio_only));
                }
            }
        }
        Ok(())
    }

    fn style(&self, node: usize) -> Rc<Style> {
        if let Some(ov) = &self.fl_overrides
            && let Some(style) = ov.styles.get(&node)
        {
            return Rc::clone(style);
        }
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

    fn content_image(&self, node: usize) -> Option<(Rc<str>, Rc<str>)> {
        let element = self.document.element(node)?;
        if !element.is_generated() {
            return None;
        }
        let content = self.style(node).content.clone()?;
        match content.as_ref() {
            [Say::Image(BgImage::Url { link, base })] => Some((Rc::clone(base), Rc::clone(link))),
            _ => None,
        }
    }

    fn is_replaced(&self, node: usize) -> bool {
        matches!(self.name(node), "img" | "svg") || self.content_image(node).is_some()
    }

    fn is_float(&self, node: usize) -> bool {
        self.document.element(node).is_some() && self.style(node).float != Float::None
    }

    fn is_block(&self, node: usize) -> bool {
        let style = self.style(node);
        !style.is_out()
            && matches!(
                style.display,
                Display::Block
                    | Display::FlowRoot
                    | Display::ListItem
                    | Display::Table
                    | Display::Flex
                    | Display::Grid
            )
    }

    fn is_atom(&self, node: usize) -> bool {
        let display = self.style(node).display;
        self.is_replaced(node)
            || matches!(
                display,
                Display::InlineBlock
                    | Display::InlineTable
                    | Display::InlineFlex
                    | Display::InlineGrid
            )
    }

    /// Whether an element that is in a line has a block in it.
    fn has_block(&self, node: usize) -> bool {
        self.children_of(node).iter().any(|&child| {
            !self.is_float(child) && self.is_block(child)
                || !self.is_float(child)
                    && self.document.element(child).is_some()
                    && !self.style(child).is_out()
                    && !self.is_atom(child)
                    && self.has_block(child)
        })
    }

    /// The children that are there.
    fn children_of(&self, node: usize) -> Vec<usize> {
        let all = self.document.nodes[node].children.iter().copied();
        all.filter(|&child| {
            self.styles[child].is_some()
                && self
                    .document
                    .element(child)
                    .is_none_or(|one| one.name != "::marker")
        })
        .collect()
    }

    /// The `<legend>` that is on the border of a `<fieldset>`, and not in the flow of it.
    fn legend(&self, node: usize) -> Option<usize> {
        if self.name(node) != "fieldset" || self.style(node).display.has_boxes() {
            return None;
        }
        self.children_of(node).into_iter().find(|&child| {
            self.name(child) == "legend" && !self.style(child).is_out() && !self.is_float(child)
        })
    }

    /// Puts it there, and moves what is in the box down if it is higher than the border.
    fn put_legend(
        &mut self,
        (node, legend): (usize, usize),
        width: f64,
        edges: &Edges,
        content: &mut Content,
    ) -> Result<(), PaintError> {
        if self.style(node).clips() {
            return Err(self.unsupported(node, "a `<legend>` in a `<fieldset>` with `overflow`"));
        }
        let style = self.style(legend);
        let mut fragment = self.atom(legend, width, None)?.fragment;
        let [top, right, bottom, left] = style.margin();
        let of = |margin: Auto| margin.map_or(0.0, |margin| margin.of(width));
        let rest = width - of(left) - fragment.rect.width - of(right);
        let is_rtl = self.style(node).is_rtl();
        let before = match (left, right) {
            (None, None) => rest / 2.0,
            (None, Some(_)) => rest,
            (Some(_), Some(_)) if is_rtl => rest,
            _ => 0.0,
        };
        let high = of(top) + fragment.rect.height + of(bottom);
        let more = (high - edges.border[0]).max(0.0);
        fragment.rect.x = edges.left() + before + of(left);
        fragment.rect.y = (edges.border[0] - high).max(0.0) / 2.0 + of(top);
        for piece in &mut content.pieces {
            *piece = shift_piece(piece.clone(), 0.0, more);
        }
        for free in &mut content.free {
            free.y += more;
        }
        content.first = content.first.map(|line| line.down(more));
        content.baseline = content.baseline.map(|line| line.down(more));
        content.height += more;
        content.empty = false;
        content.pieces.insert(0, Piece::Block(fragment));
        Ok(())
    }

    fn is_blank(&self, node: usize) -> bool {
        let keeps = self.style(node).white_space.keeps_spaces();
        match &self.document.nodes[node].kind {
            Kind::Text(text) => !keeps && text.chars().all(is_space),
            Kind::Element(_) => self.style(node).is_out(),
        }
    }

    fn children(&self, node: usize) -> Result<Vec<Child>, PaintError> {
        let mut all = Vec::new();
        let mut line = Vec::new();
        let mut splits = Vec::new();
        let mut line_splits = Vec::new();
        self.gather(node, &mut all, &mut line, &mut splits, &mut line_splits)?;
        self.end_line(&mut all, &mut line, &mut splits, &mut line_splits);
        Ok(all)
    }

    fn gather(
        &self,
        node: usize,
        all: &mut Vec<Child>,
        line: &mut Vec<usize>,
        splits: &mut Vec<Split>,
        line_splits: &mut Vec<Split>,
    ) -> Result<(), PaintError> {
        let legend = self.legend(node);
        for child in self.children_of(node) {
            if legend == Some(child) {
                continue;
            }
            if self.document.element(child).is_none() {
                line.push(child);
                continue;
            }
            let (name, style) = (self.name(child), self.style(child));
            let sound = name == "audio" && self.document.nodes[child].children.is_empty();
            if UNDRAWN.contains(&name) || sound {
                return Err(self.unsupported(child, "the element"));
            }
            if self.is_float(child) {
                line.push(child);
            } else if self.is_block(child) {
                if style.is_mirrored() && !self.style(node).is_mirrored() && self.vertical {
                    let what = "`vertical-lr` text in a block of `vertical-rl`";
                    return Err(self.unsupported(child, what));
                }
                self.end_line(all, line, splits, line_splits);
                all.push(Child::Block(child));
            } else if !style.is_out() && !self.is_atom(child) && self.has_block(child) {
                // Split the inline element around block children per CSS 2.1 §9.2.1.1.
                let plain = Style::default();
                let looks = style.has_background()
                    || style.border() != [0.0; 4]
                    || style.border_image.is_some()
                    || !matches!(
                        style.outline_style,
                        crate::style::BorderStyle::None | crate::style::BorderStyle::Hidden
                    )
                    || !style.box_shadow.is_empty()
                    || style.padding(0.0) != [0.0; 4]
                    || style.margin() != plain.margin()
                    || style.is_positioned();
                if style.has_effects() {
                    return Err(
                        self.unsupported(child, "`opacity`, `filter` or such around a block")
                    );
                }
                if looks {
                    let start = line.len();
                    let active_len = splits.len();
                    splits.push(Split {
                        node: child,
                        first: true,
                        last: false,
                        start,
                        end: None,
                    });
                    self.gather(child, all, line, splits, line_splits)?;
                    let mut closed = splits.pop().unwrap();
                    if closed.first {
                        // Never crossed a block boundary on this line: keep start/end together.
                        if !line.is_empty() && line.len() > closed.start {
                            closed.last = true;
                            closed.end = Some(line.len());
                            line_splits.push(closed);
                        }
                    } else if !line.is_empty() {
                        // Trailing text after the last block inside `child`: close it right here.
                        closed.last = true;
                        closed.end = Some(line.len());
                        line_splits.push(closed);
                    } else if let Some(last) = all.iter_mut().rev().find_map(|one| match one {
                        Child::Lines(_, ls) => ls.iter_mut().find(|s| s.node == child),
                        _ => None,
                    }) {
                        last.last = true;
                    }
                    let _ = active_len;
                } else {
                    self.gather(child, all, line, splits, line_splits)?;
                }
            } else {
                line.push(child);
            }
        }
        Ok(())
    }

    fn end_line(
        &self,
        all: &mut Vec<Child>,
        line: &mut Vec<usize>,
        splits: &mut [Split],
        line_splits: &mut Vec<Split>,
    ) {
        let line = std::mem::take(line);
        let mut current: Vec<Split> = splits.to_vec();
        current.append(line_splits);
        if line.iter().all(|&one| self.is_blank(one)) {
            let free = line.into_iter();
            let free = free.filter(|&one| self.document.element(one).is_some());
            all.extend(free.map(Child::Free));
        } else {
            for split in splits {
                split.first = false;
                split.start = 0;
            }
            all.push(Child::Lines(line, current));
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
        if self.style(node).is_vertical() != self.vertical {
            return self.turned_block(node, width, height);
        }
        if self.in_columns {
            self.check_in_columns(node)?;
        }
        let (below, margin) = std::mem::take(&mut self.near);
        let style = self.sized(node, (width, height), (0.0, 0.0))?;
        let [_, right, _, left] = style.margin();
        let edges = Edges::of(&style, width);
        let of = |margin: Auto| margin.map_or(0.0, |margin| margin.of(width));

        let replaced = match self.is_replaced(node) {
            true => Some(self.replaced(node, width, height, width)?),
            false => None,
        };
        let own_raw = self.own_height(&style, &edges, height);
        let own = replaced
            .map(|(width, _)| width)
            .or(style.width.map(|own| edges.inside(&style, own.of(width))))
            .or_else(|| {
                let h = own_raw?;
                let ratio = style.aspect_ratio?;
                Some(match style.box_sizing {
                    BoxSizing::Content => h * ratio,
                    BoxSizing::Border => ((h + edges.high()) * ratio - edges.wide()).max(0.0),
                })
            });
        let fill = width - of(left) - of(right) - edges.wide();
        let is_table = is_table(style.display);
        let mut inside = self.limit_width(&style, &edges, own.unwrap_or(fill), width);
        if is_table {
            self.fit_table(node, own.is_none(), &mut inside)?;
        }
        // What is left goes into the margins that are `auto`.
        let rest = width - inside - edges.wide() - of(left) - of(right);
        let x = match (left, right) {
            (None, None) => (rest / 2.0).max(0.0),
            (None, Some(_)) => rest.max(0.0),
            _ => of(left),
        };
        let (margin_top, margin_bottom) = (of(style.margin_top), of(style.margin_bottom));

        // Its margins stay in it if something is between them and those of its children.
        let apart = self.is_apart(node);
        let own_raw = self.own_height(&style, &edges, height);
        let from_ratio = own_raw.is_none() && replaced.is_none() && style.aspect_ratio.is_some();
        let own = replaced
            .map(|(_, height)| height)
            .or_else(|| self.ratio_height(&style, &edges, inside, own_raw));
        let least = style.min_height.is_none_or(|least| least.value == 0.0);
        let collapse = (
            !apart && edges.top() == 0.0,
            !apart && edges.bottom() == 0.0 && own.is_none() && least,
        );
        let floats = self.floats.len();
        let mut content = match replaced {
            Some(size) => self.picture(node, size, &edges)?,
            None => {
                // What is before a border is not next to the first line.
                let near = match edges.border[0] == 0.0 && !apart {
                    true => (below.min(0.0), margin.and(Margin::of(margin_top))),
                    false => Default::default(),
                };
                match apart || style.display == Display::Caption {
                    true => self.alone(node, inside, own, &edges)?,
                    false => {
                        self.flow.0 += x;
                        self.content(node, inside, own, &edges, collapse, near)?
                    }
                }
            }
        };
        if style.display == Display::ListItem {
            self.mark(node, floats, &edges, inside, &mut content)?;
        }
        if self.name(node) == "summary"
            && let Some(parent) = self.document.nodes[node].parent
            && self.name(parent) == "details"
            && let Some(line) = content.first
        {
            let open = self
                .document
                .element(parent)
                .is_some_and(|e| e.get("open").is_some());
            let size = style.em() * TRIANGLE;
            let rect = Rect {
                x: match style.is_rtl() {
                    true => edges.left() + inside + style.em() * 0.4,
                    false => edges.left() - style.em() * 0.4 - size,
                },
                y: line.y - size,
                width: size,
                height: size,
            };
            content
                .pieces
                .push(Piece::Triangle(Rc::clone(&style), rect, open));
        }
        let tall = if from_ratio {
            own.unwrap_or(content.height).max(content.height)
        } else {
            own.filter(|_| !is_table).unwrap_or(content.height)
        };
        let tall = self.limit_height(&style, &edges, (tall, content.height), height);
        let empty = content.empty && !apart && tall == 0.0 && edges.high() == 0.0;
        if apart {
            content.notes.below = 0.0;
        } else if content.notes.below < 0.0 {
            content.notes.below = (content.notes.below - (tall - content.height)).min(0.0);
        }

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
            look: Look::default(),
            pieces: content.pieces,
        };
        let free = self.settle(&mut fragment, &edges, free)?;
        Ok(Placed {
            fragment,
            top: Margin::of(margin_top).and(content.top),
            bottom: Margin::of(margin_bottom).and(content.bottom),
            empty,
            first: content.first,
            // A line that a box with a table is in is under all of it.
            baseline: content.baseline.filter(|_| !is_table),
            notes: content.notes,
            free,
        })
    }

    /// The number of a part of a list, as text.
    fn number(&self, node: usize, kind: ListStyle) -> String {
        if let Some(custom) = &self.style(node).list_style_text {
            return custom.to_string();
        }
        let number = self.document.nodes[node].number;
        let after = match kind {
            ListStyle::Hiragana
            | ListStyle::HiraganaIroha
            | ListStyle::Katakana
            | ListStyle::KatakanaIroha
            | ListStyle::CjkDecimal
            | ListStyle::Branch
            | ListStyle::Stem
            | ListStyle::Japanese
            | ListStyle::CjkIdeographic => "、",
            ListStyle::DisclosureClosed | ListStyle::DisclosureOpen => " ",
            _ => ". ",
        };
        format!("{}{after}", counted(number, kind))
    }

    /// Puts the marker of a part of a list next to its first line. There were as many `floats` before it.
    fn mark(
        &mut self,
        node: usize,
        floats: usize,
        edges: &Edges,
        inside: f64,
        content: &mut Content,
    ) -> Result<(), PaintError> {
        let marker_node = self.document.nodes[node]
            .children
            .iter()
            .copied()
            .find(|&child| {
                self.styles[child].is_some()
                    && self
                        .document
                        .element(child)
                        .is_some_and(|one| one.name == "::marker")
            });
        let style = marker_node.map_or_else(|| self.style(node), |m| self.style(m));
        let kind = style.list_style;
        let custom_text = marker_node
            .filter(|&m| self.style(m).content.is_some())
            .map(|m| self.document.text(m));
        let custom_image = style.list_style_image.clone();
        if kind == ListStyle::None && custom_text.is_none() && custom_image.is_none() {
            return Ok(());
        }
        if style.list_place == ListPlace::Inside {
            return match self.children(node)?.first() {
                Some(Child::Lines(..)) => Ok(()),
                _ => Err(self.unsupported(node, "a marker inside of a list with no line")),
            };
        }
        let metrics = self.metrics(marker_node.unwrap_or(node))?;
        let (above, below) = leaded(&style, metrics);
        let mut line = *content.first.get_or_insert(Baseline {
            y: edges.top() + above,
            middle: edges.top() + (above + below) / 2.0,
        });
        // If an outside `::marker` is taller above the baseline than the first line (e.g.,
        // `::marker { font-size: 24px }`), push the item's lines down to match Chrome.
        let extra = above - (line.y - edges.top());
        if extra > TINY {
            for piece in &mut content.pieces {
                *piece = shift_piece(piece.clone(), 0.0, extra);
            }
            content.height += extra;
            line = line.down(extra);
            content.first = Some(line);
            content.baseline = content.baseline.map(|b| b.down(extra));
        }
        let baseline = line.y;
        // It stays next to its line if that is next to a float, but not to one in here.
        let rtl = self.style(node).is_rtl();
        let from = self.flow.0 + edges.left();
        let top = self.flow.1 + baseline - above;
        let own = self.floats.split_off(floats);
        let room = self.beside(top, above + below, from, inside);
        let left = room.0 - self.flow.0;
        let right = room.0 + room.1 - self.flow.0;
        self.floats.extend(own);
        if content.empty {
            content.empty = false;
            content.height = above + below;
        }
        let is_open = kind == ListStyle::DisclosureOpen;
        if (is_open || kind == ListStyle::DisclosureClosed)
            && custom_image.is_none()
            && custom_text.is_none()
            && style.list_style_text.is_none()
        {
            let size = style.em() * TRIANGLE;
            let rect = Rect {
                x: if rtl { right + 8.0 } else { left - size - 8.0 },
                y: baseline - size,
                width: size,
                height: size,
            };
            let marker = Piece::Triangle(Rc::clone(&style), rect, is_open);
            return self.put_marker(&style, vec![marker], line, content);
        }
        if let Some(BgImage::Url { link, base }) = custom_image {
            let from = if base.is_empty() {
                self.book.path
            } else {
                &*base
            };
            match self.image_from(node, from, &link)? {
                Source::Pixels(image) => {
                    let (w, h) = self.size(image);
                    let rect = Rect {
                        x: if rtl { right + 8.0 } else { left - w - 8.0 },
                        y: baseline - h,
                        width: w,
                        height: h,
                    };
                    let pic = Piece::Picture(Picture {
                        image,
                        rect,
                        clip: None,
                    });
                    return self.put_marker(&style, vec![pic], line, content);
                }
                Source::Svg(found) => {
                    let (sw, sh) = svg::size_of(&found);
                    let side = (style.em() * 0.625).max(6.0);
                    let scale = side / sw.max(sh).max(1.0);
                    let (w, h) = ((sw * scale).max(1.0), (sh * scale).max(1.0));
                    let drawing = Svg::of_file(&found, &link, (w, h), self.svg_book(node))?;
                    let rect = Rect {
                        x: if rtl { right + 8.0 } else { left - w - 8.0 },
                        y: baseline - h,
                        width: w,
                        height: h,
                    };
                    let svg_piece = Piece::Svg(Rc::new(drawing), rect, rect);
                    return self.put_marker(&style, vec![svg_piece], line, content);
                }
            }
        }
        if custom_text.is_none()
            && style.list_style_text.is_none()
            && matches!(
                kind,
                ListStyle::Disc | ListStyle::Circle | ListStyle::Square
            )
        {
            // The sizes are those of Chromium.
            let ascent = self.stack(marker_node.unwrap_or(node))?[0]
                .metrics(style.em())
                .ascent;
            let part = (ascent * 2.0 / 3.0).floor();
            let side = ((part + 1.0) / 2.0).floor();
            let rect = Rect {
                x: if rtl {
                    right + 8.0 + (part - side)
                } else {
                    left - part - 8.0
                },
                y: baseline - metrics.ascent + (3.0 * (ascent - part) / 2.0).floor(),
                width: side,
                height: side,
            };
            let dot = Piece::Dot(Rc::clone(&style), kind, rect);
            return self.put_marker(&style, vec![dot], line, content);
        }
        let owner = marker_node.unwrap_or(node);
        let label = custom_text.unwrap_or_else(|| self.number(node, kind));
        let raw_units = vec![Unit::Text(owner, label)];
        let (_, marker_bidi) = self.compute_bidi(owner, &raw_units);
        let (units, _) = self.shaped(raw_units, marker_bidi)?;
        let order: Vec<usize> = if rtl {
            let level_objs: Vec<Level> = units
                .iter()
                .map(|u| match u {
                    Unit::Letters(l) => Level::new(l.bidi_level).unwrap_or(Level::rtl()),
                    _ => Level::rtl(),
                })
                .collect();
            BidiInfo::reorder_visual(&level_objs)
        } else {
            (0..units.len()).collect()
        };
        let ordered: Vec<&Letters> = order
            .into_iter()
            .filter_map(|i| match &units[i] {
                Unit::Letters(letters) => Some(letters),
                _ => None,
            })
            .collect();
        // It is at the start, so that it is on the page of the first line.
        let mut marker = Vec::new();
        let total_w = ordered.iter().map(|one| one.width).sum::<f64>();
        let mut x = if rtl { right } else { left - total_w };
        for one in ordered {
            self.write(owner, one, &style, (x, baseline), &mut marker)?;
            x += one.width;
        }
        // It is not a part of the text of the book.
        for piece in &mut marker {
            if let Piece::Text(text) = piece {
                text.words.clear();
            }
        }
        self.put_marker(&style, marker, line, content)
    }

    fn put_marker(
        &self,
        style: &Style,
        mut marker: Vec<Piece>,
        line: Baseline,
        content: &mut Content,
    ) -> Result<(), PaintError> {
        if style.is_mirrored() {
            // It stays next to its line, so it is a box around the middle of that.
            let mut inside = Fragment {
                node: None,
                style: Rc::default(),
                rect: Rect {
                    x: 0.0,
                    y: line.middle,
                    width: 0.0,
                    height: 0.0,
                },
                look: Look::default(),
                pieces: Vec::new(),
            };
            let up = |piece| crate::pages::moved(piece, -line.middle);
            inside.pieces = marker.into_iter().map(up).collect();
            marker = vec![Piece::Atom(inside)];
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
        if let Some(legend) = fragment.node.and_then(|node| self.legend(node)) {
            let is_it =
                |piece: &&Piece| matches!(piece, Piece::Block(one) if one.node == Some(legend));
            if let Some(Piece::Block(one)) = fragment.pieces.iter().find(is_it) {
                let more = (one.rect.height - edges.border[0]).max(0.0);
                fragment.look.legend = Some(Box::new(Legend {
                    // As browsers, which start it at a whole pixel.
                    less: ((more / 2.0).round(), 0.0),
                    gap: Rect {
                        y: 0.0,
                        height: edges.border[0].max(one.rect.height),
                        ..one.rect
                    },
                }));
            }
        }
        // What is `fixed` is only in one that is moved or turned, and else in the page.
        let (free, mut rest): (Vec<Free>, Vec<Free>) = free.into_iter().partition(|one| {
            let is_fixed = self.style(one.node).position == Position::Fixed;
            style.has_transform() || !style.filter.is_empty() || style.is_positioned() && !is_fixed
        });
        let [top, right, bottom, left] = edges.border;
        let area = Rect {
            x: left,
            y: top,
            width: fragment.rect.width - left - right,
            height: fragment.rect.height - top - bottom,
        };
        for free in free {
            let (placed, more) = self.free(&free, area)?;
            fragment.pieces.push(Piece::Block(placed));
            rest.extend(more);
        }
        if let (Some(node), Some(_), true) = (fragment.node, rest.first(), style.opacity < 1.0) {
            return Err(self.unsupported(node, "`opacity` around an absolute position"));
        }
        Ok(rest)
    }

    /// An element with an absolute position in `area`, and those in it that have their place around that.
    fn free(&mut self, free: &Free, area: Rect) -> Result<(Fragment, Vec<Free>), PaintError> {
        let node = free.node;
        let style = self.style(node);
        if style.is_vertical() != self.vertical {
            let around = self.vertical;
            let view = self.view;
            let mode = self.mode;
            self.vertical = !around;
            self.mode = style.writing_mode;
            self.view = (view.1, view.0);
            let turned_area = Rect {
                x: area.y,
                y: area.x,
                width: area.height,
                height: area.width,
            };
            let turned_free = Free {
                node,
                share: (free.share.1, free.share.0),
                x: free.y,
                y: free.x,
            };
            let found = self.free(&turned_free, turned_area);
            self.vertical = around;
            self.mode = mode;
            self.view = view;
            let (inside, more) = found?;
            if let Some(first) = more.first() {
                return Err(
                    self.unsupported(first.node, "a position in text that goes another way")
                );
            }
            let (outer_x, outer_y) = if !around {
                (
                    area.x + (area.width - (inside.rect.y - area.y) - inside.rect.height),
                    area.y + (inside.rect.x - area.x),
                )
            } else {
                (
                    area.x + (inside.rect.y - area.y),
                    area.y + (area.height - (inside.rect.x - area.x) - inside.rect.width),
                )
            };
            let rect = Rect {
                x: outer_x,
                y: outer_y,
                width: inside.rect.height,
                height: inside.rect.width,
            };
            let local = Rect {
                x: 0.0,
                y: 0.0,
                width: rect.width,
                height: rect.height,
            };
            let inside = Fragment {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    ..inside.rect
                },
                ..inside
            };
            let wrapper = Style {
                writing_mode: match mode {
                    WritingMode::VerticalLeft => WritingMode::Vertical,
                    mode => mode,
                },
                ..Style::default()
            };
            return Ok((
                Fragment {
                    node: None,
                    style: Rc::new(wrapper),
                    rect,
                    look: Look::default(),
                    pieces: vec![Piece::Turned(local, inside)],
                },
                Vec::new(),
            ));
        }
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
        // One that has no side starts where it would have been.
        let before = match free.share.0 {
            share if share <= 0.0 => free.x - area.x,
            share if share >= 1.0 => area.x + area.width - free.x,
            _ => 0.0,
        };
        let taken = match (from_left, from_right) {
            (None, None) => before,
            _ => sides,
        };
        let taken_down = from_top.unwrap_or(0.0) + from_bottom.unwrap_or(0.0);
        let style = self.sized(node, (area.width, height), (taken, taken_down))?;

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
                    (None, None) => before,
                    _ => from_left.or(from_right).unwrap_or(0.0),
                };
                let (least, most) = self.inside_widths(node)?;
                most.min((area.width - start - margins).max(least))
            }
        };
        let mut inside = self.limit_width(&style, &edges, inside, area.width);
        let is_table = is_table(style.display);
        if is_table {
            self.fit_table(node, false, &mut inside)?;
        }

        let own_raw = self.own_height(&style, &edges, height);
        let from_ratio = own_raw.is_none() && replaced.is_none() && style.aspect_ratio.is_some();
        let own = replaced
            .map(|(_, height)| height)
            .or_else(|| self.ratio_height(&style, &edges, inside, own_raw));
        let margins = top.unwrap_or(0.0) + bottom.unwrap_or(0.0) + edges.high();
        let between = match (from_top, from_bottom) {
            (Some(top), Some(bottom)) => Some((area.height - top - bottom - margins).max(0.0)),
            _ => None,
        };
        let own = own.or(between);
        let mut content = match replaced {
            Some(size) => self.picture(node, size, &edges)?,
            None => self.alone(node, inside, own, &edges)?,
        };
        let tall = if from_ratio {
            own.unwrap_or(content.height).max(content.height)
        } else {
            own.filter(|_| !is_table).unwrap_or(content.height)
        };
        let tall = self.limit_height(&style, &edges, (tall, content.height), height);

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
        let (left, right) = (left.unwrap_or(0.0), right.unwrap_or(0.0));
        let (top, bottom) = (top.unwrap_or(0.0), bottom.unwrap_or(0.0));
        let from = (
            free.x - free.share.0 * (left + width + right),
            free.y - free.share.1 * (top + height + bottom),
        );
        let rect = Rect {
            x: x.map_or(from.0 + left, |x| area.x + x),
            y: y.map_or(from.1 + top, |y| area.y + y),
            width,
            height,
        };
        let inner = std::mem::take(&mut content.free);
        let mut fragment = Fragment {
            node: Some(node),
            style,
            rect,
            look: Look::default(),
            pieces: content.pieces,
        };
        let inner = self.settle(&mut fragment, &edges, inner)?;
        let inner = inner.into_iter().map(|one| one.from(rect.x, rect.y));
        Ok((fragment, inner.collect()))
    }

    /// A box in a line of text, with its margins as part of its height.
    fn atom(&mut self, node: usize, width: f64, height: Option<f64>) -> Result<Placed, PaintError> {
        let style = self.style(node);
        if style.is_vertical() != self.vertical {
            return self.turned(node, width, height);
        }
        // shortcut: it would need a turn too. No book does this, so do it if one is found.
        let is_other = style.writing_mode != self.mode;
        if is_other && (self.vertical && !self.stands() || style.is_sideways()) {
            return Err(self.unsupported(node, "`sideways` text in other vertical text"));
        }
        let style = self.sized(node, (width, height), (0.0, 0.0))?;
        let edges = Edges::of(&style, width);
        let replaced = match self.is_replaced(node) {
            true => Some(self.replaced(node, width, height, width)?),
            false => None,
        };
        let [_, right, _, left] = style
            .margin()
            .map(|one| one.map_or(0.0, |one| one.of(width)));
        let own_raw = self.own_height(&style, &edges, height);
        let own = style
            .width
            .map(|own| edges.inside(&style, own.of(width)))
            .or_else(|| {
                let h = own_raw?;
                let ratio = style.aspect_ratio?;
                Some(match style.box_sizing {
                    BoxSizing::Content => h * ratio,
                    BoxSizing::Border => ((h + edges.high()) * ratio - edges.wide()).max(0.0),
                })
            });
        let mut narrow = 0.0;
        let inside = match replaced.map(|(width, _)| width).or(own) {
            Some(own) if !is_table(style.display) => own,
            own => {
                let (least, most) = self.inside_widths(node)?;
                if is_table(style.display) {
                    narrow = least;
                }
                own.unwrap_or(most.min((width - left - right - edges.wide()).max(least)))
            }
        };
        let inside = self.limit_width(&style, &edges, inside, width);
        let inside = inside.max(narrow);
        let _from_ratio = own_raw.is_none() && replaced.is_none() && style.aspect_ratio.is_some();
        let own = replaced
            .map(|(_, height)| height)
            .or_else(|| self.ratio_height(&style, &edges, inside, own_raw));
        let content = match replaced {
            Some(size) => self.picture(node, size, &edges)?,
            None => self.alone(node, inside, own, &edges)?,
        };
        self.in_line(node, (width, height), &edges, (inside, own), content)
    }

    /// The rest of [`Self::atom`], which is apart from it as boxes that are in each other would else need
    /// a lot more of the stack.
    fn in_line(
        &mut self,
        node: usize,
        (width, height): (f64, Option<f64>),
        edges: &Edges,
        (inside, own): (f64, Option<f64>),
        mut content: Content,
    ) -> Result<Placed, PaintError> {
        let style = self.style(node);
        let [mut top, right, mut bottom, left] = style
            .margin()
            .map(|one| one.map_or(0.0, |one| one.of(width)));
        if style.is_mirrored() {
            (top, bottom) = (bottom, top);
        }
        let own = own.filter(|_| !is_table(style.display));
        let tall = own.unwrap_or(content.height);
        let tall = self.limit_height(&style, edges, (tall, content.height), height);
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
            look: Look::default(),
            pieces: content.pieces,
        };
        if style.position == Position::Relative {
            let (x, y) = moved(&style, width, height);
            fragment.rect.x += x;
            fragment.rect.y += if style.is_mirrored() { -y } else { y };
        }
        let whole = top + tall + edges.high() + bottom;
        let baseline = content.baseline.filter(|_| !style.clips());
        let baseline = baseline.map(|line| match style.is_mirrored() {
            true => line.y + fragment.rect.height - 2.0 * line.middle,
            false => line.y,
        });
        // Without a text, it is in the middle of a vertical line, and else on the baseline.
        let middle = self.stands().then(|| whole - top - (whole / 2.0).floor());
        let baseline = baseline.or(middle);
        let free = self.settle(&mut fragment, edges, inner)?;
        if style.is_mirrored() {
            if let Some(free) = free.first() {
                return Err(self.unsupported(free.node, "a position in a box of `vertical-lr`"));
            }
            crate::pages::mirror(&mut fragment);
        }
        Ok(Placed {
            fragment,
            top: Margin::of(right),
            bottom: Margin::of(whole),
            empty: false,
            first: None,
            baseline: baseline.map(|baseline| Baseline {
                y: top + baseline,
                middle: whole / 2.0,
            }),
            notes: Notes::default(),
            free,
        })
    }

    /// A block whose own lines go another way than the one around it.
    fn turned_block(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
    ) -> Result<Placed, PaintError> {
        let _ = std::mem::take(&mut self.near);
        let around = self.vertical;
        let view = self.view;
        let mode = self.mode;
        self.vertical = !around;
        self.mode = self.style(node).writing_mode;
        self.view = (view.1, view.0);
        let room = height.unwrap_or(view.1);
        let found = self.atom(node, room, Some(width));
        self.vertical = around;
        self.mode = mode;
        self.view = view;
        let found = found?;
        if let Some(free) = found.free.first() {
            return Err(self.unsupported(free.node, "a position in text that goes another way"));
        }
        let inside = found.fragment;
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: found.bottom.sum().max(width.min(found.bottom.sum())),
            height: inside.rect.x + inside.rect.width + found.top.sum(),
        };
        let style = Style {
            writing_mode: match mode {
                WritingMode::VerticalLeft => WritingMode::Vertical,
                mode => mode,
            },
            ..Style::default()
        };
        let (top, bottom) = (Margin::of(inside.rect.x), Margin::of(found.top.sum()));
        let inside_box = Rect {
            x: 0.0,
            y: 0.0,
            width: rect.width,
            height: inside.rect.width,
        };
        if self.book.flows
            && (inside_box.height > self.view.1 + TINY || inside_box.width > self.view.0 + TINY)
        {
            return Err(self.unsupported(
                node,
                "a block with another writing mode that does not fit on a page",
            ));
        }
        let inside = Fragment {
            rect: Rect {
                x: 0.0,
                ..inside.rect
            },
            ..inside
        };
        Ok(Placed {
            fragment: Fragment {
                node: None,
                style: Rc::new(style),
                rect: inside_box,
                look: Look::default(),
                pieces: vec![Piece::Turned(inside_box, inside)],
            },
            top,
            bottom,
            empty: false,
            first: None,
            baseline: None,
            notes: Notes::default(),
            free: Vec::new(),
        })
    }

    /// A box in a line whose own lines go the other way.
    fn turned(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
    ) -> Result<Placed, PaintError> {
        let around = self.vertical;
        let view = self.view;
        let mode = self.mode;
        self.vertical = !around;
        self.mode = self.style(node).writing_mode;
        self.view = (view.1, view.0);
        let room = height.unwrap_or(view.1);
        let found = self.atom(node, room, width.is_finite().then_some(width));
        self.vertical = around;
        self.mode = mode;
        self.view = view;
        let found = found?;
        if let Some(free) = found.free.first() {
            return Err(self.unsupported(free.node, "a position in text that goes another way"));
        }

        let inside = found.fragment;
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            width: found.bottom.sum(),
            height: inside.rect.x + inside.rect.width + found.top.sum(),
        };
        let style = Style {
            writing_mode: match mode {
                // Its lines are only put in the other order at the end.
                WritingMode::VerticalLeft => WritingMode::Vertical,
                mode => mode,
            },
            ..Style::default()
        };
        Ok(Placed {
            fragment: Fragment {
                node: None,
                style: Rc::new(style),
                rect,
                look: Look::default(),
                pieces: vec![Piece::Turned(rect, inside)],
            },
            top: Margin::default(),
            bottom: Margin::of(rect.height),
            empty: false,
            first: None,
            baseline: self.stands().then(|| Baseline {
                y: rect.height - (rect.height / 2.0).floor(),
                middle: rect.height / 2.0,
            }),
            notes: Notes::default(),
            free: Vec::new(),
        })
    }

    fn own_height(&self, style: &Style, edges: &Edges, around: Option<f64>) -> Option<f64> {
        let own = resolve(style.height, around)?;
        Some(match style.box_sizing {
            BoxSizing::Content => own,
            BoxSizing::Border => (own - edges.high()).max(0.0),
        })
    }

    fn ratio_height(
        &self,
        style: &Style,
        edges: &Edges,
        inside: f64,
        own: Option<f64>,
    ) -> Option<f64> {
        if own.is_some() {
            return own;
        }
        let ratio = style.aspect_ratio?;
        if ratio <= 0.0 || !ratio.is_finite() {
            return None;
        }
        Some(match style.box_sizing {
            BoxSizing::Content => inside / ratio,
            BoxSizing::Border => ((inside + edges.wide()) / ratio - edges.high()).max(0.0),
        })
    }

    /// The look of a box with pixels for words such as `fit-content`. `around` is the box that it is in, and
    /// `taken` is what it cannot have of that.
    fn sized(
        &mut self,
        node: usize,
        around: (f64, Option<f64>),
        taken: (f64, f64),
    ) -> Result<Rc<Style>, PaintError> {
        let style = self.style(node);
        let widths = [style.width, style.min_width, style.max_width];
        let heights = [style.height, style.min_height, style.max_height];
        let has_word = |all: [Auto; 3]| all.into_iter().flatten().any(Length::is_word);
        if !has_word(widths) && !has_word(heights) {
            return Ok(style);
        }
        let inside = match has_word(widths) && !self.is_replaced(node) {
            true => Some(self.inside_widths(node)?),
            false => None,
        };
        let mut taken = taken;
        if self.is_block(node) && !self.is_float(node) {
            // A margin that goes out of the box around is not in the room there.
            let parent = self.document.nodes[node].parent.unwrap_or(0);
            let edges = Edges::of(&self.style(parent), 0.0);
            let is_open = |edge: f64| edge == 0.0 && !self.is_apart(parent);
            let [top, _, bottom, _] = style.margin();
            for (margin, edge) in [(top, edges.top()), (bottom, edges.bottom())] {
                let margin = margin.map_or(0.0, |margin| margin.of(around.0));
                taken.1 -= if is_open(edge) { margin } else { 0.0 };
            }
        }
        Ok(without_words(&style, inside, around, taken))
    }

    fn limit_width(&self, style: &Style, edges: &Edges, width: f64, around: f64) -> f64 {
        let of = |side: Auto| side.map(|side| edges.inside(style, side.of(around)));
        let most = of(style.max_width).unwrap_or(f64::INFINITY);
        width.min(most).max(of(style.min_width).unwrap_or(0.0))
    }

    /// `content` is how high it is without a rule for it.
    fn limit_height(
        &self,
        style: &Style,
        edges: &Edges,
        (height, content): (f64, f64),
        around: Option<f64>,
    ) -> f64 {
        let less = match style.box_sizing {
            BoxSizing::Content => 0.0,
            BoxSizing::Border => edges.high(),
        };
        let of = |side: Auto| match side?.is_word() {
            true => Some(content),
            false => resolve(side, around).map(|side| (side - less).max(0.0)),
        };
        let most = of(style.max_height).unwrap_or(f64::INFINITY);
        height.min(most).max(of(style.min_height).unwrap_or(0.0))
    }

    /// Whether floats around a box do not go into it, and those in it not out of it.
    fn is_apart(&self, node: usize) -> bool {
        let style = self.style(node);
        style.clips()
            || node == 0
            || self.name(node) == "fieldset"
            || style.has_columns()
            || self.spans(node)
            || self.is_replaced(node)
            || is_table(style.display)
            || style.display.has_boxes()
            || matches!(style.display, Display::FlowRoot | Display::InlineBlock)
    }

    /// Everything in a box that keeps its floats and margins in.
    fn alone(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
        edges: &Edges,
    ) -> Result<Content, PaintError> {
        let floats = std::mem::take(&mut self.floats);
        let flow = std::mem::take(&mut self.flow);
        let near = Default::default();
        let mut content = self.content(node, width, height, edges, (false, false), near)?;
        let end = self.floats_end(Clear::Both);
        (self.floats, self.flow) = (floats, flow);
        content.height = content.height.max(end - edges.top());
        if let Some(legend) = self.legend(node) {
            self.put_legend((node, legend), width, edges, &mut content)?;
        }
        Ok(content)
    }

    /// Where the floats of a side end, and less than all places if there are none.
    fn floats_end(&self, side: Clear) -> f64 {
        let floats = self.floats.iter().filter(|one| match side {
            Clear::None | Clear::InlineStart | Clear::InlineEnd => false,
            Clear::Left => one.is_left,
            Clear::Right => !one.is_left,
            Clear::Both => true,
        });
        let ends = floats.map(|one| one.rect.y + one.rect.height);
        ends.fold(f64::NEG_INFINITY, f64::max)
    }

    /// What floats leave of `width` from `x` on for something from `y` on: where it starts, how wide it is,
    /// and the next place with more room.
    fn beside(&self, y: f64, high: f64, x: f64, width: f64) -> (f64, f64, Option<f64>) {
        let (mut start, mut end) = (x, x + width);
        let mut next = f64::INFINITY;
        for Floated {
            is_left,
            rect,
            shape,
        } in &self.floats
        {
            let bottom = rect.y + rect.height;
            if rect.y >= y + high.max(TINY) - TINY / 2.0 || bottom <= y + TINY {
                continue;
            }
            let (sx, sw) = match shape {
                Some(shape) => match shape_span(shape, *rect, y, y + high.max(TINY)) {
                    Some((x0, x1)) => (x0, (x1 - x0).max(0.0)),
                    None => continue,
                },
                None => (rect.x, rect.width),
            };
            let (from, to) = (start, end);
            match is_left {
                true => start = start.max(sx + sw),
                false => end = end.min(sx),
            }
            if (sx < x + width && sx + sw > x) || (from, to) != (start, end) {
                next = next.min(bottom);
            }
        }
        (
            start,
            (end - start).max(0.0),
            Some(next).filter(|next| next.is_finite()),
        )
    }

    /// Puts a float into the first place from `y` on that has room for it.
    fn float(
        &mut self,
        node: usize,
        placed: Placed,
        mut y: f64,
        (x, width): (f64, f64),
        out: &mut Content,
    ) {
        let style = self.style(node);
        let is_left = style.float == Float::Left;
        let (wide, high) = (self.atom_width(node, &placed, width), placed.bottom.sum());
        // It is never above one before it.
        let before = self.floats.last().map(|one| one.rect.y);
        y = y.max(before.unwrap_or(y)).max(self.floats_end(style.clear));
        let (start, room) = loop {
            match self.beside(y, high, x, width) {
                (_, room, Some(next)) if room < wide - TINY => y = next,
                (start, room, _) => break (start, room),
            }
        };
        let rect = Rect {
            x: if is_left { start } else { start + room - wide },
            y,
            width: wide,
            height: high,
        };
        let shape = match &style.shape_outside {
            BasicShape::None => None,
            other => Some(other.clone()),
        };
        self.floats.push(Floated {
            is_left,
            rect,
            shape,
        });
        let mut fragment = placed.fragment;
        // One whose lines go another way has a box around it.
        Rc::make_mut(&mut fragment.style).float = style.float;
        fragment.rect.x += rect.x - self.flow.0;
        fragment.rect.y += y - self.flow.1;
        let (x, y) = (fragment.rect.x, fragment.rect.y);
        out.free.extend(placed.free.into_iter().map(|free| Free {
            x: free.x + x,
            y: free.y + y,
            ..free
        }));
        out.floats.push(Piece::Block(fragment));
    }

    /// How much of a line something that is laid out by [`Self::atom`] needs.
    fn atom_width(&self, node: usize, atom: &Placed, width: f64) -> f64 {
        let style = self.style(node);
        // One whose lines go another way has its margins in it.
        let left = style
            .margin_left
            .filter(|_| style.is_vertical() == self.vertical);
        let left = left.map_or(0.0, |left| left.of(width));
        // `atom` puts its margin on the right in `top`.
        left + atom.fragment.rect.width + atom.top.sum()
    }

    /// Everything in a box whose inside is `width` wide. `collapse` is whether the margins of the first
    /// and last box in it go outside of it. `near` is the room of the notes before it, which is less than
    /// 0, and the margin.
    fn content(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
        edges: &Edges,
        collapse: (bool, bool),
        near: (f64, Margin),
    ) -> Result<Content, PaintError> {
        let style = self.style(node);
        if is_table(style.display) {
            return self.table(node, width, height, edges);
        }
        if style.display.has_boxes() {
            return self.boxes(node, width, height, edges);
        }
        let part = self.part.take();
        if part.is_none() && style.has_columns() {
            return self.columns(node, width, height, edges);
        }
        let children = match part {
            Some(part) => part,
            None => self.children(node)?,
        };
        let (left, top) = (edges.left(), edges.top());
        let mut out = Content {
            empty: true,
            ..Content::default()
        };
        let mut at = Flow {
            has_room: true,
            is_lines: true,
            ..Flow::default()
        };
        for child in children {
            match child {
                Child::Block(child) => {
                    let before = match (out.empty, collapse.0) {
                        (true, true) => (0.0, near.1.and(at.margin)),
                        (true, false) => Default::default(),
                        (false, _) => (at.below, at.margin),
                    };
                    at.is_lines = false;
                    at.is_first = out.empty && collapse.0;
                    at.floats = self.floats.len();
                    self.next_to(
                        child,
                        (width, height),
                        (left, top),
                        before,
                        &mut at,
                        &mut out,
                    )?;
                }
                Child::Free(node) => out.free.push(Free {
                    node,
                    share: (0.0, 0.0),
                    x: left,
                    y: top
                        + at.y
                        + if out.empty && collapse.0 {
                            0.0
                        } else {
                            at.margin.sum()
                        },
                }),
                Child::Lines(nodes, splits) => {
                    let start = if out.empty && collapse.0 {
                        0.0
                    } else {
                        at.margin.sum()
                    };
                    let before = match (out.empty, collapse.0) {
                        (true, true) => None,
                        (true, false) => Some((near.0, near.1.sum() + start + edges.padding[0])),
                        (false, _) => Some((at.below, start)),
                    };
                    let place = (left, top + at.y + start);
                    let is_first = out.empty;
                    let lines = self.lines(
                        node,
                        &nodes,
                        &splits,
                        (width, height),
                        place,
                        before,
                        is_first,
                    )?;
                    out.free.extend(lines.free);
                    out.pieces.extend(lines.floats);
                    if lines.height == 0.0 {
                        continue;
                    }
                    if out.empty && collapse.0 {
                        out.top = at.margin;
                        out.notes.above = lines.notes.above;
                    }
                    at.below = lines.notes.below;
                    at.has_room = true;
                    at.ends_cleared = false;
                    at.y += start + lines.height;
                    at.margin = Margin::default();
                    out.empty = false;
                    out.pieces.extend(lines.pieces);
                    out.first = out.first.or(lines.first);
                    out.baseline = lines.baseline.or(out.baseline);
                }
            }
        }
        if out.empty && collapse.0 {
            out.top = at.margin;
        } else if collapse.1 {
            if at.ends_cleared {
                at.y += std::mem::take(&mut at.margin).sum();
            }
            out.bottom = at.margin;
            out.notes.below = at.below;
            if at.below < 0.0 {
                out.notes.below = if at.has_room {
                    (at.below + edges.top()).min(0.0)
                } else {
                    0.0
                };
            }
        } else {
            let (room, padding) = (at.margin.sum(), edges.padding[2]);
            // Notes only go into the padding if there are just lines in the box.
            at.y += room + (at.below - if at.is_lines { padding } else { 0.0 }).max(0.0);
            if at.below <= 0.0 && at.has_room && edges.border[2] == 0.0 {
                out.notes.below = (at.below - room - padding + edges.top()).min(0.0);
            }
        }
        out.height = at.y.max(0.0);
        Ok(out)
    }

    /// Lays out a block below what is in `out`, and next to floats if there are some.
    fn next_to(
        &mut self,
        node: usize,
        (width, height): (f64, Option<f64>),
        (left, top): (f64, f64),
        before: (f64, Margin),
        at: &mut Flow,
        out: &mut Content,
    ) -> Result<(), PaintError> {
        // Boxes that are in each other all have one of these on the stack, so the rest is not in here.
        let flow = self.flow;
        let mut own = self.margin_above(node, width);
        let mut is_again = false;
        loop {
            let place = self.place(node, width, (left, top + at.y), at.above(own))?;
            self.flow = (flow.0 + left + place.x, place.y);
            self.near = before;
            let placed = match is_table(self.display(node)) {
                true => self.table_block(node, place.room, height)?,
                false => self.block(node, place.room, height)?,
            };
            self.flow = flow;
            // shortcut: each box in one that is laid out again takes twice as long, so this stops at some
            // point. One that is inside of eight others can then be next to the wrong part of a float.
            if !is_again && self.again < 8 && self.is_wrong(at, top, placed.top, place.start) {
                self.floats.truncate(at.floats);
                own = placed.top;
                is_again = true;
                self.again += 1;
                continue;
            }
            self.again -= usize::from(is_again);
            let lowest = self.lowest(node, &placed, top, at, place.y);
            self.add_block(placed, (left + place.x, top), lowest, at, out);
            return Ok(());
        }
    }

    fn display(&self, node: usize) -> Display {
        self.style(node).display
    }

    fn margin_above(&self, node: usize, width: f64) -> Margin {
        let margin = self.style(node).margin_top;
        Margin::of(margin.map_or(0.0, |margin| margin.of(width)))
    }

    /// Whether something was laid out next to the wrong part of a float.
    fn is_wrong(&self, at: &Flow, top: f64, own: Margin, expected: f64) -> bool {
        let end = self.floats_end(Clear::Both);
        let is_near = self.floats.len() > at.floats || end > self.flow.1 + top + at.y;
        is_near && (at.above(own) - expected).abs() > TINY
    }

    /// Where a box starts that floats move down to `y`.
    fn lowest(&self, node: usize, placed: &Placed, top: f64, at: &Flow, y: f64) -> Option<f64> {
        let margin = at.above(placed.top);
        // Chromium also has the margins around an empty box apart if a float ends further from the top of
        // the box around it than they are high.
        let far = self.floats_end(self.style(node).clear) - self.flow.1;
        let is_apart = placed.empty && !at.is_first && far > margin + TINY;
        Some(y).filter(|&y| is_apart || y > self.flow.1 + top + at.y + margin + TINY)
    }

    /// Where a block goes that has this margin above it, with the floats that are there so far.
    fn place(
        &mut self,
        node: usize,
        width: f64,
        (left, top): (f64, f64),
        start: f64,
    ) -> Result<Place, PaintError> {
        let mut place = Place {
            x: 0.0,
            y: self.flow.1 + top + start,
            room: width,
            start,
        };
        if self.floats.is_empty() {
            return Ok(place);
        }
        place.y = place.y.max(self.floats_end(self.style(node).clear));
        if !self.is_apart(node) {
            return Ok(place);
        }
        let (least, is_fixed) = self.least_width(node, width)?;
        let from = self.flow.0 + left;
        loop {
            let (x, free, next) = self.beside(place.y, 0.0, from, width);
            if let Some(next) = next.filter(|_| free < least - TINY) {
                place.y = next;
                continue;
            }
            place.x = x - from;
            // A part of its width is one of the box around, also next to a float.
            place.room = if is_fixed { width } else { free };
            return Ok(place);
        }
    }

    /// How wide a box has to be with its margins, and whether it says that itself.
    fn least_width(&mut self, node: usize, width: f64) -> Result<(f64, bool), PaintError> {
        let style = self.style(node);
        let Some(own) = style.width.filter(|own| !own.is_word()) else {
            return Ok((self.outside_widths(node)?.0, false));
        };
        let edges = Edges::of(&style, width);
        let margins = [style.margin_left, style.margin_right]
            .into_iter()
            .flatten();
        let margins: f64 = margins.map(|one| one.of(width)).sum();
        Ok((
            edges.inside(&style, own.of(width)) + edges.wide() + margins,
            true,
        ))
    }

    /// Puts a block that is laid out below what is in `out`. Its inside starts at `left` and `top`.
    fn add_block(
        &self,
        mut placed: Placed,
        (left, top): (f64, f64),
        lowest: Option<f64>,
        at: &mut Flow,
        out: &mut Content,
    ) {
        let start = at.margin.and(placed.top);
        at.has_room = !placed.empty || lowest.is_some();
        at.ends_cleared = placed.empty && (lowest.is_some() || at.ends_cleared);
        if let Some(lowest) = lowest {
            // It is below the place it would have had, so no margin goes through it.
            at.y = lowest - self.flow.1 - top;
            if at.is_first {
                out.top = at.margin;
            }
            if placed.empty {
                // Its own margins still go through it.
                at.y -= placed.top.sum();
                placed.bottom = placed.top.and(placed.bottom);
                placed.empty = false;
            }
        } else if placed.empty {
            if !at.is_first && self.floats.len() > at.floats {
                placed.fragment.rect.y += start.sum();
            }
        } else if at.is_first {
            out.top = start;
            out.notes.above = placed.notes.above;
            out.notes.is_deep = true;
        } else {
            let room = start.sum();
            if placed.notes.is_deep {
                at.below = at.below.max(0.0);
            }
            at.y += room + pushed(at.below, room, placed.notes.above);
        }
        // Shift split block children by any `position: relative` inline ancestor between `child`
        // and this container (CSS 2.1 §9.2.1.1 / `bi2`).
        let mut rel_x = 0.0;
        let mut rel_y = 0.0;
        if let Some(child) = placed.fragment.node {
            let mut cur = self.document.nodes[child].parent;
            while let Some(anc) = cur {
                if self.is_block(anc) {
                    break;
                }
                let anc_style = self.style(anc);
                if anc_style.position == Position::Relative {
                    let (dx, dy) = moved(&anc_style, placed.fragment.rect.width, None);
                    rel_x += dx;
                    rel_y += dy;
                }
                cur = self.document.nodes[anc].parent;
            }
        }
        placed.fragment.rect.x += left + rel_x;
        placed.fragment.rect.y += top + at.y + rel_y;
        let rect = placed.fragment.rect;
        out.free.extend(placed.free.into_iter().map(|free| Free {
            x: free.x + rect.x,
            y: free.y + rect.y,
            ..free
        }));
        if let Some(first) = placed.first {
            out.first.get_or_insert(first.down(rect.y));
        }
        if let Some(baseline) = placed.baseline {
            out.baseline = Some(baseline.down(rect.y));
        }
        if placed.empty {
            at.margin = start.and(placed.bottom);
        } else {
            out.empty = false;
            at.margin = placed.bottom;
            at.below = placed.notes.below;
            // Not from `rect`, which `position: relative` moves.
            at.y += rect.height;
        }
        out.pieces.push(Piece::Block(placed.fragment));
    }

    fn stack(&mut self, node: usize) -> Result<Rc<Stack>, PaintError> {
        if let Some(ov) = &self.fl_overrides {
            if let Some(stack) = ov.stacks.get(&node) {
                return Ok(Rc::clone(stack));
            }
            let (style, kind) = (self.style(node), self.text_kind(node));
            let stack = self
                .book
                .fonts
                .stack(&style, kind, self.book.faces, self.book.files)?;
            let stack = Rc::new(stack);
            if let Some(ov) = &mut self.fl_overrides {
                ov.stacks.insert(node, Rc::clone(&stack));
            }
            return Ok(stack);
        }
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
        let language = self.document.language(node);
        TextKind {
            language: language.unwrap_or(self.book.language),
            flows: self.book.flows,
        }
    }

    /// Takes the texts and elements of lines apart, in the lines of `container`.
    fn units(
        &mut self,
        container: usize,
        nodes: &[usize],
        splits: &[Split],
    ) -> Result<Rc<Units>, PaintError> {
        let first = nodes.first().copied().unwrap_or(container);
        if splits.is_empty()
            && self.fl_overrides.is_none()
            && let Some(units) = self.units.get(&first)
        {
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
            let marker_node = self.document.nodes[container]
                .children
                .iter()
                .copied()
                .find(|&child| {
                    self.document
                        .element(child)
                        .is_some_and(|one| one.name == "::marker")
                });
            let text_node = marker_node.unwrap_or(container);
            let custom_content = marker_node.is_some_and(|m| self.style(m).content.is_some());
            if !custom_content
                && let Some(BgImage::Url { link, base }) = &style.list_style_image
                && let Some(pic) = self.inline_pic(text_node, base, link)?
            {
                units.push(Unit::Picture(pic));
                units.push(Unit::Text(text_node, "\u{2002}".to_owned()));
            } else {
                let custom_text = marker_node
                    .filter(|&m| self.style(m).content.is_some())
                    .map(|m| self.document.text(m));
                let text = custom_text.unwrap_or_else(|| match style.list_style_text.as_deref() {
                    Some(custom) => custom.to_owned(),
                    None => match style.list_style {
                        ListStyle::Disc => "\u{2022} ".to_owned(),
                        ListStyle::Circle => "\u{25E6} ".to_owned(),
                        ListStyle::Square => "\u{25AA} ".to_owned(),
                        kind => self.number(container, kind),
                    },
                });
                units.push(Unit::Text(text_node, text));
            }
        }
        // Not only left out later: a font can have another shape for a letter after a space.
        let mut space = true;
        for (idx, &node) in nodes.iter().enumerate() {
            for split in splits.iter().filter(|s| s.start == idx) {
                units.push(Unit::Open(split.node));
            }
            self.take_apart(container, node, &mut units, &mut space)?;
            for split in splits.iter().rev().filter(|s| s.end == Some(idx + 1)) {
                units.push(Unit::Close(split.node));
            }
        }
        for split in splits.iter().rev().filter(|s| s.end.is_none()) {
            units.push(Unit::Close(split.node));
        }
        let (para_rtl, unit_bidi) = self.compute_bidi(container, &units);
        let (mut units, levels) = self.shaped(units, unit_bidi)?;
        self.make_room(&mut units);
        let units = Rc::new(Units {
            breaks: self.breaks(&units),
            levels,
            all: units,
            splits: splits.to_vec(),
            para_rtl,
        });
        if splits.is_empty() && self.fl_overrides.is_none() {
            self.units.insert(first, Rc::clone(&units));
        }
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
        if style.is_out() {
            units.push(Unit::Free(node));
        } else if name == "br" {
            units.push(Unit::Break(style.clear));
            *space = true;
        } else if self.is_float(node) {
            units.push(Unit::Float(node));
        } else if self.is_atom(node) {
            units.push(Unit::Atom(node));
            *space = false;
        } else {
            units.push(Unit::Open(node));
            if style.display == Display::Ruby {
                self.ruby(container, node, units, space)?;
            } else if self
                .document
                .element(node)
                .is_some_and(|e| e.is_generated())
                && let Some(content) = style.content.clone()
                && content.len() > 1
                && content.iter().any(|s| matches!(s, Say::Image(_)))
            {
                let mut imgs = content.iter().filter_map(|s| match s {
                    Say::Image(BgImage::Url { link, base }) => Some((base, link)),
                    _ => None,
                });
                let raw = self.document.text(node);
                let mut first = true;
                for part in raw.split('\u{FFFC}') {
                    if !first
                        && let Some((base, link)) = imgs.next()
                        && let Some(pic) = self.inline_pic(node, base, link)?
                    {
                        units.push(Unit::Picture(pic));
                        *space = false;
                    }
                    first = false;
                    if !part.is_empty() {
                        self.letters(node, part, units, space)?;
                    }
                }
            } else {
                for child in self.children_of(node) {
                    self.take_apart(container, child, units, space)?;
                }
            }
            units.push(Unit::Close(node));
        }
        Ok(())
    }

    fn inline_pic(
        &mut self,
        node: usize,
        base: &str,
        link: &str,
    ) -> Result<Option<InlinePic>, PaintError> {
        let from = if base.is_empty() {
            self.book.path
        } else {
            base
        };
        let (width, height, content) = match self.image_from(node, from, link)? {
            Source::Pixels(at) => {
                let (w, h) = self.size(at);
                (w, h, InlinePicKind::Pixels(at))
            }
            Source::Svg(found) => {
                let (w, h) = svg::size_of(&found);
                let drawing = Svg::of_file(&found, link, (w, h), self.svg_book(node))?;
                (w, h, InlinePicKind::Svg(Rc::new(drawing)))
            }
        };
        Ok(Some(InlinePic {
            node,
            width,
            height,
            content,
        }))
    }

    /// Texts that each have a note after them.
    fn ruby(
        &mut self,
        container: usize,
        node: usize,
        units: &mut Vec<Unit>,
        space: &mut bool,
    ) -> Result<(), PaintError> {
        let mut base = Vec::new();
        for child in self.children_of(node) {
            if self.is_blank(child) {
                continue;
            }
            if self.style(child).display != Display::RubyText {
                self.take_apart(container, child, &mut base, space)?;
                continue;
            }
            let mut text = Vec::new();
            for inner in self.children_of(child) {
                self.take_apart(container, inner, &mut text, &mut true)?;
            }
            let mut letters = Vec::new();
            let (_, ruby_bidi) = self.compute_bidi(child, &text);
            let (shaped_text, _) = self.shaped(text, ruby_bidi)?;
            for unit in shaped_text {
                match unit {
                    Unit::Letters(one) => letters.push(one),
                    Unit::Open(_) | Unit::Close(_) | Unit::Break(_) => {}
                    _ => return Err(self.unsupported(child, "more than text")),
                }
            }
            letters.truncate(
                letters
                    .iter()
                    .rposition(|one| !one.space)
                    .map_or(0, |at| at + 1),
            );
            if letters.is_empty() {
                units.append(&mut base);
                continue;
            }
            units.push(Unit::Noted(0.0));
            units.append(&mut base);
            units.push(Unit::Note(Note {
                node: child,
                letters,
                less: 0.0,
            }));
        }
        units.append(&mut base);
        Ok(())
    }

    /// Makes a text wider that has a longer note, and lets that be next to other text a little.
    fn make_room(&self, units: &mut [Unit]) {
        let mut start = None;
        for at in 0..units.len() {
            let (from, (width, note_style)) = match (&units[at], start) {
                (Unit::Noted(_), _) => {
                    start = Some(at);
                    continue;
                }
                (Unit::Note(note), Some(from)) => {
                    let note_style = self.style(note.node);
                    if note_style.ruby_position == RubyPosition::InterCharacter {
                        start = None;
                        continue;
                    }
                    let width = note.letters.iter().map(|one| one.width).sum::<f64>();
                    (from, (width, note_style))
                }
                _ => continue,
            };
            let em = note_style.em();
            start = None;
            let mut base: Vec<&mut Letters> = Vec::new();
            for unit in &mut units[from..at] {
                if let Unit::Letters(letters) = unit {
                    base.push(letters);
                }
            }
            let rest = width - base.iter().map(|one| one.width).sum::<f64>();
            if rest <= 0.0 {
                continue;
            }
            let side = match base.len() {
                0 => 0.0,
                count => match note_style.ruby_align {
                    RubyAlign::Start => {
                        base[count - 1].widen(0.0, rest);
                        0.0
                    }
                    RubyAlign::SpaceBetween if count > 1 => {
                        let gap = rest / (count - 1) as f64;
                        for (idx, one) in base.iter_mut().enumerate() {
                            if idx > 0 {
                                one.widen(gap, 0.0);
                            }
                        }
                        0.0
                    }
                    RubyAlign::SpaceAround if base.iter().all(|one| is_wide_text(&one.text)) => {
                        let side = rest / count as f64 / 2.0;
                        for one in base {
                            one.widen(side, side);
                        }
                        side
                    }
                    _ => {
                        base[0].widen(rest / 2.0, 0.0);
                        base[count - 1].widen(0.0, rest / 2.0);
                        rest / 2.0
                    }
                },
            };
            let less = if note_style.ruby_overhang == RubyOverhang::None {
                0.0
            } else {
                side.min(em / 2.0)
            };
            let is_edge = |unit: &&Unit| matches!(unit, Unit::Open(_) | Unit::Close(_));
            let is_text = |unit: Option<&Unit>| matches!(unit, Some(Unit::Letters(_)));
            let before = is_text(units[..from].iter().rev().find(|unit| !is_edge(unit)));
            let after = is_text(units[at + 1..].iter().find(|unit| !is_edge(unit)));
            if let Unit::Noted(size) = &mut units[from] {
                *size = if before { -less } else { 0.0 };
            }
            if let Unit::Note(note) = &mut units[at] {
                note.less = if after { less } else { 0.0 };
            }
        }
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
        let text = transformed(text, style.text_transform.case);
        for (number, line) in text.split('\n').enumerate() {
            if number > 0 && kept.keeps_lines() {
                units.push(Unit::Break(Clear::None));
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
                    '\t' => {
                        out.push('\t');
                        *space = false;
                    }
                    '\r' => {}
                    _ => {
                        out.push(letter);
                        *space = false;
                    }
                }
            }
            if style.text_transform.wide {
                out = out.chars().map(widened).collect();
            }
            if style.text_transform.kana {
                out = out.chars().map(full_size).collect();
            }
            if style.hyphens == Hyphens::Auto
                && let Some(lang) = hyphenation_lang(self.text_kind(node).language)
            {
                out = insert_soft_hyphens(&out, lang);
            }
            if !out.is_empty() {
                units.push(Unit::Text(node, out));
            }
        }
        Ok(())
    }

    /// Runs UAX #9 bidi resolution over a paragraph's logical units.
    /// Returns `(para_rtl, per_unit_levels)` where `per_unit_levels` is empty for pure LTR.
    fn compute_bidi(&self, container: usize, units: &[Unit]) -> (bool, Vec<Vec<u8>>) {
        let style = self.style(container);
        let is_plaintext = style.unicode_bidi == UnicodeBidi::Plaintext;
        let container_rtl = style.is_rtl();
        let has_bidi_ctrl = units.iter().any(
            |u| matches!(u, Unit::Open(n) if self.style(*n).unicode_bidi != UnicodeBidi::Normal),
        );
        let has_rtl_char = units.iter().any(|u| match u {
            Unit::Text(_, s) => s.chars().any(is_maybe_rtl),
            _ => false,
        });
        if !container_rtl && !is_plaintext && !has_bidi_ctrl && !has_rtl_char {
            return (false, Vec::new());
        }

        let mut text = String::new();
        let mut ranges: Vec<Option<(usize, usize)>> = Vec::with_capacity(units.len());
        let mut open_stack: Vec<(&'static str, &'static str)> = Vec::new();
        let mut close_map: HashMap<usize, (&'static str, &'static str)> = HashMap::new();
        for unit in units {
            match unit {
                Unit::Open(node) => {
                    let s = self.style(*node);
                    let pair = match (s.unicode_bidi, s.is_rtl()) {
                        (UnicodeBidi::Normal, _) => None,
                        (UnicodeBidi::Embed, false) => Some(("\u{202A}", "\u{202C}")),
                        (UnicodeBidi::Embed, true) => Some(("\u{202B}", "\u{202C}")),
                        (UnicodeBidi::BidiOverride, false) => Some(("\u{202D}", "\u{202C}")),
                        (UnicodeBidi::BidiOverride, true) => Some(("\u{202E}", "\u{202C}")),
                        (UnicodeBidi::Isolate, false) => Some(("\u{2066}", "\u{2069}")),
                        (UnicodeBidi::Isolate, true) => Some(("\u{2067}", "\u{2069}")),
                        (UnicodeBidi::Plaintext, _) => Some(("\u{2068}", "\u{2069}")),
                        (UnicodeBidi::IsolateOverride, false) => {
                            Some(("\u{2066}\u{202D}", "\u{202C}\u{2069}"))
                        }
                        (UnicodeBidi::IsolateOverride, true) => {
                            Some(("\u{2067}\u{202E}", "\u{202C}\u{2069}"))
                        }
                    };
                    let start = text.len();
                    if let Some(pair) = pair {
                        text.push_str(pair.0);
                        open_stack.push(pair);
                        close_map.insert(*node, pair);
                    }
                    ranges.push(Some((start, text.len())));
                }
                Unit::Close(node) => {
                    let start = text.len();
                    if let Some(pair) = close_map.remove(node) {
                        text.push_str(pair.1);
                        if let Some(pos) = open_stack.iter().rposition(|p| *p == pair) {
                            open_stack.remove(pos);
                        }
                    }
                    ranges.push(Some((start, text.len())));
                }
                Unit::Text(_, s) => {
                    let start = text.len();
                    text.push_str(s);
                    ranges.push(Some((start, text.len())));
                }
                Unit::Atom(_) | Unit::Picture(_) => {
                    let start = text.len();
                    text.push('\u{FFFC}');
                    ranges.push(Some((start, text.len())));
                }
                Unit::Break(_) => {
                    let start = text.len();
                    if is_plaintext {
                        text.push('\n');
                    } else {
                        for &(_, close) in open_stack.iter().rev() {
                            text.push_str(close);
                        }
                        text.push('\n');
                        for &(open, _) in &open_stack {
                            text.push_str(open);
                        }
                    }
                    ranges.push(Some((start, start + 1)));
                }
                _ => ranges.push(None),
            }
        }
        let default_level = if is_plaintext {
            None
        } else if container_rtl {
            Some(Level::rtl())
        } else {
            Some(Level::ltr())
        };
        let bidi = BidiInfo::new(&text, default_level);
        let para_rtl = bidi
            .paragraphs
            .first()
            .map_or(container_rtl, |p| p.level.is_rtl());
        if !para_rtl && !bidi.has_rtl() {
            return (false, Vec::new());
        }
        let base_num = if para_rtl { 1u8 } else { 0u8 };
        let mut out = Vec::with_capacity(units.len());
        for (unit, range) in units.iter().zip(ranges) {
            match (unit, range) {
                (Unit::Text(_, s), Some((start, end))) => {
                    let slice = bidi.levels.get(start..end).unwrap_or(&[]);
                    let mut lv = Vec::with_capacity(s.len());
                    for i in 0..s.len() {
                        lv.push(slice.get(i).map_or(base_num, |l| l.number()));
                    }
                    out.push(lv);
                }
                (_, Some((start, _))) => {
                    let l = bidi.levels.get(start).map_or(base_num, |l| l.number());
                    out.push(vec![l]);
                }
                _ => out.push(vec![base_num]),
            }
        }
        (para_rtl, out)
    }

    /// Finds the glyphs for all texts. Those that look the same are one text also if an element starts or
    /// ends between them, as letters move closer together there too.
    fn shaped(
        &mut self,
        units: Vec<Unit>,
        bidi: Vec<Vec<u8>>,
    ) -> Result<(Vec<Unit>, Vec<u8>), PaintError> {
        let has_bidi = !bidi.is_empty();
        let mut out = Vec::with_capacity(units.len());
        let mut out_levels = if has_bidi {
            Vec::with_capacity(units.len())
        } else {
            Vec::new()
        };
        let mut iter = units
            .into_iter()
            .enumerate()
            .map(|(i, u)| (u, bidi.get(i).cloned().unwrap_or_default()))
            .peekable();
        while let Some((unit, mut levels)) = iter.next() {
            let Unit::Text(first, mut text) = unit else {
                out.push(unit);
                if has_bidi {
                    out_levels.push(levels.first().copied().unwrap_or(0));
                }
                continue;
            };
            // Where each element with a text starts in it, and what else is between them.
            let mut nodes = vec![(0, first)];
            let mut edges: Vec<(usize, Unit, u8)> = Vec::new();
            while let Some((next, next_lv)) = iter.next_if(|(next, _)| match next {
                Unit::Text(node, _) => self.looks_same(first, *node),
                Unit::Open(node) => {
                    self.side(*node, 0.0, true) == 0.0
                        && self.style(*node).unicode_bidi == UnicodeBidi::Normal
                }
                Unit::Close(node) => {
                    self.side(*node, 0.0, false) == 0.0
                        && self.style(*node).unicode_bidi == UnicodeBidi::Normal
                }
                _ => false,
            }) {
                match next {
                    Unit::Text(node, more) => {
                        nodes.push((text.len(), node));
                        text.push_str(&more);
                        if has_bidi {
                            levels.extend_from_slice(&next_lv);
                        }
                    }
                    edge => edges.push((text.len(), edge, next_lv.first().copied().unwrap_or(0))),
                }
            }
            let mut edges = edges.into_iter().peekable();
            let lv_slice = if has_bidi {
                Some(levels.as_slice())
            } else {
                None
            };
            for (at, letters) in self.shape(&text, &nodes, lv_slice)? {
                while let Some((_, edge, elv)) = edges.next_if(|&(place, ..)| place <= at) {
                    out.push(edge);
                    if has_bidi {
                        out_levels.push(elv);
                    }
                }
                if has_bidi {
                    out_levels.push(letters.bidi_level);
                }
                out.push(Unit::Letters(letters));
            }
            for (_, edge, elv) in edges {
                out.push(edge);
                if has_bidi {
                    out_levels.push(elv);
                }
            }
        }
        Ok((out, out_levels))
    }

    fn looks_same(&self, one: usize, other: usize) -> bool {
        let (a, b) = (self.style(one), self.style(other));
        one == other
            || a.text_combine == TextCombine::None
                && b.text_combine == TextCombine::None
                && a.text_orientation == b.text_orientation
                && a.font_family == b.font_family
                && a.font_size == b.font_size
                && a.font_weight == b.font_weight
                && a.font_style == b.font_style
                && a.caps == b.caps
                && a.font_kerning == b.font_kerning
                && a.font_variant_ligatures == b.font_variant_ligatures
                && a.font_variant_numeric == b.font_variant_numeric
                && a.font_variant_east_asian == b.font_variant_east_asian
                && a.font_variant_position == b.font_variant_position
                && a.font_feature_settings == b.font_feature_settings
                && a.font_variation_settings == b.font_variation_settings
                && a.font_stretch == b.font_stretch
                && a.font_size_adjust == b.font_size_adjust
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
        levels: Option<&[u8]>,
    ) -> Result<Vec<(usize, Letters)>, PaintError> {
        let combine = match nodes {
            // One with this is always alone, see `looks_same`.
            [(_, node), ..] if self.stands() => self.style(*node).text_combine,
            _ => TextCombine::None,
        };
        let (TextCombine::Digits(most), Some(&(_, node))) = (combine, nodes.first()) else {
            return self.shape_all(text, nodes, levels);
        };
        let mut out = Vec::new();
        let is_digit = |byte: &u8| byte.is_ascii_digit();
        let mut at = 0;
        for part in text.as_bytes().chunk_by(|a, b| is_digit(a) == is_digit(b)) {
            // A digit is never in the middle of another character.
            let part = &text[at..at + part.len()];
            if part.starts_with(|one: char| one.is_ascii_digit()) && part.len() <= usize::from(most)
            {
                out.push((at, self.combined(node, part)?));
            } else {
                let sub = levels.and_then(|lv| lv.get(at..at + part.len()));
                let all = self.shape_all(part, &[(0, node)], sub)?;
                out.extend(all.into_iter().map(|(place, one)| (at + place, one)));
            }
            at += part.len();
        }
        Ok(out)
    }

    fn shape_all(
        &mut self,
        text: &str,
        nodes: &[(usize, usize)],
        levels: Option<&[u8]>,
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
        if self.stands() && style.text_combine == TextCombine::All {
            let text = text.trim_matches(is_space);
            return match text.is_empty() {
                true => Ok(out),
                false => Ok(vec![(0, self.combined(node, text)?)]),
            };
        }
        // Where another font starts, whether its letters are upright in vertical text, whether they
        // are made into small capitals, and the bidi embedding level.
        let mut runs: Vec<(usize, Arc<Face>, bool, bool, u8)> = Vec::new();
        for (at, letter) in text.char_indices() {
            let last = runs.last().map(|(_, face, ..)| face);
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
            let is_upright = match runs.last() {
                Some(&(.., last, _, _)) if joins(letter) => last,
                _ => self.stands() && is_upright(letter, style.text_orientation),
            };
            let eff_caps = match style.caps {
                // CSS Fonts 4 §6.5.2: fall back from petite-caps to small-caps when `pcap` is absent.
                Caps::Petite if !face.has_small('x', Caps::Petite)? => Caps::Small,
                Caps::AllPetite
                    if !face.has_small('x', Caps::AllPetite)?
                        || !face.has_small('X', Caps::AllPetite)? =>
                {
                    Caps::AllSmall
                }
                other => other,
            };
            let is_made = match (eff_caps, runs.last()) {
                (Caps::Normal, _) => false,
                (_, Some(&(.., last, _))) if joins(letter) => last,
                (Caps::Small | Caps::Petite, _) if !letter.is_lowercase() => false,
                (caps @ (Caps::Small | Caps::Petite), _) => !face.has_small(letter, caps)?,
                // Without them in the font, this is for digits and all others too.
                (caps @ (Caps::AllSmall | Caps::AllPetite), _) => {
                    !face.has_small('x', caps)? || !face.has_small('X', caps)?
                }
                (Caps::Unicase | Caps::Titling, _) => false,
            };
            let level = match runs.last() {
                Some(&(.., last_lv)) if joins(letter) => last_lv,
                _ => levels.and_then(|lv| lv.get(at).copied()).unwrap_or(0),
            };
            let is_same = |(_, last, way, made, lv): &(usize, Arc<Face>, bool, bool, u8)| {
                Arc::ptr_eq(last, &face) && (*way, *made, *lv) == (is_upright, is_made, level)
            };
            if !runs.last().is_some_and(is_same) {
                runs.push((at, face, is_upright, is_made, level));
            }
        }

        let em = style.em();
        let spacing = style.letter_spacing.of(em);
        let word_spacing = style.word_spacing.of(em);
        let extra = style.font_features();
        for (number, (start, face, is_upright, is_made, level)) in runs.iter().enumerate() {
            let level = *level;
            let is_rtl = level % 2 == 1;
            let face = face.with_variations(style.font_stretch, &style.font_variation_settings);
            let end = runs
                .get(number + 1)
                .map_or(text.len(), |(start, ..)| *start);
            let run = &text[*start..end];
            let base_size = style.font_size_adjust.map_or(style.em(), |want| {
                (style.em() * want / face.x_height()).max(0.0)
            });
            let size = if *is_made {
                base_size * SMALL
            } else {
                base_size
            };
            let mut glyphs = match (is_upright, is_made, is_rtl) {
                (false, true, false) => face.shape_with(
                    &run.to_uppercase(),
                    size,
                    spacing == 0.0,
                    Caps::Normal,
                    &extra,
                )?,
                (false, true, true) => face.shape_rtl_with(
                    &run.to_uppercase(),
                    size,
                    spacing == 0.0,
                    Caps::Normal,
                    &extra,
                )?,
                (true, true, _) => face.shape_down_with(&run.to_uppercase(), size, &extra)?,
                (true, false, _) => face.shape_down_with(run, size, &extra)?,
                (false, false, rtl) => {
                    let eff_caps = match style.caps {
                        Caps::Petite if !face.has_small('x', Caps::Petite)? => Caps::Small,
                        Caps::AllPetite
                            if !face.has_small('x', Caps::AllPetite)?
                                || !face.has_small('X', Caps::AllPetite)? =>
                        {
                            Caps::AllSmall
                        }
                        other => other,
                    };
                    if rtl {
                        face.shape_rtl_with(run, size, spacing == 0.0, eff_caps, &extra)?
                    } else {
                        face.shape_with(run, size, spacing == 0.0, eff_caps, &extra)?
                    }
                }
            };
            if *is_made {
                // A letter can become two, which are both at its place.
                let places = run.char_indices().flat_map(|(at, letter)| {
                    let size: usize = letter.to_uppercase().map(char::len_utf8).sum();
                    std::iter::repeat_n(at, size)
                });
                let places: Vec<usize> = places.collect();
                for one in &mut glyphs {
                    one.at = places.get(one.at).copied().unwrap_or(run.len());
                }
            }
            // Precompute sorted unique cluster start offsets so RTL clusters (which HarfRust
            // emits in visual left-to-right order with decreasing byte indices) slice accurately.
            let mut cluster_starts: Vec<usize> = glyphs.iter().map(|g| g.at).collect();
            if is_rtl {
                cluster_starts.sort_unstable();
                cluster_starts.dedup();
            }
            let own = face.metrics(style.em());
            // Letters on their side are in the middle of the line too.
            let down = match self.stands() {
                true => (own.ascent - own.descent) / 2.0,
                false => 0.0,
            };
            let place = |glyph: &Glyph, start: f64| match is_upright {
                true => (glyph.id, start - glyph.y, -glyph.x),
                false => (glyph.id, start + glyph.x, down - glyph.y),
            };
            let mut run_out = Vec::with_capacity(glyphs.len());
            let mut glyphs = glyphs.iter().peekable();
            while let Some(first) = glyphs.next() {
                let mut width = first.advance;
                let mut placed = vec![place(first, 0.0)];
                while let Some(more) = glyphs.next_if(|one| one.at == first.at) {
                    placed.push(place(more, width));
                    width += more.advance;
                }
                let end = if is_rtl {
                    match cluster_starts.binary_search(&first.at) {
                        Ok(idx) => cluster_starts.get(idx + 1).copied().unwrap_or(run.len()),
                        Err(idx) => cluster_starts.get(idx).copied().unwrap_or(run.len()),
                    }
                } else {
                    glyphs.peek().map_or(run.len(), |next| next.at)
                };
                let letters = run.get(first.at..end).unwrap_or_default();
                if placed.iter().any(|&(glyph, ..)| face.is_drawing(glyph)) {
                    let node = node_at(*start + first.at);
                    return Err(self.unsupported(node, format!("`{letters}` in colors")));
                }
                if letters == " " || letters == "\u{A0}" {
                    width += word_spacing;
                }
                let mut tab_stop = None;
                if letters == "\t" {
                    let stop = match style.tab_size {
                        TabSize::Spaces(count) => {
                            let sp = face.shape(" ", style.em(), false)?;
                            let adv: f64 = sp.iter().map(|one| one.advance).sum();
                            count * (adv + spacing + word_spacing)
                        }
                        TabSize::Length(length) => length.value,
                    };
                    placed.clear();
                    width = 0.0;
                    tab_stop = Some(stop.max(0.0));
                }
                let mut hyphen = None;
                if letters == "\u{AD}" {
                    if style.hyphens == Hyphens::None {
                        continue;
                    }
                    let dash = face.shape("-", style.em(), false)?;
                    placed = dash
                        .iter()
                        .map(|one| (one.id, one.x, down - one.y))
                        .collect();
                    hyphen = Some(dash.iter().map(|one| one.advance).sum());
                }
                let one = Letters {
                    node: node_at(*start + first.at),
                    size,
                    face: Arc::clone(&face),
                    glyphs: placed,
                    width: if hyphen.is_some() {
                        0.0
                    } else {
                        width + spacing
                    },
                    text: letters.to_owned(),
                    space: letters == " " && !style.white_space.keeps_spaces(),
                    hangs: letters == " " && style.white_space == WhiteSpace::PreWrap,
                    hyphen,
                    tab_stop,
                    stand: match is_upright {
                        true => Stand::Upright(1.0),
                        false => Stand::Along,
                    },
                    combined: false,
                    cut: 0.0,
                    spare: 0.0,
                    bidi_level: level,
                };
                run_out.push((*start + first.at, one));
            }
            if is_rtl {
                // Restore logical order so line breaking works on logical text; `row()` reorders
                // odd-level runs back to visual order via UAX #9 Rule L2.
                run_out.sort_by_key(|(at, _)| *at);
            }
            out.extend(run_out);
        }
        self.trim(&mut out, style.em(), node);
        Ok(out)
    }

    /// Cuts or keeps the empty half of brackets and stops per `text-spacing-trim`,
    /// applies `text-autospace`, and sets hanging allowance per `hanging-punctuation`.
    fn trim(&self, letters: &mut [(usize, Letters)], em: f64, node: usize) {
        let style = self.style(node);
        let has_pwid = style
            .font_variant_east_asian
            .iter()
            .chain(style.font_feature_settings.iter())
            .any(|&(tag, val)| tag == *b"pwid" && val != 0);
        let trim_mode = if has_pwid {
            TextSpacingTrim::SpaceAll
        } else {
            style.text_spacing_trim
        };
        let auto = style.text_autospace;
        let hang = style.hanging_punctuation;
        let language = self.text_kind(node).language.to_ascii_lowercase();
        // Those have their stops in the middle.
        let centered = ["zh-tw", "zh-hk", "zh-mo", "zh-hant"].contains(&&*language);
        let kinds: Vec<Punctuation> = letters
            .iter()
            .map(|(_, one)| match (one.width - em).abs() < em / 10.0 {
                true => Punctuation::of(&one.text, centered),
                false => Punctuation::None,
            })
            .collect();
        let len = letters.len();
        for (at, (_, one)) in letters.iter_mut().enumerate() {
            let before = at.checked_sub(1).map(|at| kinds[at]);
            let after = kinds.get(at + 1);
            let is_stop = matches!(&*one.text, "、" | "。" | "，" | "．");
            if trim_mode != TextSpacingTrim::SpaceAll {
                match kinds[at] {
                    Punctuation::Open => match trim_mode {
                        TextSpacingTrim::TrimAll => one.widen(-em / 2.0, 0.0),
                        TextSpacingTrim::TrimStart | TextSpacingTrim::TrimBoth => {
                            one.widen(-em / 2.0, 0.0);
                        }
                        TextSpacingTrim::SpaceFirst if at > 0 => {
                            one.widen(-em / 2.0, 0.0);
                        }
                        _ if before.is_some_and(|before| before != Punctuation::None) => {
                            one.widen(-em / 2.0, 0.0);
                            one.cut = em / 2.0;
                        }
                        _ => {}
                    },
                    Punctuation::Close => match trim_mode {
                        TextSpacingTrim::TrimAll => one.width -= em / 2.0,
                        TextSpacingTrim::TrimBoth if at + 1 == len => one.width -= em / 2.0,
                        _ if matches!(after, Some(Punctuation::Close | Punctuation::Middle)) => {
                            one.width -= em / 2.0;
                        }
                        _ if !is_stop => one.spare = em / 2.0,
                        _ => {}
                    },
                    _ if one.text == "\u{3000}" => one.spare = one.width,
                    _ => {}
                }
            } else if one.text == "\u{3000}" {
                one.spare = one.width;
            }
            if is_stop && (hang.allow_end || hang.force_end || hang.last) {
                one.spare = one.spare.max(one.width);
            }
        }
        if auto != TextAutospace::NoAutospace {
            let want_alpha = matches!(
                auto,
                TextAutospace::Normal | TextAutospace::Alpha | TextAutospace::Both
            );
            let want_num = matches!(
                auto,
                TextAutospace::Normal | TextAutospace::Numeric | TextAutospace::Both
            );
            let class = |text: &str| -> u8 {
                let Some(ch) = text.chars().next() else {
                    return 0;
                };
                if is_wide(ch)
                    && Punctuation::of(text, centered) == Punctuation::None
                    && ch != '\u{3000}'
                {
                    1
                } else if want_alpha && ch.is_ascii_alphabetic() {
                    2
                } else if want_num && ch.is_ascii_digit() {
                    3
                } else {
                    0
                }
            };
            let classes: Vec<u8> = letters.iter().map(|(_, one)| class(&one.text)).collect();
            let gap = em / 8.0;
            for at in 0..classes.len().saturating_sub(1) {
                let pair = (classes[at], classes[at + 1]);
                if matches!(pair, (1, 2 | 3) | (2 | 3, 1)) {
                    letters[at].1.width += gap;
                }
            }
        }
    }

    /// A few letters next to each other in the place of one, such as a number in vertical text.
    fn combined(&mut self, node: usize, text: &str) -> Result<Letters, PaintError> {
        let style = self.style(node);
        let em = style.em();
        let stack = self.stack(node)?;
        let has_all = |face: &&Arc<Face>| text.chars().all(|letter| face.has(letter));
        // shortcut: one font for all of it, take one for each letter if a book needs that.
        let face = stack.iter().find(has_all).unwrap_or(&stack[0]);
        let glyphs = face.shape(text, em, true)?;
        let wide: f64 = glyphs.iter().map(|one| one.advance).sum();
        // Chromium lets it be a little wider than the others.
        let times = if wide > em * 1.1 { em / wide } else { 1.0 };
        let own = face.metrics(em);
        let down = (em - own.ascent - own.descent) / 2.0 + own.ascent;
        let mut right = -wide * times / 2.0;
        let mut placed = Vec::with_capacity(glyphs.len());
        for one in glyphs {
            placed.push((one.id, down - one.y, -(right + one.x * times)));
            right += one.advance * times;
        }
        Ok(Letters {
            node,
            size: em,
            face: Arc::clone(face),
            stand: Stand::Upright(times),
            glyphs: placed,
            width: em + style.letter_spacing.of(em),
            text: text.to_owned(),
            space: false,
            hangs: false,
            hyphen: None,
            tab_stop: None,
            combined: true,
            cut: 0.0,
            spare: 0.0,
            bidi_level: 0,
        })
    }

    /// Where the rules of Unicode let a line end, for each unit.
    fn breaks(&self, units: &[Unit]) -> Vec<bool> {
        let mut text = String::new();
        // Where each unit starts, and the element that says how its text is broken.
        let mut places: Vec<Option<(usize, usize)>> = Vec::with_capacity(units.len());
        // No line ends in a text with a note.
        let mut whole = Vec::with_capacity(units.len());
        let mut inside = None;
        for unit in units {
            whole.push(inside == Some(true) && matches!(unit, Unit::Letters(_)));
            let (part, node) = match unit {
                Unit::Letters(letters) if letters.combined => ("\u{FFFC}", letters.node),
                Unit::Letters(letters) => (letters.text.as_str(), letters.node),
                // What stands for an object in a text.
                Unit::Atom(node) => ("\u{FFFC}", self.document.nodes[*node].parent.unwrap_or(0)),
                Unit::Picture(pic) => ("\u{FFFC}", pic.node),
                Unit::Break(_) => ("\n", 0),
                Unit::Noted(_)
                | Unit::Note(_)
                | Unit::Open(_)
                | Unit::Close(_)
                | Unit::Free(_)
                | Unit::Float(_)
                | Unit::Text(..) => {
                    match unit {
                        Unit::Noted(_) => inside = Some(false),
                        Unit::Note(_) => inside = None,
                        _ => {}
                    }
                    places.push(None);
                    continue;
                }
            };
            inside = inside.map(|_| true);
            places.push(Some((text.len(), node)));
            text.push_str(part);
        }
        let mut found: Vec<((WordBreak, LineBreak, bool), Vec<usize>)> = Vec::new();
        let mut last = None;
        let mut out = Vec::with_capacity(units.len());
        for (place, whole) in places.into_iter().zip(whole) {
            let Some((at, node)) = place else {
                out.push(false);
                continue;
            };
            // What is before a place decides about it.
            let style = self.style(last.replace(node).unwrap_or(node));
            let language = self.text_kind(node).language;
            let is_japanese = matches!(language.get(..2), Some("ja" | "zh"));
            let key = (style.word_break, style.line_break, is_japanese);
            if !found.iter().any(|(one, _)| *one == key) {
                found.push((key, line_ends(&text, key)));
            }
            let ends = found.iter().find(|(one, _)| *one == key);
            let is_end = ends.is_some_and(|(_, ends)| ends.binary_search(&at).is_ok());
            // A line can end after each space.
            let is_spaces =
                text[..at].ends_with(' ') && style.white_space == WhiteSpace::BreakSpaces;
            out.push(at > 0 && !whole && (is_end || is_spaces));
        }
        out
    }

    /// Whether a line can end before the unit at `at`.
    fn can_break(&self, units: &Units, at: usize) -> bool {
        let Units {
            all: units, breaks, ..
        } = units;
        // An element starts and ends together with what is in it.
        let mut before = units[..at].iter().rev();
        let before = match units[at] {
            Unit::Close(_) | Unit::Note(_) | Unit::Free(_) | Unit::Float(_) | Unit::Break(_) => {
                return false;
            }
            _ => before.find(|unit| {
                !matches!(
                    unit,
                    Unit::Close(_) | Unit::Note(_) | Unit::Free(_) | Unit::Float(_)
                )
            }),
        };
        let mut after = units[at..].iter().enumerate();
        let after = after.find(|(_, unit)| {
            !matches!(
                unit,
                Unit::Open(_) | Unit::Noted(_) | Unit::Free(_) | Unit::Float(_)
            )
        });
        let Some((_, after)) = after.filter(|&(more, _)| breaks[at + more]) else {
            return false;
        };
        let wraps = |node: usize| {
            let s = self.style(node);
            s.white_space.wraps() && s.text_wrap_mode == TextWrapMode::Wrap
        };
        match (before, after) {
            (Some(Unit::Letters(before)), Unit::Letters(after)) => {
                wraps(before.node)
                    && (before.node == after.node || before.space || wraps(after.node))
            }
            (Some(Unit::Letters(letters)), Unit::Atom(_) | Unit::Picture(_))
            | (Some(Unit::Atom(_) | Unit::Picture(_)), Unit::Letters(letters)) => {
                wraps(letters.node)
            }
            (
                Some(Unit::Atom(first) | Unit::Picture(InlinePic { node: first, .. })),
                Unit::Atom(_) | Unit::Picture(_),
            ) => {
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

    /// The texts and elements in `nodes` as lines. `place` is where the first one starts, and
    /// `before` what [`pushed`] needs, if that is known here.
    #[allow(clippy::too_many_arguments)]
    fn lines(
        &mut self,
        container: usize,
        nodes: &[usize],
        splits: &[Split],
        (width, height): (f64, Option<f64>),
        place: (f64, f64),
        before: Option<(f64, f64)>,
        is_first: bool,
    ) -> Result<Content, PaintError> {
        let units = self.units(container, nodes, splits)?;
        let mut atoms = HashMap::new();
        for unit in &units.all {
            if let Unit::Atom(node) | Unit::Float(node) = *unit {
                atoms.insert(node, self.atom(node, width, height)?);
            }
        }
        self.rows(
            container, nodes, splits, &units, atoms, width, height, place, before, is_first,
        )
    }

    fn collect_fl_overrides(
        &self,
        container: usize,
        nodes: &[usize],
        fl: &Style,
        base: &Style,
    ) -> HashMap<usize, Rc<Style>> {
        let mut map = HashMap::new();
        map.insert(
            container,
            Rc::new(crate::style::merge_first_line(base, fl, base)),
        );
        let mut stack: Vec<usize> = nodes.to_vec();
        while let Some(node) = stack.pop() {
            if let Some(element) = self.document.element(node) {
                if element.name == "::first-letter" {
                    continue;
                }
                let node_style = self.styles[node].as_deref().unwrap_or(base);
                if node_style.is_out() || self.is_float(node) || self.is_block(node) {
                    continue;
                }
                map.insert(
                    node,
                    Rc::new(crate::style::merge_first_line(node_style, fl, base)),
                );
                stack.extend(self.children_of(node));
            }
        }
        map
    }

    /// The rest of [`Self::lines`], which is apart from it for the same reason as [`Self::in_line`].
    #[allow(clippy::too_many_arguments)]
    fn rows(
        &mut self,
        container: usize,
        nodes: &[usize],
        splits: &[Split],
        units: &Units,
        mut atoms: HashMap<usize, Placed>,
        width: f64,
        height: Option<f64>,
        place: (f64, f64),
        before: Option<(f64, f64)>,
        is_first: bool,
    ) -> Result<Content, PaintError> {
        let style = self.style(container);
        let wide = |unit: &Unit| match unit {
            Unit::Open(node) => {
                let s = self.style(*node);
                let show = s.box_decoration_break == BoxDecorationBreak::Clone
                    || units
                        .splits
                        .iter()
                        .find(|s| s.node == *node)
                        .is_none_or(|s| s.first);
                if show {
                    self.side(*node, width, !s.is_rtl())
                } else {
                    0.0
                }
            }
            Unit::Close(node) => {
                let s = self.style(*node);
                let show = s.box_decoration_break == BoxDecorationBreak::Clone
                    || units
                        .splits
                        .iter()
                        .find(|s| s.node == *node)
                        .is_none_or(|s| s.last);
                if show {
                    self.side(*node, width, s.is_rtl())
                } else {
                    0.0
                }
            }
            Unit::Letters(letters) => letters.width,
            Unit::Atom(node) => atoms
                .get(node)
                .map_or(0.0, |atom| self.atom_width(*node, atom, width)),
            Unit::Picture(pic) => pic.width,
            Unit::Noted(size) => *size,
            Unit::Note(note) => {
                let note_style = self.style(note.node);
                if note_style.ruby_position == RubyPosition::InterCharacter {
                    note_style.em()
                } else {
                    -note.less
                }
            }
            Unit::Break(_) | Unit::Free(_) | Unit::Float(_) | Unit::Text(..) => 0.0,
        };
        let mut sizes: Vec<f64> = units.all.iter().map(wide).collect();
        let has_floats = units.all.iter().any(|one| matches!(one, Unit::Float(_)));
        let wrap_width = if !has_floats
            && self.floats.is_empty()
            && style.text_wrap_mode == TextWrapMode::Wrap
            && style.text_wrap_style == TextWrapStyle::Balance
        {
            let count_lines = |w: f64| -> usize {
                let mut at = 0;
                let mut n = 0;
                let indent = style.text_indent.of(width);
                while at < units.all.len() {
                    let room = if n == 0 { w - indent } else { w };
                    let (end, _) = self.line_end(units, &sizes, at, room);
                    if end <= at {
                        break;
                    }
                    at = end;
                    n += 1;
                    if n > 10 {
                        break;
                    }
                }
                n
            };
            let target = count_lines(width);
            if (2..=10).contains(&target) {
                let (mut lo, mut hi) = (0.0_f64, width);
                for _ in 0..16 {
                    let mid = (lo + hi) / 2.0;
                    if count_lines(mid) <= target {
                        hi = mid;
                    } else {
                        lo = mid;
                    }
                }
                hi
            } else {
                width
            }
        } else {
            width
        };

        let mut out = Content::default();
        let mut open: Vec<usize> = Vec::new();
        let mut row_state = RowState::default();
        let mut start = 0;
        let mut y = 0.0;
        // Where to look for the next float, and how high a line is at least.
        let mut floated = 0;
        let high = match has_floats || !self.floats.is_empty() {
            true => {
                let (strut, _) = self.heights(container, container)?;
                strut.ascent + strut.descent
            }
            false => 0.0,
        };
        let (flow_x, flow_y) = (self.flow.0 + place.0, self.flow.1 + place.1);
        let mut float_indent = 0.0;
        let mut il_consumes_indent = false;
        // If line 1 begins with a floating `::first-letter`, apply `text-indent` to the float
        // (matching Chrome) and shift line 1 down for `initial-letter` raise instead of using
        // negative `margin-top`.
        if is_first
            && let Some(&Unit::Float(first_float)) = units
                .all
                .iter()
                .find(|u| !matches!(u, Unit::Open(_) | Unit::Close(_)))
            && self
                .document
                .element(first_float)
                .is_some_and(|e| e.name == "::first-letter")
            && let Some(atom) = atoms.remove(&first_float)
        {
            let first_style = self.style(first_float);
            let ind = style.text_indent.of(width);
            if ind != 0.0 && first_style.float == Float::Left {
                // Chrome applies `text-indent` both to the leading floating `::first-letter`
                // and to line 1's inline content.
                float_indent = ind;
            }
            let (strut, _) = self.heights(container, container)?;
            let line_h = strut.ascent + strut.descent;
            if let Some((size, sink)) = first_style.initial_letter {
                // Consume `text-indent` once it moves the `initial-letter` float (CSS Inline 3 §2.5).
                il_consumes_indent = float_indent != 0.0;
                let raise = (size.floor() - f64::from(sink)).max(0.0);
                let mut adjusted = atom;
                adjusted.fragment.rect.x += float_indent;
                let wide_f = self.atom_width(first_float, &adjusted, width);
                let exclude_h = (size.ceil() * line_h).max(line_h);
                self.floats.push(Floated {
                    is_left: first_style.float == Float::Left,
                    rect: Rect {
                        x: flow_x + float_indent,
                        y: flow_y + y,
                        width: wide_f,
                        height: exclude_h,
                    },
                    shape: None,
                });
                let mut fragment = adjusted.fragment;
                Rc::make_mut(&mut fragment.style).float = first_style.float;
                fragment.rect.x += flow_x - self.flow.0;
                fragment.rect.y += flow_y + y - self.flow.1;
                out.floats.push(Piece::Block(fragment));
                y += raise * line_h;
            } else {
                self.float(
                    first_float,
                    atom,
                    flow_y + y,
                    (flow_x + float_indent, (width - float_indent).max(0.0)),
                    &mut out,
                );
            }
        }
        // Handle `::first-line` with its own shaped units for line 1 when layout properties change.
        if is_first && let Some(fl) = self.book.first_lines.get(&container).cloned() {
            let base = self.styles[container].clone().unwrap_or_default();
            let affects_layout = fl.font_size != base.font_size
                || fl.font_weight != base.font_weight
                || fl.font_style != base.font_style
                || fl.font_family != base.font_family
                || fl.font_stretch != base.font_stretch
                || fl.font_size_adjust != base.font_size_adjust
                || fl.caps != base.caps
                || fl.font_feature_settings != base.font_feature_settings
                || fl.font_kerning != base.font_kerning
                || fl.font_variant_ligatures != base.font_variant_ligatures
                || fl.font_variant_numeric != base.font_variant_numeric
                || fl.font_variant_east_asian != base.font_variant_east_asian
                || fl.font_variant_position != base.font_variant_position
                || fl.font_variation_settings != base.font_variation_settings
                || fl.text_transform != base.text_transform
                || fl.letter_spacing != base.letter_spacing
                || fl.word_spacing != base.word_spacing
                || fl.line_height != base.line_height;
            let _ = height;
            let overrides = self.collect_fl_overrides(container, nodes, &fl, &base);
            if !affects_layout {
                // Paint-only `::first-line` rules (e.g., `text-decoration: underline`) still need
                // `self.style(node)` overrides while drawing row 0, without re-shaping.
                let indent = if il_consumes_indent {
                    0.0
                } else {
                    style.text_indent.of(width)
                };
                let is_edge = |unit: &Unit| matches!(unit, Unit::Open(_) | Unit::Close(_));
                let first_ne = units.all.iter().position(|unit| !is_edge(unit));
                if let Some(f) = first_ne
                    && matches!(units.all[f], Unit::Noted(_))
                {
                    sizes[f] = 0.0;
                }
                let is_shown = |unit: &Unit| matches!(unit, Unit::Letters(one) if !one.space);
                if let Some(f) = units.all.iter().position(is_shown)
                    && let Unit::Letters(letters) = &units.all[f]
                {
                    sizes[f] = letters.width + letters.cut;
                }
                let mut later = Vec::new();
                let (room, end, forced) = loop {
                    let room = self.beside(flow_y + y, high, flow_x, wrap_width);
                    let (end, forced) = self.line_end(units, &sizes, 0, room.1 - indent);
                    if !has_floats && self.floats.is_empty() {
                        break (room, end, forced);
                    }
                    let used = |end: usize| -> f64 {
                        let shown = |at: &usize| match &units.all[*at] {
                            Unit::Letters(letters) => !letters.space,
                            Unit::Atom(_) | Unit::Picture(_) => true,
                            _ => false,
                        };
                        let last = (0..end).rfind(shown);
                        last.map_or(0.0, |last| sizes[0..=last].iter().sum())
                    };
                    let mut next = units.all[..end].iter().enumerate().skip(floated);
                    let next = next.find_map(|(at, unit)| match unit {
                        Unit::Float(node) => Some((at, *node)),
                        _ => None,
                    });
                    if let Some((at, node)) = next {
                        floated = at + 1;
                        if let Some(atom) = atoms.remove(&node) {
                            let used = used(at);
                            let wide_f = self.atom_width(node, &atom, width);
                            if used == 0.0
                                || later.is_empty() && used + wide_f <= room.1 - indent + TINY
                            {
                                self.float(node, atom, flow_y + y, (flow_x, width), &mut out);
                            } else {
                                later.push((node, atom));
                            }
                        }
                        continue;
                    }
                    match room.2 {
                        Some(next) if used(end) > room.1 - indent + TINY => y = next - flow_y,
                        _ => break (room, end, forced),
                    }
                };
                let last = units.all[..end].iter().rposition(|u| !is_edge(u));
                if let Some(l) = last
                    && matches!(units.all[l], Unit::Note(_))
                {
                    sizes[l] = 0.0;
                }
                let line = Row {
                    container,
                    units: &units.all[..end],
                    sizes: &sizes[..end],
                    levels: units.levels.get(..end).unwrap_or(&[]),
                    splits: &units.splits,
                    width,
                    room: if has_floats || !self.floats.is_empty() {
                        room.1
                    } else {
                        width
                    },
                    indent,
                    para_rtl: units.para_rtl,
                    last: forced || end == units.all.len(),
                    place: (room.0 - self.flow.0, place.1 + y),
                    before,
                };
                self.fl_overrides = Some(FlOverrides {
                    styles: overrides,
                    stacks: HashMap::new(),
                });
                y += self.row(&line, &mut atoms, &mut open, &mut row_state, &mut out)?;
                self.fl_overrides = None;
                for (node, atom) in later {
                    self.float(node, atom, flow_y + y, (flow_x, width), &mut out);
                }
                if let Some(Unit::Break(sides)) = units.all[..end].last() {
                    y = y.max(self.floats_end(*sides) - flow_y);
                }
                start = end;
            } else {
                self.fl_overrides = Some(FlOverrides {
                    styles: overrides,
                    stacks: HashMap::new(),
                });
                let fl_units = self.units(container, nodes, splits)?;
                let mut fl_sizes: Vec<f64> = fl_units
                    .all
                    .iter()
                    .map(|unit| match unit {
                        Unit::Open(node) => {
                            let show = self.style(*node).box_decoration_break
                                == BoxDecorationBreak::Clone
                                || fl_units
                                    .splits
                                    .iter()
                                    .find(|s| s.node == *node)
                                    .is_none_or(|s| s.first);
                            if show {
                                self.side(*node, width, true)
                            } else {
                                0.0
                            }
                        }
                        Unit::Close(node) => {
                            let show = self.style(*node).box_decoration_break
                                == BoxDecorationBreak::Clone
                                || fl_units
                                    .splits
                                    .iter()
                                    .find(|s| s.node == *node)
                                    .is_none_or(|s| s.last);
                            if show {
                                self.side(*node, width, false)
                            } else {
                                0.0
                            }
                        }
                        Unit::Letters(letters) => letters.width,
                        Unit::Atom(node) => atoms
                            .get(node)
                            .map_or(0.0, |atom| self.atom_width(*node, atom, width)),
                        Unit::Picture(pic) => pic.width,
                        Unit::Noted(size) => *size,
                        Unit::Note(note) => {
                            let note_style = self.style(note.node);
                            if note_style.ruby_position == RubyPosition::InterCharacter {
                                note_style.em()
                            } else {
                                -note.less
                            }
                        }
                        Unit::Break(_) | Unit::Free(_) | Unit::Float(_) | Unit::Text(..) => 0.0,
                    })
                    .collect();
                let indent = if il_consumes_indent {
                    0.0
                } else {
                    style.text_indent.of(width)
                };
                let is_edge = |unit: &Unit| matches!(unit, Unit::Open(_) | Unit::Close(_));
                let first_ne = fl_units.all.iter().position(|unit| !is_edge(unit));
                if let Some(f) = first_ne
                    && matches!(fl_units.all[f], Unit::Noted(_))
                {
                    fl_sizes[f] = 0.0;
                }
                let is_shown = |unit: &Unit| matches!(unit, Unit::Letters(one) if !one.space);
                if let Some(f) = fl_units.all.iter().position(is_shown)
                    && let Unit::Letters(letters) = &fl_units.all[f]
                {
                    fl_sizes[f] = letters.width + letters.cut;
                }
                let mut later = Vec::new();
                let fl_high = match has_floats || !self.floats.is_empty() {
                    true => {
                        let (strut, _) = self.heights(container, container)?;
                        strut.ascent + strut.descent
                    }
                    false => 0.0,
                };
                let (room, fl_end, forced) = loop {
                    let room = self.beside(flow_y + y, fl_high, flow_x, wrap_width);
                    let (end, forced) = self.line_end(&fl_units, &fl_sizes, 0, room.1 - indent);
                    if !has_floats && self.floats.is_empty() {
                        break (room, end, forced);
                    }
                    let used = |end: usize| -> f64 {
                        let shown = |at: &usize| match &fl_units.all[*at] {
                            Unit::Letters(letters) => !letters.space,
                            Unit::Atom(_) | Unit::Picture(_) => true,
                            _ => false,
                        };
                        let last = (0..end).rfind(shown);
                        last.map_or(0.0, |last| fl_sizes[0..=last].iter().sum())
                    };
                    let mut next = fl_units.all[..end].iter().enumerate().skip(floated);
                    let next = next.find_map(|(at, unit)| match unit {
                        Unit::Float(node) => Some((at, *node)),
                        _ => None,
                    });
                    if let Some((at, node)) = next {
                        floated = at + 1;
                        if let Some(atom) = atoms.remove(&node) {
                            let used = used(at);
                            let wide_f = self.atom_width(node, &atom, width);
                            if used == 0.0
                                || later.is_empty() && used + wide_f <= room.1 - indent + TINY
                            {
                                self.float(node, atom, flow_y + y, (flow_x, width), &mut out);
                            } else {
                                later.push((node, atom));
                            }
                        }
                        continue;
                    }
                    match room.2 {
                        Some(next) if used(end) > room.1 - indent + TINY => y = next - flow_y,
                        _ => break (room, end, forced),
                    }
                };
                let last = fl_units.all[..fl_end].iter().rposition(|u| !is_edge(u));
                if let Some(l) = last
                    && matches!(fl_units.all[l], Unit::Note(_))
                {
                    fl_sizes[l] = 0.0;
                }
                let line = Row {
                    container,
                    units: &fl_units.all[..fl_end],
                    sizes: &fl_sizes[..fl_end],
                    levels: fl_units.levels.get(..fl_end).unwrap_or(&[]),
                    splits: &fl_units.splits,
                    width,
                    room: if has_floats || !self.floats.is_empty() {
                        room.1
                    } else {
                        width
                    },
                    indent,
                    para_rtl: fl_units.para_rtl,
                    last: forced || fl_end == fl_units.all.len(),
                    place: (room.0 - self.flow.0, place.1 + y),
                    before,
                };
                y += self.row(&line, &mut atoms, &mut open, &mut row_state, &mut out)?;
                self.fl_overrides = None;
                for (node, atom) in later {
                    self.float(node, atom, flow_y + y, (flow_x, width), &mut out);
                }
                if let Some(Unit::Break(sides)) = fl_units.all[..fl_end].last() {
                    y = y.max(self.floats_end(*sides) - flow_y);
                }
                start = if fl_units.all.len() == units.all.len() {
                    fl_end
                } else {
                    let is_tok = |u: &Unit| {
                        matches!(
                            u,
                            Unit::Letters(_)
                                | Unit::Atom(_)
                                | Unit::Picture(_)
                                | Unit::Float(_)
                                | Unit::Break(_)
                                | Unit::Free(_)
                        )
                    };
                    let want = fl_units.all[..fl_end].iter().filter(|u| is_tok(u)).count();
                    let mut seen = 0;
                    let mut pos = 0;
                    while pos < units.all.len() && seen < want {
                        if is_tok(&units.all[pos]) {
                            seen += 1;
                        }
                        pos += 1;
                    }
                    pos
                };
            }
        }
        while start < units.all.len() {
            let indent = if start == 0 && !il_consumes_indent {
                style.text_indent.of(width)
            } else {
                0.0
            };
            // There is nothing before a line that a note could be next to, and nothing after it.
            let is_edge = |unit: &Unit| matches!(unit, Unit::Open(_) | Unit::Close(_));
            let first = units.all[start..].iter().position(|unit| !is_edge(unit));
            if let Some(first) = first.map(|first| start + first)
                && matches!(units.all[first], Unit::Noted(_))
            {
                sizes[first] = 0.0;
            }
            let is_shown = |unit: &Unit| matches!(unit, Unit::Letters(one) if !one.space);
            let first = units.all[start..].iter().position(is_shown);
            if let Some(first) = first.map(|first| start + first)
                && let Unit::Letters(letters) = &units.all[first]
            {
                sizes[first] = letters.width + letters.cut;
            }
            // The floats in a line are next to it if they fit, and else below it.
            let mut later = Vec::new();
            // shortcut: a line that is higher than others can touch a float that starts below its top. Look
            // again with its own height if a book has that.
            let (room, end, forced) = loop {
                let room = self.beside(flow_y + y, high, flow_x, wrap_width);
                let clone_pad: f64 = open
                    .iter()
                    .filter(|&&n| self.style(n).box_decoration_break == BoxDecorationBreak::Clone)
                    .map(|&n| {
                        // `Unit::Close` already counts the trailing edge if the span closes on this line.
                        let rtl = self.style(n).is_rtl();
                        let closes = units.all[start..]
                            .iter()
                            .any(|u| matches!(u, Unit::Close(c) if *c == n));
                        let lead = self.side(n, width, !rtl);
                        if closes {
                            lead
                        } else {
                            lead + self.side(n, width, rtl)
                        }
                    })
                    .sum();
                let (end, forced) =
                    self.line_end(units, &sizes, start, room.1 - indent - clone_pad);
                if !has_floats && self.floats.is_empty() {
                    break (room, end, forced);
                }
                let used = |end: usize| -> f64 {
                    let shown = |at: &usize| match &units.all[*at] {
                        Unit::Letters(letters) => !letters.space,
                        Unit::Atom(_) | Unit::Picture(_) => true,
                        _ => false,
                    };
                    let last = (start..end).rfind(shown);
                    last.map_or(0.0, |last| sizes[start..=last].iter().sum())
                };
                let mut next = units.all[..end].iter().enumerate().skip(floated);
                let next = next.find_map(|(at, unit)| match unit {
                    Unit::Float(node) => Some((at, *node)),
                    _ => None,
                });
                if let Some((at, node)) = next {
                    floated = at + 1;
                    self.is_plain(container, node)?;
                    if let Some(atom) = atoms.remove(&node) {
                        let used = used(at);
                        let wide = self.atom_width(node, &atom, width);
                        if used == 0.0 || later.is_empty() && used + wide <= room.1 - indent + TINY
                        {
                            self.float(node, atom, flow_y + y, (flow_x, width), &mut out);
                        } else {
                            later.push((node, atom));
                        }
                    }
                    continue;
                }
                match room.2 {
                    Some(next) if used(end) > room.1 - indent + TINY => y = next - flow_y,
                    _ => break (room, end, forced),
                }
            };
            let last = units.all[start..end]
                .iter()
                .rposition(|unit| !is_edge(unit));
            if let Some(last) = last.map(|last| start + last)
                && matches!(units.all[last], Unit::Note(_))
            {
                sizes[last] = 0.0;
            }
            let line = Row {
                container,
                units: &units.all[start..end],
                sizes: &sizes[start..end],
                levels: units.levels.get(start..end).unwrap_or(&[]),
                splits: &units.splits,
                width,
                room: if has_floats || !self.floats.is_empty() {
                    room.1
                } else {
                    width
                },
                indent,
                para_rtl: units.para_rtl,
                last: forced || end == units.all.len(),
                place: (room.0 - self.flow.0, place.1 + y),
                before: match out.first {
                    Some(_) => Some((out.notes.below, 0.0)),
                    None => before,
                },
            };
            y += self.row(&line, &mut atoms, &mut open, &mut row_state, &mut out)?;
            for (node, atom) in later {
                self.float(node, atom, flow_y + y, (flow_x, width), &mut out);
            }
            if let Some(Unit::Break(sides)) = units.all[..end].last() {
                y = y.max(self.floats_end(*sides) - flow_y);
            }
            start = end;
        }
        out.height = y;
        // Place `position: absolute` descendants anchored to a `position: relative` inline box.
        for (rel_node, mut free) in row_state.rel_free {
            if let Some(&rel_rect) = row_state.rel_boxes.get(&rel_node) {
                free.x -= rel_rect.x;
                free.y -= rel_rect.y;
                let (fragment, more) = self.free(&free, rel_rect)?;
                let rect = fragment.rect;
                out.free.extend(more.into_iter().map(|f| Free {
                    x: f.x + rect.x,
                    y: f.y + rect.y,
                    ..f
                }));
                out.pieces.push(Piece::Block(fragment));
            } else {
                out.free.push(free);
            }
        }
        Ok(out)
    }

    /// Where the line that starts at `start` ends, and whether that is with a `br`.
    fn line_end(&self, lines: &Units, sizes: &[f64], start: usize, width: f64) -> (usize, bool) {
        let units = &lines.all;
        let mut wide = 0.0;
        let mut last = None;
        let mut has_letters = false;
        for at in start..units.len() {
            if matches!(units[at], Unit::Break(_)) {
                return (at + 1, true);
            }
            let is_space = matches!(&units[at], Unit::Letters(letters) if letters.space);
            if is_space && !has_letters {
                continue;
            }
            if let Unit::Letters(letters) = &units[at]
                && let Some(stop) = letters.tab_stop
            {
                let step = if stop > 0.0 && stop.is_finite() {
                    let next = ((wide + 0.5) / stop).floor() * stop + stop;
                    (next - wide).max(0.0)
                } else {
                    0.0
                };
                if at > start && has_letters && self.can_break(lines, at) && wide > width + TINY {
                    return (at, false);
                }
                wide += step;
                if at > start && has_letters && self.can_break(lines, at) && wide <= width + TINY {
                    last = Some(at);
                }
                has_letters = true;
                continue;
            }
            let hangs = matches!(&units[at], Unit::Letters(letters) if letters.hangs);
            if at > start && has_letters && self.can_break(lines, at) {
                if wide > width + TINY {
                    return (at, false);
                }
                let hyphen = match &units[at - 1] {
                    Unit::Letters(letters) => letters.hyphen.unwrap_or(-letters.spare),
                    _ => 0.0,
                };
                if wide + hyphen <= width + TINY {
                    last = Some(at);
                }
            }
            let spare = match &units[at] {
                Unit::Letters(letters) => letters.spare,
                _ => 0.0,
            };
            // What a note does to a line that ends after it is too little to look at here.
            if wide + sizes[at] - spare > width + TINY && !is_space && !hangs && sizes[at] > 0.0 {
                if let Some(last) = last {
                    return (last, false);
                }
                if let Unit::Letters(letters) = &units[at]
                    && has_letters
                    && breaks_words(&self.style(letters.node))
                    && self.style(letters.node).white_space.wraps()
                    && self.style(letters.node).text_wrap_mode == TextWrapMode::Wrap
                {
                    return (at, false);
                }
            }
            has_letters |= matches!(
                units[at],
                Unit::Letters(_) | Unit::Atom(_) | Unit::Picture(_)
            );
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
            // Aligned to the line box edges in row layout.
            VerticalAlign::Top | VerticalAlign::Bottom => {
                return Ok((
                    Height {
                        shift: 0.0,
                        ascent,
                        descent,
                    },
                    metrics,
                ));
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
        let style = self.style(node);
        let stack = self.stack(node)?;
        let size = style.font_size_adjust.map_or(style.em(), |want| {
            (style.em() * want / stack[0].x_height()).max(0.0)
        });
        let metrics = stack[0].metrics(size);
        Ok(self.around(metrics))
    }

    /// Whether some letters are upright in vertical lines, with the other ones in the middle of them.
    fn stands(&self) -> bool {
        matches!(self.mode, WritingMode::Vertical | WritingMode::VerticalLeft)
    }

    fn around(&self, metrics: Metrics) -> Metrics {
        match self.stands() {
            true => metrics.central(),
            false => metrics,
        }
    }

    /// Puts one line in its place, and gives its height.
    fn row(
        &mut self,
        row: &Row,
        atoms: &mut HashMap<usize, Placed>,
        open: &mut Vec<usize>,
        row_state: &mut RowState,
        out: &mut Content,
    ) -> Result<f64, PaintError> {
        let is_shown = |unit: &Unit| match unit {
            Unit::Letters(letters) => !letters.space,
            Unit::Atom(_) | Unit::Picture(_) => true,
            _ => false,
        };
        let first = row.units.iter().position(is_shown);
        let last = row.units.iter().rposition(is_shown);
        let broken = matches!(row.units.last(), Some(Unit::Break(_)));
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
        let has_bidi = row.para_rtl || row.levels.iter().any(|&l| l > 0);
        // In the bidi path, `box-decoration-break: clone` draws both edges on every fragment,
        // so include any edge that was not already represented by `Unit::Open` / `Unit::Close`.
        let extra_clone = if has_bidi {
            let mut opened = HashSet::new();
            let mut closed = HashSet::new();
            let mut active: Vec<usize> = open.clone();
            for unit in row.units {
                match unit {
                    Unit::Open(n) => {
                        opened.insert(*n);
                        if !active.contains(n) {
                            active.push(*n);
                        }
                    }
                    Unit::Close(n) => {
                        closed.insert(*n);
                    }
                    _ => {}
                }
            }
            active
                .into_iter()
                .filter(|&n| self.style(n).box_decoration_break == BoxDecorationBreak::Clone)
                .map(|n| {
                    let rtl = self.style(n).is_rtl();
                    let mut add = 0.0;
                    if !opened.contains(&n) {
                        add += self.side(n, row.width, !rtl);
                    }
                    if !closed.contains(&n) {
                        add += self.side(n, row.width, rtl);
                    }
                    add
                })
                .sum()
        } else {
            0.0
        };
        let used: f64 = sizes
            .map(|(at, size)| if is_there(at) { *size } else { 0.0 })
            .sum::<f64>()
            + hyphen.unwrap_or(0.0)
            + extra_clone;
        let style = self.style(row.container);
        let mut rest = row.room - row.indent - used;
        if rest < -TINY
            && let Some(Unit::Letters(letters)) = last.map(|last| &row.units[last])
        {
            rest += letters.spare;
        }
        // Where the spaces start that can go over the end.
        let hangs = |at: usize| matches!(&row.units[at], Unit::Letters(one) if one.hangs);
        let is_other = |&at: &usize| is_there(at) && is_shown(&row.units[at]) && !hangs(at);
        let mut tail = (0..row.units.len()).rfind(is_other).map_or(0, |at| at + 1);
        let hanging = (tail..row.units.len()).filter(|&at| hangs(at));
        let hanging: f64 = hanging.map(|at| row.sizes[at]).sum();
        if row.last || broken {
            // They only do that if there is no room.
            rest += hanging.min(-rest).max(0.0);
            tail = row.units.len();
        } else if !row.para_rtl {
            // In RTL, hanging spaces sit at the visual left (end) and must not push start_x right.
            rest += hanging;
        }
        // What a line that is justified gets wider after.
        let shown = (0..tail).filter(|&at| is_there(at));
        let mut letters = shown.filter_map(|at| match &row.units[at] {
            Unit::Letters(one) => Some((at, one.text.as_str())),
            Unit::Atom(_) | Unit::Picture(_) => Some((at, "")),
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
        let mut x = match align {
            TextAlign::Start => {
                if row.para_rtl {
                    rest.max(0.0)
                } else {
                    row.indent
                }
            }
            TextAlign::End => {
                if row.para_rtl {
                    0.0
                } else {
                    row.indent + rest.max(0.0)
                }
            }
            TextAlign::Left => {
                if row.para_rtl {
                    0.0
                } else {
                    row.indent
                }
            }
            TextAlign::Right => {
                if row.para_rtl {
                    rest.max(0.0)
                } else {
                    row.indent + rest.max(0.0)
                }
            }
            TextAlign::Center => {
                if row.para_rtl {
                    (rest / 2.0).max(0.0)
                } else {
                    row.indent + (rest / 2.0).max(0.0)
                }
            }
            TextAlign::Justify => {
                if !gaps.is_empty() && rest > 0.0 {
                    gap = rest / gaps.len() as f64;
                }
                if row.para_rtl { 0.0 } else { row.indent }
            }
        };

        // What is too wide goes over the end, which is on the left here.
        if row.para_rtl && rest < -TINY {
            x = rest;
        }
        // Where the text ends if `…` comes after it, and where the first thing without room starts.
        let mut dots = Vec::new();
        if style.text_ellipsis && style.clips() && rest < -TINY {
            dots = self.small(row.container, &style, "…")?;
        }
        let dots_width: f64 = dots.iter().map(|one| one.width).sum();
        let ended = Cell::new(None);
        // The first one is always there.
        let is_over = |at: usize, from: f64, width: f64| {
            let to = from + width;
            let is_over = match row.para_rtl {
                true => from < dots_width - TINY,
                false => to > row.room - dots_width + TINY,
            };
            let is_over = is_over && !dots.is_empty() && first != Some(at);
            if is_over {
                ended.set(Some(match (row.para_rtl, ended.get()) {
                    (true, before) => before.map_or(to, |before: f64| before.max(to)),
                    (false, before) => before.map_or(from, |before: f64| before.min(from)),
                }));
            }
            is_over
        };

        let line_start_x = x;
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
        let mut inline_edges: HashMap<usize, (f64, f64)> = HashMap::new();
        let mut add_inline_edge = |anchor: usize, height: Height| {
            let entry = inline_edges
                .entry(anchor)
                .or_insert((height.ascent, height.descent));
            entry.0 = entry.0.max(height.shift + height.ascent);
            entry.1 = entry.1.max(height.descent - height.shift);
        };
        let doc = self.document;
        let styles = self.styles;
        let flows = self.book.flows;
        let style_of = |node: usize| styles[node].clone().unwrap_or_default();
        let edge_anchor = |node: usize, container: usize| {
            let mut at = node;
            let mut found = None;
            loop {
                let s = style_of(at);
                let is_atom = doc.element(at).is_some()
                    && (matches!(
                        s.display,
                        Display::InlineBlock
                            | Display::InlineTable
                            | Display::InlineFlex
                            | Display::InlineGrid
                    ) || doc
                        .element(at)
                        .is_some_and(|e| matches!(e.name.as_str(), "img" | "svg")));
                if matches!(s.vertical_align, VerticalAlign::Top | VerticalAlign::Bottom)
                    && !is_atom
                {
                    found = Some(at);
                }
                if at == container {
                    break;
                }
                let Some(parent) = doc.nodes[at].parent else {
                    break;
                };
                at = parent;
            }
            found
        };
        for (at, unit) in row.units.iter().enumerate() {
            match unit {
                Unit::Letters(letters) if is_there(at) => {
                    let (height, primary) = self.heights(row.container, letters.node)?;
                    let anchor = edge_anchor(letters.node, row.container);
                    match anchor {
                        Some(anchor) => add_inline_edge(anchor, height),
                        None => high(height),
                    }
                    let style = self.style(letters.node);
                    let own = self.around(letters.face.metrics(style.em()));
                    if style.line_height == LineHeight::Normal && own != primary {
                        let (ascent, descent) = leaded(&style, own);
                        let own_h = Height {
                            ascent,
                            descent,
                            ..height
                        };
                        match anchor {
                            Some(anchor) => add_inline_edge(anchor, own_h),
                            None => high(own_h),
                        }
                    }
                }
                Unit::Open(node) if row.sizes[at] != 0.0 => {
                    let h = self.heights(row.container, *node)?.0;
                    match edge_anchor(*node, row.container) {
                        Some(anchor) => add_inline_edge(anchor, h),
                        None => high(h),
                    }
                }
                Unit::Picture(pic) => {
                    let (around, _) = self.heights(row.container, pic.node)?;
                    high(Height {
                        shift: around.shift,
                        ascent: pic.height,
                        descent: 0.0,
                    });
                }
                Unit::Atom(node) => {
                    let Some(atom) = atoms.get(node) else {
                        continue;
                    };
                    let whole = atom.bottom.sum();
                    let ascent = atom.baseline.map_or(whole, |line| line.y);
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
        for (&node, &(ascent, descent)) in &inline_edges {
            let whole = ascent + descent;
            match self.style(node).vertical_align {
                VerticalAlign::Top => bottom = bottom.max(whole - top),
                VerticalAlign::Bottom => top = top.max(whole - bottom),
                _ => {}
            }
        }
        let inline_shift = |node: usize| -> f64 {
            let Some(anchor) = edge_anchor(node, row.container) else {
                return 0.0;
            };
            let Some(&(ascent, descent)) = inline_edges.get(&anchor) else {
                return 0.0;
            };
            match style_of(anchor).vertical_align {
                VerticalAlign::Top => top - ascent,
                VerticalAlign::Bottom => descent - bottom,
                _ => 0.0,
            }
        };
        let edge: HashMap<usize, f64> = edge.into_iter().collect();

        // The notes next to the text must not touch the lines around.
        let own = self.metrics(row.container)?;
        let is_mirrored = style.is_mirrored();
        let (mut over, mut under) = (own.ascent.min(top), own.descent.min(bottom));
        for (at, unit) in row.units.iter().enumerate() {
            let node = match unit {
                Unit::Letters(letters) if is_there(at) => letters.node,
                Unit::Note(note) => note.node,
                _ => continue,
            };
            let (mut height, own) = self.heights(row.container, node)?;
            let far = match unit {
                Unit::Note(note) => {
                    if self.style(note.node).ruby_position == RubyPosition::InterCharacter {
                        continue;
                    }
                    height.shift = 0.0;
                    Some(self.note(row.container, note, &row.units[..at])?)
                }
                Unit::Letters(letters) => self.emphasis(letters)?.map(|(_, far)| far),
                _ => None,
            };
            // A text that is higher than its line has less room, but only notes move others away.
            over = over.max(match far {
                Some(far) => height.shift + far.above,
                None => (height.shift + own.ascent).min(top),
            });
            under = under.max(match far {
                Some(far) => far.below - height.shift,
                None => (own.descent - height.shift).min(bottom),
            });
        }
        let (over, under) = (over - top, under - bottom);
        // The line before is on the other side if the next one is on the right.
        let (above, below) = match is_mirrored {
            true => (under, over),
            false => (over, under),
        };
        // Only the lines of the same text share the room between them.
        let above = match out.first {
            Some(_) => above,
            None => above.max(0.0),
        };
        let shift = row
            .before
            .map_or(0.0, |(below, gap)| pushed(below, gap, above));

        let baseline = row.place.1 + shift + top;
        let mut back = Vec::new();
        let mut front: Vec<Piece> = Vec::new();
        // The element that each of them is in, once the next one is looked at.
        let mut owners: Vec<usize> = Vec::new();
        let mut owner = row.container;
        let owner_of = |unit: &Unit| match unit {
            Unit::Letters(one) => one.node,
            Unit::Note(note) => note.node,
            Unit::Picture(pic) => pic.node,
            Unit::Atom(node) => doc.nodes[*node].parent.unwrap_or(row.container),
            _ => row.container,
        };
        // Where those are that have a look for all that is in them.
        let mut places: HashMap<usize, Rect> = HashMap::new();
        // Where each element that is open started, and whether that was in this line.
        let mut started: Vec<(usize, f64, bool)> = Vec::new();
        if !has_bidi {
            for &node in open.iter() {
                let start = x;
                if self.style(node).box_decoration_break == BoxDecorationBreak::Clone {
                    x += self.side(node, row.width, true);
                }
                started.push((node, start, false));
            }
        }
        let rel_shift = |open: &[usize]| -> (f64, f64) {
            let mut sum = (0.0, 0.0);
            for &node in open {
                let style = style_of(node);
                if style.position == Position::Relative {
                    let (dx, dy) = moved(&style, row.width, None);
                    sum.0 += dx;
                    sum.1 += dy;
                }
            }
            sum
        };
        let sticky_node = |open: &[usize]| -> Option<usize> {
            if flows {
                return None;
            }
            open.iter()
                .rev()
                .copied()
                .find(|&node| style_of(node).position == Position::Sticky)
        };
        let mut sticky_runs: Vec<(usize, usize, f64, f64, Vec<Piece>)> = Vec::new();
        // Cache merged `::first-line` styles per node so `write()` keeps consecutive letters
        // in the same `Piece::Text` run (`Rc::ptr_eq`).
        let mut fl_cache: HashMap<usize, Rc<Style>> = HashMap::new();
        if has_bidi {
            let mut cur_open = open.clone();
            let mut items: Vec<(usize, usize, u8, Vec<usize>)> = Vec::new();
            let mut free_nodes: Vec<(usize, Vec<usize>)> = Vec::new();
            let mut first_seen: HashSet<usize> = HashSet::new();
            let mut closed_on_line: HashSet<usize> = HashSet::new();
            let mut at = 0;
            while at < row.units.len() {
                match &row.units[at] {
                    Unit::Open(node) => {
                        first_seen.insert(*node);
                        cur_open.push(*node);
                        at += 1;
                    }
                    Unit::Close(node) => {
                        closed_on_line.insert(*node);
                        cur_open.pop();
                        at += 1;
                    }
                    Unit::Noted(_) => {
                        let start_at = at;
                        let mut end_at = at + 1;
                        while end_at < row.units.len() {
                            if matches!(row.units[end_at], Unit::Note(_)) {
                                end_at += 1;
                                break;
                            }
                            end_at += 1;
                        }
                        let lv = row.levels.get(start_at).copied().unwrap_or(0);
                        items.push((start_at, end_at, lv, cur_open.clone()));
                        at = end_at;
                    }
                    Unit::Free(node) => {
                        self.is_plain(row.container, *node)?;
                        free_nodes.push((*node, cur_open.clone()));
                        at += 1;
                    }
                    Unit::Letters(letters) => {
                        let hidden_hyphen =
                            letters.hyphen.is_some() && !(hyphen.is_some() && last == Some(at));
                        if is_there(at) && !hidden_hyphen {
                            let lv = row.levels.get(at).copied().unwrap_or(letters.bidi_level);
                            items.push((at, at + 1, lv, cur_open.clone()));
                        }
                        at += 1;
                    }
                    Unit::Atom(_) | Unit::Picture(_) => {
                        let lv = row.levels.get(at).copied().unwrap_or(0);
                        items.push((at, at + 1, lv, cur_open.clone()));
                        at += 1;
                    }
                    _ => at += 1,
                }
            }
            // UAX #9 Rule L1: reset trailing whitespace levels on the line to paragraph base level.
            let base_lv = if row.para_rtl { 1u8 } else { 0u8 };
            for item in items.iter_mut().rev() {
                let is_ws = item.1 == item.0 + 1
                    && matches!(&row.units[item.0], Unit::Letters(l) if l.text.chars().all(char::is_whitespace));
                if is_ws {
                    item.2 = base_lv;
                } else {
                    break;
                }
            }
            let level_objs: Vec<Level> = items
                .iter()
                .map(|(_, _, lv, _)| Level::new(*lv).unwrap_or(Level::ltr()))
                .collect();
            let visual_order = BidiInfo::reorder_visual(&level_objs);

            // Track each inline node's visual ranges on this line: (node, x0, x1, open_snapshot, left_edge, right_edge)
            let mut active_spans: HashMap<usize, (f64, Vec<usize>, bool)> = HashMap::new();
            let mut finished_spans: Vec<(usize, f64, f64, Vec<usize>, bool, bool)> = Vec::new();
            let mut node_order: Vec<usize> = Vec::new();
            let mut node_first_x: HashMap<usize, usize> = HashMap::new();
            let mut node_last_x: HashMap<usize, usize> = HashMap::new();
            for (vis_pos, &log_idx) in visual_order.iter().enumerate() {
                for &n in &items[log_idx].3 {
                    node_first_x.entry(n).or_insert(vis_pos);
                    node_last_x.insert(n, vis_pos);
                    if !node_order.contains(&n) {
                        node_order.push(n);
                    }
                }
            }
            let has_left_edge = |n: usize| -> bool {
                let s = style_of(n);
                let clone = s.box_decoration_break == BoxDecorationBreak::Clone;
                let split = row.splits.iter().find(|s| s.node == n);
                if s.is_rtl() {
                    clone || (closed_on_line.contains(&n) && split.is_none_or(|s| s.last))
                } else {
                    clone || (first_seen.contains(&n) && split.is_none_or(|s| s.first))
                }
            };
            let has_right_edge = |n: usize| -> bool {
                let s = style_of(n);
                let clone = s.box_decoration_break == BoxDecorationBreak::Clone;
                let split = row.splits.iter().find(|s| s.node == n);
                if s.is_rtl() {
                    clone || (first_seen.contains(&n) && split.is_none_or(|s| s.first))
                } else {
                    clone || (closed_on_line.contains(&n) && split.is_none_or(|s| s.last))
                }
            };
            let mut line_x = x;
            for (vis_pos, &log_idx) in visual_order.iter().enumerate() {
                let (start_at, end_at, _, ref stack) = items[log_idx];
                // Close any active inline spans not present in this visual item.
                let to_close: Vec<usize> = active_spans
                    .keys()
                    .copied()
                    .filter(|n| !stack.contains(n))
                    .collect();
                for n in to_close {
                    if let Some((sx, s_stack, s_left)) = active_spans.remove(&n) {
                        let clone = self.style(n).box_decoration_break == BoxDecorationBreak::Clone;
                        let s_right = clone
                            || (has_right_edge(n)
                                && node_last_x.get(&n) == Some(&vis_pos.saturating_sub(1)));
                        if s_right {
                            line_x += self.side(n, row.width, false);
                        }
                        finished_spans.push((n, sx, line_x, s_stack, s_left, s_right));
                    }
                }
                // Open any inline spans newly entering at this visual item.
                for (depth, &n) in stack.iter().enumerate() {
                    active_spans.entry(n).or_insert_with(|| {
                        let clone = self.style(n).box_decoration_break == BoxDecorationBreak::Clone;
                        let s_left =
                            clone || (has_left_edge(n) && node_first_x.get(&n) == Some(&vis_pos));
                        let margin_l = self.style(n).margin_left.map_or(0.0, |m| m.of(row.width));
                        let span_start = line_x + if s_left { margin_l } else { 0.0 };
                        if s_left {
                            line_x += self.side(n, row.width, true);
                        }
                        (span_start, stack[..depth].to_vec(), s_left)
                    });
                }
                // Check if this item is a ruby sequence or a single unit.
                if matches!(row.units[start_at], Unit::Noted(_)) {
                    let noted_x = line_x;
                    let mut inner_wider = 0.0;
                    for u_at in start_at..end_at {
                        owners.resize(front.len(), owner);
                        owner = owner_of(&row.units[u_at]);
                        match &row.units[u_at] {
                            Unit::Noted(_) => {
                                line_x += row.sizes[u_at];
                            }
                            Unit::Note(_) if is_over(u_at, noted_x, line_x - noted_x) => {
                                line_x += row.sizes[u_at];
                            }
                            Unit::Letters(one)
                                if is_there(u_at) && is_over(u_at, line_x, one.width) =>
                            {
                                line_x += one.width;
                            }
                            Unit::Note(note) => {
                                let note_style = self.style(note.node);
                                let (dx, dy) = rel_shift(stack);
                                if note_style.ruby_position == RubyPosition::InterCharacter {
                                    let nx = row.place.0 + line_x - inner_wider + dx;
                                    let note_em = note_style.em();
                                    let chars: Vec<(Arc<Face>, usize, char)> = note
                                        .letters
                                        .iter()
                                        .flat_map(|one| {
                                            one.text.chars().map(move |ch| {
                                                (Arc::clone(&one.face), one.node, ch)
                                            })
                                        })
                                        .collect();
                                    let total_h = chars.len().max(1) as f64 * note_em;
                                    let mut ny = baseline - total_h / 2.0 + note_em * 0.8 + dy;
                                    for (face, cnode, ch) in chars {
                                        let one_style = self.style(cnode);
                                        let s = ch.to_string();
                                        let glyph = face.shape(&s, note_em, false)?;
                                        let gw: f64 = glyph.iter().map(|g| g.advance).sum();
                                        let stacked = Letters {
                                            node: cnode,
                                            size: note_em,
                                            face,
                                            glyphs: glyph
                                                .into_iter()
                                                .map(|g| (g.id, g.x, -g.y))
                                                .collect(),
                                            width: gw,
                                            text: s,
                                            space: false,
                                            hangs: false,
                                            hyphen: None,
                                            tab_stop: None,
                                            stand: Stand::Along,
                                            combined: false,
                                            cut: 0.0,
                                            spare: 0.0,
                                            bidi_level: 0,
                                        };
                                        self.write(
                                            row.container,
                                            &stacked,
                                            &one_style,
                                            (nx, ny),
                                            &mut front,
                                        )?;
                                        ny += note_em;
                                    }
                                } else {
                                    let far = self.note(row.container, note, &row.units[..u_at])?;
                                    let place =
                                        (row.place.0 + noted_x + dx, baseline + far.baseline + dy);
                                    self.annotate(
                                        row.container,
                                        note,
                                        place,
                                        line_x - inner_wider - noted_x,
                                        &mut front,
                                    )?;
                                }
                                line_x += row.sizes[u_at];
                            }
                            Unit::Letters(letters) if is_there(u_at) => {
                                let (height, _) = self.heights(row.container, letters.node)?;
                                let vshift = inline_shift(letters.node);
                                let (dx, dy) = rel_shift(stack);
                                let place = (
                                    row.place.0 + line_x + dx,
                                    baseline - height.shift - vshift + dy,
                                );
                                let lstyle = self.style(letters.node);
                                self.write(row.container, letters, &lstyle, place, &mut front)?;
                                self.emphasize(row.container, letters, place, &mut front)?;
                                inner_wider = if gaps.contains(&u_at) { gap } else { 0.0 };
                                line_x += letters.width + inner_wider;
                            }
                            _ => {}
                        }
                    }
                    continue;
                }
                owners.resize(front.len(), owner);
                owner = owner_of(&row.units[start_at]);
                match &row.units[start_at] {
                    Unit::Letters(one) if is_over(start_at, line_x, one.width) => {
                        line_x += one.width;
                    }
                    Unit::Atom(_) | Unit::Picture(_)
                        if is_over(start_at, line_x, row.sizes[start_at]) =>
                    {
                        line_x += row.sizes[start_at];
                    }
                    Unit::Letters(letters) => {
                        if let Some(stop) = letters.tab_stop {
                            let rel = line_x - row.indent;
                            let step = if stop > 0.0 {
                                let next = ((rel + 0.5) / stop).floor() * stop + stop;
                                next - rel
                            } else {
                                0.0
                            };
                            if let Some(Piece::Text(text)) = front.last_mut() {
                                text.words.push(Word {
                                    text: String::new(),
                                    x: row.place.0 + line_x,
                                    width: step,
                                });
                                text.width = row.place.0 + line_x + step - text.x;
                            }
                            line_x += step;
                            continue;
                        }
                        let (height, _) = self.heights(row.container, letters.node)?;
                        let vshift = inline_shift(letters.node);
                        if first == Some(start_at) {
                            line_x += letters.cut;
                        }
                        let (dx, dy) = rel_shift(stack);
                        let place = (
                            row.place.0 + line_x + dx,
                            baseline - height.shift - vshift + dy,
                        );
                        let lstyle = if out.first.is_none()
                            && self.fl_overrides.is_none()
                            && let Some(fl) = self.book.first_lines.get(&row.container)
                        {
                            let base = self.style(row.container);
                            Rc::clone(fl_cache.entry(letters.node).or_insert_with(|| {
                                Rc::new(crate::style::merge_first_line(
                                    &self.style(letters.node),
                                    fl,
                                    &base,
                                ))
                            }))
                        } else {
                            self.style(letters.node)
                        };
                        if let Some(sticky) = sticky_node(stack) {
                            let mut own = Vec::new();
                            self.write(row.container, letters, &lstyle, place, &mut own)?;
                            self.emphasize(row.container, letters, place, &mut own)?;
                            sticky_runs.push((
                                sticky,
                                letters.node,
                                row.place.0 + line_x + dx,
                                letters.width,
                                own,
                            ));
                        } else {
                            self.write(row.container, letters, &lstyle, place, &mut front)?;
                            self.emphasize(row.container, letters, place, &mut front)?;
                        }
                        let w = if gaps.contains(&start_at) { gap } else { 0.0 };
                        line_x += letters.width + w;
                    }
                    Unit::Picture(pic) => {
                        let (dx, dy) = rel_shift(stack);
                        let rect = Rect {
                            x: row.place.0 + line_x + dx,
                            y: baseline - pic.height + dy,
                            width: pic.width,
                            height: pic.height,
                        };
                        match &pic.content {
                            InlinePicKind::Pixels(image) => front.push(Piece::Picture(Picture {
                                image: *image,
                                rect,
                                clip: None,
                            })),
                            InlinePicKind::Svg(drawing) => {
                                front.push(Piece::Svg(Rc::clone(drawing), rect, rect))
                            }
                        }
                        line_x += row.sizes[start_at];
                        if gaps.contains(&start_at) {
                            line_x += gap;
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
                                shift + atom.baseline.map_or(whole, |line| line.y)
                            }
                        };
                        let mut fragment = atom.fragment;
                        let (dx, dy) = rel_shift(stack);
                        fragment.rect.x += row.place.0 + line_x + dx;
                        fragment.rect.y += baseline - above + dy;
                        out.free.extend(atom.free.into_iter().map(|free| Free {
                            x: free.x + fragment.rect.x,
                            y: free.y + fragment.rect.y,
                            ..free
                        }));
                        front.push(Piece::Atom(fragment));
                        line_x += row.sizes[start_at];
                        if gaps.contains(&start_at) {
                            line_x += gap;
                        }
                    }
                    _ => {}
                }
            }
            for (n, (sx, s_stack, s_left)) in active_spans {
                let clone = self.style(n).box_decoration_break == BoxDecorationBreak::Clone;
                let s_right = clone || has_right_edge(n);
                if s_right {
                    line_x += self.side(n, row.width, false);
                }
                finished_spans.push((n, sx, line_x, s_stack, s_left, s_right));
            }
            // Emit outer inline backgrounds before inner ones.
            finished_spans.sort_by_key(|(_, _, _, s_stack, _, _)| std::cmp::Reverse(s_stack.len()));
            for (node, sx, ex, s_stack, s_left, s_right) in finished_spans {
                let margin_r = self
                    .style(node)
                    .margin_right
                    .map_or(0.0, |m| m.of(row.width));
                let span_end = ex - if s_right { margin_r } else { 0.0 };
                let span = (sx, span_end);
                let clone = self.style(node).box_decoration_break == BoxDecorationBreak::Clone;
                let slice_off = if clone {
                    0.0
                } else {
                    let off = row_state.inline_slice.entry(node).or_insert(0.0);
                    let prev = *off;
                    *off += (span.1 - span.0).max(0.0);
                    prev
                };
                let mut piece =
                    self.behind(row, node, span, baseline, (s_left, s_right), slice_off)?;
                let (dx, dy) = rel_shift(&s_stack);
                if let Some(piece) = &mut piece
                    && (dx, dy) != (0.0, 0.0)
                {
                    *piece = shift_piece(piece.clone(), dx, dy);
                }
                if let Some(piece) = &mut piece {
                    let by = inline_shift(node);
                    if by != 0.0 {
                        *piece = shift_piece(piece.clone(), 0.0, -by);
                    }
                }
                let is_relative = self.style(node).position == Position::Relative;
                if is_relative || self.style(node).has_effects() {
                    let (height, metrics) = self.heights(row.container, node)?;
                    let edges = Edges::of(&self.style(node), row.width);
                    let rect = Rect {
                        x: row.place.0 + span.0 + dx,
                        y: baseline - height.shift - metrics.ascent - edges.top() + dy,
                        width: (span.1 - span.0).max(0.0),
                        height: metrics.ascent + metrics.descent + edges.high(),
                    };
                    if is_relative {
                        row_state.rel_boxes.entry(node).or_insert(rect);
                    }
                    let y = rect.y - inline_shift(node);
                    places.insert(node, Rect { y, ..rect });
                }
                back.push((node, piece));
            }
            for (free_node, f_stack) in free_nodes {
                let free = Free {
                    node: free_node,
                    share: (0.0, 0.0),
                    x: row.place.0 + line_x,
                    y: row.place.1,
                };
                if let Some(rel_node) = f_stack
                    .iter()
                    .rev()
                    .copied()
                    .find(|&n| self.style(n).position == Position::Relative)
                {
                    row_state.rel_free.push((rel_node, free));
                } else {
                    out.free.push(free);
                }
            }
            // Update `open` stack to reflect the end of this logical line.
            *open = cur_open;
            x = line_x;
            // Clear `started` so the LTR closing loop below is skipped.
            started.clear();
        }
        // Where a text with a note started, and how much wider the last letter got.
        let (mut noted, mut wider) = (x, 0.0);
        for (at, unit) in row.units.iter().enumerate() {
            if has_bidi {
                break;
            }
            owners.resize(front.len(), owner);
            owner = owner_of(unit);
            match unit {
                Unit::Noted(_) => {
                    x += row.sizes[at];
                    noted = x;
                }
                Unit::Note(_) if is_over(at, noted, x - noted) => x += row.sizes[at],
                Unit::Note(note) => {
                    let note_style = self.style(note.node);
                    let (dx, dy) = rel_shift(open);
                    if note_style.ruby_position == RubyPosition::InterCharacter {
                        let mut nx = row.place.0 + x - wider + dx;
                        let note_em = note_style.em();
                        let chars: Vec<(Arc<Face>, usize, char)> = note
                            .letters
                            .iter()
                            .flat_map(|one| {
                                one.text
                                    .chars()
                                    .map(move |ch| (Arc::clone(&one.face), one.node, ch))
                            })
                            .collect();
                        let total_h = chars.len().max(1) as f64 * note_em;
                        let mut ny = baseline - total_h / 2.0 + note_em * 0.8 + dy;
                        for (face, cnode, ch) in chars {
                            let one_style = self.style(cnode);
                            let s = ch.to_string();
                            let glyph = face.shape(&s, note_em, false)?;
                            let gw: f64 = glyph.iter().map(|g| g.advance).sum();
                            let stacked = Letters {
                                node: cnode,
                                size: note_em,
                                face,
                                glyphs: glyph.into_iter().map(|g| (g.id, g.x, -g.y)).collect(),
                                width: gw,
                                text: s,
                                space: false,
                                hangs: false,
                                hyphen: None,
                                tab_stop: None,
                                stand: Stand::Along,
                                combined: false,
                                cut: 0.0,
                                spare: 0.0,
                                bidi_level: 0,
                            };
                            self.write(row.container, &stacked, &one_style, (nx, ny), &mut front)?;
                            ny += note_em;
                        }
                        let _ = &mut nx;
                    } else {
                        let far = self.note(row.container, note, &row.units[..at])?;
                        let place = (row.place.0 + noted + dx, baseline + far.baseline + dy);
                        self.annotate(row.container, note, place, x - wider - noted, &mut front)?;
                    }
                    x += row.sizes[at];
                }
                Unit::Letters(one)
                    if is_there(at) && one.hyphen.is_none() && is_over(at, x, one.width) =>
                {
                    x += one.width;
                }
                Unit::Atom(_) | Unit::Picture(_) if is_over(at, x, row.sizes[at]) => {
                    x += row.sizes[at];
                }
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
                    let (dx, dy) = rel_shift(open);
                    open.pop();
                    if let Some((node, start, first)) = started.pop() {
                        let clone =
                            self.style(node).box_decoration_break == BoxDecorationBreak::Clone;
                        let split = row.splits.iter().find(|s| s.node == node);
                        let sides = if clone {
                            (true, true)
                        } else {
                            (
                                first && split.is_none_or(|s| s.first),
                                split.is_none_or(|s| s.last),
                            )
                        };
                        let span = (start, x - margin);
                        let slice_off = if clone {
                            0.0
                        } else {
                            let off = row_state.inline_slice.entry(node).or_insert(0.0);
                            let prev = *off;
                            *off += (span.1 - span.0).max(0.0);
                            prev
                        };
                        let mut piece = self.behind(row, node, span, baseline, sides, slice_off)?;
                        if let Some(piece) = &mut piece
                            && (dx, dy) != (0.0, 0.0)
                        {
                            *piece = shift_piece(piece.clone(), dx, dy);
                        }
                        if let Some(piece) = &mut piece {
                            let by = inline_shift(node);
                            if by != 0.0 {
                                *piece = shift_piece(piece.clone(), 0.0, -by);
                            }
                        }
                        let is_relative = self.style(node).position == Position::Relative;
                        if is_relative || self.style(node).has_effects() {
                            let (height, metrics) = self.heights(row.container, node)?;
                            let edges = Edges::of(&self.style(node), row.width);
                            let rect = Rect {
                                x: row.place.0 + span.0 + dx,
                                y: baseline - height.shift - metrics.ascent - edges.top() + dy,
                                width: (span.1 - span.0).max(0.0),
                                height: metrics.ascent + metrics.descent + edges.high(),
                            };
                            if is_relative {
                                row_state.rel_boxes.entry(node).or_insert(rect);
                            }
                            let y = rect.y - inline_shift(node);
                            places.insert(node, Rect { y, ..rect });
                        }
                        back.push((node, piece));
                    }
                }
                Unit::Letters(letters)
                    if is_there(at)
                        && (letters.hyphen.is_none() || hyphen.is_some() && last == Some(at)) =>
                {
                    if let Some(stop) = letters.tab_stop {
                        let rel = x - row.indent;
                        let step = if stop > 0.0 {
                            let next = ((rel + 0.5) / stop).floor() * stop + stop;
                            next - rel
                        } else {
                            0.0
                        };
                        if let Some(Piece::Text(text)) = front.last_mut() {
                            text.words.push(Word {
                                text: String::new(),
                                x: row.place.0 + x,
                                width: step,
                            });
                            text.width = row.place.0 + x + step - text.x;
                        }
                        x += step;
                        continue;
                    }
                    let (height, _) = self.heights(row.container, letters.node)?;
                    let vshift = inline_shift(letters.node);
                    if first == Some(at) {
                        x += letters.cut;
                    }
                    let (dx, dy) = rel_shift(open);
                    let place = (row.place.0 + x + dx, baseline - height.shift - vshift + dy);
                    let style = if out.first.is_none()
                        && self.fl_overrides.is_none()
                        && let Some(fl) = self.book.first_lines.get(&row.container)
                    {
                        let base = self.style(row.container);
                        Rc::clone(fl_cache.entry(letters.node).or_insert_with(|| {
                            Rc::new(crate::style::merge_first_line(
                                &self.style(letters.node),
                                fl,
                                &base,
                            ))
                        }))
                    } else {
                        self.style(letters.node)
                    };
                    if let Some(sticky) = sticky_node(open) {
                        let mut own = Vec::new();
                        self.write(row.container, letters, &style, place, &mut own)?;
                        self.emphasize(row.container, letters, place, &mut own)?;
                        sticky_runs.push((
                            sticky,
                            letters.node,
                            row.place.0 + x + dx,
                            letters.width,
                            own,
                        ));
                    } else {
                        self.write(row.container, letters, &style, place, &mut front)?;
                        self.emphasize(row.container, letters, place, &mut front)?;
                    }
                    wider = if gaps.contains(&at) { gap } else { 0.0 };
                    x += letters.width + wider;
                }
                Unit::Picture(pic) => {
                    let rect = Rect {
                        x: row.place.0 + x + rel_shift(open).0,
                        y: baseline - pic.height + rel_shift(open).1,
                        width: pic.width,
                        height: pic.height,
                    };
                    match &pic.content {
                        InlinePicKind::Pixels(image) => front.push(Piece::Picture(Picture {
                            image: *image,
                            rect,
                            clip: None,
                        })),
                        InlinePicKind::Svg(drawing) => {
                            front.push(Piece::Svg(Rc::clone(drawing), rect, rect))
                        }
                    }
                    x += row.sizes[at];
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
                            shift + atom.baseline.map_or(whole, |line| line.y)
                        }
                    };
                    let mut fragment = atom.fragment;
                    fragment.rect.x += row.place.0 + x;
                    fragment.rect.y += baseline - above;
                    let (dx, dy) = rel_shift(open);
                    fragment.rect.x += dx;
                    fragment.rect.y += dy;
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
                    self.is_plain(row.container, *node)?;
                    let free = Free {
                        node: *node,
                        share: (0.0, 0.0),
                        x: row.place.0 + x,
                        y: row.place.1,
                    };
                    if let Some(rel_node) = open
                        .iter()
                        .rev()
                        .copied()
                        .find(|&n| self.style(n).position == Position::Relative)
                    {
                        row_state.rel_free.push((rel_node, free));
                    } else {
                        // A block would start on the next line.
                        out.free.push(free);
                    }
                }
                Unit::Letters(_) | Unit::Break(_) | Unit::Float(_) | Unit::Text(..) => {}
            }
        }
        for (idx, (node, start, first)) in started.into_iter().enumerate().rev() {
            let clone = self.style(node).box_decoration_break == BoxDecorationBreak::Clone;
            let split = row.splits.iter().find(|s| s.node == node);
            let sides = if clone {
                (true, true)
            } else {
                (first && split.is_none_or(|s| s.first), false)
            };
            let end = if clone {
                x += self.side(node, row.width, false);
                x
            } else {
                x
            };
            let slice_off = if clone {
                0.0
            } else {
                let off = row_state.inline_slice.entry(node).or_insert(0.0);
                let prev = *off;
                *off += (end - start).max(0.0);
                prev
            };
            let mut piece = self.behind(row, node, (start, end), baseline, sides, slice_off)?;
            let (dx, dy) = if open.is_empty() {
                (0.0, 0.0)
            } else {
                rel_shift(&open[..=idx.min(open.len() - 1)])
            };
            if let Some(piece) = &mut piece
                && (dx, dy) != (0.0, 0.0)
            {
                *piece = shift_piece(piece.clone(), dx, dy);
            }
            if let Some(piece) = &mut piece {
                let by = inline_shift(node);
                if by != 0.0 {
                    *piece = shift_piece(piece.clone(), 0.0, -by);
                }
            }
            let is_relative = self.style(node).position == Position::Relative;
            if is_relative || self.style(node).has_effects() {
                let (height, metrics) = self.heights(row.container, node)?;
                let edges = Edges::of(&self.style(node), row.width);
                let rect = Rect {
                    x: row.place.0 + start + dx,
                    y: baseline - height.shift - metrics.ascent - edges.top() + dy,
                    width: (end - start).max(0.0),
                    height: metrics.ascent + metrics.descent + edges.high(),
                };
                if is_relative {
                    row_state.rel_boxes.entry(node).or_insert(rect);
                }
                let y = rect.y - inline_shift(node);
                places.insert(node, Rect { y, ..rect });
            }
            back.push((node, piece));
        }
        if !is_real {
            return Ok(0.0);
        }
        let start = baseline - top;
        let end = start + top + bottom;
        let line = Baseline {
            y: baseline,
            middle: (start + end) / 2.0,
        };
        out.pieces.push(Piece::Line(
            start - above.max(0.0),
            end + below.max(0.0),
            line.middle,
        ));
        if out.first.is_none()
            && let Some(fl) = self.book.first_lines.get(&row.container)
            && fl.has_background()
        {
            let rect = Rect {
                x: row.place.0 + line_start_x,
                y: start,
                width: (x - line_start_x).max(0.0),
                height: top + bottom,
            };
            out.pieces
                .push(Piece::Inline(Rc::clone(fl), rect, [0.0; 4], 0.0));
        }
        owners.resize(front.len(), owner);
        if let Some(ended) = ended.get() {
            let mut x = match row.para_rtl {
                true => ended - dots_width,
                false => ended,
            };
            // They are not a part of the text of the book.
            let mut own = Vec::new();
            for one in &dots {
                let place = (row.place.0 + x, baseline);
                self.write(row.container, one, &style, place, &mut own)?;
                x += one.width;
            }
            front.extend(own.into_iter().map(|mut piece| {
                if let Piece::Text(text) = &mut piece {
                    text.words.clear();
                }
                piece
            }));
            owners.resize(front.len(), row.container);
        }
        // The outer elements are behind the inner ones, which end first.
        let back = back.into_iter().rev();
        let back = back.filter_map(|(node, piece)| Some((node, piece?)));
        let mut all: Vec<_> = back.chain(owners.into_iter().zip(front)).collect();
        for (node, inner, sx, sw, pieces) in sticky_runs {
            let rect = Rect {
                x: sx,
                y: start,
                width: sw,
                height: top + bottom,
            };
            let around = self.effects(node, inner);
            let pieces = pieces.into_iter().map(|one| (around.clone(), one));
            let pieces = self.grouped(pieces.collect(), 0, &places)?.into_iter();
            let fragment = Fragment {
                node: Some(node),
                style: self.style(node),
                rect,
                look: Look::default(),
                pieces: pieces
                    .map(|piece| shift_piece(piece, -rect.x, -rect.y))
                    .collect(),
            };
            let outer = self.document.nodes[node].parent.unwrap_or(row.container);
            all.push((outer, Piece::Atom(fragment)));
        }
        let all = all.into_iter();
        let all = all.map(|(node, piece)| (self.effects(row.container, node), piece));
        out.pieces.extend(self.grouped(all.collect(), 0, &places)?);
        if out.first.is_none() {
            out.first = Some(line);
            out.notes.above = above;
        }
        out.baseline = Some(line);
        out.notes.below = below;
        Ok(shift + top + bottom)
    }

    /// Puts a note next to its text, which starts at `place` and is `width` long.
    fn annotate(
        &mut self,
        container: usize,
        note: &Note,
        (x, baseline): (f64, f64),
        width: f64,
        out: &mut Vec<Piece>,
    ) -> Result<(), PaintError> {
        let used: f64 = note.letters.iter().map(|one| one.width).sum();
        let rest = (width - used).max(0.0);
        let align = self.style(note.node).ruby_align;
        let (before, between) = match align {
            RubyAlign::Start => (0.0, 0.0),
            RubyAlign::Center => (rest / 2.0, 0.0),
            RubyAlign::SpaceBetween if note.letters.len() > 1 => {
                (0.0, rest / (note.letters.len() - 1) as f64)
            }
            RubyAlign::SpaceBetween => (rest / 2.0, 0.0),
            RubyAlign::SpaceAround => {
                match note.letters.iter().all(|one| is_wide_text(&one.text)) {
                    true => {
                        let one = rest / note.letters.len() as f64;
                        (one / 2.0, one)
                    }
                    false => (rest / 2.0, 0.0),
                }
            }
        };
        let mut x = x + before;
        for one in &note.letters {
            let style = self.style(one.node);
            self.write(container, one, &style, (x, baseline), out)?;
            x += one.width + between;
        }
        Ok(())
    }

    /// Where a note is from the line. Its text is at the end of `before`.
    fn note(&mut self, container: usize, note: &Note, before: &[Unit]) -> Result<Far, PaintError> {
        let mut nodes: Vec<usize> = Vec::new();
        for unit in before.iter().rev() {
            match unit {
                Unit::Noted(_) => break,
                Unit::Letters(one) if nodes.last() != Some(&one.node) => nodes.push(one.node),
                _ => {}
            }
        }
        if nodes.is_empty() {
            nodes.extend(self.document.nodes[note.node].parent);
        }
        let mut around = (f64::MIN, f64::MIN);
        for node in nodes {
            let (height, metrics) = self.heights(container, node)?;
            let (up, down) = self.square(self.style(node).em(), metrics);
            around.0 = around.0.max(up + height.shift);
            around.1 = around.1.max(down - height.shift);
        }
        let style = self.style(note.node);
        let own = self.metrics(note.node)?;
        Ok(self.far(
            around,
            &style,
            own,
            style.ruby_position == RubyPosition::Under,
        ))
    }

    /// How far the square that a letter is in goes up and down.
    fn square(&self, em: f64, metrics: Metrics) -> (f64, f64) {
        let ascent = match self.stands() {
            true => em / 2.0,
            false => em * metrics.ascent / (metrics.ascent + metrics.descent).max(1.0),
        };
        (ascent, em - ascent)
    }

    /// Where a small text is next to one that goes up and down as far as `around`.
    fn far(&self, around: (f64, f64), small: &Style, own: Metrics, under: bool) -> Far {
        // The squares that the letters of both are in touch each other.
        let own = self.square(small.em(), own);
        match under {
            true => Far {
                baseline: around.1 + own.0,
                above: -around.1,
                below: around.1 + small.em(),
            },
            false => Far {
                baseline: -around.0 - own.1,
                above: around.0 + small.em(),
                below: -around.0,
            },
        }
    }

    /// The mark next to a character, if it gets one, and where.
    fn emphasis(&mut self, letters: &Letters) -> Result<Option<(Rc<Mark>, Far)>, PaintError> {
        let node = letters.node;
        let style = self.style(node);
        let Some(emphasis) = &style.emphasis else {
            return Ok(None);
        };
        let has_mark = letters.text.chars().next().is_some_and(is_marked);
        if !has_mark {
            return Ok(None);
        }
        let mark = match self.marks.get(&node) {
            Some(mark) => Rc::clone(mark),
            None => {
                let small = Rc::new(Style {
                    font_size: px(style.em() / 2.0),
                    color: Color::Rgba(style.rgba(style.emphasis_color)),
                    text_decoration: [false; 3],
                    ..(*style).clone()
                });
                let text = emphasis.text(self.stands());
                let mark = Rc::new(Mark {
                    letters: self.small(node, &small, text)?,
                    style: small,
                });
                self.marks.insert(node, Rc::clone(&mark));
                mark
            }
        };
        let place = style.emphasis_place;
        let under = match self.stands() {
            true => place.right == Some(false),
            false => place.under,
        };
        let Some(first) = mark.letters.first() else {
            return Ok(None);
        };
        let own = self.around(first.face.metrics(mark.style.em()));
        let around = self.metrics(node)?;
        let around = self.square(style.em(), around);
        let far = self.far(around, &mark.style, own, under);
        Ok(Some((mark, far)))
    }

    /// Puts the mark of a text next to one of its characters.
    fn emphasize(
        &mut self,
        container: usize,
        letters: &Letters,
        (x, baseline): (f64, f64),
        out: &mut Vec<Piece>,
    ) -> Result<(), PaintError> {
        let Some((mark, far)) = self.emphasis(letters)? else {
            return Ok(());
        };
        let style = self.style(letters.node);
        let width: f64 = mark.letters.iter().map(|one| one.width).sum();
        let mut x = x + (letters.width - style.letter_spacing.of(style.em()) - width) / 2.0;
        for one in &mark.letters {
            self.write(
                container,
                one,
                &mark.style,
                (x, baseline + far.baseline),
                out,
            )?;
            x += one.width;
        }
        // It is not a part of the text of the book.
        if let Some(Piece::Text(text)) = out.last_mut() {
            text.words.clear();
        }
        Ok(())
    }

    /// The letters of a text that is smaller than the one of its element.
    fn small(&self, node: usize, style: &Style, text: &str) -> Result<Vec<Letters>, PaintError> {
        let kind = self.text_kind(node);
        let stack = self
            .book
            .fonts
            .stack(style, kind, self.book.faces, self.book.files)?;
        let mut out = Vec::new();
        for letter in text.chars() {
            let found = stack.iter().find(|face| face.has(letter)).cloned();
            let found = found.or_else(|| self.book.fonts.other(letter, style, kind));
            let face = found.ok_or_else(|| {
                PaintError::Font(format!("no font has `{letter}`, which is next to a text"))
            })?;
            let text = letter.to_string();
            let glyphs = match self.stands() {
                true => face.shape_down(&text, style.em())?,
                false => face.shape(&text, style.em(), true)?,
            };
            out.push(Letters {
                node,
                size: style.em(),
                glyphs: glyphs
                    .iter()
                    .map(|one| match self.stands() {
                        true => (one.id, -one.y, -one.x),
                        false => (one.id, one.x, -one.y),
                    })
                    .collect(),
                stand: match self.stands() {
                    true => Stand::Upright(1.0),
                    false => Stand::Along,
                },
                width: glyphs.iter().map(|one| one.advance).sum(),
                face,
                text,
                space: false,
                hangs: false,
                hyphen: None,
                tab_stop: None,
                combined: false,
                cut: 0.0,
                spare: 0.0,
                bidi_level: 0,
            });
        }
        Ok(out)
    }

    /// The background and borders of an element in a line.
    fn behind(
        &mut self,
        row: &Row,
        node: usize,
        (start, end): (f64, f64),
        baseline: f64,
        (first, last): (bool, bool),
        bg_offset: f64,
    ) -> Result<Option<Piece>, PaintError> {
        let style = self.style(node);
        let edges = Edges::of(&style, row.width);
        let has_outline = !matches!(
            style.outline_style,
            crate::style::BorderStyle::None | crate::style::BorderStyle::Hidden
        ) && style.outline_width.value > 0.0;
        if style.border_image.is_some() && !(first && last) {
            return Err(self.unsupported(node, "a `border-image` in more than one line"));
        }
        if !style.has_background()
            && style.border_image.is_none()
            && edges.border == [0.0; 4]
            && !has_outline
            && style.box_shadow.is_empty()
        {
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
        Ok(Some(Piece::Inline(style, rect, border, bg_offset)))
    }

    /// An error if an element around one that has its own place has a look for all that is in it.
    fn is_plain(&self, container: usize, node: usize) -> Result<(), PaintError> {
        let parent = self.document.nodes[node].parent;
        match parent.is_none_or(|parent| self.effects(container, parent).is_empty()) {
            true => Ok(()),
            false => Err(self.unsupported(node, "`opacity`, `filter` or such of a line around")),
        }
    }

    /// The elements around `node` in the same line that have a look for all that is in them, with itself. The
    /// first one is around the others.
    fn effects(&self, container: usize, node: usize) -> Vec<usize> {
        let up = std::iter::successors(Some(node), |&one| self.document.nodes[one].parent);
        let mut all: Vec<usize> = up
            .take_while(|&one| one != container)
            .filter(|&one| self.style(one).has_effects())
            .collect();
        all.reverse();
        all
    }

    /// Puts what is in elements with such a look into a box for each of them, with the place that this has in
    /// the line.
    // shortcut: each line has its own box, so the shadow of one is over the line before. All lines of an element
    // have to be known first to do it like a browser, once a book has such a shadow.
    fn grouped(
        &self,
        pieces: Vec<Inside>,
        depth: usize,
        places: &HashMap<usize, Rect>,
    ) -> Result<Vec<Piece>, PaintError> {
        let mut out = Vec::new();
        // Where each of them goes: at its first text and not at what is behind that, so the words stay in order.
        let mut inside: Vec<(usize, Option<usize>, Vec<Inside>)> = Vec::new();
        for (around, piece) in pieces {
            let Some(&node) = around.get(depth) else {
                out.push(piece);
                continue;
            };
            let known = inside.iter().position(|one| one.0 == node);
            let known = known.unwrap_or_else(|| {
                inside.push((node, None, Vec::new()));
                inside.len() - 1
            });
            if !matches!(piece, Piece::Inline(..)) {
                inside[known].1.get_or_insert(out.len());
            }
            inside[known].2.push((around, piece));
        }
        inside.sort_by_key(|one| one.1.unwrap_or(usize::MAX));
        for (node, at, pieces) in inside.into_iter().rev() {
            let style = self.style(node);
            let place = places.get(&node).copied();
            if let Some(clip) = &style.clip_path
                && (place.is_none() || clip.area != BgBox::Border)
            {
                return Err(self.unsupported(node, "such a `clip-path` in a line"));
            }
            let rect = place.unwrap_or(Rect {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 0.0,
            });
            let pieces = self.grouped(pieces, depth + 1, places)?.into_iter();
            let group = Piece::Atom(Fragment {
                node: Some(node),
                style: Rc::new(Style {
                    opacity: style.opacity,
                    clip_path: style.clip_path.clone(),
                    mix_blend_mode: style.mix_blend_mode,
                    filter: Rc::clone(&style.filter),
                    color: style.color,
                    writing_mode: style.writing_mode,
                    ..Style::default()
                }),
                rect,
                look: Look::default(),
                pieces: pieces
                    .map(|piece| shift_piece(piece, -rect.x, -rect.y))
                    .collect(),
            });
            out.insert(at.unwrap_or(out.len()), group);
        }
        Ok(out)
    }

    /// The lines that go with a text, which all elements around it can say.
    fn decorations(
        &mut self,
        container: usize,
        node: usize,
        face: &Face,
        size: f64,
    ) -> Result<Vec<(Line, [u8; 4])>, PaintError> {
        let mut all = Vec::new();
        let mut around = Some(node);
        let mut is_inside = true;
        while let Some(one) = around {
            let style = self.style(one);
            if style.text_decoration != [false; 3] && self.stands() {
                // The baseline is in the middle of the letters, so one line would go through larger ones.
                all.extend(self.decorate(one, (face, size), 0.0, (face, size)));
            } else if style.text_decoration != [false; 3] {
                // One that is not in a line has the line itself.
                let line = if is_inside { one } else { container };
                // Its baseline is below the one of a text that is higher.
                let shift = self.heights(container, node)?.0.shift;
                let shift = shift - self.heights(container, line)?.0.shift;
                let from = Arc::clone(&self.stack(line)?[0]);
                let em = self.style(line).em();
                all.extend(self.decorate(one, (&from, em), shift, (face, size)));
            }
            let is_out = style.is_out() || self.is_float(one);
            // Browsers have no lines next to a note.
            let is_apart = matches!(
                style.display,
                Display::InlineBlock
                    | Display::InlineFlex
                    | Display::InlineGrid
                    | Display::RubyText
            );
            if is_out || is_apart {
                break;
            }
            is_inside &= one != container;
            around = self.document.nodes[one].parent;
        }
        // Those of the inner elements are on top.
        all.reverse();
        Ok(all)
    }

    /// The lines of the element `one` for letters in `face`. An underline is one line for all that is in the
    /// element, so it goes with the font `from`, which has its baseline `shift` below that of the letters.
    fn decorate(
        &self,
        one: usize,
        (from, em): (&Face, f64),
        shift: f64,
        (face, size): (&Face, f64),
    ) -> impl Iterator<Item = (Line, [u8; 4])> + use<> {
        let style = self.style(one);
        let [under, over, through] = style.text_decoration;
        let color = style.rgba(style.decoration_color);
        let exact = from.thickness(style.decoration_thickness, em);
        let thickness = exact.floor();
        // Below and above the element, and the text.
        let whole = self.around(from.metrics(em));
        let own = self.around(face.metrics(size));
        let far = style.underline_offset.map_or(0.0, |far| far.of(em));
        let below = |metrics: Metrics| metrics.descent + 1.0;
        let above = |metrics: Metrics| -metrics.ascent - thickness;
        let mut is_above = false;
        let first = match style.underline_offset {
            _ if self.stands() => {
                let language = self.text_kind(one).language;
                let is_right = style.underline_place.right;
                is_above = is_right.unwrap_or(matches!(language.get(..2), Some("ja" | "ko")));
                match is_above {
                    true => above(whole) - 1.0 - far,
                    false => below(whole) + far,
                }
            }
            _ if style.underline_place.under => below(whole) + far,
            Some(_) => far,
            // A part of the size is not always exact.
            None => (exact / 2.0 - 1e-6).ceil().max(1.0),
        };
        // An overline is on the other side of an underline.
        let other = if is_above { below(own) } else { above(own) };
        let ascent = face.metrics(size).ascent;
        let from_top = if self.stands() { own.ascent } else { ascent };
        let middle = (ascent * 2.0 / 3.0 - exact / 2.0).round() - from_top;
        // The second line of two is further away.
        let is_wave = style.decoration_style == LineStyle::Wavy;
        let next = exact + 1.0;
        let (next, next_middle) = match is_wave {
            true => (next, 0.0),
            false => (next.round(), next.floor()),
        };
        let side = |is_above: bool| if is_above { -next } else { next };
        let skip = style.skip_ink;
        let skip_under = !self.stands() && skip != SkipInk::None;
        let skip_over = skip == SkipInk::All;
        let lines = [
            (under, first + shift, side(is_above), false, skip_under),
            (over, other, side(!is_above), false, skip_over),
            (through, middle, next_middle, true, false),
        ];
        let lines = lines.into_iter().filter(|line| line.0);
        lines.map(move |(_, top, second, through, skip_ink)| {
            let line = Line {
                top,
                thickness: exact,
                style: style.decoration_style,
                second,
                through,
                skip_ink,
            };
            (line, color)
        })
    }

    /// Adds letters to the text before them, or as a new one.
    fn write(
        &mut self,
        container: usize,
        letters: &Letters,
        style: &Rc<Style>,
        (x, baseline): (f64, f64),
        out: &mut Vec<Piece>,
    ) -> Result<(), PaintError> {
        let fits = |piece: &Piece| {
            matches!(piece, Piece::Text(text) if Rc::ptr_eq(&text.style, style)
                && Arc::ptr_eq(&text.face, &letters.face)
                && text.stand == letters.stand
                && text.size == letters.size
                && text.baseline == baseline)
        };
        if !out.last().is_some_and(fits) {
            let size = letters.size;
            out.push(Piece::Text(Text {
                face: Arc::clone(&letters.face),
                size,
                stand: letters.stand,
                glyphs: Vec::new(),
                x,
                width: 0.0,
                baseline,
                metrics: self.around(letters.face.metrics(size)),
                lines: self.decorations(container, letters.node, &letters.face, style.em())?,
                words: Vec::new(),
                style: Rc::clone(style),
            }));
        }
        let Some(Piece::Text(text)) = out.last_mut() else {
            return Ok(());
        };
        let glyphs = letters.glyphs.iter();
        text.glyphs
            .extend(glyphs.map(|&(id, left, down)| (id, x + left, baseline + down)));
        let end = x + letters.width;
        // Text without spaces has no words, so each character is one.
        let is_one = is_wide_text(&letters.text)
            || text
                .words
                .last()
                .is_some_and(|word| is_wide_text(&word.text));
        if letters.text.chars().all(char::is_whitespace) {
            text.words.push(Word {
                text: String::new(),
                x: end,
                width: 0.0,
            });
        } else if let Some(word) = text.words.last_mut()
            && (!is_one || word.text.is_empty())
        {
            if word.text.is_empty() {
                // A space can be wider than its letter in a justified line.
                word.x = x;
            }
            if letters.bidi_level % 2 == 1 {
                word.text.insert_str(0, &letters.text);
            } else {
                word.text.push_str(&letters.text);
            }
            word.width = end - word.x;
        } else {
            text.words.push(Word {
                text: letters.text.clone(),
                x,
                width: letters.width,
            });
        }
        text.width = end - text.x;
        Ok(())
    }

    /// The narrowest and widest that the inside of a box gets.
    fn inside_widths(&mut self, node: usize) -> Result<(f64, f64), PaintError> {
        if let Some(&widths) = self.widths.get(&node) {
            return Ok(widths);
        }
        if is_table(self.style(node).display) {
            let widths = self.table_widths(node)?;
            self.widths.insert(node, widths);
            return Ok(widths);
        }
        if self.style(node).display.has_boxes() {
            let widths = self.box_widths(node)?;
            self.widths.insert(node, widths);
            return Ok(widths);
        }
        let mut widths: (f64, f64) = (0.0, 0.0);
        let mut floats = 0.0;
        for child in self.children(node)? {
            let (least, most) = match child {
                Child::Free(_) => continue,
                Child::Block(child) => {
                    if self.style(child).clear != Clear::None {
                        floats = 0.0;
                    }
                    self.outside_widths(child)?
                }
                Child::Lines(ref nodes, ref splits) => self.line_widths(node, nodes, splits)?,
            };
            widths = (widths.0.max(least), widths.1.max(floats + most));
            if let Child::Lines(nodes, _) = child {
                for one in nodes {
                    if self.is_float(one) {
                        floats += self.outside_widths(one)?.1;
                    }
                }
            }
        }
        if let Some(legend) = self.legend(node) {
            let (least, most) = self.outside_widths(legend)?;
            widths = (widths.0.max(least), widths.1.max(most));
        }
        if self.has_columns(node) {
            widths = self.column_widths(node, widths);
        }
        self.widths.insert(node, widths);
        Ok(widths)
    }

    fn outside_widths(&mut self, node: usize) -> Result<(f64, f64), PaintError> {
        let style = self.style(node);
        if style.is_vertical() != self.vertical {
            let width = self.turned(node, f64::INFINITY, None)?.fragment.rect.width;
            return Ok((width, width));
        }
        let edges = Edges::of(&style, 0.0);
        // A part of a width that is not known yet is nothing.
        let fixed = |side: Auto| side.and_then(|side| resolve(Some(side), None));
        let own = fixed(style.width).map(|own| edges.inside(&style, own));
        let sides = [style.width, style.min_width, style.max_width];
        let has_word = sides.into_iter().flatten().any(Length::is_word);
        let inside = match has_word && !self.is_replaced(node) {
            true => Some(self.inside_widths(node)?),
            false => None,
        };
        let by_word = |side: Auto| match (side?.unit, inside?) {
            (LengthUnit::Least, (least, _)) => Some(least),
            (LengthUnit::Most, (_, most)) => Some(most),
            _ => None,
        };
        let (least, most) = match own.or(by_word(style.width)) {
            Some(own) => (own, own),
            None if self.is_replaced(node) => {
                let (width, _) = self.replaced(node, f64::INFINITY, None, f64::INFINITY)?;
                (width, width)
            }
            None => self.inside_widths(node)?,
        };
        let of = |side: Auto| {
            let known = fixed(side).map(|side| edges.inside(&style, side));
            known.or(by_word(side))
        };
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

    fn line_widths(
        &mut self,
        container: usize,
        nodes: &[usize],
        splits: &[Split],
    ) -> Result<(f64, f64), PaintError> {
        let units = self.units(container, nodes, splits)?;
        let (mut least, mut most) = (0.0_f64, 0.0_f64);
        // The width of the line and of its last part that cannot be broken, with and without the spaces
        // at their end.
        let (mut line, mut part, mut spaces) = (0.0, 0.0, 0.0);
        // The spaces at the end of the part that can go over the end of a line.
        let mut over = 0.0;
        let mut floats = 0.0;
        for at in 0..units.all.len() {
            let size = match &units.all[at] {
                Unit::Noted(size) => *size,
                Unit::Note(note) => {
                    if self.style(note.node).ruby_position == RubyPosition::InterCharacter {
                        note.letters.iter().map(|one| one.width).sum()
                    } else {
                        -note.less
                    }
                }
                Unit::Open(node) => self.side(*node, 0.0, true),
                Unit::Close(node) => self.side(*node, 0.0, false),
                Unit::Letters(letters) if letters.space => {
                    if line > 0.0 {
                        spaces += letters.width;
                    }
                    continue;
                }
                Unit::Letters(letters) => letters.width,
                Unit::Picture(pic) => {
                    least = least.max(pic.width);
                    pic.width
                }
                Unit::Atom(node) => {
                    let (narrow, wide) = self.outside_widths(*node)?;
                    least = least.max(narrow);
                    wide
                }
                Unit::Break(_) => {
                    most = most.max(line);
                    least = least.max(part - over);
                    (line, part, spaces, over) = (0.0, 0.0, 0.0, 0.0);
                    continue;
                }
                Unit::Float(node) => {
                    let (narrow, wide) = self.outside_widths(*node)?;
                    least = least.max(narrow);
                    floats += wide;
                    continue;
                }
                Unit::Free(_) | Unit::Text(..) => continue,
            };
            if at > 0 && self.can_break(&units, at) {
                least = least.max(part - over);
                (part, over) = (0.0, 0.0);
            } else {
                part += spaces;
            }
            line += spaces + size;
            spaces = 0.0;
            if !matches!(units.all[at], Unit::Atom(_) | Unit::Picture(_)) {
                part += size;
            }
            match &units.all[at] {
                Unit::Letters(letters) if letters.hangs => over += size,
                Unit::Letters(_) | Unit::Atom(_) | Unit::Picture(_) => over = 0.0,
                _ => {}
            }
        }
        Ok((least.max(part - over), most.max(line) + floats))
    }

    fn image(&mut self, node: usize, link: &str) -> Result<Source, PaintError> {
        self.image_from(node, self.book.path, link)
    }

    fn image_from(&mut self, node: usize, base: &str, link: &str) -> Result<Source, PaintError> {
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
        let file = open(self.book.files, base, link).ok_or_else(missing)?;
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
        let path = file.path;
        match self.book.images.open(file.data) {
            Ok(image) => self.images.push((path, image)),
            Err(error) => return Err(PaintError::Image { path, error }),
        }
        Ok(Source::Pixels(self.images.len() - 1))
    }

    /// The width and height that an image has without any rules, and their ratio.
    fn natural(&mut self, node: usize) -> Result<(Auto2, Auto2, Auto2), PaintError> {
        let Some(element) = self.document.element(node) else {
            return Ok((None, None, None));
        };
        if let Some((base, link)) = self.content_image(node) {
            let from = if base.is_empty() {
                self.book.path
            } else {
                &*base
            };
            return Ok(match self.image_from(node, from, &link)? {
                Source::Pixels(at) => {
                    let (width, height) = self.size(at);
                    (Some(width), Some(height), Some(width / height))
                }
                Source::Svg(found) => svg::natural(&found),
            });
        }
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

    /// The same for vertical text, which has everything on its side.
    fn natural_along(&mut self, node: usize) -> Result<(Auto2, Auto2, Auto2), PaintError> {
        let (width, height, ratio) = self.natural(node)?;
        let (width, height, ratio) = match self.vertical {
            true => (height, width, ratio.map(|ratio| 1.0 / ratio)),
            false => (width, height, ratio),
        };
        let style = self.style(node);
        let ratio = if style.aspect_ratio_auto && ratio.is_some() {
            ratio
        } else {
            style.aspect_ratio.or(ratio)
        };
        Ok((width, height, ratio))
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
        let style = self.sized(node, (width, height), (0.0, 0.0))?;
        let around = if width.is_finite() { width } else { 0.0 };
        let edges = Edges::of(&style, around);
        let (natural_width, natural_height, ratio) = self.natural_along(node)?;
        // The size of what has none, as browsers have it.
        let (first_wide, first_high) = match self.vertical {
            true => (150.0, 300.0),
            false => (300.0, 150.0),
        };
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
                _ => first_wide,
            });
        let mut high = own_height
            .or(ratio.map(|ratio| wide / ratio))
            .or(natural_height)
            .unwrap_or(first_high);
        let limited = self.limit_width(&style, &edges, wide, around);
        if limited != wide {
            wide = limited;
            if let (None, Some(ratio)) = (own_height, ratio) {
                high = wide / ratio;
            }
        }
        let limited = self.limit_height(&style, &edges, (high, high), height);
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

    fn svg_book(&self, node: usize) -> svg::Book<'a> {
        svg::Book {
            files: self.book.files,
            images: self.book.images,
            fonts: self.book.fonts,
            text: self.text_kind(node),
        }
    }

    /// What is in an `img` or `svg`.
    fn picture(
        &mut self,
        node: usize,
        (width, height): (f64, f64),
        edges: &Edges,
    ) -> Result<Content, PaintError> {
        let place = Rect {
            x: edges.left(),
            y: edges.top(),
            width,
            height,
        };
        // As it is seen on the page.
        let area = match self.vertical {
            true => Rect {
                x: 0.0,
                y: 0.0,
                width: height,
                height: width,
            },
            false => place,
        };
        let mut pieces = Vec::new();
        if let Some((base, link)) = self.content_image(node) {
            let from = if base.is_empty() {
                self.book.path
            } else {
                &*base
            };
            let style = self.style(node);
            let fit = style.object_fit;
            let pos = style.object_position;
            match self.image_from(node, from, &link)? {
                Source::Pixels(image) => {
                    let rect = fitted(self.size(image), area, fit, pos);
                    let clip = (fit != ObjectFit::Fill).then_some(area);
                    pieces.push(Piece::Picture(Picture { image, rect, clip }));
                }
                Source::Svg(found) => {
                    let rect = fitted(svg::size_of(&found), area, fit, pos);
                    let size = (rect.width, rect.height);
                    let drawing = Svg::of_file(&found, &link, size, self.svg_book(node))?;
                    pieces.push(Piece::Svg(Rc::new(drawing), rect, area));
                }
            }
        } else if let Some(element) = self.document.element(node) {
            if element.name == "img" {
                let link = element.get("src").unwrap_or_default();
                let style = self.style(node);
                let fit = style.object_fit;
                let pos = style.object_position;
                match self.image(node, link)? {
                    Source::Pixels(image) => {
                        let rect = fitted(self.size(image), area, fit, pos);
                        let clip = (fit != ObjectFit::Fill).then_some(area);
                        pieces.push(Piece::Picture(Picture { image, rect, clip }));
                    }
                    Source::Svg(found) => {
                        let rect = fitted(svg::size_of(&found), area, fit, pos);
                        let size = (rect.width, rect.height);
                        let drawing = Svg::of_file(&found, link, size, self.svg_book(node))?;
                        pieces.push(Piece::Svg(Rc::new(drawing), rect, area));
                    }
                }
            } else if !self.is_only_images(node)? {
                let size = (area.width, area.height);
                let place = (self.document, node, self.book.path);
                let rules = (self.book.css, self.book.faces);
                let (style, book) = (self.style(node), self.svg_book(node));
                let drawing = Svg::of_page(place, size, &style, rules, book)?;
                pieces.push(Piece::Svg(Rc::new(drawing), area, area));
            } else {
                let align = element.get("preserveAspectRatio");
                let view = view_box(element.get("viewBox"));
                let map = Map::new(view, align, area);
                self.drawing(node, map, area, &mut pieces)?;
            }
        }
        if self.vertical {
            let style = Style {
                visibility: self.style(node).visibility,
                ..Style::default()
            };
            let image = Fragment {
                node: None,
                style: Rc::new(style),
                rect: area,
                look: Look::default(),
                pieces,
            };
            pieces = vec![Piece::Turned(place, image)];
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

/// A piece of a line, with the elements around it that have a look for all that is in them.
type Inside = (Vec<usize>, Piece);

/// One line of text and what it needs.
struct Row<'a> {
    container: usize,
    units: &'a [Unit],
    sizes: &'a [f64],
    levels: &'a [u8],
    splits: &'a [Split],
    /// Of the box, and what floats leave of that.
    width: f64,
    room: f64,
    indent: f64,
    /// Whether the paragraph's base direction is right-to-left.
    para_rtl: bool,
    /// Whether it is the end of a paragraph, which is not justified.
    last: bool,
    place: (f64, f64),
    /// How far the notes of the line before go down, and the margin after that, if that is known.
    before: Option<(f64, f64)>,
}

/// The space between the outside of a box and what is in it.
#[derive(Default)]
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

fn fitted((width, height): (f64, f64), area: Rect, fit: ObjectFit, pos: [Length; 2]) -> Rect {
    let (x, y) = (area.width / width, area.height / height);
    let times = match fit {
        ObjectFit::Fill => return area,
        ObjectFit::Contain => x.min(y),
        ObjectFit::Cover => x.max(y),
        ObjectFit::None => 1.0,
        ObjectFit::ScaleDown => x.min(y).min(1.0),
    };
    let (w, h) = (width * times, height * times);
    Rect {
        x: area.x + pos[0].of(area.width - w),
        y: area.y + pos[1].of(area.height - h),
        width: w,
        height: h,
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

/// `inside` is how wide its content is at least and at most, for one that is not an image. What has no size is
/// as if it was not there.
fn without_words(
    style: &Style,
    inside: Option<(f64, f64)>,
    around: (f64, Option<f64>),
    taken: (f64, f64),
) -> Rc<Style> {
    let mut style = style.clone();
    let edges = Edges::of(&style, around.0);
    let [top, right, bottom, left] = style
        .margin()
        .map(|one| one.map_or(0.0, |one| one.of(around.0)));
    let (wide, high) = match style.box_sizing {
        BoxSizing::Content => (0.0, 0.0),
        BoxSizing::Border => (edges.wide(), edges.high()),
    };
    let room = (around.0 - taken.0 - left - right - edges.wide()).max(0.0);
    for side in [&mut style.width, &mut style.min_width, &mut style.max_width] {
        let Some(length) = side.filter(|side| side.is_word()) else {
            continue;
        };
        let size = match (length.unit, inside) {
            (LengthUnit::Fill, _) => Some(room).filter(|room| room.is_finite()),
            (LengthUnit::Least, Some((least, _))) => Some(least),
            (LengthUnit::Most, Some((_, most))) => Some(most),
            (_, Some((least, most))) => Some(most.min(room.max(least))),
            (_, None) => None,
        };
        *side = size.map(|size| px(size + wide));
    }
    let room = around.1;
    let room = room.map(|room| (room - taken.1 - top - bottom - edges.high()).max(0.0));
    for side in [
        &mut style.height,
        &mut style.min_height,
        &mut style.max_height,
    ] {
        // Those from its content are only known after that.
        if side.is_some_and(|side| side.unit == LengthUnit::Fill) {
            *side = room.map(|size| px(size + high));
        }
    }
    Rc::new(style)
}

/// A size, or none for a part of something that has none.
fn resolve(size: Auto, whole: Option<f64>) -> Option<f64> {
    let size = size.filter(|size| !size.is_word())?;
    match whole {
        None if size.has_part() => None,
        _ => Some(size.of(whole.unwrap_or(0.0))),
    }
}

/// How far `position: relative` moves a box.
/// Horizontal span `(x_min, x_max)` of a float's `shape-outside` within `[y0, y1]`.
fn shape_span(shape: &BasicShape, rect: Rect, y0: f64, y1: f64) -> Option<(f64, f64)> {
    let min_dy = |cy: f64| {
        if cy < y0 {
            y0 - cy
        } else if cy > y1 {
            cy - y1
        } else {
            0.0
        }
    };
    let ref_len = ((rect.width * rect.width + rect.height * rect.height) / 2.0).sqrt();
    match shape {
        BasicShape::None | BasicShape::Path(..) => Some((rect.x, rect.x + rect.width)),
        BasicShape::Circle { radius, center } => {
            let cx = rect.x + center[0].of(rect.width);
            let cy = rect.y + center[1].of(rect.height);
            let sides = [
                cx - rect.x,
                rect.x + rect.width - cx,
                cy - rect.y,
                rect.y + rect.height - cy,
            ];
            let r = radius.of(&sides, ref_len);
            let dy = min_dy(cy);
            if dy >= r {
                return None;
            }
            let dx = (r * r - dy * dy).sqrt();
            Some((cx - dx, cx + dx))
        }
        BasicShape::Ellipse { radius, center } => {
            let cx = rect.x + center[0].of(rect.width);
            let cy = rect.y + center[1].of(rect.height);
            let rx = radius[0].of(&[cx - rect.x, rect.x + rect.width - cx], rect.width);
            let ry = radius[1].of(&[cy - rect.y, rect.y + rect.height - cy], rect.height);
            let dy = min_dy(cy);
            if ry <= 0.0 || dy >= ry {
                return None;
            }
            let dx = rx * (1.0 - (dy / ry).powi(2)).max(0.0).sqrt();
            Some((cx - dx, cx + dx))
        }
        BasicShape::Inset([t, r, b, l], _) => {
            let (top, bottom) = (
                rect.y + t.of(rect.height),
                rect.y + rect.height - b.of(rect.height),
            );
            if bottom <= y0 || top >= y1 {
                return None;
            }
            Some((
                rect.x + l.of(rect.width),
                rect.x + rect.width - r.of(rect.width),
            ))
        }
        BasicShape::Polygon(_, points) => {
            if points.len() < 3 {
                return None;
            }
            let pts: Vec<(f64, f64)> = points
                .iter()
                .map(|[px, py]| (rect.x + px.of(rect.width), rect.y + py.of(rect.height)))
                .collect();
            let mut ys = vec![y0, y1];
            for &(_, py) in &pts {
                if py > y0 && py < y1 {
                    ys.push(py);
                }
            }
            let (mut x_min, mut x_max) = (f64::INFINITY, f64::NEG_INFINITY);
            for y in ys {
                for i in 0..pts.len() {
                    let (x1, py1) = pts[i];
                    let (x2, py2) = pts[(i + 1) % pts.len()];
                    if (py1 <= y && py2 >= y) || (py2 <= y && py1 >= y) {
                        if (py2 - py1).abs() < 1e-9 {
                            x_min = x_min.min(x1.min(x2));
                            x_max = x_max.max(x1.max(x2));
                        } else {
                            let t = (y - py1) / (py2 - py1);
                            let ix = x1 + (x2 - x1) * t;
                            x_min = x_min.min(ix);
                            x_max = x_max.max(ix);
                        }
                    }
                }
            }
            (x_min <= x_max).then_some((x_min, x_max))
        }
    }
}

/// Returns the `hypher` language matching a BCP-47 tag, if enabled.
fn hyphenation_lang(language: &str) -> Option<hypher::Lang> {
    let bytes = language.trim().as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    hypher::Lang::from_iso([bytes[0].to_ascii_lowercase(), bytes[1].to_ascii_lowercase()])
}

/// Inserts soft hyphens into words without explicit ones for `hyphens: auto`.
fn insert_soft_hyphens(text: &str, lang: hypher::Lang) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if word.is_empty() {
            return;
        }
        // Explicit soft hyphens take priority over automatic ones for that word.
        if word.contains('\u{AD}') || word.chars().any(is_wide) {
            out.push_str(word);
        } else {
            let mut first = true;
            for part in hypher::hyphenate(word, lang) {
                if !first {
                    out.push('\u{AD}');
                }
                out.push_str(part);
                first = false;
            }
        }
        word.clear();
    };
    for ch in text.chars() {
        if ch.is_alphabetic() || ch == '\u{AD}' {
            word.push(ch);
        } else {
            flush(&mut word, &mut out);
            out.push(ch);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// Moves a non-block piece by `(dx, dy)`.
fn shift_piece(mut piece: Piece, dx: f64, dy: f64) -> Piece {
    let shift = |rect: Rect| Rect {
        x: rect.x + dx,
        y: rect.y + dy,
        ..rect
    };
    match &mut piece {
        Piece::Block(fragment) | Piece::Atom(fragment) => fragment.rect = shift(fragment.rect),
        Piece::Inline(_, rect, _, _)
        | Piece::Edge(_, rect, _)
        | Piece::Dot(_, _, rect)
        | Piece::Triangle(_, rect, _) => {
            *rect = shift(*rect);
        }
        Piece::Turned(rect, _) => *rect = shift(*rect),
        Piece::Svg(_, rect, clip) => (*rect, *clip) = (shift(*rect), shift(*clip)),
        Piece::Picture(picture) => {
            picture.rect = shift(picture.rect);
            picture.clip = picture.clip.map(shift);
        }
        Piece::Text(text) => {
            text.x += dx;
            text.baseline += dy;
            for (_, gx, gy) in &mut text.glyphs {
                *gx += dx;
                *gy += dy;
            }
            for word in &mut text.words {
                word.x += dx;
            }
        }
        Piece::Line(above, below, middle) => {
            *above += dy;
            *below += dy;
            *middle += dy;
        }
    }
    piece
}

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
        0x300..=0x36F
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06ED
            | 0x200C
            | 0x200D
            | 0x20D0..=0x20FF
            | 0x3099
            | 0x309A
            | 0xFE00..=0xFE0F
            | 0xE0100..=0xE01EF
    )
}

/// Fast pre-check for characters that may trigger UAX #9 right-to-left bidi levels.
fn is_maybe_rtl(letter: char) -> bool {
    matches!(
        u32::from(letter),
        0x0590..=0x08FF
            | 0x200F
            | 0x202A..=0x202E
            | 0x2066..=0x2069
            | 0xFB1D..=0xFDFF
            | 0xFE70..=0xFEFF
            | 0x10800..=0x10FFF
            | 0x1E800..=0x1EEFF
    )
}

/// Whether a character is as wide as it is high, and can be next to the end of a line.
fn is_wide(letter: char) -> bool {
    matches!(
        u32::from(letter),
        0x1100..=0x11FF | 0x2E80..=0x9FFF | 0xAC00..=0xD7AF | 0xF900..=0xFAFF | 0xFF01..=0xFF60 | 0x20000..=0x3FFFF
    )
}

fn is_wide_text(text: &str) -> bool {
    text.chars().next().is_some_and(is_wide)
}

/// Whether a character stands upright in vertical text.
fn is_upright(letter: char, how: TextOrientation) -> bool {
    match how {
        TextOrientation::Upright => true,
        TextOrientation::Sideways => false,
        TextOrientation::Mixed => {
            let found = CodePointMapData::<VerticalOrientation>::new().get(letter);
            found != VerticalOrientation::Rotated
        }
    }
}

/// A small kana as the large one that it comes from.
fn full_size(letter: char) -> char {
    let small = "ゕゖヵヶㇰㇱㇲㇳㇴㇵㇶㇷㇸㇹㇺㇻㇼㇽㇾㇿｧｨｩｪｫｬｭｮｯ";
    let large = "かけカケクシストヌハヒフヘホムラリルレロｱｲｳｴｵﾔﾕﾖﾂ";
    match letter {
        // The large one comes right after it.
        'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ' | 'ゎ' | 'ァ' | 'ィ'
        | 'ゥ' | 'ェ' | 'ォ' | 'ッ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ' => {
            char::from_u32(u32::from(letter) + 1).unwrap_or(letter)
        }
        _ => {
            let at = small.chars().position(|one| one == letter);
            at.and_then(|at| large.chars().nth(at)).unwrap_or(letter)
        }
    }
}

/// Whether a character has a mark next to it if its text has them.
fn is_marked(letter: char) -> bool {
    use GeneralCategory as Kind;
    let kind = CodePointMapData::<Kind>::new().get(letter);
    let is_mark = matches!(
        letter,
        '#' | '%' | '&' | '@' | '§' | '¶' | '٪' | '‰' | '＃' | '％' | '＆' | '＠'
    );
    is_mark
        || !matches!(
            kind,
            Kind::Control
                | Kind::Format
                | Kind::Unassigned
                | Kind::SpaceSeparator
                | Kind::LineSeparator
                | Kind::ParagraphSeparator
                | Kind::DashPunctuation
                | Kind::OpenPunctuation
                | Kind::ClosePunctuation
                | Kind::ConnectorPunctuation
                | Kind::OtherPunctuation
                | Kind::InitialPunctuation
                | Kind::FinalPunctuation
        )
}

/// Whether a line can end in a word that is wider than it.
fn breaks_words(style: &Style) -> bool {
    style.overflow_wrap != OverflowWrap::Normal || style.word_break == WordBreak::BreakWord
}

/// Every place in a text where a line can end, by its byte.
fn line_ends(text: &str, (word, line, is_japanese): (WordBreak, LineBreak, bool)) -> Vec<usize> {
    static JAPANESE: LanguageIdentifier = langid!("ja");
    let mut options = LineBreakOptions::default();
    // Some more places are allowed in Japanese and Chinese.
    options.content_locale = is_japanese.then_some(&JAPANESE);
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
const KANA: &str = "あいうえおかきくけこさしすせそたちつてとなにぬねのはひふへほまみむめもやゆよらりるれろわゐゑをん";
const IROHA: &str = "いろはにほへとちりぬるをわかよたれそつねならむうゐのおくやまけふこえてあさきゆめみしゑひもせす";
const DIGITS: &str = "〇一二三四五六七八九";

pub fn counted(number: i64, kind: ListStyle) -> String {
    // After the last one come two of them, as in `aa`.
    let letters = |all: &str| {
        let all: Vec<char> = all.chars().collect();
        let count = all.len() as i64;
        let mut rest = number;
        let mut out = Vec::new();
        while rest > 0 {
            out.push(all[((rest - 1) % count) as usize]);
            rest = (rest - 1) / count;
        }
        out.iter().rev().collect::<String>()
    };
    let katakana = |all: &str| {
        let all = all
            .chars()
            .filter_map(|one| char::from_u32(u32::from(one) + 0x60));
        letters(&all.collect::<String>())
    };
    let kanji = || {
        let digit = |digit: char| DIGITS.chars().nth(digit.to_digit(10)? as usize);
        number
            .to_string()
            .chars()
            .filter_map(digit)
            .collect::<String>()
    };
    let japanese = || {
        let digits: Vec<char> = DIGITS.chars().collect();
        let mut out = String::from(if number < 0 { "マイナス" } else { "" });
        for (value, name) in [(1000, "千"), (100, "百"), (10, "十"), (1, "")] {
            let digit = (number.abs() / value % 10) as usize;
            // One hundred is only `百`.
            if digit > 1 || digit == 1 && value == 1 {
                out.push(digits[digit]);
            }
            if digit > 0 {
                out.push_str(name);
            }
        }
        out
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
        ListStyle::LowerAlpha | ListStyle::LowerLatin if number > 0 => {
            letters("abcdefghijklmnopqrstuvwxyz")
        }
        ListStyle::UpperAlpha | ListStyle::UpperLatin if number > 0 => {
            letters("ABCDEFGHIJKLMNOPQRSTUVWXYZ")
        }
        ListStyle::LowerRoman if (1..4000).contains(&number) => roman(),
        ListStyle::UpperRoman if (1..4000).contains(&number) => roman().to_uppercase(),
        ListStyle::DecimalZero => format!("{number:02}"),
        ListStyle::LowerGreek if number > 0 => letters("αβγδεζηθικλμνξοπρστυφχψω"),
        ListStyle::Hiragana if number > 0 => letters(KANA),
        ListStyle::HiraganaIroha if number > 0 => letters(IROHA),
        ListStyle::Katakana if number > 0 => katakana(KANA),
        ListStyle::KatakanaIroha if number > 0 => katakana(IROHA),
        ListStyle::Branch if (1..=12).contains(&number) => letters("子丑寅卯辰巳午未申酉戌亥"),
        ListStyle::Stem if (1..=10).contains(&number) => letters("甲乙丙丁戊己庚辛壬癸"),
        ListStyle::Japanese | ListStyle::CjkIdeographic if number != 0 && number.abs() < 10_000 => {
            japanese()
        }
        ListStyle::CjkDecimal
        | ListStyle::Branch
        | ListStyle::Stem
        | ListStyle::Japanese
        | ListStyle::CjkIdeographic
            if number >= 0 =>
        {
            kanji()
        }
        ListStyle::ArabicIndic if number >= 0 => number
            .to_string()
            .chars()
            .map(|c| char::from_u32(0x0660 + c.to_digit(10).unwrap_or(0)).unwrap_or(c))
            .collect(),
        ListStyle::Persian if number >= 0 => number
            .to_string()
            .chars()
            .map(|c| char::from_u32(0x06F0 + c.to_digit(10).unwrap_or(0)).unwrap_or(c))
            .collect(),
        ListStyle::Hebrew if (1..=10_999).contains(&number) => hebrew_counter(number),
        ListStyle::Armenian if (1..=9_999).contains(&number) => additive_counter(
            number,
            &[
                (9000, 'Ք'),
                (8000, 'Փ'),
                (7000, 'Ւ'),
                (6000, 'Ց'),
                (5000, 'Ր'),
                (4000, 'Տ'),
                (3000, 'Վ'),
                (2000, 'Ս'),
                (1000, 'Ռ'),
                (900, 'Ջ'),
                (800, 'Պ'),
                (700, 'Չ'),
                (600, 'Ո'),
                (500, 'Շ'),
                (400, 'Ն'),
                (300, 'Յ'),
                (200, 'Մ'),
                (100, 'Ճ'),
                (90, 'Ղ'),
                (80, 'Ձ'),
                (70, 'Հ'),
                (60, 'Կ'),
                (50, 'Ծ'),
                (40, 'Խ'),
                (30, 'Լ'),
                (20, 'Ի'),
                (10, 'Ժ'),
                (9, 'Թ'),
                (8, 'Ը'),
                (7, 'Է'),
                (6, 'Զ'),
                (5, 'Ե'),
                (4, 'Դ'),
                (3, 'Գ'),
                (2, 'Բ'),
                (1, 'Ա'),
            ],
        ),
        ListStyle::Georgian if (1..=19_999).contains(&number) => additive_counter(
            number,
            &[
                (10000, 'ჵ'),
                (9000, 'ჰ'),
                (8000, 'ჯ'),
                (7000, 'ჴ'),
                (6000, 'ხ'),
                (5000, 'ჭ'),
                (4000, 'წ'),
                (3000, 'ძ'),
                (2000, 'ც'),
                (1000, 'ჩ'),
                (900, 'შ'),
                (800, 'ყ'),
                (700, 'ღ'),
                (600, 'ქ'),
                (500, 'ფ'),
                (400, 'ჳ'),
                (300, 'ტ'),
                (200, 'ს'),
                (100, 'რ'),
                (90, 'ჟ'),
                (80, 'პ'),
                (70, 'ო'),
                (60, 'ჲ'),
                (50, 'ნ'),
                (40, 'მ'),
                (30, 'ლ'),
                (20, 'კ'),
                (10, 'ი'),
                (9, 'თ'),
                (8, 'ჱ'),
                (7, 'ზ'),
                (6, 'ვ'),
                (5, 'ე'),
                (4, 'დ'),
                (3, 'გ'),
                (2, 'ბ'),
                (1, 'ა'),
            ],
        ),
        ListStyle::DisclosureClosed => "\u{25B8}".to_owned(),
        ListStyle::DisclosureOpen => "\u{25BE}".to_owned(),
        _ => number.to_string(),
    }
}

fn additive_counter(mut number: i64, table: &[(i64, char)]) -> String {
    let mut out = String::new();
    for &(value, ch) in table {
        while number >= value {
            out.push(ch);
            number -= value;
        }
    }
    out
}

fn hebrew_counter(mut number: i64) -> String {
    let mut out = String::new();
    const TABLE: &[(i64, &str)] = &[
        (400, "ת"),
        (300, "ש"),
        (200, "ר"),
        (100, "ק"),
        (90, "צ"),
        (80, "פ"),
        (70, "ע"),
        (60, "ס"),
        (50, "נ"),
        (40, "מ"),
        (30, "ל"),
        (20, "כ"),
        (16, "טז"),
        (15, "טו"),
        (10, "י"),
        (9, "ט"),
        (8, "ח"),
        (7, "ז"),
        (6, "ו"),
        (5, "ה"),
        (4, "ד"),
        (3, "ג"),
        (2, "ב"),
        (1, "א"),
    ];
    for &(value, s) in TABLE {
        while number >= value {
            out.push_str(s);
            number -= value;
        }
    }
    out
}

/// The character that is the same as another one, but as wide as Japanese ones.
// shortcut: not for the narrow letters of Korean, which nothing but old terminals has.
fn widened(letter: char) -> char {
    const KANA: &str = "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノ\
                        ハヒフヘホマミムメモヤユヨラリルレロワン\u{3099}\u{309a}";
    match letter {
        ' ' => '\u{3000}',
        '!'..='~' => char::from_u32(letter as u32 + 0xfee0).unwrap_or(letter),
        '｡'..='ﾟ' => {
            let at = letter as usize - '｡' as usize;
            KANA.chars().nth(at).unwrap_or(letter)
        }
        '¢' => '￠',
        '£' => '￡',
        '¬' => '￢',
        '¯' => '￣',
        '¦' => '￤',
        '¥' => '￥',
        '₩' => '￦',
        '⦅' => '｟',
        '⦆' => '｠',
        _ => letter,
    }
}

fn transformed(text: &str, how: Case) -> String {
    match how {
        Case::None => text.to_owned(),
        Case::Uppercase => text.to_uppercase(),
        Case::Lowercase => text.to_lowercase(),
        Case::Capitalize => {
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

#[cfg(test)]
mod counter_tests {
    use super::*;

    #[test]
    fn extra_list_counters_format() {
        assert_eq!(counted(1, ListStyle::ArabicIndic), "١");
        assert_eq!(counted(2, ListStyle::Persian), "۲");
        assert_eq!(counted(15, ListStyle::Hebrew), "טו");
        assert_eq!(counted(16, ListStyle::Hebrew), "טז");
        assert_eq!(counted(100, ListStyle::Armenian), "Ճ");
        assert_eq!(counted(1, ListStyle::Georgian), "ა");
        assert_eq!(counted(3, ListStyle::CjkIdeographic), "三");
    }
}

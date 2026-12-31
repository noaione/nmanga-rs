//! What each element looks like: all properties that are drawn, and which rules set them.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use icu_properties::CodePointMapData;
use icu_properties::props::GeneralCategory;
use icu_segmenter::GraphemeClusterSegmenter;

use taffy::{AlignContent, AlignItems, FlexDirection, FlexWrap, GridAutoFlow, GridPlacement};
use vello_cpu::kurbo::BezPath;

use crate::PaintError;
use crate::boxes::{Areas, Track, Tracks};
use crate::calc::Calc;
use crate::css::{Action, Declaration, Rule, Selector, SelectorCache, Wide};
use crate::doc::{Document, Element, Kind, Letter};
use crate::layout::counted;
use crate::vars::Variables;

/// The size of text that a document does not give.
pub const MEDIUM: f64 = 16.0;
const MONOSPACE: f64 = 13.0;
/// Font weight keywords that depend on the one around them.
pub const BOLDER: u16 = 0;
pub const LIGHTER: u16 = u16::MAX;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Unit {
    Px,
    Em,
    /// Of the root element.
    Rem,
    /// 1.0 is all of it.
    Percent,
    /// A hundredth of the width of the page.
    Vw,
    Vh,
    /// The same along a line of text, and across it.
    Vi,
    Vb,
    /// Of its shorter side, and of the longer one.
    Vmin,
    Vmax,
    /// Hundredths of the nearest query container's width, height, inline, block, min, or max size.
    Cqw,
    Cqh,
    Cqi,
    Cqb,
    Cqmin,
    Cqmax,
    /// From the font of the element, or of the root element.
    Font(FontUnit),
    RootFont(FontUnit),
    /// The words for a size, which have no number: `min-content`, `max-content`, `fit-content` and `stretch`.
    Least,
    Most,
    Fit,
    Fill,
    /// More than one of them, and not with a number.
    Calc(&'static Calc),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontUnit {
    /// How wide a `0` is.
    Zero,
    /// How wide a `水` is.
    Kanji,
    /// How high an `x` is.
    Small,
    /// How high a capital letter is.
    Capital,
    /// How high a line is.
    Line,
}

/// How long a unit is with the look of a node.
pub type Measure<'a> = dyn Fn(&Document, usize, FontUnit, &Style) -> f64 + 'a;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Length {
    pub value: f64,
    pub unit: Unit,
}

pub const fn px(value: f64) -> Length {
    Length {
        value,
        unit: Unit::Px,
    }
}

impl Length {
    /// In pixels, where `whole` is what a percentage is of.
    pub fn of(self, whole: f64) -> f64 {
        match self.unit {
            Unit::Percent => self.value * whole,
            Unit::Calc(calc) => calc.of(whole),
            _ => self.value,
        }
    }

    /// Whether it needs to know what it is a part of.
    pub fn has_part(self) -> bool {
        matches!(self.unit, Unit::Percent | Unit::Calc(_)) || self.is_word()
    }

    /// Whether what is in the box or around it decides.
    pub fn is_word(self) -> bool {
        matches!(self.unit, Unit::Least | Unit::Most | Unit::Fit | Unit::Fill)
    }

    /// Only a percentage is left after this.
    pub fn compute(self, units: &Units) -> Self {
        px(self.value
            * match self.unit {
                Unit::Px => 1.0,
                Unit::Percent | Unit::Least | Unit::Most | Unit::Fit | Unit::Fill => return self,
                Unit::Calc(calc) => return calc.compute(units).length(),
                Unit::Em => units.em,
                Unit::Rem => units.rem,
                Unit::Vw => units.view.0 / 100.0,
                Unit::Vh => units.view.1 / 100.0,
                Unit::Vi if units.vertical => units.view.1 / 100.0,
                Unit::Vi => units.view.0 / 100.0,
                Unit::Vb if units.vertical => units.view.0 / 100.0,
                Unit::Vb => units.view.1 / 100.0,
                Unit::Vmin => units.view.0.min(units.view.1) / 100.0,
                Unit::Vmax => units.view.0.max(units.view.1) / 100.0,
                Unit::Cqw => units.container.0 / 100.0,
                Unit::Cqh => units.container.1 / 100.0,
                Unit::Cqi if units.vertical => units.container.1 / 100.0,
                Unit::Cqi => units.container.0 / 100.0,
                Unit::Cqb if units.vertical => units.container.0 / 100.0,
                Unit::Cqb => units.container.1 / 100.0,
                Unit::Cqmin => units.container.0.min(units.container.1) / 100.0,
                Unit::Cqmax => units.container.0.max(units.container.1) / 100.0,
                Unit::Font(unit) => (units.font)(unit, false),
                Unit::RootFont(unit) => (units.font)(unit, true),
            })
    }
}

pub struct Units<'a> {
    em: f64,
    rem: f64,
    view: (f64, f64),
    container: (f64, f64),
    vertical: bool,
    /// How long one is that comes from the font, or from the one of the root element.
    font: &'a dyn Fn(FontUnit, bool) -> f64,
}

/// `None` is `auto`, or `none` for a largest size.
pub type Auto = Option<Length>;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LineHeight {
    Normal,
    /// Times the size of the text of each element that inherits it.
    Times(f64),
    Is(Length),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Color {
    /// The one of the text.
    Current,
    Rgba([u8; 4]),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum VerticalAlign {
    Baseline,
    Sub,
    Super,
    TextTop,
    TextBottom,
    Middle,
    Top,
    Bottom,
    /// Up from the baseline, and a percentage is one of the height of the line.
    By(Length),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Transform {
    Translate([Length; 3]),
    Matrix(Matrix),
}

/// The numbers of `matrix3d()`, one column after the other. What is seen of a page has no depth, so all of
/// them keep the last row at `0 0 0 1`: one with a `perspective` would not be affine.
pub type Matrix = [f64; 16];

/// `x`, `y` and `z` are where the three sides go.
pub const fn matrix(x: [f64; 3], y: [f64; 3], z: [f64; 3], by: [f64; 3]) -> Matrix {
    [
        x[0], x[1], x[2], 0.0, y[0], y[1], y[2], 0.0, z[0], z[1], z[2], 0.0, by[0], by[1], by[2],
        1.0,
    ]
}

fn times(a: &Matrix, b: &Matrix) -> Matrix {
    std::array::from_fn(|at| {
        let (column, row) = (at / 4, at % 4);
        (0..4)
            .map(|one| a[one * 4 + row] * b[column * 4 + one])
            .sum()
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextTransform {
    pub case: Case,
    /// Whether letters are as wide as Japanese ones.
    pub wide: bool,
    /// Whether small kana are as large as others, to read them in furigana.
    pub kana: bool,
}

impl Compute for TextTransform {}

/// Makes an enum of the words that a property can be.
macro_rules! words {
    ($($(#[$note:meta])* $name:ident { $($word:literal $variant:ident),+ $(,)? })+) => {$(
        $(#[$note])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub fn parse(word: &str) -> Option<Self> {
                match word {
                    $($word => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl Compute for $name {}
    )+};
}

/// What turns the units of a value into pixels.
pub trait Compute {
    fn compute(&mut self, _units: &Units) {}
}

words! {
    Display {
        "none" None,
        "block" Block,
        "flow-root" FlowRoot,
        "inline" Inline,
        "inline-block" InlineBlock,
        "list-item" ListItem,
        "ruby" Ruby,
        "ruby-text" RubyText,
        "table" Table,
        "inline-table" InlineTable,
        "contents" Contents,
        "flex" Flex,
        "inline-flex" InlineFlex,
        "grid" Grid,
        "inline-grid" InlineGrid,
        "table-row-group" Rows,
        "table-header-group" Header,
        "table-footer-group" Footer,
        "table-row" Row,
        "table-cell" Cell,
        "table-caption" Caption,
        "table-column" Column,
        "table-column-group" Columns,
    }
    Collapse { "separate" Separate, "collapse" Collapse }
    CaptionSide { "top" Top, "bottom" Bottom }
    TableLayout { "auto" Auto, "fixed" Fixed }
    Float { "none" None, "left" Left, "right" Right, "inline-start" InlineStart, "inline-end" InlineEnd }
    Clear { "none" None, "left" Left, "right" Right, "both" Both, "inline-start" InlineStart, "inline-end" InlineEnd }
    /// Lines from left to right below each other, or from top to bottom with the next one on the left or
    /// on the right. The last two are the first one, turned to the right or left.
    BlendMode {
        "normal" Normal,
        "multiply" Multiply,
        "screen" Screen,
        "overlay" Overlay,
        "darken" Darken,
        "lighten" Lighten,
        "color-dodge" ColorDodge,
        "color-burn" ColorBurn,
        "hard-light" HardLight,
        "soft-light" SoftLight,
        "difference" Difference,
        "exclusion" Exclusion,
        "hue" Hue,
        "saturation" Saturation,
        "color" Color,
        "luminosity" Luminosity,
    }
    WritingMode {
        "horizontal-tb" Horizontal,
        "vertical-rl" Vertical,
        "vertical-lr" VerticalLeft,
        "sideways-rl" Sideways,
        "sideways-lr" SidewaysLeft,
    }
    TextDirection {
        "ltr" Ltr,
        "rtl" Rtl,
    }
    UnicodeBidi {
        "normal" Normal,
        "embed" Embed,
        "isolate" Isolate,
        "bidi-override" BidiOverride,
        "isolate-override" IsolateOverride,
        "plaintext" Plaintext,
    }
    TextOrientation { "mixed" Mixed, "upright" Upright, "sideways" Sideways }
    /// `alternate` only does something for a second one.
    RubyPosition {
        "over" Over,
        "alternate" Alternate,
        "under" Under,
        "inter-character" InterCharacter,
    }
    RubyAlign {
        "space-around" SpaceAround,
        "space-between" SpaceBetween,
        "start" Start,
        "center" Center,
    }
    RubyMerge {
        "separate" Separate,
        "collapse" Collapse,
        "auto" Auto,
    }
    RubyOverhang {
        "auto" Auto,
        "none" None,
    }
    Position { "static" Static, "relative" Relative, "absolute" Absolute, "fixed" Fixed, "sticky" Sticky }
    BoxSizing { "content-box" Content, "border-box" Border }
    /// A page does not scroll, so everything that is not visible is only cut off.
    Overflow { "visible" Visible, "hidden" Hidden, "clip" Clip, "auto" Auto, "scroll" Scroll }
    Visibility { "visible" Visible, "hidden" Hidden, "collapse" Collapse }
    BorderStyle {
        "none" None,
        "hidden" Hidden,
        "solid" Solid,
        "double" Double,
        "dashed" Dashed,
        "dotted" Dotted,
        "inset" Inset,
        "outset" Outset,
        "groove" Groove,
        "ridge" Ridge,
    }
    FontStyle { "normal" Normal, "italic" Italic, "oblique" Oblique }
    FontKerning { "auto" Auto, "normal" Normal, "none" None }
    Caps {
        "normal" Normal,
        "small-caps" Small,
        "all-small-caps" AllSmall,
        "petite-caps" Petite,
        "all-petite-caps" AllPetite,
        "unicase" Unicase,
        "titling-caps" Titling,
    }
    TextAlign {
        "start" Start,
        "left" Left,
        "center" Center,
        "right" Right,
        "end" End,
        "justify" Justify,
    }
    Case {
        "none" None,
        "uppercase" Uppercase,
        "lowercase" Lowercase,
        "capitalize" Capitalize,
    }
    WhiteSpace {
        "normal" Normal,
        "nowrap" NoWrap,
        "pre" Pre,
        "pre-wrap" PreWrap,
        "pre-line" PreLine,
        "break-spaces" BreakSpaces,
    }
    TextWrapMode {
        "wrap" Wrap,
        "nowrap" NoWrap,
    }
    TextWrapStyle {
        "auto" Auto,
        "balance" Balance,
        "stable" Stable,
        "pretty" Pretty,
    }
    TextSpacingTrim {
        "normal" Normal,
        "space-all" SpaceAll,
        "space-first" SpaceFirst,
        "trim-start" TrimStart,
        "trim-both" TrimBoth,
        "trim-all" TrimAll,
    }
    TextAutospace {
        "no-autospace" NoAutospace,
        "normal" Normal,
        "ideograph-alpha" Alpha,
        "ideograph-numeric" Numeric,
        "both" Both,
    }
    OverflowWrap { "normal" Normal, "break-word" BreakWord, "anywhere" Anywhere }
    WordBreak { "normal" Normal, "break-all" BreakAll, "keep-all" KeepAll, "break-word" BreakWord }
    LineBreak {
        "auto" Auto,
        "loose" Loose,
        "normal" Normal,
        "strict" Strict,
        "anywhere" Anywhere,
    }
    Hyphens {
        "none" None,
        "manual" Manual,
        "auto" Auto,
    }
    ListStyle {
        "none" None,
        "disc" Disc,
        "circle" Circle,
        "square" Square,
        "decimal" Decimal,
        "decimal-leading-zero" DecimalZero,
        "lower-alpha" LowerAlpha,
        "lower-latin" LowerLatin,
        "upper-alpha" UpperAlpha,
        "upper-latin" UpperLatin,
        "lower-roman" LowerRoman,
        "upper-roman" UpperRoman,
        "lower-greek" LowerGreek,
        "hiragana" Hiragana,
        "hiragana-iroha" HiraganaIroha,
        "katakana" Katakana,
        "katakana-iroha" KatakanaIroha,
        "cjk-decimal" CjkDecimal,
        "cjk-earthly-branch" Branch,
        "cjk-heavenly-stem" Stem,
        "japanese-informal" Japanese,
        "cjk-ideographic" CjkIdeographic,
        "arabic-indic" ArabicIndic,
        "persian" Persian,
        "hebrew" Hebrew,
        "armenian" Armenian,
        "georgian" Georgian,
        "disclosure-closed" DisclosureClosed,
        "disclosure-open" DisclosureOpen,
    }
    ListPlace { "outside" Outside, "inside" Inside }
    ObjectFit {
        "fill" Fill,
        "contain" Contain,
        "cover" Cover,
        "none" None,
        "scale-down" ScaleDown,
    }
}

/// Flags for `hanging-punctuation`: `[first, last, force-end, allow-end]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HangingPunctuation {
    pub first: bool,
    pub last: bool,
    pub force_end: bool,
    pub allow_end: bool,
}

impl Compute for HangingPunctuation {}

/// Supported CSS `filter` functions (`blur`, `drop-shadow`, `opacity`).
#[derive(Debug, Clone, PartialEq)]
pub enum FilterOp {
    Blur(Length),
    DropShadow(Shadow),
    Opacity(f64),
}

impl Compute for FilterOp {
    fn compute(&mut self, units: &Units) {
        match self {
            Self::Blur(radius) => radius.compute(units),
            Self::DropShadow(shadow) => shadow.compute(units),
            Self::Opacity(_) => {}
        }
    }
}

impl Compute for Rc<[FilterOp]> {
    fn compute(&mut self, units: &Units) {
        if self.is_empty() {
            return;
        }
        let mut all = self.to_vec();
        for op in &mut all {
            op.compute(units);
        }
        *self = all.into();
    }
}

/// How far a circle or an ellipse goes from its middle.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Radius {
    /// To the closest side of the box.
    Near,
    /// To the one that is farthest away.
    Far,
    Length(Length),
}

impl Radius {
    /// `sides` are how far away those are that count, and `whole` is what it can be a part of.
    pub fn of(self, sides: &[f64], whole: f64) -> f64 {
        let sides = sides.iter().map(|side| side.abs());
        match self {
            Self::Near => sides.fold(f64::INFINITY, f64::min),
            Self::Far => sides.fold(0.0, f64::max),
            Self::Length(length) => length.of(whole).max(0.0),
        }
    }
}

impl Compute for Radius {
    fn compute(&mut self, units: &Units) {
        if let Self::Length(length) = self {
            length.compute(units);
        }
    }
}

/// The shapes of `shape-outside` and `clip-path`.
#[derive(Debug, Clone, PartialEq)]
pub enum BasicShape {
    None,
    Circle {
        radius: Radius,
        center: [Length; 2],
    },
    Ellipse {
        radius: [Radius; 2],
        center: [Length; 2],
    },
    /// How far its sides are in the box, and how round its corners are.
    Inset([Length; 4], Box<[[Length; 2]; 4]>),
    /// Whether what is in it twice is outside, and its corners.
    Polygon(bool, Vec<[Length; 2]>),
    /// The same for a path in pixels.
    Path(bool, BezPath),
}

impl Compute for BasicShape {
    fn compute(&mut self, units: &Units) {
        match self {
            Self::None | Self::Path(..) => {}
            Self::Circle { radius, center } => {
                radius.compute(units);
                center.compute(units);
            }
            Self::Ellipse { radius, center } => {
                radius.compute(units);
                center.compute(units);
            }
            Self::Inset(sides, corners) => {
                sides.compute(units);
                corners.compute(units);
            }
            Self::Polygon(_, points) => {
                for point in points {
                    point.compute(units);
                }
            }
        }
    }
}

/// What `clip-path` leaves of a box: a shape in one of its boxes, or all of that one.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipPath {
    pub shape: BasicShape,
    pub area: BgBox,
}

impl Compute for ClipPath {
    fn compute(&mut self, units: &Units) {
        self.shape.compute(units);
    }
}

/// Makes corners smaller until they fit next to each other.
pub fn fitting(all: [(f64, f64); 4], (width, height): (f64, f64)) -> [(f64, f64); 4] {
    let sides = [
        width / (all[0].0 + all[1].0),
        height / (all[1].1 + all[2].1),
        width / (all[2].0 + all[3].0),
        height / (all[3].1 + all[0].1),
    ];
    let times = sides.into_iter().fold(1.0, f64::min);
    all.map(|(x, y)| (x * times, y * times))
}

/// How far apart tab stops are along a line.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TabSize {
    Spaces(f64),
    Length(Length),
}

impl Compute for TabSize {
    fn compute(&mut self, units: &Units) {
        if let Self::Length(length) = self {
            length.compute(units);
        }
    }
}

/// Whether a page or a column ends at the edge of a box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Break {
    Auto,
    /// Of what the box is in: columns, or else pages.
    Always,
    Page,
    Column,
    Avoid,
    AvoidPage,
    AvoidColumn,
}

impl Break {
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "auto" | "region" | "avoid-region" => Some(Self::Auto),
            "always" => Some(Self::Always),
            // Which side of a spread it would be on is for books on paper.
            "all" | "page" | "left" | "right" | "recto" | "verso" => Some(Self::Page),
            "column" => Some(Self::Column),
            "avoid" => Some(Self::Avoid),
            "avoid-page" => Some(Self::AvoidPage),
            "avoid-column" => Some(Self::AvoidColumn),
            _ => None,
        }
    }

    /// What it is for a page, or for a column: only `Auto`, `Always`, or `Avoid`.
    pub fn of(self, is_column: bool) -> Self {
        match (self, is_column) {
            (Self::Page, false) | (Self::Column, true) => Self::Always,
            (Self::AvoidPage, false) | (Self::AvoidColumn, true) => Self::Avoid,
            (Self::Always | Self::Avoid, _) => self,
            _ => Self::Auto,
        }
    }
}

impl Compute for Break {}

/// The marks next to each character of a text.
#[derive(Debug, Clone, PartialEq)]
pub enum Emphasis {
    /// Without one it is a circle, and a sesame in vertical text.
    Shape {
        filled: bool,
        shape: Option<Shape>,
    },
    Text(Rc<str>),
}

words! {
    Shape {
        "dot" Dot,
        "circle" Circle,
        "double-circle" DoubleCircle,
        "triangle" Triangle,
        "sesame" Sesame,
    }
}

impl Emphasis {
    pub fn text(&self, vertical: bool) -> &str {
        let (filled, shape) = match self {
            Self::Text(text) => return text,
            Self::Shape { filled, shape } => (*filled, *shape),
        };
        let first = if vertical {
            Shape::Sesame
        } else {
            Shape::Circle
        };
        match (shape.unwrap_or(first), filled) {
            (Shape::Dot, true) => "\u{2022}",
            (Shape::Dot, false) => "\u{25E6}",
            (Shape::Circle, true) => "\u{25CF}",
            (Shape::Circle, false) => "\u{25CB}",
            (Shape::DoubleCircle, true) => "\u{25C9}",
            (Shape::DoubleCircle, false) => "\u{25CE}",
            (Shape::Triangle, true) => "\u{25B2}",
            (Shape::Triangle, false) => "\u{25B3}",
            (Shape::Sesame, true) => "\u{FE45}",
            (Shape::Sesame, false) => "\u{FE46}",
        }
    }
}

impl Compute for Emphasis {}

/// Which side of a text something is on, where `None` is up to the language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Place {
    pub under: bool,
    /// Of vertical text.
    pub right: Option<bool>,
}

impl Compute for Place {}

/// A part of the text of `::before` and `::after`.
#[derive(Debug, Clone, PartialEq)]
pub enum Say {
    Text(Rc<str>),
    /// Of the element that it is for.
    Attribute(Rc<str>),
    /// One that is not shown still counts for those in it.
    Quote {
        open: bool,
        shown: bool,
    },
    /// The number of a counter, or those of all with that name and a text between them.
    Counter(Rc<str>, Option<Rc<str>>, ListStyle),
    /// An image from `url(...)`.
    Image(BgImage),
}

impl Compute for Rc<[Say]> {}

/// The names of counters, each with a number.
pub type Counters = Rc<[(Rc<str>, i32)]>;

impl Compute for Counters {}

/// What is before and after a quote, one in that, and so on. The last ones are also for all further in.
pub type Quotes = Rc<[[Rc<str>; 2]]>;

impl Compute for Quotes {}

impl Display {
    /// Whether what is in it are boxes that `flex` or `grid` puts next to each other.
    pub fn has_boxes(self) -> bool {
        matches!(
            self,
            Self::Flex | Self::InlineFlex | Self::Grid | Self::InlineGrid
        )
    }
}

impl WhiteSpace {
    pub fn wraps(self) -> bool {
        !matches!(self, Self::NoWrap | Self::Pre)
    }

    pub fn keeps_spaces(self) -> bool {
        matches!(self, Self::Pre | Self::PreWrap | Self::BreakSpaces)
    }

    pub fn keeps_lines(self) -> bool {
        !matches!(self, Self::Normal | Self::NoWrap)
    }
}

pub type FontFeatures = Rc<[([u8; 4], u32)]>;
pub type FontVariations = Rc<[([u8; 4], f64)]>;

impl Compute for Rc<str> {}
impl Compute for FontFeatures {}
impl Compute for FontVariations {}
impl Compute for (f64, i32) {}

impl Compute for Length {
    fn compute(&mut self, units: &Units) {
        *self = Length::compute(*self, units);
    }
}

impl<T: Compute> Compute for Option<T> {
    fn compute(&mut self, units: &Units) {
        if let Some(value) = self {
            value.compute(units);
        }
    }
}

impl<T: Compute, const N: usize> Compute for [T; N] {
    fn compute(&mut self, units: &Units) {
        for value in self {
            value.compute(units);
        }
    }
}

impl Compute for LineHeight {
    fn compute(&mut self, units: &Units) {
        if let Self::Is(length) = self {
            let found = Length::compute(*length, units);
            *length = px(found.of(units.em));
        }
    }
}

impl Compute for VerticalAlign {
    fn compute(&mut self, units: &Units) {
        if let Self::By(length) = self {
            length.compute(units);
        }
    }
}

/// A `linear-gradient`, `radial-gradient`, or `conic-gradient` (optionally repeating).
#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    pub repeat: bool,
    pub stops: Vec<(Color, Auto)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GradientKind {
    Linear(Toward),
    Radial {
        circle: bool,
        size: RadialSize,
        at: [Length; 2],
        /// Explicit `<length>` (for circle) or `<length-percentage>{2}` (for ellipse).
        explicit: Option<[Length; 2]>,
    },
    Conic {
        /// Clockwise from top (12 o'clock), in radians.
        from: f64,
        at: [Length; 2],
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RadialSize {
    FarthestCorner,
    ClosestSide,
    FarthestSide,
    ClosestCorner,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Toward {
    /// Clockwise from the top.
    Angle(f64),
    /// A side or a corner, as -1, 0 or 1 to the right and to the bottom.
    Side(f64, f64),
}

/// Each color, and where it is from 0 to 1.
type Stops = Vec<(f64, Color)>;

fn resolve_stops(stops: &[(Color, Auto)], length: f64, repeat: bool) -> (f64, f64, Stops) {
    let mut places: Vec<_> = stops
        .iter()
        .map(|one| one.1.map(|at| at.of(length)))
        .collect();
    if let Some(first) = places.first_mut() {
        first.get_or_insert(0.0);
    }
    if let Some(last) = places.last_mut() {
        last.get_or_insert(length);
    }
    let mut most = f64::MIN;
    for place in places.iter_mut().flatten() {
        most = most.max(*place);
        *place = most;
    }
    let mut before = 0.0;
    let mut all = Vec::with_capacity(places.len());
    for (at, (place, (color, _))) in places.iter().zip(stops).enumerate() {
        let next = places[at..]
            .iter()
            .enumerate()
            .find_map(|(by, one)| Some((by, (*one)?)));
        let (by, next) = next.unwrap_or((0, before));
        before = place.unwrap_or(before + (next - before) / (by as f64 + 1.0));
        all.push((before, *color));
    }
    let (from, to) = if repeat {
        let f = all.first().map_or(0.0, |one| one.0);
        let t = before;
        (f, if (t - f).abs() < 1e-6 { f + 1.0 } else { t })
    } else {
        let f = all.first().map_or(0.0, |one| one.0.min(0.0));
        let t = before.max(length);
        (f, if (t - f).abs() < 1e-6 { f + 1.0 } else { t })
    };
    for (place, _) in &mut all {
        *place = (*place - from) / (to - from);
    }
    (from, to, all)
}

impl Gradient {
    /// Where a linear gradient starts and ends in a box of this size, and its normalized color stops.
    pub fn along(&self, (width, height): (f64, f64)) -> ([(f64, f64); 2], Stops) {
        let to = match self.kind {
            GradientKind::Linear(to) => to,
            _ => Toward::Side(0.0, 1.0),
        };
        let (x, y) = match to {
            Toward::Angle(angle) => (angle.sin(), -angle.cos()),
            // Its middle goes through the other two corners.
            Toward::Side(x, y) => {
                let (x, y) = (x * height, y * width);
                (x / x.hypot(y), y / x.hypot(y))
            }
        };
        let length = (width * x).abs() + (height * y).abs();
        let (from, to, all) = resolve_stops(&self.stops, length, self.repeat);
        let point = |at: f64| {
            let at = at - length / 2.0;
            (width / 2.0 + x * at, height / 2.0 + y * at)
        };
        ([point(from), point(to)], all)
    }

    /// Center, radius `(rx, ry)`, and `(start, end, stops)` for a radial gradient.
    pub fn radial(&self, (width, height): (f64, f64)) -> ((f64, f64), (f64, f64), f64, f64, Stops) {
        let GradientKind::Radial {
            circle,
            size,
            at,
            explicit,
        } = self.kind
        else {
            return ((0.0, 0.0), (1.0, 1.0), 0.0, 1.0, Vec::new());
        };
        let (cx, cy) = (at[0].of(width), at[1].of(height));
        let (rx, ry) = if let Some([rw, rh]) = explicit {
            let rx = rw.of(width).max(0.001);
            let ry = if circle { rx } else { rh.of(height).max(0.001) };
            (rx, ry)
        } else {
            let (dx0, dx1) = (cx.abs(), (width - cx).abs());
            let (dy0, dy1) = (cy.abs(), (height - cy).abs());
            let min_dx = dx0.min(dx1);
            let max_dx = dx0.max(dx1);
            let min_dy = dy0.min(dy1);
            let max_dy = dy0.max(dy1);
            let (rx, ry) = match (circle, size) {
                (true, RadialSize::ClosestSide) => {
                    let r = min_dx.min(min_dy);
                    (r, r)
                }
                (true, RadialSize::FarthestSide) => {
                    let r = max_dx.max(max_dy);
                    (r, r)
                }
                (true, RadialSize::ClosestCorner) => {
                    let r = min_dx.hypot(min_dy);
                    (r, r)
                }
                (true, RadialSize::FarthestCorner) => {
                    let r = max_dx.hypot(max_dy);
                    (r, r)
                }
                (false, RadialSize::ClosestSide) => (min_dx, min_dy),
                (false, RadialSize::FarthestSide) => (max_dx, max_dy),
                (false, RadialSize::ClosestCorner) => {
                    let s = std::f64::consts::SQRT_2;
                    (min_dx * s, min_dy * s)
                }
                (false, RadialSize::FarthestCorner) => {
                    let s = std::f64::consts::SQRT_2;
                    (max_dx * s, max_dy * s)
                }
            };
            (rx.max(0.001), ry.max(0.001))
        };
        let (from, to, all) = resolve_stops(&self.stops, rx, self.repeat);
        ((cx, cy), (rx, ry), from, to, all)
    }

    /// Center, `(start_rad, end_rad)`, and stops for a conic gradient.
    pub fn conic(&self, (width, height): (f64, f64)) -> ((f64, f64), (f64, f64), Stops) {
        let GradientKind::Conic { from, at } = self.kind else {
            return ((0.0, 0.0), (0.0, std::f64::consts::TAU), Vec::new());
        };
        let (cx, cy) = (at[0].of(width), at[1].of(height));
        let (s, e, all) = resolve_stops(&self.stops, 1.0, self.repeat);
        let tau = std::f64::consts::TAU;
        let start = from - std::f64::consts::FRAC_PI_2 + s * tau;
        let end = from - std::f64::consts::FRAC_PI_2 + e * tau;
        ((cx, cy), (start, end), all)
    }
}

impl Compute for Gradient {
    fn compute(&mut self, units: &Units) {
        for (_, place) in &mut self.stops {
            place.compute(units);
        }
        match &mut self.kind {
            GradientKind::Linear(_) => {}
            GradientKind::Radial { at, explicit, .. } => {
                at.compute(units);
                explicit.compute(units);
            }
            GradientKind::Conic { at, .. } => {
                at.compute(units);
            }
        }
    }
}

/// An image or gradient behind an element.
#[derive(Debug, Clone, PartialEq)]
pub enum BgImage {
    Gradient(Gradient),
    Url { link: Rc<str>, base: Rc<str> },
}

impl Compute for BgImage {
    fn compute(&mut self, units: &Units) {
        if let Self::Gradient(gradient) = self {
            gradient.compute(units);
        }
    }
}

/// How large a background image is scaled.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum BgSize {
    Contain,
    Cover,
    Lengths([Auto; 2]),
    #[default]
    Auto,
}

impl Compute for BgSize {
    fn compute(&mut self, units: &Units) {
        if let Self::Lengths(lengths) = self {
            lengths.compute(units);
        }
    }
}

words! {
    /// How box borders/padding behave across line or page breaks.
    BoxDecorationBreak {
        "slice" Slice,
        "clone" Clone,
    }
    /// Whether an element establishes a size query container for `@container`.
    ContainerType {
        "normal" Normal,
        "size" Size,
        "inline-size" InlineSize,
    }
    /// Which box a background is drawn inside of or placed against.
    BgBox {
        "border-box" Border,
        "padding-box" Padding,
        "content-box" Content,
        "text" Text,
    }
}

/// A `box-shadow` or `text-shadow` layer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shadow {
    pub x: Length,
    pub y: Length,
    pub blur: Length,
    pub spread: Length,
    pub color: Color,
    pub inset: bool,
}

impl Compute for Shadow {
    fn compute(&mut self, units: &Units) {
        self.x.compute(units);
        self.y.compute(units);
        self.blur.compute(units);
        self.spread.compute(units);
    }
}

words! {
    /// Whether an image behind an element is there again and again, as large as it is, or so that a whole
    /// number of them fits.
    Repeat {
        "repeat" Again,
        "no-repeat" Once,
        "round" Round,
        "space" Space,
    }
}

/// How wide a side of the image around a box is, or how far that goes out of the box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ImageSide {
    /// As wide as its part of the image.
    Auto,
    /// This many times as wide as the border.
    Times(f64),
    Length(Length),
}

impl Compute for ImageSide {
    fn compute(&mut self, units: &Units) {
        if let Self::Length(length) = self {
            length.compute(units);
        }
    }
}

/// Where the image around a box is cut, from each of its sides, and whether its middle is drawn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ImageSlice {
    pub sides: [Length; 4],
    pub fill: bool,
}

impl Compute for ImageSlice {}

impl Default for ImageSlice {
    fn default() -> Self {
        let all = Length {
            value: 1.0,
            unit: Unit::Percent,
        };
        Self {
            sides: [all; 4],
            fill: false,
        }
    }
}

/// What few elements have is not in each [`Style`], as those are copied for boxes in boxes in boxes.
impl<T: Compute> Compute for Box<T> {
    fn compute(&mut self, units: &Units) {
        (**self).compute(units);
    }
}

/// What each image behind an element has.
pub type Layers<T> = Rc<Vec<T>>;

impl<T: Compute + Clone> Compute for Layers<T> {
    fn compute(&mut self, units: &Units) {
        if !self.is_empty() {
            Rc::make_mut(self)
                .iter_mut()
                .for_each(|one| one.compute(units));
        }
    }
}

impl Compute for Rc<[Transform]> {
    fn compute(&mut self, units: &Units) {
        let all = self.iter().map(|&one| match one {
            Transform::Translate(by) => {
                Transform::Translate(by.map(|one| Length::compute(one, units)))
            }
            matrix @ Transform::Matrix(_) => matrix,
        });
        *self = all.collect();
    }
}

/// Which lines a text has: under it, over it and through it.
pub type Lines = [bool; 3];

words! {
    LineStyle {
        "solid" Solid,
        "double" Double,
        "dotted" Dotted,
        "dashed" Dashed,
        "wavy" Wavy,
    }
    SkipInk {
        "auto" Auto,
        "none" None,
        "all" All,
    }
}

/// How thick such a line is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Thickness {
    Auto,
    Font,
    Is(Length),
}

impl Compute for Thickness {
    fn compute(&mut self, units: &Units) {
        if let Self::Is(length) = self {
            *length = px(Length::compute(*length, units).of(units.em));
        }
    }
}

impl Compute for bool {}
impl Compute for f64 {}
impl Compute for u16 {}
impl Compute for i32 {}
impl Compute for Color {}
impl Compute for Rc<[String]> {}

/// The table of what is drawn. Each line has the name in CSS, the one here, the field with its type,
/// what it is without a rule, and whether elements get it from the one around them.
macro_rules! properties {
    ($($css:literal $name:ident $field:ident: $type:ty = $first:expr, $inherited:literal;)+) => {
        /// All properties of an element.
        #[derive(Debug, Clone, PartialEq)]
        pub struct Style { $(pub $field: $type),+ }

        impl Default for Style {
            fn default() -> Self {
                Self { $($field: $first),+ }
            }
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Property { $($name),+ }

        impl Property {
            pub fn name(self) -> &'static str {
                match self { $(Self::$name => $css),+ }
            }

            pub fn find(name: &str) -> Option<Self> {
                match name {
                    $($css => Some(Self::$name),)+
                    _ => None,
                }
            }

            fn is_inherited(self) -> bool {
                match self { $(Self::$name => $inherited),+ }
            }
        }

        /// A property and what it is.
        #[derive(Debug, Clone, PartialEq)]
        pub enum Set { $($name($type)),+ }

        impl Set {
            pub fn property(&self) -> Property {
                match self { $(Self::$name(_) => Property::$name),+ }
            }
        }

        impl Style {
            /// What an element has that no rule is for.
            pub fn inside(&self) -> Self {
                let first = Self::default();
                Self { $($field: if $inherited { self.$field.clone() } else { first.$field }),+ }
            }

            fn set(&mut self, set: &Set) {
                match set { $(Set::$name(value) => self.$field = value.clone()),+ }
            }

            fn copy(&mut self, property: Property, from: &Self) {
                match property { $(Property::$name => self.$field = from.$field.clone()),+ }
            }

            fn compute(&mut self, units: &Units) {
                $(Compute::compute(&mut self.$field, units);)+
            }
        }
    };
}

/// What of a vertical text is next to each other in the place of one letter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextCombine {
    None,
    All,
    /// Each number with at most so many digits.
    Digits(u8),
}

impl Compute for TextCombine {}

const ZERO: Length = px(0.0);
const BLACK: Color = Color::Rgba([0, 0, 0, 255]);

properties! {
    "display" Display display: Display = Display::Inline, false;
    "content" Content content: Option<Rc<[Say]>> = None, false;
    "quotes" Quotes quotes: Option<Quotes> = None, true;
    "counter-reset" CounterReset counter_reset: Counters = Rc::default(), false;
    "counter-increment" CounterIncrement counter_increment: Counters = Rc::default(), false;
    "counter-set" CounterTo counter_set: Counters = Rc::default(), false;
    "position" Position position: Position = Position::Static, false;
    "float" Float float: Float = Float::None, false;
    "shape-outside" ShapeOutside shape_outside: BasicShape = BasicShape::None, false;
    "clear" Clear clear: Clear = Clear::None, false;
    "top" Top top: Auto = None, false;
    "right" Right right: Auto = None, false;
    "bottom" Bottom bottom: Auto = None, false;
    "left" Left left: Auto = None, false;
    "z-index" ZIndex z_index: Option<i32> = None, false;
    "width" Width width: Auto = None, false;
    "height" Height height: Auto = None, false;
    "min-width" MinWidth min_width: Auto = None, false;
    "min-height" MinHeight min_height: Auto = None, false;
    "max-width" MaxWidth max_width: Auto = None, false;
    "max-height" MaxHeight max_height: Auto = None, false;
    "box-sizing" BoxSizing box_sizing: BoxSizing = BoxSizing::Content, false;
    "box-decoration-break" BoxDecorationBreak box_decoration_break: BoxDecorationBreak = BoxDecorationBreak::Slice, false;
    "container-type" ContainerType container_type: ContainerType = ContainerType::Normal, false;
    "container-name" ContainerName container_name: Option<Rc<str>> = None, false;
    "margin-top" MarginTop margin_top: Auto = Some(ZERO), false;
    "margin-right" MarginRight margin_right: Auto = Some(ZERO), false;
    "margin-bottom" MarginBottom margin_bottom: Auto = Some(ZERO), false;
    "margin-left" MarginLeft margin_left: Auto = Some(ZERO), false;
    "padding-top" PaddingTop padding_top: Length = ZERO, false;
    "padding-right" PaddingRight padding_right: Length = ZERO, false;
    "padding-bottom" PaddingBottom padding_bottom: Length = ZERO, false;
    "padding-left" PaddingLeft padding_left: Length = ZERO, false;
    "border-top-width" BorderTopWidth border_top_width: Length = px(3.0), false;
    "border-right-width" BorderRightWidth border_right_width: Length = px(3.0), false;
    "border-bottom-width" BorderBottomWidth border_bottom_width: Length = px(3.0), false;
    "border-left-width" BorderLeftWidth border_left_width: Length = px(3.0), false;
    "border-top-style" BorderTopStyle border_top_style: BorderStyle = BorderStyle::None, false;
    "border-right-style" BorderRightStyle border_right_style: BorderStyle = BorderStyle::None, false;
    "border-bottom-style" BorderBottomStyle border_bottom_style: BorderStyle = BorderStyle::None, false;
    "border-left-style" BorderLeftStyle border_left_style: BorderStyle = BorderStyle::None, false;
    "border-top-color" BorderTopColor border_top_color: Color = Color::Current, false;
    "border-right-color" BorderRightColor border_right_color: Color = Color::Current, false;
    "border-bottom-color" BorderBottomColor border_bottom_color: Color = Color::Current, false;
    "border-left-color" BorderLeftColor border_left_color: Color = Color::Current, false;
    "border-image-source" BorderImageSource border_image: Option<Box<BgImage>> = None, false;
    "border-image-slice" BorderImageSlice border_image_slice: Option<Box<ImageSlice>> = None, false;
    "border-image-width" BorderImageWidth border_image_width: Option<Box<[ImageSide; 4]>> = None, false;
    "border-image-outset" BorderImageOutset border_image_outset: Option<Box<[ImageSide; 4]>> = None, false;
    "border-image-repeat" BorderImageRepeat border_image_repeat: [Repeat; 2] = [Repeat::Once; 2], false;
    "border-top-left-radius" TopLeft top_left: [Length; 2] = [ZERO; 2], false;
    "border-top-right-radius" TopRight top_right: [Length; 2] = [ZERO; 2], false;
    "border-bottom-right-radius" BottomRight bottom_right: [Length; 2] = [ZERO; 2], false;
    "border-bottom-left-radius" BottomLeft bottom_left: [Length; 2] = [ZERO; 2], false;
    "background-color" BackgroundColor background_color: Color = Color::Rgba([0; 4]), false;
    "background-image" BackgroundImage background_image: Layers<BgImage> = Rc::default(), false;
    "background-size" BackgroundSize background_size: Layers<BgSize> = Rc::default(), false;
    "background-position" BackgroundPosition background_position: Layers<[Length; 2]> = Rc::default(), false;
    "background-repeat" BackgroundRepeat background_repeat: Layers<[Repeat; 2]> = Rc::default(), false;
    "background-clip" BackgroundClip background_clip: BgBox = BgBox::Border, false;
    "background-origin" BackgroundOrigin background_origin: BgBox = BgBox::Padding, false;
    "box-shadow" BoxShadow box_shadow: Layers<Shadow> = Rc::default(), false;
    "text-shadow" TextShadow text_shadow: Layers<Shadow> = Rc::default(), true;
    "text-stroke-width" TextStrokeWidth text_stroke_width: Length = ZERO, true;
    "text-stroke-color" TextStrokeColor text_stroke_color: Color = Color::Current, true;
    "text-fill-color" TextFillColor text_fill_color: Option<Color> = None, true;
    "paint-order" PaintOrder paint_order_stroke: bool = false, true;
    "background-attachment" BackgroundAttachment background_fixed: bool = false, false;
    "overflow" Overflow overflow: Overflow = Overflow::Visible, false;
    "text-overflow" TextOverflow text_ellipsis: bool = false, false;
    "opacity" Opacity opacity: f64 = 1.0, false;
    "clip-path" ClipPath clip_path: Option<ClipPath> = None, false;
    "isolation" Isolation isolated: bool = false, false;
    "mix-blend-mode" MixBlendMode mix_blend_mode: BlendMode = BlendMode::Normal, false;
    "filter" Filter filter: Rc<[FilterOp]> = Rc::new([]), false;
    "visibility" Visibility visibility: Visibility = Visibility::Visible, true;
    "transform" Transform transform: Rc<[Transform]> = Rc::new([]), false;
    "translate" Translate translate: Option<[Length; 3]> = None, false;
    "rotate" Rotate rotate: Option<Matrix> = None, false;
    "scale" Scale scale: Option<[f64; 3]> = None, false;
    "transform-origin" TransformOrigin transform_origin: [Length; 2] =
        [Length { value: 0.5, unit: Unit::Percent }; 2], false;
    "aspect-ratio" AspectRatio aspect_ratio: Option<f64> = None, false;
    "aspect-ratio-auto" AspectRatioAuto aspect_ratio_auto: bool = false, false;
    "outline-width" OutlineWidth outline_width: Length = px(3.0), false;
    "outline-style" OutlineStyle outline_style: BorderStyle = BorderStyle::None, false;
    "outline-auto" OutlineAuto outline_auto: bool = false, false;
    "outline-color" OutlineColor outline_color: Color = Color::Current, false;
    "outline-offset" OutlineOffset outline_offset: Length = ZERO, false;
    "object-fit" ObjectFit object_fit: ObjectFit = ObjectFit::Fill, false;
    "object-position" ObjectPosition object_position: [Length; 2] =
        [Length { value: 0.5, unit: Unit::Percent }; 2], false;
    "color" Color color: Color = BLACK, true;
    "font-family" FontFamily font_family: Rc<[String]> = Rc::new([]), true;
    "font-size" FontSize font_size: Length = px(MEDIUM), true;
    "font-weight" FontWeight font_weight: u16 = 400, true;
    "font-style" FontStyle font_style: FontStyle = FontStyle::Normal, true;
    "font-variant-caps" Caps caps: Caps = Caps::Normal, true;
    "font-variant-ligatures" FontVariantLigatures font_variant_ligatures: FontFeatures = Rc::new([]), true;
    "font-variant-numeric" FontVariantNumeric font_variant_numeric: FontFeatures = Rc::new([]), true;
    "font-variant-east-asian" FontVariantEastAsian font_variant_east_asian: FontFeatures = Rc::new([]), true;
    "font-variant-position" FontVariantPosition font_variant_position: FontFeatures = Rc::new([]), true;
    "font-feature-settings" FontFeatureSettings font_feature_settings: FontFeatures = Rc::new([]), true;
    "font-variation-settings" FontVariationSettings font_variation_settings: FontVariations = Rc::new([]), true;
    "font-kerning" FontKerning font_kerning: FontKerning = FontKerning::Auto, true;
    "font-stretch" FontStretch font_stretch: f64 = 100.0, true;
    "font-size-adjust" FontSizeAdjust font_size_adjust: Option<f64> = None, true;
    "line-height" LineHeight line_height: LineHeight = LineHeight::Normal, true;
    "letter-spacing" LetterSpacing letter_spacing: Length = ZERO, true;
    "word-spacing" WordSpacing word_spacing: Length = ZERO, true;
    "white-space" WhiteSpace white_space: WhiteSpace = WhiteSpace::Normal, true;
    "text-wrap-mode" TextWrapMode text_wrap_mode: TextWrapMode = TextWrapMode::Wrap, true;
    "text-wrap-style" TextWrapStyle text_wrap_style: TextWrapStyle = TextWrapStyle::Auto, true;
    "text-spacing-trim" TextSpacingTrim text_spacing_trim: TextSpacingTrim = TextSpacingTrim::Normal, true;
    "text-autospace" TextAutospace text_autospace: TextAutospace = TextAutospace::NoAutospace, true;
    "hanging-punctuation" HangingPunctuation hanging_punctuation: HangingPunctuation = HangingPunctuation::default(), true;
    "overflow-wrap" OverflowWrap overflow_wrap: OverflowWrap = OverflowWrap::Normal, true;
    "text-align" TextAlign text_align: TextAlign = TextAlign::Start, true;
    "text-align-last" TextAlignLast text_align_last: Option<TextAlign> = None, true;
    "text-indent" TextIndent text_indent: Length = ZERO, true;
    "text-transform" TextTransform text_transform: TextTransform =
        TextTransform { case: Case::None, wide: false, kana: false }, true;
    "text-decoration-line" TextDecoration text_decoration: Lines = [false; 3], false;
    "text-decoration-style" DecorationStyle decoration_style: LineStyle = LineStyle::Solid, false;
    "text-decoration-color" DecorationColor decoration_color: Color = Color::Current, false;
    "text-decoration-thickness" DecorationThickness decoration_thickness: Thickness = Thickness::Auto, false;
    "text-decoration-skip-ink" SkipInk skip_ink: SkipInk = SkipInk::Auto, true;
    "text-underline-offset" UnderlineOffset underline_offset: Auto = None, true;
    "vertical-align" VerticalAlign vertical_align: VerticalAlign = VerticalAlign::Baseline, false;
    "word-break" WordBreak word_break: WordBreak = WordBreak::Normal, true;
    "line-break" LineBreak line_break: LineBreak = LineBreak::Auto, true;
    "tab-size" TabSize tab_size: TabSize = TabSize::Spaces(8.0), true;
    "hyphens" Hyphens hyphens: Hyphens = Hyphens::Manual, true;
    "list-style-type" ListStyle list_style: ListStyle = ListStyle::Disc, true;
    "list-style-text" ListStyleText list_style_text: Option<Rc<str>> = None, true;
    "list-style-position" ListPlace list_place: ListPlace = ListPlace::Outside, true;
    "list-style-image" ListStyleImage list_style_image: Option<BgImage> = None, true;
    "border-collapse" BorderCollapse border_collapse: Collapse = Collapse::Separate, true;
    "border-spacing" BorderSpacing border_spacing: [Length; 2] = [ZERO; 2], true;
    "caption-side" CaptionSide caption_side: CaptionSide = CaptionSide::Top, true;
    "flex-direction" FlexDirection flex_direction: FlexDirection = FlexDirection::Row, false;
    "flex-wrap" FlexWrap flex_wrap: FlexWrap = FlexWrap::NoWrap, false;
    "flex-grow" FlexGrow flex_grow: f64 = 0.0, false;
    "flex-shrink" FlexShrink flex_shrink: f64 = 1.0, false;
    "flex-basis" FlexBasis flex_basis: Auto = None, false;
    "order" Order order: i32 = 0, false;
    "align-content" AlignContent align_content: AlignContent = AlignContent::NORMAL, false;
    "justify-content" JustifyContent justify_content: AlignContent = AlignContent::NORMAL, false;
    "align-items" AlignItems align_items: AlignItems = AlignItems::NORMAL, false;
    "justify-items" JustifyItems justify_items: AlignItems = AlignItems::NORMAL, false;
    "align-self" AlignSelf align_self: Option<AlignItems> = None, false;
    "justify-self" JustifySelf justify_self: Option<AlignItems> = None, false;
    "row-gap" RowGap row_gap: Length = ZERO, false;
    "column-gap" ColumnGap column_gap: Auto = None, false;
    "column-count" ColumnCount column_count: Option<i32> = None, false;
    "column-width" ColumnWidth column_width: Auto = None, false;
    "column-fill" ColumnFill column_fills: bool = false, false;
    "column-span" ColumnSpan column_span: bool = false, false;
    "column-rule-width" ColumnRuleWidth column_rule_width: Length = px(3.0), false;
    "column-rule-style" ColumnRuleStyle column_rule_style: BorderStyle = BorderStyle::None, false;
    "column-rule-color" ColumnRuleColor column_rule_color: Color = Color::Current, false;
    "grid-template-rows" GridRows grid_rows: Rc<Tracks> = Rc::default(), false;
    "grid-template-columns" GridColumns grid_columns: Rc<Tracks> = Rc::default(), false;
    "grid-template-areas" GridAreas grid_areas: Option<Rc<Areas>> = None, false;
    "grid-auto-rows" GridAutoRows grid_auto_rows: Rc<[Track]> = Rc::default(), false;
    "grid-auto-columns" GridAutoColumns grid_auto_columns: Rc<[Track]> = Rc::default(), false;
    "grid-auto-flow" GridAutoFlow grid_auto_flow: GridAutoFlow = GridAutoFlow::Row, false;
    "grid-row-start" GridRowStart grid_row_start: GridPlacement<String> = GridPlacement::Auto, false;
    "grid-row-end" GridRowEnd grid_row_end: GridPlacement<String> = GridPlacement::Auto, false;
    "grid-column-start" GridColumnStart grid_column_start: GridPlacement<String> = GridPlacement::Auto, false;
    "grid-column-end" GridColumnEnd grid_column_end: GridPlacement<String> = GridPlacement::Auto, false;
    "table-layout" TableLayout table_layout: TableLayout = TableLayout::Auto, false;
    "break-before" BreakBefore break_before: Break = Break::Auto, false;
    "break-after" BreakAfter break_after: Break = Break::Auto, false;
    "break-inside" BreakInside break_inside: Break = Break::Auto, false;
    "orphans" Orphans orphans: i32 = 2, true;
    "widows" Widows widows: i32 = 2, true;
    "writing-mode" WritingMode writing_mode: WritingMode = WritingMode::Horizontal, true;
    "direction" TextDirection direction: TextDirection = TextDirection::Ltr, true;
    "unicode-bidi" UnicodeBidi unicode_bidi: UnicodeBidi = UnicodeBidi::Normal, false;
    "text-orientation" TextOrientation text_orientation: TextOrientation = TextOrientation::Mixed, true;
    "text-combine-upright" TextCombine text_combine: TextCombine = TextCombine::None, true;
    "text-emphasis-style" EmphasisStyle emphasis: Option<Emphasis> = None, true;
    "text-emphasis-color" EmphasisColor emphasis_color: Color = Color::Current, true;
    "text-emphasis-position" EmphasisPlace emphasis_place: Place = Place { under: false, right: None }, true;
    "text-underline-position" UnderlinePlace underline_place: Place = Place { under: false, right: None }, true;
    "ruby-position" RubyPosition ruby_position: RubyPosition = RubyPosition::Alternate, true;
    "ruby-align" RubyAlign ruby_align: RubyAlign = RubyAlign::SpaceAround, true;
    "ruby-merge" RubyMerge ruby_merge: RubyMerge = RubyMerge::Separate, true;
    "ruby-overhang" RubyOverhang ruby_overhang: RubyOverhang = RubyOverhang::Auto, true;
    "initial-letter" InitialLetter initial_letter: Option<(f64, i32)> = None, false;
}

impl Style {
    /// OpenType feature overrides in CSS precedence order.
    pub fn font_features(&self) -> Vec<([u8; 4], u32)> {
        let mut out = Vec::new();
        match self.font_kerning {
            FontKerning::Auto => {}
            FontKerning::Normal => out.push((*b"kern", 1)),
            FontKerning::None => out.push((*b"kern", 0)),
        }
        out.extend_from_slice(&self.font_variant_ligatures);
        out.extend_from_slice(&self.font_variant_numeric);
        out.extend_from_slice(&self.font_variant_east_asian);
        out.extend_from_slice(&self.font_variant_position);
        out.extend_from_slice(&self.font_feature_settings);
        out
    }

    /// The size of the text in pixels.
    /// Whether what is in the box goes into columns, if it is not a table, `flex` or `grid`.
    pub fn has_columns(&self) -> bool {
        self.column_count.is_some() || self.column_width.is_some()
    }

    pub fn em(&self) -> f64 {
        self.font_size.value
    }

    pub fn is_vertical(&self) -> bool {
        self.writing_mode != WritingMode::Horizontal
    }

    /// Whether the letters of vertical text are those of horizontal text.
    pub fn is_sideways(&self) -> bool {
        matches!(
            self.writing_mode,
            WritingMode::Sideways | WritingMode::SidewaysLeft
        )
    }

    /// Whether vertical text goes from the bottom to the top.
    pub fn goes_up(&self) -> bool {
        self.writing_mode == WritingMode::SidewaysLeft
    }

    /// Whether the next line of vertical text is on the right.
    pub fn is_mirrored(&self) -> bool {
        self.writing_mode == WritingMode::VerticalLeft
    }

    /// Whether any transform property (`translate`, `rotate`, `scale`, or `transform`) is set.
    pub fn has_transform(&self) -> bool {
        self.translate.is_some()
            || self.rotate.is_some()
            || self.scale.is_some()
            || !self.transform.is_empty()
    }

    /// Whether it is drawn as one before it gets a look that is for all of it.
    pub fn has_effects(&self) -> bool {
        self.opacity < 1.0
            || self.clip_path.is_some()
            || self.mix_blend_mode != BlendMode::Normal
            || !self.filter.is_empty()
    }

    /// The six numbers of an affine matrix for a box of this size, from all that moves or turns it.
    pub fn transformed(&self, (width, height): (f64, f64)) -> [f64; 6] {
        const NOWHERE: [f64; 3] = [0.0; 3];
        const SAME: Matrix = matrix([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], NOWHERE);
        let moved = |[x, y, z]: [Length; 3]| {
            let mut all = SAME;
            (all[12], all[13], all[14]) = (x.of(width), y.of(height), z.of(0.0));
            all
        };
        // They come in this order, whatever the order in the book is.
        let own = [
            self.translate.map(moved),
            self.rotate,
            self.scale
                .map(|[x, y, z]| matrix([x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, z], NOWHERE)),
        ];
        let listed = self.transform.iter().map(|one| match one {
            Transform::Translate(by) => moved(*by),
            Transform::Matrix(all) => *all,
        });
        let all = own.into_iter().flatten().chain(listed);
        let [a, b, _, _, c, d, _, _, _, _, _, _, x, y, ..] =
            all.fold(SAME, |before, one| times(&before, &one));
        [a, b, c, d, x, y]
    }

    /// Whether the inline direction is right-to-left.
    pub fn is_rtl(&self) -> bool {
        self.direction == TextDirection::Rtl
    }

    /// Does what a rule says, unless it is not supported.
    /// Applies one that can be for the side that a line starts on, and not for the left one.
    fn with(mut self, action: &Action, flows: bool, around: &Self, first: &Self) -> Self {
        if !flows || (!self.is_vertical() && !self.is_rtl()) {
            self.apply(action, around, first);
            return self;
        }
        let around = Self {
            writing_mode: self.writing_mode,
            direction: self.direction,
            ..around.clone()
        };
        if !self.is_vertical() {
            let mut style = self.flipped_x();
            style.apply(action, &around.flipped_x(), first);
            return style.flipped_x();
        }
        let mut style = self.flowing();
        let mut around_f = around.flowing();
        if self.is_rtl() {
            style = style.flipped_x();
            around_f = around_f.flipped_x();
        }
        style.apply(action, &around_f, first);
        if self.is_rtl() {
            style = style.flipped_x();
        }
        style.seen()
    }

    fn apply(&mut self, action: &Action, around: &Self, first: &Self) {
        match action {
            Action::Set(Set::FontWeight(weight)) => {
                self.font_weight = resolve_weight(*weight, around.font_weight);
            }
            Action::Set(set) => self.set(set),
            Action::Wide(property, wide) => {
                let inherit = match wide {
                    Wide::Inherit => true,
                    Wide::Initial => false,
                    Wide::Unset | Wide::Revert => property.is_inherited(),
                };
                self.copy(*property, if inherit { around } else { first });
            }
            Action::Nothing | Action::Unsupported(_) | Action::Named(_) | Action::Later(_) => {}
        }
    }

    /// How a box of vertical text looks if its lines went from left to right, so that only the drawing
    /// has to know better. The right side of the page is the top then, and the top is on the left.
    ///
    /// Four times is the same as not at all.
    fn turned(&self) -> Self {
        let one = self.clone();
        Self {
            top: one.right,
            right: one.bottom,
            bottom: one.left,
            left: one.top,
            width: one.height,
            height: one.width,
            min_width: one.min_height,
            min_height: one.min_width,
            max_width: one.max_height,
            max_height: one.max_width,
            margin_top: one.margin_right,
            margin_right: one.margin_bottom,
            margin_bottom: one.margin_left,
            margin_left: one.margin_top,
            padding_top: one.padding_right,
            padding_right: one.padding_bottom,
            padding_bottom: one.padding_left,
            padding_left: one.padding_top,
            border_top_width: one.border_right_width,
            border_right_width: one.border_bottom_width,
            border_bottom_width: one.border_left_width,
            border_left_width: one.border_top_width,
            border_top_style: one.border_right_style,
            border_right_style: one.border_bottom_style,
            border_bottom_style: one.border_left_style,
            border_left_style: one.border_top_style,
            border_top_color: one.border_right_color,
            border_right_color: one.border_bottom_color,
            border_bottom_color: one.border_left_color,
            border_left_color: one.border_top_color,
            top_left: swapped(one.top_right),
            top_right: swapped(one.bottom_right),
            bottom_right: swapped(one.bottom_left),
            bottom_left: swapped(one.top_left),
            aspect_ratio: one.aspect_ratio.map(|ratio| 1.0 / ratio),
            ..one
        }
    }

    /// The same with the next line above the last one. Twice is the same as not at all.
    pub fn mirrored(&self) -> Self {
        let one = self.clone();
        Self {
            top: one.bottom,
            bottom: one.top,
            margin_top: one.margin_bottom,
            margin_bottom: one.margin_top,
            padding_top: one.padding_bottom,
            padding_bottom: one.padding_top,
            border_top_width: one.border_bottom_width,
            border_bottom_width: one.border_top_width,
            border_top_style: one.border_bottom_style,
            border_bottom_style: one.border_top_style,
            border_top_color: one.border_bottom_color,
            border_bottom_color: one.border_top_color,
            top_left: one.bottom_left,
            top_right: one.bottom_right,
            bottom_right: one.top_right,
            bottom_left: one.top_left,
            ..one
        }
    }

    /// Swaps left and right sides for horizontal RTL logical property mapping. Twice is a no-op.
    pub fn flipped_x(&self) -> Self {
        let one = self.clone();
        Self {
            left: one.right,
            right: one.left,
            margin_left: one.margin_right,
            margin_right: one.margin_left,
            padding_left: one.padding_right,
            padding_right: one.padding_left,
            border_left_width: one.border_right_width,
            border_right_width: one.border_left_width,
            border_left_style: one.border_right_style,
            border_right_style: one.border_left_style,
            border_left_color: one.border_right_color,
            border_right_color: one.border_left_color,
            top_left: one.top_right,
            top_right: one.top_left,
            bottom_left: one.bottom_right,
            bottom_right: one.bottom_left,
            ..one
        }
    }

    /// Of vertical text, with its first line at the top.
    fn flowing(&self) -> Self {
        match self.writing_mode {
            WritingMode::VerticalLeft => self.turned().mirrored(),
            WritingMode::SidewaysLeft => self.turned().turned().turned(),
            _ => self.turned(),
        }
    }

    /// Undoes [`Self::flowing`].
    fn seen(&self) -> Self {
        let turned = match self.writing_mode {
            WritingMode::VerticalLeft => self.mirrored(),
            WritingMode::SidewaysLeft => return self.turned(),
            _ => self.clone(),
        };
        turned.turned().turned().turned()
    }

    /// Top, right, bottom and left.
    pub fn margin(&self) -> [Auto; 4] {
        [
            self.margin_top,
            self.margin_right,
            self.margin_bottom,
            self.margin_left,
        ]
    }

    /// Of a box in one that is `width` wide, which is also what the top and bottom are a part of.
    pub fn padding(&self, width: f64) -> [f64; 4] {
        [
            self.padding_top,
            self.padding_right,
            self.padding_bottom,
            self.padding_left,
        ]
        .map(|side| side.of(width).max(0.0))
    }

    pub fn border(&self) -> [f64; 4] {
        let side = |width: Length, style| match style {
            // Chromium makes a border a number of whole pixels, but at least one.
            BorderStyle::None | BorderStyle::Hidden => 0.0,
            _ if width.value > 0.0 => width.value.floor().max(1.0),
            _ => 0.0,
        };
        [
            side(self.border_top_width, self.border_top_style),
            side(self.border_right_width, self.border_right_style),
            side(self.border_bottom_width, self.border_bottom_style),
            side(self.border_left_width, self.border_left_style),
        ]
    }

    pub fn border_styles(&self) -> [BorderStyle; 4] {
        [
            self.border_top_style,
            self.border_right_style,
            self.border_bottom_style,
            self.border_left_style,
        ]
    }

    /// How round the corners of a box of this size are, along both of its sides. From the top left.
    pub fn corners(&self, (width, height): (f64, f64)) -> [(f64, f64); 4] {
        let all = [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ];
        let all = all.map(|[x, y]| (x.of(width), y.of(height)));
        fitting(all, (width, height))
    }

    pub fn is_round(&self) -> bool {
        self.corners((1.0, 1.0))
            .iter()
            .any(|&(x, y)| x > 0.0 && y > 0.0)
    }

    pub fn border_colors(&self) -> [[u8; 4]; 4] {
        let colors = [
            self.border_top_color,
            self.border_right_color,
            self.border_bottom_color,
            self.border_left_color,
        ];
        let styles = self.border_styles();
        std::array::from_fn(|side| match (colors[side], styles[side]) {
            // As browsers, where these do not have the color of the text.
            (
                Color::Current,
                BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Groove | BorderStyle::Ridge,
            ) => [238, 238, 238, 255],
            (color, _) => self.rgba(color),
        })
    }

    pub fn rgba(&self, color: Color) -> [u8; 4] {
        match (color, self.color) {
            (Color::Rgba(color), _) | (Color::Current, Color::Rgba(color)) => color,
            (Color::Current, Color::Current) => [0, 0, 0, 255],
        }
    }

    /// Makes the black of a press black, wherever it is a color.
    fn fix_black(&mut self) {
        for color in [
            &mut self.color,
            &mut self.background_color,
            &mut self.border_top_color,
            &mut self.border_right_color,
            &mut self.border_bottom_color,
            &mut self.border_left_color,
            &mut self.emphasis_color,
            &mut self.decoration_color,
            &mut self.text_stroke_color,
        ] {
            if let Color::Rgba([r, g, b, _]) = color
                && is_press_black([*r, *g, *b])
            {
                [*r, *g, *b] = [0; 3];
            }
        }
        if let Some(Color::Rgba([r, g, b, _])) = &mut self.text_fill_color
            && is_press_black([*r, *g, *b])
        {
            [*r, *g, *b] = [0; 3];
        }
    }

    /// Whether there is something behind what is in it.
    pub fn has_background(&self) -> bool {
        self.rgba(self.background_color)[3] > 0 || !self.background_image.is_empty()
    }

    pub fn clips(&self) -> bool {
        self.overflow != Overflow::Visible
    }

    /// Whether it has no place between the others.
    pub fn is_out(&self) -> bool {
        matches!(self.position, Position::Absolute | Position::Fixed)
    }

    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }
}

fn swapped<T>([one, other]: [T; 2]) -> [T; 2] {
    [other, one]
}

/// Turns the styles of vertical text, and says whether that is all of the page.
pub fn turn(document: &Document, all: &mut Styles) -> Result<bool, PaintError> {
    let name = |at: usize| document.element(at).map_or("", |one| &one.name);
    // The one of `body` is also for the page around it.
    let body = (0..all.len()).find(|&at| name(at) == "body");
    let page = body.and_then(|at| all[at].as_deref()).or(all[0].as_deref());
    let mode = page.map_or(WritingMode::Horizontal, |page| page.writing_mode);
    for at in 0..all.len() {
        let parent = document.nodes[at].parent;
        // A text has the look of its element, unless it is hidden on its own.
        if let Some(parent) = parent
            && document.element(at).is_none()
            && all[at].is_some()
        {
            all[at] = all[parent].clone();
            continue;
        }
        let around = parent.and_then(|parent| all[parent].as_ref());
        let around = around.map_or(mode, |around| around.writing_mode);
        let Some(style) = &mut all[at] else {
            continue;
        };
        let is_image = matches!(name(at), "img" | "svg") || inside_svg(document, at);
        if body.is_some_and(|body| at < body) || is_image {
            Rc::make_mut(style).writing_mode = around;
        } else if style.writing_mode != around {
            let style = Rc::make_mut(style);
            if style.display == Display::Inline {
                style.display = Display::InlineBlock;
            }
            let allowed = matches!(
                style.display,
                Display::InlineBlock
                    | Display::Block
                    | Display::FlowRoot
                    | Display::ListItem
                    | Display::Table
                    | Display::Flex
                    | Display::Grid
            );
            if !allowed {
                return Err(PaintError::Unsupported {
                    what: "text that goes another way and is not in a line".into(),
                    element: document.tag(at),
                });
            }
        }
        if style.is_vertical() {
            // A line is always from its right to its left, so what is only a part of one is too.
            let is_box = !matches!(
                style.display,
                Display::Inline | Display::Ruby | Display::RubyText
            );
            *style = Rc::new(match is_box || is_image || style.goes_up() {
                true => style.flowing(),
                false => style.turned(),
            });
        }
    }
    Ok(mode != WritingMode::Horizontal)
}

/// How heavy text is from `bolder` or `lighter`, with the weight around it.
fn resolve_weight(weight: u16, around: u16) -> u16 {
    match weight {
        BOLDER => match around {
            0..350 => 400,
            350..550 => 700,
            550..=900 => 900,
            _ => around,
        },
        LIGHTER => match around {
            0..=100 => around,
            101..550 => 100,
            550..750 => 400,
            _ => 700,
        },
        weight => weight,
    }
}

/// Whether a color is what black ink is on paper, as a book has it that was exported for a press:
/// (35, 31, 32) from InDesign, (35, 24, 21) in Japan, (29, 29, 27) in Europe. Lighter ones, such as the
/// `#333` of many pages, are meant to be gray.
fn is_press_black(color: [u8; 3]) -> bool {
    let most = color.into_iter().max().unwrap_or_default();
    let least = color.into_iter().min().unwrap_or_default();
    (1..=40).contains(&most) && most - least <= 16
}

/// Undoes that for all of a page.
pub fn fix_black(all: &mut Styles) {
    // A text shares the one of its element, which would be lost for one after the other.
    let mut last: Option<(Rc<Style>, Rc<Style>)> = None;
    for style in all.iter_mut().flatten() {
        let new = match &last {
            Some((old, new)) if Rc::ptr_eq(old, style) => Rc::clone(new),
            _ => {
                let mut new = Style::clone(style);
                new.fix_black();
                Rc::new(new)
            }
        };
        last = Some((std::mem::replace(style, Rc::clone(&new)), new));
    }
}

/// The look of each node, and none for one that is not there, such as with `display: none`. A text
/// has the one of its element.
pub type Styles = Vec<Option<Rc<Style>>>;

/// Finds out what `rules` do to each element. They are in the order of the document.
pub fn styles(
    document: &Document,
    rules: &[Rule],
    view: (f64, f64),
    containers: &HashMap<usize, (f64, f64)>,
    measure: &Measure,
) -> Result<Styles, PaintError> {
    let mut all: Styles = Vec::with_capacity(document.nodes.len());
    let first = Style::default();
    let mut rem = MEDIUM;
    // Whether the size of the text comes from a rule that says how many pixels it is.
    let mut fixed: Vec<bool> = Vec::with_capacity(document.nodes.len());
    let mut variables: Vec<Variables> = Vec::with_capacity(document.nodes.len());
    let mut cache = SelectorCache::default();
    for (at, node) in document.nodes.iter().enumerate() {
        let around = node.parent.map(|parent| all[parent].clone());
        fixed.push(node.parent.is_some_and(|parent| fixed[parent]));
        variables.push(match node.parent {
            Some(parent) => Rc::clone(&variables[parent]),
            None => Variables::default(),
        });
        let around = match &around {
            // What is in something that is not there is not there either.
            Some(None) => {
                all.push(None);
                continue;
            }
            Some(Some(around)) => Rc::clone(around),
            None => Rc::new(first.clone()),
        };
        if let Some(parent) = node.parent
            && let Some(holder) = document.element(parent)
            && holder.name == "details"
            && holder.get("open").is_none()
        {
            let first = document.nodes[parent]
                .children
                .iter()
                .copied()
                .find(|&child| {
                    document
                        .element(child)
                        .is_some_and(|one| one.name == "summary")
                });
            if first != Some(at) {
                all.push(None);
                continue;
            }
        }
        let Kind::Element(element) = &node.kind else {
            all.push(Some(around));
            continue;
        };

        let own = element.get("style").map(crate::css::declarations);
        let own = own.unwrap_or_default();
        let sizes = sizes(document, at, element);
        let mut found: Vec<(_, &Declaration)> = Vec::new();
        // Any rule of the book is stronger.
        found.extend(
            sizes
                .iter()
                .map(|one| ((false, 1, 0_u32, (0, 0, 0), 0), one)),
        );
        for (order, rule) in rules.iter().enumerate() {
            if !rule.containers.is_empty()
                && !containers_match(document, at, &all, containers, &rule.containers)
            {
                continue;
            }
            let matching = rule
                .selectors
                .iter()
                .filter(|one| one.matches_cached(document, at, &mut cache));
            let Some(best) = matching.max_by_key(|one| one.weight) else {
                continue;
            };
            if let Some(part) = &best.unsupported {
                return Err(PaintError::Unsupported {
                    what: format!("the selector `{part}`"),
                    element: document.tag(at),
                });
            }
            let all = rule.declarations.iter();
            found.extend(all.map(|one| {
                // Important declarations reverse layer order per CSS Cascade Layers.
                let layer = if one.important {
                    u32::MAX - rule.layer
                } else {
                    rule.layer
                };
                ((one.important, rule.origin, layer, best.weight, order), one)
            }));
        }
        let all_own = own.iter();
        found.extend(all_own.map(|one| ((one.important, 2, u32::MAX, (0, 0, 0), usize::MAX), one)));
        found.sort_by_key(|(order, _)| *order);
        let named = found.iter().filter_map(|(_, one)| match &one.action {
            Action::Named(value) => Some((one.name.as_str(), value.as_str())),
            _ => None,
        });
        variables[at] = crate::vars::variables(&variables[at], named);
        let filled = filled(&found, &variables[at]);
        let found = filled
            .iter()
            .flat_map(|(order, all)| all.iter().map(|one| (*order, one)));
        let found: Vec<(_, &Declaration)> = found.collect();

        let mut style = around.inside();
        // It is only in the middle if nothing around it says where text is.
        if element.name == "th" && style.text_align == TextAlign::Start {
            style.text_align = TextAlign::Center;
        }
        // What goes with the direction of the text needs to know that first.
        let mode = |one: &&&Declaration| match &one.action {
            Action::Set(set) => {
                matches!(
                    set.property(),
                    Property::WritingMode | Property::TextDirection
                )
            }
            Action::Wide(property, _) => {
                matches!(*property, Property::WritingMode | Property::TextDirection)
            }
            _ => false,
        };
        for (_, decl) in found.iter().filter(|(_, one)| mode(&one)) {
            style.apply(&decl.action, &around, &first);
        }
        let is_back = |one: &Declaration| matches!(one.action, Action::Wide(_, Wide::Revert));
        // What it is with only our own rules.
        let plain = found.iter().any(|(_, one)| is_back(one)).then(|| {
            let ours = found.iter().filter(|((_, origin, ..), _)| *origin == 0);
            ours.fold(style.clone(), |style, (_, one)| {
                style.with(&one.action, one.flows, &around, &first)
            })
        });
        let mut unsupported = BTreeMap::new();
        for (_, declaration) in found {
            let name = declaration.name.as_str();
            unsupported.remove(name);
            if let Action::Set(Set::FontSize(size)) = &declaration.action {
                fixed[at] |= !matches!(size.unit, Unit::Em | Unit::Percent | Unit::Calc(_));
            }
            if let Action::Unsupported(value) = &declaration.action {
                unsupported.insert(name, value.as_str());
            } else if let (Action::Wide(property, Wide::Revert), Some(plain)) =
                (&declaration.action, &plain)
            {
                let action = Action::Wide(*property, Wide::Inherit);
                style = style.with(&action, declaration.flows, plain, &first);
            } else {
                style = style.with(&declaration.action, declaration.flows, &around, &first);
            }
        }
        let is_letter = element.name == "::first-letter";
        let is_marker = element.name == "::marker";
        if is_letter {
            // Only `float` makes it more than a part of its line.
            style.display = Display::Inline;
            style.position = Position::Static;
            // Inherited `text-indent` must not indent the glyph inside its own `::first-letter` box.
            style.text_indent = px(0.0);
            (style.width, style.min_width, style.max_width) = (None, None, None);
            (style.height, style.min_height, style.max_height) = (None, None, None);
            if let Some((size, _sink)) = style.initial_letter {
                let line_h = measure(document, at, FontUnit::Line, &around).max(1.0);
                // Match Chrome's initial-letter sizing: use actual font line-height (not hardcoded
                // 1.2em) and CJK em height ratio for vertical text.
                let cap_ratio = if around.is_vertical() { 0.85 } else { 0.7 };
                let cap_h = (size - 1.0) * line_h + around.em() * cap_ratio;
                style.font_size = px((cap_h / cap_ratio).max(1.0));
                style.line_height = LineHeight::Times(0.9);
                if style.float == Float::None {
                    style.float = Float::InlineStart;
                }
            }
        }
        style.float = match style.float {
            Float::InlineStart => {
                if style.is_rtl() {
                    Float::Right
                } else {
                    Float::Left
                }
            }
            Float::InlineEnd => {
                if style.is_rtl() {
                    Float::Left
                } else {
                    Float::Right
                }
            }
            other => other,
        };
        style.clear = match style.clear {
            Clear::InlineStart => {
                if style.is_rtl() {
                    Clear::Right
                } else {
                    Clear::Left
                }
            }
            Clear::InlineEnd => {
                if style.is_rtl() {
                    Clear::Left
                } else {
                    Clear::Right
                }
            }
            other => other,
        };
        let is_empty = element.is_generated()
            && !is_letter
            && !is_marker
            && style.content.is_none()
            && !unsupported.contains_key("content");
        // Such an element has nothing in it that could be there without it.
        let is_whole = matches!(element.name.as_str(), "img" | "svg" | "br" | "hr" | "wbr");
        let is_gone = style.display == Display::Contents && is_whole;
        if style.display == Display::None || is_empty || is_gone {
            all.push(None);
            continue;
        }
        // `usvg` draws what is in an `svg`, and knows properties that nothing else here does.
        let in_svg = element.name == "svg" || inside_svg(document, at);
        if let Some((name, value)) = unsupported.first_key_value().filter(|_| !in_svg) {
            return Err(PaintError::Unsupported {
                what: format!("`{name}: {value}`"),
                element: document.tag(at),
            });
        }

        let vertical = style.is_vertical();
        let container_size = {
            let (mut w, mut h) = (None, None);
            let mut cur = node.parent;
            while let Some(id) = cur {
                if let Some(cs) = all.get(id).and_then(Option::as_deref)
                    && cs.container_type != ContainerType::Normal
                    && let Some(&sz) = containers.get(&id)
                {
                    if w.is_none() {
                        w = Some(sz.0);
                    }
                    if h.is_none() && cs.container_type == ContainerType::Size {
                        h = Some(sz.1);
                    }
                    if w.is_some() && h.is_some() {
                        break;
                    }
                }
                cur = document.nodes[id].parent;
            }
            (w.unwrap_or(view.0), h.unwrap_or(view.1))
        };
        let root = all
            .first()
            .cloned()
            .flatten()
            .unwrap_or_else(|| Rc::clone(&around));
        // The size of the text and the height of a line are from those around them.
        let font = |unit, is_root| match is_root {
            true => measure(document, 0, unit, &root),
            false => measure(document, node.parent.unwrap_or(0), unit, &around),
        };
        let units = |em| Units {
            em,
            rem,
            view,
            container: container_size,
            vertical,
            font: &font,
        };
        let size = Length::compute(style.font_size, &units(around.em()));
        // Browsers make text that is `monospace` and nothing else smaller if no rule says its size.
        let times = match (is_monospace(&around), is_monospace(&style)) {
            _ if fixed[at] => 1.0,
            (false, true) => MONOSPACE / MEDIUM,
            (true, false) => MEDIUM / MONOSPACE,
            _ => 1.0,
        };
        let size = size.of(around.em()) * times;
        style.font_size = px(size.clamp(0.0, 10_000.0));
        if node.parent.is_none() {
            rem = style.em();
        }
        let own = style.clone();
        let units = |font| Units {
            em: own.em(),
            rem,
            view,
            container: container_size,
            vertical,
            font,
        };
        let line = |unit, is_root| match (unit, is_root) {
            (FontUnit::Line, _) | (_, true) => font(unit, is_root),
            _ => measure(document, at, unit, &own),
        };
        style.line_height.compute(&units(&line));
        let own = style.clone();
        let line = |unit, is_root| match is_root && node.parent.is_some() {
            true => font(unit, true),
            false => measure(document, at, unit, &own),
        };
        let units = units(&line);
        style.compute(&units);
        // What is out of the flow is a block, and so is the root.
        let has_box = style.display != Display::Contents || node.parent.is_none();
        let is_free = style.is_out() || node.parent.is_none();
        // What is in a box with `flex` or `grid` is a block too, and has its place from that box.
        let around = std::iter::successors(node.parent, |&at| document.nodes[at].parent)
            .filter_map(|at| all[at].as_deref())
            .find(|around| around.display != Display::Contents);
        let is_item = has_box
            && !is_free
            && element.name != "br"
            && around.is_some_and(|around: &Style| around.display.has_boxes());
        if is_item {
            style.clear = Clear::None;
            if style.position == Position::Static && style.z_index.is_some() {
                // shortcut: `z-index` is for these without a position too, but what is `absolute` in one
                // has its place around it then. Give it a mark of its own if a book has that.
                style.position = Position::Relative;
                (style.top, style.right, style.bottom, style.left) = (None, None, None, None);
            }
        }
        let is_free = is_free || is_item;
        if is_free {
            style.float = Float::None;
        }
        let is_free = is_free || style.float != Float::None;
        let is_image = matches!(element.name.as_str(), "img" | "svg");
        style.display = match style.display {
            other if !has_box => other,
            Display::Table | Display::InlineTable if is_free && !is_image => Display::Table,
            Display::ListItem if is_free => Display::ListItem,
            Display::Ruby | Display::RubyText if is_free => style.display,
            // An image has no boxes in it.
            Display::Flex | Display::Grid if is_image => Display::Block,
            Display::InlineFlex | Display::InlineGrid if is_image && !is_free => Display::Inline,
            Display::Flex | Display::InlineFlex if is_free && !is_image => Display::Flex,
            Display::Grid | Display::InlineGrid if is_free && !is_image => Display::Grid,
            _ if is_free => Display::Block,
            // An image is not a part of a table.
            Display::Table if is_image => Display::Block,
            other if is_image && is_of_table(other) => Display::Inline,
            other => other,
        };
        all.push(Some(Rc::new(style)));
    }
    Ok(all)
}

/// The declarations with the values that this element has for the names in them.
fn filled<'a, T: Copy>(
    found: &[(T, &'a Declaration)],
    variables: &Variables,
) -> Vec<(T, Cow<'a, [Declaration]>)> {
    let one = |one: &'a Declaration| {
        let Action::Later(text) = &one.action else {
            return Cow::Borrowed(std::slice::from_ref(one));
        };
        let read = |value: &str| crate::css::declarations(&format!("{}: {value}", one.name));
        let value = crate::vars::filled(text, variables);
        let mut all = value.map(|value| read(&value)).unwrap_or_default();
        if all.is_empty() {
            // The ones before it are gone too, as nobody could know that it is not valid.
            all = read("unset");
        }
        Cow::Owned(all)
    };
    found
        .iter()
        .map(|&(order, all)| (order, one(all)))
        .collect()
}

/// Takes the elements with `display: contents` out of a document, with what is in them in their place.
pub fn lift(document: &mut Document, styles: &mut Styles) {
    let is_gone: Vec<bool> = (0..styles.len())
        .map(|at| {
            let style = styles[at].as_ref();
            document.element(at).is_some()
                && style.is_some_and(|style| style.display == Display::Contents)
        })
        .collect();
    if !is_gone.contains(&true) {
        return;
    }
    // Their own look only goes on to what is in them.
    for at in 0..styles.len() {
        let parent = document.nodes[at].parent.filter(|&parent| is_gone[parent]);
        if is_gone[at] {
            styles[at] = styles[at].as_ref().map(|style| Rc::new(style.inside()));
        } else if let Some(parent) = parent.filter(|_| document.element(at).is_none()) {
            styles[at] = styles[parent].clone();
        }
    }
    document.lift(|at| is_gone[at]);
}

/// Adds what only `rules` have to a document, with no text yet.
pub fn generate(document: Document, rules: &[Rule]) -> Document {
    document.generate(|document, at, name| {
        let is_drawing =
            matches!(document.element(at), Some(one) if matches!(&*one.name, "img" | "svg" | "br"));
        let mut all = rules.iter().flat_map(|rule| &rule.selectors);
        !is_drawing && all.any(|one| one.generates(document, at, name)) && !inside_svg(document, at)
    })
}

fn containers_match(
    document: &Document,
    at: usize,
    all: &Styles,
    sizes: &HashMap<usize, (f64, f64)>,
    containers: &[(Option<String>, String)],
) -> bool {
    containers.iter().all(|(name, query)| {
        let mut cur = document.nodes[at].parent;
        while let Some(id) = cur {
            if let Some(style) = all.get(id).and_then(Option::as_deref)
                && style.container_type != ContainerType::Normal
                && name.as_deref().is_none_or(|wanted| {
                    style
                        .container_name
                        .as_deref()
                        .is_some_and(|have| have.split_whitespace().any(|one| one == wanted))
                })
            {
                let Some(&size) = sizes.get(&id) else {
                    return false;
                };
                return crate::css::matches_container(
                    query,
                    size,
                    style.is_vertical(),
                    style.container_type == ContainerType::Size,
                );
            }
            cur = document.nodes[id].parent;
        }
        false
    })
}

/// The `::first-line` style of each block element that has a matching rule.
pub fn first_lines(
    document: &Document,
    rules: &[Rule],
    styles: &Styles,
    view: (f64, f64),
    containers: &HashMap<usize, (f64, f64)>,
    measure: &Measure,
) -> HashMap<usize, Rc<Style>> {
    let mut out = HashMap::new();
    let fl_rules: Vec<_> = rules
        .iter()
        .enumerate()
        .filter(|(_, rule)| rule.selectors.iter().any(|one| one.is_for("::first-line")))
        .collect();
    if fl_rules.is_empty() {
        return out;
    }
    let first = Style::default();
    let root = styles[0].as_deref().unwrap_or(&first);
    let rem = root.em();
    for (owner, base) in styles.iter().enumerate().take(document.nodes.len()) {
        let (Some(base), Some(element)) = (base, document.element(owner)) else {
            continue;
        };
        if element.is_generated() {
            continue;
        }
        let mut found: Vec<(_, &Declaration)> = Vec::new();
        for &(order, rule) in &fl_rules {
            if !rule.containers.is_empty()
                && !containers_match(document, owner, styles, containers, &rule.containers)
            {
                continue;
            }
            let matching = rule
                .selectors
                .iter()
                .filter(|one| one.generates(document, owner, "::first-line"));
            let Some(best) = matching.max_by_key(|one| one.weight) else {
                continue;
            };
            for one in &rule.declarations {
                let layer = if one.important {
                    u32::MAX - rule.layer
                } else {
                    rule.layer
                };
                found.push(((one.important, rule.origin, layer, best.weight, order), one));
            }
        }
        if found.is_empty() {
            continue;
        }
        found.sort_by_key(|(order, _)| *order);
        let mut chain = Vec::new();
        let mut cur = Some(owner);
        while let Some(id) = cur {
            chain.push(id);
            cur = document.nodes[id].parent;
        }
        let mut vars = Variables::default();
        let mut cache = SelectorCache::default();
        for id in chain.into_iter().rev() {
            let mut named_pairs = Vec::new();
            for rule in rules {
                if !rule.containers.is_empty()
                    && !containers_match(document, id, styles, containers, &rule.containers)
                {
                    continue;
                }
                if rule.selectors.iter().any(|one| {
                    !one.is_for("::first-line") && one.matches_cached(document, id, &mut cache)
                }) {
                    for decl in &rule.declarations {
                        if let Action::Named(val) = &decl.action {
                            named_pairs.push((decl.name.as_str(), val.as_str()));
                        }
                    }
                }
            }
            if !named_pairs.is_empty() {
                vars = crate::vars::variables(&vars, named_pairs.into_iter());
            }
        }
        let fl_named = found.iter().filter_map(|(_, one)| match &one.action {
            Action::Named(value) => Some((one.name.as_str(), value.as_str())),
            _ => None,
        });
        vars = crate::vars::variables(&vars, fl_named);
        let filled = filled(&found, &vars);
        let mut style = Style::clone(base);
        for (_, decls) in &filled {
            for decl in decls.iter() {
                style = style.with(&decl.action, decl.flows, base, &first);
            }
        }
        let vertical = style.is_vertical();
        let font = |unit, is_root| match is_root {
            true => measure(document, 0, unit, root),
            false => measure(document, owner, unit, base),
        };
        let units = Units {
            em: base.em(),
            rem,
            view,
            container: view,
            vertical,
            font: &font,
        };
        let size = Length::compute(style.font_size, &units).of(base.em());
        style.font_size = px(size.clamp(0.0, 10_000.0));
        let own = style.clone();
        let line = |unit, is_root| match is_root {
            true => font(unit, true),
            false => measure(document, owner, unit, &own),
        };
        style.compute(&Units {
            em: own.em(),
            rem,
            view,
            container: view,
            vertical,
            font: &line,
        });
        out.insert(owner, Rc::new(style));
    }
    // CSS Pseudo-Elements 4 §2.2: `::first-line` on a block container propagates to the first
    // formatted line of its first in-flow block-level child (recursively).
    let mut queue: Vec<(usize, Rc<Style>, Rc<Style>)> = out
        .iter()
        .filter_map(|(&owner, fl)| Some((owner, Rc::clone(styles[owner].as_ref()?), Rc::clone(fl))))
        .collect();
    let mut seen: std::collections::HashSet<usize> = queue.iter().map(|(o, _, _)| *o).collect();
    while let Some((owner, owner_base, owner_fl)) = queue.pop() {
        let first_child = document.nodes[owner].children.iter().copied().find(|&c| {
            let Some(cs) = &styles[c] else {
                return false;
            };
            if document.element(c).is_some() {
                !cs.is_out() && cs.display != Display::None
            } else {
                !document.text(c).trim().is_empty()
            }
        });
        let Some(child) = first_child else {
            continue;
        };
        let (Some(child_base), Some(elem)) = (&styles[child], document.element(child)) else {
            continue;
        };
        if elem.is_generated() {
            continue;
        }
        let is_block = !child_base.is_out()
            && matches!(
                child_base.display,
                Display::Block | Display::FlowRoot | Display::ListItem
            );
        if !is_block {
            continue;
        }
        let merged = merge_first_line(child_base, &owner_fl, &owner_base);
        let next_fl = match out.get(&child) {
            Some(existing) => Rc::new(merge_first_line(&merged, existing, child_base)),
            None => Rc::new(merged),
        };
        out.insert(child, Rc::clone(&next_fl));
        if seen.insert(child) {
            queue.push((child, Rc::clone(child_base), next_fl));
        }
    }
    out
}

/// Copies only the `::first-line` properties that differ between `fl` and `base` onto `target`.
pub fn merge_first_line(target: &Style, fl: &Style, base: &Style) -> Style {
    let mut merged = target.clone();
    if fl.color != base.color {
        merged.color = fl.color;
    }
    if fl.text_fill_color != base.text_fill_color {
        merged.text_fill_color = fl.text_fill_color;
    }
    if fl.text_shadow != base.text_shadow {
        merged.text_shadow = fl.text_shadow.clone();
    }
    if fl.text_stroke_width != base.text_stroke_width {
        merged.text_stroke_width = fl.text_stroke_width;
    }
    if fl.text_stroke_color != base.text_stroke_color {
        merged.text_stroke_color = fl.text_stroke_color;
    }
    if fl.text_decoration != base.text_decoration {
        merged.text_decoration = fl.text_decoration;
    }
    if fl.decoration_color != base.decoration_color {
        merged.decoration_color = fl.decoration_color;
    }
    if fl.decoration_style != base.decoration_style {
        merged.decoration_style = fl.decoration_style;
    }
    if fl.decoration_thickness != base.decoration_thickness {
        merged.decoration_thickness = fl.decoration_thickness;
    }
    if fl.font_size != base.font_size {
        merged.font_size = fl.font_size;
    }
    if fl.line_height != base.line_height {
        merged.line_height = fl.line_height;
    }
    if fl.font_weight != base.font_weight {
        merged.font_weight = fl.font_weight;
    }
    if fl.font_style != base.font_style {
        merged.font_style = fl.font_style;
    }
    if fl.font_family != base.font_family {
        merged.font_family = fl.font_family.clone();
    }
    if fl.font_stretch != base.font_stretch {
        merged.font_stretch = fl.font_stretch;
    }
    if fl.font_size_adjust != base.font_size_adjust {
        merged.font_size_adjust = fl.font_size_adjust;
    }
    if fl.caps != base.caps {
        merged.caps = fl.caps;
    }
    if fl.font_feature_settings != base.font_feature_settings {
        merged.font_feature_settings = fl.font_feature_settings.clone();
    }
    if fl.font_kerning != base.font_kerning {
        merged.font_kerning = fl.font_kerning;
    }
    if fl.font_variant_ligatures != base.font_variant_ligatures {
        merged.font_variant_ligatures = fl.font_variant_ligatures.clone();
    }
    if fl.font_variant_numeric != base.font_variant_numeric {
        merged.font_variant_numeric = fl.font_variant_numeric.clone();
    }
    if fl.font_variant_east_asian != base.font_variant_east_asian {
        merged.font_variant_east_asian = fl.font_variant_east_asian.clone();
    }
    if fl.font_variant_position != base.font_variant_position {
        merged.font_variant_position = fl.font_variant_position.clone();
    }
    if fl.font_variation_settings != base.font_variation_settings {
        merged.font_variation_settings = fl.font_variation_settings.clone();
    }
    if fl.text_transform != base.text_transform {
        merged.text_transform = fl.text_transform;
    }
    if fl.letter_spacing != base.letter_spacing {
        merged.letter_spacing = fl.letter_spacing;
    }
    if fl.word_spacing != base.word_spacing {
        merged.word_spacing = fl.word_spacing;
    }
    if fl.vertical_align != base.vertical_align {
        merged.vertical_align = fl.vertical_align;
    }
    merged
}

/// The first letters that `rules` have a look for.
pub fn first_letters(document: &Document, rules: &[Rule], styles: &Styles) -> Vec<Letter> {
    let mut all = BTreeMap::new();
    let selectors = rules.iter().flat_map(|rule| &rule.selectors);
    let selectors: Vec<_> = selectors
        .filter(|one| one.is_for("::first-letter"))
        .collect();
    if selectors.is_empty() {
        return Vec::new();
    }
    for owner in 0..document.nodes.len() {
        let (Some(style), Some(element)) = (&styles[owner], document.element(owner)) else {
            continue;
        };
        let has_lines = matches!(
            style.display,
            Display::Block
                | Display::FlowRoot
                | Display::ListItem
                | Display::InlineBlock
                | Display::Cell
                | Display::Caption
        );
        let is_it = |one: &&Selector| one.generates(document, owner, "::first-letter");
        if has_lines && !element.is_generated() && selectors.iter().any(is_it) {
            // An element that is further in comes later, and counts more.
            all.extend(first_letter(document, styles, owner).map(|one| (one.text, one)));
        }
    }
    all.into_values().collect()
}

fn first_letter(document: &Document, styles: &Styles, owner: usize) -> Option<Letter> {
    let is_inline =
        |at: &usize| matches!(&styles[*at], Some(one) if one.display == Display::Inline);
    let block = |text: usize| {
        let mut around =
            std::iter::successors(document.nodes[text].parent, |&at| document.nodes[at].parent);
        around.find(|at| !is_inline(at))
    };
    let mut skipped = None;
    let mut marks: Option<Letter> = None;
    // What is in an element comes right after it.
    for text in owner + 1..document.nodes.len() {
        let parent = document.nodes[text]
            .parent
            .filter(|&parent| parent >= owner)?;
        if skipped.is_some_and(|skipped| parent >= skipped) {
            continue;
        }
        skipped = None;
        let Some(style) = &styles[text] else {
            continue;
        };
        let element = match &document.nodes[text].kind {
            Kind::Element(element) => element,
            Kind::Text(all) => {
                // Marks in an element of their own have the look alone, as in Chromium.
                marks = marks.filter(|one| block(one.text) == block(text));
                if let Some(end) = letter_in(all) {
                    return marks.or(Some(Letter { text, owner, end }));
                }
                if marks.is_none() && !all.trim().is_empty() {
                    let end = all.len();
                    marks = Some(Letter { text, owner, end });
                }
                continue;
            }
        };
        let is_drawing = matches!(element.name.as_str(), "img" | "svg" | "br");
        if style.float != Float::None || style.is_out() {
            skipped = Some(text);
        } else if matches!(
            style.display,
            Display::InlineBlock | Display::InlineTable | Display::Table
        ) || style.display.has_boxes()
            || is_drawing && style.display == Display::Inline
        {
            return None;
        } else if is_drawing {
            skipped = Some(text);
        }
    }
    None
}

/// Where the first letter of a text ends, with the marks around it.
fn letter_in(text: &str) -> Option<usize> {
    use GeneralCategory as Kind;
    let kind = |letter: char| CodePointMapData::<Kind>::new().get(letter);
    let is_mark = |letter: char| {
        matches!(
            kind(letter),
            Kind::ClosePunctuation
                | Kind::InitialPunctuation
                | Kind::FinalPunctuation
                | Kind::OtherPunctuation
        )
    };
    let is_before = |letter: char| {
        let is_open = matches!(kind(letter), Kind::OpenPunctuation | Kind::DashPunctuation);
        is_open || is_mark(letter) || letter.is_whitespace()
    };
    let rest = text.trim_start_matches(is_before);
    // It starts with 0.
    let size = GraphemeClusterSegmenter::new().segment_str(rest).nth(1)?;
    Some(text.len() - rest[size..].trim_start_matches(is_mark).len())
}

/// The counter with the numbers of lists.
const LIST_ITEM: &str = "list-item";

/// A number that a style sheet counts.
struct Counter {
    /// It is there in this element, and `None` is the whole document.
    inside: Option<usize>,
    /// Whether an element next to it can start it again.
    is_shared: bool,
    number: i64,
}

/// The counters with each name that some element has, with the innermost one at the end.
#[derive(Default)]
struct Counting(HashMap<Rc<str>, Vec<Counter>>);

impl Counting {
    fn all(&mut self, document: &Document, at: usize, name: &Rc<str>) -> &mut Vec<Counter> {
        let all = self.0.entry(Rc::clone(name)).or_default();
        let is_around = |inside: Option<usize>| {
            let mut around = std::iter::successors(Some(at), |&at| document.nodes[at].parent);
            inside.is_none_or(|inside| around.any(|at| at == inside))
        };
        while all.pop_if(|one| !is_around(one.inside)).is_some() {}
        all
    }

    fn start(&mut self, document: &Document, at: usize, name: &Rc<str>) {
        let parent = document.nodes[at].parent;
        let all = self.all(document, at, name);
        all.pop_if(|one| one.inside == Some(at) || one.is_shared && one.inside == parent);
        // The elements after this one also have it, but not if there is one around all of them.
        let is_shared = all.is_empty();
        all.push(Counter {
            inside: if is_shared { parent } else { Some(at) },
            is_shared,
            number: 0,
        });
    }

    /// The numbers of a list are a counter too, which each list and each part of one has without a rule.
    fn count_list(&mut self, document: &Document, styles: &Styles, at: usize) -> i64 {
        let (Some(element), Some(style)) = (document.element(at), &styles[at]) else {
            return 0;
        };
        let name: Rc<str> = LIST_ITEM.into();
        let value = |at: usize, name: &str| {
            let found = document.element(at)?.get(name)?;
            found.trim().parse::<i64>().ok()
        };
        let is_list = |at: usize| {
            let element = document.element(at);
            element.is_some_and(|one| matches!(&*one.name, "ol" | "ul" | "menu" | "dir"))
        };
        let is_back = |at: usize| {
            document
                .element(at)
                .is_some_and(|one| one.get("reversed").is_some())
        };
        let is_part = |at: usize| {
            let style = styles[at]
                .as_ref()
                .filter(|_| document.element(at).is_some());
            style.is_some_and(|style| style.display == Display::ListItem)
        };
        let list_of = |at: usize| {
            let mut around =
                std::iter::successors(document.nodes[at].parent, |&at| document.nodes[at].parent);
            around.find(|&at| is_list(at))
        };
        let says = |all: &Counters| all.iter().any(|(one, _)| **one == *name);
        if is_list(at) && !says(&style.counter_reset) {
            self.start(document, at, &name);
            let first = value(at, "start").unwrap_or_else(|| match is_back(at) {
                true => {
                    let parts = (at + 1..document.nodes.len())
                        .take_while(|&one| document.nodes[one].parent >= Some(at));
                    parts
                        .filter(|&one| is_part(one) && list_of(one) == Some(at))
                        .count() as i64
                }
                false => 1,
            });
            if let Some(one) = self.all(document, at, &name).last_mut() {
                one.number = first.saturating_sub(if is_back(at) { -1 } else { 1 });
            }
        }
        if !is_part(at) {
            return 0;
        }
        if self.all(document, at, &name).is_empty() {
            self.start(document, at, &name);
        }
        let list = list_of(at);
        let step = if list.is_some_and(is_back) { -1 } else { 1 };
        let value = value(at, "value").filter(|_| element.name == "li");
        let mut number = 0;
        if let Some(one) = self.all(document, at, &name).last_mut() {
            if !says(&style.counter_increment) && !says(&style.counter_set) {
                one.number = one.number.saturating_add(step);
            }
            if let Some(value) = value.filter(|_| !says(&style.counter_set)) {
                one.number = value;
            }
            number = one.number;
        }
        if list.is_some() {
            return number;
        }
        // Without a list the counter goes on, but what is in front of the text starts again in each element.
        let parent = document.nodes[at].parent;
        let around = parent.map_or(&[][..], |parent| &document.nodes[parent].children);
        let before = around.iter().rev().find(|&&one| one < at && is_part(one));
        value.unwrap_or_else(|| before.map_or(0, |&one| document.nodes[one].number) + 1)
    }

    fn count(&mut self, document: &Document, at: usize, style: &Style) {
        for (all, is_new, is_more) in [
            (&style.counter_reset, true, false),
            (&style.counter_increment, false, true),
            (&style.counter_set, false, false),
        ] {
            for (name, number) in all.iter() {
                if is_new || self.all(document, at, name).is_empty() {
                    self.start(document, at, name);
                }
                if let Some(one) = self.all(document, at, name).last_mut() {
                    one.number = i64::from(*number) + if is_more { one.number } else { 0 };
                }
            }
        }
    }
}

/// Writes the texts into that. `language` is the one of the book.
pub fn say(document: &mut Document, styles: &Styles, language: &str) {
    let mut depth = 0_usize;
    let mut counting = Counting::default();
    for at in 0..document.nodes.len() {
        let Some(style) = &styles[at] else {
            continue;
        };
        // A text has the look of its element, which has counted already.
        if document.element(at).is_some() {
            counting.count(document, at, style);
            document.nodes[at].number = counting.count_list(document, styles, at);
        }
        let (Some(parent), Some(all)) = (document.nodes[at].parent, &style.content) else {
            continue;
        };
        if document.element(at).is_none_or(|one| !one.is_generated()) {
            continue;
        }
        let mut text = String::new();
        for one in all.iter() {
            match one {
                Say::Text(one) => text.push_str(one),
                Say::Attribute(name) => {
                    let found = document.element(parent).and_then(|one| one.get(name));
                    text.push_str(found.unwrap_or_default());
                }
                Say::Counter(name, between, kind) => {
                    let all = counting.all(document, at, name);
                    let first = if between.is_some() {
                        0
                    } else {
                        all.len().saturating_sub(1)
                    };
                    let mut all: Vec<_> = all[first..].iter().map(|one| one.number).collect();
                    if all.is_empty() {
                        all.push(0);
                    }
                    let all = all.into_iter().map(|number| match kind {
                        ListStyle::None => String::new(),
                        ListStyle::Disc => "\u{2022}".to_owned(),
                        ListStyle::Circle => "\u{25E6}".to_owned(),
                        ListStyle::Square => "\u{25A0}".to_owned(),
                        kind => counted(number, *kind),
                    });
                    let between = between.as_deref().unwrap_or_default();
                    text.push_str(&all.collect::<Vec<_>>().join(between));
                }
                Say::Quote { open, shown } => {
                    // One that ends without a start is nothing.
                    let is_odd = !open && depth == 0;
                    let inside = if *open {
                        depth
                    } else {
                        depth.saturating_sub(1)
                    };
                    if *shown && !is_odd {
                        let last = |all: &Quotes| Some(all.get(inside).or(all.last())?.clone());
                        let found = match &style.quotes {
                            Some(all) => last(all),
                            None => {
                                let language = document.language(parent).unwrap_or(language);
                                Some(marks(language)[inside.min(1)].map(Rc::from))
                            }
                        };
                        if let Some([start, end]) = found {
                            text.push_str(if *open { &start } else { &end });
                        }
                    }
                    depth = if *open { depth + 1 } else { inside };
                }
                Say::Image(_) => {
                    // Use U+FFFC so layout can splice inline images into mixed `content` runs.
                    if all.len() > 1 {
                        text.push('\u{FFFC}');
                    }
                }
            }
        }
        let child = document.nodes[at].children[0];
        document.nodes[child].kind = Kind::Text(text);
    }
}

/// The quotation marks of a language, and those in others, as Chromium has them.
fn marks(language: &str) -> [[&'static str; 2]; 2] {
    let language = language.to_ascii_lowercase();
    match language.split('-').next().unwrap_or_default() {
        "ja" => [["「", "」"], ["『", "』"]],
        "zh" if language.starts_with("zh-hant") => [["「", "」"], ["『", "』"]],
        "de" => [["„", "“"], ["‚", "‘"]],
        "fr" => [["«", "»"], ["«", "»"]],
        "it" => [["«", "»"], ["“", "”"]],
        "ru" | "uk" => [["«", "»"], ["„", "“"]],
        "pl" => [["„", "”"], ["«", "»"]],
        "nl" => [["‘", "’"], ["‘", "’"]],
        "sv" => [["”", "”"], ["’", "’"]],
        _ => [["“", "”"], ["‘", "’"]],
    }
}

fn inside_svg(document: &Document, at: usize) -> bool {
    let around = std::iter::successors(document.nodes[at].parent, |&at| document.nodes[at].parent);
    around
        .filter_map(|at| document.element(at))
        .any(|one| one.name == "svg")
}

fn is_of_table(display: Display) -> bool {
    matches!(
        display,
        Display::InlineTable
            | Display::Rows
            | Display::Header
            | Display::Footer
            | Display::Row
            | Display::Cell
            | Display::Caption
            | Display::Column
            | Display::Columns
    )
}

fn is_monospace(style: &Style) -> bool {
    matches!(&*style.font_family, [only] if only.eq_ignore_ascii_case("monospace"))
}

/// The attributes that are rules in another way: how large an image is, and what older books say about their
/// tables.
fn sizes(document: &Document, at: usize, element: &Element) -> Vec<Declaration> {
    let name = element.name.as_str();
    let is_image = matches!(name, "img" | "svg");
    let is_cell = matches!(name, "td" | "th");
    let is_row = matches!(name, "tr" | "thead" | "tbody" | "tfoot");
    let is_table = name == "table";
    let is_column = matches!(name, "col" | "colgroup");
    let mut css = String::new();
    if let Some(dir) = element.get("dir") {
        match dir.trim().to_ascii_lowercase().as_str() {
            "ltr" => {
                css.push_str("direction:ltr;");
                css.push_str(if name == "bdo" {
                    "unicode-bidi:isolate-override;"
                } else {
                    "unicode-bidi:isolate;"
                });
            }
            "rtl" => {
                css.push_str("direction:rtl;");
                css.push_str(if name == "bdo" {
                    "unicode-bidi:isolate-override;"
                } else {
                    "unicode-bidi:isolate;"
                });
            }
            "auto" => {
                css.push_str("unicode-bidi:plaintext;");
            }
            _ => {}
        }
    }
    if name == "br" {
        let sides = element.get("clear").map(str::to_ascii_lowercase);
        let sides = sides.map(|sides| if sides == "all" { "both".into() } else { sides });
        if let Some(sides) = sides {
            css.push_str(&format!("clear:{sides};"));
        }
        return crate::css::declarations(&css);
    }
    if !(is_image || is_cell || is_row || is_table || is_column) {
        return if css.is_empty() {
            Vec::new()
        } else {
            crate::css::declarations(&css)
        };
    }
    // A number is one of pixels.
    let size = |text: &str| {
        let text = text.trim();
        let is_number = text.parse::<f64>().is_ok();
        format!("{text}{}", if is_number { "px" } else { "" })
    };
    let mut add = |rule: &str, value: &str| css.push_str(&format!("{rule}:{value};"));
    for name in ["width", "height"] {
        if let Some(text) = element.get(name) {
            add(name, &size(text));
        }
    }
    if let Some(side @ ("left" | "right")) = element.get("align").filter(|_| is_image || is_table) {
        add("float", side);
    }
    if !is_image {
        if let Some(color) = element.get("bgcolor") {
            add("background-color", color);
        }
        if let Some(align) = element.get("valign") {
            add("vertical-align", align);
        }
        match element.get("align") {
            Some(align) if !is_table => add("text-align", align),
            Some("center") => add("margin-inline", "auto"),
            _ => {}
        }
    }
    if is_table {
        if let Some(space) = element.get("cellspacing") {
            add("border-spacing", &size(space));
        }
        if let Some(width) = element.get("border").filter(|width| width.trim() != "0") {
            let width = if width.trim().is_empty() { "1" } else { width };
            add("border", &format!("{} outset", size(width)));
        }
    }
    if is_cell {
        let mut around =
            std::iter::successors(document.nodes[at].parent, |&at| document.nodes[at].parent);
        let table = around.find_map(|at| document.element(at).filter(|one| one.name == "table"));
        if let Some(table) = table {
            if let Some(space) = table.get("cellpadding") {
                add("padding", &size(space));
            }
            if table.get("border").is_some_and(|width| width.trim() != "0") {
                add("border", "1px inset");
            }
        }
    }
    crate::css::declarations(&css)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heavier_and_lighter_follow_the_weight_around_them() {
        for (weight, bolder, lighter) in [
            (100, 400, 100),
            (349, 400, 100),
            (350, 700, 100),
            (549, 700, 100),
            (550, 900, 400),
            (700, 900, 400),
            (749, 900, 400),
            (750, 900, 700),
            (900, 900, 700),
            (901, 901, 700),
            (1000, 1000, 700),
        ] {
            assert_eq!(resolve_weight(BOLDER, weight), bolder, "{weight}");
            assert_eq!(resolve_weight(LIGHTER, weight), lighter, "{weight}");
        }
    }
}

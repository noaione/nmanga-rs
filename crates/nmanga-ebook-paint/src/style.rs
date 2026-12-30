//! What each element looks like: all properties that are drawn, and which rules set them.

use std::collections::BTreeMap;
use std::rc::Rc;

use crate::PaintError;
use crate::css::{Action, Declaration, Rule, Wide};
use crate::doc::{Document, Element, Kind};

/// The size of text that a document does not give.
pub const MEDIUM: f64 = 16.0;
const MONOSPACE: f64 = 13.0;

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
}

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
            _ => self.value,
        }
    }

    /// Only a percentage is left after this.
    fn compute(self, units: &Units) -> Self {
        px(self.value
            * match self.unit {
                Unit::Px => 1.0,
                Unit::Percent => return self,
                Unit::Em => units.em,
                Unit::Rem => units.rem,
                Unit::Vw => units.view.0 / 100.0,
                Unit::Vh => units.view.1 / 100.0,
            })
    }
}

struct Units {
    em: f64,
    rem: f64,
    view: (f64, f64),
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
    Translate(Length, Length),
    /// The six numbers of an affine matrix.
    Matrix([f64; 6]),
}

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
trait Compute {
    fn compute(&mut self, _units: &Units) {}
}

words! {
    Display {
        "none" None,
        "block" Block,
        "inline" Inline,
        "inline-block" InlineBlock,
        "list-item" ListItem,
    }
    Position { "static" Static, "relative" Relative, "absolute" Absolute }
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
    }
    FontStyle { "normal" Normal, "italic" Italic, "oblique" Oblique }
    TextAlign {
        "start" Start,
        "left" Left,
        "center" Center,
        "right" Right,
        "end" End,
        "justify" Justify,
    }
    TextTransform {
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

/// Whether a page ends at the edge of a box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Break {
    Auto,
    Always,
    Avoid,
}

impl Break {
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "auto" | "column" | "region" | "avoid-column" | "avoid-region" => Some(Self::Auto),
            // Which side of a spread it would be on is for books on paper.
            "always" | "all" | "page" | "left" | "right" | "recto" | "verso" => Some(Self::Always),
            "avoid" | "avoid-page" => Some(Self::Avoid),
            _ => None,
        }
    }
}

impl Compute for Break {}

impl WhiteSpace {
    pub fn wraps(self) -> bool {
        !matches!(self, Self::NoWrap | Self::Pre)
    }

    pub fn keeps_spaces(self) -> bool {
        matches!(self, Self::Pre | Self::PreWrap)
    }

    pub fn keeps_lines(self) -> bool {
        !matches!(self, Self::Normal | Self::NoWrap)
    }
}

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

impl Compute for Rc<[Transform]> {
    fn compute(&mut self, units: &Units) {
        let all = self.iter().map(|&one| match one {
            Transform::Translate(x, y) => {
                Transform::Translate(Length::compute(x, units), Length::compute(y, units))
            }
            matrix @ Transform::Matrix(_) => matrix,
        });
        *self = all.collect();
    }
}

/// Which lines a text has: under it, over it and through it.
pub type Lines = [bool; 3];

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
            fn inside(&self) -> Self {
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

const ZERO: Length = px(0.0);
const BLACK: Color = Color::Rgba([0, 0, 0, 255]);

properties! {
    "display" Display display: Display = Display::Inline, false;
    "position" Position position: Position = Position::Static, false;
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
    "border-top-left-radius" TopLeft top_left: [Length; 2] = [ZERO; 2], false;
    "border-top-right-radius" TopRight top_right: [Length; 2] = [ZERO; 2], false;
    "border-bottom-right-radius" BottomRight bottom_right: [Length; 2] = [ZERO; 2], false;
    "border-bottom-left-radius" BottomLeft bottom_left: [Length; 2] = [ZERO; 2], false;
    "background-color" BackgroundColor background_color: Color = Color::Rgba([0; 4]), false;
    "overflow" Overflow overflow: Overflow = Overflow::Visible, false;
    "opacity" Opacity opacity: f64 = 1.0, false;
    "visibility" Visibility visibility: Visibility = Visibility::Visible, true;
    "transform" Transform transform: Rc<[Transform]> = Rc::new([]), false;
    "transform-origin" TransformOrigin transform_origin: [Length; 2] =
        [Length { value: 0.5, unit: Unit::Percent }; 2], false;
    "object-fit" ObjectFit object_fit: ObjectFit = ObjectFit::Fill, false;
    "color" Color color: Color = BLACK, true;
    "font-family" FontFamily font_family: Rc<[String]> = Rc::new([]), true;
    "font-size" FontSize font_size: Length = px(MEDIUM), true;
    "font-weight" FontWeight font_weight: u16 = 400, true;
    "font-style" FontStyle font_style: FontStyle = FontStyle::Normal, true;
    "line-height" LineHeight line_height: LineHeight = LineHeight::Normal, true;
    "letter-spacing" LetterSpacing letter_spacing: Length = ZERO, true;
    "word-spacing" WordSpacing word_spacing: Length = ZERO, true;
    "white-space" WhiteSpace white_space: WhiteSpace = WhiteSpace::Normal, true;
    "overflow-wrap" OverflowWrap overflow_wrap: OverflowWrap = OverflowWrap::Normal, true;
    "text-align" TextAlign text_align: TextAlign = TextAlign::Start, true;
    "text-align-last" TextAlignLast text_align_last: Option<TextAlign> = None, true;
    "text-indent" TextIndent text_indent: Length = ZERO, true;
    "text-transform" TextTransform text_transform: TextTransform = TextTransform::None, true;
    "text-decoration-line" TextDecoration text_decoration: Lines = [false; 3], false;
    "vertical-align" VerticalAlign vertical_align: VerticalAlign = VerticalAlign::Baseline, false;
    "word-break" WordBreak word_break: WordBreak = WordBreak::Normal, true;
    "line-break" LineBreak line_break: LineBreak = LineBreak::Auto, true;
    "list-style-type" ListStyle list_style: ListStyle = ListStyle::Disc, true;
    "list-style-position" ListPlace list_place: ListPlace = ListPlace::Outside, true;
    "break-before" BreakBefore break_before: Break = Break::Auto, false;
    "break-after" BreakAfter break_after: Break = Break::Auto, false;
    "break-inside" BreakInside break_inside: Break = Break::Auto, false;
    "orphans" Orphans orphans: i32 = 2, true;
    "widows" Widows widows: i32 = 2, true;
}

impl Style {
    /// The size of the text in pixels.
    pub fn em(&self) -> f64 {
        self.font_size.value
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
        // Those that do not fit next to each other all get smaller.
        let sides = [
            width / (all[0].0 + all[1].0),
            height / (all[1].1 + all[2].1),
            width / (all[2].0 + all[3].0),
            height / (all[3].1 + all[0].1),
        ];
        let times = sides.into_iter().fold(1.0, f64::min);
        all.map(|(x, y)| (x * times, y * times))
    }

    pub fn is_round(&self) -> bool {
        self.corners((1.0, 1.0))
            .iter()
            .any(|&(x, y)| x > 0.0 && y > 0.0)
    }

    pub fn border_colors(&self) -> [[u8; 4]; 4] {
        [
            self.border_top_color,
            self.border_right_color,
            self.border_bottom_color,
            self.border_left_color,
        ]
        .map(|color| self.rgba(color))
    }

    pub fn rgba(&self, color: Color) -> [u8; 4] {
        match (color, self.color) {
            (Color::Rgba(color), _) | (Color::Current, Color::Rgba(color)) => color,
            (Color::Current, Color::Current) => [0, 0, 0, 255],
        }
    }

    pub fn clips(&self) -> bool {
        self.overflow != Overflow::Visible
    }

    pub fn is_positioned(&self) -> bool {
        self.position != Position::Static
    }
}

/// The look of each node, and none for one that is not there, such as with `display: none`. A text
/// has the one of its element.
pub type Styles = Vec<Option<Rc<Style>>>;

/// Finds out what `rules` do to each element. They are in the order of the document.
pub fn styles(document: &Document, rules: &[Rule], view: (f64, f64)) -> Result<Styles, PaintError> {
    let mut all: Styles = Vec::with_capacity(document.nodes.len());
    let first = Style::default();
    let mut rem = MEDIUM;
    // Whether the size of the text comes from a rule that says how many pixels it is.
    let mut fixed: Vec<bool> = Vec::with_capacity(document.nodes.len());
    for (at, node) in document.nodes.iter().enumerate() {
        let around = node.parent.map(|parent| all[parent].clone());
        fixed.push(node.parent.is_some_and(|parent| fixed[parent]));
        let around = match &around {
            // What is in something that is not there is not there either.
            Some(None) => {
                all.push(None);
                continue;
            }
            Some(Some(around)) => Rc::clone(around),
            None => Rc::new(first.clone()),
        };
        let Kind::Element(element) = &node.kind else {
            all.push(Some(around));
            continue;
        };

        let own = element.get("style").map(crate::css::declarations);
        let own = own.unwrap_or_default();
        let sizes = sizes(element);
        let mut found: Vec<(_, &Declaration)> = Vec::new();
        // Any rule of the book is stronger.
        found.extend(sizes.iter().map(|one| ((false, 1, (0, 0, 0), 0), one)));
        for (order, rule) in rules.iter().enumerate() {
            let matching = rule
                .selectors
                .iter()
                .filter(|one| one.matches(document, at));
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
            found.extend(all.map(|one| ((one.important, rule.origin, best.weight, order), one)));
        }
        let all_own = own.iter();
        found.extend(all_own.map(|one| ((one.important, 2, (0, 0, 0), usize::MAX), one)));
        found.sort_by_key(|(order, _)| *order);

        let mut style = around.inside();
        let mut unsupported = BTreeMap::new();
        for (_, declaration) in found {
            let name = declaration.name.as_str();
            unsupported.remove(name);
            if let Action::Set(Set::FontSize(size)) = &declaration.action {
                fixed[at] |= !matches!(size.unit, Unit::Em | Unit::Percent);
            }
            match &declaration.action {
                Action::Set(set) => style.set(set),
                Action::Wide(property, wide) => {
                    let inherit = match wide {
                        Wide::Inherit => true,
                        Wide::Initial => false,
                        Wide::Unset => property.is_inherited(),
                    };
                    style.copy(*property, if inherit { &around } else { &first });
                }
                Action::Nothing => {}
                Action::Unsupported(value) => {
                    unsupported.insert(name, value.as_str());
                }
            }
        }
        if style.display == Display::None {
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

        let units = |em| Units { em, rem, view };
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
        let units = Units {
            em: style.em(),
            rem,
            view,
        };
        style.compute(&units);
        // What is out of the flow is a block, and so is the root.
        if style.position == Position::Absolute || node.parent.is_none() {
            style.display = match style.display {
                Display::Inline | Display::InlineBlock => Display::Block,
                other => other,
            };
        }
        all.push(Some(Rc::new(style)));
    }
    Ok(all)
}

fn inside_svg(document: &Document, at: usize) -> bool {
    let around = std::iter::successors(document.nodes[at].parent, |&at| document.nodes[at].parent);
    around
        .filter_map(|at| document.element(at))
        .any(|one| one.name == "svg")
}

fn is_monospace(style: &Style) -> bool {
    matches!(&*style.font_family, [only] if only.eq_ignore_ascii_case("monospace"))
}

/// The `width` and `height` of an image, which are rules in another way.
fn sizes(element: &Element) -> Vec<Declaration> {
    if !matches!(element.name.as_str(), "img" | "svg") {
        return Vec::new();
    }
    let one = |name: &str| {
        let text = element.get(name)?.trim();
        let is_number = text.parse::<f64>().is_ok();
        let unit = if is_number { "px" } else { "" };
        Some(format!("{name}:{text}{unit};"))
    };
    let all = ["width", "height"].into_iter().filter_map(one);
    crate::css::declarations(&all.collect::<String>())
}

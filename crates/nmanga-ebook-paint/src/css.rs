//! Reads style sheets. What CSS says is not valid is skipped, as a browser does, and what is valid
//! but not drawn is kept as [`Action::Unsupported`].

use std::collections::HashMap;
use std::rc::Rc;
use std::str::FromStr;

use cssparser::color::{parse_hash_color, parse_named_color};
use cssparser::{
    AtRuleParser, CowRcStr, DeclarationParser, Delimiter, ParseError, Parser, ParserState,
    QualifiedRuleParser, RuleBodyItemParser, RuleBodyParser, StyleSheetParser, Token,
    parse_important,
};
use vello_cpu::color::{AlphaColor, ColorSpaceTag, DynamicColor, HueDirection, Srgb, parse_color};
use vello_cpu::kurbo::BezPath;

use crate::boxes;
use crate::calc::{self, Calc, Term};
use crate::doc::{Document, Element};
use crate::style::{
    Auto, BOLDER, BasicShape, BgBox, BgImage, BgSize, BlendMode, BorderStyle, BoxDecorationBreak,
    BoxSizing, Break, Caps, CaptionSide, Case, Clear, ClipPath, Collapse, Color, ContainerType,
    Counters, Display, Emphasis, FilterOp, Float, FontFeatures, FontKerning, FontStyle, FontUnit,
    FontVariations, Gradient, GradientKind, HangingPunctuation, Hyphens, ImageSide, ImageSlice,
    LIGHTER, Layers, Length, LineBreak, LineHeight, LineStyle, ListPlace, ListStyle, Matrix,
    ObjectFit, Overflow, OverflowWrap, Place, Position, Property, Quotes, RadialSize, Radius,
    Repeat, RubyAlign, RubyMerge, RubyOverhang, RubyPosition, Say, Set, Shadow, Shape, SkipInk,
    TabSize, TableLayout, TextAlign, TextAutospace, TextCombine, TextDirection, TextOrientation,
    TextSpacingTrim, TextTransform, TextWrapMode, TextWrapStyle, Thickness, Toward, Transform,
    UnicodeBidi, Unit, VerticalAlign, Visibility, WhiteSpace, WordBreak, WritingMode, matrix, px,
};

pub type Parsed<T> = Result<T, ParseError<()>>;

/// Changes how a page looks, but is not drawn yet. The words are the ones that change nothing.
const UNSUPPORTED: &[(&str, &[&str])] = &[
    ("animation", &["none"]),
    ("animation-name", &["none"]),
    ("backdrop-filter", &["none"]),
    ("background-blend-mode", &["normal"]),
    ("clip", &["auto"]),
    ("box-reflect", &["none"]),
    ("empty-cells", &["show"]),
    ("mask", &["none"]),
    ("mask-box-image", &["none"]),
    ("mask-image", &["none"]),
    ("offset-path", &["none"]),
    ("perspective", &["none"]),
    ("text-wrap", &["wrap", "auto"]),
    ("zoom", &["1", "normal", "100%"]),
];

/// Properties that a book can have with the prefix of EPUB or WebKit, which browsers also take.
const PREFIXED: &[&str] = &[
    "align-content",
    "align-items",
    "align-self",
    "animation",
    "animation-name",
    "backdrop-filter",
    "background-clip",
    "background-size",
    "border-bottom-left-radius",
    "border-bottom-right-radius",
    "border-radius",
    "border-top-left-radius",
    "border-top-right-radius",
    "box-decoration-break",
    "box-reflect",
    "box-shadow",
    "box-sizing",
    "column-break-after",
    "column-break-before",
    "column-break-inside",
    "column-count",
    "column-fill",
    "column-gap",
    "column-rule",
    "column-rule-color",
    "column-rule-style",
    "column-rule-width",
    "column-span",
    "column-width",
    "columns",
    "filter",
    "flex",
    "flex-basis",
    "flex-direction",
    "flex-flow",
    "flex-grow",
    "flex-shrink",
    "flex-wrap",
    "font-feature-settings",
    "hyphens",
    "initial-letter",
    "justify-content",
    "line-break",
    "mask",
    "mask-box-image",
    "mask-image",
    "opacity",
    "order",
    "text-align-last",
    "text-autospace",
    "text-combine-upright",
    "text-decoration",
    "text-decoration-color",
    "text-decoration-line",
    "text-decoration-skip-ink",
    "text-decoration-style",
    "ruby-position",
    "text-emphasis",
    "text-emphasis-color",
    "text-emphasis-position",
    "text-emphasis-style",
    "text-fill-color",
    "text-orientation",
    "text-spacing-trim",
    "text-stroke",
    "text-stroke-color",
    "text-stroke-width",
    "text-transform",
    "text-underline-position",
    "transform",
    "transform-origin",
    "word-break",
    "writing-mode",
];

const SIDES: [&str; 4] = ["top", "right", "bottom", "left"];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Wide {
    Inherit,
    Initial,
    Unset,
    /// What it is without the rules of the book.
    Revert,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Set(Set),
    Wide(Property, Wide),
    /// It says what is there without it, for a property that is not drawn.
    Nothing,
    /// With its value.
    Unsupported(String),
    /// A value that a book gives a name, which is the one of the declaration.
    Named(String),
    /// A value that has such names in it, so each element has its own.
    Later(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Declaration {
    /// Without a prefix.
    pub name: String,
    pub action: Action,
    pub important: bool,
    /// Whether the name is the one it has in horizontal text, and the text can be vertical.
    pub flows: bool,
}

pub struct Rule {
    pub selectors: Vec<Selector>,
    pub declarations: Vec<Declaration>,
    /// 0 for what each document has, and 1 for the book.
    pub origin: u8,
    /// Order of the `@layer` that holds it, or `u32::MAX` when unlayered.
    pub layer: u32,
    /// Enclosing `@container` queries, outermost first.
    pub containers: Vec<(Option<String>, String)>,
}

/// A font that a book has.
#[derive(Debug, Clone, PartialEq)]
pub struct FontFace {
    pub family: String,
    pub sources: Vec<Source>,
    /// The least and the most that it can have.
    pub weight: (u16, u16),
    pub style: FontStyle,
    /// The document or style sheet that its links start from.
    pub base: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Url(String),
    /// The name of an installed font.
    Local(String),
}

pub enum Item {
    Rule(Rule),
    Font(FontFace),
    Import(String),
    /// An at-rule that can change the page.
    Unsupported(String),
}

/// Reads a style sheet for a page that is `view` large.
pub fn sheet(text: &str, base: &str, view: (f64, f64)) -> Vec<Item> {
    let mut layers = Vec::new();
    sheet_in(text, base, view, &mut layers)
}

/// Reads a style sheet while keeping `@layer` order across sheets.
pub fn sheet_in(text: &str, base: &str, view: (f64, f64), layers: &mut Vec<String>) -> Vec<Item> {
    let mut reader = Reader {
        base,
        view,
        items: Vec::new(),
        layers,
        layer_prefix: Vec::new(),
        current_layer: u32::MAX,
        containers: Vec::new(),
    };
    let mut input = Parser::new(text);
    for _ in StyleSheetParser::new(&mut input, &mut reader) {}
    reader.items
}

/// Whether what has this in its `media` is for the page.
pub fn is_for(text: &str, view: (f64, f64)) -> bool {
    media(&mut Parser::new(text), view)
}

/// Reads the `style` of an element.
pub fn declarations(text: &str) -> Vec<Declaration> {
    body(&mut Parser::new(text), "")
}

fn body(input: &mut Parser, base: &str) -> Vec<Declaration> {
    let mut reader = Body { base };
    let found = RuleBodyParser::new(input, &mut reader);
    found.flatten().flatten().collect()
}

struct Reader<'a> {
    base: &'a str,
    view: (f64, f64),
    items: Vec<Item>,
    layers: &'a mut Vec<String>,
    layer_prefix: Vec<String>,
    current_layer: u32,
    containers: Vec<(Option<String>, String)>,
}

impl Reader<'_> {
    fn register_layer(&mut self, name: &str) -> u32 {
        let full = if self.layer_prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{}.{}", self.layer_prefix.join("."), name)
        };
        if let Some(pos) = self.layers.iter().position(|one| one == &full) {
            return pos as u32;
        }
        let id = self.layers.len() as u32;
        self.layers.push(full);
        id
    }
}

enum At {
    Import(String),
    /// With whether it is for this page.
    Media(bool),
    Supports(bool),
    Container(Option<String>, String),
    LayerDecl(Vec<String>),
    LayerBlock(Option<String>),
    Font,
    Ignored,
    Unsupported(String),
}

impl<'i> AtRuleParser<'i> for Reader<'_> {
    type Prelude = At;
    type AtRule = ();
    type Error = ();

    fn parse_prelude(&mut self, name: CowRcStr<'i>, input: &mut Parser<'i>) -> Parsed<At> {
        let name = name.to_ascii_lowercase();
        Ok(match name.as_str() {
            "import" => {
                let url = input.expect_url_or_string()?;
                match media(input, self.view) {
                    true => At::Import(url.as_ref().to_owned()),
                    false => At::Ignored,
                }
            }
            "media" => At::Media(media(input, self.view)),
            "supports" => At::Supports(supports(input)),
            "container" => {
                let (name, query) = container_prelude(input)?;
                At::Container(name, query)
            }
            "layer" => {
                input.skip_whitespace();
                if input.is_exhausted() {
                    At::LayerBlock(None)
                } else {
                    At::LayerDecl(input.parse_comma_separated(layer_name)?)
                }
            }
            "font-face" => At::Font,
            // None of them is for a page that does not move and is not printed.
            "charset"
            | "counter-style"
            | "font-feature-values"
            | "keyframes"
            | "namespace"
            | "page"
            | "-webkit-keyframes" => {
                rest(input);
                At::Ignored
            }
            "scope" => {
                rest(input);
                At::Unsupported(name)
            }
            _ => return Err(input.new_error_for_next_token()),
        })
    }

    fn rule_without_block(&mut self, prelude: At, _: &ParserState) -> Result<(), ()> {
        match prelude {
            At::Import(url) => self.items.push(Item::Import(url)),
            At::LayerDecl(names) => {
                for name in names {
                    self.register_layer(&name);
                }
            }
            At::Unsupported(name) => self.items.push(Item::Unsupported(name)),
            _ => {}
        }
        Ok(())
    }

    fn parse_block(&mut self, prelude: At, _: &ParserState, input: &mut Parser<'i>) -> Parsed<()> {
        match prelude {
            At::Media(true) | At::Supports(true) => for _ in StyleSheetParser::new(input, self) {},
            At::Container(name, query) => {
                self.containers.push((name, query));
                for _ in StyleSheetParser::new(input, self) {}
                self.containers.pop();
            }
            At::LayerBlock(name) => {
                let anon = name.unwrap_or_else(|| format!("<anon:{}>", self.layers.len()));
                let id = self.register_layer(&anon);
                let prev_layer = self.current_layer;
                let prev_len = self.layer_prefix.len();
                self.current_layer = id;
                self.layer_prefix.push(anon);
                for _ in StyleSheetParser::new(input, self) {}
                self.layer_prefix.truncate(prev_len);
                self.current_layer = prev_layer;
            }
            At::LayerDecl(names) => {
                if names.len() != 1 {
                    rest(input);
                    return Ok(());
                }
                let name = names[0].clone();
                let id = self.register_layer(&name);
                let prev_layer = self.current_layer;
                let prev_len = self.layer_prefix.len();
                self.current_layer = id;
                self.layer_prefix.push(name);
                for _ in StyleSheetParser::new(input, self) {}
                self.layer_prefix.truncate(prev_len);
                self.current_layer = prev_layer;
            }
            At::Font => {
                let mut face = Face::default();
                for _ in RuleBodyParser::new(input, &mut face) {}
                if let Some(family) = face.family {
                    self.items.push(Item::Font(FontFace {
                        family,
                        sources: face.sources,
                        weight: face.weight,
                        style: face.style,
                        base: self.base.to_owned(),
                    }));
                }
            }
            At::Unsupported(name) => {
                rest(input);
                self.items.push(Item::Unsupported(name));
            }
            At::Import(_) | At::Media(false) | At::Supports(false) | At::Ignored => rest(input),
        }
        Ok(())
    }
}

impl<'i> QualifiedRuleParser<'i> for Reader<'_> {
    type Prelude = Vec<Selector>;
    type QualifiedRule = ();
    type Error = ();

    fn parse_prelude(&mut self, input: &mut Parser<'i>) -> Parsed<Vec<Selector>> {
        input.parse_comma_separated(selector)
    }

    fn parse_block(
        &mut self,
        selectors: Vec<Selector>,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Parsed<()> {
        let mut nest = Nest {
            parent: Rc::from(selectors),
            base: self.base,
            view: self.view,
            layer: self.current_layer,
            containers: &self.containers,
            items: &mut self.items,
            depth: 0,
            pending: Vec::new(),
        };
        nest.read(input);
        Ok(())
    }
}

const MAX_NEST_DEPTH: usize = 16;

struct Nest<'a> {
    parent: Rc<[Selector]>,
    base: &'a str,
    view: (f64, f64),
    layer: u32,
    containers: &'a [(Option<String>, String)],
    items: &'a mut Vec<Item>,
    depth: usize,
    pending: Vec<Declaration>,
}

impl Nest<'_> {
    fn read(&mut self, input: &mut Parser) {
        for _ in RuleBodyParser::new(input, self) {}
        self.flush();
    }

    fn recurse(
        &mut self,
        parent: Rc<[Selector]>,
        containers: &[(Option<String>, String)],
        input: &mut Parser,
    ) {
        let mut nested = Nest {
            parent,
            base: self.base,
            view: self.view,
            layer: self.layer,
            containers,
            items: self.items,
            depth: self.depth + 1,
            pending: Vec::new(),
        };
        nested.read(input);
    }

    fn flush(&mut self) {
        if !self.pending.is_empty() {
            self.items.push(Item::Rule(Rule {
                selectors: self.parent.to_vec(),
                declarations: std::mem::take(&mut self.pending),
                origin: 1,
                layer: self.layer,
                containers: self.containers.to_vec(),
            }));
        }
    }
}

impl<'i> DeclarationParser<'i> for Nest<'_> {
    type Declaration = ();
    type Error = ();

    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        state: &ParserState,
    ) -> Parsed<()> {
        let mut body = Body { base: self.base };
        self.pending.extend(body.parse_value(name, input, state)?);
        Ok(())
    }
}

impl<'i> QualifiedRuleParser<'i> for Nest<'_> {
    type Prelude = Vec<Selector>;
    type QualifiedRule = ();
    type Error = ();

    fn parse_prelude(&mut self, input: &mut Parser<'i>) -> Parsed<Vec<Selector>> {
        if self.depth >= MAX_NEST_DEPTH {
            return Err(input.new_error_for_next_token());
        }
        let parent = &self.parent;
        input.parse_comma_separated(|input| nested_selector(input, parent))
    }

    fn parse_block(
        &mut self,
        selectors: Vec<Selector>,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Parsed<()> {
        self.flush();
        self.recurse(Rc::from(selectors), self.containers, input);
        Ok(())
    }
}

impl<'i> AtRuleParser<'i> for Nest<'_> {
    type Prelude = At;
    type AtRule = ();
    type Error = ();

    fn parse_prelude(&mut self, name: CowRcStr<'i>, input: &mut Parser<'i>) -> Parsed<At> {
        let name = name.to_ascii_lowercase();
        Ok(match name.as_str() {
            "media" => At::Media(media(input, self.view)),
            "supports" => At::Supports(supports(input)),
            "container" => {
                let (name, query) = container_prelude(input)?;
                At::Container(name, query)
            }
            "layer" | "scope" => {
                rest(input);
                At::Unsupported(name)
            }
            _ => return Err(input.new_error_for_next_token()),
        })
    }

    fn rule_without_block(&mut self, prelude: At, _: &ParserState) -> Result<(), ()> {
        if let At::Unsupported(name) = prelude {
            self.items.push(Item::Unsupported(name));
        }
        Ok(())
    }

    fn parse_block(&mut self, prelude: At, _: &ParserState, input: &mut Parser<'i>) -> Parsed<()> {
        match prelude {
            At::Media(true) | At::Supports(true) => {
                self.flush();
                self.recurse(Rc::clone(&self.parent), self.containers, input);
            }
            At::Container(name, query) => {
                self.flush();
                let mut nested = self.containers.to_vec();
                nested.push((name, query));
                self.recurse(Rc::clone(&self.parent), &nested, input);
            }
            At::Unsupported(name) => {
                rest(input);
                self.items.push(Item::Unsupported(name));
            }
            _ => rest(input),
        }
        Ok(())
    }
}

impl RuleBodyItemParser<'_, (), ()> for Nest<'_> {
    fn parse_declarations(&self) -> bool {
        true
    }

    fn parse_qualified(&self) -> bool {
        true
    }
}

fn rest(input: &mut Parser) {
    while input.next().is_ok() {}
}

fn layer_name(input: &mut Parser) -> Parsed<String> {
    let mut name = input.expect_ident()?.as_ref().to_owned();
    while input.try_parse(|input| input.expect_delim('.')).is_ok() {
        name.push('.');
        name.push_str(input.expect_ident()?.as_ref());
    }
    Ok(name)
}

fn supports(input: &mut Parser) -> bool {
    let ok = supports_condition(input);
    rest(input);
    ok.unwrap_or(false)
}

fn supports_condition(input: &mut Parser) -> Parsed<bool> {
    input.skip_whitespace();
    if input
        .try_parse(|input| input.expect_ident_matching("not"))
        .is_ok()
    {
        return Ok(!supports_in_parens(input)?);
    }
    let mut result = supports_in_parens(input)?;
    input.skip_whitespace();
    if input
        .try_parse(|input| input.expect_ident_matching("and"))
        .is_ok()
    {
        loop {
            result &= supports_in_parens(input)?;
            input.skip_whitespace();
            if input
                .try_parse(|input| input.expect_ident_matching("and"))
                .is_err()
            {
                break;
            }
        }
    } else if input
        .try_parse(|input| input.expect_ident_matching("or"))
        .is_ok()
    {
        loop {
            result |= supports_in_parens(input)?;
            input.skip_whitespace();
            if input
                .try_parse(|input| input.expect_ident_matching("or"))
                .is_err()
            {
                break;
            }
        }
    }
    Ok(result)
}

fn supports_in_parens(input: &mut Parser) -> Parsed<bool> {
    input.skip_whitespace();
    if let Ok(name) = input.try_parse(|input| input.expect_function().cloned()) {
        if name.eq_ignore_ascii_case("selector") {
            return input.parse_nested_block(|input| {
                Ok(selector(input).is_ok_and(|sel| sel.unsupported.is_none()))
            });
        }
        let _ = input.parse_nested_block(|input| {
            rest(input);
            Ok::<_, ParseError<()>>(())
        });
        return Ok(false);
    }
    input.expect_parenthesis_block()?;
    input.parse_nested_block(|input| {
        input.skip_whitespace();
        let state = input.state();
        if let Ok(nested) = input.try_parse(supports_condition)
            && input.is_exhausted()
        {
            return Ok(nested);
        }
        input.reset(&state);
        let start = input.position();
        rest(input);
        let text = input.slice_from(start);
        let decls = declarations(text);
        Ok(!decls.is_empty()
            && decls
                .iter()
                .all(|one| !matches!(one.action, Action::Unsupported(_))))
    })
}

fn container_prelude(input: &mut Parser) -> Parsed<(Option<String>, String)> {
    input.skip_whitespace();
    let name = input
        .try_parse(|input| {
            let ident = input.expect_ident_cloned()?;
            if ident.eq_ignore_ascii_case("not")
                || ident.eq_ignore_ascii_case("and")
                || ident.eq_ignore_ascii_case("or")
            {
                return Err(input.new_error_for_next_token());
            }
            Ok::<_, ParseError<()>>(ident.as_ref().to_owned())
        })
        .ok();
    input.skip_whitespace();
    let start = input.position();
    rest(input);
    let query = input.slice_from(start).trim().to_owned();
    if query.is_empty() {
        return Err(input.new_error_for_next_token());
    }
    Ok((name, query))
}

/// Whether a `@container` condition matches a container's content `(width, height)`.
pub fn matches_container(
    query: &str,
    size: (f64, f64),
    vertical: bool,
    size_contained: bool,
) -> bool {
    let mut input = Parser::new(query);
    container_condition(&mut input, size, vertical, size_contained)
        .is_ok_and(|matched| matched && input.is_exhausted())
}

fn container_condition(
    input: &mut Parser,
    size: (f64, f64),
    vertical: bool,
    size_contained: bool,
) -> Parsed<bool> {
    input.skip_whitespace();
    if input
        .try_parse(|input| input.expect_ident_matching("not"))
        .is_ok()
    {
        return Ok(!container_in_parens(input, size, vertical, size_contained)?);
    }
    let mut result = container_in_parens(input, size, vertical, size_contained)?;
    input.skip_whitespace();
    if input
        .try_parse(|input| input.expect_ident_matching("and"))
        .is_ok()
    {
        loop {
            result &= container_in_parens(input, size, vertical, size_contained)?;
            input.skip_whitespace();
            if input
                .try_parse(|input| input.expect_ident_matching("and"))
                .is_err()
            {
                break;
            }
        }
    } else if input
        .try_parse(|input| input.expect_ident_matching("or"))
        .is_ok()
    {
        loop {
            result |= container_in_parens(input, size, vertical, size_contained)?;
            input.skip_whitespace();
            if input
                .try_parse(|input| input.expect_ident_matching("or"))
                .is_err()
            {
                break;
            }
        }
    }
    Ok(result)
}

fn container_in_parens(
    input: &mut Parser,
    size: (f64, f64),
    vertical: bool,
    size_contained: bool,
) -> Parsed<bool> {
    input.skip_whitespace();
    input.expect_parenthesis_block()?;
    input.parse_nested_block(|input| {
        input.skip_whitespace();
        let state = input.state();
        if let Ok(nested) =
            input.try_parse(|input| container_condition(input, size, vertical, size_contained))
            && input.is_exhausted()
        {
            return Ok(nested);
        }
        input.reset(&state);
        container_feature(input, size, vertical, size_contained)
    })
}

fn container_feature(
    input: &mut Parser,
    (width, height): (f64, f64),
    vertical: bool,
    size_contained: bool,
) -> Parsed<bool> {
    let name = input.expect_ident()?.to_ascii_lowercase();
    let (inline, block) = if vertical {
        (height, width)
    } else {
        (width, height)
    };
    let axis = |axis: &str| match axis {
        "width" => Some(width),
        "inline-size" => Some(inline),
        "height" if size_contained => Some(height),
        "block-size" if size_contained => Some(block),
        _ => None,
    };
    if input.is_exhausted() {
        return Ok(axis(&name).is_some_and(|value| value > 0.0));
    }
    if input.try_parse(|input| input.expect_colon()).is_ok() {
        if name == "orientation" {
            if !size_contained {
                return Ok(false);
            }
            let word = input.expect_ident()?.to_ascii_lowercase();
            return Ok(match word.as_str() {
                "portrait" => height >= width,
                "landscape" => width > height,
                _ => false,
            });
        }
        let value = container_length(input)?;
        // `cssparser` returns percentages as `f32`, so `80%` of `250px` is `200.000003`.
        let eps = 1e-4;
        let matched = match name.as_str() {
            "width" => (width - value).abs() <= eps,
            "min-width" => width >= value - eps,
            "max-width" => width <= value + eps,
            "inline-size" => (inline - value).abs() <= eps,
            "min-inline-size" => inline >= value - eps,
            "max-inline-size" => inline <= value + eps,
            "height" => size_contained && (height - value).abs() <= eps,
            "min-height" => size_contained && height >= value - eps,
            "max-height" => size_contained && height <= value + eps,
            "block-size" => size_contained && (block - value).abs() <= eps,
            "min-block-size" => size_contained && block >= value - eps,
            "max-block-size" => size_contained && block <= value + eps,
            _ => return Err(input.new_error_for_next_token()),
        };
        return Ok(matched);
    }
    let Some(actual) = axis(&name) else {
        return Err(input.new_error_for_next_token());
    };
    let op = match input.next()? {
        Token::Delim('>') => {
            if input.try_parse(|input| input.expect_delim('=')).is_ok() {
                ">="
            } else {
                ">"
            }
        }
        Token::Delim('<') => {
            if input.try_parse(|input| input.expect_delim('=')).is_ok() {
                "<="
            } else {
                "<"
            }
        }
        Token::Delim('=') => "=",
        _ => return Err(input.new_error_for_next_token()),
    };
    let value = container_length(input)?;
    Ok(match op {
        ">" => actual > value,
        ">=" => actual >= value,
        "<" => actual < value,
        "<=" => actual <= value,
        "=" => actual == value,
        _ => unreachable!(),
    })
}

fn container_names(input: &mut Parser) -> Parsed<Option<Rc<str>>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(None);
    }
    let mut names = Vec::new();
    while let Ok(ident) = input.try_parse(|input| input.expect_ident_cloned()) {
        if ["none", "and", "or", "not"]
            .iter()
            .any(|word| ident.eq_ignore_ascii_case(word))
        {
            return Err(input.new_error_for_next_token());
        }
        names.push(ident.as_ref().to_owned());
    }
    if names.is_empty() {
        return Err(input.new_error_for_next_token());
    }
    Ok(Some(Rc::from(names.join(" "))))
}

fn container_length(input: &mut Parser) -> Parsed<f64> {
    let length = length(input)?;
    match length.unit {
        Unit::Px => Ok(length.value),
        Unit::Em | Unit::Rem => Ok(length.value * crate::style::MEDIUM),
        _ => Err(input.new_error_for_next_token()),
    }
}

/// Whether a media query fits a page that is shown on a screen, in light colors.
fn media(input: &mut Parser, view: (f64, f64)) -> bool {
    if input.is_exhausted() {
        return true;
    }
    let fits = input.parse_comma_separated_ignoring_errors(|input| {
        let fits = query(input, view);
        // One that is not understood is for no page.
        if fits.is_err() {
            rest(input);
        }
        Ok::<_, ParseError<()>>(fits.unwrap_or(false))
    });
    fits.contains(&true)
}

fn query(input: &mut Parser, view: (f64, f64)) -> Parsed<bool> {
    let not = input
        .try_parse(|input| input.expect_ident_matching("not"))
        .is_ok();
    let _ = input.try_parse(|input| input.expect_ident_matching("only"));
    let mut fits = match input.try_parse(|input| input.expect_ident_cloned()) {
        Ok(kind) => {
            let screen = ["all", "screen"];
            let fits = screen.iter().any(|one| kind.eq_ignore_ascii_case(one));
            if !input.is_exhausted() {
                input.expect_ident_matching("and")?;
            }
            fits
        }
        Err(_) => true,
    };
    while !input.is_exhausted() {
        input.expect_parenthesis_block()?;
        fits &= input.parse_nested_block(|input| feature(input, view))?;
        if !input.is_exhausted() {
            input.expect_ident_matching("and")?;
        }
    }
    Ok(fits != not)
}

fn feature(input: &mut Parser, (width, height): (f64, f64)) -> Parsed<bool> {
    let name = input.expect_ident()?.to_ascii_lowercase();
    if input.is_exhausted() {
        return Ok(matches!(name.as_str(), "width" | "height" | "color"));
    }
    input.expect_colon()?;
    match name.as_str() {
        "orientation" | "prefers-color-scheme" => {
            let word = input.expect_ident()?.to_ascii_lowercase();
            Ok(match word.as_str() {
                "light" => true,
                "portrait" => height >= width,
                "landscape" => width > height,
                _ => false,
            })
        }
        _ => {
            let length = length(input)?;
            // In the size of text that is there without a rule.
            let value = match length.unit {
                Unit::Px => length.value,
                Unit::Em | Unit::Rem => length.value * crate::style::MEDIUM,
                _ => return Err(input.new_error_for_next_token()),
            };
            Ok(match name.as_str() {
                "width" => width == value,
                "min-width" => width >= value,
                "max-width" => width <= value,
                "height" => height == value,
                "min-height" => height >= value,
                "max-height" => height <= value,
                _ => return Err(input.new_error_for_next_token()),
            })
        }
    }
}

/// What is between the braces of `@font-face`.
struct Face {
    family: Option<String>,
    sources: Vec<Source>,
    weight: (u16, u16),
    style: FontStyle,
}

impl Default for Face {
    fn default() -> Self {
        Self {
            family: None,
            sources: Vec::new(),
            weight: (400, 400),
            style: FontStyle::Normal,
        }
    }
}

impl<'i> DeclarationParser<'i> for Face {
    type Declaration = ();
    type Error = ();

    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _: &ParserState,
    ) -> Parsed<()> {
        match name.to_ascii_lowercase().as_str() {
            "font-family" => self.family = Some(family(input)?),
            "font-weight" => {
                let first = absolute_weight(input)?;
                let second = input.try_parse(absolute_weight).unwrap_or(first);
                self.weight = (first.min(second), first.max(second));
            }
            "font-style" => self.style = word(input, FontStyle::parse)?,
            "src" => {
                let sources = input.parse_comma_separated(|input| {
                    let source = match input.try_parse(|input| input.expect_url()) {
                        Ok(url) => Source::Url(url.as_ref().to_owned()),
                        Err(_) => {
                            input.expect_function_matching("local")?;
                            Source::Local(input.parse_nested_block(family)?)
                        }
                    };
                    // Such as `format("opentype")`. What the file has in it says that too.
                    rest(input);
                    Ok(source)
                })?;
                self.sources = sources;
            }
            _ => rest(input),
        }
        Ok(())
    }
}

/// What is between the braces of a rule.
struct Body<'a> {
    base: &'a str,
}

/// Neither has rules inside of its braces.
macro_rules! only_declarations {
    ($($name:ident $(<$lt:lifetime>)? => $item:ty;)+) => {$(
        impl<$($lt)?> AtRuleParser<'_> for $name$(<$lt>)? {
            type Prelude = ();
            type AtRule = $item;
            type Error = ();
        }

        impl<$($lt)?> QualifiedRuleParser<'_> for $name$(<$lt>)? {
            type Prelude = ();
            type QualifiedRule = $item;
            type Error = ();
        }

        impl<$($lt)?> RuleBodyItemParser<'_, $item, ()> for $name$(<$lt>)? {
            fn parse_declarations(&self) -> bool {
                true
            }

            fn parse_qualified(&self) -> bool {
                false
            }
        }
    )+};
}

only_declarations! {
    Face => ();
    Body<'a> => Vec<Declaration>;
}

impl<'i> DeclarationParser<'i> for Body<'_> {
    type Declaration = Vec<Declaration>;
    type Error = ();

    fn parse_value(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
        _: &ParserState,
    ) -> Parsed<Vec<Declaration>> {
        let start = input.position();
        let state = input.state();
        rest(input);
        let (text, important) = split_important(input.slice_from(start).trim());
        let whole = |name: &str, action| {
            vec![Declaration {
                name: name.to_owned(),
                action,
                important,
                flows: false,
            }]
        };
        if name.starts_with("--") {
            return Ok(whole(&name, Action::Named(text.to_owned())));
        }
        match crate::vars::has_name(text) {
            Some(true) => return Ok(whole(&name, Action::Later(text.to_owned()))),
            Some(false) => input.reset(&state),
            None => return Err(input.new_error_for_next_token()),
        }

        let name = name.to_ascii_lowercase();
        let name = match name
            .strip_prefix("-webkit-")
            .or(name.strip_prefix("-epub-"))
        {
            // Its old names.
            Some("text-combine" | "text-combine-horizontal") => "text-combine-upright",
            // It is not the same.
            Some("border-image") => "-webkit-border-image",
            Some(plain) if PREFIXED.contains(&plain) => plain,
            // Of another browser.
            _ if name.starts_with('-') => {
                rest(input);
                return Ok(Vec::new());
            }
            _ if name == "word-wrap" => "overflow-wrap",
            _ if name == "grid-gap" => "gap",
            _ if name == "grid-row-gap" => "row-gap",
            _ if name == "grid-column-gap" => "column-gap",
            _ => name.as_str(),
        };
        let flowing = flowing(name);
        let flows = flowing.is_some();
        let (name, end) = flowing.unwrap_or_else(|| (name.to_owned(), None));
        let name = name.as_str();

        let start = input.position();
        let found = input.try_parse(|input| {
            let actions = input.parse_until_before(Delimiter::Bang, |input| {
                let state = input.state();
                let mut all = value(name, input, self.base)?;
                if let Some(end) = &end {
                    // One value is for both sides.
                    if input.is_exhausted() {
                        input.reset(&state);
                    }
                    all.extend(value(end, input, self.base)?);
                }
                Ok(all)
            })?;
            let important = input.try_parse(parse_important).is_ok();
            input.expect_exhausted()?;
            Ok::<_, ParseError<()>>((actions, important))
        });
        let (actions, important) = match found {
            Ok(found) => found,
            Err(error) => {
                rest(input);
                let text = input.slice_from(start).trim().to_owned();
                let (text, important) = split_important(&text);
                match later(name, text) {
                    Some(action) => (vec![(name.to_owned(), action)], important),
                    None => return Err(error),
                }
            }
        };
        let all = actions.into_iter().map(|(name, action)| Declaration {
            name,
            action,
            important,
            flows,
        });
        Ok(all.collect())
    }
}

fn split_important(text: &str) -> (&str, bool) {
    match text.rsplit_once('!') {
        Some((before, word)) if word.trim().eq_ignore_ascii_case("important") => {
            (before.trim(), true)
        }
        _ => (text, false),
    }
}

/// What a value that was not understood is: valid for a browser, or a mistake in the book.
fn later(name: &str, text: &str) -> Option<Action> {
    let lower = text.to_ascii_lowercase();
    let unsupported = || Some(Action::Unsupported(text.to_owned()));
    if let Some((_, nothing)) = UNSUPPORTED.iter().find(|(one, _)| *one == name) {
        // An element around with something that is not drawn has failed already.
        let wide = ["inherit", "initial", "unset", "revert", "revert-layer"];
        let wide = wide.contains(&lower.as_str());
        return match lower.as_str() {
            "" => None,
            _ if wide || nothing.contains(&lower.as_str()) => Some(Action::Nothing),
            _ => unsupported(),
        };
    }
    let known = Property::find(name).is_some() || !longhands(name).is_empty();
    if !known {
        return None;
    }
    let functions = [
        // Such as `rgb(from red r g b)`.
        "(from ",
        // These only take numbers and angles so far.
        "abs(",
        "hypot(",
        "mod(",
        "rem(",
        "round(",
        "sign(",
        "tan2(",
        "gradient(",
        "matrix3d(",
        "perspective(",
        "url(",
    ];
    // The other color is only known for an element.
    let is_mixed = ["color-mix(", "contrast-color(", "light-dark("];
    let is_mixed = is_mixed.iter().any(|one| lower.contains(one)) && lower.contains("currentcolor");
    if is_mixed || functions.iter().any(|one| lower.contains(one)) || lower.starts_with("revert") {
        return unsupported();
    }
    // The same as for lengths, but not read there yet.
    let is_number = matches!(
        name,
        "font-weight"
            | "column-count"
            | "order"
            | "orphans"
            | "rotate"
            | "scale"
            | "transform"
            | "translate"
            | "widows"
            | "z-index"
    ) || name.starts_with("counter-")
        || ["grid-row", "grid-column", "grid-area"]
            .iter()
            .any(|one| name.starts_with(one))
        || name.ends_with("color")
        || lower.contains("rgb");
    if is_number
        && ["calc(", "clamp(", "max(", "min("]
            .iter()
            .any(|one| lower.contains(one))
    {
        return unsupported();
    }
    let mut words = lower.split_ascii_whitespace();
    let has = |words: &[&str]| lower.split_ascii_whitespace().any(|w| words.contains(&w));
    let valid = match name {
        "filter" => !lower.is_empty(),
        "display" => words.all(|word| {
            // The last two are what `flex` was before it had its name.
            let parts = [
                "block",
                "flow",
                "flow-root",
                "inline",
                "list-item",
                "-webkit-box",
                "-webkit-inline-box",
            ];
            word.starts_with("ruby") || {
                let word = word.strip_prefix("inline-").unwrap_or(word);
                word == "table" || parts.contains(&word)
            }
        }),
        "content" => ["counter(", "counters("]
            .iter()
            .any(|one| lower.contains(one)),
        "counter-reset" => lower.contains("reversed("),
        "align-items" | "align-self" | "justify-items" | "justify-self" | "place-items"
        | "place-self" => has(&["last", "anchor-center"]),
        "grid" | "grid-template" | "grid-template-columns" | "grid-template-rows" => {
            has(&["masonry", "subgrid"])
        }
        "font" => has(&["caption", "icon", "menu", "status-bar"]),
        "font-variant" | "font-variant-caps" => words.next().is_some(),
        "transform-origin" => words.count() == 3,
        "clip-path" | "shape-outside" => {
            let forms = ["path(", "shape(", "url("];
            forms.iter().any(|one| lower.contains(one))
                || has(&["margin-box", "border-box", "padding-box", "content-box"])
        }
        // A text of its own at the end, or something at the start too.
        "text-overflow" => !lower.is_empty(),
        "word-break" => has(&["auto-phrase"]),
        "list-style-type" | "list-style" => words.next().is_some(),
        _ => false,
    };
    if valid { unsupported() } else { None }
}

/// The property that is the same as one with `block` or `inline` if the text is horizontal, such as
/// `margin-top` for `margin-block-start`, and a second one if it is for both sides.
fn flowing(name: &str) -> Option<(String, Option<String>)> {
    let corner = match name {
        "border-start-start-radius" => Some("border-top-left-radius"),
        "border-start-end-radius" => Some("border-top-right-radius"),
        "border-end-start-radius" => Some("border-bottom-left-radius"),
        "border-end-end-radius" => Some("border-bottom-right-radius"),
        _ => None,
    };
    if let Some(corner) = corner {
        return Some((corner.to_owned(), None));
    }
    if let Some(size) = name.strip_suffix("inline-size") {
        return Some((format!("{size}width"), None));
    }
    if let Some(size) = name.strip_suffix("block-size") {
        return Some((format!("{size}height"), None));
    }
    let (before, after) = name.split_once('-')?;
    if !matches!(before, "border" | "inset" | "margin" | "padding") {
        return None;
    }
    let (first, second, after) = match after.strip_prefix("block") {
        Some(after) => ("top", "bottom", after),
        None => ("left", "right", after.strip_prefix("inline")?),
    };
    let one = |side: &str, after: &str| match before {
        "inset" => format!("{side}{after}"),
        _ => format!("{before}-{side}{after}"),
    };
    Some(if let Some(after) = after.strip_prefix("-start") {
        (one(first, after), None)
    } else if let Some(after) = after.strip_prefix("-end") {
        (one(second, after), None)
    } else {
        (one(first, after), Some(one(second, after)))
    })
}

/// The properties that one is short for, which all take the same kind of value.
fn longhands(name: &str) -> Vec<String> {
    let sides = |before: &str, after: &str| {
        let one = |side| format!("{before}-{side}{after}");
        SIDES.map(one).to_vec()
    };
    match name {
        "margin" | "padding" => sides(name, ""),
        "font-variant" => vec![
            "font-variant-caps".into(),
            "font-variant-ligatures".into(),
            "font-variant-numeric".into(),
            "font-variant-east-asian".into(),
            "font-variant-position".into(),
        ],
        "inset" => SIDES.map(str::to_owned).to_vec(),
        "border-width" => sides("border", "-width"),
        "border-style" => sides("border", "-style"),
        "border-color" => sides("border", "-color"),
        "border" => [
            sides("border", "-width"),
            sides("border", "-style"),
            sides("border", "-color"),
            vec!["border-image-source".into()],
        ]
        .concat(),
        "border-image" | "-webkit-border-image" => ["source", "slice", "width", "outset", "repeat"]
            .map(|part| format!("border-image-{part}"))
            .to_vec(),
        "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let one = |part| format!("{name}-{part}");
            ["width", "style", "color"].map(one).to_vec()
        }
        "outline" => ["width", "style", "color"]
            .map(|part| format!("outline-{part}"))
            .to_vec(),
        "border-radius" => ["top-left", "top-right", "bottom-right", "bottom-left"]
            .map(|corner| format!("border-{corner}-radius"))
            .to_vec(),
        "background" => [
            "color", "image", "size", "position", "repeat", "clip", "origin",
        ]
        .map(|part| format!("background-{part}"))
        .to_vec(),
        "list-style" => ["list-style-type", "list-style-position", "list-style-image"]
            .map(str::to_owned)
            .to_vec(),
        "text-decoration" => ["line", "style", "color", "thickness"]
            .map(|part| format!("text-decoration-{part}"))
            .to_vec(),
        "text-emphasis" => vec!["text-emphasis-style".into(), "text-emphasis-color".into()],
        "text-wrap" => vec!["text-wrap-mode".into(), "text-wrap-style".into()],
        "text-stroke" => vec!["text-stroke-width".into(), "text-stroke-color".into()],
        "font" => [
            "font-style",
            "font-variant-caps",
            "font-weight",
            "font-size",
            "line-height",
            "font-family",
        ]
        .map(str::to_owned)
        .to_vec(),
        "columns" => vec!["column-width".into(), "column-count".into()],
        "column-rule" => ["width", "style", "color"]
            .map(|part| format!("column-rule-{part}"))
            .to_vec(),
        _ if let Some((_, of)) = old_break(name) => vec![of.to_owned()],
        _ => boxes::longhands(name)
            .iter()
            .map(|&one| one.to_owned())
            .collect(),
    }
}

/// The properties that a declaration sets, by the names of the longer ones.
/// An old property that only is about pages or columns, and the one that is for both.
fn old_break(name: &str) -> Option<(bool, &str)> {
    let (is_column, name) = match name.strip_prefix("page-") {
        Some(name) => (false, name),
        None => (true, name.strip_prefix("column-")?),
    };
    let is_break = ["break-before", "break-after", "break-inside"].contains(&name);
    is_break.then_some((is_column, name))
}

fn value(name: &str, input: &mut Parser, base: &str) -> Parsed<Vec<(String, Action)>> {
    let all = longhands(name);
    let names = if all.is_empty() {
        vec![name.to_owned()]
    } else {
        all
    };
    let wide = input.try_parse(|input| {
        let word = input.expect_ident()?.to_ascii_lowercase();
        Ok(match word.as_str() {
            "inherit" => Wide::Inherit,
            "initial" => Wide::Initial,
            "unset" => Wide::Unset,
            "revert" => Wide::Revert,
            // Text only goes from the left to the right, so its start is the same everywhere.
            "match-parent" if name == "text-align" => Wide::Inherit,
            _ => return Err(input.new_error_for_next_token::<()>()),
        })
    });
    if let Ok(wide) = wide {
        let one = |name: String| {
            let action = match Property::find(&name) {
                Some(property) => Action::Wide(property, wide),
                None if wide == Wide::Inherit => return None,
                None => Action::Nothing,
            };
            Some((name, action))
        };
        let found: Vec<_> = names.into_iter().filter_map(one).collect();
        return match found.is_empty() {
            true => Err(input.new_error_for_next_token()),
            false => Ok(found),
        };
    }

    let one = |set: Set| (set.property().name().to_owned(), Action::Set(set));
    if let Some(all) = boxes::shorthand(name, input) {
        return all.map(|all| all.into_iter().map(one).collect());
    }
    match name {
        "margin" => {
            let all = four(input, auto)?;
            let sides = [
                Set::MarginTop as fn(_) -> _,
                Set::MarginRight,
                Set::MarginBottom,
                Set::MarginLeft,
            ];
            Ok(sides.iter().zip(all).map(|(set, v)| one(set(v))).collect())
        }
        "inset" => {
            let all = four(input, auto)?;
            let sides = [Set::Top as fn(_) -> _, Set::Right, Set::Bottom, Set::Left];
            Ok(sides.iter().zip(all).map(|(set, v)| one(set(v))).collect())
        }
        "padding" => {
            let all = four(input, not_negative)?;
            let sides = [
                Set::PaddingTop as fn(_) -> _,
                Set::PaddingRight,
                Set::PaddingBottom,
                Set::PaddingLeft,
            ];
            Ok(sides.iter().zip(all).map(|(set, v)| one(set(v))).collect())
        }
        "border-width" => Ok(border_widths(four(input, border_width)?).map(one).to_vec()),
        "border-style" => {
            let all = four(input, |input| word(input, BorderStyle::parse))?;
            Ok(border_styles(all).map(one).to_vec())
        }
        "border-color" => Ok(border_colors(four(input, color)?).map(one).to_vec()),
        "border" | "border-top" | "border-right" | "border-bottom" | "border-left" => {
            let (mut wide, mut style, mut shade) = (None, None, None);
            while !input.is_exhausted() {
                if wide.is_none()
                    && let Ok(found) = input.try_parse(border_width)
                {
                    wide = Some(found);
                } else if style.is_none()
                    && let Ok(found) = input.try_parse(|input| word(input, BorderStyle::parse))
                {
                    style = Some(found);
                } else if shade.is_none()
                    && let Ok(found) = input.try_parse(color)
                {
                    shade = Some(found);
                } else {
                    break;
                }
            }
            if (wide, style, shade) == (None, None, None) {
                return Err(input.new_error_for_next_token());
            }
            let all = border_widths([wide.unwrap_or(px(3.0)); 4])
                .into_iter()
                .chain(border_styles([style.unwrap_or(BorderStyle::None); 4]))
                .chain(border_colors([shade.unwrap_or(Color::Current); 4]))
                .chain([Set::BorderImageSource(None)])
                .map(one);
            // The names say which side it is.
            Ok(all.filter(|(name, _)| names.contains(name)).collect())
        }
        "border-image" | "-webkit-border-image" => {
            let (mut source, mut sizes, mut repeat) = (None, None, None);
            while !input.is_exhausted() {
                if source.is_none()
                    && let Ok(found) = input.try_parse(|input| none_or_image(input, base))
                {
                    source = Some(found);
                } else if repeat.is_none()
                    && let Ok(found) = input.try_parse(image_repeat)
                {
                    repeat = Some(found);
                } else if sizes.is_none() {
                    sizes = Some(image_sizes(input)?);
                } else {
                    return Err(input.new_error_for_next_token());
                }
            }
            if source.is_none() && sizes.is_none() && repeat.is_none() {
                return Err(input.new_error_for_next_token());
            }
            let (slice, width, outset) = sizes.unwrap_or_default();
            // The middle is always there with the prefix.
            let slice = ImageSlice {
                fill: slice.fill || name != "border-image",
                ..slice
            };
            let all = [
                Set::BorderImageSource(source.flatten().map(Box::new)),
                Set::BorderImageSlice(Some(Box::new(slice))),
                Set::BorderImageWidth(width.map(Box::new)),
                Set::BorderImageOutset(outset.map(Box::new)),
                Set::BorderImageRepeat(repeat.unwrap_or([Repeat::Once; 2])),
            ];
            Ok(all.map(one).to_vec())
        }
        "columns" => {
            let (mut width, mut count) = (None, None);
            while !input.is_exhausted() {
                // `auto` is for the one that is not there.
                if input
                    .try_parse(|input| input.expect_ident_matching("auto"))
                    .is_ok()
                {
                    continue;
                } else if count.is_none()
                    && let Ok(found) = input.try_parse(column_count)
                {
                    count = Some(found);
                } else if width.is_none() {
                    width = Some(not_negative(input)?);
                } else {
                    return Err(input.new_error_for_next_token());
                }
            }
            Ok(vec![
                one(Set::ColumnWidth(width)),
                one(Set::ColumnCount(count)),
            ])
        }
        "column-rule" => {
            let (mut wide, mut style, mut shade) = (None, None, None);
            while !input.is_exhausted() {
                if wide.is_none()
                    && let Ok(found) = input.try_parse(border_width)
                {
                    wide = Some(found);
                } else if style.is_none()
                    && let Ok(found) = input.try_parse(|input| word(input, BorderStyle::parse))
                {
                    style = Some(found);
                } else if shade.is_none() {
                    shade = Some(color(input)?);
                } else {
                    return Err(input.new_error_for_next_token());
                }
            }
            Ok(vec![
                one(Set::ColumnRuleWidth(wide.unwrap_or(px(3.0)))),
                one(Set::ColumnRuleStyle(style.unwrap_or(BorderStyle::None))),
                one(Set::ColumnRuleColor(shade.unwrap_or(Color::Current))),
            ])
        }
        _ if let Some((is_column, of)) = old_break(name) => {
            let found = word(input, |word| match (word, is_column) {
                ("always", true) => Some(Break::Column),
                ("always", false) => Some(Break::Page),
                ("avoid", true) => Some(Break::AvoidColumn),
                _ => Break::parse(word),
            })?;
            Ok(vec![one(match of {
                "break-before" => Set::BreakBefore(found),
                "break-after" => Set::BreakAfter(found),
                _ => Set::BreakInside(found),
            })])
        }
        "outline" => {
            let (mut wide, mut style, mut shade, mut auto) = (None, None, None, false);
            while !input.is_exhausted() {
                if wide.is_none()
                    && let Ok(found) = input.try_parse(border_width)
                {
                    wide = Some(found);
                } else if style.is_none()
                    && let Ok((found, is_auto)) = input.try_parse(|input| {
                        word(input, |w| match w {
                            "auto" => Some((BorderStyle::Solid, true)),
                            _ => BorderStyle::parse(w).map(|s| (s, false)),
                        })
                    })
                {
                    style = Some(found);
                    auto = is_auto;
                } else if shade.is_none()
                    && let Ok(found) = input.try_parse(color)
                {
                    shade = Some(found);
                } else {
                    return Err(input.new_error_for_next_token());
                }
            }
            if (wide, style, shade) == (None, None, None) {
                return Err(input.new_error_for_next_token());
            }
            Ok(vec![
                one(Set::OutlineWidth(wide.unwrap_or(px(if auto {
                    2.0
                } else {
                    3.0
                })))),
                one(Set::OutlineStyle(style.unwrap_or(BorderStyle::None))),
                one(Set::OutlineAuto(auto)),
                one(Set::OutlineColor(shade.unwrap_or(Color::Current))),
            ])
        }
        "aspect-ratio" => {
            let (ratio, is_auto) = aspect_ratio(input)?;
            Ok(vec![
                one(Set::AspectRatio(ratio)),
                one(Set::AspectRatioAuto(is_auto)),
            ])
        }
        "border-radius" => {
            let sizes = corners(input)?;
            let corners = [
                Set::TopLeft as fn(_) -> _,
                Set::TopRight,
                Set::BottomRight,
                Set::BottomLeft,
            ];
            let all = corners.iter().zip(sizes);
            Ok(all.map(|(set, size)| one(set(size))).collect())
        }
        "background" => {
            let mut shade = None;
            let mut images = Vec::new();
            let mut sizes = Vec::new();
            let mut positions = Vec::new();
            let mut repeats = Vec::new();
            let mut origin = BgBox::Padding;
            let mut clip = BgBox::Border;
            let layers = input.parse_comma_separated(|input| {
                let mut img = None;
                let mut pos = None;
                let mut sz = None;
                let mut rep = None;
                let mut boxes = Vec::new();
                while !input.is_exhausted() {
                    if shade.is_none()
                        && let Ok(found) = input.try_parse(color)
                    {
                        shade = Some(found);
                    } else if img.is_none()
                        && let Ok(found) = input.try_parse(|input| bg_image(input, base))
                    {
                        img = Some(Some(found));
                    } else if img.is_none()
                        && input
                            .try_parse(|input| input.expect_ident_matching("none"))
                            .is_ok()
                    {
                        img = Some(None);
                    } else if rep.is_none()
                        && let Ok(found) = input.try_parse(bg_repeat)
                    {
                        rep = Some(found);
                    } else if let Ok(found) = input.try_parse(|input| word(input, BgBox::parse)) {
                        boxes.push(found);
                    } else if let Ok(()) = input.try_parse(|input| {
                        word(input, |w| {
                            matches!(w, "scroll" | "fixed" | "local").then_some(())
                        })
                    }) {
                        // Static pages do not scroll.
                    } else if pos.is_none()
                        && let Ok(found) = input.try_parse(position)
                    {
                        pos = Some(found);
                        if input.try_parse(|input| input.expect_delim('/')).is_ok() {
                            sz = Some(bg_size(input)?);
                        }
                    } else if sz.is_none()
                        && input.try_parse(|input| input.expect_delim('/')).is_ok()
                    {
                        sz = Some(bg_size(input)?);
                    } else {
                        return Err(input.new_error_for_next_token());
                    }
                }
                if let Some(first) = boxes.first().copied() {
                    origin = first;
                    clip = boxes.get(1).copied().unwrap_or(first);
                }
                Ok((img.flatten(), pos, sz, rep))
            })?;
            for (img, pos, sz, rep) in layers {
                if let Some(img) = img {
                    images.push(img);
                    positions.push(pos.unwrap_or([px(0.0); 2]));
                    sizes.push(sz.unwrap_or(BgSize::Auto));
                    repeats.push(rep.unwrap_or([Repeat::Again; 2]));
                }
            }
            let shade = shade.unwrap_or(Color::Rgba([0; 4]));
            Ok(vec![
                one(Set::BackgroundColor(shade)),
                one(Set::BackgroundImage(Rc::new(images))),
                one(Set::BackgroundSize(Rc::new(sizes))),
                one(Set::BackgroundPosition(Rc::new(positions))),
                one(Set::BackgroundRepeat(Rc::new(repeats))),
                one(Set::BackgroundOrigin(origin)),
                one(Set::BackgroundClip(clip)),
            ])
        }
        "font" => font(input).map(|all| all.into_iter().map(one).collect()),
        "font-variant" => {
            let mut caps = Caps::Normal;
            let mut ligs: Vec<([u8; 4], u32)> = Vec::new();
            let mut nums: Vec<([u8; 4], u32)> = Vec::new();
            let mut east: Vec<([u8; 4], u32)> = Vec::new();
            let mut pos: Vec<([u8; 4], u32)> = Vec::new();
            let mut any = false;
            while !input.is_exhausted() {
                any = true;
                if input
                    .try_parse(|input| input.expect_ident_matching("normal"))
                    .is_ok()
                {
                    caps = Caps::Normal;
                    ligs.clear();
                    nums.clear();
                    east.clear();
                    pos.clear();
                } else if input
                    .try_parse(|input| input.expect_ident_matching("none"))
                    .is_ok()
                {
                    ligs.extend([
                        (*b"liga", 0),
                        (*b"clig", 0),
                        (*b"dlig", 0),
                        (*b"hlig", 0),
                        (*b"calt", 0),
                    ]);
                } else if let Ok(found) = input.try_parse(|input| word(input, Caps::parse)) {
                    caps = found;
                } else {
                    let word = input.expect_ident()?.to_ascii_lowercase();
                    match word.as_str() {
                        "common-ligatures" => ligs.extend([(*b"liga", 1), (*b"clig", 1)]),
                        "no-common-ligatures" => ligs.extend([(*b"liga", 0), (*b"clig", 0)]),
                        "discretionary-ligatures" => ligs.push((*b"dlig", 1)),
                        "no-discretionary-ligatures" => ligs.push((*b"dlig", 0)),
                        "historical-ligatures" => ligs.push((*b"hlig", 1)),
                        "no-historical-ligatures" => ligs.push((*b"hlig", 0)),
                        "contextual" => ligs.push((*b"calt", 1)),
                        "no-contextual" => ligs.push((*b"calt", 0)),
                        "sub" => pos = vec![(*b"subs", 1)],
                        "super" => pos = vec![(*b"sups", 1)],
                        other => {
                            if let Some(&(_, tag)) =
                                NUMERIC_TAGS.iter().find(|&&(name, _)| name == other)
                            {
                                nums.push((tag, 1));
                            } else if let Some(&(_, tag)) =
                                EAST_ASIAN_TAGS.iter().find(|&&(name, _)| name == other)
                            {
                                east.push((tag, 1));
                            } else {
                                return Err(input.new_error_for_next_token());
                            }
                        }
                    }
                }
            }
            if !any {
                return Err(input.new_error_for_next_token());
            }
            Ok(vec![
                one(Set::Caps(caps)),
                one(Set::FontVariantLigatures(Rc::from(ligs))),
                one(Set::FontVariantNumeric(Rc::from(nums))),
                one(Set::FontVariantEastAsian(Rc::from(east))),
                one(Set::FontVariantPosition(Rc::from(pos))),
            ])
        }
        "text-decoration" => {
            let (mut all, mut style, mut shade, mut thick) = (None, None, None, None);
            while !input.is_exhausted() {
                if all.is_none()
                    && let Ok(found) = input.try_parse(lines)
                {
                    all = Some(found);
                } else if style.is_none()
                    && let Ok(found) = input.try_parse(|input| word(input, LineStyle::parse))
                {
                    style = Some(found);
                } else if thick.is_none()
                    && let Ok(found) = input.try_parse(thickness)
                {
                    thick = Some(found);
                } else if shade.is_none() {
                    shade = Some(color(input)?);
                } else {
                    return Err(input.new_error_for_next_token());
                }
            }
            Ok(vec![
                one(Set::TextDecoration(all.unwrap_or_default())),
                one(Set::DecorationStyle(style.unwrap_or(LineStyle::Solid))),
                one(Set::DecorationColor(shade.unwrap_or(Color::Current))),
                one(Set::DecorationThickness(thick.unwrap_or(Thickness::Auto))),
            ])
        }
        "text-emphasis" => {
            let (mut style, mut shade) = (None, None);
            while !input.is_exhausted() {
                match input.try_parse(color) {
                    Ok(found) if shade.is_none() => shade = Some(found),
                    _ if style.is_none() => style = Some(emphasis(input)?),
                    _ => return Err(input.new_error_for_next_token()),
                }
            }
            let shade = shade.unwrap_or(Color::Current);
            Ok(vec![
                one(Set::EmphasisStyle(style.flatten())),
                one(Set::EmphasisColor(shade)),
            ])
        }
        "text-wrap" => {
            let (mut mode, mut style) = (None, None);
            while !input.is_exhausted() {
                if mode.is_none()
                    && let Ok(found) = input.try_parse(|input| word(input, TextWrapMode::parse))
                {
                    mode = Some(found);
                } else if style.is_none()
                    && let Ok(found) = input.try_parse(|input| word(input, TextWrapStyle::parse))
                {
                    style = Some(found);
                } else {
                    return Err(input.new_error_for_next_token());
                }
            }
            if (mode, style) == (None, None) {
                return Err(input.new_error_for_next_token());
            }
            Ok(vec![
                one(Set::TextWrapMode(mode.unwrap_or(TextWrapMode::Wrap))),
                one(Set::TextWrapStyle(style.unwrap_or(TextWrapStyle::Auto))),
            ])
        }
        "container" => {
            let names = container_names(input)?;
            let kind = if input.try_parse(|input| input.expect_delim('/')).is_ok() {
                word(input, ContainerType::parse)?
            } else {
                ContainerType::Normal
            };
            Ok(vec![
                one(Set::ContainerName(names)),
                one(Set::ContainerType(kind)),
            ])
        }
        "text-stroke" => {
            let (mut width, mut shade) = (None, None);
            while !input.is_exhausted() {
                if width.is_none()
                    && let Ok(found) = input.try_parse(border_width)
                {
                    width = Some(found);
                } else if shade.is_none()
                    && let Ok(found) = input.try_parse(color)
                {
                    shade = Some(found);
                } else {
                    return Err(input.new_error_for_next_token());
                }
            }
            if (width, shade) == (None, None) {
                return Err(input.new_error_for_next_token());
            }
            Ok(vec![
                one(Set::TextStrokeWidth(width.unwrap_or(px(0.0)))),
                one(Set::TextStrokeColor(shade.unwrap_or(Color::Current))),
            ])
        }
        "list-style-type" => {
            if let Ok(text) = input.try_parse(|input| input.expect_string_cloned()) {
                Ok(vec![one(Set::ListStyleText(Some(Rc::from(text.as_ref()))))])
            } else {
                Ok(vec![
                    one(Set::ListStyle(word(input, ListStyle::parse)?)),
                    one(Set::ListStyleText(None)),
                ])
            }
        }
        "list-style" => {
            let (mut style, mut text, mut place, mut image) = (None, None, None, None);
            while !input.is_exhausted() {
                // `none` is also what an image can be.
                if let Ok(found) = input.try_parse(|input| word(input, ListPlace::parse)) {
                    place = Some(found);
                } else if image.is_none()
                    && let Ok(found) = input.try_parse(|input| mark_image(input, base))
                {
                    image = Some(Some(found));
                } else if let Ok(found) = input.try_parse(|input| input.expect_string_cloned()) {
                    text = Some(Rc::from(found.as_ref()));
                } else {
                    let found = word(input, ListStyle::parse)?;
                    style = style.filter(|&one| one != ListStyle::None).or(Some(found));
                }
            }
            let style = one(Set::ListStyle(style.unwrap_or(ListStyle::Disc)));
            let text = one(Set::ListStyleText(text));
            let place = one(Set::ListPlace(place.unwrap_or(ListPlace::Outside)));
            let image = one(Set::ListStyleImage(image.flatten()));
            Ok(vec![style, text, place, image])
        }
        _ => Ok(vec![one(longhand(name, input, base)?)]),
    }
}

fn longhand(name: &str, input: &mut Parser, base: &str) -> Parsed<Set> {
    if let Some(set) = boxes::longhand(name, input) {
        return set;
    }
    Ok(match name {
        "display" => Set::Display(display(input)?),
        "border-collapse" => Set::BorderCollapse(word(input, Collapse::parse)?),
        "border-spacing" => {
            let across = not_negative(input)?;
            Set::BorderSpacing([across, input.try_parse(not_negative).unwrap_or(across)])
        }
        "caption-side" => Set::CaptionSide(word(input, CaptionSide::parse)?),
        "table-layout" => Set::TableLayout(word(input, TableLayout::parse)?),
        "content" => Set::Content(content(input, base)?),
        "counter-reset" => Set::CounterReset(counters(input, 0)?),
        "counter-increment" => Set::CounterIncrement(counters(input, 1)?),
        "counter-set" => Set::CounterTo(counters(input, 0)?),
        "quotes" => Set::Quotes(quotes(input)?),
        "position" => Set::Position(word(input, |word| {
            Position::parse(word.strip_prefix("-webkit-").unwrap_or(word))
        })?),
        "float" => Set::Float(word(input, Float::parse)?),
        "shape-outside" => Set::ShapeOutside(shape_outside(input)?),
        "clear" => Set::Clear(word(input, Clear::parse)?),
        "top" => Set::Top(auto(input)?),
        "right" => Set::Right(auto(input)?),
        "bottom" => Set::Bottom(auto(input)?),
        "left" => Set::Left(auto(input)?),
        "z-index" => Set::ZIndex(match input.try_parse(|input| input.expect_integer()) {
            Ok(number) => Some(number),
            Err(_) => {
                input.expect_ident_matching("auto")?;
                None
            }
        }),
        "width" => Set::Width(size(input, "auto")?),
        "height" => Set::Height(size(input, "auto")?),
        "min-width" => Set::MinWidth(size(input, "auto")?),
        "min-height" => Set::MinHeight(size(input, "auto")?),
        "max-width" => Set::MaxWidth(size(input, "none")?),
        "max-height" => Set::MaxHeight(size(input, "none")?),
        "box-sizing" => Set::BoxSizing(word(input, BoxSizing::parse)?),
        "box-decoration-break" => Set::BoxDecorationBreak(word(input, BoxDecorationBreak::parse)?),
        "container-type" => Set::ContainerType(word(input, ContainerType::parse)?),
        "container-name" => Set::ContainerName(container_names(input)?),
        "margin-top" => Set::MarginTop(auto(input)?),
        "margin-right" => Set::MarginRight(auto(input)?),
        "margin-bottom" => Set::MarginBottom(auto(input)?),
        "margin-left" => Set::MarginLeft(auto(input)?),
        "padding-top" => Set::PaddingTop(not_negative(input)?),
        "padding-right" => Set::PaddingRight(not_negative(input)?),
        "padding-bottom" => Set::PaddingBottom(not_negative(input)?),
        "padding-left" => Set::PaddingLeft(not_negative(input)?),
        "border-top-width" => Set::BorderTopWidth(border_width(input)?),
        "border-right-width" => Set::BorderRightWidth(border_width(input)?),
        "border-bottom-width" => Set::BorderBottomWidth(border_width(input)?),
        "border-left-width" => Set::BorderLeftWidth(border_width(input)?),
        "border-top-style" => Set::BorderTopStyle(word(input, BorderStyle::parse)?),
        "border-right-style" => Set::BorderRightStyle(word(input, BorderStyle::parse)?),
        "border-bottom-style" => Set::BorderBottomStyle(word(input, BorderStyle::parse)?),
        "border-left-style" => Set::BorderLeftStyle(word(input, BorderStyle::parse)?),
        "border-top-color" => Set::BorderTopColor(color(input)?),
        "border-right-color" => Set::BorderRightColor(color(input)?),
        "border-bottom-color" => Set::BorderBottomColor(color(input)?),
        "border-left-color" => Set::BorderLeftColor(color(input)?),
        "border-top-left-radius" => Set::TopLeft(radius(input)?),
        "border-top-right-radius" => Set::TopRight(radius(input)?),
        "border-bottom-right-radius" => Set::BottomRight(radius(input)?),
        "border-bottom-left-radius" => Set::BottomLeft(radius(input)?),
        "background-color" => Set::BackgroundColor(color(input)?),
        "background-image" => {
            let none = input.try_parse(|input| input.expect_ident_matching("none"));
            Set::BackgroundImage(match none {
                Ok(()) => Rc::default(),
                Err(_) => layers(input, |input| bg_image(input, base))?,
            })
        }
        "border-image-source" => Set::BorderImageSource(none_or_image(input, base)?.map(Box::new)),
        "border-image-slice" => Set::BorderImageSlice(Some(Box::new(image_slice(input)?))),
        "border-image-width" => Set::BorderImageWidth(Some(Box::new(four(input, image_width)?))),
        "border-image-outset" => Set::BorderImageOutset(Some(Box::new(four(input, image_outset)?))),
        "border-image-repeat" => Set::BorderImageRepeat(image_repeat(input)?),
        "background-size" => Set::BackgroundSize(layers(input, bg_size)?),
        "background-position" => Set::BackgroundPosition(layers(input, position)?),
        "background-repeat" => Set::BackgroundRepeat(layers(input, bg_repeat)?),
        "background-clip" => Set::BackgroundClip(word(input, BgBox::parse)?),
        "background-attachment" => Set::BackgroundAttachment(word(input, |w| match w {
            "fixed" => Some(true),
            "scroll" | "local" => Some(false),
            _ => None,
        })?),
        "text-overflow" => Set::TextOverflow(word(input, |w| match w {
            "ellipsis" => Some(true),
            "clip" => Some(false),
            _ => None,
        })?),
        "paint-order" => Set::PaintOrder(paint_order(input)?),
        "background-origin" => Set::BackgroundOrigin(word(input, BgBox::parse)?),
        "box-shadow" => {
            let none = input.try_parse(|input| input.expect_ident_matching("none"));
            Set::BoxShadow(match none {
                Ok(()) => Rc::default(),
                Err(_) => layers(input, |input| shadow(input, true))?,
            })
        }
        "text-shadow" => {
            let none = input.try_parse(|input| input.expect_ident_matching("none"));
            Set::TextShadow(match none {
                Ok(()) => Rc::default(),
                Err(_) => layers(input, |input| shadow(input, false))?,
            })
        }
        "text-stroke-width" => Set::TextStrokeWidth(border_width(input)?),
        "text-stroke-color" => Set::TextStrokeColor(color(input)?),
        "text-fill-color" => Set::TextFillColor(Some(color(input)?)),
        "overflow" => Set::Overflow(word(input, Overflow::parse)?),
        "filter" => Set::Filter(filter_ops(input)?),
        "clip-path" => Set::ClipPath(clip_path(input)?),
        "isolation" => Set::Isolation(word(input, |word| match word {
            "auto" => Some(false),
            "isolate" => Some(true),
            _ => None,
        })?),
        "mix-blend-mode" => Set::MixBlendMode(word(input, BlendMode::parse)?),
        "opacity" => {
            let value = match input.try_parse(|input| input.expect_percentage()) {
                Ok(part) => f64::from(part),
                Err(_) => number(input)?,
            };
            Set::Opacity(value.clamp(0.0, 1.0))
        }
        "visibility" => Set::Visibility(word(input, Visibility::parse)?),
        "transform" => Set::Transform(transform(input)?),
        "translate" => Set::Translate(individual_translate(input)?),
        "rotate" => Set::Rotate(individual_rotate(input)?),
        "scale" => Set::Scale(individual_scale(input)?),
        "transform-origin" => Set::TransformOrigin(origin(input)?),
        "column-count" => Set::ColumnCount(auto_or(input, column_count)?),
        "column-width" => Set::ColumnWidth(auto_or(input, not_negative)?),
        "column-fill" => Set::ColumnFill(word(input, |word| match word {
            "auto" => Some(true),
            "balance" | "balance-all" => Some(false),
            _ => None,
        })?),
        "column-span" => Set::ColumnSpan(word(input, |word| match word {
            "all" => Some(true),
            "none" => Some(false),
            _ => None,
        })?),
        "column-rule-width" => Set::ColumnRuleWidth(border_width(input)?),
        "column-rule-style" => Set::ColumnRuleStyle(word(input, BorderStyle::parse)?),
        "column-rule-color" => Set::ColumnRuleColor(color(input)?),
        "outline-width" => Set::OutlineWidth(border_width(input)?),
        "outline-style" => Set::OutlineStyle(word(input, |w| match w {
            "auto" => Some(BorderStyle::Solid),
            _ => BorderStyle::parse(w),
        })?),
        "outline-color" => Set::OutlineColor(color(input)?),
        "outline-offset" => Set::OutlineOffset(length(input)?),
        "object-fit" => Set::ObjectFit(word(input, ObjectFit::parse)?),
        "object-position" => Set::ObjectPosition(position(input)?),
        "color" => match color(input)? {
            // Its own color is that of the element around it, and black at the top.
            Color::Current => return Err(input.new_error_for_next_token()),
            color => Set::Color(color),
        },
        "font-family" => Set::FontFamily(families(input)?),
        "font-size" => Set::FontSize(font_size(input)?),
        "font-weight" => Set::FontWeight(weight(input)?),
        "font-style" => Set::FontStyle(word(input, FontStyle::parse)?),
        "font-variant-caps" => Set::Caps(word(input, Caps::parse)?),
        "font-variant-ligatures" => Set::FontVariantLigatures(font_variant_ligatures(input)?),
        "font-variant-numeric" => Set::FontVariantNumeric(font_variant_tags(input, NUMERIC_TAGS)?),
        "font-variant-east-asian" => {
            Set::FontVariantEastAsian(font_variant_tags(input, EAST_ASIAN_TAGS)?)
        }
        "font-variant-position" => Set::FontVariantPosition(font_variant_position(input)?),
        "font-feature-settings" => Set::FontFeatureSettings(font_feature_settings(input)?),
        "font-variation-settings" => Set::FontVariationSettings(font_variation_settings(input)?),
        "font-kerning" => Set::FontKerning(word(input, FontKerning::parse)?),
        "font-stretch" => Set::FontStretch(font_stretch(input)?),
        "font-size-adjust" => Set::FontSizeAdjust(font_size_adjust(input)?),
        "line-height" => Set::LineHeight(line_height(input)?),
        "letter-spacing" => Set::LetterSpacing(spacing(input)?),
        "word-spacing" => Set::WordSpacing(spacing(input)?),
        "white-space" => Set::WhiteSpace(word(input, WhiteSpace::parse)?),
        "text-wrap-mode" => Set::TextWrapMode(word(input, TextWrapMode::parse)?),
        "text-wrap-style" => Set::TextWrapStyle(word(input, TextWrapStyle::parse)?),
        "text-spacing-trim" => Set::TextSpacingTrim(word(input, TextSpacingTrim::parse)?),
        "text-autospace" => Set::TextAutospace(autospace(input)?),
        "hanging-punctuation" => Set::HangingPunctuation(hanging_punctuation(input)?),
        "overflow-wrap" => Set::OverflowWrap(word(input, OverflowWrap::parse)?),
        "text-align" => Set::TextAlign(word(input, TextAlign::parse)?),
        "text-indent" => Set::TextIndent(length(input)?),
        "text-transform" => Set::TextTransform(text_transform(input)?),
        "text-decoration-line" => Set::TextDecoration(lines(input)?),
        "text-decoration-style" => Set::DecorationStyle(word(input, LineStyle::parse)?),
        "text-decoration-color" => Set::DecorationColor(color(input)?),
        "text-decoration-thickness" => Set::DecorationThickness(thickness(input)?),
        "text-decoration-skip-ink" => Set::SkipInk(word(input, SkipInk::parse)?),
        "text-underline-offset" => Set::UnderlineOffset(auto(input)?),
        "vertical-align" => Set::VerticalAlign(vertical_align(input)?),
        "list-style-position" => Set::ListPlace(word(input, ListPlace::parse)?),
        "list-style-image" => {
            let none = input.try_parse(|input| input.expect_ident_matching("none"));
            Set::ListStyleImage(match none {
                Ok(()) => None,
                Err(_) => Some(mark_image(input, base)?),
            })
        }
        "text-align-last" => {
            let auto = input.try_parse(|input| input.expect_ident_matching("auto"));
            Set::TextAlignLast(match auto {
                Ok(()) => None,
                Err(_) => Some(word(input, TextAlign::parse)?),
            })
        }
        "word-break" => Set::WordBreak(word(input, WordBreak::parse)?),
        "line-break" => Set::LineBreak(word(input, LineBreak::parse)?),
        "tab-size" => {
            if let Ok(value) = input.try_parse(number) {
                if value < 0.0 || !value.is_finite() {
                    return Err(input.new_error_for_next_token());
                }
                Set::TabSize(TabSize::Spaces(value))
            } else {
                Set::TabSize(TabSize::Length(not_negative(input)?))
            }
        }
        "hyphens" => Set::Hyphens(word(input, Hyphens::parse)?),
        "break-before" => Set::BreakBefore(word(input, Break::parse)?),
        "break-after" => Set::BreakAfter(word(input, Break::parse)?),
        "break-inside" => Set::BreakInside(word(input, Break::parse)?),
        "writing-mode" => Set::WritingMode(word(input, |word| match word {
            // The names from SVG.
            "lr" | "lr-tb" => Some(WritingMode::Horizontal),
            "tb" | "tb-rl" => Some(WritingMode::Vertical),
            // Only in old browsers.
            "tb-lr" => Some(WritingMode::VerticalLeft),
            _ => WritingMode::parse(word),
        })?),
        "direction" => Set::TextDirection(word(input, TextDirection::parse)?),
        "unicode-bidi" => Set::UnicodeBidi(word(input, UnicodeBidi::parse)?),
        "text-orientation" => Set::TextOrientation(word(input, |word| match word {
            "sideways-right" => Some(TextOrientation::Sideways),
            _ => TextOrientation::parse(word),
        })?),
        "text-combine-upright" => Set::TextCombine(combine(input)?),
        "text-emphasis-style" => Set::EmphasisStyle(emphasis(input)?),
        "text-emphasis-color" => Set::EmphasisColor(color(input)?),
        "text-emphasis-position" => Set::EmphasisPlace(place(input)?),
        "text-underline-position" => Set::UnderlinePlace(place(input)?),
        "ruby-position" => Set::RubyPosition(word(input, |word| match word {
            "before" => Some(RubyPosition::Over),
            "after" => Some(RubyPosition::Under),
            _ => RubyPosition::parse(word),
        })?),
        "ruby-align" => Set::RubyAlign(word(input, RubyAlign::parse)?),
        "ruby-merge" => Set::RubyMerge(word(input, RubyMerge::parse)?),
        "ruby-overhang" => Set::RubyOverhang(word(input, RubyOverhang::parse)?),
        "initial-letter" => Set::InitialLetter(initial_letter(input)?),
        "orphans" | "widows" => {
            let lines = input.expect_integer()?;
            if lines < 1 {
                return Err(input.new_error_for_next_token());
            }
            match name {
                "orphans" => Set::Orphans(lines),
                _ => Set::Widows(lines),
            }
        }
        _ => return Err(input.new_error_for_next_token()),
    })
}

fn display(input: &mut Parser) -> Parsed<Display> {
    let mut words = vec![word(input, |word| Some(word.to_owned()))?];
    if input.is_exhausted()
        && let Some(found) = Display::parse(words[0].strip_prefix("-webkit-").unwrap_or(&words[0]))
    {
        return Ok(found);
    }
    while !input.is_exhausted() {
        words.push(word(input, |word| Some(word.to_owned()))?);
    }
    // In any order: how it is next to others, how what is in it is, and whether it has a marker.
    let mut take = |name: &str| {
        let at = words.iter().position(|word| word == name);
        at.map(|at| words.remove(at)).is_some()
    };
    let (block, inline, item) = (take("block"), take("inline"), take("list-item"));
    let inside = match words.as_slice() {
        [] => "flow",
        [one] => one.as_str(),
        _ => return Err(input.new_error_for_next_token()),
    };
    Ok(match (block, inline, item, inside) {
        (_, false, false, "flow") => Display::Block,
        (_, false, true, "flow") => Display::ListItem,
        (_, false, false, "flow-root") => Display::FlowRoot,
        (_, false, false, "table") => Display::Table,
        (_, false, false, "flex") => Display::Flex,
        (_, false, false, "grid") => Display::Grid,
        (false, true, false, "flex") => Display::InlineFlex,
        (false, true, false, "grid") => Display::InlineGrid,
        (false, true, false, "flow") => Display::Inline,
        (false, true, false, "flow-root") => Display::InlineBlock,
        (false, true, false, "table") => Display::InlineTable,
        (false, _, false, "ruby") => Display::Ruby,
        _ => return Err(input.new_error_for_next_token()),
    })
}

fn border_widths([top, right, bottom, left]: [Length; 4]) -> [Set; 4] {
    [
        Set::BorderTopWidth(top),
        Set::BorderRightWidth(right),
        Set::BorderBottomWidth(bottom),
        Set::BorderLeftWidth(left),
    ]
}

fn border_styles([top, right, bottom, left]: [BorderStyle; 4]) -> [Set; 4] {
    [
        Set::BorderTopStyle(top),
        Set::BorderRightStyle(right),
        Set::BorderBottomStyle(bottom),
        Set::BorderLeftStyle(left),
    ]
}

fn border_colors([top, right, bottom, left]: [Color; 4]) -> [Set; 4] {
    [
        Set::BorderTopColor(top),
        Set::BorderRightColor(right),
        Set::BorderBottomColor(bottom),
        Set::BorderLeftColor(left),
    ]
}

pub fn word<T>(input: &mut Parser, parse: impl Fn(&str) -> Option<T>) -> Parsed<T> {
    let word = input.expect_ident()?.to_ascii_lowercase();
    parse(&word).ok_or_else(|| input.new_error_for_next_token())
}

/// One to four values, as the top, right, bottom and left.
fn four<T: Copy>(input: &mut Parser, parse: impl Fn(&mut Parser) -> Parsed<T>) -> Parsed<[T; 4]> {
    let top = parse(input)?;
    let right = input.try_parse(&parse).unwrap_or(top);
    let bottom = input.try_parse(&parse).unwrap_or(top);
    let left = input.try_parse(&parse).unwrap_or(right);
    Ok([top, right, bottom, left])
}

pub fn length(input: &mut Parser) -> Parsed<Length> {
    let found = match *input.next()? {
        Token::Function(ref name) if calc::is_function(name) => {
            let name = name.clone();
            match calc::function(&name, input, 0)? {
                Term::Length(calc) => Some(calc.length()),
                Term::Number(_) | Term::Angle(_) => None,
            }
        }
        Token::Number { value: 0.0, .. } => Some(px(0.0)),
        Token::Percentage { unit_value, .. } => Some(Length {
            value: f64::from(unit_value),
            unit: Unit::Percent,
        }),
        Token::Dimension {
            value, ref unit, ..
        } => {
            let (unit, times) = match unit.to_ascii_lowercase().as_str() {
                "px" => (Unit::Px, 1.0),
                "pt" => (Unit::Px, 96.0 / 72.0),
                "pc" => (Unit::Px, 16.0),
                "in" => (Unit::Px, 96.0),
                "cm" => (Unit::Px, 96.0 / 2.54),
                "mm" => (Unit::Px, 96.0 / 25.4),
                "q" => (Unit::Px, 96.0 / 101.6),
                "em" => (Unit::Em, 1.0),
                "rem" => (Unit::Rem, 1.0),
                // A page has no bars that come and go, so it is as large as it is at least and at most.
                "cqw" => (Unit::Cqw, 1.0),
                "cqh" => (Unit::Cqh, 1.0),
                "cqi" => (Unit::Cqi, 1.0),
                "cqb" => (Unit::Cqb, 1.0),
                "cqmin" => (Unit::Cqmin, 1.0),
                "cqmax" => (Unit::Cqmax, 1.0),
                "ch" => (Unit::Font(FontUnit::Zero), 1.0),
                "ic" => (Unit::Font(FontUnit::Kanji), 1.0),
                "ex" => (Unit::Font(FontUnit::Small), 1.0),
                "cap" => (Unit::Font(FontUnit::Capital), 1.0),
                "lh" => (Unit::Font(FontUnit::Line), 1.0),
                "rch" => (Unit::RootFont(FontUnit::Zero), 1.0),
                "ric" => (Unit::RootFont(FontUnit::Kanji), 1.0),
                "rex" => (Unit::RootFont(FontUnit::Small), 1.0),
                "rcap" => (Unit::RootFont(FontUnit::Capital), 1.0),
                "rlh" => (Unit::RootFont(FontUnit::Line), 1.0),
                unit => match unit.strip_prefix(['s', 'l', 'd']).unwrap_or(unit) {
                    "vw" => (Unit::Vw, 1.0),
                    "vh" => (Unit::Vh, 1.0),
                    "vi" => (Unit::Vi, 1.0),
                    "vb" => (Unit::Vb, 1.0),
                    "vmin" => (Unit::Vmin, 1.0),
                    "vmax" => (Unit::Vmax, 1.0),
                    _ => return Err(input.new_error_for_next_token()),
                },
            };
            Some(Length {
                value: f64::from(value) * times,
                unit,
            })
        }
        _ => None,
    };
    found
        .filter(|length| length.value.is_finite())
        .ok_or_else(|| input.new_error_for_next_token())
}

pub fn number(input: &mut Parser) -> Parsed<f64> {
    if let Ok(number) = input.try_parse(|input| input.expect_number()) {
        return Ok(f64::from(number));
    }
    let name = input.expect_function()?.clone();
    if calc::is_function(&name)
        && let Term::Number(number) = calc::function(&name, input, 0)?
    {
        return Ok(number);
    }
    Err(input.new_error_for_next_token())
}

pub fn not_negative(input: &mut Parser) -> Parsed<Length> {
    let start = input.state();
    // The result of a function is only cut off.
    let is_function = matches!(input.next(), Ok(Token::Function(_)));
    input.reset(&start);
    let length = length(input)?;
    if is_function {
        return Ok(Calc::Max(vec![Calc::Line(0.0, 0.0), Calc::of_length(length)]).length());
    }
    match length.value >= 0.0 {
        true => Ok(length),
        false => Err(input.new_error_for_next_token()),
    }
}

fn auto(input: &mut Parser) -> Parsed<Auto> {
    match input.try_parse(length) {
        Ok(length) => Ok(Some(length)),
        Err(_) => Ok(input.expect_ident_matching("auto").map(|()| None)?),
    }
}

const NUMERIC_TAGS: &[(&str, [u8; 4])] = &[
    ("lining-nums", *b"lnum"),
    ("oldstyle-nums", *b"onum"),
    ("proportional-nums", *b"pnum"),
    ("tabular-nums", *b"tnum"),
    ("diagonal-fractions", *b"frac"),
    ("stacked-fractions", *b"afrc"),
    ("ordinal", *b"ordn"),
    ("slashed-zero", *b"zero"),
];

const EAST_ASIAN_TAGS: &[(&str, [u8; 4])] = &[
    ("jis78", *b"jp78"),
    ("jis83", *b"jp83"),
    ("jis90", *b"jp90"),
    ("jis04", *b"jp04"),
    ("simplified", *b"smpl"),
    ("traditional", *b"trad"),
    ("full-width", *b"fwid"),
    ("proportional-width", *b"pwid"),
    ("ruby", *b"ruby"),
];

fn font_variant_ligatures(input: &mut Parser) -> Parsed<FontFeatures> {
    if input
        .try_parse(|input| input.expect_ident_matching("normal"))
        .is_ok()
    {
        return Ok(Rc::new([]));
    }
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(Rc::new([
            (*b"liga", 0),
            (*b"clig", 0),
            (*b"dlig", 0),
            (*b"hlig", 0),
            (*b"calt", 0),
        ]));
    }
    let mut out = Vec::new();
    while !input.is_exhausted() {
        let word = input.expect_ident()?.to_ascii_lowercase();
        match word.as_str() {
            "common-ligatures" => out.extend([(*b"liga", 1), (*b"clig", 1)]),
            "no-common-ligatures" => out.extend([(*b"liga", 0), (*b"clig", 0)]),
            "discretionary-ligatures" => out.push((*b"dlig", 1)),
            "no-discretionary-ligatures" => out.push((*b"dlig", 0)),
            "historical-ligatures" => out.push((*b"hlig", 1)),
            "no-historical-ligatures" => out.push((*b"hlig", 0)),
            "contextual" => out.push((*b"calt", 1)),
            "no-contextual" => out.push((*b"calt", 0)),
            _ => return Err(input.new_error_for_next_token()),
        }
    }
    if out.is_empty() {
        return Err(input.new_error_for_next_token());
    }
    Ok(Rc::from(out))
}

fn font_variant_tags(input: &mut Parser, table: &[(&str, [u8; 4])]) -> Parsed<FontFeatures> {
    if input
        .try_parse(|input| input.expect_ident_matching("normal"))
        .is_ok()
    {
        return Ok(Rc::new([]));
    }
    let mut out = Vec::new();
    while !input.is_exhausted() {
        let word = input.expect_ident()?.to_ascii_lowercase();
        let Some(&(_, tag)) = table.iter().find(|&&(name, _)| name == word) else {
            return Err(input.new_error_for_next_token());
        };
        out.push((tag, 1));
    }
    if out.is_empty() {
        return Err(input.new_error_for_next_token());
    }
    Ok(Rc::from(out))
}

fn font_variant_position(input: &mut Parser) -> Parsed<FontFeatures> {
    let word = input.expect_ident()?.to_ascii_lowercase();
    Ok(match word.as_str() {
        "normal" => Rc::new([]),
        "sub" => Rc::new([(*b"subs", 1)]),
        "super" => Rc::new([(*b"sups", 1)]),
        _ => return Err(input.new_error_for_next_token()),
    })
}

fn opentype_tag(input: &mut Parser) -> Parsed<[u8; 4]> {
    let text = input.expect_string()?;
    let bytes = text.as_bytes();
    if bytes.len() != 4 || !bytes.iter().all(|b| (0x20..=0x7e).contains(b)) {
        return Err(input.new_error_for_next_token());
    }
    Ok([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn font_feature_settings(input: &mut Parser) -> Parsed<FontFeatures> {
    if input
        .try_parse(|input| input.expect_ident_matching("normal"))
        .is_ok()
    {
        return Ok(Rc::new([]));
    }
    let list = input.parse_comma_separated(|input| {
        let tag = opentype_tag(input)?;
        let value = if input.is_exhausted()
            || input
                .try_parse(|input| input.expect_ident_matching("on"))
                .is_ok()
        {
            1
        } else if input
            .try_parse(|input| input.expect_ident_matching("off"))
            .is_ok()
        {
            0
        } else {
            let n = input.expect_integer()?;
            if n < 0 {
                return Err(input.new_error_for_next_token());
            }
            n as u32
        };
        Ok((tag, value))
    })?;
    Ok(Rc::from(list))
}

fn font_variation_settings(input: &mut Parser) -> Parsed<FontVariations> {
    if input
        .try_parse(|input| input.expect_ident_matching("normal"))
        .is_ok()
    {
        return Ok(Rc::new([]));
    }
    let list = input.parse_comma_separated(|input| {
        let tag = opentype_tag(input)?;
        let value = f64::from(input.expect_number()?);
        Ok((tag, value))
    })?;
    Ok(Rc::from(list))
}

fn font_stretch(input: &mut Parser) -> Parsed<f64> {
    if let Ok(pct) = input.try_parse(|input| input.expect_percentage()) {
        if pct <= 0.0 {
            return Err(input.new_error_for_next_token());
        }
        return Ok(f64::from(pct) * 100.0);
    }
    word(input, |word| {
        Some(match word {
            "ultra-condensed" => 50.0,
            "extra-condensed" => 62.5,
            "condensed" => 75.0,
            "semi-condensed" => 87.5,
            "normal" => 100.0,
            "semi-expanded" => 112.5,
            "expanded" => 125.0,
            "extra-expanded" => 150.0,
            "ultra-expanded" => 200.0,
            _ => return None,
        })
    })
}

fn font_size_adjust(input: &mut Parser) -> Parsed<Option<f64>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
        || input
            .try_parse(|input| input.expect_ident_matching("from-font"))
            .is_ok()
    {
        return Ok(None);
    }
    let n = f64::from(input.expect_number()?);
    if n < 0.0 || !n.is_finite() {
        return Err(input.new_error_for_next_token());
    }
    Ok(Some(n))
}

fn paint_order(input: &mut Parser) -> Parsed<bool> {
    let mut first = None;
    while !input.is_exhausted() {
        let word = input.expect_ident()?.to_ascii_lowercase();
        if !matches!(word.as_str(), "normal" | "fill" | "stroke" | "markers") {
            return Err(input.new_error_for_next_token());
        }
        if first.is_none() {
            first = Some(word);
        }
    }
    Ok(first.as_deref() == Some("stroke"))
}

fn initial_letter(input: &mut Parser) -> Parsed<Option<(f64, i32)>> {
    if input
        .try_parse(|input| input.expect_ident_matching("normal"))
        .is_ok()
    {
        return Ok(None);
    }
    let size = f64::from(input.expect_number()?);
    if size < 1.0 || !size.is_finite() {
        return Err(input.new_error_for_next_token());
    }
    let sink = if input
        .try_parse(|input| input.expect_ident_matching("drop"))
        .is_ok()
    {
        size.floor().max(1.0) as i32
    } else if input
        .try_parse(|input| input.expect_ident_matching("raise"))
        .is_ok()
    {
        1
    } else {
        match input.try_parse(|input| input.expect_integer()) {
            Ok(n) if n >= 1 => n,
            Ok(_) => return Err(input.new_error_for_next_token()),
            Err(_) => size.floor().max(1.0) as i32,
        }
    };
    Ok(Some((size, sink)))
}

fn aspect_ratio(input: &mut Parser) -> Parsed<(Option<f64>, bool)> {
    if input
        .try_parse(|input| input.expect_ident_matching("auto"))
        .is_ok()
    {
        if input.is_exhausted() {
            return Ok((None, true));
        }
        let ratio = ratio_value(input)?;
        return Ok((Some(ratio), true));
    }
    let ratio = ratio_value(input)?;
    let is_auto = input
        .try_parse(|input| input.expect_ident_matching("auto"))
        .is_ok();
    Ok((Some(ratio), is_auto))
}

fn ratio_value(input: &mut Parser) -> Parsed<f64> {
    let w = f64::from(input.expect_number()?);
    let h = if input.try_parse(|input| input.expect_delim('/')).is_ok() {
        f64::from(input.expect_number()?)
    } else {
        1.0
    };
    if w <= 0.0 || h <= 0.0 || !w.is_finite() || !h.is_finite() {
        return Err(input.new_error_for_next_token());
    }
    Ok(w / h)
}

pub fn size(input: &mut Parser, nothing: &str) -> Parsed<Auto> {
    let named = |name: &str| {
        let unit = match name.strip_prefix("-webkit-").unwrap_or(name) {
            "min-content" => Unit::Least,
            "max-content" => Unit::Most,
            "fit-content" => Unit::Fit,
            "stretch" if name == "stretch" => Unit::Fill,
            "fill-available" if name != "fill-available" => Unit::Fill,
            _ => return None,
        };
        Some(Length { value: 0.0, unit })
    };
    if let Ok(length) = input.try_parse(|input| word(input, named)) {
        return Ok(Some(length));
    }
    match input.try_parse(not_negative) {
        Ok(length) => Ok(Some(length)),
        Err(_) => Ok(input.expect_ident_matching(nothing).map(|()| None)?),
    }
}

fn spacing(input: &mut Parser) -> Parsed<Length> {
    match input.try_parse(|input| input.expect_ident_matching("normal")) {
        Ok(()) => Ok(px(0.0)),
        Err(_) => match length(input)? {
            // Of the width of a space, which nothing here needs yet.
            length if length.has_part() => Err(input.new_error_for_next_token()),
            length => Ok(length),
        },
    }
}

fn radius(input: &mut Parser) -> Parsed<[Length; 2]> {
    let across = not_negative(input)?;
    Ok([across, input.try_parse(not_negative).unwrap_or(across)])
}

fn auto_or<T>(input: &mut Parser, read: impl Fn(&mut Parser) -> Parsed<T>) -> Parsed<Option<T>> {
    let is_auto = input.try_parse(|input| input.expect_ident_matching("auto"));
    match is_auto {
        Ok(()) => Ok(None),
        Err(_) => read(input).map(Some),
    }
}

fn column_count(input: &mut Parser) -> Parsed<i32> {
    match input.expect_integer()? {
        count if count > 0 => Ok(count),
        _ => Err(input.new_error_for_next_token()),
    }
}

fn border_width(input: &mut Parser) -> Parsed<Length> {
    let named = |name: &str| match name {
        "thin" => Some(px(1.0)),
        "medium" => Some(px(3.0)),
        "thick" => Some(px(5.0)),
        _ => None,
    };
    match input.try_parse(|input| word(input, named)) {
        Ok(width) => Ok(width),
        Err(_) => not_negative(input),
    }
}

fn color(input: &mut Parser) -> Parsed<Color> {
    let named = |name: &str| match name {
        "transparent" => Some(Color::Rgba([0; 4])),
        "currentcolor" => Some(Color::Current),
        _ => {
            let (r, g, b) = parse_named_color(name).ok()?;
            Some(Color::Rgba([r, g, b, 255]))
        }
    };
    if let Ok(color) = input.try_parse(|input| word(input, named)) {
        return Ok(color);
    }
    let alpha = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    input.skip_whitespace();
    let start = input.position();
    match input.next()?.clone() {
        Token::Hash(digits) | Token::IDHash(digits) => {
            let (r, g, b, a) = parse_hash_color(digits.as_bytes())
                .map_err(|()| input.new_error_for_next_token())?;
            Ok(Color::Rgba([r, g, b, alpha(a)]))
        }
        Token::Function(name)
            if name.eq_ignore_ascii_case("rgb") || name.eq_ignore_ascii_case("rgba") =>
        {
            input.parse_nested_block(|input| {
                let mut color = [0, 0, 0, 255];
                for side in &mut color[..3] {
                    let value = match *input.next()? {
                        Token::Number { value, .. } => value,
                        Token::Percentage { unit_value, .. } => unit_value * 255.0,
                        _ => return Err(input.new_error_for_next_token()),
                    };
                    *side = value.round().clamp(0.0, 255.0) as u8;
                    let _ = input.try_parse(|input| input.expect_comma());
                }
                let _ = input.try_parse(|input| input.expect_delim('/'));
                if !input.is_exhausted() {
                    color[3] = match *input.next()? {
                        Token::Number { value, .. } => alpha(value),
                        Token::Percentage { unit_value, .. } => alpha(unit_value),
                        _ => return Err(input.new_error_for_next_token()),
                    };
                }
                Ok(Color::Rgba(color))
            })
        }
        Token::Function(name) if name.eq_ignore_ascii_case("color-mix") => {
            input.parse_nested_block(mixed)
        }
        // A page is light.
        Token::Function(name) if name.eq_ignore_ascii_case("light-dark") => input
            .parse_nested_block(|input| {
                let light = color(input)?;
                input.expect_comma()?;
                color(input).map(|_| light)
            }),
        Token::Function(name) if name.eq_ignore_ascii_case("contrast-color") => {
            input.parse_nested_block(|input| {
                let light = f64::from(fixed(input)?.relative_luminance());
                // How far white and black are from it, as the guidelines for the web measure that.
                let (white, black) = (1.05 / (light + 0.05), (light + 0.05) / 0.05);
                let one = if white >= black { 255 } else { 0 };
                Ok(Color::Rgba([one, one, one, 255]))
            })
        }
        Token::Function(name) => {
            let known = [
                "hsl", "hsla", "hwb", "lab", "lch", "oklab", "oklch", "color",
            ];
            if !known.contains(&name.to_ascii_lowercase().as_str()) {
                return Err(input.new_error_for_next_token());
            }
            input.parse_nested_block(|input| {
                rest(input);
                Ok(())
            })?;
            let found = parse_color(&input.slice_from(start).to_ascii_lowercase());
            let found = found.map_err(|_| input.new_error_for_next_token())?;
            Ok(Color::Rgba(
                found.to_alpha_color::<Srgb>().to_rgba8().to_u8_array(),
            ))
        }
        _ => Err(input.new_error_for_next_token()),
    }
}

/// A color that is the same for each element.
fn fixed(input: &mut Parser) -> Parsed<DynamicColor> {
    match color(input)? {
        Color::Rgba([r, g, b, a]) => Ok(DynamicColor::from_alpha_color(
            AlphaColor::<Srgb>::from_rgba8(r, g, b, a),
        )),
        Color::Current => Err(input.new_error_for_next_token()),
    }
}

/// What is in the brackets of a `color-mix()`.
fn mixed(input: &mut Parser) -> Parsed<Color> {
    let method = input.try_parse(|input| {
        input.expect_ident_matching("in")?;
        let space = word(input, |name| match name {
            "hsl" => Some(ColorSpaceTag::Hsl),
            "hwb" => Some(ColorSpaceTag::Hwb),
            _ => ColorSpaceTag::from_str(name).ok(),
        })?;
        let hue = input.try_parse(|input| {
            let named = |name: &str| {
                Some(match name {
                    "shorter" => HueDirection::Shorter,
                    "longer" => HueDirection::Longer,
                    "increasing" => HueDirection::Increasing,
                    "decreasing" => HueDirection::Decreasing,
                    _ => return None,
                })
            };
            let hue = word(input, named)?;
            input.expect_ident_matching("hue")?;
            Ok::<_, ParseError<()>>(hue)
        });
        input.expect_comma()?;
        Ok::<_, ParseError<()>>((space, hue.unwrap_or_default()))
    });
    let (space, hue) = method.unwrap_or((ColorSpaceTag::Oklab, HueDirection::Shorter));
    // Each can say before or after it how much there is of it.
    let one = |input: &mut Parser| {
        let part = |input: &mut Parser| match input.expect_percentage()? {
            part if (0.0..=1.0).contains(&part) => Ok(part),
            _ => Err(input.new_error_for_next_token::<()>()),
        };
        let before = input.try_parse(part).ok();
        let color = fixed(input)?;
        Ok::<_, ParseError<()>>((color, before.or_else(|| input.try_parse(part).ok())))
    };
    let (first, some) = one(input)?;
    input.expect_comma()?;
    let (second, other) = one(input)?;
    let (some, other) = match (some, other) {
        (None, None) => (0.5, 0.5),
        (Some(some), None) => (some, 1.0 - some),
        (None, Some(other)) => (1.0 - other, other),
        (Some(some), Some(other)) => (some, other),
    };
    let all = some + other;
    if all <= 0.0 {
        return Ok(Color::Rgba([0; 4]));
    }
    let found = first.interpolate(second, space, hue).eval(other / all);
    let found = found.to_alpha_color::<Srgb>();
    // What is not there of either can be seen through.
    let found = found.multiply_alpha(all.min(1.0));
    Ok(Color::Rgba(found.to_rgba8().to_u8_array()))
}

fn content(input: &mut Parser, base: &str) -> Parsed<Option<Rc<[Say]>>> {
    let nothing = |word: &str| matches!(word, "normal" | "none").then_some(());
    if input.try_parse(|input| word(input, nothing)).is_ok() {
        return Ok(None);
    }
    let mut all = Vec::new();
    while !input.is_exhausted() {
        // What comes after it is read aloud, and not shown.
        if !all.is_empty() && input.try_parse(|input| input.expect_delim('/')).is_ok() {
            rest(input);
            break;
        }
        all.push(match input.next()?.clone() {
            Token::QuotedString(text) => Say::Text(text.as_ref().into()),
            Token::UnquotedUrl(url) => Say::Image(BgImage::Url {
                link: Rc::from(url.as_ref()),
                base: Rc::from(base),
            }),
            Token::Function(name) if name.eq_ignore_ascii_case("url") => {
                let url = input.parse_nested_block(|input| Ok(input.expect_string_cloned()?))?;
                Say::Image(BgImage::Url {
                    link: Rc::from(url.as_ref()),
                    base: Rc::from(base),
                })
            }
            Token::Function(name) if name.eq_ignore_ascii_case("attr") => {
                let name = input.parse_nested_block(|input| Ok(input.expect_ident_cloned()?))?;
                Say::Attribute(name.as_ref().into())
            }
            Token::Function(name) if name.eq_ignore_ascii_case("counter") => input
                .parse_nested_block(|input| {
                    let name = counter(input)?;
                    Ok(Say::Counter(name, None, counter_style(input)?))
                })?,
            Token::Function(name) if name.eq_ignore_ascii_case("counters") => input
                .parse_nested_block(|input| {
                    let name = counter(input)?;
                    input.expect_comma()?;
                    let between = input.expect_string()?.as_ref().into();
                    Ok(Say::Counter(name, Some(between), counter_style(input)?))
                })?,
            Token::Ident(word) => match word.to_ascii_lowercase().as_str() {
                "open-quote" => Say::Quote {
                    open: true,
                    shown: true,
                },
                "close-quote" => Say::Quote {
                    open: false,
                    shown: true,
                },
                "no-open-quote" => Say::Quote {
                    open: true,
                    shown: false,
                },
                "no-close-quote" => Say::Quote {
                    open: false,
                    shown: false,
                },
                _ => return Err(input.new_error_for_next_token()),
            },
            _ => return Err(input.new_error_for_next_token()),
        });
    }
    match all.is_empty() {
        true => Err(input.new_error_for_next_token()),
        false => Ok(Some(all.into())),
    }
}

fn counter(input: &mut Parser) -> Parsed<Rc<str>> {
    let name = input.expect_ident_cloned()?;
    match name.as_ref() {
        "none" => Err(input.new_error_for_next_token()),
        name => Ok(name.into()),
    }
}

fn counter_style(input: &mut Parser) -> Parsed<ListStyle> {
    match input.try_parse(|input| input.expect_comma()) {
        Ok(()) => word(input, ListStyle::parse),
        Err(_) => Ok(ListStyle::Decimal),
    }
}

/// Names with a number each, or with `usual`.
fn counters(input: &mut Parser, usual: i32) -> Parsed<Counters> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(Counters::default());
    }
    let mut all = Vec::new();
    while !input.is_exhausted() {
        let name = counter(input)?;
        let number = input.try_parse(|input| input.expect_integer());
        all.push((name, number.unwrap_or(usual)));
    }
    match all.is_empty() {
        true => Err(input.new_error_for_next_token()),
        false => Ok(all.into()),
    }
}

/// `None` is `auto`, which is up to the language.
fn quotes(input: &mut Parser) -> Parsed<Option<Quotes>> {
    let named = |word: &str| match word {
        "auto" => Some(None),
        "none" => Some(Some(Quotes::from([]))),
        _ => None,
    };
    if let Ok(found) = input.try_parse(|input| word(input, named)) {
        return Ok(found);
    }
    let mut all = Vec::new();
    while !input.is_exhausted() {
        let mut one = || Ok::<Rc<str>, ParseError<()>>(input.expect_string()?.as_ref().into());
        all.push([one()?, one()?]);
    }
    match all.is_empty() {
        true => Err(input.new_error_for_next_token()),
        false => Ok(Some(all.into())),
    }
}

fn text_transform(input: &mut Parser) -> Parsed<TextTransform> {
    let mut found = TextTransform {
        case: Case::None,
        wide: false,
        kana: false,
    };
    // It is always alone.
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(found);
    }
    loop {
        let one = word(input, |word| Some(word.to_owned()))?;
        let is_again = match one.as_str() {
            "full-width" | "-epub-fullwidth" => std::mem::replace(&mut found.wide, true),
            "full-size-kana" => std::mem::replace(&mut found.kana, true),
            word => {
                let case = Case::parse(word).filter(|&case| case != Case::None);
                let case = case.ok_or_else(|| input.new_error_for_next_token())?;
                std::mem::replace(&mut found.case, case) != Case::None
            }
        };
        if is_again {
            return Err(input.new_error_for_next_token());
        }
        if input.is_exhausted() {
            return Ok(found);
        }
    }
}

fn lines(input: &mut Parser) -> Parsed<[bool; 3]> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok([false; 3]);
    }
    let named = |word: &str| match word {
        "underline" => Some(Some(0)),
        "overline" => Some(Some(1)),
        "line-through" => Some(Some(2)),
        // No browser does it.
        "blink" => Some(None),
        _ => None,
    };
    let mut lines = [false; 3];
    let mut next = Ok(word(input, named)?);
    while let Ok(at) = next {
        if let Some(at) = at {
            // Each can only be there once.
            if lines[at] {
                return Err(input.new_error_for_next_token());
            }
            lines[at] = true;
        }
        next = input.try_parse(|input| word(input, named));
    }
    Ok(lines)
}

fn thickness(input: &mut Parser) -> Parsed<Thickness> {
    let named = |name: &str| match name {
        "auto" => Some(Thickness::Auto),
        "from-font" => Some(Thickness::Font),
        _ => None,
    };
    match input.try_parse(|input| word(input, named)) {
        Ok(found) => Ok(found),
        Err(_) => length(input).map(Thickness::Is),
    }
}

/// The name of a font, which can have spaces without quotes around it.
fn family(input: &mut Parser) -> Parsed<String> {
    if let Ok(name) = input.try_parse(|input| input.expect_string_cloned()) {
        return Ok(name.as_ref().to_owned());
    }
    let mut name = input.expect_ident()?.as_ref().to_owned();
    while let Ok(more) = input.try_parse(|input| input.expect_ident_cloned()) {
        name.push(' ');
        name.push_str(&more);
    }
    Ok(name)
}

fn families(input: &mut Parser) -> Parsed<Rc<[String]>> {
    Ok(input.parse_comma_separated(family)?.into())
}

fn weight(input: &mut Parser) -> Parsed<u16> {
    let named = |name: &str| match name {
        "normal" => Some(400),
        "bold" => Some(700),
        "bolder" => Some(BOLDER),
        "lighter" => Some(LIGHTER),
        _ => None,
    };
    match input.try_parse(|input| word(input, named)) {
        Ok(weight) => Ok(weight),
        Err(_) => absolute_weight(input),
    }
}

fn absolute_weight(input: &mut Parser) -> Parsed<u16> {
    let named = |name: &str| match name {
        "normal" => Some(400),
        "bold" => Some(700),
        _ => None,
    };
    match input.try_parse(|input| word(input, named)) {
        Ok(weight) => Ok(weight),
        Err(_) => match input.expect_number()? {
            weight if (1.0..=1000.0).contains(&weight) => Ok(weight as u16),
            _ => Err(input.new_error_for_next_token()),
        },
    }
}

fn font_size(input: &mut Parser) -> Parsed<Length> {
    let em = |value| Length {
        value,
        unit: Unit::Em,
    };
    let named = |name: &str| {
        Some(match name {
            "xx-small" => px(9.0),
            "x-small" => px(10.0),
            "small" => px(13.0),
            "medium" => px(16.0),
            "large" => px(18.0),
            "x-large" => px(24.0),
            "xx-large" => px(32.0),
            "xxx-large" => px(48.0),
            "smaller" => em(1.0 / 1.2),
            "larger" => em(1.2),
            _ => return None,
        })
    };
    match input.try_parse(|input| word(input, named)) {
        Ok(size) => Ok(size),
        Err(_) => not_negative(input),
    }
}

fn line_height(input: &mut Parser) -> Parsed<LineHeight> {
    if input
        .try_parse(|input| input.expect_ident_matching("normal"))
        .is_ok()
    {
        return Ok(LineHeight::Normal);
    }
    if let Ok(times) = input.try_parse(number) {
        return match times >= 0.0 {
            true => Ok(LineHeight::Times(times)),
            false => Err(input.new_error_for_next_token()),
        };
    }
    not_negative(input).map(LineHeight::Is)
}

fn font(input: &mut Parser) -> Parsed<Vec<Set>> {
    let (mut style, mut caps, mut bold) = (FontStyle::Normal, Caps::Normal, 400);
    let is_small = |word: &str| (word == "small-caps").then_some(Caps::Small);
    loop {
        let normal = |input: &mut Parser| input.expect_ident_matching("normal");
        if input.try_parse(normal).is_ok() {
        } else if let Ok(found) = input.try_parse(|input| word(input, FontStyle::parse)) {
            style = found;
        } else if let Ok(found) = input.try_parse(|input| word(input, is_small)) {
            caps = found;
        } else if let Ok(found) = input.try_parse(weight) {
            bold = found;
        } else {
            break;
        }
    }
    let size = font_size(input)?;
    let height = match input.try_parse(|input| input.expect_delim('/')) {
        Ok(()) => line_height(input)?,
        Err(_) => LineHeight::Normal,
    };
    Ok(vec![
        Set::FontStyle(style),
        Set::Caps(caps),
        Set::FontVariantLigatures(Rc::new([])),
        Set::FontVariantNumeric(Rc::new([])),
        Set::FontVariantEastAsian(Rc::new([])),
        Set::FontVariantPosition(Rc::new([])),
        Set::FontWeight(bold),
        Set::FontFeatureSettings(Rc::new([])),
        Set::FontVariationSettings(Rc::new([])),
        Set::FontKerning(FontKerning::Auto),
        Set::FontStretch(100.0),
        Set::FontSizeAdjust(None),
        Set::FontSize(size),
        Set::LineHeight(height),
        Set::FontFamily(families(input)?),
    ])
}

fn emphasis(input: &mut Parser) -> Parsed<Option<Emphasis>> {
    if let Ok(text) = input.try_parse(|input| input.expect_string_cloned()) {
        // Only the first character is drawn.
        let first: String = text.chars().take(1).collect();
        let mark = (!first.is_empty()).then(|| Emphasis::Text(first.into()));
        return Ok(mark);
    }
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(None);
    }
    let (mut filled, mut shape) = (None, None);
    let is_filled = |word: &str| match word {
        "filled" => Some(true),
        "open" => Some(false),
        _ => None,
    };
    loop {
        if filled.is_none()
            && let Ok(found) = input.try_parse(|input| word(input, is_filled))
        {
            filled = Some(found);
        } else if shape.is_none()
            && let Ok(found) = input.try_parse(|input| word(input, Shape::parse))
        {
            shape = Some(found);
        } else if (filled, shape) == (None, None) {
            return Err(input.new_error_for_next_token());
        } else {
            let filled = filled.unwrap_or(true);
            return Ok(Some(Emphasis::Shape { filled, shape }));
        }
    }
}

fn place(input: &mut Parser) -> Parsed<Place> {
    let mut place = Place::default();
    loop {
        match word(input, |word| Some(word.to_owned()))?.as_str() {
            "auto" | "over" | "from-font" => {}
            "under" => place.under = true,
            "right" => place.right = Some(true),
            "left" => place.right = Some(false),
            _ => return Err(input.new_error_for_next_token()),
        }
        if input.is_exhausted() {
            return Ok(place);
        }
    }
}

fn combine(input: &mut Parser) -> Parsed<TextCombine> {
    let found = word(input, |word| match word {
        "none" => Some(TextCombine::None),
        // The second is what it was before it had its name.
        "all" | "horizontal" => Some(TextCombine::All),
        "digits" => Some(TextCombine::Digits(2)),
        _ => None,
    })?;
    if found != TextCombine::Digits(2) || input.is_exhausted() {
        return Ok(found);
    }
    match u8::try_from(input.expect_integer()?) {
        Ok(most @ 2..=4) => Ok(TextCombine::Digits(most)),
        _ => Err(input.new_error_for_next_token()),
    }
}

fn vertical_align(input: &mut Parser) -> Parsed<VerticalAlign> {
    let named = |name: &str| {
        Some(match name {
            "baseline" => VerticalAlign::Baseline,
            "sub" => VerticalAlign::Sub,
            "super" => VerticalAlign::Super,
            "text-top" => VerticalAlign::TextTop,
            "text-bottom" => VerticalAlign::TextBottom,
            "middle" => VerticalAlign::Middle,
            "top" => VerticalAlign::Top,
            "bottom" => VerticalAlign::Bottom,
            _ => return None,
        })
    };
    match input.try_parse(|input| word(input, named)) {
        Ok(align) => Ok(align),
        Err(_) => length(input).map(VerticalAlign::By),
    }
}

/// Radians.
pub fn angle(input: &mut Parser) -> Parsed<f64> {
    let found = match *input.next()? {
        Token::Number { value: 0.0, .. } => Some(0.0),
        Token::Function(ref name) if calc::is_function(name) => {
            let name = name.clone();
            match calc::function(&name, input, 0)? {
                Term::Angle(found) => Some(found),
                _ => None,
            }
        }
        Token::Dimension {
            value, ref unit, ..
        } => {
            let value = f64::from(value);
            match unit.to_ascii_lowercase().as_str() {
                "deg" => Some(value.to_radians()),
                "grad" => Some((value * 0.9).to_radians()),
                "rad" => Some(value),
                "turn" => Some((value * 360.0).to_radians()),
                _ => None,
            }
        }
        _ => None,
    };
    found.ok_or_else(|| input.new_error_for_next_token())
}

/// How far something goes into the page, which has no size that could have a part.
fn depth(input: &mut Parser) -> Parsed<Length> {
    let length = length(input)?;
    match length.has_part() {
        true => Err(input.new_error_for_next_token()),
        false => Ok(length),
    }
}

fn is_none(input: &mut Parser) -> bool {
    input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
}

fn individual_translate(input: &mut Parser) -> Parsed<Option<[Length; 3]>> {
    if is_none(input) {
        return Ok(None);
    }
    let x = length(input)?;
    let y = input.try_parse(length);
    let z = match y.is_ok() {
        true => input.try_parse(depth).unwrap_or(px(0.0)),
        false => px(0.0),
    };
    Ok(Some([x, y.unwrap_or(px(0.0)), z]))
}

/// Around a line from the middle of a box to this place.
fn turned(axis: [f64; 3], by: f64) -> Matrix {
    let long = axis.iter().map(|one| one * one).sum::<f64>().sqrt();
    // One that goes nowhere turns nothing.
    let (axis, by) = match long > 0.0 && long.is_finite() {
        true => (axis.map(|one| one / long), by),
        false => ([0.0, 0.0, 1.0], 0.0),
    };
    let ([x, y, z], (sin, cos)) = (axis, by.sin_cos());
    let rest = 1.0 - cos;
    matrix(
        [
            cos + x * x * rest,
            y * x * rest + z * sin,
            z * x * rest - y * sin,
        ],
        [
            x * y * rest - z * sin,
            cos + y * y * rest,
            z * y * rest + x * sin,
        ],
        [
            x * z * rest + y * sin,
            y * z * rest - x * sin,
            cos + z * z * rest,
        ],
        [0.0; 3],
    )
}

fn individual_rotate(input: &mut Parser) -> Parsed<Option<Matrix>> {
    if is_none(input) {
        return Ok(None);
    }
    let axis = |input: &mut Parser| {
        let named = |name: &str| match name {
            "x" => Some([1.0, 0.0, 0.0]),
            "y" => Some([0.0, 1.0, 0.0]),
            "z" => Some([0.0, 0.0, 1.0]),
            _ => None,
        };
        match input.try_parse(|input| word(input, named)) {
            Ok(axis) => Ok(axis),
            Err(_) => Ok::<_, ParseError<()>>([number(input)?, number(input)?, number(input)?]),
        }
    };
    let first = input.try_parse(axis).ok();
    let by = angle(input)?;
    let axis = first
        .or_else(|| input.try_parse(axis).ok())
        .unwrap_or([0.0, 0.0, 1.0]);
    Ok(Some(turned(axis, by)))
}

/// How many times as large, which can be a percentage too.
fn factor(input: &mut Parser) -> Parsed<f64> {
    match input.try_parse(|input| input.expect_percentage()) {
        Ok(part) => Ok(f64::from(part)),
        Err(_) => number(input),
    }
}

fn individual_scale(input: &mut Parser) -> Parsed<Option<[f64; 3]>> {
    if is_none(input) {
        return Ok(None);
    }
    let x = factor(input)?;
    let y = input.try_parse(factor).unwrap_or(x);
    let z = input.try_parse(factor).unwrap_or(1.0);
    Ok(Some([x, y, z]))
}

fn transform(input: &mut Parser) -> Parsed<Rc<[Transform]>> {
    if is_none(input) {
        return Ok(Rc::new([]));
    }
    let mut all = Vec::new();
    while let Ok(name) = input.try_parse(|input| input.expect_function().cloned()) {
        let name = name.to_ascii_lowercase();
        let one = input.parse_nested_block(|input| {
            let second = |input: &mut Parser| input.try_parse(|input| input.expect_comma()).is_ok();
            let flat = |a: f64, b: f64, c: f64, d: f64| {
                Transform::Matrix(matrix([a, b, 0.0], [c, d, 0.0], [0.0, 0.0, 1.0], [0.0; 3]))
            };
            let scaled = |x: f64, y: f64, z: f64| {
                let (x, y, z) = ([x, 0.0, 0.0], [0.0, y, 0.0], [0.0, 0.0, z]);
                Transform::Matrix(matrix(x, y, z, [0.0; 3]))
            };
            let none = px(0.0);
            Ok(match name.as_str() {
                "translate" => {
                    let x = length(input)?;
                    let y = if second(input) { length(input)? } else { none };
                    Transform::Translate([x, y, none])
                }
                "translatex" => Transform::Translate([length(input)?, none, none]),
                "translatey" => Transform::Translate([none, length(input)?, none]),
                "translatez" => Transform::Translate([none, none, depth(input)?]),
                "translate3d" => {
                    let x = length(input)?;
                    input.expect_comma()?;
                    let y = length(input)?;
                    input.expect_comma()?;
                    Transform::Translate([x, y, depth(input)?])
                }
                "scale" => {
                    let x = factor(input)?;
                    let y = if second(input) { factor(input)? } else { x };
                    scaled(x, y, 1.0)
                }
                "scalex" => scaled(factor(input)?, 1.0, 1.0),
                "scaley" => scaled(1.0, factor(input)?, 1.0),
                "scalez" => scaled(1.0, 1.0, factor(input)?),
                "scale3d" => {
                    let x = factor(input)?;
                    input.expect_comma()?;
                    let y = factor(input)?;
                    input.expect_comma()?;
                    scaled(x, y, factor(input)?)
                }
                "rotate" | "rotatez" => Transform::Matrix(turned([0.0, 0.0, 1.0], angle(input)?)),
                "rotatex" => Transform::Matrix(turned([1.0, 0.0, 0.0], angle(input)?)),
                "rotatey" => Transform::Matrix(turned([0.0, 1.0, 0.0], angle(input)?)),
                "rotate3d" => {
                    let mut axis = [0.0; 3];
                    for one in &mut axis {
                        *one = number(input)?;
                        input.expect_comma()?;
                    }
                    Transform::Matrix(turned(axis, angle(input)?))
                }
                "skew" => {
                    let x = angle(input)?.tan();
                    let y = if second(input) {
                        angle(input)?.tan()
                    } else {
                        0.0
                    };
                    flat(1.0, y, x, 1.0)
                }
                "skewx" => flat(1.0, 0.0, angle(input)?.tan(), 1.0),
                "skewy" => flat(1.0, angle(input)?.tan(), 0.0, 1.0),
                "matrix" => {
                    let [a, b, c, d, x, y] = numbers(input)?;
                    let z = [0.0, 0.0, 1.0];
                    Transform::Matrix(matrix([a, b, 0.0], [c, d, 0.0], z, [x, y, 0.0]))
                }
                "matrix3d" => {
                    let all: Matrix = numbers(input)?;
                    if [all[3], all[7], all[11], all[15]] != [0.0, 0.0, 0.0, 1.0] {
                        return Err(input.new_error_for_next_token());
                    }
                    Transform::Matrix(all)
                }
                _ => return Err(input.new_error_for_next_token()),
            })
        })?;
        all.push(one);
    }
    match all.is_empty() {
        true => Err(input.new_error_for_next_token()),
        false => Ok(all.into()),
    }
}

/// So many numbers with commas between them.
fn numbers<const COUNT: usize>(input: &mut Parser) -> Parsed<[f64; COUNT]> {
    let mut all = [0.0; COUNT];
    for (at, one) in all.iter_mut().enumerate() {
        if at > 0 {
            input.expect_comma()?;
        }
        *one = number(input)?;
    }
    Ok(all)
}

fn layers<T>(
    input: &mut Parser,
    mut parse: impl FnMut(&mut Parser) -> Parsed<T>,
) -> Parsed<Layers<T>> {
    let all = input.parse_comma_separated(|input| parse(input))?;
    Ok(Rc::new(all))
}

fn filter_ops(input: &mut Parser) -> Parsed<Rc<[FilterOp]>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(Rc::new([]));
    }
    let mut ops = Vec::new();
    while !input.is_exhausted() {
        let name = input.expect_function()?.to_ascii_lowercase();
        let op = input.parse_nested_block(|input| match name.as_str() {
            "blur" => {
                let r = if input.is_exhausted() {
                    px(0.0)
                } else {
                    not_negative(input)?
                };
                Ok(FilterOp::Blur(r))
            }
            "opacity" => {
                let a = if input.is_exhausted() {
                    1.0
                } else if let Ok(p) = input.try_parse(|i| i.expect_percentage()) {
                    f64::from(p)
                } else {
                    number(input)?
                };
                Ok(FilterOp::Opacity(a.clamp(0.0, 1.0)))
            }
            "drop-shadow" => {
                let mut col = None;
                let mut nums = Vec::new();
                while !input.is_exhausted() {
                    if col.is_none()
                        && let Ok(c) = input.try_parse(color)
                    {
                        col = Some(c);
                        continue;
                    }
                    nums.push(length(input)?);
                }
                if !(2..=3).contains(&nums.len()) {
                    return Err(input.new_error_for_next_token());
                }
                let blur = nums.get(2).copied().unwrap_or(px(0.0));
                if blur.value < 0.0 {
                    return Err(input.new_error_for_next_token());
                }
                Ok(FilterOp::DropShadow(Shadow {
                    x: nums[0],
                    y: nums[1],
                    blur,
                    spread: px(0.0),
                    color: col.unwrap_or(Color::Current),
                    inset: false,
                }))
            }
            _ => Err(input.new_error_for_next_token()),
        })?;
        ops.push(op);
    }
    if ops.is_empty() {
        Err(input.new_error_for_next_token())
    } else {
        Ok(ops.into())
    }
}

/// How round the four corners of a box are, along both of its sides.
fn corners(input: &mut Parser) -> Parsed<[[Length; 2]; 4]> {
    let across = four(input, not_negative)?;
    let down = match input.try_parse(|input| input.expect_delim('/')) {
        Ok(()) => four(input, not_negative)?,
        Err(_) => across,
    };
    Ok(std::array::from_fn(|at| [across[at], down[at]]))
}

fn middle(input: &mut Parser) -> Parsed<[Length; 2]> {
    let at = input.try_parse(|input| input.expect_ident_matching("at"));
    match at.is_ok() {
        true => position(input),
        false => Ok([part(0.5); 2]),
    }
}

fn part(value: f64) -> Length {
    Length {
        value,
        unit: Unit::Percent,
    }
}

/// Whether what is in a shape twice is outside of it.
fn even_odd(input: &mut Parser) -> Parsed<bool> {
    let rule = input.try_parse(|input| {
        word(input, |word| match word {
            "nonzero" => Some(false),
            "evenodd" => Some(true),
            _ => None,
        })
    });
    if rule.is_ok() {
        input.expect_comma()?;
    }
    Ok(rule.unwrap_or(false))
}

/// What is on the other side of a length.
fn rest_of(lengths: &[Length]) -> Length {
    let less = |&one: &Length| Calc::Times(-1.0, Box::new(Calc::of_length(one)));
    let all = std::iter::once(Calc::Line(1.0, 0.0)).chain(lengths.iter().map(less));
    Calc::Sum(all.collect()).length()
}

fn basic_shape(input: &mut Parser) -> Parsed<BasicShape> {
    let name = input.expect_function()?.to_ascii_lowercase();
    let to = |input: &mut Parser| {
        let side = |word: &str| match word {
            "closest-side" => Some(Radius::Near),
            "farthest-side" => Some(Radius::Far),
            _ => None,
        };
        match input.try_parse(|input| word(input, side)) {
            Ok(found) => Ok(found),
            Err(_) => not_negative(input).map(Radius::Length),
        }
    };
    let round = |input: &mut Parser| {
        let is_round = input.try_parse(|input| input.expect_ident_matching("round"));
        match is_round.is_ok() {
            true => corners(input),
            false => Ok([[px(0.0); 2]; 4]),
        }
    };
    input.parse_nested_block(|input| match name.as_str() {
        "circle" => Ok(BasicShape::Circle {
            radius: input.try_parse(to).unwrap_or(Radius::Near),
            center: middle(input)?,
        }),
        "ellipse" => {
            let both = input.try_parse(|input| Ok::<_, ParseError<()>>([to(input)?, to(input)?]));
            Ok(BasicShape::Ellipse {
                radius: both.unwrap_or([Radius::Near; 2]),
                center: middle(input)?,
            })
        }
        "inset" => Ok(BasicShape::Inset(
            four(input, length)?,
            Box::new(round(input)?),
        )),
        // From the top left corner of the box.
        "rect" => {
            let mut sides = [part(0.0), part(1.0), part(1.0), part(0.0)];
            for side in &mut sides {
                *side = auto(input)?.unwrap_or(*side);
            }
            let [top, right, bottom, left] = sides;
            let sides = [top, rest_of(&[right]), rest_of(&[bottom]), left];
            Ok(BasicShape::Inset(sides, Box::new(round(input)?)))
        }
        "xywh" => {
            let (x, y) = (length(input)?, length(input)?);
            let (width, height) = (not_negative(input)?, not_negative(input)?);
            let sides = [y, rest_of(&[x, width]), rest_of(&[y, height]), x];
            Ok(BasicShape::Inset(sides, Box::new(round(input)?)))
        }
        "polygon" => {
            let rule = even_odd(input)?;
            let point = |input: &mut Parser| Ok([length(input)?, length(input)?]);
            Ok(BasicShape::Polygon(
                rule,
                input.parse_comma_separated(point)?,
            ))
        }
        "path" => {
            let rule = even_odd(input)?;
            let path = input.expect_string()?.clone();
            let path = BezPath::from_svg(&path).ok();
            let path = path.filter(BezPath::is_finite);
            let path = path.ok_or_else(|| input.new_error_for_next_token())?;
            Ok(BasicShape::Path(rule, path))
        }
        _ => Err(input.new_error_for_next_token()),
    })
}

fn shape_outside(input: &mut Parser) -> Parsed<BasicShape> {
    if is_none(input) {
        return Ok(BasicShape::None);
    }
    match basic_shape(input)? {
        // Text only knows how to go around the others.
        BasicShape::Path(..) => Err(input.new_error_for_next_token()),
        shape => Ok(shape),
    }
}

fn clip_path(input: &mut Parser) -> Parsed<Option<ClipPath>> {
    if is_none(input) {
        return Ok(None);
    }
    let area = |input: &mut Parser| {
        word(input, |word| match word {
            // Those for an SVG are one of the others for a box of a page.
            "border-box" | "stroke-box" | "view-box" => Some(BgBox::Border),
            "padding-box" => Some(BgBox::Padding),
            "content-box" | "fill-box" => Some(BgBox::Content),
            _ => None,
        })
    };
    let first = input.try_parse(area).ok();
    let shape = match (first, input.is_exhausted()) {
        (Some(_), true) => BasicShape::None,
        _ => basic_shape(input)?,
    };
    let area = first.or_else(|| input.try_parse(area).ok());
    Ok(Some(ClipPath {
        shape,
        area: area.unwrap_or(BgBox::Border),
    }))
}

fn autospace(input: &mut Parser) -> Parsed<TextAutospace> {
    if let Ok(found) = input.try_parse(|input| word(input, TextAutospace::parse)) {
        if input.is_exhausted() {
            return Ok(found);
        }
        let mut alpha = found == TextAutospace::Alpha;
        let mut numeric = found == TextAutospace::Numeric;
        if !(alpha || numeric) {
            return Err(input.new_error_for_next_token());
        }
        while !input.is_exhausted() {
            let next = word(input, TextAutospace::parse)?;
            match next {
                TextAutospace::Alpha if !alpha => alpha = true,
                TextAutospace::Numeric if !numeric => numeric = true,
                _ => return Err(input.new_error_for_next_token()),
            }
        }
        return Ok(match (alpha, numeric) {
            (true, true) => TextAutospace::Both,
            (true, false) => TextAutospace::Alpha,
            (false, true) => TextAutospace::Numeric,
            (false, false) => TextAutospace::NoAutospace,
        });
    }
    Err(input.new_error_for_next_token())
}

fn hanging_punctuation(input: &mut Parser) -> Parsed<HangingPunctuation> {
    let mut out = HangingPunctuation::default();
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(out);
    }
    while !input.is_exhausted() {
        let one = word(input, |w| Some(w.to_owned()))?;
        match one.as_str() {
            "first" if !out.first => out.first = true,
            "last" if !out.last => out.last = true,
            "force-end" if !out.force_end && !out.allow_end => out.force_end = true,
            "allow-end" if !out.allow_end && !out.force_end => out.allow_end = true,
            _ => return Err(input.new_error_for_next_token()),
        }
    }
    Ok(out)
}

fn shadow(input: &mut Parser, allow_box: bool) -> Parsed<Shadow> {
    let mut inset = false;
    let mut shade = None;
    let mut lengths = Vec::new();
    while !input.is_exhausted() {
        if allow_box
            && !inset
            && input
                .try_parse(|input| input.expect_ident_matching("inset"))
                .is_ok()
        {
            inset = true;
        } else if shade.is_none()
            && let Ok(found) = input.try_parse(color)
        {
            shade = Some(found);
        } else if lengths.len() < if allow_box { 4 } else { 3 } {
            lengths.push(length(input)?);
        } else {
            return Err(input.new_error_for_next_token());
        }
    }
    if lengths.len() < 2 {
        return Err(input.new_error_for_next_token());
    }
    let blur = lengths.get(2).copied().unwrap_or(px(0.0));
    if blur.value < 0.0 {
        return Err(input.new_error_for_next_token());
    }
    Ok(Shadow {
        x: lengths[0],
        y: lengths[1],
        blur,
        spread: lengths.get(3).copied().unwrap_or(px(0.0)),
        color: shade.unwrap_or(Color::Current),
        inset,
    })
}

fn none_or_image(input: &mut Parser, base: &str) -> Parsed<Option<BgImage>> {
    match input.try_parse(|input| input.expect_ident_matching("none")) {
        Ok(()) => Ok(None),
        Err(_) => bg_image(input, base).map(Some),
    }
}

fn image_repeat(input: &mut Parser) -> Parsed<[Repeat; 2]> {
    let parse = |input: &mut Parser| {
        word(input, |word| match word {
            "stretch" => Some(Repeat::Once),
            "no-repeat" => None,
            _ => Repeat::parse(word),
        })
    };
    let first = parse(input)?;
    Ok([first, input.try_parse(parse).unwrap_or(first)])
}

fn image_slice(input: &mut Parser) -> Parsed<ImageSlice> {
    let is_fill = |input: &mut Parser| {
        let fill = input.try_parse(|input| input.expect_ident_matching("fill"));
        fill.is_ok()
    };
    let before = is_fill(input);
    let sides = four(input, |input| {
        let number = input.try_parse(number);
        let side = match number {
            Ok(number) => px(number),
            Err(_) => part(f64::from(input.expect_percentage()?)),
        };
        match side.value >= 0.0 {
            true => Ok(side),
            false => Err(input.new_error_for_next_token()),
        }
    })?;
    let fill = before || is_fill(input);
    Ok(ImageSlice { sides, fill })
}

fn image_outset(input: &mut Parser) -> Parsed<ImageSide> {
    match input.try_parse(number) {
        Ok(number) if number >= 0.0 => Ok(ImageSide::Times(number)),
        Ok(_) => Err(input.new_error_for_next_token()),
        Err(_) => not_negative(input).map(ImageSide::Length),
    }
}

fn image_width(input: &mut Parser) -> Parsed<ImageSide> {
    match input.try_parse(|input| input.expect_ident_matching("auto")) {
        Ok(()) => Ok(ImageSide::Auto),
        Err(_) => image_outset(input),
    }
}

type ImageSizes = (ImageSlice, Option<[ImageSide; 4]>, Option<[ImageSide; 4]>);

/// Where an image around a box is cut, then how wide it is, and how far it goes out of that.
fn image_sizes(input: &mut Parser) -> Parsed<ImageSizes> {
    let slice = image_slice(input)?;
    let (mut width, mut outset) = (None, None);
    if input.try_parse(|input| input.expect_delim('/')).is_ok() {
        width = input.try_parse(|input| four(input, image_width)).ok();
        if input.try_parse(|input| input.expect_delim('/')).is_ok() {
            outset = Some(four(input, image_outset)?);
        } else if width.is_none() {
            return Err(input.new_error_for_next_token());
        }
    }
    Ok((slice, width, outset))
}

/// The image next to a part of a list. A gradient has no size there that all browsers agree on.
fn mark_image(input: &mut Parser, base: &str) -> Parsed<BgImage> {
    match bg_image(input, base)? {
        BgImage::Gradient(_) => Err(input.new_error_for_next_token()),
        image => Ok(image),
    }
}

fn bg_image(input: &mut Parser, base: &str) -> Parsed<BgImage> {
    if let Ok(url) = input.try_parse(|input| input.expect_url()) {
        return Ok(BgImage::Url {
            link: Rc::from(url.as_ref()),
            base: Rc::from(base),
        });
    }
    gradient(input).map(BgImage::Gradient)
}

fn bg_size(input: &mut Parser) -> Parsed<BgSize> {
    let all = |name: &str| match name {
        "contain" => Some(BgSize::Contain),
        "cover" => Some(BgSize::Cover),
        _ => None,
    };
    if let Ok(found) = input.try_parse(|input| word(input, all)) {
        return Ok(found);
    }
    let width = size(input, "auto")?;
    let height = input.try_parse(|input| size(input, "auto")).unwrap_or(None);
    Ok(BgSize::Lengths([width, height]))
}

fn bg_repeat(input: &mut Parser) -> Parsed<[Repeat; 2]> {
    let both = |name: &str| match name {
        "repeat-x" => Some([Repeat::Again, Repeat::Once]),
        "repeat-y" => Some([Repeat::Once, Repeat::Again]),
        _ => None,
    };
    if let Ok(both) = input.try_parse(|input| word(input, both)) {
        return Ok(both);
    }
    let first = word(input, Repeat::parse)?;
    let second = input.try_parse(|input| word(input, Repeat::parse));
    Ok([first, second.unwrap_or(first)])
}

fn gradient(input: &mut Parser) -> Parsed<Gradient> {
    let name = input.expect_function()?.to_ascii_lowercase();
    let (kind_tag, repeat) = match name.as_str() {
        "linear-gradient" => (0u8, false),
        "repeating-linear-gradient" => (0, true),
        "radial-gradient" => (1, false),
        "repeating-radial-gradient" => (1, true),
        "conic-gradient" => (2, false),
        "repeating-conic-gradient" => (2, true),
        _ => return Err(input.new_error_for_next_token()),
    };
    input.parse_nested_block(|input| {
        let half = Length {
            value: 0.5,
            unit: Unit::Percent,
        };
        let kind = match kind_tag {
            0 => {
                let to = input.try_parse(|input| {
                    let to = toward(input)?;
                    input.expect_comma()?;
                    Ok::<_, ParseError<()>>(to)
                });
                GradientKind::Linear(to.unwrap_or(Toward::Side(0.0, 1.0)))
            }
            1 => {
                let prelude = input.try_parse(|input| {
                    let mut circle = None;
                    let mut size = None;
                    let mut explicit = None;
                    let mut at = None;
                    loop {
                        if circle.is_none() {
                            if input
                                .try_parse(|i| i.expect_ident_matching("circle"))
                                .is_ok()
                            {
                                circle = Some(true);
                                continue;
                            }
                            if input
                                .try_parse(|i| i.expect_ident_matching("ellipse"))
                                .is_ok()
                            {
                                circle = Some(false);
                                continue;
                            }
                        }
                        if size.is_none() && explicit.is_none() {
                            if let Ok(found) = input.try_parse(|i| {
                                word(i, |w| match w {
                                    "closest-side" => Some(RadialSize::ClosestSide),
                                    "farthest-side" => Some(RadialSize::FarthestSide),
                                    "closest-corner" => Some(RadialSize::ClosestCorner),
                                    "farthest-corner" => Some(RadialSize::FarthestCorner),
                                    _ => None,
                                })
                            }) {
                                size = Some(found);
                                continue;
                            }
                            if let Ok(l1) = input.try_parse(length) {
                                let l2 = input.try_parse(length).ok();
                                explicit = Some([l1, l2.unwrap_or(l1)]);
                                if circle.is_none() {
                                    circle = Some(l2.is_none());
                                }
                                continue;
                            }
                        }
                        if at.is_none()
                            && input.try_parse(|i| i.expect_ident_matching("at")).is_ok()
                        {
                            at = Some(position(input)?);
                            continue;
                        }
                        break;
                    }
                    input.expect_comma()?;
                    Ok::<_, ParseError<()>>((
                        circle.unwrap_or(false),
                        size.unwrap_or(RadialSize::FarthestCorner),
                        at.unwrap_or([half, half]),
                        explicit,
                    ))
                });
                let (circle, size, at, explicit) =
                    prelude.unwrap_or((false, RadialSize::FarthestCorner, [half, half], None));
                GradientKind::Radial {
                    circle,
                    size,
                    at,
                    explicit,
                }
            }
            _ => {
                let prelude = input.try_parse(|input| {
                    let mut from = 0.0;
                    let mut at = [half, half];
                    if input.try_parse(|i| i.expect_ident_matching("from")).is_ok() {
                        from = angle(input)?;
                    }
                    if input.try_parse(|i| i.expect_ident_matching("at")).is_ok() {
                        at = position(input)?;
                    }
                    input.expect_comma()?;
                    Ok::<_, ParseError<()>>((from, at))
                });
                let (from, at) = prelude.unwrap_or((0.0, [half, half]));
                GradientKind::Conic { from, at }
            }
        };
        let stop_pos = |input: &mut Parser| -> Parsed<Length> {
            if kind_tag == 2
                && let Ok(rad) = input.try_parse(angle)
            {
                return Ok(Length {
                    value: rad / std::f64::consts::TAU,
                    unit: Unit::Percent,
                });
            }
            length(input)
        };
        // Each color has up to two places, between which nothing changes.
        let stops = input.parse_comma_separated(|input| {
            let color = color(input)?;
            let first = input.try_parse(stop_pos).ok();
            let second = input.try_parse(stop_pos).ok();
            let second = second.map(|place| (color, Some(place)));
            Ok::<_, ParseError<()>>([Some((color, first)), second])
        })?;
        let stops: Vec<_> = stops.into_iter().flatten().flatten().collect();
        if stops.len() < 2 {
            return Err(input.new_error_for_next_token());
        }
        Ok(Gradient {
            kind,
            repeat,
            stops,
        })
    })
}

fn toward(input: &mut Parser) -> Parsed<Toward> {
    if let Ok(angle) = input.try_parse(angle) {
        return Ok(Toward::Angle(angle));
    }
    input.expect_ident_matching("to")?;
    let side = |name: &str| {
        Some(match name {
            "left" => (-1.0, 0.0),
            "right" => (1.0, 0.0),
            "top" => (0.0, -1.0),
            "bottom" => (0.0, 1.0),
            _ => return None,
        })
    };
    let first = word(input, side)?;
    let second = input.try_parse(|input| word(input, side));
    let (x, y) = second.unwrap_or((0.0, 0.0));
    // Not two on the same line.
    if first.0 * x != 0.0 || first.1 * y != 0.0 {
        return Err(input.new_error_for_next_token());
    }
    Ok(Toward::Side(first.0 + x, first.1 + y))
}

/// Where an image is, which can also be from another side, such as `right 10px bottom 5px`.
fn position(input: &mut Parser) -> Parsed<[Length; 2]> {
    let from_sides = |input: &mut Parser| {
        let mut place = [None; 2];
        let mut count = 0;
        for _ in 0..2 {
            let named = |name: &str| match name {
                "left" => Some((Some(0), 0.0)),
                "right" => Some((Some(0), 1.0)),
                "top" => Some((Some(1), 0.0)),
                "bottom" => Some((Some(1), 1.0)),
                "center" => Some((None, 0.5)),
                _ => None,
            };
            let (axis, part) = word(input, named)?;
            let more = match axis {
                Some(_) => input.try_parse(length).ok(),
                None => None,
            };
            count += usize::from(more.is_some());
            let mut calc = vec![Calc::Line(part, 0.0)];
            if let Some(more) = more {
                let sign = if part == 1.0 { -1.0 } else { 1.0 };
                calc.push(Calc::Times(sign, Box::new(Calc::of_length(more))));
            }
            let axis = axis.unwrap_or(usize::from(place[0].is_some()));
            if place[axis].is_some() {
                return Err(input.new_error_for_next_token());
            }
            place[axis] = Some(Calc::Sum(calc).length());
        }
        match place {
            // One word and one length are not from two sides.
            [Some(across), Some(down)] if count > 0 => Ok([across, down]),
            _ => Err(input.new_error_for_next_token()),
        }
    };
    input.try_parse(from_sides).or_else(|_| pair(input))
}

fn origin(input: &mut Parser) -> Parsed<[Length; 2]> {
    let found = pair(input)?;
    // A third one is for depth, which only matters for what is turned around a point behind the page.
    match input.try_parse(length) {
        Ok(deep) if deep.value != 0.0 => Err(input.new_error_for_next_token()),
        _ => Ok(found),
    }
}

fn pair(input: &mut Parser) -> Parsed<[Length; 2]> {
    let part = |value| Length {
        value,
        unit: Unit::Percent,
    };
    // Whether the word is for the side that is not its place, and where that is.
    let side = |input: &mut Parser| {
        let named = |name: &str| {
            Some(match name {
                "left" => (Some(0), part(0.0)),
                "right" => (Some(0), part(1.0)),
                "top" => (Some(1), part(0.0)),
                "bottom" => (Some(1), part(1.0)),
                "center" => (None, part(0.5)),
                _ => return None,
            })
        };
        match input.try_parse(|input| word(input, named)) {
            Ok(found) => Ok(found),
            Err(_) => length(input).map(|length| (None, length)),
        }
    };
    let first = side(input)?;
    let second = input.try_parse(side).unwrap_or((None, part(0.5)));
    Ok(match (first.0, second.0) {
        (Some(1), _) | (_, Some(0)) => [second.1, first.1],
        _ => [first.1, second.1],
    })
}

/// Which elements a rule is for.
#[derive(Debug, Clone, PartialEq)]
pub struct Selector {
    /// From the last one to the first, each with how it relates to the one before it here.
    parts: Vec<(Relation, Vec<Simple>)>,
    /// How many names, classes and tags it has, as more of them win.
    pub weight: (u32, u32, u32),
    /// A part that is valid, but that nothing here can tell about an element.
    pub unsupported: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Relation {
    /// The element itself.
    Same,
    Inside,
    Child,
    Next,
    After,
}

#[derive(Debug, Clone, PartialEq)]
enum Simple {
    Any,
    Tag(String),
    Class(String),
    Id(String),
    /// The sign before `=` or a space without one, and the value.
    Attribute(String, char, String),
    HasAttribute(String),
    First,
    Last,
    Only(bool),
    Nth {
        a: i32,
        b: i32,
        from_end: bool,
        of_type: bool,
        filter: Option<Rc<[Selector]>>,
    },
    Empty,
    Root,
    Scope,
    Nest,
    Link,
    Lang(Vec<String>),
    /// `::before`, `::after` or `::first-letter`, as a child of the element that it is for.
    Generated(&'static str),
    /// Such as `:hover`, which a page that nobody touches does not have.
    Never,
    Not(Rc<[Selector]>),
    Is(Rc<[Selector]>),
    Where(Rc<[Selector]>),
    Has(Rc<[Selector]>),
}

/// Memoizes expensive nested selector checks (`:is`, `:where`, `:not`, `:nth-child(... of ...)`).
#[derive(Default)]
pub struct SelectorCache {
    lists: HashMap<(usize, usize, usize), bool>,
    nth: HashMap<(usize, usize), Vec<usize>>,
}

impl Selector {
    pub fn matches_cached(
        &self,
        document: &Document,
        at: usize,
        cache: &mut SelectorCache,
    ) -> bool {
        self.matches_from(document, at, 0, None, cache)
    }

    /// Whether it is for something with this name that is only in the style sheet.
    pub fn is_for(&self, name: &str) -> bool {
        let is_it = |one: &Simple| matches!(one, Simple::Generated(found) if *found == name);
        self.parts[0].1.iter().any(is_it)
    }

    /// Whether it is for that in this element.
    pub fn generates(&self, document: &Document, at: usize, name: &str) -> bool {
        let mut cache = SelectorCache::default();
        self.is_for(name) && self.matches_from(document, at, 1, None, &mut cache)
    }

    fn matches_from(
        &self,
        document: &Document,
        at: usize,
        part: usize,
        scope: Option<usize>,
        cache: &mut SelectorCache,
    ) -> bool {
        let Some((_, simple)) = self.parts.get(part) else {
            return true;
        };
        if !simple
            .iter()
            .all(|one| one.matches(document, at, scope, cache))
        {
            return false;
        }
        let Some((relation, _)) = self.parts.get(part + 1) else {
            return true;
        };
        let mut next = at;
        loop {
            let found = match relation {
                Relation::Inside | Relation::Child => document.owner(next),
                Relation::Next | Relation::After | Relation::Same => before(document, next),
            };
            let Some(found) = found else {
                return false;
            };
            if self.matches_from(document, found, part + 1, scope, cache) {
                return true;
            }
            if matches!(relation, Relation::Child | Relation::Next) {
                return false;
            }
            next = found;
        }
    }
}

/// The elements next to one, with itself.
fn siblings(document: &Document, at: usize) -> impl DoubleEndedIterator<Item = usize> {
    let parent = document.nodes[at].parent;
    let all = parent.map_or(&[][..], |parent| &document.nodes[parent].children);
    let all = all.iter().copied();
    all.filter(|&one| {
        let element = document.element(one);
        element.is_some_and(|element| !element.is_generated())
    })
}

fn before(document: &Document, at: usize) -> Option<usize> {
    siblings(document, at).take_while(|&one| one != at).last()
}

fn after(document: &Document, at: usize) -> Vec<usize> {
    let mut past = false;
    siblings(document, at)
        .filter(|&one| {
            let keep = past;
            if one == at {
                past = true;
            }
            keep
        })
        .collect()
}

fn descendants(document: &Document, at: usize, out: &mut Vec<usize>) {
    for &child in &document.nodes[at].children {
        if document
            .element(child)
            .is_some_and(|element| !element.is_generated())
        {
            out.push(child);
            descendants(document, child, out);
        }
    }
}

fn matches_nth(a: i32, b: i32, pos: usize) -> bool {
    let (a, b, pos) = (i64::from(a), i64::from(b), pos as i64);
    if a == 0 {
        return pos == b;
    }
    let diff = pos - b;
    diff % a == 0 && diff / a >= 0
}

fn matches_lang(language: &str, range: &str) -> bool {
    if range == "*" {
        return true;
    }
    let mut actual = language.split('-');
    let mut expected = range.split('-').peekable();
    let (Some(first_actual), Some(first_expected)) = (actual.next(), expected.next()) else {
        return false;
    };
    if first_expected != "*" && !first_actual.eq_ignore_ascii_case(first_expected) {
        return false;
    }
    while let Some(part) = expected.next() {
        if part == "*" {
            continue;
        }
        loop {
            let Some(next) = actual.next() else {
                return false;
            };
            if next.eq_ignore_ascii_case(part) {
                break;
            }
            if next.len() == 1 && expected.peek().is_some() {
                return false;
            }
        }
    }
    true
}

impl Simple {
    fn matches(
        &self,
        document: &Document,
        at: usize,
        scope: Option<usize>,
        cache: &mut SelectorCache,
    ) -> bool {
        let Some(element) = document.element(at) else {
            return false;
        };
        if element.is_generated() {
            return matches!(self, Self::Generated(name) if element.name == *name);
        }
        let get = |name: &str| get(element, name);
        match self {
            Self::Any => true,
            Self::Tag(name) => element.name == *name,
            Self::Class(name) => {
                get("class").is_some_and(|all| all.split_ascii_whitespace().any(|one| one == name))
            }
            Self::Id(name) => get("id") == Some(name),
            Self::HasAttribute(name) => get(name).is_some(),
            Self::Attribute(name, sign, value) => get(name).is_some_and(|found| match sign {
                '~' => found.split_ascii_whitespace().any(|one| one == value),
                '|' => found
                    .strip_prefix(value.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('-')),
                '^' => !value.is_empty() && found.starts_with(value.as_str()),
                '$' => !value.is_empty() && found.ends_with(value.as_str()),
                '*' => !value.is_empty() && found.contains(value.as_str()),
                _ => found == value,
            }),
            Self::First => siblings(document, at).next() == Some(at),
            Self::Last => siblings(document, at).next_back() == Some(at),
            Self::Only(of_type) => siblings(document, at).all(|one| {
                one == at
                    || (*of_type
                        && document
                            .element(one)
                            .is_some_and(|other| other.name != element.name))
            }),
            Self::Nth {
                a,
                b,
                from_end,
                of_type,
                filter,
            } => {
                let pos = if let Some(filter) = filter {
                    let parent = document.nodes[at].parent.unwrap_or(usize::MAX);
                    let key = (parent, Rc::as_ptr(filter) as *const () as usize);
                    if !cache.nth.contains_key(&key) {
                        let list: Vec<usize> = siblings(document, at)
                            .filter(|&one| {
                                (!*of_type
                                    || document
                                        .element(one)
                                        .is_some_and(|other| other.name == element.name))
                                    && list_matches(filter, document, one, None, cache)
                            })
                            .collect();
                        cache.nth.insert(key, list);
                    }
                    let list = &cache.nth[&key];
                    match list.binary_search(&at) {
                        Ok(idx) if *from_end => Some(list.len() - 1 - idx),
                        Ok(idx) => Some(idx),
                        Err(_) => return false,
                    }
                } else {
                    let matched = |one: &usize| {
                        !*of_type
                            || document
                                .element(*one)
                                .is_some_and(|other| other.name == element.name)
                    };
                    match from_end {
                        false => siblings(document, at).filter(matched).position(|x| x == at),
                        true => siblings(document, at)
                            .rev()
                            .filter(matched)
                            .position(|x| x == at),
                    }
                };
                pos.is_some_and(|pos| matches_nth(*a, *b, pos + 1))
            }
            Self::Empty => {
                document.nodes[at]
                    .children
                    .iter()
                    .all(|&child| match &document.nodes[child].kind {
                        crate::doc::Kind::Element(one) => one.is_generated(),
                        crate::doc::Kind::Text(text) => text.is_empty(),
                    })
            }
            Self::Root => document.nodes[at].parent.is_none(),
            Self::Scope => scope.map_or(document.nodes[at].parent.is_none(), |scope| at == scope),
            Self::Nest => false,
            Self::Link => element.name == "a" && get("href").is_some(),
            Self::Lang(ranges) => document
                .language(at)
                .is_some_and(|lang| ranges.iter().any(|range| matches_lang(lang, range))),
            Self::Generated(_) | Self::Never => false,
            Self::Not(all) => !list_matches(all, document, at, scope, cache),
            Self::Is(all) | Self::Where(all) => list_matches(all, document, at, scope, cache),
            Self::Has(all) => all.iter().any(|sel| {
                let first_rel = sel
                    .parts
                    .last()
                    .map_or(Relation::Inside, |(relation, _)| *relation);
                let mut candidates = Vec::new();
                match first_rel {
                    Relation::Next => {
                        if let Some(next) = after(document, at).into_iter().next() {
                            if sel.parts.len() > 2 {
                                candidates.extend(after(document, at));
                                let roots = candidates.clone();
                                for root in roots {
                                    descendants(document, root, &mut candidates);
                                }
                            } else {
                                candidates.push(next);
                            }
                        }
                    }
                    Relation::After => {
                        candidates = after(document, at);
                        if sel.parts.len() > 2 {
                            let roots = candidates.clone();
                            for root in roots {
                                descendants(document, root, &mut candidates);
                            }
                        }
                    }
                    Relation::Child if sel.parts.len() == 2 => {
                        candidates.extend(document.nodes[at].children.iter().copied().filter(
                            |&child| {
                                document
                                    .element(child)
                                    .is_some_and(|one| !one.is_generated())
                            },
                        ));
                    }
                    Relation::Inside | Relation::Child | Relation::Same => {
                        descendants(document, at, &mut candidates);
                    }
                }
                candidates
                    .into_iter()
                    .any(|candidate| sel.matches_from(document, candidate, 0, Some(at), cache))
            }),
        }
    }

    fn weight(&self) -> (u32, u32, u32) {
        let best = |all: &[Selector]| all.iter().map(|one| one.weight).max().unwrap_or((0, 0, 0));
        match self {
            Self::Any | Self::Where(_) | Self::Scope | Self::Nest => (0, 0, 0),
            Self::Tag(_) | Self::Generated(_) => (0, 0, 1),
            Self::Id(_) => (1, 0, 0),
            Self::Not(all) | Self::Is(all) | Self::Has(all) => best(all),
            Self::Nth {
                filter: Some(all), ..
            } => add((0, 1, 0), best(all)),
            _ => (0, 1, 0),
        }
    }
}

/// `epub|type` in a style sheet is `epub:type` in a document, and may be written with another prefix.
fn get<'a>(element: &'a Element, name: &str) -> Option<&'a str> {
    element.get(name).or_else(|| {
        let suffix = format!(":{}", name.strip_prefix('|')?);
        let mut all = element.attributes.iter();
        let found = all.find(|(key, _)| key.ends_with(&suffix));
        found.map(|(_, value)| value.as_str())
    })
}

fn add(a: (u32, u32, u32), b: (u32, u32, u32)) -> (u32, u32, u32) {
    (a.0 + b.0, a.1 + b.1, a.2 + b.2)
}

const MAX_SELECTOR_DEPTH: usize = 16;

fn selector(input: &mut Parser) -> Parsed<Selector> {
    selector_at(input, 0, false)
}

fn list_matches(
    all: &Rc<[Selector]>,
    document: &Document,
    at: usize,
    scope: Option<usize>,
    cache: &mut SelectorCache,
) -> bool {
    let key = (
        at,
        scope.unwrap_or(usize::MAX),
        Rc::as_ptr(all) as *const () as usize,
    );
    if let Some(&hit) = cache.lists.get(&key) {
        return hit;
    }
    let matched = all
        .iter()
        .any(|one| one.matches_from(document, at, 0, scope, cache));
    cache.lists.insert(key, matched);
    matched
}

fn nested_selector(input: &mut Parser, parent: &Rc<[Selector]>) -> Parsed<Selector> {
    input.skip_whitespace();
    let leading = input.try_parse(|input| {
        let state = input.state();
        match input.next()? {
            Token::Delim('>' | '+' | '~') => {
                input.reset(&state);
                Ok(())
            }
            _ => Err(input.new_error_for_next_token::<()>()),
        }
    });
    let mut sel = selector_at(input, 0, leading.is_ok())?;
    let mut had_nest = replace_nest(&mut sel, parent);
    if leading.is_ok() {
        // Replace the leading `:scope` inserted by `selector_at(..., true)` with `:is(parent)`.
        if let Some((_, last)) = sel.parts.last_mut() {
            for one in last {
                if matches!(one, Simple::Scope) {
                    *one = Simple::Is(Rc::clone(parent));
                    had_nest = true;
                }
            }
        }
    }
    if !had_nest {
        sel.parts
            .push((Relation::Inside, vec![Simple::Is(Rc::clone(parent))]));
    }
    sel.weight = sel
        .parts
        .iter()
        .flat_map(|(_, all)| all)
        .map(Simple::weight)
        .fold((0, 0, 0), add);
    Ok(sel)
}

fn has_nest(selector: &Selector) -> bool {
    selector.parts.iter().any(|(_, simple)| {
        simple.iter().any(|one| match one {
            Simple::Nest => true,
            Simple::Not(list) | Simple::Is(list) | Simple::Where(list) | Simple::Has(list) => {
                list.iter().any(has_nest)
            }
            Simple::Nth {
                filter: Some(list), ..
            } => list.iter().any(has_nest),
            _ => false,
        })
    })
}

fn replace_nest(selector: &mut Selector, parent: &Rc<[Selector]>) -> bool {
    if !has_nest(selector) {
        return false;
    }
    let mut found = false;
    for (_, simple) in &mut selector.parts {
        for one in simple {
            match one {
                Simple::Nest => {
                    *one = Simple::Is(Rc::clone(parent));
                    found = true;
                }
                Simple::Not(list) | Simple::Is(list) | Simple::Where(list) | Simple::Has(list) => {
                    if list.iter().any(has_nest) {
                        let mut owned: Vec<Selector> = list.iter().cloned().collect();
                        for inner in &mut owned {
                            found |= replace_nest(inner, parent);
                        }
                        *list = Rc::from(owned);
                    }
                }
                Simple::Nth {
                    filter: Some(list), ..
                } if list.iter().any(has_nest) => {
                    let mut owned: Vec<Selector> = list.iter().cloned().collect();
                    for inner in &mut owned {
                        found |= replace_nest(inner, parent);
                    }
                    *list = Rc::from(owned);
                }
                _ => {}
            }
        }
    }
    if found {
        selector.weight = selector
            .parts
            .iter()
            .flat_map(|(_, all)| all)
            .map(Simple::weight)
            .fold((0, 0, 0), add);
    }
    found
}

fn selector_at(input: &mut Parser, depth: usize, relative: bool) -> Parsed<Selector> {
    if depth > MAX_SELECTOR_DEPTH {
        return Err(input.new_error_for_next_token());
    }
    let mut parts: Vec<(Relation, Vec<Simple>)> = Vec::new();
    let mut unsupported = None;
    let mut relation = Relation::Same;
    input.skip_whitespace();
    if relative {
        let sign = input.try_parse(|input| match input.next()? {
            Token::Delim('>') => Ok(Relation::Child),
            Token::Delim('+') => Ok(Relation::Next),
            Token::Delim('~') => Ok(Relation::After),
            _ => Err(input.new_error_for_next_token::<()>()),
        });
        relation = sign.unwrap_or(Relation::Inside);
        parts.push((relation, vec![Simple::Scope]));
        input.skip_whitespace();
    }
    loop {
        let (compound, generated) = compound(input, &mut unsupported, depth)?;
        // The relation is kept with the element on its left, which is where the search goes next.
        if let Some(last) = parts.last_mut() {
            last.0 = relation;
        }
        parts.push((Relation::Same, compound));
        if let Some(generated) = generated {
            parts.push((Relation::Same, vec![generated]));
            let at = parts.len() - 2;
            parts[at].0 = Relation::Child;
            input.skip_whitespace();
            input.expect_exhausted()?;
            break;
        }

        let space = input.try_parse(|input| input.expect_whitespace().map(|_| ()));
        input.skip_whitespace();
        let sign = input.try_parse(|input| match input.next()? {
            Token::Delim('>') => Ok(Relation::Child),
            Token::Delim('+') => Ok(Relation::Next),
            Token::Delim('~') => Ok(Relation::After),
            _ => Err(input.new_error_for_next_token::<()>()),
        });
        relation = match (sign, space) {
            (Ok(relation), _) => relation,
            _ if input.is_exhausted() => break,
            (_, Ok(())) => Relation::Inside,
            _ => return Err(input.new_error_for_next_token()),
        };
        input.skip_whitespace();
    }
    let weights = parts.iter().flat_map(|(_, all)| all).map(Simple::weight);
    let weight = weights.fold((0, 0, 0), add);
    parts.reverse();
    Ok(Selector {
        parts,
        weight,
        unsupported,
    })
}

/// All that is said about one element, and what of it is meant if that is not the element itself.
fn compound(
    input: &mut Parser,
    unsupported: &mut Option<String>,
    depth: usize,
) -> Parsed<(Vec<Simple>, Option<Simple>)> {
    let mut all = Vec::new();
    loop {
        let start = input.state();
        let Ok(token) = input.next_including_whitespace().cloned() else {
            break;
        };
        let one = match token {
            Token::Ident(name) if all.is_empty() => Simple::Tag(name.as_ref().to_owned()),
            Token::Delim('*') if all.is_empty() => Simple::Any,
            Token::Delim('&') => Simple::Nest,
            // A tag with the prefix of `@namespace`, which only counts without it.
            Token::Delim('|') if all.len() == 1 => {
                all.clear();
                continue;
            }
            Token::IDHash(name) => Simple::Id(name.as_ref().to_owned()),
            Token::Delim('.') => Simple::Class(input.expect_ident()?.as_ref().to_owned()),
            Token::SquareBracketBlock => input.parse_nested_block(attribute)?,
            Token::Colon => {
                let start = input.position();
                let double = input.try_parse(|input| input.expect_colon()).is_ok();
                let found = pseudo(input, double, depth, unsupported)?;
                found.unwrap_or_else(|| {
                    *unsupported = Some(format!(":{}", input.slice_from(start)));
                    Simple::Any
                })
            }
            _ => {
                input.reset(&start);
                break;
            }
        };
        if matches!(one, Simple::Generated(_)) {
            return Ok((all, Some(one)));
        }
        all.push(one);
    }
    match all.is_empty() {
        true => Err(input.new_error_for_next_token()),
        false => Ok((all, None)),
    }
}

/// `None` for one that a browser knows and nothing here does.
fn pseudo(
    input: &mut Parser,
    double: bool,
    depth: usize,
    unsupported: &mut Option<String>,
) -> Parsed<Option<Simple>> {
    let (name, function) = match input.next_including_whitespace()? {
        Token::Ident(name) => (name.to_ascii_lowercase(), false),
        Token::Function(name) => (name.to_ascii_lowercase(), true),
        _ => return Err(input.new_error_for_next_token()),
    };
    if function {
        return input.parse_nested_block(|input| {
            input.skip_whitespace();
            let list = |input: &mut Parser, relative: bool| {
                input.parse_comma_separated(|input| selector_at(input, depth + 1, relative))
            };
            let take = |all: Vec<Selector>, unsupported: &mut Option<String>| {
                if let Some(bad) = all.iter().find_map(|one| one.unsupported.clone()) {
                    *unsupported = Some(bad);
                }
                Rc::from(all)
            };
            match name.as_str() {
                "not" => Ok(Some(Simple::Not(take(list(input, false)?, unsupported)))),
                "is" => Ok(Some(Simple::Is(take(list(input, false)?, unsupported)))),
                "where" => Ok(Some(Simple::Where(take(list(input, false)?, unsupported)))),
                "has" => Ok(Some(Simple::Has(take(list(input, true)?, unsupported)))),
                "nth-child" | "nth-last-child" | "nth-of-type" | "nth-last-of-type" => {
                    let (a, b) = cssparser::parse_nth(input)?;
                    let from_end = name.contains("last");
                    let of_type = name.contains("of-type");
                    let filter = if !of_type
                        && input
                            .try_parse(|input| input.expect_ident_matching("of"))
                            .is_ok()
                    {
                        Some(take(list(input, false)?, unsupported))
                    } else {
                        None
                    };
                    Ok(Some(Simple::Nth {
                        a,
                        b,
                        from_end,
                        of_type,
                        filter,
                    }))
                }
                "lang" => {
                    let ranges = input.parse_comma_separated(|input| {
                        let start = input.position();
                        if let Ok(text) = input.try_parse(|input| input.expect_string_cloned()) {
                            return Ok(text.as_ref().to_owned());
                        }
                        while input
                            .try_parse(|input| match input.next_including_whitespace()? {
                                Token::Ident(_) | Token::Delim('*' | '-') => Ok(()),
                                _ => Err(input.new_error_for_next_token::<()>()),
                            })
                            .is_ok()
                        {}
                        let value = input.slice_from(start).trim().to_owned();
                        if value.is_empty() {
                            return Err(input.new_error_for_next_token());
                        }
                        Ok(value)
                    })?;
                    Ok(Some(Simple::Lang(ranges)))
                }
                _ => {
                    rest(input);
                    Ok(None)
                }
            }
        });
    }
    Ok(match (name.as_str(), double) {
        ("before", _) => Some(Simple::Generated("::before")),
        ("after", _) => Some(Simple::Generated("::after")),
        ("first-letter", _) => Some(Simple::Generated("::first-letter")),
        ("first-line", _) => Some(Simple::Generated("::first-line")),
        ("marker", _) => Some(Simple::Generated("::marker")),
        ("first-child", false) => Some(Simple::First),
        ("last-child", false) => Some(Simple::Last),
        ("first-of-type", false) => Some(Simple::Nth {
            a: 0,
            b: 1,
            from_end: false,
            of_type: true,
            filter: None,
        }),
        ("last-of-type", false) => Some(Simple::Nth {
            a: 0,
            b: 1,
            from_end: true,
            of_type: true,
            filter: None,
        }),
        ("only-child", false) => Some(Simple::Only(false)),
        ("only-of-type", false) => Some(Simple::Only(true)),
        ("empty", false) => Some(Simple::Empty),
        ("root", false) => Some(Simple::Root),
        ("scope", false) => Some(Simple::Scope),
        ("link" | "any-link", false) => Some(Simple::Link),
        (
            "active" | "focus" | "focus-visible" | "focus-within" | "hover" | "target" | "visited",
            false,
        ) => Some(Simple::Never),
        ("checked" | "disabled" | "enabled", false) => None,
        // Such as `::selection`.
        (_, true) => Some(Simple::Never),
        _ => return Err(input.new_error_for_next_token()),
    })
}

fn attribute(input: &mut Parser) -> Parsed<Simple> {
    let mut name = input.expect_ident()?.as_ref().to_owned();
    if input.try_parse(|input| input.expect_delim('|')).is_ok() {
        name = format!("|{}", input.expect_ident()?.as_ref());
    }
    if input.is_exhausted() {
        return Ok(Simple::HasAttribute(name));
    }
    let sign = match input.next()? {
        Token::Delim('=') => '=',
        Token::IncludeMatch => '~',
        Token::DashMatch => '|',
        Token::PrefixMatch => '^',
        Token::SuffixMatch => '$',
        Token::SubstringMatch => '*',
        _ => return Err(input.new_error_for_next_token()),
    };
    let value = input.expect_ident_or_string()?.as_ref().to_owned();
    Ok(Simple::Attribute(name, sign, value))
}

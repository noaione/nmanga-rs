//! Draws a document of an EPUB as pixels, without a browser.
//!
//! What it cannot draw is an error that says what and where, and never a page that looks wrong.
//!
//! It does not open files or images itself. [`Files`] finds a file of the book, and [`Images`] is for the
//! image library of whoever uses this. `examples/library/mod.rs` has all that this takes.

mod boxes;
mod calc;
mod css;
mod doc;
mod font;
mod layout;
mod pages;
mod paint;
mod pixels;
mod style;
mod svg;
mod vars;

use std::collections::HashMap;
use std::sync::Arc;

pub use crate::paint::{MAX_SIDE, Scale};
pub use crate::pixels::{Flat, Images, Picture, Pixels, Under};

use crate::css::{FontFace, Item, Rule};
use crate::doc::Document;
use crate::font::{Fonts, TextKind};
use crate::layout::{Around, Fragment, Layout};
use crate::pixels::Loaded;
use crate::style::{FontUnit, Style};

/// How deep style sheets can import others.
const MAX_IMPORTS: usize = 8;

/// What each document has without its own rules.
const FLOWING: &str = include_str!("flowing.css");
const DEFAULTS: &str = include_str!("defaults.css");

#[derive(Debug, thiserror::Error)]
pub enum PaintError {
    #[error("the page is not valid XML: {0}")]
    NotWellFormed(String),
    #[error("{what} in {element} is not supported yet")]
    Unsupported { what: String, element: String },
    #[error("{0}")]
    Font(String),
    #[error("{0}")]
    Text(String),
    #[error("{0}")]
    File(String),
    #[error("the page does not say how large it is")]
    NoSize,
    #[error("the page is too large: {0}")]
    Size(String),
    #[error("cannot read {path}: {error}")]
    Image { path: String, error: String },
    #[error("the SVG cannot be drawn: {0}")]
    Svg(String),
    #[error("cannot put the page together: {0}")]
    Edit(String),
}

/// A file of the book.
pub struct File {
    /// Always the same for the same file.
    pub path: String,
    pub data: Vec<u8>,
}

/// Finds a file from the path of the document or style sheet that links to it, and the link.
pub type Files<'a> = dyn Fn(&str, &str) -> Option<File> + Sync + 'a;

/// The file that `link` is for, which can also have all of its data in it.
fn open(files: &Files, base: &str, link: &str) -> Option<File> {
    let link = link.trim();
    if !link
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
    {
        return files(base, link);
    }
    let found = data_url::DataUrl::process(link).ok()?;
    let (data, _) = found.decode_to_vec().ok()?;
    let path = link.to_owned();
    Some(File { path, data })
}

#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// The width and height of the page in CSS pixels, if the document does not say it.
    pub view: Option<(f64, f64)>,
    pub scale: Scale,
}

impl Default for Options {
    /// 300 DPI, as an inch has 96 CSS pixels.
    fn default() -> Self {
        Self {
            view: None,
            scale: Scale::Times(300.0 / 96.0),
        }
    }
}

/// A page that is drawn.
pub struct Page {
    /// The image that is all of the page, if there is one, with the pixels that it has in the book.
    pub under: Option<Arc<dyn Picture>>,
    /// What is on top of that with alpha, or all of a page without such an image. See [`Pixels::flat`]
    /// to make both one.
    pub over: Option<Pixels>,
    /// In CSS pixels.
    pub view: (f64, f64),
    /// In the order they are drawn.
    pub words: Vec<Word>,
}

/// A word and where it is, in CSS pixels.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// The pages of a document whose text goes on as many of them as it needs.
#[derive(Debug, Clone, Copy)]
pub struct Paper {
    /// In pixels.
    pub size: (u32, u32),
    /// How many pixels an inch has, which text needs to know.
    pub dpi: f64,
    /// On all sides, as a part of the width.
    pub margin: f64,
}

impl Paper {
    /// The page and what is inside of its margins, in CSS pixels, and how wide a margin is.
    fn views(&self) -> ((f64, f64), (f64, f64), f64) {
        let side = |pixels: u32| f64::from(pixels) * 96.0 / self.dpi;
        let (width, height) = (side(self.size.0), side(self.size.1));
        let margin = width * self.margin;
        let inside = |side: f64| (side - 2.0 * margin).max(1.0);
        ((width, height), (inside(width), inside(height)), margin)
    }
}

/// Draws pages. It keeps the fonts, so use one for all pages of a book, and not for two books.
pub struct Painter {
    /// The language of the book, for text that does not say its own.
    pub language: String,
    /// Makes colors black that are the dark gray of black ink on paper.
    // shortcut: not those of shapes in an SVG, which needs a pass through its paints once a book has one.
    pub fix_black: bool,
    images: Box<dyn Images>,
    fonts: Fonts,
    /// See [`Self::reuse`].
    spare: paint::Spare,
}

impl Painter {
    /// `images` is for the images in the book.
    pub fn new(images: impl Images + 'static) -> Self {
        Self {
            language: String::new(),
            fix_black: false,
            images: Box::new(images),
            fonts: Fonts::default(),
            spare: paint::Spare::default(),
        }
    }

    /// Draws the document `text`, which is at `path` in the book.
    pub fn paint(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        options: Options,
    ) -> Result<Page, PaintError> {
        self.lay_out(path, text, files, options.view, |page, images, bg| {
            let drawn = paint::draw(
                page,
                images,
                bg,
                (&*self.images, &self.spare),
                options.scale,
            )?;
            Ok(Page {
                under: drawn.under,
                over: drawn.over,
                view: paint::size_on_page(page),
                words: paint::words(page),
            })
        })
    }

    /// Gives the memory of a page back that is not needed anymore, such as that of [`Flat`]. The next page is
    /// drawn in it, which takes less time and memory than to ask the system for it again.
    pub fn reuse(&self, data: Vec<u8>) {
        paint::reuse(&self.spare, data);
    }

    /// How large the image of a document is, without drawing it.
    pub fn size(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        options: Options,
    ) -> Result<(u32, u32), PaintError> {
        self.lay_out(path, text, files, options.view, |page, images, bg| {
            paint::size(page, images, bg, options.scale)
        })
    }

    /// The path of the image that a page shows and nothing else, if it has one.
    pub fn only_image(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        options: Options,
    ) -> Result<Option<String>, PaintError> {
        self.lay_out(path, text, files, options.view, |page, images, bg| {
            paint::only_image(page, images, bg, options.scale)
        })
    }

    /// How many pages a document needs whose text flows.
    pub fn count(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        paper: &Paper,
    ) -> Result<usize, PaintError> {
        self.flow(path, text, files, paper, |_, _, _, parts| Ok(parts.len()))
    }

    /// Draws the pages of a document whose text flows, if `wants` says so for their number in it.
    pub fn pages(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        paper: &Paper,
        wants: impl Fn(usize) -> bool,
        mut done: impl FnMut(usize, Page) -> Result<(), PaintError>,
    ) -> Result<(), PaintError> {
        let (view, _, margin) = paper.views();
        let library = (&*self.images, &self.spare);
        let scale = Scale::Width(paper.size.0);
        self.flow(path, text, files, paper, |column, images, bg, parts| {
            let whole = match column.style.is_vertical() {
                true => (view.1, view.0),
                false => view,
            };
            for (number, &part) in parts.iter().enumerate() {
                if !wants(number) {
                    continue;
                }
                let page = pages::page(column, part, whole, (margin, margin));
                let drawn = paint::draw(&page, images, bg, library, scale)?;
                let page = Page {
                    under: drawn.under,
                    over: drawn.over,
                    view,
                    words: paint::words(&page),
                };
                done(number, page)?;
            }
            Ok(())
        })
    }

    fn flow<T>(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        paper: &Paper,
        work: impl FnOnce(&Fragment, &[Loaded], &paint::BgMap, &[pages::Part]) -> Result<T, PaintError>,
    ) -> Result<T, PaintError> {
        let document = Document::read(text)?;
        let (view, inside, _) = paper.views();
        let flows = Some(inside);
        self.lay_out_as(path, document, files, view, flows, |column, images, bg| {
            work(
                column,
                images,
                bg,
                &pages::parts(column, column.rect.height)?,
            )
        })
    }

    fn lay_out<T>(
        &self,
        path: &str,
        text: &str,
        files: &Files,
        view: Option<(f64, f64)>,
        work: impl FnOnce(&Fragment, &[Loaded], &paint::BgMap) -> Result<T, PaintError>,
    ) -> Result<T, PaintError> {
        let document = Document::read(text)?;
        let view = viewport(&document).or(view).ok_or(PaintError::NoSize)?;
        self.lay_out_as(path, document, files, view, None, work)
    }

    /// `inside` is the size that the text has on each page, if it flows.
    fn lay_out_as<T>(
        &self,
        path: &str,
        document: Document,
        files: &Files,
        view: (f64, f64),
        inside: Option<(f64, f64)>,
        work: impl FnOnce(&Fragment, &[Loaded], &paint::BgMap) -> Result<T, PaintError>,
    ) -> Result<T, PaintError> {
        let mut sheets = Sheets {
            files,
            view,
            rules: Vec::new(),
            faces: Vec::new(),
            layers: Vec::new(),
            css: String::new(),
        };
        sheets.defaults(DEFAULTS);
        if inside.is_some() {
            sheets.defaults(FLOWING);
        }
        sheets.of_document(&document, path)?;
        let base_document = style::generate(document, &sheets.rules);
        let measure = |document: &Document, node: usize, unit: FontUnit, style: &Style| {
            let kind = TextKind {
                language: document.language(node).unwrap_or(&self.language),
                flows: inside.is_some(),
            };
            let stack = self.fonts.stack(style, kind, &sheets.faces, files);
            // One that cannot be read is an error when there is text with it.
            stack.map_or(0.0, |stack| stack[0].unit(unit, style))
        };
        // `vw` and `vh` are parts of a page without its margins, but `@media` is about all of it.
        let room = inside.unwrap_or(view);
        let mut has_containers = sheets.rules.iter().any(|rule| !rule.containers.is_empty());
        let mut containers: HashMap<usize, (f64, f64)> = HashMap::new();
        let mut base_document = Some(base_document);
        for pass in 0..5 {
            let mut document = if pass < 4 {
                base_document.as_ref().unwrap().clone()
            } else {
                base_document.take().unwrap()
            };
            let mut styles = style::styles(&document, &sheets.rules, room, &containers, &measure)?;
            if !has_containers {
                has_containers = styles.iter().any(|s| {
                    s.as_ref()
                        .is_some_and(|s| s.container_type != style::ContainerType::Normal)
                });
            }
            style::say(&mut document, &styles, &self.language);
            let letters = style::first_letters(&document, &sheets.rules, &styles);
            if !letters.is_empty() {
                document = document.split(letters);
                styles = style::styles(&document, &sheets.rules, room, &containers, &measure)?;
            }
            style::lift(&mut document, &mut styles);
            let document = &document;
            if self.fix_black {
                style::fix_black(&mut styles);
            }
            let vertical = style::turn(document, &mut styles)?;
            let first_lines = style::first_lines(
                document,
                &sheets.rules,
                &styles,
                room,
                &containers,
                &measure,
            );
            let tables = layout::table::tables(document, &mut styles)?;
            let book = Around {
                faces: &sheets.faces,
                css: &sheets.css,
                files,
                images: &*self.images,
                fonts: &self.fonts,
                path,
                language: &self.language,
                flows: inside.is_some(),
                first_lines: &first_lines,
            };
            let (width, height) = room;
            let view = if vertical {
                (height, width)
            } else {
                (width, height)
            };
            let mut layout = Layout::new(document, &styles, &tables, book, view);
            let mut page = match inside {
                Some(_) => layout.column()?,
                None => layout.page()?,
            };
            if has_containers && pass < 4 {
                let mut next = HashMap::new();
                container_sizes(&page, &mut next);
                if next != containers {
                    containers = next;
                    continue;
                }
            }
            // `pages` does it for each page.
            if inside.is_none() {
                pages::mirror(&mut page);
            }
            return work(&page, &layout.images, &layout.bg_images);
        }
        unreachable!()
    }

    /// What the names that are no fonts became, such as `serif`, and what other characters needed.
    pub fn taken(&self) -> Vec<(String, String)> {
        self.fonts.taken()
    }
}

/// The size in CSS pixels that a document says it has, which one with text that flows does not.
pub fn size_of(text: &str) -> Option<(f64, f64)> {
    viewport(&Document::read(text).ok()?)
}

/// The size that a document says it has.
fn viewport(document: &Document) -> Option<(f64, f64)> {
    let root = document.element(0)?;
    if root.name == "svg" {
        let side = |name| {
            let text = root.get(name)?.trim();
            text.trim_end_matches("px").parse::<f64>().ok()
        };
        let own = side("width").zip(side("height"));
        let view_box = || layout::view_box(root.get("viewBox")).map(|[_, _, w, h]| (w, h));
        return own.or_else(view_box).filter(is_size);
    }
    let nodes = 0..document.nodes.len();
    let mut metas = nodes
        .filter_map(|at| document.element(at))
        .filter(|one| one.name == "meta" && one.get("name") == Some("viewport"));
    let content = metas.next()?.get("content")?;
    // Some have spaces around the `=`, and spaces or semicolons between the two.
    let side = |name: &str| {
        let mut parts = content
            .split([',', ';', '=', ' ', '\t', '\n', '\r'])
            .filter(|part| !part.is_empty());
        parts.find(|part| part.eq_ignore_ascii_case(name))?;
        let digits: String = parts
            .next()?
            .chars()
            .take_while(|one| one.is_ascii_digit() || *one == '.')
            .collect();
        digits.parse::<f64>().ok()
    };
    side("width").zip(side("height")).filter(is_size)
}

fn container_sizes(fragment: &layout::Fragment, out: &mut HashMap<usize, (f64, f64)>) {
    if let Some(node) = fragment.node
        && fragment.style.container_type != style::ContainerType::Normal
    {
        let border = fragment.style.border();
        let padding = fragment.style.padding(fragment.rect.width);
        let inline =
            (fragment.rect.width - border[1] - border[3] - padding[1] - padding[3]).max(0.0);
        let block =
            (fragment.rect.height - border[0] - border[2] - padding[0] - padding[2]).max(0.0);
        let size = if fragment.style.is_vertical() {
            (block, inline)
        } else {
            (inline, block)
        };
        out.insert(node, size);
    }
    for piece in &fragment.pieces {
        match piece {
            layout::Piece::Block(child)
            | layout::Piece::Atom(child)
            | layout::Piece::Turned(_, child) => container_sizes(child, out),
            _ => {}
        }
    }
}

fn is_size(&(width, height): &(f64, f64)) -> bool {
    let most = f64::from(paint::MAX_SIDE);
    [width, height]
        .iter()
        .all(|side| (1.0..=most).contains(side))
}

struct Sheets<'a> {
    files: &'a Files<'a>,
    view: (f64, f64),
    rules: Vec<Rule>,
    faces: Vec<FontFace>,
    layers: Vec<String>,
    css: String,
}

impl Sheets<'_> {
    fn defaults(&mut self, text: &str) {
        for item in css::sheet(text, "", self.view) {
            if let Item::Rule(rule) = item {
                self.rules.push(Rule { origin: 0, ..rule });
            }
        }
    }

    fn of_document(&mut self, document: &Document, path: &str) -> Result<(), PaintError> {
        for at in 0..document.nodes.len() {
            let Some(element) = document.element(at) else {
                continue;
            };
            let media = element.get("media").unwrap_or_default();
            if !css::is_for(media, self.view) {
                continue;
            }
            if element.name == "style" {
                self.add(&document.text(at), path, 0)?;
            } else if element.name == "link" {
                let mut kinds = element.get("rel").unwrap_or_default().split_whitespace();
                let is_sheet = |kind: &str| kind.eq_ignore_ascii_case("stylesheet");
                let alternate = |kind: &str| kind.eq_ignore_ascii_case("alternate");
                if kinds.clone().any(is_sheet) && !kinds.any(alternate) {
                    self.link(path, element.get("href").unwrap_or_default(), 0)?;
                }
            }
        }
        Ok(())
    }

    /// A style sheet that is not there changes nothing in a browser, but the page would look wrong.
    fn link(&mut self, base: &str, link: &str, depth: usize) -> Result<(), PaintError> {
        let missing = || PaintError::File(format!("the style sheet {link} cannot be read"));
        let file = open(self.files, base, link).ok_or_else(missing)?;
        let text = String::from_utf8_lossy(&file.data);
        self.add(text.trim_start_matches('\u{FEFF}'), &file.path, depth)
    }

    fn add(&mut self, text: &str, base: &str, depth: usize) -> Result<(), PaintError> {
        self.css.push_str(text);
        self.css.push('\n');
        for item in css::sheet_in(text, base, self.view, &mut self.layers) {
            match item {
                Item::Rule(rule) => self.rules.push(rule),
                Item::Font(face) => self.faces.push(face),
                Item::Import(link) if depth < MAX_IMPORTS => self.link(base, &link, depth + 1)?,
                Item::Import(link) => {
                    return Err(PaintError::File(format!(
                        "the style sheet {link} is imported too deep"
                    )));
                }
                Item::Unsupported(name) => {
                    return Err(PaintError::Unsupported {
                        what: format!("`@{name}`"),
                        element: base.to_owned(),
                    });
                }
            }
        }
        Ok(())
    }
}

//! The images that the pages of a PDF draw, and taking out those that repeat.
//!
//! The content of each page is followed from its start, as an image in the resources of a page is
//! not always drawn, and only the content tells how large it is.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use flpdf::{Error, ObjectHandle, ObjectHandleParserCallbacks, ObjectRef, ParseControl};

use super::fonts::UsedFont;
use super::overprint::{Painting, resource};
use super::{PdfError, PdfFile, Rect, number, overlap, rect};

/// Forms can hold other forms. More than this is not a page anybody wanted to print.
const DEEPEST_FORM: usize = 16;
/// Forms that draw each other many times would take forever without going deep.
const MOST_FORMS: usize = 10_000;
/// How many points an image can be off to still be as large as the page, as sizes are often rounded.
/// That is 2 pixels with 300 DPI.
pub(super) const CLOSE: f64 = 0.5;

/// An image as a page shows it.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawnImage {
    /// The number of its object. An image that is written into the page itself has none.
    pub object: Option<u32>,
    pub width: u32,
    pub height: u32,
    /// Such as `gray`, `rgb icc` or `indexed rgb`. Empty if the image does not say.
    pub color: String,
    /// Bits of each channel.
    pub bits: Option<u32>,
    /// How it is stored, such as `jpeg`.
    pub format: String,
    /// Whether it has a mask, so that it can be see-through.
    pub masked: bool,
    /// Pixels per inch across and down. None if it is drawn with no size at all.
    pub dpi: Option<[u32; 2]>,
    /// How much of the visible page the box around it takes, from 0 to 1. What a clip hides is left
    /// out.
    pub share: f64,
}

/// An image that more than one page draws.
#[derive(Debug, Clone)]
pub struct Repeated {
    /// As the first of the pages shows it.
    pub image: DrawnImage,
    /// Counted from 1.
    pub pages: Vec<u32>,
    /// The same image can be in the file many times.
    copies: BTreeMap<ObjectRef, ObjectHandle>,
}

impl Repeated {
    /// Whether one of its copies has this object number.
    pub fn has_object(&self, number: u32) -> bool {
        self.copies.keys().any(|copy| copy.number == number)
    }
}

pub(super) struct Drawn {
    pub image: DrawnImage,
    pub object: Option<(ObjectRef, ObjectHandle)>,
    /// From a square with sides of 1 to points on the page.
    pub place: Matrix,
}

/// What a page draws.
#[derive(Default)]
pub(super) struct Content {
    pub images: Vec<Drawn>,
    /// The last image that hides everything before it, if there is one.
    pub cover: Option<usize>,
    /// Whether nothing is below the first image, and it looks as it is stored.
    pub is_first_plain: bool,
    /// Whether an image is on top of text or shapes, or mixed with what is below.
    pub is_mixed: bool,
    /// Whether there is text or a shape, not counting what is hidden.
    pub lines: bool,
    /// Of the text that can be seen.
    pub fonts: Vec<UsedFont>,
    /// Spot inks, and whether they are on top of other inks somewhere.
    pub inks: BTreeMap<String, bool>,
    /// Each form with its resources, and what was set when it was drawn first.
    pub painted_forms: HashMap<ObjectRef, (ObjectHandle, ObjectHandle, Painting)>,
    /// Forms that were drawn, to stop those that never end.
    forms: usize,
}

impl PdfFile {
    /// What a page draws, in that order. Pages count from 1, and it has to exist.
    pub fn images(&mut self, page: u32) -> Result<Vec<DrawnImage>, PdfError> {
        let images = self.content(page)?.images;
        Ok(images.into_iter().map(|drawn| drawn.image).collect())
    }

    pub(super) fn content(&mut self, number: u32) -> Result<Content, PdfError> {
        let page = self.pages[number as usize - 1].clone();
        let resources = self.attribute(&page, "/Resources")?;
        let visible = self.boxes(number)?.visible();
        let mut found = Content::default();
        let mut follow = Follow {
            resources: resources.unwrap_or_else(ObjectHandle::null),
            visible,
            state: State {
                place: [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                seen: visible,
                is_plain: true,
                is_solid: true,
                is_hidden_text: false,
                font: None,
                painting: Painting::default(),
            },
            saved: Vec::new(),
            path: Path::default(),
            is_clip: false,
            operands: Vec::new(),
            depth: 0,
            found: &mut found,
        };
        page.parse_page_contents(&mut follow)
            .map_err(|error| PdfError::Content(number, error))?;
        Ok(found)
    }

    /// Images that at least two pages draw, those on the most pages first.
    ///
    /// Copies of an image count as the same one if their data is the same.
    pub fn repeated_images(&mut self) -> Result<Vec<Repeated>, PdfError> {
        let mut same: HashMap<u64, Repeated> = HashMap::new();
        let mut known: HashMap<ObjectRef, u64> = HashMap::new();
        for page in 1..=self.page_count() {
            for Drawn { image, object, .. } in self.content(page)?.images {
                let Some((id, object)) = object else { continue };
                let content = match known.get(&id) {
                    Some(&content) => content,
                    None => {
                        let content = content(&object).map_err(PdfError::Read)?;
                        known.insert(id, content);
                        content
                    }
                };
                let entry = same.entry(content).or_insert_with(|| Repeated {
                    image,
                    pages: Vec::new(),
                    copies: BTreeMap::new(),
                });
                if entry.pages.last() != Some(&page) {
                    entry.pages.push(page);
                }
                entry.copies.insert(id, object);
            }
        }
        let mut repeated: Vec<Repeated> = same
            .into_values()
            .filter(|image| image.pages.len() > 1)
            .collect();
        repeated.sort_by_key(|image| (std::cmp::Reverse(image.pages.len()), image.image.object));
        Ok(repeated)
    }

    /// Takes images out of every page, and returns the pages that had them.
    ///
    /// An empty form takes the place of each one. So nothing that draws it has to change, which
    /// can be in a form that other pages use too.
    pub fn remove_images(&mut self, images: &[&Repeated]) -> Result<BTreeSet<u32>, PdfError> {
        for object in images.iter().flat_map(|image| image.copies.values()) {
            self.empty(object)?;
        }
        Ok(images
            .iter()
            .flat_map(|image| image.pages.clone())
            .collect())
    }
}

impl PdfFile {
    /// Makes an image a form that draws nothing.
    pub(super) fn empty(&mut self, image: &ObjectHandle) -> Result<(), PdfError> {
        let name = |name: &[u8]| ObjectHandle::name(name.to_vec());
        let nothing = ObjectHandle::dictionary(vec![
            (b"/Type".to_vec(), name(b"XObject")),
            (b"/Subtype".to_vec(), name(b"Form")),
            (
                b"/BBox".to_vec(),
                ObjectHandle::array(vec![ObjectHandle::integer(0); 4]),
            ),
        ]);
        image
            .replace_dict(nothing)
            .and_then(|()| image.replace_stream_data(Rc::default(), None, None))
            .map_err(PdfError::Read)?;
        self.changed = true;
        Ok(())
    }
}

/// The same for images with the same size, data and mask.
fn content(image: &ObjectHandle) -> flpdf::Result<u64> {
    let mut hasher = DefaultHasher::new();
    let mut add = |image: &ObjectHandle| -> flpdf::Result<ObjectHandle> {
        let about = image.try_get_stream_dict()?;
        for key in ["/Width", "/Height"] {
            integer(&about, &[key]).hash(&mut hasher);
        }
        image.get_raw_stream_data()?.hash(&mut hasher);
        about.try_get_key(b"/SMask")
    };
    let mask = add(image)?;
    if mask.try_is_stream()? {
        add(&mask)?;
    }
    Ok(hasher.finish())
}

/// `[a, b, c, d, e, f]`, as `cm` takes it.
pub(super) type Matrix = [f64; 6];

#[derive(Clone)]
struct State {
    /// From what is drawn to points on the page.
    place: Matrix,
    /// The box around what the page and its clips let through. None if that is nothing.
    seen: Option<Rect>,
    /// Whether an image looks as it is stored. Not with a clip that hides some of the page, or if
    /// it is mixed with what is below.
    is_plain: bool,
    /// The same, but it can have a clip.
    is_solid: bool,
    /// Text over a scan that is only there to be searched.
    is_hidden_text: bool,
    font: Option<UsedFont>,
    painting: Painting,
}

#[derive(Default)]
struct Path {
    /// None if it has no points yet.
    around: Option<Rect>,
    /// Whether it is a single rectangle.
    is_box: bool,
}

impl Path {
    fn add(&mut self, [x0, y0, x1, y1]: Rect, is_box: bool) {
        self.is_box = is_box && self.around.is_none();
        self.around = Some(match self.around {
            Some(old) => [
                old[0].min(x0),
                old[1].min(y0),
                old[2].max(x1),
                old[3].max(y1),
            ],
            None => [x0, y0, x1, y1],
        });
    }
}

/// Follows the content of a page or form.
///
/// shortcut: images in patterns, annotations and Type 3 fonts are not found, and the share of an
/// image does not get smaller by something on top.
struct Follow<'a> {
    resources: ObjectHandle,
    /// The part of the page that a viewer shows.
    visible: Option<Rect>,
    state: State,
    saved: Vec<State>,
    path: Path,
    /// Whether the path becomes a clip.
    is_clip: bool,
    operands: Vec<ObjectHandle>,
    depth: usize,
    found: &'a mut Content,
}

impl ObjectHandleParserCallbacks for Follow<'_> {
    fn handle_object(
        &mut self,
        object: ObjectHandle,
        _offset: usize,
        _length: usize,
    ) -> flpdf::Result<ParseControl> {
        let Some(operator) = object.as_operator() else {
            self.operands.push(object);
            return Ok(ParseControl::Continue);
        };
        let operands = std::mem::take(&mut self.operands);
        let name = operands.last().and_then(ObjectHandle::as_name);
        let painted = self
            .state
            .painting
            .follow(&operator, name.as_deref(), &self.resources)?;
        if let Some((inks, is_over)) = painted {
            for ink in inks {
                *self.found.inks.entry(ink).or_default() |= is_over;
            }
        }
        match operator.as_slice() {
            b"q" => self.saved.push(self.state.clone()),
            // One too many is common, and does nothing.
            b"Q" => {
                if let Some(state) = self.saved.pop() {
                    self.state = state;
                }
            }
            b"cm" => {
                if let Some(matrix) = matrix(&operands) {
                    self.state.place = times(matrix, self.state.place);
                }
            }
            b"gs" => {
                if let Some(name) = operands.last().and_then(ObjectHandle::as_name) {
                    let settings = self.resource("/ExtGState", &name)?;
                    self.state.is_solid &= settings.is_none_or(|settings| is_plain(&settings));
                    self.state.is_plain &= self.state.is_solid;
                }
            }
            b"re" => {
                let numbers: Option<Vec<f64>> = operands.iter().map(number).collect();
                if let Some(&[x, y, width, height]) = numbers.as_deref() {
                    let square = [width, 0.0, 0.0, height, x, y];
                    self.path.add(around(times(square, self.state.place)), true);
                }
            }
            b"m" | b"l" | b"c" | b"v" | b"y" => {
                let numbers: Option<Vec<f64>> = operands.iter().map(number).collect();
                for &[x, y] in numbers.unwrap_or_default().as_chunks::<2>().0 {
                    let point = [0.0, 0.0, 0.0, 0.0, x, y];
                    self.path.add(around(times(point, self.state.place)), false);
                }
            }
            b"W" | b"W*" => self.is_clip = true,
            b"n" => self.end_path(),
            b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"S" | b"s" => {
                self.found.lines = true;
                self.end_path();
            }
            b"sh" => self.found.lines = true,
            b"Tr" => {
                self.state.is_hidden_text = operands
                    .last()
                    .is_some_and(|mode| mode.as_integer() == Some(3));
            }
            b"Tf" => {
                let name = operands.first().and_then(ObjectHandle::as_name);
                self.state.font = match name {
                    Some(name) => {
                        let object = self.resource("/Font", &name)?;
                        let place = (self.found.forms, name);
                        object.map(|object| UsedFont { object, place })
                    }
                    None => None,
                };
            }
            b"Tj" | b"TJ" | b"'" | b"\"" if !self.state.is_hidden_text => {
                self.found.lines = true;
                if let Some(font) = &self.state.font
                    && !self.found.fonts.contains(font)
                {
                    self.found.fonts.push(font.clone());
                }
            }
            // A layer can be turned off.
            b"BDC"
                if operands.first().and_then(ObjectHandle::as_name).as_deref() == Some(b"OC") =>
            {
                self.state.is_plain = false;
                self.state.is_solid = false;
            }
            b"Do" => {
                if let Some(name) = operands.last().and_then(ObjectHandle::as_name) {
                    self.draw(&name)?;
                }
            }
            // The data of an inline image comes next, what it is came before.
            b"ID" => {
                let (pairs, _) = operands.as_chunks::<2>();
                let about = pairs.iter();
                let about = about.filter_map(|[name, value]| Some((key(name)?, value.clone())));
                let about = ObjectHandle::dictionary(about.collect());
                let image = self.describe(&about)?;
                self.add(image, None);
            }
            _ => {}
        }
        Ok(ParseControl::Continue)
    }

    fn handle_eof(&mut self) -> flpdf::Result<()> {
        Ok(())
    }
}

impl Follow<'_> {
    fn draw(&mut self, name: &[u8]) -> flpdf::Result<()> {
        let Some(object) = self.resource("/XObject", name)? else {
            return Ok(());
        };
        if object.is_image_with_options(false)? {
            let mut image = self.describe(&object.try_get_stream_dict()?)?;
            let id = object.object_ref();
            image.object = id.map(|id| id.number);
            self.add(image, id.map(|id| (id, object)));
        } else if object.is_form_xobject()? {
            self.found.forms += 1;
            if self.depth == DEEPEST_FORM || self.found.forms > MOST_FORMS {
                return Err(Error::Unsupported("its forms never end".to_owned()));
            }
            let about = object.try_get_stream_dict()?;
            let own = about.try_get_key(b"/Resources")?;
            let moved = about.try_get_key(b"/Matrix")?.as_array();
            let moved = moved.and_then(|numbers| matrix(&numbers));
            let mut state = self.state.clone();
            state.place = moved.map_or(state.place, |moved| times(moved, state.place));
            // A form is cut at its box.
            if let Some([x0, y0, x1, y1]) = rect(&about.try_get_key(b"/BBox")?) {
                let seen = around(times([x1 - x0, 0.0, 0.0, y1 - y0, x0, y0], state.place));
                state.is_plain &= self.is_everything(seen);
                state.seen = state.seen.and_then(|before| overlap(before, seen));
            }
            let resources = if own.try_is_null()? {
                self.resources.clone()
            } else {
                own
            };
            if let Some(id) = object.object_ref() {
                let painting = self.state.painting.clone();
                let form = (object.clone(), resources.clone(), painting);
                self.found.painted_forms.entry(id).or_insert(form);
            }
            let mut inner = Follow {
                resources,
                visible: self.visible,
                state,
                saved: Vec::new(),
                path: Path::default(),
                is_clip: false,
                operands: Vec::new(),
                depth: self.depth + 1,
                found: self.found,
            };
            object.parse_as_contents(&mut inner)?;
        }
        Ok(())
    }

    fn add(&mut self, image: DrawnImage, object: Option<(ObjectRef, ObjectHandle)>) {
        let place = self.state.place;
        let [a, b, c, d, ..] = place;
        let is_straight = (b == 0.0 && c == 0.0) || (a == 0.0 && d == 0.0);
        let is_cover = is_straight
            && self.state.is_plain
            && !image.masked
            && image.color != "stencil"
            && self.is_everything(around(place));
        if self.found.images.is_empty() {
            self.found.is_first_plain = self.state.is_plain && !self.found.lines;
        }
        self.found.is_mixed |= !self.state.is_solid || self.found.lines;
        if is_cover {
            self.found.cover = Some(self.found.images.len());
            self.found.lines = false;
            self.found.fonts.clear();
        }
        self.found.images.push(Drawn {
            image,
            object,
            place,
        });
    }

    /// Whether a box holds everything that a viewer shows.
    fn is_everything(&self, [x0, y0, x1, y1]: Rect) -> bool {
        self.visible.is_some_and(|page| {
            x0 <= page[0] + CLOSE
                && y0 <= page[1] + CLOSE
                && x1 >= page[2] - CLOSE
                && y1 >= page[3] - CLOSE
        })
    }

    fn end_path(&mut self) {
        let path = std::mem::take(&mut self.path);
        if std::mem::take(&mut self.is_clip) {
            self.state.is_plain &=
                path.is_box && path.around.is_some_and(|seen| self.is_everything(seen));
            if let Some(seen) = path.around {
                self.state.seen = self.state.seen.and_then(|before| overlap(before, seen));
            }
        }
    }

    fn resource(&self, kind: &str, name: &[u8]) -> flpdf::Result<Option<ObjectHandle>> {
        resource(&self.resources, kind, name)
    }

    fn describe(&self, about: &ObjectHandle) -> flpdf::Result<DrawnImage> {
        let [width, height] =
            [&["/Width", "/W"], &["/Height", "/H"]].map(|keys| integer(about, keys).unwrap_or(0));
        let is_stencil = first(about, &["/ImageMask", "/IM"]).and_then(|mask| mask.as_boolean());
        let mut bits = integer(about, &["/BitsPerComponent", "/BPC"]);
        let color = if is_stencil == Some(true) {
            bits = Some(1);
            "stencil".to_owned()
        } else {
            match first(about, &["/ColorSpace", "/CS"]) {
                Some(space) => self.color(&space, 0)?,
                None => String::new(),
            }
        };
        let filter = first(about, &["/Filter", "/F"]);
        let filters = filter.map_or_else(Vec::new, |filter| {
            filter.as_array().unwrap_or_else(|| vec![filter])
        });
        let formats: Vec<String> = filters.iter().filter_map(format).collect();

        let [a, b, c, d, ..] = self.state.place;
        let dots = |pixels: u32, length: f64| {
            (length > 0.0).then(|| (f64::from(pixels) * 72.0 / length).round() as u32)
        };
        let dpi = dots(width, a.hypot(b)).zip(dots(height, c.hypot(d)));
        let area = |[x0, y0, x1, y1]: Rect| (x1 - x0) * (y1 - y0);
        let seen = self.state.seen;
        let seen = seen.and_then(|seen| overlap(around(self.state.place), seen));
        let share = seen
            .zip(self.visible)
            .map_or(0.0, |(seen, page)| area(seen) / area(page));
        Ok(DrawnImage {
            object: None,
            width,
            height,
            color,
            bits,
            format: if formats.is_empty() {
                "raw".to_owned()
            } else {
                formats.join("+")
            },
            masked: first(about, &["/SMask", "/Mask"]).is_some(),
            dpi: dpi.map(|(across, down)| [across, down]),
            share,
        })
    }

    fn color(&self, space: &ObjectHandle, depth: usize) -> flpdf::Result<String> {
        if let Some(name) = space.as_name() {
            return Ok(match name.as_slice() {
                b"DeviceGray" | b"CalGray" | b"G" => "gray".to_owned(),
                b"DeviceRGB" | b"CalRGB" | b"RGB" => "rgb".to_owned(),
                b"DeviceCMYK" | b"CMYK" => "cmyk".to_owned(),
                // Inline images can name a color space of the page.
                name => match self.resource("/ColorSpace", name)? {
                    Some(space) if depth < 4 => self.color(&space, depth + 1)?,
                    _ => text(name),
                },
            });
        }
        let Some(parts) = space.as_array() else {
            return Ok(String::new());
        };
        let Some(family) = parts.first().and_then(ObjectHandle::as_name) else {
            return Ok(String::new());
        };
        let of = |at: usize| match parts.get(at) {
            Some(space) if depth < 4 => self.color(space, depth + 1),
            _ => Ok(String::new()),
        };
        Ok(match family.as_slice() {
            b"ICCBased" => {
                let profile = parts
                    .get(1)
                    .and_then(|profile| profile.try_get_stream_dict().ok());
                match profile.and_then(|profile| integer(&profile, &["/N"])) {
                    Some(1) => "gray icc".to_owned(),
                    Some(3) => "rgb icc".to_owned(),
                    Some(4) => "cmyk icc".to_owned(),
                    _ => "icc".to_owned(),
                }
            }
            b"Indexed" | b"I" => format!("indexed {}", of(1)?).trim_end().to_owned(),
            b"Separation" | b"DeviceN" => {
                let inks = parts.get(1).map(|inks| {
                    let inks = inks.as_array().unwrap_or_else(|| vec![inks.clone()]);
                    let inks = inks.iter().filter_map(ObjectHandle::as_name);
                    inks.map(|ink| text(&ink)).collect::<Vec<_>>().join("+")
                });
                format!("ink {}", inks.unwrap_or_default())
            }
            // `[/DeviceGray]` is the same as `/DeviceGray`.
            _ if parts.len() == 1 || family.starts_with(b"Cal") => {
                self.color(&parts[0], depth + 1)?
            }
            _ => text(&family),
        })
    }
}

fn text(name: &[u8]) -> String {
    String::from_utf8_lossy(name).into_owned()
}

fn key(name: &ObjectHandle) -> Option<Vec<u8>> {
    Some([b"/", name.as_name()?.as_slice()].concat())
}

/// The first of `keys` that is there. Inline images have short ones.
fn first(about: &ObjectHandle, keys: &[&str]) -> Option<ObjectHandle> {
    keys.iter()
        .filter_map(|key| about.try_get_key(key.as_bytes()).ok())
        .find(|value| !value.is_null())
}

fn integer(about: &ObjectHandle, keys: &[&str]) -> Option<u32> {
    first(about, keys)?.as_integer()?.try_into().ok()
}

fn format(filter: &ObjectHandle) -> Option<String> {
    let name = filter.as_name()?;
    Some(match name.as_slice() {
        b"DCTDecode" | b"DCT" => "jpeg".to_owned(),
        b"JPXDecode" => "jpeg2000".to_owned(),
        b"JBIG2Decode" => "jbig2".to_owned(),
        b"CCITTFaxDecode" | b"CCF" => "fax".to_owned(),
        b"FlateDecode" | b"Fl" => "flate".to_owned(),
        b"LZWDecode" | b"LZW" => "lzw".to_owned(),
        b"RunLengthDecode" | b"RL" => "runlength".to_owned(),
        // Only text around the data.
        b"ASCII85Decode" | b"A85" | b"ASCIIHexDecode" | b"AHx" => return None,
        name => text(name),
    })
}

fn matrix(numbers: &[ObjectHandle]) -> Option<Matrix> {
    let numbers: Vec<f64> = numbers.iter().map(number).collect::<Option<_>>()?;
    numbers.try_into().ok()
}

/// The box around a square from 0 to 1 that a matrix puts on the page. An image is drawn as one.
pub(super) fn around([a, b, c, d, e, f]: Matrix) -> Rect {
    let (x, y) = ([e, e + a, e + c, e + a + c], [f, f + b, f + d, f + b + d]);
    let low = |of: [f64; 4]| of.into_iter().fold(f64::INFINITY, f64::min);
    let high = |of: [f64; 4]| of.into_iter().fold(f64::NEG_INFINITY, f64::max);
    [low(x), low(y), high(x), high(y)]
}

/// Whether these settings leave an image as it is.
fn is_plain(settings: &ObjectHandle) -> bool {
    let is_solid = first(settings, &["/ca"]).is_none_or(|alpha| number(&alpha) == Some(1.0));
    let is_name = |key: &str, names: &[&[u8]]| {
        first(settings, &[key]).is_none_or(|value| {
            let name = value.as_name();
            name.is_some_and(|name| names.contains(&name.as_slice()))
        })
    };
    is_solid
        && is_name("/SMask", &[b"None"])
        && is_name("/BM", &[b"Normal", b"Compatible"])
        && is_name("/TR2", &[b"Default", b"Identity"])
}

/// First `m`, then `n`.
pub(super) fn times(m: Matrix, n: Matrix) -> Matrix {
    let row = |x: f64, y: f64| [x * n[0] + y * n[2], x * n[1] + y * n[3]];
    let ([a, b], [c, d], [e, f]) = (row(m[0], m[1]), row(m[2], m[3]), row(m[4], m[5]));
    [a, b, c, d, e + n[4], f + n[5]]
}

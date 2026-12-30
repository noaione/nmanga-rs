//! Making black real black again.
//!
//! A book is printed with a black ink of its own. When it is exported as RGB for a certain press,
//! full black becomes the dark gray which that ink has on paper, such as (35, 31, 32). That is
//! right for a proof, but not for a screen.
//!
//! The black ink is often still in the file as a color space, with a function from the amount of
//! ink to RGB. So that function also tells which amount of ink any other color came from.

use std::collections::HashSet;
use std::rc::Rc;

use flpdf::pipeline::buffer::Buffer;
use flpdf::{
    ContentToken, ContentTokenType, DecodeLevel, ObjectHandle, PipelineResult, TokenFilter,
    TokenFilterOutput,
};
use hayro::hayro_interpret::Function;
use hayro::hayro_syntax::Pdf as Reader;
use hayro::hayro_syntax::object::{FromBytes, Object, ObjectIdentifier};

use super::images::Content;
use super::profile::{self, Gray};
use super::{PdfError, PdfFile};

type Rgb = [f32; 3];

/// Colors are stored with 8 bits, or as text with a few decimals.
const CLOSE: f32 = 1.5 / 255.0;
/// A black that is no darker than this needs no fixing.
pub(super) const BLACK: f32 = 2.0 / 255.0;
/// The most that a press black has. Paper shows through, so it can be quite light.
const DARK: f32 = 0.25;
/// How far the channels of a black can be apart. The known ones are at 13 of 255.
const NEUTRAL: f32 = 0.1;

/// What [`PdfFile::fix_black`] changed.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BlackFix {
    /// What full black was in each color space that is only black ink.
    pub inks: Vec<[u8; 3]>,
    /// Colors of text, lines and shapes that came from that ink.
    pub colors: usize,
    /// Palettes of images with only such colors.
    pub palettes: usize,
    /// Dark colors on pages where every image is only ink or no ink.
    pub stencil_colors: usize,
    /// The pages with those.
    pub stencil_pages: Vec<u32>,
}

impl PdfFile {
    /// Stores black as gray, wherever it is a dark RGB color.
    ///
    /// The pixels of RGB images are left alone, except for those with a palette.
    pub fn fix_black(&mut self) -> Result<BlackFix, PdfError> {
        let are_stencils = self.each_page(|file, number| Ok(is_stencil(&file.content(number)?)))?;
        self.blacken(false, are_stencils)
    }

    /// [`fix_black`](Self::fix_black), and black that is stored as ink becomes gray too.
    ///
    /// For a printer it is right as it is, but a renderer shows it as the dark gray that it is on
    /// paper. Gray with a profile for a press gets lighter in the same way, and keeps the rest of it.
    pub(super) fn ink_to_gray(&mut self, are_stencils: Vec<bool>) -> Result<(), PdfError> {
        self.blacken(true, are_stencils)?;
        Ok(())
    }

    /// `are_stencils` says for each page whether it [is one](is_stencil).
    fn blacken(&mut self, is_ink: bool, are_stencils: Vec<bool>) -> Result<BlackFix, PdfError> {
        let mut fix = BlackFix::default();
        let objects = self.pdf.get_all_objects().map_err(PdfError::Read)?;
        let mut spaces = Vec::new();
        for object in &objects {
            arrays(object, 0, &mut spaces).map_err(PdfError::Read)?;
        }
        let curves = self.fix_inks(&spaces, is_ink, &mut fix)?;
        self.fix_palettes(&spaces, &curves, &mut fix)?;

        for (number, is_stencil) in (1..).zip(are_stencils) {
            if curves.is_empty() && !is_stencil && !is_ink {
                continue;
            }
            let page = self.pages[number as usize - 1].clone();
            let resources = self.attribute(&page, "/Resources")?;
            let mut recolor = Recolor::new(&curves, is_stencil, is_ink, resources);
            let mut buffer = Buffer::new("page", None);
            let new = page
                .filter_page_contents_with_pipeline(&mut recolor, Some(&mut buffer))
                .and_then(|()| Ok(buffer.get_buffer()?));
            let new = match new {
                Ok(new) => new,
                // One damaged page is no reason to not show the others.
                Err(_) if is_ink => continue,
                Err(error) => return Err(PdfError::Content(number, error)),
            };
            if recolor.count(&mut fix) {
                if recolor.stencil_colors > 0 {
                    fix.stencil_pages.push(number);
                }
                // Another page can have the same content but other color spaces.
                self.pdf
                    .new_stream_with_data(Rc::new(new))
                    .and_then(|stream| page.replace_key(b"/Contents", stream))
                    .map_err(PdfError::Read)?;
                self.changed = true;
            }
        }
        if !curves.is_empty() || is_ink {
            for object in &objects {
                match self.fix_form(object, &curves, is_ink, &mut fix) {
                    Err(error) if !is_ink => return Err(PdfError::Read(error)),
                    _ => {}
                }
            }
        }
        Ok(fix)
    }

    /// Makes color spaces with only black ink linear, and returns what they were.
    fn fix_inks(
        &mut self,
        spaces: &[ObjectHandle],
        is_ink: bool,
        fix: &mut BlackFix,
    ) -> Result<Vec<Curve>, PdfError> {
        let mut curves: Vec<Curve> = Vec::new();
        for space in spaces {
            let parts = space.as_array().unwrap_or_default();
            let device_gray = || ObjectHandle::name(b"DeviceGray".to_vec());
            if is_ink
                && channels(space) == Some(1)
                && parts[0].as_name().as_deref() == Some(b"ICCBased")
            {
                let data = parts[1].get_stream_data(DecodeLevel::Generalized);
                let written = match data.ok().and_then(|data| profile::check(&data)) {
                    Some(Gray::Kept) => continue,
                    Some(Gray::Fixed(new)) => {
                        let none = || Some(ObjectHandle::null());
                        parts[1].replace_stream_data(Rc::new(new), none(), none())
                    }
                    Some(Gray::Usual) | None => space.set_array_items(vec![device_gray()]),
                };
                written.map_err(PdfError::Read)?;
                self.changed = true;
                continue;
            }
            if !is_black_ink(&parts) {
                continue;
            }
            let is_cmyk = channels(&parts[2]) == Some(4);
            if !(is_ink && is_cmyk) && channels(&parts[2]) != Some(3) {
                continue;
            }
            if !is_cmyk {
                // The other library can calculate functions, which this one cannot.
                let Some(curve) = Curve::read(self.reader(), &parts[3]) else {
                    continue;
                };
                fix.inks
                    .push(curve.full().map(|c| (c * 255.0).round() as u8));
                if !curves.contains(&curve) {
                    curves.push(curve);
                }
            }
            let linear = |start: i64, end: i64| {
                let list = |numbers: &[i64]| {
                    let numbers = numbers.iter().copied().map(ObjectHandle::integer);
                    ObjectHandle::array(numbers.collect())
                };
                ObjectHandle::dictionary(vec![
                    (b"/FunctionType".to_vec(), ObjectHandle::integer(2)),
                    (b"/Domain".to_vec(), list(&[0, 1])),
                    (b"/C0".to_vec(), list(&[start])),
                    (b"/C1".to_vec(), list(&[end])),
                    (b"/N".to_vec(), ObjectHandle::integer(1)),
                ])
            };
            // A fifth part can describe the ink once more, and some viewers use that.
            space
                .set_array_items(vec![
                    parts[0].clone(),
                    parts[1].clone(),
                    device_gray(),
                    linear(1, 0),
                ])
                .map_err(PdfError::Read)?;
            self.changed = true;
        }
        Ok(curves)
    }

    fn fix_palettes(
        &mut self,
        spaces: &[ObjectHandle],
        curves: &[Curve],
        fix: &mut BlackFix,
    ) -> Result<(), PdfError> {
        let mut done = HashSet::new();
        for space in spaces.iter().filter(|_| !curves.is_empty()) {
            let parts = space.as_array().unwrap_or_default();
            let is_indexed = parts.len() == 4
                && matches!(parts[0].as_name().as_deref(), Some(b"Indexed" | b"I"))
                && channels(&parts[1]) == Some(3);
            // Two images can share a palette, and doing it twice would change it twice.
            if !is_indexed || parts[3].object_ref().is_some_and(|id| !done.insert(id)) {
                continue;
            }
            let is_stream = parts[3].try_is_stream().map_err(PdfError::Read)?;
            let old = if is_stream {
                let data = parts[3].get_stream_data(DecodeLevel::Generalized);
                data.map_err(PdfError::Read)?.to_vec()
            } else {
                parts[3].as_string().unwrap_or_default()
            };
            let Some(new) = palette(&old, curves).filter(|new| *new != old) else {
                continue;
            };
            let written = if is_stream {
                let none = || Some(ObjectHandle::null());
                parts[3].replace_stream_data(Rc::new(new), none(), none())
            } else {
                space.set_array_item(3, ObjectHandle::string(new))
            };
            written.map_err(PdfError::Read)?;
            fix.palettes += 1;
            self.changed = true;
        }
        Ok(())
    }

    /// Forms and patterns are drawn by pages, and have content of their own.
    fn fix_form(
        &mut self,
        object: &ObjectHandle,
        curves: &[Curve],
        is_ink: bool,
        fix: &mut BlackFix,
    ) -> flpdf::Result<()> {
        if !object.try_is_stream()? {
            return Ok(());
        }
        let about = object.try_get_stream_dict()?;
        let is_pattern = about.try_get_key(b"/PatternType")?.as_integer() == Some(1);
        if !is_pattern && !object.is_form_xobject()? {
            return Ok(());
        }
        let resources = about.try_get_key(b"/Resources")?;
        let mut recolor = Recolor::new(curves, false, is_ink, Some(resources));
        let mut buffer = Buffer::new("form", None);
        object.filter_as_contents_with_pipeline(&mut recolor, Some(&mut buffer))?;
        let new = buffer.get_buffer()?;
        if recolor.count(fix) {
            let none = || Some(ObjectHandle::null());
            object.replace_stream_data(Rc::new(new), none(), none())?;
            self.changed = true;
        }
        Ok(())
    }
}

/// Whether every image of a page is only ink or no ink. Its text and lines are meant to be as black
/// as those then. Elsewhere a dark color can be on purpose.
pub(super) fn is_stencil(content: &Content) -> bool {
    let mut images = content.images.iter();
    !content.images.is_empty() && images.all(|drawn| drawn.image.color == "stencil")
}

/// The arrays in an object that can be color spaces. Other objects that it only refers to are not
/// followed, as they come up by themselves.
fn arrays(object: &ObjectHandle, depth: usize, found: &mut Vec<ObjectHandle>) -> flpdf::Result<()> {
    if depth > 32 {
        return Ok(());
    }
    let children: Vec<ObjectHandle> = if object.try_is_stream()? {
        vec![object.try_get_stream_dict()?]
    } else if let Some(items) = object.as_array() {
        if items.len() >= 2 && items[0].as_name().is_some() {
            found.push(object.clone());
        }
        items
    } else {
        object
            .as_dictionary()
            .unwrap_or_default()
            .into_values()
            .collect()
    };
    for child in children.iter().filter(|child| child.is_direct()) {
        arrays(child, depth + 1, found)?;
    }
    Ok(())
}

/// `[/Separation /Black …]`, or `[/DeviceN [/Black] …]`.
fn is_black_ink(parts: &[ObjectHandle]) -> bool {
    if parts.len() < 4 {
        return false;
    }
    let ink = match parts[0].as_name().as_deref() {
        Some(b"Separation") => parts[1].as_name(),
        Some(b"DeviceN") => match parts[1].as_array().unwrap_or_default().as_slice() {
            [ink] => ink.as_name(),
            _ => None,
        },
        _ => None,
    };
    ink.is_some_and(|ink| ink.eq_ignore_ascii_case(b"Black"))
}

/// How many channels a color space of light or ink has. None for the others, such as palettes.
fn channels(space: &ObjectHandle) -> Option<i64> {
    let parts = space.as_array();
    let first = parts.as_ref().and_then(|parts| parts.first());
    match first.unwrap_or(space).as_name()?.as_slice() {
        b"DeviceGray" | b"CalGray" | b"G" => Some(1),
        b"DeviceRGB" | b"CalRGB" | b"RGB" => Some(3),
        b"DeviceCMYK" | b"CMYK" => Some(4),
        b"ICCBased" => {
            let about = parts.as_ref()?.get(1)?.try_get_stream_dict().ok()?;
            about.try_get_key(b"/N").ok()?.as_integer()
        }
        _ => None,
    }
}

/// The RGB color for each amount of black ink, from none to full.
#[derive(Debug, Clone, PartialEq)]
struct Curve(Vec<Rgb>);

impl Curve {
    const STEPS: usize = 1024;

    /// None if it cannot be read, is not a black, or is fine as it is.
    fn read(reader: Option<&Reader>, function: &ObjectHandle) -> Option<Self> {
        let function = match function.object_ref() {
            Some(id) => {
                let id = ObjectIdentifier::new(id.number, id.generation.into());
                Function::new(&reader?.xref().get::<Object<'_>>(id)?)?
            }
            None => Function::new(&Object::from_bytes(&function.unparse_resolved().ok()?)?)?,
        };
        if function.num_inputs() != 1 || function.num_outputs() != 3 {
            return None;
        }
        let inks: Vec<f32> = (0..=Self::STEPS)
            .map(|step| step as f32 / Self::STEPS as f32)
            .collect();
        let mut colors = vec![0.0; inks.len() * 3];
        function.eval(&inks, &mut colors)?;
        let curve = Self(colors.as_chunks::<3>().0.to_vec());
        let paper = curve.0.first()?.iter().all(|&c| c > 0.95);
        (paper && is_dark(curve.full())).then_some(curve)
    }

    fn full(&self) -> Rgb {
        self.0[Self::STEPS]
    }

    /// The gray that a color was before it was changed, if this curve goes through it.
    fn gray(&self, color: Rgb) -> Option<f32> {
        let away = |on: &Rgb| {
            let channels = on.iter().zip(color).map(|(on, c)| (on - c).abs());
            channels.fold(0.0, f32::max)
        };
        let steps = self.0.iter().map(away).enumerate();
        let (step, away) = steps.min_by(|a, b| a.1.total_cmp(&b.1))?;
        (away <= CLOSE).then_some(1.0 - step as f32 / Self::STEPS as f32)
    }
}

/// Whether it is a press black: almost gray and dark, but not black.
fn is_dark(color: Rgb) -> bool {
    let most = color.into_iter().fold(0.0, f32::max);
    let least = color.into_iter().fold(1.0, f32::min);
    most > BLACK && most <= DARK && most - least <= NEUTRAL
}

fn gray(curves: &[Curve], color: Rgb) -> Option<f32> {
    // White and black are the same in both.
    let is_pure = |pure: f32| color.iter().all(|c| (c - pure).abs() < 0.001);
    if is_pure(0.0) || is_pure(1.0) {
        return None;
    }
    curves.iter().find_map(|curve| curve.gray(color))
}

/// The new palette, if all of its colors came from black ink. One that has others is a normal gray
/// or a colored image, and only changing some of it would show.
fn palette(old: &[u8], curves: &[Curve]) -> Option<Vec<u8>> {
    let (colors, rest) = old.as_chunks::<3>();
    let mut new = Vec::with_capacity(old.len());
    for &color in colors {
        if color == [0; 3] || color == [255; 3] {
            new.extend(color);
            continue;
        }
        let gray = gray(curves, color.map(|c| f32::from(c) / 255.0))?;
        new.extend([(gray * 255.0).round() as u8; 3]);
    }
    new.extend(rest);
    Some(new)
}

/// What fills or lines are painted with.
#[derive(Clone, Default)]
struct Paint {
    /// The name of the color space, if it is RGB or CMYK.
    space: Option<Vec<u8>>,
    /// Whether it is gray now, so the color space has to be set again for the next color.
    replaced: bool,
}

/// Goes through content and changes the colors in it. Everything else stays byte for byte.
struct Recolor<'a> {
    curves: &'a [Curve],
    is_stencil: bool,
    /// Whether to change CMYK colors that are only black.
    is_ink: bool,
    resources: Option<ObjectHandle>,
    /// For fills and lines.
    paint: [Paint; 2],
    saved: Vec<[Paint; 2]>,
    /// What came since the last operator, with the spaces between.
    waiting: Vec<ContentToken>,
    colors: usize,
    stencil_colors: usize,
}

impl<'a> Recolor<'a> {
    fn new(
        curves: &'a [Curve],
        is_stencil: bool,
        is_ink: bool,
        resources: Option<ObjectHandle>,
    ) -> Self {
        Self {
            curves,
            is_stencil,
            is_ink,
            resources,
            paint: Default::default(),
            saved: Vec::new(),
            waiting: Vec::new(),
            colors: 0,
            stencil_colors: 0,
        }
    }

    /// Adds what was changed to `fix`, and returns whether that is anything.
    fn count(&self, fix: &mut BlackFix) -> bool {
        fix.colors += self.colors;
        fix.stencil_colors += self.stencil_colors;
        self.colors + self.stencil_colors > 0
    }

    /// Whether a color space can have colors to change.
    fn has_black(&self, name: &[u8]) -> bool {
        if matches!(name, b"/DeviceRGB" | b"/DeviceCMYK") {
            return true;
        }
        let spaces = self.resources.as_ref().and_then(|resources| {
            let spaces = resources.as_dictionary()?.remove(&b"/ColorSpace"[..])?;
            spaces.as_dictionary()
        });
        let channels = spaces.and_then(|spaces| channels(spaces.get(name)?));
        matches!(channels, Some(3 | 4))
    }

    /// The gray to use for the color before the operator.
    fn gray(&mut self) -> Option<f32> {
        let numbers = self.waiting.iter().filter(|token| {
            matches!(
                token.token_type,
                ContentTokenType::Integer | ContentTokenType::Real
            )
        });
        let numbers: Vec<f32> = numbers
            .map(|token| std::str::from_utf8(&token.value).ok()?.parse().ok())
            .collect::<Option<_>>()?;
        if let [c, m, y, k] = numbers[..] {
            let is_black = self.is_ink && c == 0.0 && m == 0.0 && y == 0.0;
            self.colors += usize::from(is_black);
            return is_black.then_some(1.0 - k);
        }
        let color: Rgb = numbers.try_into().ok()?;
        if let Some(gray) = gray(self.curves, color) {
            self.colors += 1;
            Some(gray)
        } else if self.is_stencil && is_dark(color) {
            self.stencil_colors += 1;
            Some(0.0)
        } else {
            None
        }
    }
}

impl TokenFilter for Recolor<'_> {
    fn handle_token(
        &mut self,
        token: &ContentToken,
        output: &mut TokenFilterOutput<'_>,
    ) -> PipelineResult<()> {
        if token.token_type != ContentTokenType::Word {
            self.waiting.push(token.clone());
            return Ok(());
        }
        let operator = token.value.as_slice();
        let line = usize::from(operator.first().is_some_and(u8::is_ascii_uppercase));
        match operator {
            b"q" => self.saved.push(self.paint.clone()),
            b"Q" => self.paint = self.saved.pop().unwrap_or_default(),
            b"g" | b"G" => self.paint[line] = Paint::default(),
            b"cs" | b"CS" => {
                let mut names = self.waiting.iter();
                let name = names.find(|token| token.token_type == ContentTokenType::Name);
                let space = name.map(|name| name.value.clone());
                self.paint[line] = Paint {
                    space: space.filter(|name| self.has_black(name)),
                    replaced: false,
                };
            }
            b"rg" | b"RG" | b"k" | b"K" | b"sc" | b"SC" | b"scn" | b"SCN" => {
                let is_device = matches!(operator, b"rg" | b"RG" | b"k" | b"K");
                if is_device {
                    self.paint[line] = Paint::default();
                }
                if is_device || self.paint[line].space.is_some() {
                    if let Some(gray) = self.gray() {
                        self.paint[line].replaced = !is_device;
                        // What was between the numbers is only space, or a comment.
                        self.waiting.clear();
                        let gray = (gray * 10_000.0).round() / 10_000.0;
                        let operator = if line == 1 { "G" } else { "g" };
                        return output.write(format!("\n{gray} {operator}").as_bytes());
                    }
                    if std::mem::take(&mut self.paint[line].replaced)
                        && let Some(space) = &self.paint[line].space
                    {
                        let operator = if line == 1 { " CS" } else { " cs" };
                        output.write(b"\n")?;
                        // A name can have characters that have to be written in another way.
                        let name = ContentToken::new(ContentTokenType::Name, space.clone());
                        output.write_token(&name)?;
                        output.write(operator.as_bytes())?;
                        output.write(b"\n")?;
                    }
                }
            }
            _ => {}
        }
        for waiting in self.waiting.drain(..) {
            output.write_token(&waiting)?;
        }
        output.write_token(token)
    }

    fn handle_eof(&mut self, output: &mut TokenFilterOutput<'_>) -> PipelineResult<()> {
        for waiting in self.waiting.drain(..) {
            output.write_token(&waiting)?;
        }
        Ok(())
    }
}

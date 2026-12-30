//! Finds the font for each character, and places glyphs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use fontdb::{Database, FaceInfo, ID, Source as Place};
use harfrust::font::glyph::outline::{DrawMemory, DrawOptions, PathSink};
use harfrust::font::metrics::LineBox;
use harfrust::font::variation::Variation;
use harfrust::{Buffer, Direction, Feature, Font, GlyphId, ShapeOptions, ShaperFont, Tag, shape};
use vello_cpu::kurbo::BezPath;

use crate::css::{FontFace, Source};
use crate::style::{FontStyle, Style};
use crate::{Files, PaintError, open};

/// What stands for a kind of font, as in a browser. Those of Liberation have letters of the same width
/// as the ones before them, for computers without those.
const GENERIC: &[(&str, &[&str])] = &[
    ("serif", &["Times New Roman", "Liberation Serif"]),
    ("sans-serif", &["Arial", "Liberation Sans"]),
    ("monospace", &["Courier New", "Liberation Mono"]),
    ("cursive", &["Times New Roman", "Liberation Serif"]),
    ("fantasy", &["Impact", "Arial", "Liberation Sans"]),
];

/// How many bytes a font can have once it is unpacked.
const MAX_FONT: u32 = 128 << 20;

/// From here on a font is bold.
const BOLD: u16 = 600;

/// A font at any size.
pub struct Face {
    font: Font,
    /// How far lines are apart, as parts of the size of the text: above and below the baseline, and
    /// what is between them.
    line: [f64; 3],
    /// Where a line under the text is, and how thick.
    underline: (f64, f64),
    strike: (f64, f64),
    x_height: f64,
}

/// The place of a line of text around its baseline, in whole pixels, as Chromium has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Metrics {
    pub ascent: f64,
    pub descent: f64,
    pub gap: f64,
    pub x_height: f64,
}

/// A line that is drawn with the text, from its top, where the baseline is 0.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub top: f64,
    pub thickness: f64,
}

/// A glyph from where the last one ended, in pixels, with y going up.
#[derive(Debug, Clone, Copy)]
pub struct Glyph {
    pub id: u32,
    pub x: f64,
    pub y: f64,
    pub advance: f64,
    /// Which byte of the text it is for.
    pub at: usize,
}

impl Face {
    fn new(font: Font) -> Option<Self> {
        let metrics = font.metrics();
        let em = f64::from(metrics.units_per_em);
        if em <= 0.0 {
            return None;
        }
        // Not only `h_line`, which takes the ones in `OS/2` if a font says so. Chromium on macOS does
        // not, and the text of a book sits too high in its bubbles with those.
        let is_there =
            |line: &LineBox| line.ascender.to_f64() != 0.0 || line.descender.to_f64() != 0.0;
        let hhea = metrics.hhea_line.filter(is_there);
        let line = hhea.or_else(|| metrics.h_line())?;
        let of = |value: f64| value / em;
        let style = font.style_metrics();
        let decoration = |found: Option<(f64, f64)>, first| match found {
            Some((position, thickness)) if thickness > 0.0 => (of(position), of(thickness)),
            _ => first,
        };
        let underline = style.underline.as_ref();
        let underline = underline.map(|one| (one.position.to_f64(), one.thickness.to_f64()));
        let strike = style.strike_through.as_ref();
        let strike = strike.map(|one| (one.position.to_f64(), one.thickness.to_f64()));
        let x_height = metrics.x_height.map(|x| x.to_f64()).filter(|&x| x > 0.0);
        Some(Self {
            line: [
                of(line.ascender.to_f64()),
                -of(line.descender.to_f64()),
                of(line.line_gap.to_f64()),
            ],
            underline: decoration(underline, (-0.1, 0.05)),
            strike: decoration(strike, (0.3, 0.05)),
            x_height: x_height.map_or(0.5, of),
            font,
        })
    }

    /// A font that can change its shape, as it is for text of this size and weight.
    fn fitted(self: &Arc<Self>, size: f64, weight: Option<u16>) -> Arc<Self> {
        let axes = self.font.axes();
        let has = |tag: &[u8; 4]| axes.get_by_tag(Tag::new(tag)).is_some();
        let set = |tag: &[u8; 4], value| Variation::new(Tag::new(tag), value);
        let size = has(b"opsz").then(|| set(b"opsz", size as f32));
        let weight = weight.filter(|_| has(b"wght"));
        let weight = weight.map(|weight| set(b"wght", f32::from(weight)));
        let all: Vec<Variation> = size.into_iter().chain(weight).collect();
        if all.is_empty() {
            return Arc::clone(self);
        }
        let font = self.font.instance_builder().variations(all).build();
        Self::new(font).map_or_else(|| Arc::clone(self), Arc::new)
    }

    pub fn metrics(&self, size: f64) -> Metrics {
        let [ascent, descent, gap] = self.line.map(|part| part * size);
        Metrics {
            ascent: ascent.round(),
            descent: descent.round(),
            gap: gap.max(0.0).round(),
            x_height: self.x_height * size,
        }
    }

    pub fn underline(&self, size: f64) -> Line {
        Self::line((self.underline.0 * size, self.underline.1 * size))
    }

    pub fn strike(&self, size: f64) -> Line {
        Self::line((self.strike.0 * size, self.strike.1 * size))
    }

    fn line((position, thickness): (f64, f64)) -> Line {
        Line {
            top: -position,
            thickness: thickness.max(1.0),
        }
    }

    pub fn has(&self, letter: char) -> bool {
        self.font.charmap().map_unicode(letter).is_some()
    }

    /// The glyphs for `text` from left to right. Without `ligatures`, each letter has its own.
    pub fn shape(&self, text: &str, size: f64, ligatures: bool) -> Result<Vec<Glyph>, PaintError> {
        let mut buffer = Buffer::new();
        buffer.push_str(text);
        buffer.guess_segment_properties();
        if buffer.direction() != Direction::LeftToRight {
            return Err(PaintError::Text(format!(
                "`{}` is not written from left to right",
                text.trim()
            )));
        }
        let off = |tag: &[u8; 4]| Feature::new(Tag::new(tag), 0, ..);
        let features = match ligatures {
            true => Vec::new(),
            false => vec![off(b"liga"), off(b"clig")],
        };
        let options = ShapeOptions::new().features(&features);
        shape(&ShaperFont::new(&self.font), &mut buffer, options)
            .map_err(|error| PaintError::Text(format!("cannot place `{text}`: {error}")))?;
        let times = size / f64::from(self.font.metrics().units_per_em);
        let infos = buffer.glyph_infos().iter();
        let all = infos
            .zip(buffer.glyph_positions())
            .map(|(info, place)| Glyph {
                id: info.glyph_id,
                x: f64::from(place.x_offset) * times,
                y: f64::from(place.y_offset) * times,
                advance: f64::from(place.x_advance) * times,
                at: info.cluster as usize,
            });
        Ok(all.collect())
    }

    /// Adds the outline of a glyph to `path`, with its baseline at `y`.
    pub fn outline(&self, glyph: u32, size: f64, (x, y): (f64, f64), path: &mut BezPath) {
        let Some(outline) = self.font.outline_glyphs().get(GlyphId::new(glyph)) else {
            return;
        };
        let mut pen = Pen {
            path,
            x,
            y,
            times: size / f64::from(self.font.metrics().units_per_em),
        };
        // A glyph that is damaged is left out, as others do.
        let _ = outline.draw(&DrawOptions::new(), DrawMemory::default(), &mut pen);
    }

    /// Whether a glyph has colors or is an image, such as an emoji.
    pub fn is_drawing(&self, glyph: u32) -> bool {
        let glyph = GlyphId::new(glyph);
        self.font.color_glyphs().get(glyph).is_some()
            || self.font.bitmap_strikes().iter().next().is_some()
                && self.font.outline_glyphs().get(glyph).is_none()
    }
}

struct Pen<'a> {
    path: &'a mut BezPath,
    x: f64,
    y: f64,
    times: f64,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> (f64, f64) {
        (
            self.x + f64::from(x) * self.times,
            self.y - f64::from(y) * self.times,
        )
    }
}

impl PathSink for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.path.move_to(self.at(x, y));
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.path.line_to(self.at(x, y));
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.path.quad_to(self.at(cx, cy), self.at(x, y));
    }

    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        self.path
            .curve_to(self.at(ax, ay), self.at(bx, by), self.at(x, y));
    }

    fn close(&mut self) {
        self.path.close_path();
    }
}

/// The fonts of the system and those of a book, which are only read once.
#[derive(Default)]
pub struct Fonts {
    system: OnceLock<Database>,
    installed: Mutex<HashMap<ID, Option<Arc<Face>>>>,
    /// By the path in the book.
    book: Mutex<HashMap<String, Option<Arc<Face>>>>,
}

/// What the text of an element can be drawn with, the best first.
pub type Stack = Vec<Arc<Face>>;

impl Fonts {
    fn system(&self) -> &Database {
        self.system.get_or_init(|| {
            let mut system = Database::new();
            system.load_system_fonts();
            system
        })
    }

    /// The fonts that `style` asks for, and then the one for text without a font.
    pub fn stack(
        &self,
        style: &Style,
        faces: &[FontFace],
        files: &Files,
    ) -> Result<Stack, PaintError> {
        let mut stack = Vec::new();
        let look = |face: &FontFace| {
            let (least, most) = face.weight;
            (style.font_weight.clamp(least, most), face.style)
        };
        let mut generic = false;
        for family in style.font_family.iter() {
            let lower = family.to_ascii_lowercase();
            let own = faces
                .iter()
                .filter(|one| one.family.eq_ignore_ascii_case(family));
            let found = if let Some(face) = best(own, style, look) {
                let (least, most) = face.weight;
                let weight = style.font_weight.clamp(least, most);
                fits(family, (weight, face.style), style)
                    .and_then(|()| self.of_book(face, files))
                    .map(|found| Some(found.fitted(style.em(), Some(weight))))
            } else if let Some((_, names)) = GENERIC.iter().find(|(name, _)| *name == lower) {
                generic = true;
                self.generic(names, style)
            } else {
                self.by_name(family, style)
            };
            match found {
                Ok(found) => stack.extend(found),
                // Only the first one is for all of the text.
                Err(error) if stack.is_empty() => return Err(error),
                Err(_) => {}
            }
        }
        if stack.is_empty() && !generic && !style.font_family.is_empty() {
            return Err(PaintError::Font(format!(
                "the font `{}` is not in the book and not installed",
                style.font_family.join("`, `")
            )));
        }
        if !generic {
            match self.generic(GENERIC[0].1, style) {
                Ok(found) => stack.extend(found),
                Err(error) if stack.is_empty() => return Err(error),
                Err(_) => {}
            }
        }
        match stack.is_empty() {
            true => Err(PaintError::Font("no font is installed for text".into())),
            false => Ok(stack),
        }
    }

    /// The first of `names` that is installed, or what the system has for text.
    fn generic(&self, names: &[&str], style: &Style) -> Result<Option<Arc<Face>>, PaintError> {
        for name in names {
            if let Some(face) = self.by_name(name, style)? {
                return Ok(Some(face));
            }
        }
        // On Linux, fontconfig says what these are.
        let family = match names == GENERIC[0].1 {
            true => fontdb::Family::Serif,
            false => fontdb::Family::SansSerif,
        };
        let system = self.system();
        self.by_name(system.family_name(&family), style)
    }

    fn by_name(&self, name: &str, style: &Style) -> Result<Option<Arc<Face>>, PaintError> {
        let system = self.system();
        let is_same = |face: &&FaceInfo| {
            let mut names = face.families.iter();
            names.any(|(one, _)| one.eq_ignore_ascii_case(name))
                || face.post_script_name.eq_ignore_ascii_case(name)
        };
        let look = |face: &&FaceInfo| {
            let style = match face.style {
                fontdb::Style::Normal => FontStyle::Normal,
                fontdb::Style::Italic => FontStyle::Italic,
                fontdb::Style::Oblique => FontStyle::Oblique,
            };
            (face.weight.0, style)
        };
        let all: Vec<&FaceInfo> = system.faces().filter(is_same).collect();
        // The narrow ones often have the same name.
        let is_normal = |face: &&FaceInfo| face.stretch == fontdb::Stretch::Normal;
        let normal = all.iter().any(is_normal);
        let all = all.into_iter().filter(|face| !normal || is_normal(face));
        let Some(found) = best(all, style, |face| look(&face)) else {
            return Ok(None);
        };
        fits(name, look(&found), style)?;
        let mut installed = lock(&self.installed);
        let face = installed
            .entry(found.id)
            .or_insert_with(|| read(system, found));
        match face {
            Some(face) => Ok(Some(face.fitted(style.em(), None))),
            None => Err(PaintError::Font(format!(
                "the font `{name}` cannot be read"
            ))),
        }
    }

    fn of_book(&self, face: &FontFace, files: &Files) -> Result<Arc<Face>, PaintError> {
        let mut reason = String::from("it names no file");
        for source in &face.sources {
            match source {
                Source::Local(name) => {
                    let plain = Style::default();
                    if let Ok(Some(found)) = self.by_name(name, &plain) {
                        return Ok(found);
                    }
                    reason = format!("`{name}` is not installed");
                }
                Source::Url(url) => {
                    let Some(file) = open(files, &face.base, url) else {
                        reason = format!("{url} is not in the book");
                        continue;
                    };
                    let mut book = lock(&self.book);
                    let found = book.entry(file.path.clone()).or_insert_with(|| {
                        Face::new(Font::new(unpack(file.data)?, 0)?).map(Arc::new)
                    });
                    match found {
                        Some(found) => return Ok(Arc::clone(found)),
                        None => reason = format!("{} is damaged", file.path),
                    }
                }
            }
        }
        Err(PaintError::Font(format!(
            "the font `{}` cannot be used: {reason}",
            face.family
        )))
    }
}

/// The font that is in a WOFF or WOFF2, which are only packed. Others stay as they are.
fn unpack(data: Vec<u8>) -> Option<Vec<u8>> {
    let is_second = match data.first_chunk()? {
        b"wOFF" => false,
        b"wOF2" => true,
        _ => return Some(data),
    };
    // It says how large the font in it is, which could be anything.
    let size = u32::from_be_bytes(*data.get(16..)?.first_chunk()?);
    if size > MAX_FONT {
        return None;
    }
    let font = match is_second {
        true => wuff::decompress_woff2(&data),
        false => wuff::decompress_woff1(&data),
    };
    font.ok()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read(system: &Database, face: &FaceInfo) -> Option<Arc<Face>> {
    // Not from memory that is shared with the file, which would need `unsafe`.
    let data = match &face.source {
        Place::File(path) | Place::SharedFile(path, _) => std::fs::read(path).ok()?,
        Place::Binary(_) => system.with_face_data(face.id, |data, _| data.to_vec())?,
    };
    Face::new(Font::new(data, face.index)?).map(Arc::new)
}

/// The font of a family that looks like `style` the most.
fn best<T: Copy>(
    all: impl Iterator<Item = T>,
    style: &Style,
    look: impl Fn(T) -> (u16, FontStyle),
) -> Option<T> {
    let upright = |style| style == FontStyle::Normal;
    all.min_by_key(|&one| {
        let (weight, slant) = look(one);
        (
            upright(slant) != upright(style.font_style),
            weight.abs_diff(style.font_weight),
        )
    })
}

/// A browser makes a font bold or slanted if the family has none that is. That is not drawn yet.
fn fits(name: &str, (weight, slant): (u16, FontStyle), style: &Style) -> Result<(), PaintError> {
    let missing = if style.font_weight >= BOLD && weight < BOLD {
        "bold"
    } else if style.font_style != FontStyle::Normal && slant == FontStyle::Normal {
        "italic"
    } else {
        return Ok(());
    };
    Err(PaintError::Font(format!(
        "the font `{name}` has no {missing} letters"
    )))
}

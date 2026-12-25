//! Fonts that a PDF names but does not have in it.
//!
//! The renderer knows how to draw Chinese, Japanese and Korean text with another font, and asks
//! for it. For other text it only asks for one of the 14 fonts that every viewer has, without the
//! name. So a font for that is put into the file, which is only a copy in memory.

use std::collections::HashMap;
use std::fs;
use std::rc::Rc;
use std::sync::Arc;

use flpdf::{ObjectHandle, ObjectRef};
use fontdb::{Database, FaceInfo, ID, Source, Stretch, Style, Weight};
use hayro::hayro_interpret::font::{FontData, FontQuery};

use super::{PdfError, PdfFile, number};

/// Gives the data of a font, and which one it is in there.
type Resolver = Arc<dyn Fn(&FontQuery) -> Option<(FontData, u32)> + Send + Sync>;

/// The name of a font that [`Fonts::resolver`] gives, before its number.
const OURS: &str = "nmanga-font-";
/// Viewers have these, so files do not need to.
const STANDARD: [&str; 14] = [
    "Helvetica",
    "Helvetica-Bold",
    "Helvetica-Oblique",
    "Helvetica-BoldOblique",
    "Courier",
    "Courier-Bold",
    "Courier-Oblique",
    "Courier-BoldOblique",
    "Times-Roman",
    "Times-Bold",
    "Times-Italic",
    "Times-BoldItalic",
    "ZapfDingbats",
    "Symbol",
];

/// The fonts that systems come with, the better ones first, with and without serifs.
type Families = [&'static [&'static str]; 2];
const JAPANESE: Families = [
    &[
        "Hiragino Mincho ProN",
        "Yu Mincho",
        "YuMincho",
        "BIZ UDMincho",
        "MS Mincho",
        "Noto Serif CJK JP",
        "Noto Serif JP",
        "Source Han Serif JP",
        "IPAexMincho",
        "IPAMincho",
    ],
    &[
        "Hiragino Sans",
        "Hiragino Kaku Gothic ProN",
        "Yu Gothic",
        "YuGothic",
        "BIZ UDGothic",
        "Meiryo",
        "MS Gothic",
        "Noto Sans CJK JP",
        "Noto Sans JP",
        "Source Han Sans JP",
        "IPAexGothic",
        "IPAGothic",
        "VL Gothic",
    ],
];
const SIMPLIFIED: Families = [
    &["Songti SC", "SimSun", "Noto Serif CJK SC", "Noto Serif SC"],
    &[
        "PingFang SC",
        "Hiragino Sans GB",
        "Microsoft YaHei",
        "SimHei",
        "Noto Sans CJK SC",
        "Noto Sans SC",
        "WenQuanYi Zen Hei",
    ],
];
const TRADITIONAL: Families = [
    &[
        "Songti TC",
        "PMingLiU",
        "MingLiU",
        "Noto Serif CJK TC",
        "Noto Serif TC",
    ],
    &[
        "PingFang TC",
        "Heiti TC",
        "Microsoft JhengHei",
        "Noto Sans CJK TC",
        "Noto Sans TC",
    ],
];
const KOREAN: Families = [
    &[
        "AppleMyungjo",
        "Batang",
        "Noto Serif CJK KR",
        "Noto Serif KR",
        "NanumMyeongjo",
    ],
    &[
        "Apple SD Gothic Neo",
        "Malgun Gothic",
        "Gulim",
        "Noto Sans CJK KR",
        "Noto Sans KR",
        "NanumGothic",
    ],
];

/// A font that text of a page uses.
#[derive(Clone)]
pub(super) struct UsedFont {
    pub object: ObjectHandle,
    /// Which one it is, if it is written into the page or form and has no number.
    pub place: (usize, Vec<u8>),
}

impl PartialEq for UsedFont {
    fn eq(&self, other: &Self) -> bool {
        match (self.object.object_ref(), other.object.object_ref()) {
            (None, None) => self.place == other.place,
            (a, b) => a == b,
        }
    }
}

/// What was used in place of a font.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Replacement {
    /// Another font of the system.
    Installed(String),
    /// One of the few that are built in.
    BuiltIn,
    /// None has its letters.
    Nothing,
}

/// A font that is not in the PDF and not installed.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReplacedFont {
    pub name: String,
    pub by: Replacement,
}

/// The fonts for a file, and what they replaced on each page.
#[derive(Default)]
pub(super) struct Fonts {
    given: Vec<(FontData, u32)>,
    pub replaced: Vec<Vec<ReplacedFont>>,
}

impl Fonts {
    /// What gives the renderer its fonts.
    pub fn resolver(&self) -> Resolver {
        let given = self.given.clone();
        Arc::new(move |query| match query {
            FontQuery::Standard(font) => Some(font.font_data()),
            FontQuery::Fallback(font) => {
                let name = font.post_script_name.as_deref().unwrap_or_default();
                let number = name.strip_prefix(OURS).and_then(|at| at.parse().ok());
                let ours = number.and_then(|at: usize| given.get(at).cloned());
                Some(ours.unwrap_or_else(|| font.pick_standard_font().font_data()))
            }
        })
    }
}

/// Finds fonts and remembers them, as each page can have its own copy of the same one.
#[derive(Default)]
struct Finder {
    /// Only read when a font is missing, as that takes a moment.
    system: Option<Database>,
    /// The number in `given` of a font.
    given: HashMap<ID, usize>,
    /// Fonts that are in the file now.
    embedded: HashMap<ID, ObjectHandle>,
    /// What was done with an object.
    known: HashMap<ObjectRef, Option<ReplacedFont>>,
}

impl PdfFile {
    /// Gets the fonts that are missing from the system, if it has them. Takes the numbers of those
    /// that each page uses, or None for a page that has one without a number.
    pub(super) fn find_fonts(
        &mut self,
        used: Vec<Option<Vec<ObjectRef>>>,
    ) -> Result<Fonts, PdfError> {
        let mut finder = Finder::default();
        let mut fonts = Fonts::default();
        for (page, used) in (1..).zip(used) {
            let used: Vec<ObjectHandle> = match used {
                Some(ids) => {
                    let ids = ids.into_iter();
                    ids.map(|id| self.pdf.get_object_handle(id)).collect()
                }
                None => {
                    let fonts = self.content(page)?.fonts.into_iter();
                    fonts.map(|font| font.object).collect()
                }
            };
            let mut replaced = Vec::new();
            for object in used {
                let id = object.object_ref();
                let found = match id.and_then(|id| finder.known.get(&id)) {
                    Some(known) => known.clone(),
                    None => {
                        let found = self.find_font(&object, &mut finder, &mut fonts);
                        let found = found.map_err(PdfError::Read)?;
                        if let Some(id) = id {
                            finder.known.insert(id, found.clone());
                        }
                        found
                    }
                };
                replaced.extend(found);
            }
            replaced.sort();
            replaced.dedup();
            fonts.replaced.push(replaced);
        }
        Ok(fonts)
    }

    fn find_font(
        &mut self,
        font: &ObjectHandle,
        finder: &mut Finder,
        fonts: &mut Fonts,
    ) -> flpdf::Result<Option<ReplacedFont>> {
        let kind = font.try_get_key(b"/Subtype")?.as_name();
        let is_composite = kind.as_deref() == Some(b"Type0");
        // The glyphs of Type 3 are drawn by the file itself.
        if !is_composite && !matches!(kind.as_deref(), Some(b"Type1" | b"TrueType" | b"MMType1")) {
            return Ok(None);
        }
        let inner = match is_composite {
            true => font.try_get_key(b"/DescendantFonts")?.as_array(),
            false => Some(vec![font.clone()]),
        };
        let Some(inner) = inner.and_then(|fonts| fonts.into_iter().next()) else {
            return Ok(None);
        };
        let about = inner.try_get_key(b"/FontDescriptor")?;
        let about = about.as_dictionary().unwrap_or_default();
        let is_embedded = ["/FontFile", "/FontFile2", "/FontFile3"].iter().any(|key| {
            let file = about.get(key.as_bytes());
            file.is_some_and(|file| !file.is_null())
        });
        let Some(name) = inner.try_get_key(b"/BaseFont")?.as_name() else {
            return Ok(None);
        };
        let name = without_tag(&readable(&name)).to_owned();
        if is_embedded || STANDARD.contains(&name.as_str()) {
            return Ok(None);
        }

        let families = match is_composite {
            true => {
                let system = inner.try_get_key(b"/CIDSystemInfo")?;
                let order = match system.try_is_dictionary()? {
                    true => system.try_get_key(b"/Ordering")?.as_string(),
                    false => None,
                };
                match order.as_deref() {
                    Some(b"Japan1") => Some(JAPANESE),
                    Some(b"GB1") => Some(SIMPLIFIED),
                    Some(b"CNS1") => Some(TRADITIONAL),
                    Some(b"Korea1" | b"KR") => Some(KOREAN),
                    _ => None,
                }
            }
            false => None,
        };
        let flags = about.get(&b"/Flags"[..]).and_then(number).unwrap_or(0.0) as i64;
        let weight = about.get(&b"/FontWeight"[..]).and_then(number);
        let look = Look::new(&name, flags, weight);

        let system = finder.system.get_or_insert_with(|| {
            let mut system = Database::new();
            system.load_system_fonts();
            system
        });
        let same = by_name(system, &name, &look);
        let other = || by_language(system, families?, &look);
        let replaced = |by| {
            Some(ReplacedFont {
                name: name.clone(),
                by,
            })
        };
        let Some(face) = same.or_else(other) else {
            return Ok(replaced(match families {
                Some(_) => Replacement::Nothing,
                None => Replacement::BuiltIn,
            }));
        };
        let family = face.families.first().map(|(family, _)| family.clone());
        let by = Replacement::Installed(family.unwrap_or_default());
        let note = if same.is_some() { None } else { replaced(by) };

        let (id, index) = (face.id, face.index);
        let read = || match &face.source {
            Source::File(path) => fs::read(path).ok(),
            Source::Binary(data) | Source::SharedFile(_, data) => Some((**data).as_ref().to_vec()),
        };
        // It can be gone or not readable, although it is in the list.
        let nothing = || replaced(Replacement::BuiltIn);
        if is_composite {
            let at = match finder.given.get(&id) {
                Some(&at) => at,
                None => {
                    let Some(data) = read() else {
                        return Ok(nothing());
                    };
                    fonts.given.push((Arc::new(data), index));
                    finder.given.insert(id, fonts.given.len() - 1);
                    fonts.given.len() - 1
                }
            };
            // The name is all that the renderer passes on.
            let name = || ObjectHandle::name(format!("{OURS}{at}").into_bytes());
            font.replace_key(b"/BaseFont", name())?;
            inner.replace_key(b"/BaseFont", name())?;
        } else {
            let file = match finder.embedded.get(&id) {
                Some(file) => file.clone(),
                None => {
                    let Some(data) = read().and_then(|data| single(data, index)) else {
                        return Ok(nothing());
                    };
                    let file = self.pdf.new_stream_with_data(Rc::new(data))?;
                    finder.embedded.insert(id, file.clone());
                    file
                }
            };
            // Without a list of letters, a Type 1 font has those that are in the font itself. The
            // new one does not know them, so they are found by their names.
            let mut about = about;
            if kind.as_deref() != Some(b"TrueType") || flags == 0 {
                about.insert(b"/Flags".to_vec(), ObjectHandle::integer((flags & !4) | 32));
            }
            about.insert(b"/FontFile2".to_vec(), file);
            // Another font can share the old one.
            let about = ObjectHandle::dictionary(about.into_iter().collect());
            font.replace_key(b"/FontDescriptor", about)?;
            font.replace_key(b"/Subtype", ObjectHandle::name(b"TrueType".to_vec()))?;
        }
        self.changed = true;
        Ok(note)
    }
}

/// What a font looks like, from its name and what the PDF says about it.
#[derive(Debug, PartialEq)]
struct Look {
    weight: Weight,
    style: Style,
    is_serif: bool,
}

impl Look {
    fn new(name: &str, flags: i64, weight: Option<f64>) -> Self {
        let name = name.to_lowercase();
        let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
        // Such as `HiraMinProN-W6`.
        let number = name.rsplit_once("-w").and_then(|(_, number)| {
            let number: u16 = number.parse().ok()?;
            (1..=9).contains(&number).then_some(number * 100)
        });
        let named = match () {
            _ if has(&["semibold", "demi"]) => Some(600),
            _ if has(&["heavy", "black", "ultra"]) => Some(900),
            _ if has(&["bold", "futo", "midashi"]) => Some(700),
            _ if has(&["medium"]) => Some(500),
            _ if has(&["light"]) => Some(300),
            _ => None,
        };
        let given = weight.filter(|weight| (100.0..=900.0).contains(weight));
        let weight = number.or(named).or(given.map(|weight| weight as u16));
        let is_serif = if has(&["gothic", "goth", "sans", "kaku", "maru", "hei"]) {
            false
        } else {
            flags & 2 != 0
                || has(&[
                    "mincho", "ryumin", "kozmin", "hiramin", "明朝", "song", "ming", "myungjo",
                    "myeongjo", "batang", "serif",
                ])
        };
        Self {
            weight: Weight(weight.unwrap_or(400)),
            style: match flags & 64 != 0 || has(&["italic", "oblique"]) {
                true => Style::Italic,
                false => Style::Normal,
            },
            is_serif,
        }
    }

    /// The one that looks like this the most. Fonts often share a name, even across files.
    fn best<'a>(&self, faces: impl Iterator<Item = &'a FaceInfo>) -> Option<&'a FaceInfo> {
        faces.min_by_key(|face| {
            let is_upright = |style| style == Style::Normal;
            (
                is_upright(face.style) != is_upright(self.style),
                face.stretch != Stretch::Normal,
                face.weight.0.abs_diff(self.weight.0),
            )
        })
    }
}

/// The installed font with this name, or the one of its family that looks like it.
fn by_name<'a>(system: &'a Database, name: &str, look: &Look) -> Option<&'a FaceInfo> {
    let whole = simple(name);
    // Such as `Arial,Bold` or `Arial-BoldItalic`.
    let family = simple(name.split([',', '-']).next()?);
    if whole.is_empty() {
        return None;
    }
    let named = system.faces();
    let named = named.filter(|face| simple(&face.post_script_name) == whole);
    look.best(named).or_else(|| {
        let is_same = |(name, _): &(String, _)| {
            let name = simple(name);
            name == whole || (!family.is_empty() && name == family)
        };
        look.best(
            system
                .faces()
                .filter(|face| face.families.iter().any(is_same)),
        )
    })
}

/// An installed font that has the letters of a language.
fn by_language<'a>(system: &'a Database, families: Families, look: &Look) -> Option<&'a FaceInfo> {
    let [serif, sans] = families;
    let order = match look.is_serif {
        true => [serif, sans],
        false => [sans, serif],
    };
    let mut names = order.into_iter().flatten();
    names.find_map(|wanted| {
        let is_same = |(name, _): &(String, _)| name == wanted;
        look.best(
            system
                .faces()
                .filter(|face| face.families.iter().any(is_same)),
        )
    })
}

/// Only the letters and digits of a name, as the rest is written in many ways.
fn simple(name: &str) -> String {
    let narrow = name.chars().map(|letter| match letter {
        // The wide letters in `ＭＳ ゴシック`.
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(letter) - 0xFEE0).unwrap_or(letter),
        letter => letter,
    });
    let letters = narrow.filter(|letter| letter.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

/// A name, which old Japanese programs did not write as UTF-8.
fn readable(name: &[u8]) -> String {
    match std::str::from_utf8(name) {
        Ok(name) => name.to_owned(),
        Err(_) => encoding_rs::SHIFT_JIS.decode(name).0.into_owned(),
    }
}

/// Takes away the `ABCDEF+` of a font with only some of its letters.
fn without_tag(name: &str) -> &str {
    match name.split_once('+') {
        Some((tag, rest)) if tag.len() == 6 => rest,
        _ => name,
    }
}

/// The font file of one font, as a PDF cannot have a collection of them. None if it is damaged.
fn single(data: Vec<u8>, index: u32) -> Option<Vec<u8>> {
    if !data.starts_with(b"ttcf") {
        return Some(data);
    }
    let number = |at: usize| {
        let bytes = data.get(at..at.checked_add(4)?)?;
        Some(u32::from_be_bytes(bytes.try_into().ok()?) as usize)
    };
    let start = number(12 + index as usize * 4)?;
    let count = number(start.checked_add(4)?)? >> 16;
    // The start and the list of tables are the same, but the tables are in other places.
    let list = 12 + count * 16;
    let mut font = data.get(start..start.checked_add(list)?)?.to_vec();
    for table in (12..list).step_by(16) {
        let [from, length] = [number(start + table + 8)?, number(start + table + 12)?];
        let to = u32::try_from(font.len()).ok()?;
        font[table + 8..table + 12].copy_from_slice(&to.to_be_bytes());
        font.extend(data.get(from..from.checked_add(length)?)?);
        font.resize(font.len().next_multiple_of(4), 0);
    }
    Some(font)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_say_what_a_font_looks_like() {
        let look = |name| {
            let Look {
                weight,
                style,
                is_serif,
            } = Look::new(name, 0, None);
            (weight.0, style, is_serif)
        };
        assert_eq!(look("Ryumin-Light"), (300, Style::Normal, true));
        assert_eq!(look("HiraKakuProN-W6"), (600, Style::Normal, false));
        assert_eq!(look("FutoGoB101-Bold"), (700, Style::Normal, false));
        assert_eq!(look("Arial,BoldItalic"), (700, Style::Italic, false));
        assert_eq!(Look::new("Any", 2 | 64, Some(500.0)), {
            Look {
                weight: Weight(500),
                style: Style::Italic,
                is_serif: true,
            }
        });
    }

    #[test]
    fn names_are_compared_without_their_spelling() {
        assert_eq!(simple("ＭＳ ゴシック"), simple("MSゴシック"));
        assert_eq!(simple("CC Wild-Words"), "ccwildwords");
        assert_eq!(readable(b"\x82\x6C\x82\x72 \x96\xBE\x92\xA9"), "ＭＳ 明朝");
        assert_eq!(without_tag("ABCDEF+Some+Font"), "Some+Font");
        assert_eq!(without_tag("Some+Font"), "Some+Font");
    }

    #[test]
    fn a_font_comes_out_of_its_collection() {
        let be = |numbers: &[u32]| {
            numbers
                .iter()
                .flat_map(|n| n.to_be_bytes())
                .collect::<Vec<_>>()
        };
        // Two fonts with one table each, which is at the end.
        let mut data = b"ttcf".to_vec();
        data.extend(be(&[0x10000, 2, 20, 48]));
        for (at, length) in [(76, 4), (80, 3)] {
            data.extend(be(&[0x10000, 1 << 16, 0]));
            data.extend(b"name");
            data.extend(be(&[7, at, length]));
        }
        data.extend(b"onetwo.");
        let mut font = be(&[0x10000, 1 << 16, 0]);
        font.extend(b"name");
        font.extend(be(&[7, 28, 3]));
        font.extend(b"wo.\0");
        assert_eq!(single(data.clone(), 1), Some(font));
        assert_eq!(single(data.clone(), 9), None);
        data.truncate(60);
        assert_eq!(single(data, 1), None);
        assert_eq!(single(b"alone".to_vec(), 0), Some(b"alone".to_vec()));
    }

    #[test]
    fn the_font_that_looks_right_is_picked() {
        let mut system = Database::new();
        for (name, family, weight, style) in [
            ("Lettering", "Lettering", 700, Style::Italic),
            ("Lettering", "Lettering", 400, Style::Normal),
            ("Wild-Roman", "CC Wild", 400, Style::Normal),
            ("Wild-Bold", "CCWild", 700, Style::Normal),
            ("HiraginoSans-W3", "Hiragino Sans", 300, Style::Normal),
            ("MSMincho", "MS Mincho", 400, Style::Normal),
        ] {
            system.push_face_info(FaceInfo {
                id: ID::dummy(),
                source: Source::Binary(Arc::new(Vec::new())),
                index: 0,
                families: vec![(family.to_owned(), fontdb::Language::English_UnitedStates)],
                post_script_name: name.to_owned(),
                style,
                weight: Weight(weight),
                stretch: Stretch::Normal,
                monospaced: false,
            });
        }
        let named = |name| {
            let face = by_name(&system, name, &Look::new(name, 0, None))?;
            Some((face.post_script_name.as_str(), face.weight.0))
        };
        assert_eq!(named("Lettering"), Some(("Lettering", 400)));
        assert_eq!(named("Lettering,BoldItalic"), Some(("Lettering", 700)));
        assert_eq!(named("CCWild"), Some(("Wild-Roman", 400)));
        assert_eq!(named("CCWild-Bold"), Some(("Wild-Bold", 700)));
        assert_eq!(named("Ryumin-Light"), None);
        let japanese = |name| {
            let face = by_language(&system, JAPANESE, &Look::new(name, 0, None));
            face.unwrap().post_script_name.as_str()
        };
        assert_eq!(japanese("Ryumin-Light"), "MSMincho");
        assert_eq!(japanese("GothicBBB-Medium"), "HiraginoSans-W3");
        assert!(by_language(&system, KOREAN, &Look::new("Batang", 0, None)).is_none());
    }

    /// Skipped on a system without fonts.
    #[test]
    fn installed_fonts_are_found_by_name() {
        let mut system = Database::new();
        system.load_system_fonts();
        let Some(face) = system
            .faces()
            .find(|face| !face.post_script_name.is_empty())
        else {
            return;
        };
        let name = &face.post_script_name;
        let found = by_name(&system, name, &Look::new(name, 0, None)).unwrap();
        assert_eq!(simple(&found.post_script_name), simple(name));
        let nobody = "NoFontHasThisName";
        assert!(by_name(&system, nobody, &Look::new(nobody, 0, None)).is_none());
    }
}

//! Spot inks that are printed on top of what is below them.
//!
//! A printer has an own plate for a spot ink, such as a Pantone red. A page can say that painting
//! with one leaves the other plates alone. So a red tone over black lines shows both. The renderer
//! does not know plates, and the red would hide the lines.
//!
//! Multiplying the colors looks almost like that. It is only wrong where the same ink is below too,
//! which a printer would replace.
//!
//! CMYK colors can leave the plates alone that they have nothing for. They still hide what is below
//! here, as multiplying would also change a gray on top of black.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use flpdf::pipeline::PipelineError;
use flpdf::pipeline::buffer::Buffer;
use flpdf::{
    ContentToken, ContentTokenType, ObjectHandle, ObjectRef, PipelineResult, TokenFilter,
    TokenFilterOutput,
};

use super::fonts::UsedFont;
use super::{PdfError, PdfFile};

/// Names for the resources of a page. Nothing else would use them.
const MULTIPLY: &str = "NmangaMultiply";
const NORMAL: &str = "NmangaNormal";

/// What decides how a spot ink is painted, each for fills and for lines.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Painting {
    /// The spot inks of the color.
    inks: [Vec<String>; 2],
    /// Whether the other plates are left alone.
    is_over: [bool; 2],
    /// Whether it is mixed with what is below in a way that the page asks for.
    is_blended: bool,
}

impl Painting {
    /// Follows an operator, with the name before it if there is one. Returns the spot inks that it
    /// paints with, and whether they are on top of the others.
    pub(super) fn follow(
        &mut self,
        operator: &[u8],
        name: Option<&[u8]>,
        resources: &ObjectHandle,
    ) -> flpdf::Result<Option<(Vec<String>, bool)>> {
        let find = |kind: &str| match name {
            Some(name) => resource(resources, kind, name),
            None => Ok(None),
        };
        let sides: &[usize] = match operator {
            b"gs" => {
                if let Some(settings) = find("/ExtGState")? {
                    self.set(&settings)?;
                }
                return Ok(None);
            }
            b"cs" | b"CS" => {
                let space = find("/ColorSpace")?;
                self.inks[usize::from(operator == b"CS")] =
                    space.map_or(Ok(Vec::new()), |space| spot_inks(&space, 0))?;
                return Ok(None);
            }
            b"g" | b"rg" | b"k" => {
                self.inks[0].clear();
                return Ok(None);
            }
            b"G" | b"RG" | b"K" => {
                self.inks[1].clear();
                return Ok(None);
            }
            b"f" | b"F" | b"f*" | b"Tj" | b"TJ" | b"'" | b"\"" => &[0],
            b"S" | b"s" => &[1],
            b"B" | b"B*" | b"b" | b"b*" => &[0, 1],
            b"Do" | b"sh" => {
                let kind = if operator == b"sh" {
                    "/Shading"
                } else {
                    "/XObject"
                };
                let Some(object) = find(kind)? else {
                    return Ok(None);
                };
                let about = if object.try_is_stream()? {
                    object.try_get_stream_dict()?
                } else {
                    object
                };
                if about.try_get_key(b"/ImageMask")?.as_boolean() == Some(true) {
                    &[0]
                } else {
                    // Forms have none, as what is in them is followed by itself.
                    let inks = spot_inks(&about.try_get_key(b"/ColorSpace")?, 0)?;
                    let is_over = self.is_over[0] && !self.is_blended;
                    return Ok((!inks.is_empty()).then_some((inks, is_over)));
                }
            }
            _ => return Ok(None),
        };
        let with_ink = sides.iter().filter(|&&side| !self.inks[side].is_empty());
        let is_over = !self.is_blended && with_ink.clone().any(|&side| self.is_over[side]);
        let inks: Vec<String> = with_ink.flat_map(|&side| self.inks[side].clone()).collect();
        Ok((!inks.is_empty()).then_some((inks, is_over)))
    }

    fn set(&mut self, settings: &ObjectHandle) -> flpdf::Result<()> {
        let lines = settings.try_get_key(b"/OP")?.as_boolean();
        // Older files only have the one for lines, which is for both then.
        let fills = settings.try_get_key(b"/op")?.as_boolean().or(lines);
        for (side, is_over) in [fills, lines].into_iter().enumerate() {
            self.is_over[side] = is_over.unwrap_or(self.is_over[side]);
        }
        let mode = settings.try_get_key(b"/BM")?;
        // The first one that the reader knows, and all of them know these two.
        let first = mode.as_array().and_then(|modes| modes.first().cloned());
        if let Some(mode) = first.unwrap_or(mode).as_name() {
            self.is_blended = !matches!(mode.as_slice(), b"Normal" | b"Compatible");
        }
        Ok(())
    }
}

/// The inks of a color space that are not one of the four that every printer has.
fn spot_inks(space: &ObjectHandle, depth: usize) -> flpdf::Result<Vec<String>> {
    let parts = space.as_array().unwrap_or_default();
    let [kind, inks, ..] = parts.as_slice() else {
        return Ok(Vec::new());
    };
    let names = match kind.as_name().as_deref() {
        Some(b"Separation") => vec![inks.as_name()],
        Some(b"DeviceN") => {
            let inks = inks.as_array().unwrap_or_default();
            inks.iter().map(ObjectHandle::as_name).collect()
        }
        // The colors of a palette. More than one level is not allowed.
        Some(b"Indexed" | b"I") if depth == 0 => return spot_inks(inks, 1),
        _ => Vec::new(),
    };
    let is_spot = |name: &Vec<u8>| {
        !matches!(
            name.as_slice(),
            b"Cyan" | b"Magenta" | b"Yellow" | b"Black" | b"All" | b"None"
        )
    };
    let names = names.into_iter().flatten().filter(is_spot);
    Ok(names
        .map(|name| String::from_utf8_lossy(&name).into_owned())
        .collect())
}

pub(super) fn resource(
    resources: &ObjectHandle,
    kind: &str,
    name: &[u8],
) -> flpdf::Result<Option<ObjectHandle>> {
    let mut found = resources.clone();
    for key in [kind.as_bytes(), &[b"/", name].concat()] {
        if !found.try_is_dictionary()? {
            return Ok(None);
        }
        found = found.try_get_key(key)?;
    }
    Ok((!found.try_is_null()?).then_some(found))
}

impl PdfFile {
    /// Mixes spot inks with what is below them, on pages that ask for it. Gives the [fonts of each
    /// page](Self::used_fonts), as it reads all of them.
    ///
    /// shortcut: a form that is drawn in two ways gets the first one for both, make a copy of it if
    /// a book needs that. Patterns are left as they are.
    pub(super) fn mix_overprint(&mut self) -> Result<Vec<Vec<UsedFont>>, PdfError> {
        let mut fonts = Vec::new();
        let mut forms: HashMap<ObjectRef, (ObjectHandle, ObjectHandle, Painting)> = HashMap::new();
        for number in 1..=self.page_count() {
            // A damaged page is told of when it is drawn.
            let Ok(content) = self.content(number) else {
                fonts.push(Vec::new());
                continue;
            };
            fonts.push(content.fonts);
            if !content.inks.values().any(|&is_over| is_over) {
                continue;
            }
            for (id, form) in content.painted_forms {
                forms.entry(id).or_insert(form);
            }
            let page = self.pages[number as usize - 1].clone();
            let Some(resources) = self.attribute(&page, "/Resources")? else {
                continue;
            };
            let mut mix = Mix::new(resources, Painting::default());
            let mut buffer = Buffer::new("page", None);
            page.filter_page_contents_with_pipeline(&mut mix, Some(&mut buffer))
                .and_then(|()| {
                    if mix.changed {
                        let new = Rc::new(buffer.get_buffer()?);
                        page.replace_key(b"/Contents", self.pdf.new_stream_with_data(new)?)?;
                        self.changed = true;
                    }
                    Ok(())
                })
                .map_err(|error| PdfError::Content(number, error))?;
        }
        for (form, resources, painting) in forms.into_values() {
            let mut mix = Mix::new(resources, painting);
            let mut buffer = Buffer::new("form", None);
            form.filter_as_contents_with_pipeline(&mut mix, Some(&mut buffer))
                .and_then(|()| {
                    if mix.changed {
                        let none = || Some(ObjectHandle::null());
                        form.replace_stream_data(Rc::new(buffer.get_buffer()?), none(), none())?;
                        self.changed = true;
                    }
                    Ok(())
                })
                .map_err(PdfError::Read)?;
        }
        Ok(fonts)
    }

    /// The spot inks that a page paints with, and whether they are on top of others.
    pub fn spot_inks(&mut self, page: u32) -> Result<BTreeMap<String, bool>, PdfError> {
        Ok(self.content(page)?.inks)
    }
}

/// Goes through content and puts `gs` around everything that a spot ink paints on top.
struct Mix {
    resources: ObjectHandle,
    painting: Painting,
    saved: Vec<Painting>,
    /// What came since the last operator, with the spaces between.
    waiting: Vec<ContentToken>,
    changed: bool,
}

impl Mix {
    fn new(resources: ObjectHandle, painting: Painting) -> Self {
        Self {
            resources,
            painting,
            saved: Vec::new(),
            waiting: Vec::new(),
            changed: false,
        }
    }

    /// Makes sure that the resources have the two settings.
    fn add_settings(&mut self) -> flpdf::Result<()> {
        if self.changed {
            return Ok(());
        }
        let mut settings = self.resources.try_get_key(b"/ExtGState")?;
        if !settings.try_is_dictionary()? {
            // A form can take over what the page has set.
            self.resources
                .replace_key(b"/ExtGState", ObjectHandle::dictionary(Vec::new()))?;
            settings = self.resources.try_get_key(b"/ExtGState")?;
        }
        for (name, mode) in [(MULTIPLY, "Multiply"), (NORMAL, "Normal")] {
            let mode = ObjectHandle::name(mode.as_bytes().to_vec());
            let mode = ObjectHandle::dictionary(vec![(b"/BM".to_vec(), mode)]);
            settings.replace_key(format!("/{name}").as_bytes(), mode)?;
        }
        self.changed = true;
        Ok(())
    }
}

fn failed(error: flpdf::Error) -> PipelineError {
    PipelineError::runtime(error.to_string())
}

impl TokenFilter for Mix {
    fn handle_token(
        &mut self,
        token: &ContentToken,
        output: &mut TokenFilterOutput<'_>,
    ) -> PipelineResult<()> {
        if token.token_type != ContentTokenType::Word {
            self.waiting.push(token.clone());
            return Ok(());
        }
        match token.value.as_slice() {
            b"q" => self.saved.push(self.painting.clone()),
            b"Q" => {
                if let Some(painting) = self.saved.pop() {
                    self.painting = painting;
                }
            }
            _ => {}
        }
        let mut names = self.waiting.iter().rev();
        let name = names.find(|token| token.token_type == ContentTokenType::Name);
        let name = name.map(|name| {
            name.value
                .strip_prefix(b"/")
                .unwrap_or(&name.value)
                .to_vec()
        });
        let painted = self
            .painting
            .follow(&token.value, name.as_deref(), &self.resources)
            .map_err(failed)?;
        let is_over = painted.is_some_and(|(_, is_over)| is_over);
        if is_over {
            self.add_settings().map_err(failed)?;
            output.write(format!("\n/{MULTIPLY} gs\n").as_bytes())?;
        }
        for waiting in self.waiting.drain(..) {
            output.write_token(&waiting)?;
        }
        output.write_token(token)?;
        if is_over {
            output.write(format!("\n/{NORMAL} gs\n").as_bytes())?;
        }
        Ok(())
    }

    fn handle_eof(&mut self, output: &mut TokenFilterOutput<'_>) -> PipelineResult<()> {
        for waiting in self.waiting.drain(..) {
            output.write_token(&waiting)?;
        }
        Ok(())
    }
}

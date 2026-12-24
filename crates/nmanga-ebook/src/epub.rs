//! What is shared by the EPUB commands: paths, the container and the spine, and reading XML.
//!
//! [`resolve`], [`rootfile`] and [`read_package`] only work on text, so that they serve a zip and
//! an unpacked folder.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};

use nmanga_core::archive::decode_name;
use nmanga_image::levels::PeakOptions;
use quick_xml::escape;
use quick_xml::events::{BytesStart, Event};
use quick_xml::reader::Reader;
use zip::ZipArchive;

#[cfg(feature = "epub-render")]
mod chromium;
pub mod diff;
pub mod extract;
pub mod merge;
#[cfg(feature = "epub-render")]
pub mod render;

const CONTAINER: &str = "META-INF/container.xml";

/// How `render` draws, which only builds with a browser have. Others can still check it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderOptions {
    /// The width and height of a page that does not give them, and of a blank one.
    pub default_size: (u32, u32),
    /// How the black of the text is found, and what is added to it. `None` leaves it as it is.
    pub levels: Option<(PeakOptions, i64)>,
    /// Replace files that are there already.
    pub force: bool,
}

/// Why an EPUB could not be read or changed.
#[derive(Debug, thiserror::Error)]
pub enum EpubError {
    #[error("cannot open {}: {error}", path.display())]
    Open {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("cannot read {name} in {}: {error}", path.display())]
    Read {
        path: PathBuf,
        name: String,
        #[source]
        error: io::Error,
    },
    #[error("{} has no {name}", path.display())]
    NotThere { path: PathBuf, name: String },
    #[error("cannot understand {name} in {}: {reason}", path.display())]
    Document {
        path: PathBuf,
        name: String,
        reason: String,
    },
    #[error("cannot write {}: {error}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("cancelled")]
    Cancelled(#[from] nmanga_core::cancel::Cancelled),
    #[error(transparent)]
    Merge(#[from] merge::MergeError),
    #[cfg(feature = "epub-render")]
    #[error(
        "no Chromium browser was found. Install one, such as Chromium, Google Chrome, Microsoft \
         Edge, Vivaldi or Helium, or set the CHROME environment variable to its program"
    )]
    NoBrowser,
    #[cfg(feature = "epub-render")]
    #[error("cannot start the browser {}: {reason}", path.display())]
    Browser { path: PathBuf, reason: String },
}

/// Where `href`, as written in the document `base`, leads inside the EPUB. `base` and the result
/// are paths from the root of the EPUB with `/` between their parts.
///
/// Nothing is given for a link to somewhere else, or for a path that would leave the EPUB. An
/// empty path, such as `#top`, leads to `base`.
pub fn resolve(base: &str, href: &str, exists: impl Fn(&str) -> bool) -> Option<String> {
    let href = href.trim();
    let path = href.split(['#', '?']).next().unwrap_or_default();
    let scheme = path.split_once(':').is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    if scheme || path.starts_with("//") {
        return None;
    }
    let path = percent_decode(path).replace('\\', "/");
    if path.is_empty() {
        return Some(base.to_owned());
    }
    if let Some(from_root) = path.strip_prefix('/') {
        return normalize(from_root);
    }
    let folder = base.rsplit_once('/').map_or("", |(folder, _)| folder);
    let found = normalize(&format!("{folder}/{path}"))?;
    // Some books write `OEBPS/x` in `OEBPS/content.opf` and mean a path from the root.
    let top = base.split_once('/').map(|(top, _)| top);
    if top.is_some() && path.split_once('/').map(|(top, _)| top) == top && !exists(&found) {
        let from_root = normalize(&path)?;
        if exists(&from_root) {
            return Some(from_root);
        }
    }
    Some(found)
}

/// Removes `.` and `..`. Nothing is given if the path leaves the root, or has a part that is not
/// a plain file name, such as `C:x` on Windows.
fn normalize(path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ if part.contains('\0') || Path::new(part).file_name()? != part => return None,
            _ => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn percent_decode(text: &str) -> String {
    let digit = |byte: Option<&u8>| byte.and_then(|&byte| char::from(byte).to_digit(16));
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        match (byte, digit(bytes.get(at + 1)), digit(bytes.get(at + 2))) {
            (b'%', Some(high), Some(low)) => {
                out.push((high * 16 + low) as u8);
                at += 3;
            }
            _ => {
                out.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, Copy)]
enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
}

/// A text file, and what it takes to write it back.
pub(crate) struct Text {
    /// Without the byte order mark.
    pub text: String,
    encoding: Encoding,
    mark: bool,
}

/// UTF-8 or UTF-16, which are what EPUB allows.
pub(crate) fn decode(data: &[u8]) -> Option<Text> {
    let (encoding, mark, rest) = match data {
        [0xef, 0xbb, 0xbf, rest @ ..] => (Encoding::Utf8, true, rest),
        [0xff, 0xfe, rest @ ..] => (Encoding::Utf16Le, true, rest),
        [0xfe, 0xff, rest @ ..] => (Encoding::Utf16Be, true, rest),
        [b'<', 0, ..] => (Encoding::Utf16Le, false, data),
        [0, b'<', ..] => (Encoding::Utf16Be, false, data),
        _ => (Encoding::Utf8, false, data),
    };
    let text = match encoding {
        Encoding::Utf8 => String::from_utf8(rest.to_vec()).ok()?,
        Encoding::Utf16Le | Encoding::Utf16Be => {
            let (pairs, odd) = rest.as_chunks::<2>();
            let units = pairs.iter().map(|&pair| match encoding {
                Encoding::Utf16Be => u16::from_be_bytes(pair),
                _ => u16::from_le_bytes(pair),
            });
            char::decode_utf16(units)
                .collect::<Result<String, _>>()
                .ok()
                .filter(|_| odd.is_empty())?
        }
    };
    Some(Text {
        text,
        encoding,
        mark,
    })
}

impl Text {
    /// `text` as bytes of the same kind as the file was.
    pub(crate) fn encode(&self, text: &str) -> Vec<u8> {
        let text = match self.mark {
            true => format!("\u{feff}{text}"),
            false => text.to_owned(),
        };
        match self.encoding {
            Encoding::Utf8 => text.into_bytes(),
            Encoding::Utf16Le => text.encode_utf16().flat_map(u16::to_le_bytes).collect(),
            Encoding::Utf16Be => text.encode_utf16().flat_map(u16::to_be_bytes).collect(),
        }
    }
}

pub(crate) struct Attribute<'a> {
    /// With its prefix, such as `xlink:href`.
    pub name: &'a str,
    /// As it is written, with its entities.
    pub raw: &'a str,
    /// Where `raw` starts.
    pub at: usize,
}

impl Attribute<'_> {
    pub(crate) fn value(&self) -> String {
        unescape(self.raw)
    }
}

/// With the entities of XML and of HTML, such as `&nbsp;`. An unknown one keeps the text as it is.
pub(crate) fn unescape(raw: &str) -> String {
    escape::unescape_with(raw, escape::resolve_html5_entity)
        .map_or_else(|_| raw.to_owned(), |text| text.into_owned())
}

/// A piece of a document. Comments and the like are not among them.
pub(crate) enum Node<'a, 'b> {
    /// A start tag, or an empty one.
    Element {
        name: &'a str,
        attributes: &'b [Attribute<'a>],
        tag: Range<usize>,
        empty: bool,
    },
    /// An end tag.
    End {
        name: &'a str,
        tag: Range<usize>,
    },
    Text(&'a str),
    /// An entity, without `&` and `;`.
    Reference(&'a str),
}

/// Walks through XML or XHTML. `visit` also gets the elements around each node, without prefixes,
/// the outermost first.
///
/// It takes what a browser would let pass, such as tags that are not closed. Entities are never
/// expanded, and nothing outside the document is read.
pub(crate) fn scan<'a>(
    text: &'a str,
    mut visit: impl FnMut(&[&'a str], Node<'a, '_>),
) -> Result<(), String> {
    let mut reader = Reader::from_str(text);
    let config = reader.config_mut();
    config.allow_dangling_amp = true;
    config.allow_unmatched_ends = true;
    config.check_end_names = false;
    let mut around: Vec<&'a str> = Vec::new();
    // Everything the reader gives is a part of `text`.
    let part = |part: &str| {
        let at = part.as_ptr() as usize - text.as_ptr() as usize;
        &text[at..at + part.len()]
    };
    let local = |name: &'a str| name.rsplit(':').next().unwrap_or(name);
    loop {
        let start = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|error| error.to_string())?;
        let tag = start..reader.buffer_position() as usize;
        let empty = matches!(event, Event::Empty(_));
        match &event {
            Event::Start(element) | Event::Empty(element) => {
                let name = local(part(element.name().as_ref()));
                let attributes = attributes(element, text)?;
                let attributes = &attributes;
                let node = Node::Element {
                    name,
                    attributes,
                    tag,
                    empty,
                };
                visit(&around, node);
                if !empty {
                    around.push(name);
                }
            }
            Event::End(element) => {
                let name = local(part(element.name().as_ref()));
                if let Some(at) = around.iter().rposition(|&open| open == name) {
                    around.truncate(at);
                    visit(&around, Node::End { name, tag });
                }
            }
            Event::Text(found) => visit(&around, Node::Text(part(found))),
            Event::CData(found) => visit(&around, Node::Text(part(found))),
            Event::GeneralRef(found) => visit(&around, Node::Reference(part(found))),
            Event::Eof => return Ok(()),
            _ => {}
        }
    }
}

fn attributes<'a>(element: &BytesStart, text: &'a str) -> Result<Vec<Attribute<'a>>, String> {
    let span = |part: &str| {
        let at = part.as_ptr() as usize - text.as_ptr() as usize;
        (&text[at..at + part.len()], at)
    };
    element
        .html_attributes()
        .with_checks(false)
        .map(|attribute| {
            let attribute = attribute.map_err(|error| error.to_string())?;
            let (name, _) = span(attribute.key.as_ref());
            // One without a value is given an empty one that is not part of the text.
            let (raw, at) = match attribute.value.is_empty() {
                true => ("", 0),
                false => span(&attribute.value),
            };
            Ok(Attribute { name, raw, at })
        })
        .collect()
}

/// The value of an attribute, by its name with the prefix.
pub(crate) fn get(attributes: &[Attribute], name: &str) -> Option<String> {
    attributes
        .iter()
        .find(|attribute| attribute.name == name)
        .map(Attribute::value)
}

/// The package document that `container.xml` names.
pub fn rootfile(container: &str) -> Result<String, String> {
    let mut found: Option<(bool, String)> = None;
    scan(container, |_, node| {
        if let Node::Element {
            name: "rootfile",
            attributes,
            ..
        } = node
            && let Some(path) = get(attributes, "full-path")
        {
            let package = get(attributes, "media-type")
                .is_some_and(|kind| kind == "application/oebps-package+xml");
            if found.as_ref().is_none_or(|(before, _)| package && !before) {
                found = Some((package, path));
            }
        }
    })?;
    let (_, path) = found.ok_or("it names no package document")?;
    resolve("", &path, |_| true).ok_or_else(|| format!("`{path}` is not inside of the EPUB"))
}

/// An item of the manifest.
pub struct Item {
    /// From the root of the EPUB.
    pub path: String,
    pub media_type: String,
}

pub struct Package {
    /// The pages in reading order. An `Err` is one the manifest does not have, or that is not
    /// inside of the EPUB, by the name it was given.
    pub spine: Vec<Result<String, String>>,
    pub manifest: Vec<Item>,
}

/// Reads the package document, which is at `path` in the EPUB.
pub fn read_package(
    text: &str,
    path: &str,
    exists: impl Fn(&str) -> bool,
) -> Result<Package, String> {
    let mut manifest = Vec::new();
    let mut ids = HashMap::new();
    let mut order = Vec::new();
    scan(text, |around, node| {
        let Node::Element {
            name, attributes, ..
        } = node
        else {
            return;
        };
        match (around.last(), name) {
            (Some(&"manifest"), "item") => {
                let Some(href) = get(attributes, "href") else {
                    return;
                };
                let found = resolve(path, &href, &exists);
                if let Some(found) = &found {
                    manifest.push(Item {
                        path: found.clone(),
                        media_type: get(attributes, "media-type").unwrap_or_default(),
                    });
                }
                if let Some(id) = get(attributes, "id") {
                    ids.insert(id, found.ok_or(href));
                }
            }
            (Some(&"spine"), "itemref") => order.extend(get(attributes, "idref")),
            _ => {}
        }
    })?;
    let spine = order
        .into_iter()
        .map(|id| ids.get(&id).cloned().unwrap_or(Err(id)))
        .collect();
    Ok(Package { spine, manifest })
}

/// An EPUB that is still zipped. Its files are read one at a time.
pub(crate) struct Book {
    path: PathBuf,
    zip: ZipArchive<BufReader<File>>,
    files: HashMap<String, usize>,
    pub package_path: String,
    pub package: Package,
}

impl Book {
    pub(crate) fn open(path: &Path) -> Result<Self, EpubError> {
        let failed = |error| EpubError::Open {
            path: path.to_path_buf(),
            error,
        };
        let file = File::open(path).map_err(failed)?;
        let mut zip = ZipArchive::new(BufReader::new(file))
            .map_err(|error| failed(io::Error::other(error)))?;
        let mut files = HashMap::new();
        for index in 0..zip.len() {
            let entry = zip
                .by_index_raw(index)
                .map_err(|error| failed(io::Error::other(error)))?;
            if entry.is_file() {
                files.insert(decode_name(entry.name_raw()), index);
            }
        }
        let mut book = Self {
            path: path.to_path_buf(),
            zip,
            files,
            package_path: String::new(),
            package: Package {
                spine: Vec::new(),
                manifest: Vec::new(),
            },
        };
        let container = book.text(CONTAINER)?;
        book.package_path =
            rootfile(&container).map_err(|reason| book.broken(CONTAINER, reason))?;
        let text = book.text(&book.package_path.clone())?;
        let package = read_package(&text, &book.package_path, |name| book.has(name))
            .map_err(|reason| book.broken(&book.package_path, reason))?;
        book.package = package;
        Ok(book)
    }

    pub(crate) fn has(&self, name: &str) -> bool {
        self.files.contains_key(name)
    }

    /// The names of all files.
    pub(crate) fn names(&self) -> HashSet<String> {
        self.files.keys().cloned().collect()
    }

    /// The size and checksum of a file, which the zip knows without unpacking it.
    pub(crate) fn stamp(&mut self, name: &str) -> Option<(u64, u32)> {
        let entry = self.zip.by_index_raw(*self.files.get(name)?).ok()?;
        Some((entry.size(), entry.crc32()))
    }

    /// A file of the EPUB, or `None` if it has none of that name.
    pub(crate) fn read(&mut self, name: &str) -> Result<Option<Vec<u8>>, EpubError> {
        let Some(&index) = self.files.get(name) else {
            return Ok(None);
        };
        let mut data = Vec::new();
        self.zip
            .by_index(index)
            .map_err(io::Error::other)
            .and_then(|mut entry| entry.read_to_end(&mut data))
            .map_err(|error| EpubError::Read {
                path: self.path.clone(),
                name: name.to_owned(),
                error,
            })?;
        Ok(Some(data))
    }

    /// A file that has to be there and be text.
    fn text(&mut self, name: &str) -> Result<String, EpubError> {
        let Some(data) = self.read(name)? else {
            return Err(EpubError::NotThere {
                path: self.path.clone(),
                name: name.to_owned(),
            });
        };
        match decode(&data) {
            Some(text) => Ok(text.text),
            None => Err(self.broken(name, "it is not UTF-8 or UTF-16".into())),
        }
    }

    fn broken(&self, name: &str, reason: String) -> EpubError {
        EpubError::Document {
            path: self.path.clone(),
            name: name.to_owned(),
            reason,
        }
    }
}

/// What a page shows.
pub(crate) enum Shown {
    /// The `src` of an `img`, or the link of an `image` in an `svg`.
    Image(String),
    /// An `svg` that stands for an image that is not there.
    Placeholder,
}

#[derive(Default)]
pub(crate) struct Page {
    /// In the order they are on the page.
    pub shown: Vec<Shown>,
    /// Whether the page says anything outside of its `head`.
    pub text: bool,
}

pub(crate) fn read_page(data: &[u8]) -> Result<Page, String> {
    let text = decode(data).ok_or("it is not UTF-8 or UTF-16")?.text;
    let mut page = Page::default();
    // How deep the placeholder that is open is, whose images do not count.
    let mut placeholder = None;
    scan(&text, |around, node| {
        let hidden = around
            .iter()
            .any(|&name| matches!(name, "head" | "script" | "style"));
        match node {
            Node::Element {
                name,
                attributes,
                empty,
                ..
            } => {
                if placeholder.is_some_and(|depth| around.len() > depth) {
                    return;
                }
                placeholder = None;
                let link = match name {
                    "img" => get(attributes, "src"),
                    "image" if around.contains(&"svg") => {
                        get(attributes, "xlink:href").or_else(|| get(attributes, "href"))
                    }
                    "svg" if get(attributes, "data-placeholder-src").is_some() => {
                        page.shown.push(Shown::Placeholder);
                        placeholder = (!empty).then_some(around.len());
                        None
                    }
                    _ => None,
                };
                // Neither nothing nor `#part` is an image.
                let link =
                    link.filter(|link| !matches!(link.trim().chars().next(), None | Some('#')));
                page.shown.extend(link.map(Shown::Image));
            }
            Node::Text(found) => {
                page.text |= !hidden && !around.is_empty() && !found.trim().is_empty();
            }
            Node::Reference(entity) => {
                let found = unescape(&format!("&{entity};"));
                page.text |= !hidden && !found.trim().is_empty();
            }
            Node::End { .. } => {}
        }
    })?;
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_stay_inside() {
        let base = "OEBPS/Text/p.xhtml";
        let found = |href| resolve(base, href, |_| false);
        for (href, path) in [
            ("../Images/%E8%A1%A8%201.png?a#b", "OEBPS/Images/表 1.png"),
            ("./a%zz.png", "OEBPS/Text/a%zz.png"),
            ("/b.png", "b.png"),
            ("#top", base),
        ] {
            assert_eq!(found(href).as_deref(), Some(path), "{href}");
        }
        for href in [
            "../../../a.png",
            "%2e%2e/%2e%2e/..%2fa.png",
            "http://a/b.png",
            "data:image/png;base64,AA",
            "//server/a.png",
        ] {
            assert_eq!(found(href), None, "{href}");
        }
        // Only where the normal place is empty and the other one is not.
        let package = "OEBPS/content.opf";
        let from_root = |there: &str| resolve(package, "OEBPS/a.png", |path| path == there);
        assert_eq!(from_root("OEBPS/a.png").as_deref(), Some("OEBPS/a.png"));
        assert_eq!(
            from_root("OEBPS/OEBPS/a.png").as_deref(),
            Some("OEBPS/OEBPS/a.png")
        );
        assert_eq!(from_root("").as_deref(), Some("OEBPS/OEBPS/a.png"));
    }

    #[test]
    fn text_is_written_back_as_it_was() {
        let text = "\u{feff}<a>表</a>\r\n";
        let le: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
        let be: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for data in [text.as_bytes(), &le, &be, &le[2..], &be[2..], b"<a/>"] {
            let found = decode(data).unwrap();
            assert_eq!(found.encode(&found.text), data);
        }
        assert!(decode(b"\xff\xfe<").is_none());
        assert!(decode(b"<a>\x93</a>").is_none());
    }
}

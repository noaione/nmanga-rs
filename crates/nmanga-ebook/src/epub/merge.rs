//! Replacing the images of an unpacked EPUB, from `epub_merge.py`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::ops::Range;
use std::path::{Path, PathBuf};

use cetak_buku_epub::EpubError as BookError;
use cetak_buku_epub::package::{CONTAINER, Package, read_package, rootfile};
use cetak_buku_epub::path::resolve;
use cetak_buku_epub::text::{Text, decode};
use cetak_buku_epub::xml::{Attribute, Node, get, scan, unescape};
use nmanga_core::archive::{Image as ArchiveImage, Source, natural_cmp};
use nmanga_core::export::write_bytes;
use nmanga_core::rename::fold;

use super::EpubError;

/// The files that may hold a link to an image, besides the package document.
const DOCUMENTS: [&str; 10] = [
    "css", "htm", "html", "ncx", "opf", "pls", "smil", "svg", "xml", "xhtml",
];
/// What an image in the folder of replacements may be.
const IMAGES: [&str; 13] = [
    "avif", "bmp", "gif", "heic", "heif", "jfif", "jpeg", "jpg", "jxl", "png", "tif", "tiff",
    "webp",
];

#[derive(Debug, thiserror::Error)]
pub enum MergeError {
    #[error("the unpacked EPUB and the folder of new images cannot be the same folder")]
    SameFolder,
    #[error("no image in {} has the name of an image of the EPUB", .0.display())]
    NothingMatched(PathBuf),
    #[error("more than one image could replace {old}: {choices}")]
    Ambiguous { old: String, choices: String },
    #[error("two images of the EPUB would both become {0}")]
    SameTarget(String),
    #[error("{0} is there already, and is not the image that would be replaced")]
    Exists(String),
    #[error("{0} is a link that leaves the EPUB")]
    Outside(String),
    #[error("cannot rewrite the link {link} in {name}")]
    Link { name: String, link: String },
    /// Some files were changed before this one failed.
    #[error("cannot change {}: {error}", path.display())]
    Partly {
        path: PathBuf,
        #[source]
        error: io::Error,
        /// What is new or rewritten by now, from the root of the EPUB.
        changed: Vec<String>,
    },
}

/// One image to copy into the EPUB.
#[derive(Debug)]
pub struct Replacement {
    pub source: PathBuf,
    /// From the root of the EPUB.
    pub old: String,
    pub new: String,
}

/// Copies each image of `images` over the image of the unpacked EPUB in `folder` that has the same
/// name, apart from the extension, and rewrites the links to it.
///
/// Every document is rewritten in memory before anything is written. Only the links change.
pub fn merge_images(
    folder: &Path,
    images: &Path,
    remove_originals: bool,
) -> Result<Vec<Replacement>, EpubError> {
    let folder = canonical(folder)?;
    let images = canonical(images)?;
    if folder == images {
        return Err(MergeError::SameFolder.into());
    }

    let exists = |name: &str| folder.join(name).is_file();
    let container = read_text(&folder, CONTAINER)?;
    let package_path =
        rootfile(&container.text).map_err(|reason| broken(&folder, CONTAINER, reason))?;
    let package = read_text(&folder, &package_path)?;
    let package = read_package(&package.text, &package_path, exists)
        .map_err(|reason| broken(&folder, &package_path, reason))?;

    let mut archive = if images.is_dir() {
        None
    } else {
        Some(Source::open(&images)?)
    };
    let (plan, entries) = plan(&folder, &images, archive.as_ref(), &package)?;
    if plan.is_empty() {
        return Err(MergeError::NothingMatched(images).into());
    }

    let replaced: HashMap<&str, &str> = plan
        .iter()
        .map(|found| (found.old.as_str(), found.new.as_str()))
        .collect();
    let targets: HashSet<&str> = plan.iter().map(|found| found.new.as_str()).collect();
    let mut documents = Vec::new();
    for name in files(&folder, false)? {
        let extension = extension_of(&name);
        let listed = DOCUMENTS.contains(&extension.to_ascii_lowercase().as_str());
        // One that is replaced as an image must not be written over again.
        if !(listed || name == package_path)
            || replaced.contains_key(name.as_str())
            || targets.contains(name.as_str())
        {
            continue;
        }
        let file = read_text(&folder, &name)?;
        let rewrite = Rewrite {
            name: &name,
            package: name == package_path || extension.eq_ignore_ascii_case("opf"),
            replaced: &replaced,
            exists: &exists,
        };
        let text = if extension.eq_ignore_ascii_case("css") {
            rewrite.css(&file.text)
        } else {
            rewrite.xml(&file.text)
        };
        let text = text.map_err(|error| match error {
            Problem::Link(link) => MergeError::Link {
                name: name.clone(),
                link,
            }
            .into(),
            Problem::Document(reason) => broken(&folder, &name, reason),
        })?;
        if text != file.text {
            let data = file.encode(&text);
            documents.push((name, data));
        }
    }

    write(
        &folder,
        &plan,
        &entries,
        archive.as_mut(),
        documents,
        remove_originals,
    )?;
    Ok(plan)
}

fn write(
    folder: &Path,
    plan: &[Replacement],
    entries: &[Option<ArchiveImage>],
    mut archive: Option<&mut Source>,
    documents: Vec<(String, Vec<u8>)>,
    remove_originals: bool,
) -> Result<(), MergeError> {
    let mut changed = Vec::new();
    let failed = |name: &str, error, changed: &[String]| MergeError::Partly {
        path: folder.join(name),
        error,
        changed: changed.to_vec(),
    };
    // Originals that are the same file as their replacement, on a disk that ignores case.
    let mut same_file = HashSet::new();
    for (found, entry) in plan.iter().zip(entries) {
        let target = folder.join(&found.new);
        let data = match (entry, archive.as_deref_mut()) {
            (Some(entry), Some(source)) => source.read(entry).map_err(io::Error::other),
            _ => fs::read(&found.source),
        };
        let result = data.and_then(|data| {
            // Only the case of the name differs. Writing over it would keep the old name.
            if found.old != found.new && fold(&found.old) == fold(&found.new) && target.exists() {
                fs::rename(folder.join(&found.old), &target)?;
                same_file.insert(found.old.as_str());
                changed.push(found.new.clone());
            }
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            write_bytes(&target, &data)
        });
        result.map_err(|error| failed(&found.new, error, &changed))?;
        if changed.last() != Some(&found.new) {
            changed.push(found.new.clone());
        }
    }
    for (name, data) in documents {
        write_bytes(&folder.join(&name), &data).map_err(|error| failed(&name, error, &changed))?;
        changed.push(name);
    }
    if remove_originals {
        for found in plan {
            if found.old == found.new || same_file.contains(found.old.as_str()) {
                continue;
            }
            match fs::remove_file(folder.join(&found.old)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    return Err(failed(&found.old, error, &changed));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

/// Which image replaces which, without changing anything.
fn plan(
    folder: &Path,
    images: &Path,
    archive: Option<&Source>,
    package: &Package,
) -> Result<(Vec<Replacement>, Vec<Option<ArchiveImage>>), EpubError> {
    let mut sources: HashMap<String, Vec<(PathBuf, Option<ArchiveImage>)>> = HashMap::new();
    if let Some(archive) = archive {
        for entry in archive.images().iter() {
            if IMAGES.contains(&entry.extension.as_str()) {
                let stem = fold(&entry.stem);
                sources
                    .entry(stem)
                    .or_default()
                    .push((images.join(&entry.name), Some(entry.clone())));
            }
        }
    } else {
        // A link to an image elsewhere is as good as the image.
        for name in files(images, true)? {
            let extension = extension_of(&name).to_ascii_lowercase();
            if IMAGES.contains(&extension.as_str())
                && let Some(stem) = Path::new(&name).file_stem()
            {
                let stem = fold(&stem.to_string_lossy());
                sources
                    .entry(stem)
                    .or_default()
                    .push((images.join(&name), None));
            }
        }
    }

    let mut plan = Vec::new();
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut targets = HashSet::new();
    for item in &package.manifest {
        let old = item.path.as_str();
        let extension = extension_of(old);
        let image = item.media_type.starts_with("image/")
            || IMAGES.contains(&extension.to_ascii_lowercase().as_str());
        if !image || !seen.insert(old) {
            continue;
        }
        let Some(stem) = Path::new(old).file_stem() else {
            continue;
        };
        let Some(found) = sources.get(&fold(&stem.to_string_lossy())) else {
            continue;
        };
        let [(source, entry)] = found.as_slice() else {
            let choices: Vec<String> = found
                .iter()
                .map(|(path, _)| path.display().to_string())
                .collect();
            return Err(MergeError::Ambiguous {
                old: old.to_owned(),
                choices: choices.join(", "),
            }
            .into());
        };
        let new_extension = source
            .extension()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let stem = old.strip_suffix(extension).unwrap_or(old);
        let stem = stem.strip_suffix('.').unwrap_or(stem);
        let new = format!("{stem}.{new_extension}");
        if !targets.insert(fold(&new)) {
            return Err(MergeError::SameTarget(new).into());
        }
        check_free(folder, old, &new)?;
        plan.push(Replacement {
            source: source.clone(),
            old: old.to_owned(),
            new,
        });
        entries.push(entry.clone());
    }
    Ok((plan, entries))
}

/// Fails if writing `new` would replace a file other than `old`, or leave the EPUB.
fn check_free(folder: &Path, old: &str, new: &str) -> Result<(), EpubError> {
    let target = folder.join(new);
    let parent = target.parent().unwrap_or(folder);
    let inside = |path: &Path| path.canonicalize().map(|path| path.starts_with(folder));
    if inside(parent).is_ok_and(|inside| !inside) || inside(&target).is_ok_and(|inside| !inside) {
        return Err(MergeError::Outside(new.to_owned()).into());
    }
    let (old_path, name) = (folder.join(old), target.file_name().unwrap_or_default());
    let wanted = fold(&name.to_string_lossy());
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(unreadable(parent, error)),
    };
    for entry in entries {
        let entry = entry.map_err(|error| unreadable(parent, error))?;
        // Also one that only differs in case, which macOS and Windows take for the same file.
        if fold(&entry.file_name().to_string_lossy()) == wanted
            && Some(entry.file_name().as_os_str()) != old_path.file_name()
        {
            return Err(MergeError::Exists(new.to_owned()).into());
        }
    }
    Ok(())
}

enum Problem {
    Document(String),
    /// A link to an image that is replaced, written in a way that cannot be changed.
    Link(String),
}

/// A part of a text and what takes its place.
type Edit = (Range<usize>, String);

struct Rewrite<'a> {
    /// The document, from the root of the EPUB.
    name: &'a str,
    package: bool,
    replaced: &'a HashMap<&'a str, &'a str>,
    exists: &'a dyn Fn(&str) -> bool,
}

impl Rewrite<'_> {
    /// Where the link leads, if that is an image that is replaced.
    fn target(&self, link: &str) -> Option<(&str, &str)> {
        // `#top` leads to the document itself, which is not what a link to an image looks like.
        if link.trim().starts_with(['#', '?']) || link.trim().is_empty() {
            return None;
        }
        let found = resolve(self.name, link, self.exists)?;
        self.replaced
            .get_key_value(found.as_str())
            .map(|(old, new)| (*old, *new))
    }

    /// Changes the extension of the link `raw`, which starts at `at`. The rest of it stays as it
    /// is written, with its entities and percent signs.
    fn link(&self, raw: &str, at: usize, edits: &mut Vec<Edit>) -> Result<(), Problem> {
        let Some((old, new)) = self.target(&unescape(raw)) else {
            return Ok(());
        };
        let (old, new) = (extension_of(old), extension_of(new));
        if old == new {
            return Ok(());
        }
        // The `#` of an entity such as `&#38;` does not start a fragment.
        let end = raw
            .char_indices()
            .find(|&(at, c)| c == '?' || c == '#' && !raw[..at].ends_with('&'))
            .map_or(raw.len(), |(at, _)| at);
        let path = raw[..end].trim_end();
        let (start, dot) = match path.rsplit_once('.') {
            _ if old.is_empty() => (path.len(), "."),
            Some((stem, extension)) if extension.eq_ignore_ascii_case(old) => (stem.len() + 1, ""),
            _ => return Err(Problem::Link(raw.to_owned())),
        };
        edits.push((at + start..at + path.len(), format!("{dot}{new}")));
        Ok(())
    }

    /// The `url()`s of a style sheet. Those in comments and strings are text.
    fn urls(&self, css: &str, at: usize, edits: &mut Vec<Edit>) -> Result<(), Problem> {
        // Inside of XML, the quotes may be written as entities.
        const QUOTES: [&str; 6] = ["\"", "'", "&quot;", "&apos;", "&#34;", "&#39;"];
        let mut from = 0;
        while let Some(c) = css[from..].chars().next() {
            let rest = &css[from..];
            let after = |end: &str, skip: usize| {
                rest[skip..]
                    .find(end)
                    .map_or(rest.len(), |found| skip + found + end.len())
            };
            let url = rest
                .get(..4)
                .is_some_and(|word| word.eq_ignore_ascii_case("url("))
                && !css[..from].ends_with(|c: char| c.is_alphanumeric() || c == '-' || c == '_');
            from += if rest.starts_with("/*") {
                after("*/", 2)
            } else if rest.starts_with("<!--") {
                after("-->", 4)
            } else if url {
                let value = rest[4..].trim_start();
                let quote = QUOTES.into_iter().find(|quote| value.starts_with(quote));
                let value = &value[quote.map_or(0, str::len)..];
                let start = from + rest.len() - value.len();
                let end = value.find(quote.unwrap_or(")")).unwrap_or(value.len());
                self.link(value[..end].trim_end(), at + start, edits)?;
                // The closing quote may be missing.
                (start + end + quote.map_or(0, str::len)).min(css.len()) - from
            } else if c == '"' || c == '\'' {
                let mut escaped = false;
                let end = rest[1..].find(|next| {
                    let closes = next == c && !escaped;
                    escaped = next == '\\' && !escaped;
                    closes || next == '\n'
                });
                end.map_or(rest.len(), |end| end + 2)
            } else {
                c.len_utf8()
            };
        }
        Ok(())
    }

    fn css(&self, text: &str) -> Result<String, Problem> {
        let mut edits = Vec::new();
        self.urls(text, 0, &mut edits)?;
        Ok(apply(text, edits))
    }

    fn xml(&self, text: &str) -> Result<String, Problem> {
        let mut edits = Vec::new();
        let mut problem = None;
        // Where the text of an open `style` element starts.
        let mut style = None;
        scan(text, |_, node| {
            let result = match node {
                Node::Element {
                    name,
                    attributes,
                    tag,
                    empty,
                } => {
                    if name == "style" && !empty {
                        style = Some(tag.end);
                    }
                    self.element(text, name, attributes, tag, &mut edits)
                }
                Node::End { name: "style", tag } => match style.take() {
                    Some(from) => self.urls(&text[from..tag.start], from, &mut edits),
                    None => Ok(()),
                },
                _ => Ok(()),
            };
            if let Err(error) = result {
                problem.get_or_insert(error);
            }
        })
        .map_err(Problem::Document)?;
        match problem {
            Some(problem) => Err(problem),
            None => Ok(apply(text, edits)),
        }
    }

    fn element(
        &self,
        text: &str,
        element: &str,
        attributes: &[Attribute],
        tag: Range<usize>,
        edits: &mut Vec<Edit>,
    ) -> Result<(), Problem> {
        // The new image may be of another type than the one the manifest gives.
        let item = self.package && element == "item";
        if item
            && let Some(href) = get(attributes, "href")
            && let Some((_, new)) = self.target(&href)
        {
            let media_type = media_type(extension_of(new));
            match attributes.iter().find(|a| a.name == "media-type") {
                // Nothing to replace, and a second one would break the document.
                Some(found) if found.raw.is_empty() => {}
                Some(found) => {
                    if found.value() != media_type {
                        edits.push((found.at..found.at + found.raw.len(), media_type));
                    }
                }
                None => {
                    let open = text[tag.clone()]
                        .trim_end_matches('>')
                        .trim_end_matches('/');
                    let at = tag.start + open.trim_end().len();
                    edits.push((at..at, format!(" media-type=\"{media_type}\"")));
                }
            }
        }
        for attribute in attributes {
            let (raw, at) = (attribute.raw, attribute.at);
            // Such as `xlink:href` and `data-src`, as the Python version finds them.
            match attribute
                .name
                .rsplit([':', '-', '.'])
                .next()
                .unwrap_or_default()
            {
                _ if attribute.name == "style" => self.urls(raw, at, edits)?,
                "content" | "data" | "href" | "poster" | "src" => self.link(raw, at, edits)?,
                "srcset" => {
                    let mut from = at;
                    for part in raw.split(',') {
                        let link = part.trim_start();
                        let start = from + part.len() - link.len();
                        let link = link.split_whitespace().next().unwrap_or_default();
                        self.link(link, start, edits)?;
                        from += part.len() + 1;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn apply(text: &str, mut edits: Vec<Edit>) -> String {
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    for (range, new) in edits {
        // Such as an element inside of `style`, whose links are found twice.
        if range.start < from {
            continue;
        }
        out.push_str(&text[from..range.start]);
        out.push_str(&new);
        from = range.end;
    }
    out.push_str(&text[from..]);
    out
}

fn media_type(extension: &str) -> String {
    let kind = match extension {
        "jpg" | "jfif" => "jpeg",
        "tif" => "tiff",
        other => other,
    };
    format!("image/{kind}")
}

/// Without the dot, or nothing.
fn extension_of(name: &str) -> &str {
    let file = name.rsplit('/').next().unwrap_or(name);
    file.rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or("", |(_, extension)| extension)
}

/// Every file below `root`, as paths from it with `/`, in natural order. Links to folders are not
/// followed, and links to files that leave `root` only with `outside`.
pub(super) fn files(root: &Path, outside: bool) -> Result<Vec<String>, EpubError> {
    let mut found = Vec::new();
    let mut folders = vec![String::new()];
    while let Some(prefix) = folders.pop() {
        let folder = root.join(&prefix);
        let failed = |error| unreadable(&folder, error);
        for entry in fs::read_dir(&folder).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let file_name = entry.file_name();
            let file_name = file_name.to_string_lossy();
            // What macOS leaves behind is not a part of the book, and not always readable.
            if file_name.starts_with("._") || file_name == "__MACOSX" {
                continue;
            }
            let name = format!("{prefix}{file_name}");
            let kind = entry.file_type().map_err(failed)?;
            if kind.is_dir() {
                folders.push(format!("{name}/"));
            } else if kind.is_file()
                || entry
                    .path()
                    .canonicalize()
                    .is_ok_and(|path| path.is_file() && (outside || path.starts_with(root)))
            {
                found.push(name);
            }
        }
    }
    found.sort_by(|a, b| natural_cmp(a, b));
    Ok(found)
}

pub(super) fn canonical(path: &Path) -> Result<PathBuf, EpubError> {
    path.canonicalize().map_err(|error| unreadable(path, error))
}

pub(super) fn unreadable(path: &Path, error: io::Error) -> EpubError {
    let path = path.to_path_buf();
    BookError::Open { path, error }.into()
}

pub(super) fn broken(folder: &Path, name: &str, reason: String) -> EpubError {
    let error = BookError::Document {
        path: folder.to_path_buf(),
        name: name.to_owned(),
        reason,
    };
    error.into()
}

pub(super) fn read_text(folder: &Path, name: &str) -> Result<Text, EpubError> {
    let path = folder.join(name);
    let data = fs::read(&path).map_err(|error| unreadable(&path, error))?;
    decode(&data).ok_or_else(|| broken(folder, name, "it is not UTF-8 or UTF-16".into()))
}

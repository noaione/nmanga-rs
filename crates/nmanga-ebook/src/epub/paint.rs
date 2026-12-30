//! The pages of an unpacked EPUB as images, drawn by `nmanga-ebook-paint` and not by a browser.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::thread;

use nmanga_core::cancel::CancelToken;
use nmanga_ebook_paint::{File, Options, Painter, Scale};
use nmanga_image::codec;
use nmanga_image::resize::{ResizeTarget, resize};
use nmanga_image::threads::{limit, share_of};
use sha1::{Digest, Sha1};

use super::render::{Made, inside, level, only_image, read, save, say};
use super::{EpubError, Node, Package, PageLayout, RenderOptions, decode, get, resolve, scan};

/// How many pages are drawn at once. Each has all of its pixels in memory.
const WORKERS: usize = 4;

const ENCRYPTION: &str = "META-INF/encryption.xml";

/// How the start of a font is scrambled, so that nobody can copy it out of the book as it is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Scramble {
    /// The one of the specification.
    Idpf,
    /// The older one of Adobe.
    Adobe,
    /// Not a font that is scrambled, but something that is encrypted.
    Unknown,
}

/// The files of a book, for the pages that link to them.
struct Files<'a> {
    root: &'a Path,
    scrambled: HashMap<String, Scramble>,
    identifier: &'a str,
}

impl<'a> Files<'a> {
    fn new(root: &'a Path, package: &'a Package) -> Self {
        let mut scrambled = HashMap::new();
        let text = read(root, ENCRYPTION).and_then(|data| decode(&data));
        if let Some(found) = text {
            let mut kind = Scramble::Unknown;
            // What was found before a mistake still counts.
            let _ = scan(&found.text, |_, node| {
                let Node::Element {
                    name, attributes, ..
                } = node
                else {
                    return;
                };
                if name == "EncryptionMethod" {
                    kind = match get(attributes, "Algorithm").as_deref() {
                        Some("http://www.idpf.org/2008/embedding") => Scramble::Idpf,
                        Some("http://ns.adobe.com/pdf/enc#RC") => Scramble::Adobe,
                        _ => Scramble::Unknown,
                    };
                } else if name == "CipherReference"
                    && let Some(link) = get(attributes, "URI")
                    && let Some(path) = resolve("", &link, |_| true)
                {
                    scrambled.insert(path, kind);
                }
            });
        }
        Self {
            root,
            scrambled,
            identifier: package.identifier.as_deref().unwrap_or_default(),
        }
    }

    fn open(&self, base: &str, link: &str) -> Option<File> {
        let path = resolve(base, link, |path| inside(self.root, path).is_some())?;
        let mut data = read(self.root, &path)?;
        if let Some(&scramble) = self.scrambled.get(&path) {
            unscramble(&mut data, scramble, self.identifier)?;
        }
        Some(File { path, data })
    }
}

/// Undoes what [`Scramble`] says. Doing it twice would scramble it again.
fn unscramble(data: &mut [u8], scramble: Scramble, identifier: &str) -> Option<()> {
    let (key, length) = match scramble {
        Scramble::Idpf => {
            let plain: String = identifier
                .chars()
                .filter(|letter| !matches!(letter, ' ' | '\t' | '\r' | '\n'))
                .collect();
            (Sha1::digest(plain.as_bytes()).to_vec(), 1040)
        }
        Scramble::Adobe => {
            let digits: Vec<u8> = identifier
                .trim_start_matches("urn:uuid:")
                .chars()
                .filter_map(|digit| Some(digit.to_digit(16)? as u8))
                .collect();
            let (pairs, _) = digits.as_chunks::<2>();
            let key: Vec<u8> = pairs.iter().map(|[high, low]| high << 4 | low).collect();
            if key.len() != 16 {
                return None;
            }
            (key, 1024)
        }
        Scramble::Unknown => return None,
    };
    for (byte, key) in data.iter_mut().take(length).zip(key.iter().cycle()) {
        *byte ^= key;
    }
    Some(())
}

/// What a page of the spine is.
enum Source {
    /// Nothing but the image in this file.
    Image(String),
    /// The text of a document.
    Document(String),
    Broken(String),
}

struct Book<'a> {
    files: Files<'a>,
    painter: Painter,
    package: &'a Package,
    output: &'a Path,
    options: &'a RenderOptions,
    /// How wide all parts of a roll are, in pixels.
    roll: Option<u32>,
}

/// Draws all pages of the spine. The number of each one is that in the spine.
pub(super) fn paint(
    root: &Path,
    package: &Package,
    output: &Path,
    options: &RenderOptions,
    cancel: &CancelToken,
    progress: &mut impl FnMut(usize, usize),
) -> Result<Vec<(usize, Made)>, EpubError> {
    let mut book = Book {
        files: Files::new(root, package),
        painter: Painter::default(),
        package,
        output,
        options,
        roll: None,
    };
    let total = package.spine.len();
    if package.layouts.first() == Some(&Some(PageLayout::Roll)) {
        // The widest one keeps its pixels, and the others get as wide.
        let mut most = None;
        let width = |at| Ok(book.width(at));
        each(total, cancel, width, |_, width| most = most.max(width))?;
        book.roll = most;
    }

    let mut made = Vec::with_capacity(total);
    let page = |at| book.page(at);
    each(total, cancel, page, |at, page| {
        made.push((at, page));
        progress(made.len(), total);
    })?;
    Ok(made)
}

/// Does `work` for each number below `total` on a few threads. `done` gets the results as they come.
fn each<T: Send>(
    total: usize,
    cancel: &CancelToken,
    work: impl Fn(usize) -> Result<T, EpubError> + Sync,
    mut done: impl FnMut(usize, T),
) -> Result<(), EpubError> {
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        let (sender, results) = channel();
        for _ in 0..WORKERS.min(total) {
            let (sender, next, work) = (sender.clone(), &next, &work);
            scope.spawn(move || {
                limit(share_of(WORKERS));
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    // The other end is gone after an error.
                    if at >= total || cancel.is_cancelled() || sender.send((at, work(at))).is_err()
                    {
                        break;
                    }
                }
            });
        }
        drop(sender);
        for (at, result) in results {
            done(at, result?);
        }
        Ok(cancel.check()?)
    })
}

impl Book<'_> {
    /// The path of a page, and what it is.
    fn source(&self, at: usize) -> (&str, Source) {
        let path = match &self.package.spine[at] {
            Ok(path) => path,
            Err(name) => return (name, Source::Broken("the manifest does not have it".into())),
        };
        if is_image(path) {
            return (path, Source::Image(path.clone()));
        }
        let Some(data) = read(self.files.root, path) else {
            return (path, Source::Broken("it cannot be read".into()));
        };
        let Some(text) = decode(&data).map(|found| found.text) else {
            return (path, Source::Broken("it is not UTF-8 or UTF-16".into()));
        };
        let exists = |path: &str| inside(self.files.root, path).is_some();
        let image = only_image(&text).and_then(|link| resolve(path, &link, exists));
        // An SVG is drawn like any other page.
        let source = match image.filter(|image| is_image(image)) {
            Some(image) => Source::Image(image),
            None => Source::Document(text),
        };
        (path, source)
    }

    fn paint_options(&self) -> Options {
        let (width, height) = self.options.default_size;
        let first = Options::default();
        Options {
            view: Some((width.into(), height.into())),
            scale: self.roll.map_or(first.scale, Scale::Width),
        }
    }

    /// The width of a page in pixels. One that cannot be drawn says so later.
    fn width(&self, at: usize) -> Option<u32> {
        match self.source(at) {
            (_, Source::Image(file)) => {
                let image = codec::open_bytes(read(self.files.root, &file)?).ok()?;
                Some(image.width())
            }
            (path, Source::Document(text)) => {
                let files = |base: &str, link: &str| self.files.open(base, link);
                let size = self
                    .painter
                    .size(path, &text, &files, self.paint_options())
                    .ok()?;
                Some(size.0)
            }
            (_, Source::Broken(_)) => None,
        }
    }

    fn page(&self, at: usize) -> Result<Made, EpubError> {
        let (path, source) = self.source(at);
        let made = match source {
            Source::Broken(reason) => Err(reason),
            Source::Image(file) => self.copy(at, &file)?,
            Source::Document(text) => {
                let target = self.target(at, "png");
                if self.is_done(&target) {
                    return Ok(Made::Skipped);
                }
                match self.draw(path, &text) {
                    Ok(data) => save(&target, &data).map(|()| Ok(Made::Rendered))?,
                    Err(reason) => Err(reason),
                }
            }
        };
        Ok(made.unwrap_or_else(|reason| Made::Failed(path.to_owned(), reason)))
    }

    fn target(&self, number: usize, extension: &str) -> PathBuf {
        self.output.join(format!("i_{number:04}.{extension}"))
    }

    fn is_done(&self, target: &Path) -> bool {
        !self.options.force && target.symlink_metadata().is_ok()
    }

    /// A page that is only the image in `file`, which keeps its bytes.
    fn copy(&self, at: usize, file: &str) -> Result<Result<Made, String>, EpubError> {
        let Some(data) = read(self.files.root, file) else {
            return Ok(Err(format!("{file} cannot be read")));
        };
        if let Some(width) = self.roll {
            let image = match codec::open_bytes(data.clone()) {
                Ok(image) => image,
                Err(error) => return Ok(Err(format!("{file} cannot be read: {error}"))),
            };
            if image.width() != width {
                let target = self.target(at, "png");
                if self.is_done(&target) {
                    return Ok(Ok(Made::Skipped));
                }
                let made = resize(&image, ResizeTarget::Width(width), "lanczos3")
                    .and_then(|image| codec::encode_png(&image));
                return match made {
                    Ok(data) => save(&target, &data).map(|()| Ok(Made::Rendered)),
                    Err(error) => Ok(Err(error.to_string())),
                };
            }
        }
        let extension = extension(file).unwrap_or_else(|| "png".into());
        let target = self.target(at, &extension);
        if self.is_done(&target) {
            return Ok(Ok(Made::Skipped));
        }
        save(&target, &data).map(|()| Ok(Made::Copied))
    }

    /// The page as a PNG.
    fn draw(&self, path: &str, text: &str) -> Result<Vec<u8>, String> {
        let files = |base: &str, link: &str| self.files.open(base, link);
        let mut page = self
            .painter
            .paint(path, text, &files, self.paint_options())
            .map_err(say)?;
        if let (Some(_), Some((peaks, offset))) = (&page.under, self.options.levels)
            && let Some(over) = page.over.take()
        {
            page.over = Some(level(over, &peaks, offset)?);
        }
        codec::encode_png(&page.image().map_err(say)?).map_err(say)
    }
}

fn extension(path: &str) -> Option<String> {
    let extension = Path::new(path).extension()?.to_str()?;
    Some(extension.to_lowercase())
}

/// Whether a file has pixels. Books always name them with one of these.
fn is_image(path: &str) -> bool {
    let known = ["avif", "gif", "jpeg", "jpg", "jxl", "png", "webp"];
    extension(path).is_some_and(|extension| known.contains(&extension.as_str()))
}

#[cfg(test)]
mod tests {
    use std::fmt::Write;
    use std::fs;

    use super::super::render::{Rendered, render};
    use super::super::{CONTAINER, Engine};
    use super::*;

    /// Makes a book of these files, in the order of `spine`, and draws it.
    fn draw(folder: &Path, layout: &str, files: &[(&str, Vec<u8>)], spine: &[&str]) -> Rendered {
        let root = folder.join("book");
        fs::create_dir_all(root.join("META-INF")).unwrap();
        let container = "<container><rootfile full-path=\"content.opf\"/></container>";
        fs::write(root.join(CONTAINER), container).unwrap();
        for (name, data) in files {
            fs::write(root.join(name), data).unwrap();
        }
        let (mut items, mut order) = (String::new(), String::new());
        for name in spine {
            let _ = write!(items, "<item id=\"{name}\" href=\"{name}\"/>");
            let _ = write!(order, "<itemref idref=\"{name}\"/>");
        }
        let package = format!(
            "<package unique-identifier=\"u\"><metadata><dc:identifier id=\"u\">abc</dc:identifier>\
             <meta property=\"rendition:layout\">{layout}</meta></metadata>\
             <manifest>{items}</manifest><spine>{order}</spine></package>"
        );
        fs::write(root.join("content.opf"), package).unwrap();
        let options = RenderOptions {
            engine: Engine::Nmanga,
            default_size: (40, 60),
            levels: None,
            force: false,
        };
        let cancel = CancelToken::default();
        let out = folder.join("out");
        let browser = || panic!("no browser is needed");
        render(&root, &out, &options, &cancel, browser, |_, _| ()).unwrap()
    }

    fn page(body: &str) -> Vec<u8> {
        format!(
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>x</title>\
             <meta name=\"viewport\" content=\"width=40, height=60\"/>\
             <style>@font-face {{ font-family: A; src: url(a.ttf) }}\
             body {{ margin: 0; font: 10px A }} b {{ position: absolute; left: 0; top: 0; font-weight: normal }}</style>\
             </head><body>{body}</body></html>"
        )
        .into_bytes()
    }

    fn white(size: (u32, u32)) -> Vec<u8> {
        codec::white_png(size).unwrap()
    }

    fn size(folder: &Path, name: &str) -> (u32, u32) {
        codec::open(&folder.join("out").join(name)).unwrap().size()
    }

    #[test]
    fn a_book_is_drawn_without_a_browser() {
        let folder = tempfile::TempDir::new().unwrap();
        let folder = folder.path();
        let mut font =
            fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../nmanga-gui/fonts/Inter.ttf"))
                .unwrap();
        unscramble(&mut font, Scramble::Idpf, "abc").unwrap();
        let encryption = "<encryption><enc:EncryptedData>\
            <enc:EncryptionMethod Algorithm=\"http://www.idpf.org/2008/embedding\"/>\
            <enc:CipherData><enc:CipherReference URI=\"a.ttf\"/></enc:CipherData>\
            </enc:EncryptedData></encryption>";
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 40 60\">\
            <rect width=\"40\" height=\"60\"/></svg>";
        fs::write(folder.join("outside.png"), white((40, 60))).unwrap();
        let files = [
            ("a.ttf", font),
            (ENCRYPTION, encryption.into()),
            ("large.png", white((80, 120))),
            ("only.xhtml", page("<img src=\"large.png\"/>")),
            (
                "text.xhtml",
                page("<img src=\"large.png\" width=\"40\"/><b>H</b>"),
            ),
            ("shape.svg", svg.into()),
            ("bad.xhtml", page("<b><img src=\"../outside.png\"/></b>x")),
        ];
        let spine = [
            "only.xhtml",
            "text.xhtml",
            "shape.svg",
            "large.png",
            "bad.xhtml",
            "none.xhtml",
        ];
        let done = draw(folder, "pre-paginated", &files, &spine);
        assert_eq!(
            (done.rendered, done.copied, done.failed.len()),
            (2, 2, 2),
            "{done:?}"
        );
        assert_eq!(done.failed[0].0, "bad.xhtml");
        assert!(done.failed[0].1.contains("outside.png"), "{done:?}");
        assert_eq!(done.failed[1].0, "none.xhtml");

        assert_eq!(size(folder, "i_0001.png"), (80, 120));
        let text = codec::open(&folder.join("out/i_0001.png")).unwrap();
        let black = text.tobytes().unwrap().iter().filter(|&&p| p < 50).count();
        assert!((20..200).contains(&black), "{black}");
        // An SVG that says its size has 300 DPI.
        assert_eq!(size(folder, "i_0002.png"), (125, 188));

        let again = draw(folder, "pre-paginated", &files, &spine);
        assert_eq!((again.rendered, again.copied, again.skipped), (0, 0, 4));
    }

    #[test]
    fn all_parts_of_a_roll_are_as_wide() {
        let folder = tempfile::TempDir::new().unwrap();
        let files = [
            ("wide.png", white((100, 30))),
            ("small.png", white((50, 40))),
            ("page.xhtml", page("<b></b>")),
        ];
        let spine = ["small.png", "wide.png", "page.xhtml"];
        let done = draw(folder.path(), "roll", &files, &spine);
        // The page is 125 wide at 300 DPI, so it is the widest.
        assert_eq!((done.rendered, done.failed.len()), (3, 0), "{done:?}");
        let sizes = ["i_0000.png", "i_0001.png", "i_0002.png"].map(|at| size(folder.path(), at));
        assert_eq!(sizes, [(125, 100), (125, 37), (125, 188)]);
    }

    #[test]
    fn a_font_is_scrambled_twice_to_get_it_back() {
        let plain: Vec<u8> = (0..2000).map(|at| (at % 251) as u8).collect();
        for (kind, identifier, length) in [
            (Scramble::Idpf, "urn:uuid:12345678 \n-1234", 1040),
            (
                Scramble::Adobe,
                "urn:uuid:12345678-1234-1234-1234-123456789ABC",
                1024,
            ),
        ] {
            let mut data = plain.clone();
            unscramble(&mut data, kind, identifier).unwrap();
            assert_ne!(data[..20], plain[..20]);
            assert_eq!(data[length..], plain[length..]);
            unscramble(&mut data, kind, identifier).unwrap();
            assert_eq!(data, plain);
        }
        // The first byte is XORed with that of the SHA-1 of `abc`.
        let mut data = [0; 2];
        unscramble(&mut data, Scramble::Idpf, " a\tbc").unwrap();
        assert_eq!(data, [0xA9, 0x99]);
        assert!(unscramble(&mut data, Scramble::Adobe, "abc").is_none());
        assert!(unscramble(&mut data, Scramble::Unknown, "abc").is_none());
    }
}

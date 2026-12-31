//! The pages of an unpacked EPUB as images, drawn by `nmanga-ebook-paint` and not by a browser.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use nmanga_core::cancel::CancelToken;
use nmanga_ebook_paint::{
    File, Images, Options, Page, Painter, Paper, Picture, Pixels, Scale, Under, size_of,
};
use nmanga_image::codec::{self, Image};
use nmanga_image::levels;
use nmanga_image::png::PngWriter;
use nmanga_image::resize::{ResizeTarget, resize};
use nmanga_image::threads::{limit, share_of};
use sha1::{Digest, Sha1};

use super::render::{Made, inside, is_picked, levels_of, only_image, page_size, read, save, say};
use super::{EpubError, Node, Package, PageLayout, RenderOptions, decode, get, resolve, scan};

/// How many pages are drawn at once. Each has all of its pixels in memory.
const WORKERS: usize = 4;

/// How high a page with text is, in inches. Its text is as large on all of them, however many pixels the
/// images of the book have.
const HEIGHT: f64 = 6.0;

/// The size of the pages of a book in which nothing says one, as most novels in English have it.
const SIZE: (u32, u32) = (1200, 1800);

pub(super) const ENCRYPTION: &str = "META-INF/encryption.xml";

thread_local! {
    /// Each thread that draws keeps its own from page to page.
    static WRITER: RefCell<PngWriter> = RefCell::default();
}

/// Reads and resizes the images of a book for `nmanga-ebook-paint`.
struct Library;

/// An image of the book. It is only decoded while it is drawn, as a chapter can have many of them.
struct Loaded {
    file: Arc<[u8]>,
    size: (u32, u32),
    has_alpha: bool,
}

impl Loaded {
    fn image(&self) -> Result<Image, String> {
        codec::open_bytes(Arc::clone(&self.file)).map_err(say)
    }
}

impl Images for Library {
    fn open(&self, data: Vec<u8>) -> Result<Arc<dyn Picture>, String> {
        let file: Arc<[u8]> = data.into();
        let image = codec::open_bytes(Arc::clone(&file)).map_err(say)?;
        Ok(Arc::new(Loaded {
            size: image.size(),
            has_alpha: image.has_alpha(),
            file,
        }))
    }

    fn resize(&self, pixels: Pixels, (width, height): (u32, u32)) -> Result<Pixels, String> {
        let image = codec::from_pixels(pixels.data, pixels.size).map_err(say)?;
        let target = ResizeTarget::Exact { width, height };
        let resized = resize(&image, target, "lanczos3").map_err(say)?;
        drop(image);
        pixels_of(resized)
    }
}

impl Picture for Loaded {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn has_alpha(&self) -> bool {
        self.has_alpha
    }

    fn pixels(&self) -> Result<Pixels, String> {
        let image = self.image()?;
        let changed = codec::rgba8(&image).map_err(say)?;
        drop(image);
        pixels_of(changed)
    }
}

/// Of an image that has 8 bits of RGB with alpha.
fn pixels_of(image: Image) -> Result<Pixels, String> {
    let size = image.size();
    let data = codec::into_pixels(image).map_err(say)?;
    Ok(Pixels { data, size })
}

/// How the start of a font is scrambled, so that nobody can copy it out of the book as it is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Scramble {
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

/// The files of the book in `root` that are not as they should be, by their paths.
pub(super) fn scrambled(root: &Path) -> HashMap<String, Scramble> {
    let mut all = HashMap::new();
    let text = read(root, ENCRYPTION).and_then(|data| decode(&data));
    let Some(found) = text else {
        return all;
    };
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
            all.insert(path, kind);
        }
    });
    all
}

impl<'a> Files<'a> {
    fn new(root: &'a Path, package: &'a Package) -> Self {
        Self {
            root,
            scrambled: scrambled(root),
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

/// A book that is drawn, see [`Book::paint`].
pub(super) struct Book<'a> {
    files: Files<'a>,
    painter: Painter,
    package: &'a Package,
    output: &'a Path,
    options: &'a RenderOptions,
    /// How wide all parts of a roll are, in pixels.
    roll: OnceLock<u32>,
    /// The size of a page that does not say its own, if anything does.
    size: OnceLock<Option<(u32, u32)>>,
    /// Whether a page needed that, and nothing did.
    is_guessed: AtomicBool,
    /// Whether a document is only one image that fills its page, by its number in the spine.
    whole: Mutex<HashMap<usize, bool>>,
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

/// How a document becomes pages.
#[derive(Clone, Copy)]
enum Way {
    /// It says how large it is, in CSS pixels.
    Fixed((f64, f64)),
    /// It is one page of this size, but does not say so. It gets this many pixels from the left to the
    /// right.
    Sized((u32, u32), u32),
    /// Its text goes on as many pages as it needs.
    Flows(Paper),
}

impl<'a> Book<'a> {
    pub fn new(
        root: &'a Path,
        package: &'a Package,
        output: &'a Path,
        options: &'a RenderOptions,
    ) -> Self {
        let mut painter = Painter::new(Library);
        painter.language = package.language.clone().unwrap_or_default();
        painter.fix_black = options.levels.is_some();
        Self {
            files: Files::new(root, package),
            painter,
            package,
            output,
            options,
            roll: OnceLock::new(),
            size: OnceLock::new(),
            is_guessed: AtomicBool::new(false),
            whole: Mutex::default(),
        }
    }

    /// What the text without its own font was drawn with.
    pub fn fonts(&self) -> Vec<(String, String)> {
        self.painter.taken()
    }

    /// The size of pages with text, if nothing says one.
    pub fn guessed(&self) -> Option<(u32, u32)> {
        let is_guessed = self.is_guessed.load(Ordering::Relaxed);
        is_guessed.then(|| self.pixels(SIZE))
    }

    /// Draws the documents of the spine, and gives what became of each page that was picked, and how many
    /// there are.
    pub fn paint(
        &self,
        cancel: &CancelToken,
        progress: &mut impl FnMut(usize, usize),
    ) -> Result<(Vec<(usize, Made)>, usize), EpubError> {
        let total = self.package.spine.len();
        if self.package.layouts.first() == Some(&Some(PageLayout::Roll)) {
            // The widest one keeps its pixels, and the others get as wide.
            let mut most = None;
            let width = |at| Ok(self.width(at));
            each(total, cancel, width, |_, width| most = most.max(width))?;
            if let Some(most) = most {
                self.roll.get_or_init(|| most);
            }
        }

        // The number of a page is only known once all before it are counted, which takes much less time
        // than drawing them.
        let mut counts = vec![1; total];
        let count = |at| Ok(self.count(at));
        each(total, cancel, count, |at, count| counts[at] = count)?;
        let mut numbers = Vec::with_capacity(total);
        let mut pages = 0;
        for count in counts {
            numbers.push(pages..pages + count);
            pages += count;
        }

        let picked = (0..pages).filter(|&number| self.is_picked(number)).count();
        let mut made = Vec::with_capacity(picked);
        let draw = |at: usize| self.draw(at, numbers[at].clone());
        each(total, cancel, draw, |_, found| {
            made.extend(found);
            progress(made.len(), picked);
        })?;
        Ok((made, pages))
    }

    fn is_picked(&self, number: usize) -> bool {
        is_picked(self.options, number)
    }

    /// The size that was asked for, or that most pages have which are only an image.
    fn known_size(&self) -> Option<(u32, u32)> {
        let find = || page_size(self.files.root, self.package);
        *self
            .size
            .get_or_init(|| self.options.default_size.or_else(find))
    }

    /// The size of a page that does not say its own.
    fn size(&self) -> (u32, u32) {
        self.known_size().unwrap_or_else(|| {
            self.is_guessed.store(true, Ordering::Relaxed);
            SIZE
        })
    }

    /// How many pixels a page of this size gets, which all have the same shape.
    fn pixels(&self, (width, height): (u32, u32)) -> (u32, u32) {
        let Some(dpi) = self.options.dpi else {
            return (width, height);
        };
        let high = HEIGHT * dpi;
        let wide = high * f64::from(width) / f64::from(height);
        (wide.round().max(1.0) as u32, high.round().max(1.0) as u32)
    }

    fn way(&self, at: usize, text: &str) -> Way {
        let layout = self.package.layouts[at];
        // Only one that is said to flow does if it has a size.
        if layout != Some(PageLayout::Reflowable)
            && let Some(size) = size_of(text)
        {
            return Way::Fixed(size);
        }
        let size = self.size();
        let pixels = self.pixels(size);
        match layout {
            Some(PageLayout::Fixed | PageLayout::Roll) => Way::Sized(size, pixels.0),
            _ => Way::Flows(Paper {
                size: pixels,
                dpi: f64::from(pixels.1) / HEIGHT * self.options.scale,
                margin: self.options.margin,
            }),
        }
    }

    /// How many pages a document has. One that cannot be drawn takes the number of one.
    fn count(&self, at: usize) -> usize {
        let (path, Source::Document(text)) = self.source(at) else {
            return 1;
        };
        let files = |base: &str, link: &str| self.files.open(base, link);
        match self.way(at, &text) {
            Way::Fixed(_) | Way::Sized(..) => 1,
            Way::Flows(paper) => {
                let count = self.painter.count(path, &text, &files, &paper);
                count.unwrap_or(1).max(1)
            }
        }
    }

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
        let source = match image
            .filter(|image| is_image(image))
            .filter(|image| self.whole_image(at, path, &text, image))
        {
            Some(image) => Source::Image(image),
            None => Source::Document(text),
        };
        (path, source)
    }

    /// Whether the document draws only the image in `image`, as large as its page and without a look of its own.
    fn whole_image(&self, at: usize, path: &str, text: &str, image: &str) -> bool {
        if let Some(&found) = self
            .whole
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&at)
        {
            return found;
        }
        let found = self.check_whole_image(path, text, image);
        self.whole
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(at, found);
        found
    }

    fn check_whole_image(&self, path: &str, text: &str, image: &str) -> bool {
        let Some(file) = self.files.open("", image) else {
            return false;
        };
        // An image that cannot be read here may still be what another program shows.
        let Ok(decoded) = codec::open_bytes(file.data) else {
            return true;
        };
        let (width, height) = decoded.size();
        if width == 0 || height == 0 {
            return false;
        }
        let files = |base: &str, link: &str| self.files.open(base, link);
        let options = Options {
            view: Some((f64::from(width), f64::from(height))),
            scale: Scale::Times(1.0),
        };
        matches!(
            self.painter.only_image(path, text, &files, options),
            Ok(Some(found)) if found == image
        )
    }

    fn paint_options(&self, way: Way) -> Options {
        let first = Options::default();
        let (view, scale) = match way {
            Way::Sized((width, height), pixels) => {
                let view = (width.into(), height.into());
                (Some(view), Scale::Width(pixels))
            }
            // As high as the pages next to it, if it has no image that says more.
            Way::Fixed((_, height)) => {
                // A CSS pixel is a 96th of an inch.
                let times = self.options.dpi.map(|dpi| dpi / 96.0);
                let as_others = || Some(f64::from(self.known_size()?.1) / height);
                let times = times.or_else(as_others).map(Scale::Times);
                (first.view, times.unwrap_or(first.scale))
            }
            Way::Flows(_) => (first.view, first.scale),
        };
        Options {
            view,
            scale: self.roll.get().map_or(scale, |&width| Scale::Width(width)),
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
                let options = self.paint_options(self.way(at, &text));
                let size = self.painter.size(path, &text, &files, options);
                Some(size.ok()?.0)
            }
            (_, Source::Broken(_)) => None,
        }
    }

    /// Draws the pages of a document, which have these numbers.
    fn draw(&self, at: usize, numbers: Range<usize>) -> Result<Vec<(usize, Made)>, EpubError> {
        let start = numbers.start;
        let picked = numbers.filter(|&number| self.is_picked(number));
        let mut picked = picked.peekable();
        if picked.peek().is_none() {
            return Ok(Vec::new());
        }
        let (path, source) = self.source(at);
        let fail = |reason| vec![(start, Made::Failed(path.to_owned(), reason))];
        let text = match source {
            Source::Broken(reason) => return Ok(fail(reason)),
            Source::Image(file) => {
                return Ok(match self.copy(start, &file)? {
                    Ok(made) => vec![(start, made)],
                    Err(reason) => fail(reason),
                });
            }
            Source::Document(text) => text,
        };
        let way = self.way(at, &text);
        let files = |base: &str, link: &str| self.files.open(base, link);
        let mut made = Vec::new();
        let mut problem = None;
        let mut keep = |number: usize, page: Page| match self.finish(page) {
            Ok(data) => match save(&self.target(number, "png"), &data) {
                Ok(()) => {
                    made.push((number, Made::Rendered));
                    true
                }
                Err(error) => {
                    problem = Some(error);
                    false
                }
            },
            Err(reason) => {
                made.push((number, Made::Failed(path.to_owned(), reason)));
                true
            }
        };
        let is_done = |number: usize| self.is_done(&self.target(number, "png"));
        let mut skipped = Vec::new();
        let found = if let Way::Flows(paper) = way {
            let mut goes_on = true;
            let (done, left): (Vec<_>, Vec<_>) = picked.partition(|&number| is_done(number));
            skipped = done;
            let wants = |number: usize| left.contains(&(start + number));
            if left.is_empty() {
                Ok(())
            } else {
                self.painter
                    .pages(path, &text, &files, &paper, wants, |number, page| {
                        goes_on = goes_on && keep(start + number, page);
                        Ok(())
                    })
            }
        } else if is_done(start) {
            skipped.push(start);
            Ok(())
        } else {
            let options = self.paint_options(way);
            let page = self.painter.paint(path, &text, &files, options);
            page.map(|page| {
                keep(start, page);
            })
        };
        if let Some(problem) = problem {
            return Err(problem);
        }
        if let Err(error) = found {
            return Ok(fail(error.to_string()));
        }
        made.extend(skipped.into_iter().map(|number| (number, Made::Skipped)));
        Ok(made)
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
        if let Some(&width) = self.roll.get() {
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
    fn finish(&self, page: Page) -> Result<Vec<u8>, String> {
        let write = |mut rows: Vec<u8>, size, from: Option<&Image>| {
            let made = WRITER.with_borrow_mut(|writer| writer.write(&mut rows, size, from));
            self.painter.reuse(rows);
            made.map_err(say)
        };
        let Some(under) = page.under else {
            let over = page.over.ok_or("it has nothing on it")?;
            let size = over.size;
            return write(over.flat(None, true).data, size, None);
        };
        let of_library: &dyn Any = &*under;
        let image = match of_library.downcast_ref::<Loaded>() {
            Some(loaded) => loaded.image()?,
            None => {
                let Pixels { data, size } = under.pixels()?;
                codec::from_pixels(data, size).map_err(say)?
            }
        };
        let over = page.over.map(|over| self.level(over)).transpose()?;
        let Some(plain) = codec::plain(&image).map_err(say)? else {
            return codec::encode_png(&paste(image, over)?).map_err(say);
        };
        let rows = match over {
            Some(over) => {
                let (data, channels) = (&plain.data[..], plain.channels);
                over.flat(Some(Under { data, channels }), true).data
            }
            None => {
                let rows = plain.data.chunks(image.width() as usize * plain.channels);
                let mut all = Vec::with_capacity(plain.data.len() + image.height() as usize);
                for row in rows {
                    all.push(0);
                    all.extend_from_slice(row);
                }
                all
            }
        };
        write(rows, image.size(), Some(&image))
    }

    /// Makes text black that is the dark gray of black ink on paper.
    fn level(&self, over: Pixels) -> Result<Pixels, String> {
        let Some((peaks, offset)) = self.options.levels else {
            return Ok(over);
        };
        let size = over.size;
        let flat = codec::from_pixels(over.on_white().data, size).map_err(say)?;
        let Some(found) = levels_of(&flat, &peaks, offset)? else {
            return Ok(over);
        };
        let over = codec::from_pixels(over.data, size).map_err(say)?;
        let changed = levels::apply(&over, found).map_err(say)?;
        drop(over);
        pixels_of(changed)
    }
}

/// For an image with more than 8 bits for a color, a palette or anything else that is not plain.
fn paste(under: Image, over: Option<Pixels>) -> Result<Image, String> {
    let Some(over) = over else {
        return Ok(under);
    };
    let is_colored = || over.on_white().channels == 3;
    let under = match codec::is_stored_gray(&under) && is_colored() {
        true => codec::to_rgb(&under).map_err(say)?,
        false => under,
    };
    let over = codec::from_pixels(over.data, over.size).map_err(say)?;
    under.paste(&over, (0, 0), Some(&over)).map_err(say)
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
        try_draw(folder, layout, files, spine).unwrap()
    }

    fn try_draw(
        folder: &Path,
        layout: &str,
        files: &[(&str, Vec<u8>)],
        spine: &[&str],
    ) -> Result<Rendered, EpubError> {
        let options = RenderOptions {
            engine: Engine::Nmanga,
            default_size: None,
            dpi: None,
            scale: 1.0,
            margin: RenderOptions::MARGIN,
            pages: None,
            levels: None,
            force: false,
        };
        draw_with(folder, layout, files, spine, &options)
    }

    fn draw_with(
        folder: &Path,
        layout: &str,
        files: &[(&str, Vec<u8>)],
        spine: &[&str],
        options: &RenderOptions,
    ) -> Result<Rendered, EpubError> {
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
        let cancel = CancelToken::default();
        let out = folder.join("out");
        let browser = || panic!("no browser is needed");
        render(&root, &out, options, &cancel, browser, |_, _| ())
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
            (3, 1, 2),
            "{done:?}"
        );
        assert_eq!(done.failed[0].0, "bad.xhtml");
        assert!(done.failed[0].1.contains("outside.png"), "{done:?}");
        assert_eq!(done.failed[1].0, "none.xhtml");

        assert_eq!(size(folder, "i_0001.png"), (80, 120));
        let text = codec::open(&folder.join("out/i_0001.png")).unwrap();
        let black = text.tobytes().unwrap().iter().filter(|&&p| p < 50).count();
        assert!((20..200).contains(&black), "{black}");
        // An SVG has no pixels, so it is as large as the other pages.
        assert_eq!(size(folder, "i_0002.png"), (80, 120));

        // What a shop has encrypted is not copied as if it were an image.
        let encryption = "<encryption><EncryptedData>\
            <EncryptionMethod Algorithm=\"http://www.w3.org/2001/04/xmlenc#aes256-cbc\"/>\
            <CipherData><CipherReference URI=\"large.png\"/></CipherData>\
            </EncryptedData></encryption>";
        let protected = tempfile::TempDir::new().unwrap();
        let locked = [
            (ENCRYPTION, encryption.into()),
            ("large.png", white((80, 120))),
        ];
        let error = try_draw(protected.path(), "pre-paginated", &locked, &["large.png"]);
        let error = error.unwrap_err().to_string();
        assert!(
            error.contains("protected") && error.contains("large.png"),
            "{error}"
        );
        assert!(!protected.path().join("out").exists());

        let again = draw(folder, "pre-paginated", &files, &spine);
        assert_eq!((again.rendered, again.copied, again.skipped), (0, 0, 4));
    }

    #[test]
    fn a_page_that_styles_its_image_is_drawn() {
        let folder = tempfile::TempDir::new().unwrap();
        let folder = folder.path();
        let font =
            fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../nmanga-gui/fonts/Inter.ttf"))
                .unwrap();
        let narrow = white((40, 60));
        let wide = white((80, 60));
        let files = [
            ("a.ttf", font),
            ("image.png", narrow.clone()),
            ("wide.png", wide),
            ("plain.xhtml", page("<img src=\"image.png\"/>")),
            (
                "sized.xhtml",
                page("<img src=\"image.png\" style=\"width: 20px; height: 60px\"/>"),
            ),
            (
                "turned.xhtml",
                page(
                    "<img src=\"image.png\" style=\"width: 40px; height: 60px; transform: rotate(90deg)\"/>",
                ),
            ),
            (
                "stretched.xhtml",
                page("<img src=\"wide.png\" style=\"width: 40px; height: 60px\"/>"),
            ),
        ];
        let spine = [
            "plain.xhtml",
            "sized.xhtml",
            "turned.xhtml",
            "stretched.xhtml",
        ];
        let done = draw(folder, "pre-paginated", &files, &spine);
        assert_eq!(
            (done.rendered, done.copied, done.failed),
            (3, 1, Vec::new())
        );
        assert_eq!(
            fs::read(folder.join("out/i_0000.png")).unwrap(),
            narrow,
            "the plain image page keeps its bytes"
        );
    }

    #[test]
    fn dpi_makes_a_novel_sharper_and_scale_makes_its_text_larger() {
        let font = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nmanga-gui/fonts/Inter.ttf");
        let style =
            "<style>@font-face { font-family: A; src: url(a.ttf) } p { font-family: A }</style>";
        let novel = format!(
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>x</title>{style}</head>\
             <body>{}</body></html>",
            "<p>Some words of a novel that are long enough for a few lines.</p>".repeat(60)
        );
        let files = [
            ("a.ttf", fs::read(font).unwrap()),
            ("cover.png", white((100, 150))),
            ("novel.xhtml", novel.into_bytes()),
        ];
        let first = RenderOptions {
            engine: Engine::Nmanga,
            default_size: None,
            dpi: None,
            scale: 1.0,
            margin: RenderOptions::MARGIN,
            pages: None,
            levels: None,
            force: false,
        };
        let spine = ["cover.png", "novel.xhtml"];
        // How many pages it has, and the size of the cover and of a page with text.
        let draw = |options: &RenderOptions, spine: &[&str]| {
            let folder = tempfile::TempDir::new().unwrap();
            let done = draw_with(folder.path(), "reflowable", &files, spine, options).unwrap();
            assert_eq!(done.failed, []);
            let sizes = [0, 1].map(|at| size(folder.path(), &format!("i_{at:04}.png")));
            (done, sizes)
        };
        let (plain, sizes) = draw(&first, &spine);
        assert_eq!(sizes, [(100, 150); 2]);
        assert!(plain.total > 3, "{plain:?}");
        assert_eq!(plain.guessed, None);

        // The same pages with more pixels, while the cover keeps its own.
        let sharp = RenderOptions {
            dpi: Some(50.0),
            ..first.clone()
        };
        let (sharp, sizes) = draw(&sharp, &spine);
        assert_eq!(
            (sharp.total, sizes),
            (plain.total, [(100, 150), (200, 300)])
        );
        let exact = RenderOptions {
            default_size: Some((200, 300)),
            ..first.clone()
        };
        assert_eq!(draw(&exact, &spine).0.total, plain.total);

        let large = RenderOptions {
            scale: 1.5,
            ..first.clone()
        };
        assert!(draw(&large, &spine).0.total > plain.total);
        let wide = RenderOptions {
            margin: 0.25,
            ..first.clone()
        };
        assert!(draw(&wide, &spine).0.total > plain.total);

        // Only the pages that were picked, with the numbers that they have in the book.
        let folder = tempfile::TempDir::new().unwrap();
        let picked = RenderOptions {
            pages: Some("2,4".parse().unwrap()),
            ..first.clone()
        };
        let done = draw_with(folder.path(), "reflowable", &files, &spine, &picked).unwrap();
        assert_eq!(
            (done.rendered, done.copied, done.total),
            (2, 0, plain.total)
        );
        let mut names: Vec<_> = fs::read_dir(folder.path().join("out")).unwrap().collect();
        names.sort_by_key(|one| one.as_ref().unwrap().file_name());
        let names: Vec<_> = names
            .into_iter()
            .map(|one| one.unwrap().file_name())
            .collect();
        assert_eq!(names, ["i_0001.png", "i_0003.png"]);

        // Nothing says how large it is.
        let small = RenderOptions {
            dpi: Some(75.0),
            ..first
        };
        let (done, sizes) = draw(&small, &["novel.xhtml"]);
        assert_eq!((done.guessed, sizes), (Some((300, 450)), [(300, 450); 2]));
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

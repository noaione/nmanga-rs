//! The pages of an unpacked EPUB as images, drawn by a Chromium browser that the user has.
//!
//! A book is not trusted. Its scripts do not run, and the browser does not read files or use the
//! network for it: every request of a page is answered from inside of the folder, or fails.

use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, sync_channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use chromey_cdp::cdp::browser_protocol::dom::Rgba;
use chromey_cdp::cdp::browser_protocol::{emulation, page};
use chromey_cdp::cdp::js_protocol::runtime;
use nmanga_core::cancel::CancelToken;
use nmanga_core::export::write_bytes;
use nmanga_image::codec::{self, Image};
use nmanga_image::levels::{self, Levels, PeakOptions};
use nmanga_image::resize::{ResizeTarget, resize};
use nmanga_image::threads::{limit, share_of};

use super::chromium::{Browser, TIMEOUT};
pub use super::chromium::{
    HEADLESS_SHELL, downloaded as downloaded_browser, find as find_browser, program_in,
    version_numbers,
};
use super::paint::{Book, ENCRYPTION, Scramble, scrambled};
use super::{
    CONTAINER, EpubError, Node, Package, decode, get, read_package, resolve, rootfile, scan,
    unescape,
};
pub use super::{Engine, RenderOptions};

/// The widest and tallest that a page can be.
pub const MAX_SIDE: u32 = 16384;

/// How many pages are finished at once, next to the browser. More only wait for it.
const WORKERS: usize = 3;

/// Where the book is for the browser. The name never leads anywhere, see [`answer`].
const ORIGIN: &str = "https://epub.invalid";

/// Finds the largest image of the page and hides it, so that a screenshot holds what is on top of
/// it. Gives `?` while the page loads, then the place and link of the image, `!` and why the page
/// cannot be drawn, or nothing without an image.
const FIND: &str = r##"(() => {
  // Asking for a size lays the page out, which is what makes it load its fonts.
  const size = document.readyState === "complete" && document.documentElement.getBoundingClientRect();
  if (!size || document.fonts.status !== "loaded") return "?";
  if (document.getElementsByTagName("parsererror").length) return "!it is not well-formed";
  const style = (element, name, value) => element.style?.setProperty(name, value, "important");
  if (document.body) {
    style(document.body, "margin", "0");
    style(document.body, "padding", "0");
  }
  let found;
  for (const element of [...document.images, ...document.querySelectorAll("svg image")]) {
    const html = element.localName === "img";
    const link = html ? element.currentSrc : element.href.baseVal;
    const rect = element.getBoundingClientRect();
    const area = rect.width * rect.height;
    if (!link || !area || (html && !element.naturalWidth)) continue;
    if (found && found.area >= area) continue;
    // Whether the image keeps its shape inside of the box.
    const meet = html
      ? ["contain", "scale-down"].includes(getComputedStyle(element).objectFit)
      : element.getAttribute("preserveAspectRatio") !== "none";
    found = { element, rect, area, meet, src: new URL(link, element.baseURI).href };
  }
  if (!found) return "";
  const { element, rect, meet, src } = found;
  style(element, "visibility", "hidden");
  style(element, "opacity", "0");
  // A background behind the image would cover it in the screenshot.
  for (let around = element; around; around = around.parentElement) {
    style(around, "background", "transparent");
  }
  for (const other of document.querySelectorAll("*")) {
    if (getComputedStyle(other).backgroundImage.includes(`"${src}"`)) {
      style(other, "background-image", "none");
    }
  }
  return [rect.x, rect.y, rect.width, rect.height, meet ? 1 : 0, src].join("\n");
})()"##;

/// Unpacks `epub` into `folder` for [`render`], which is made.
pub fn unpack(epub: &Path, folder: &Path) -> Result<(), EpubError> {
    let cannot = |error| EpubError::Open {
        path: epub.to_path_buf(),
        error,
    };
    let file = std::fs::File::open(epub).map_err(cannot)?;
    zip::ZipArchive::new(file)
        .and_then(|mut book| book.extract(folder))
        .map_err(|error| cannot(error.into()))
}

/// What [`render`] did.
#[derive(Debug, Default)]
pub struct Rendered {
    /// Pages drawn by the browser.
    pub rendered: usize,
    /// Pages with only an image, which is copied with its bytes.
    pub copied: usize,
    /// Files that were there already, and were left as they are.
    pub skipped: usize,
    /// How many pages the book has, also those that were not picked.
    pub total: usize,
    /// The size that pages with text got, if nothing in the book says one.
    pub guessed: Option<(u32, u32)>,
    /// Pages with no image, which became white.
    pub blank: Vec<String>,
    /// Pages that could not be drawn, and why.
    pub failed: Vec<(String, String)>,
    /// The fonts of this computer that were used for text without its own, and what for.
    pub fonts: Vec<(String, String)>,
}

/// Writes the pages of the unpacked EPUB `book` into `output` as `i_0000.png` and so on. The
/// number is that of the page in the spine, also when one fails.
///
/// The browser that `find` gives is only started for a book that has a page to draw, see
/// [`find_browser`]. `progress` gets the number of pages done and the total.
pub fn render(
    book: &Path,
    output: &Path,
    options: &RenderOptions,
    cancel: &CancelToken,
    mut find: impl FnMut() -> Option<PathBuf>,
    mut progress: impl FnMut(usize, usize),
) -> Result<Rendered, EpubError> {
    let root = book.canonicalize().map_err(|error| EpubError::Open {
        path: book.to_path_buf(),
        error,
    })?;
    let broken = |name: &str, reason| EpubError::Document {
        path: book.to_path_buf(),
        name: name.to_owned(),
        reason,
    };
    let container = text(&root, CONTAINER)?;
    let package_path = rootfile(&container).map_err(|reason| broken(CONTAINER, reason))?;
    let exists = |name: &str| inside(&root, name).is_some();
    let package = read_package(&text(&root, &package_path)?, &package_path, exists)
        .map_err(|reason| broken(&package_path, reason))?;
    let locked = scrambled(&root);
    let is_locked = |path: &&String| locked.get(*path) == Some(&Scramble::Unknown);
    if let Some(name) = package.spine.iter().flatten().find(is_locked) {
        return Err(EpubError::Protected {
            path: book.to_path_buf(),
            kind: match read(&root, ENCRYPTION).and_then(|data| decode(&data)) {
                Some(found) if found.text.contains("readium.org/2014/01/lcp") => " (LCP)",
                _ => "",
            },
            name: name.clone(),
        });
    }
    fs::create_dir_all(output).map_err(|error| EpubError::Write {
        path: output.to_path_buf(),
        error,
    })?;

    let no_size = || EpubError::NoSize {
        path: book.to_path_buf(),
    };
    let mut done = Rendered::default();
    let mut made = match options.engine {
        Engine::Browser => {
            let size = options.default_size.or_else(|| page_size(&root, &package));
            done.total = package.spine.len();
            browse(
                &root,
                &package,
                output,
                (options, size.ok_or_else(no_size)?),
                cancel,
                &mut find,
                &mut progress,
            )?
        }
        Engine::Nmanga => {
            let book = Book::new(&root, &package, output, options);
            let (made, total) = book.paint(cancel, &mut progress)?;
            done.fonts = book.fonts();
            done.guessed = book.guessed();
            done.total = total;
            made
        }
    };
    // They are not always finished in order.
    made.sort_by_key(|(number, _)| *number);
    for (_, made) in made {
        match made {
            Made::Rendered => done.rendered += 1,
            Made::Copied => done.copied += 1,
            Made::Skipped => done.skipped += 1,
            Made::Blank(page) => done.blank.push(page),
            Made::Failed(page, reason) => done.failed.push((page, reason)),
        }
    }
    Ok(done)
}

/// The size of most pages that are only an image, as no EPUB says how large its pages are. Those that go
/// over two pages do not count.
pub(super) fn page_size(root: &Path, package: &Package) -> Option<(u32, u32)> {
    let sizes: Vec<(u32, u32)> = package
        .spine
        .iter()
        .flatten()
        .filter_map(|path| {
            let data = read(root, path)?;
            let data = match decode(&data).and_then(|found| only_image(&found.text)) {
                Some(link) => read(root, &resolve(path, &link, |_| true)?)?,
                None => data,
            };
            let size = codec::open_bytes(data).ok()?.size();
            (size.0 < size.1).then_some(size)
        })
        .collect();
    most_common(&sizes)
}

/// A size that at least half of all have, give or take 2%.
fn most_common(sizes: &[(u32, u32)]) -> Option<(u32, u32)> {
    let near = |a: u32, b: u32| f64::from(a.abs_diff(b)) <= f64::from(a) * 0.02;
    let same = |one: (u32, u32)| sizes.iter().filter(move |&&other| other == one).count();
    let around = |one: (u32, u32)| {
        let near = |other: &&(u32, u32)| near(one.0, other.0) && near(one.1, other.1);
        sizes.iter().filter(near).count()
    };
    let best = sizes
        .iter()
        .max_by_key(|&&one| (around(one), same(one), one))?;
    (around(*best) * 2 >= sizes.len()).then_some(*best)
}

/// Whether the page with this number from 0 is one to draw.
pub(super) fn is_picked(options: &RenderOptions, number: usize) -> bool {
    let pages = options.pages.as_ref();
    pages.is_none_or(|pages| u32::try_from(number + 1).is_ok_and(|number| pages.contains(number)))
}

/// Draws the pages with the browser that `find` gives.
fn browse(
    root: &Path,
    package: &Package,
    output: &Path,
    (options, default_size): (&RenderOptions, (u32, u32)),
    cancel: &CancelToken,
    find: &mut impl FnMut() -> Option<PathBuf>,
    progress: &mut impl FnMut(usize, usize),
) -> Result<Vec<(usize, Made)>, EpubError> {
    let exists = |name: &str| inside(root, name).is_some();
    let is_picked = |number: usize| is_picked(options, number);
    let pages = package.spine.iter().enumerate();
    let pages: Vec<_> = pages.filter(|(number, _)| is_picked(*number)).collect();
    let mut browser = None;
    // The browser goes on with the next page while the text is put on the image of the last ones.
    thread::scope(|scope| {
        let (to_finish, waiting) = sync_channel::<Unfinished>(1);
        let (finished, results) = channel();
        let waiting = Arc::new(Mutex::new(waiting));
        for _ in 0..WORKERS {
            let (waiting, finished) = (Arc::clone(&waiting), finished.clone());
            scope.spawn(move || {
                limit(share_of(WORKERS));
                loop {
                    let next = waiting
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .recv();
                    let Ok(page) = next else { break };
                    let number = page.number;
                    if finished
                        .send((number, page.finish(options.levels)))
                        .is_err()
                    {
                        break;
                    }
                }
            });
        }
        drop(waiting);

        let mut made = Vec::new();
        for &(number, page) in &pages {
            let mut start = || -> Result<Option<Made>, EpubError> {
                let failed = |name: &str, reason| Ok(Some(Made::Failed(name.to_owned(), reason)));
                let path = match page {
                    Ok(path) => path,
                    Err(name) => return failed(name, "the manifest does not have it".into()),
                };
                let Some(data) = read(root, path) else {
                    return failed(path, "it cannot be read".into());
                };
                // Only the browser reads what is not UTF-8 or UTF-16.
                let text = decode(&data).map(|found| found.text).unwrap_or_default();
                let image = only_image(&text).and_then(|link| resolve(path, &link, exists));
                let extension = image.as_deref().and_then(|image| {
                    let extension = Path::new(image).extension()?.to_str()?;
                    Some(extension.to_lowercase())
                });
                let extension = extension.as_deref().unwrap_or("png");
                let target = output.join(format!("i_{number:04}.{extension}"));
                if !options.force && target.symlink_metadata().is_ok() {
                    return Ok(Some(Made::Skipped));
                }
                if let Some(image) = image {
                    let Some(data) = read(root, &image) else {
                        return failed(path, format!("{image} cannot be read"));
                    };
                    save(&target, &data)?;
                    return Ok(Some(Made::Copied));
                }

                let chromium = match &mut browser {
                    Some(chromium) => chromium,
                    None => {
                        let path = find().ok_or(EpubError::NoBrowser)?;
                        browser.insert(open_browser(path, root.to_path_buf())?)
                    }
                };
                let size = viewport(&text, default_size);
                match draw(chromium, root, path, size) {
                    Ok(Some((image, shot))) => {
                        // Only fails if every worker has panicked, which the scope passes on.
                        let _ = to_finish.send(Unfinished {
                            number,
                            path: path.clone(),
                            target,
                            image,
                            shot,
                        });
                        Ok(None)
                    }
                    Ok(None) => match codec::white_png(default_size) {
                        Ok(data) => {
                            save(&target, &data)?;
                            Ok(Some(Made::Blank(path.clone())))
                        }
                        Err(error) => failed(path, error.to_string()),
                    },
                    Err(reason) => {
                        // It may have crashed or hang, so the next page gets a new one.
                        browser = None;
                        failed(path, reason)
                    }
                }
            };
            let done = start()?.map(|done| (number, Ok(done)));
            for (number, result) in done.into_iter().chain(results.try_iter()) {
                made.push((number, result?));
                progress(made.len(), pages.len());
            }
            cancel.check()?;
        }
        drop((to_finish, finished));
        for (number, result) in results {
            made.push((number, result?));
            progress(made.len(), pages.len());
            cancel.check()?;
        }
        Ok(made)
    })
}

/// What became of a page.
pub(super) enum Made {
    Rendered,
    Copied,
    Skipped,
    Blank(String),
    Failed(String, String),
}

/// A page that the browser is done with.
struct Unfinished {
    number: usize,
    path: String,
    target: PathBuf,
    image: Image,
    /// The screenshot of what is on top of the image, in Base64.
    shot: String,
}

impl Unfinished {
    fn finish(self, levels: Option<(PeakOptions, i64)>) -> Result<Made, EpubError> {
        let page = || {
            let shot = BASE64_STANDARD.decode(self.shot).map_err(say)?;
            codec::encode_png(&composite(&self.image, shot, levels)?).map_err(say)
        };
        match page() {
            Ok(data) => save(&self.target, &data).map(|()| Made::Rendered),
            Err(reason) => Ok(Made::Failed(self.path, reason)),
        }
    }
}

pub(super) fn save(target: &Path, data: &[u8]) -> Result<(), EpubError> {
    write_bytes(target, data).map_err(|error| EpubError::Write {
        path: target.to_path_buf(),
        error,
    })
}

/// The file at `path` in the book, which has no `..`. Nothing is given for one that is linked from
/// outside of the folder.
pub(super) fn inside(root: &Path, path: &str) -> Option<PathBuf> {
    let found = root.join(path).canonicalize().ok()?;
    (found.starts_with(root) && found.is_file()).then_some(found)
}

pub(super) fn read(root: &Path, path: &str) -> Option<Vec<u8>> {
    fs::read(inside(root, path)?).ok()
}

/// A file that has to be there and be text.
fn text(root: &Path, name: &str) -> Result<String, EpubError> {
    let (path, name) = (root.to_path_buf(), name.to_owned());
    let Some(file) = inside(root, &name) else {
        return Err(EpubError::NotThere { path, name });
    };
    match fs::read(file) {
        Ok(data) => match decode(&data) {
            Some(found) => Ok(found.text),
            None => Err(EpubError::Document {
                path,
                name,
                reason: "it is not UTF-8 or UTF-16".into(),
            }),
        },
        Err(error) => Err(EpubError::Read { path, name, error }),
    }
}

/// The link of the image of a page that shows nothing else.
pub(super) fn only_image(text: &str) -> Option<String> {
    let mut links = Vec::new();
    let mut other = false;
    scan(text, |around, node| {
        let hidden = |name: &str| matches!(name, "head" | "script" | "style" | "title");
        if around.iter().any(|&name| hidden(name)) {
            return;
        }
        match node {
            Node::Element {
                name, attributes, ..
            } => match name {
                "img" => links.push(get(attributes, "src")),
                "image" => {
                    links.push(get(attributes, "href").or_else(|| get(attributes, "xlink:href")))
                }
                // Only an `svg` with an image in it gets past the check for one link.
                "a" | "base" | "body" | "br" | "div" | "figure" | "head" | "html" | "link"
                | "main" | "meta" | "p" | "picture" | "script" | "section" | "source" | "span"
                | "style" | "svg" | "title" => {}
                _ => other = true,
            },
            Node::Text(found) => other |= !found.trim().is_empty(),
            Node::Reference(entity) => {
                other |= !unescape(&format!("&{entity};")).trim().is_empty();
            }
            Node::End { .. } => {}
        }
    })
    .ok()?;
    match <[_; 1]>::try_from(links) {
        Ok([link]) if !other => link.filter(|link| !link.trim().is_empty()),
        _ => None,
    }
}

/// The size in the `viewport` of a page, or `default` for what it does not give.
fn viewport(text: &str, default: (u32, u32)) -> (u32, u32) {
    let mut content = None;
    // What was found before a mistake in the page still counts.
    let _ = scan(text, |_, node| {
        if let Node::Element {
            name: "meta",
            attributes,
            ..
        } = node
            && content.is_none()
            && get(attributes, "name").is_some_and(|name| name == "viewport")
        {
            content = get(attributes, "content");
        }
    });
    let content = content.unwrap_or_default();
    let side = |key: &str, default| {
        content
            .match_indices(key)
            .find_map(|(at, _)| {
                // Not `min-width` and the like.
                let longer = |c: char| c == '-' || c.is_ascii_alphanumeric();
                if content[..at].ends_with(longer) {
                    return None;
                }
                let value = content[at + key.len()..].trim_start().strip_prefix('=')?;
                let value = value.trim_start();
                let end = value.find(|c: char| !c.is_ascii_digit());
                value[..end.unwrap_or(value.len())].parse().ok()
            })
            .filter(|side| (1..=MAX_SIDE).contains(side))
            .unwrap_or(default)
    };
    (side("width", default.0), side("height", default.1))
}

fn url(path: &str) -> String {
    let mut url = format!("{ORIGIN}/");
    for byte in path.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                url.push(char::from(byte));
            }
            _ => {
                let _ = write!(url, "%{byte:02X}");
            }
        }
    }
    url
}

/// The file of the book that `url` asks for, with its type. Everything else is refused, which is
/// what keeps a page from the network and from the other files of the computer.
fn answer(root: &Path, url: &str) -> Option<(&'static str, Vec<u8>)> {
    let path = url
        .strip_prefix(ORIGIN)
        .filter(|path| path.starts_with('/'))?;
    let path = resolve("", path, |_| true)?;
    let extension = Path::new(&path).extension().and_then(|e| e.to_str());
    let kind = match extension.unwrap_or_default().to_ascii_lowercase().as_str() {
        "xhtml" | "xht" => "application/xhtml+xml",
        "html" | "htm" => "text/html; charset=utf-8",
        "xml" => "application/xml",
        "css" => "text/css",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    };
    Some((kind, read(root, &path)?))
}

/// A browser whose page gets every file through [`answer`].
fn open_browser(path: PathBuf, root: PathBuf) -> Result<Browser, EpubError> {
    let open = || {
        let mut browser = Browser::launch(&path, Box::new(move |url| answer(&root, url)))?;
        let clear = Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: Some(0.0),
        };
        browser.call(emulation::SetDefaultBackgroundColorOverrideParams { color: Some(clear) })?;
        // Or the dark mode of the computer would change what a page looks like.
        let light = emulation::MediaFeature::new("prefers-color-scheme", "light");
        browser.call(emulation::SetEmulatedMediaParams {
            media: None,
            features: Some(vec![light]),
        })?;
        Ok(browser)
    };
    open().map_err(|reason| EpubError::Browser {
        path: path.clone(),
        reason,
    })
}

pub(super) fn say(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn resize_view(
    browser: &mut Browser,
    (width, height): (u32, u32),
    scale: f64,
) -> Result<(), String> {
    let view = emulation::SetDeviceMetricsOverrideParams::new(width, height, scale, false);
    browser.call(view).map(drop)
}

/// Runs `script`, which gives a string. DevTools can do this while the page cannot run its own.
fn evaluate(browser: &mut Browser, script: &str) -> Result<String, String> {
    let found = browser.call(runtime::EvaluateParams::new(script))?.result;
    match found.value.as_ref().and_then(|value| value.as_str()) {
        Some(value) => Ok(value.to_owned()),
        None => Err(found
            .description
            .unwrap_or_else(|| "the browser gave no answer".into())),
    }
}

/// A part of a page, in CSS pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Area {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl Area {
    /// Where an image of `size` is when it keeps its shape, in the middle of this area.
    fn fit(self, (width, height): (u32, u32)) -> Self {
        let (width, height) = (f64::from(width), f64::from(height));
        let scale = (self.width / width).min(self.height / height);
        let (width, height) = (width * scale, height * scale);
        Self {
            x: self.x + (self.width - width) / 2.0,
            y: self.y + (self.height - height) / 2.0,
            width,
            height,
        }
    }
}

/// The image of the page and a screenshot of what is on top of it, or `None` without an image.
fn draw(
    browser: &mut Browser,
    root: &Path,
    path: &str,
    size: (u32, u32),
) -> Result<Option<(Image, String)>, String> {
    resize_view(browser, size, 1.0)?;
    let opened = browser.call(page::NavigateParams::new(url(path)))?;
    if let Some(reason) = opened.error_text {
        return Err(format!("the browser cannot open it: {reason}"));
    }
    let start = Instant::now();
    let found = loop {
        match evaluate(browser, FIND)? {
            found if found != "?" => break found,
            _ if start.elapsed() > TIMEOUT => return Err("it takes too long to load".into()),
            // Short, as the page only gets its files while a command waits for an answer.
            _ => thread::sleep(Duration::from_millis(1)),
        }
    };
    if let Some(reason) = found.strip_prefix('!') {
        return Err(reason.to_owned());
    }
    if found.is_empty() {
        return Ok(None);
    }
    let mut parts = found.splitn(6, '\n');
    let mut number = || parts.next().and_then(|part| part.parse::<f64>().ok());
    let (Some(x), Some(y), Some(width), Some(height), Some(meet), Some(link)) = (
        number(),
        number(),
        number(),
        number(),
        number(),
        parts.next(),
    ) else {
        return Err("the browser gave no answer".into());
    };

    let data = match link.strip_prefix("data:") {
        Some(data) => data
            .split_once(";base64,")
            .and_then(|(_, data)| BASE64_STANDARD.decode(data).ok()),
        None => link
            .strip_prefix(ORIGIN)
            .and_then(|link| resolve("", link, |_| true))
            .and_then(|image| read(root, &image)),
    };
    let data = data.ok_or("its image cannot be read")?;
    let image = codec::open_bytes(data).map_err(say)?;

    let mut area = Area {
        x,
        y,
        width,
        height,
    };
    if meet > 0.0 {
        area = area.fit(image.size());
    }
    // One pixel of the screenshot for each of the image.
    resize_view(browser, size, f64::from(image.size().0) / area.width)?;
    let shot = browser.call(page::CaptureScreenshotParams {
        format: Some(page::CaptureScreenshotFormat::Png),
        optimize_for_speed: Some(true),
        clip: Some(page::Viewport {
            x: area.x,
            y: area.y,
            width: area.width,
            height: area.height,
            scale: 1.0,
        }),
        // The image can be larger than the page.
        capture_beyond_viewport: Some(
            area.x + area.width > f64::from(size.0) || area.y + area.height > f64::from(size.1),
        ),
        ..Default::default()
    })?;
    Ok(Some((image, shot.data.0)))
}

/// `image` with the screenshot of what is on top of it, whose text is leveled.
fn composite(
    image: &Image,
    shot: Vec<u8>,
    levels: Option<(PeakOptions, i64)>,
) -> Result<Image, String> {
    let mut over = codec::rgba8(&codec::open_bytes(shot).map_err(say)?).map_err(say)?;
    if let Some((options, offset)) = levels {
        over = level(over, &options, offset)?;
    }
    // Only an image that the page stretches gives another shape, and not just a pixel of rounding.
    let (width, height) = image.size();
    if over.width().abs_diff(width) > 1 || over.height().abs_diff(height) > 1 {
        let size = ResizeTarget::Exact { width, height };
        over = resize(&over, size, "lanczos3").map_err(say)?;
    }
    image.paste(&over, (0, 0), Some(&over)).map_err(say)
}

/// Makes the black of the text black, if it has one that is dark enough.
fn level(over: Image, options: &PeakOptions, offset: i64) -> Result<Image, String> {
    let flat = over.flatten(None).map_err(say)?;
    match levels_of(&flat, options, offset)? {
        Some(found) => levels::apply(&over, found).map_err(say),
        None => Ok(over),
    }
}

/// The levels that `flat`, what is on top of an image on white, needs to be black.
pub(super) fn levels_of(
    flat: &Image,
    options: &PeakOptions,
    offset: i64,
) -> Result<Option<Levels>, String> {
    let peaks = levels::measure(flat, options).map_err(say)?.peaks;
    let dark = peaks.black > 0 && peaks.black <= u16::from(options.upper_limit);
    let gamma = levels::gamma(peaks).filter(|_| dark);
    Ok(gamma.map(|gamma| Levels {
        black: levels::black_point(peaks, offset),
        white: u8::MAX,
        gamma,
    }))
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::*;

    fn page(head: &str, body: &str) -> String {
        format!(
            "<?xml version=\"1.0\"?><!DOCTYPE html><html xmlns=\"http://www.w3.org/1999/xhtml\">\
             <head><title>t</title>{head}</head>\n<body>{body}</body></html>"
        )
    }

    #[test]
    fn only_a_page_with_nothing_but_one_image_is_copied() {
        let found = |body| only_image(&page("<style>p {}</style>", body));
        for body in [
            r#"<div><a href="x"><img src="a.jpg" alt="words"/></a></div>"#,
            r#"<p>&#160; </p><!-- no --><script>words</script><img src="a.jpg"/>"#,
            r#"<svg viewBox="0 0 1 1"><title>words</title><image xlink:href="a.jpg"/></svg>"#,
        ] {
            assert_eq!(found(body).as_deref(), Some("a.jpg"), "{body}");
        }
        for body in [
            r#"<img src="a.jpg"/><p>overlay text</p>"#,
            r#"<img src="a.jpg"/>&amp;"#,
            r#"<img src="a.jpg"/><img src="b.jpg"/>"#,
            r#"<svg><image href="a.jpg"/><text/></svg>"#,
            r#"<div style="background-image: url(a.jpg)"></div>"#,
            r#"<img src=""/>"#,
            "<img/>",
        ] {
            assert_eq!(found(body), None, "{body}");
        }
    }

    #[test]
    fn most_images_give_the_size_of_a_page() {
        for (sizes, found) in [
            (&[][..], None),
            (&[(1400, 1990)], Some((1400, 1990))),
            // All are near to the one in the middle, and the most have the last one.
            (
                &[
                    (1400, 1965),
                    (1400, 1980),
                    (1400, 1991),
                    (1400, 1980),
                    (9, 10),
                ],
                Some((1400, 1980)),
            ),
            (&[(10, 20), (30, 50), (60, 90)], None),
            (&[(10, 20), (30, 50), (30, 50), (60, 90)], Some((30, 50))),
        ] {
            assert_eq!(most_common(sizes), found, "{sizes:?}");
        }
    }

    #[test]
    fn the_viewport_gives_the_size_of_a_page() {
        let size = |content: &str| {
            let meta = format!("<meta name=\"viewport\" content=\"{content}\"/>");
            viewport(&page(&meta, ""), (1, 2))
        };
        for (content, found) in [
            ("width=1200, height=1600", (1200, 1600)),
            ("height = 1600px;width = 1200.5", (1200, 1600)),
            ("width=1200 height=1600", (1200, 1600)),
            ("width=device-width, height=1600", (1, 1600)),
            ("min-width=5, width=1200", (1200, 2)),
            ("width=0, height=99999999999", (1, 2)),
            ("width=16385, height=16384", (1, 16384)),
            ("", (1, 2)),
        ] {
            assert_eq!(size(content), found, "{content}");
        }
        assert_eq!(viewport(&page("", ""), (1, 2)), (1, 2));
    }

    #[test]
    fn only_files_of_the_book_are_answered() {
        let folder = tempfile::TempDir::new().unwrap();
        let root = folder.path().join("book");
        fs::create_dir_all(root.join("OEBPS")).unwrap();
        fs::write(folder.path().join("secret.png"), "secret").unwrap();
        fs::write(root.join("OEBPS/表 #1.png"), "image").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../../secret.png", root.join("OEBPS/link.png")).unwrap();
        let root = root.canonicalize().unwrap();
        let found = |url: &str| answer(&root, url).map(|(kind, data)| (kind, data.len()));

        let image = url("OEBPS/表 #1.png");
        assert_eq!(image, "https://epub.invalid/OEBPS/%E8%A1%A8%20%231.png");
        assert_eq!(found(&image), Some(("image/png", 5)));
        for url in [
            "https://epub.invalid/OEBPS/link.png",
            "https://epub.invalid/%2e%2e/secret.png",
            "https://epub.invalid/OEBPS%2f..%2f..%2fsecret.png",
            "https://epub.invalid//OEBPS/x.png",
            "https://epub.invalid.example.com/OEBPS/x.png",
            "https://example.com/OEBPS/x.png",
            "file:///etc/hosts",
        ] {
            assert_eq!(found(url), None, "{url}");
        }
    }

    /// A 40x60 white page with a black square where each of `black` says, from the top left.
    fn squares((width, height): (u32, u32), black: &[(u32, u32)]) -> Vec<u8> {
        let inside = |x: u32, y: u32| {
            black
                .iter()
                .any(|&(left, top)| x.wrapping_sub(left) < 10 && y.wrapping_sub(top) < 10)
        };
        (0..height)
            .flat_map(|y| (0..width).map(move |x| if inside(x, y) { 0 } else { u8::MAX }))
            .collect()
    }

    #[test]
    fn a_browser_draws_what_is_on_top_of_the_image() {
        if find_browser().is_none() {
            // Not `eprintln`, which the test runner would hide.
            let message = "skipped: no Chromium browser, set CHROME to draw pages in the tests";
            let _ = io::Write::write_all(&mut io::stderr(), format!("{message}\n").as_bytes());
            return;
        }
        let folder = tempfile::TempDir::new().unwrap();
        let root = folder.path().join("book");
        fs::create_dir_all(&root).unwrap();
        let white = |size| codec::white_png(size).unwrap();
        fs::write(root.join("small.png"), white((40, 60))).unwrap();
        fs::write(root.join("large.png"), white((80, 120))).unwrap();
        fs::write(folder.path().join("outside.png"), white((40, 60))).unwrap();

        // Not a `div`, which a page can have and still be copied.
        let square = |left, top| {
            format!(
                "<b style=\"position:absolute;left:{left}px;top:{top}px;width:10px;height:10px;\
                 background:#000\"></b>"
            )
        };
        let bodies = [
            // The image is not at the corner, a script would take the square away, and the other
            // image would cover the page.
            format!(
                "<img src=\"small.png\" style=\"position:absolute;left:5px;top:5px\"/>{}\
                 <img src=\"../outside.png\" alt=\"\" style=\"position:absolute;left:0;top:0\"/>\
                 <script>document.querySelector('b').remove()</script>",
                square(15, 25)
            ),
            // Larger than the page.
            format!(
                "<img src=\"large.png\" style=\"display:block\"/>{}",
                square(60, 100)
            ),
            // An image in an `svg`, inside of a wrapper with a background.
            format!(
                "<div style=\"background:#777\"><svg xmlns=\"http://www.w3.org/2000/svg\" \
                 width=\"40\" height=\"60\" style=\"display:block\">\
                 <image width=\"40\" height=\"60\" href=\"small.png\"/></svg></div>{}",
                square(20, 30)
            ),
            "<p>words</p>".to_owned(),
        ];
        let mut items = String::new();
        let mut spine = String::new();
        for (at, body) in bodies.iter().enumerate() {
            // The square is also there for a computer in dark mode.
            let head = "<style>body { margin: 0 }\
                @media (prefers-color-scheme: dark) { b { display: none } }</style>";
            fs::write(root.join(format!("{at}.xhtml")), page(head, body)).unwrap();
            let _ = write!(items, "<item id=\"p{at}\" href=\"{at}.xhtml\"/>");
            let _ = write!(spine, "<itemref idref=\"p{at}\"/>");
        }
        fs::create_dir(root.join("META-INF")).unwrap();
        let container = "<container><rootfile full-path=\"content.opf\"/></container>";
        fs::write(root.join(CONTAINER), container).unwrap();
        let package =
            format!("<package><manifest>{items}</manifest><spine>{spine}</spine></package>");
        fs::write(root.join("content.opf"), package).unwrap();

        let out = folder.path().join("out");
        let options = RenderOptions {
            engine: Engine::Browser,
            default_size: Some((40, 60)),
            dpi: None,
            scale: 1.0,
            margin: RenderOptions::MARGIN,
            pages: None,
            levels: None,
            force: false,
        };
        let done = render(
            &root,
            &out,
            &options,
            &CancelToken::default(),
            find_browser,
            |_, _| (),
        )
        .unwrap();
        assert_eq!(done.failed, []);
        assert_eq!((done.rendered, done.blank.len()), (3, 1));
        for (number, size, black) in [
            (0, (40, 60), &[(10, 20)][..]),
            (1, (80, 120), &[(60, 100)]),
            (2, (40, 60), &[(20, 30)]),
            (3, (40, 60), &[]),
        ] {
            let image = codec::open(&out.join(format!("i_{number:04}.png"))).unwrap();
            assert_eq!(image.size(), size, "page {number}");
            assert!(
                image.tobytes().unwrap() == squares(size, black),
                "page {number}"
            );
        }
    }

    #[test]
    fn an_image_that_keeps_its_shape_is_in_the_middle() {
        let area = |x, y, width, height| Area {
            x,
            y,
            width,
            height,
        };
        let whole = area(10.0, 0.0, 100.0, 100.0);
        assert_eq!(whole.fit((50, 100)), area(35.0, 0.0, 50.0, 100.0));
        assert_eq!(whole.fit((400, 200)), area(10.0, 25.0, 100.0, 50.0));
    }
}

//! The pages of an unpacked EPUB as images, drawn by a Chromium browser that the user has.
//!
//! A book is not trusted. Its scripts do not run, and the browser does not read files or use the
//! network for it: every request of a page is answered from inside of the folder, or fails.

use std::ffi::OsStr;
use std::fmt::Write;
use std::fs;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use headless_chrome::browser::default_executable;
use headless_chrome::browser::tab::RequestPausedDecision;
use headless_chrome::browser::transport::{SessionId, Transport};
use headless_chrome::protocol::cdp::{Emulation, Fetch, Network, Page};
use headless_chrome::{Browser, LaunchOptions, Tab};
use nmanga_core::export::write_bytes;
use nmanga_image::codec::{self, Image};
use nmanga_image::levels::{self, Levels, PeakOptions};
use nmanga_image::resize::{ResizeTarget, resize};
use tempfile::TempDir;

use super::{
    CONTAINER, EpubError, Node, decode, get, read_package, resolve, rootfile, scan, unescape,
};

/// The widest and tallest that a page can be.
pub const MAX_SIDE: u32 = 16384;

/// Where the book is for the browser. The name never leads anywhere, see [`answer`].
const ORIGIN: &str = "https://epub.invalid";
const TIMEOUT: Duration = Duration::from_secs(20);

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

/// How [`render`] draws.
#[derive(Debug, Clone, Copy)]
pub struct RenderOptions {
    /// The width and height of a page that does not give them, and of a blank one.
    pub default_size: (u32, u32),
    /// How the black of the text is found, and what is added to it. `None` leaves it as it is.
    pub levels: Option<(PeakOptions, i64)>,
    /// Replace files that are there already.
    pub force: bool,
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
    /// Pages with no image, which became white.
    pub blank: Vec<String>,
    /// Pages that could not be drawn, and why.
    pub failed: Vec<(String, String)>,
}

/// Writes the pages of the unpacked EPUB `book` into `output` as `i_0000.png` and so on. The
/// number is that of the page in the spine, also when one fails.
///
/// The browser is only started for a book that has a page to draw. `progress` gets the number of
/// pages done and the total, and can stop the work.
pub fn render(
    book: &Path,
    output: &Path,
    options: &RenderOptions,
    mut progress: impl FnMut(usize, usize) -> ControlFlow<()>,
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
    fs::create_dir_all(output).map_err(|error| EpubError::Write {
        path: output.to_path_buf(),
        error,
    })?;

    let mut done = Rendered::default();
    let mut browser = None;
    let pages = &package.spine;
    for (number, page) in pages.iter().enumerate() {
        'page: {
            let path = match page {
                Ok(path) => path,
                Err(name) => {
                    let reason = "the manifest does not have it".to_owned();
                    done.failed.push((name.clone(), reason));
                    break 'page;
                }
            };
            let Some(data) = read(&root, path) else {
                let reason = "it cannot be read".to_owned();
                done.failed.push((path.clone(), reason));
                break 'page;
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
                done.skipped += 1;
                break 'page;
            }

            let data = if let Some(image) = image {
                match read(&root, &image) {
                    Some(data) => {
                        done.copied += 1;
                        data
                    }
                    None => {
                        let reason = format!("{image} cannot be read");
                        done.failed.push((path.clone(), reason));
                        break 'page;
                    }
                }
            } else {
                let chromium = match &mut browser {
                    Some(chromium) => chromium,
                    None => browser.insert(Chromium::launch(root.clone())?),
                };
                let size = viewport(&text, options.default_size);
                let drawn = chromium.draw(path, size, options.levels);
                if drawn.is_err() {
                    // It may have crashed or hang, so the next page gets a new one.
                    browser = None;
                }
                match drawn {
                    Ok(Some(data)) => {
                        done.rendered += 1;
                        data
                    }
                    Ok(None) => match codec::white_png(options.default_size) {
                        Ok(data) => {
                            done.blank.push(path.clone());
                            data
                        }
                        Err(error) => {
                            done.failed.push((path.clone(), error.to_string()));
                            break 'page;
                        }
                    },
                    Err(reason) => {
                        done.failed.push((path.clone(), reason));
                        break 'page;
                    }
                }
            };
            write_bytes(&target, &data).map_err(|error| EpubError::Write {
                path: target,
                error,
            })?;
        }
        if progress(number + 1, pages.len()).is_break() {
            return Err(EpubError::Cancelled);
        }
    }
    Ok(done)
}

/// The file at `path` in the book, which has no `..`. Nothing is given for one that is linked from
/// outside of the folder.
fn inside(root: &Path, path: &str) -> Option<PathBuf> {
    let found = root.join(path).canonicalize().ok()?;
    (found.starts_with(root) && found.is_file()).then_some(found)
}

fn read(root: &Path, path: &str) -> Option<Vec<u8>> {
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
fn only_image(text: &str) -> Option<String> {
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

/// A folder for the profile of one browser.
struct Profile(TempDir);

impl Drop for Profile {
    fn drop(&mut self) {
        // Helpers of the browser can still write into it for a moment after it is closed.
        for _ in 0..50 {
            match fs::remove_dir_all(self.0.path()) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    thread::sleep(Duration::from_millis(20));
                }
                _ => break,
            }
        }
    }
}

/// A headless browser with a new profile, which is closed and removed when this is dropped.
struct Chromium {
    tab: Arc<Tab>,
    root: PathBuf,
    _browser: Browser,
    /// After the browser, as fields are dropped in this order.
    _profile: Profile,
}

impl Chromium {
    fn launch(root: PathBuf) -> Result<Self, EpubError> {
        let path = default_executable().map_err(|_| EpubError::NoBrowser)?;
        let failed = |reason| EpubError::Browser {
            path: path.clone(),
            reason,
        };
        let profile = TempDir::with_prefix("nmanga-chromium-")
            .map(Profile)
            .map_err(|error| failed(error.to_string()))?;
        let options = LaunchOptions {
            path: Some(path.clone()),
            // Never the profile of the user.
            user_data_dir: Some(profile.0.path().to_path_buf()),
            // Chromium picks a free port itself. It also makes a browser that does not start fail
            // once, and not after ten tries.
            port: Some(0),
            ignore_certificate_errors: false,
            // Also how long the browser can go unused while an image is encoded.
            idle_browser_timeout: Duration::from_secs(120),
            // Nothing listens there, for what is not asked through `answer`.
            proxy_server: Some("127.0.0.1:1"),
            args: [
                "--proxy-bypass-list=<-loopback>",
                "--host-resolver-rules=MAP * ~NOTFOUND",
                "--blink-settings=scriptEnabled=false",
                "--hide-scrollbars",
            ]
            .map(OsStr::new)
            .to_vec(),
            ..LaunchOptions::default()
        };
        let browser = Browser::new(options).map_err(|error| failed(error.to_string()))?;
        let tab = open_tab(&browser, root.clone()).map_err(failed)?;
        Ok(Self {
            tab,
            root,
            _browser: browser,
            _profile: profile,
        })
    }

    /// The page as a PNG, or `None` if it has no image to draw it on.
    fn draw(
        &self,
        path: &str,
        size: (u32, u32),
        levels: Option<(PeakOptions, i64)>,
    ) -> Result<Option<Vec<u8>>, String> {
        draw(&self.tab, &self.root, path, size, levels)
    }
}

/// A tab that runs nothing of a page and gets every file through [`answer`].
fn open_tab(browser: &Browser, root: PathBuf) -> Result<Arc<Tab>, String> {
    let tab = browser.new_tab().map_err(say)?;
    tab.set_default_timeout(TIMEOUT);
    tab.set_transparent_background_color().map_err(say)?;
    // Or the dark mode of the computer would change what a page looks like.
    tab.call_method(Emulation::SetEmulatedMedia {
        media: None,
        features: Some(vec![Emulation::MediaFeature {
            name: "prefers-color-scheme".into(),
            value: "light".into(),
        }]),
    })
    .map_err(say)?;
    let intercept =
        move |_: Arc<Transport>, _: SessionId, event: Fetch::events::RequestPausedEvent| {
            let request_id = event.params.request_id;
            match answer(&root, &event.params.request.url) {
                Some((kind, data)) => RequestPausedDecision::Fulfill(Fetch::FulfillRequest {
                    request_id,
                    response_code: 200,
                    response_headers: Some(vec![Fetch::HeaderEntry {
                        name: "Content-Type".into(),
                        value: kind.into(),
                    }]),
                    binary_response_headers: None,
                    body: Some(BASE64_STANDARD.encode(data)),
                    response_phrase: None,
                }),
                None => RequestPausedDecision::Fail(Fetch::FailRequest {
                    request_id,
                    error_reason: Network::ErrorReason::BlockedByClient,
                }),
            }
        };
    tab.enable_request_interception(Arc::new(intercept))
        .map_err(say)?;
    tab.enable_fetch(None, None).map_err(say)?;
    Ok(tab)
}

fn say(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn resize_view(tab: &Tab, (width, height): (u32, u32), scale: f64) -> Result<(), String> {
    tab.call_method(Emulation::SetDeviceMetricsOverride {
        width,
        height,
        device_scale_factor: scale,
        mobile: false,
        scale: None,
        screen_width: None,
        screen_height: None,
        position_x: None,
        position_y: None,
        dont_set_visible_size: None,
        screen_orientation: None,
        viewport: None,
        display_feature: None,
        device_posture: None,
    })
    .map_err(say)?;
    Ok(())
}

/// Runs `script`, which gives a string. DevTools can do this while the page cannot run its own.
fn evaluate(tab: &Tab, script: &str) -> Result<String, String> {
    let found = tab.evaluate(script, false).map_err(say)?;
    let value = found.value.as_ref().and_then(|value| value.as_str());
    match value {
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

fn draw(
    tab: &Tab,
    root: &Path,
    path: &str,
    size: (u32, u32),
    levels: Option<(PeakOptions, i64)>,
) -> Result<Option<Vec<u8>>, String> {
    resize_view(tab, size, 1.0)?;
    tab.navigate_to(&url(path)).map_err(say)?;
    let start = Instant::now();
    let found = loop {
        match evaluate(tab, FIND)? {
            found if found != "?" => break found,
            _ if start.elapsed() > TIMEOUT => return Err("it takes too long to load".into()),
            _ => thread::sleep(Duration::from_millis(10)),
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
    resize_view(tab, size, f64::from(image.size().0) / area.width)?;
    let shot = tab
        .call_method(Page::CaptureScreenshot {
            format: Some(Page::CaptureScreenshotFormatOption::Png),
            quality: None,
            clip: Some(Page::Viewport {
                x: area.x,
                y: area.y,
                width: area.width,
                height: area.height,
                scale: 1.0,
            }),
            from_surface: Some(true),
            // The image can be larger than the page.
            capture_beyond_viewport: Some(
                area.x + area.width > f64::from(size.0) || area.y + area.height > f64::from(size.1),
            ),
            optimize_for_speed: None,
        })
        .map_err(say)?
        .data;
    let shot = BASE64_STANDARD.decode(shot).map_err(say)?;
    let page = composite(&image, shot, levels)?;
    codec::encode_png(&page).map(Some).map_err(say)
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
    let peaks = levels::measure(&flat, options).map_err(say)?.peaks;
    let dark = peaks.black > 0 && peaks.black <= u16::from(options.upper_limit);
    let Some(gamma) = levels::gamma(peaks).filter(|_| dark) else {
        return Ok(over);
    };
    let found = Levels {
        black: levels::black_point(peaks, offset),
        white: u8::MAX,
        gamma,
    };
    levels::apply(&over, found).map_err(say)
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
        if default_executable().is_err() {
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
            default_size: (40, 60),
            levels: None,
            force: false,
        };
        let done = render(&root, &out, &options, |_, _| ControlFlow::Continue(())).unwrap();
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

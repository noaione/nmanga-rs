//! The runner.
//!
//! A worker takes one page and carries it as far through the graph as it can, unless other nodes wait
//! for something else. Then the page waits as a file. So it does in a node that needs every page, such
//! as `autolevel`, `join_spreads` or `confirm`, which keeps what it needs to know of it.
//!
//! `infer` has workers of its own, so that the GPU and the other nodes never wait for each other.
//!
//! With a book, each volume is a run of its own, which is saved when it is done.

mod preview;
mod schedule;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use nmanga_core::archive::{ArchiveError, Source};
use nmanga_core::cancel::{CancelToken, Cancelled};
use nmanga_core::chapters::{PageRules, PageSpan};
use nmanga_core::export::ExportError;
use nmanga_core::naming::{
    ImageName, PageName, format_daiz_like_filename, parse_comic_name, parse_page_name,
};
use nmanga_core::number::Number;
use nmanga_core::release::{
    ImageSize, image_size, page_counts, quality_suffix, renamed, shift_stems,
};
use nmanga_core::times::set_file_times;
use nmanga_image::codec::{self, Image, ImageError};
use nmanga_image::levels::{self, Levels, PagePeaks};
use nmanga_image::optimize::{Kind as Optimizable, optimize};
use nmanga_image::resize::resize;
use nmanga_image::spreads::{self, DetectOptions, EdgeFeatures, PageFeatures, SpreadResult};
use nmanga_image::tag::{can_tag, tag_bytes};
use nmanga_image::{color, posterize, threads};
use tempfile::TempDir;

use crate::book::BookVolume;
use crate::graph::{Scope, Workflow, runs};
use crate::nodes::{Autolevel, Bits, JoinSpreads, Node, Select, format_of};
use crate::open::{Pdf, open_epub};
use crate::save::{SaveTarget, Saved, Staging, save_target, with_files};

use schedule::{Lane, Schedule};

pub use preview::{Picture, Preview, Previewer, Shown};

/// What a run tells its caller. Every method is optional, can be called from any thread, and `()`
/// does nothing at all.
pub trait Observer: Sync {
    /// A volume of a book or a folder starts, the `at`th of `of`. What follows is about it, until the next.
    fn volume_started(&self, _volume: &str, _at: usize, _of: usize) {}
    /// How many pages will leave the node at `step`. Told by the nodes that load, and by those that
    /// wait for all pages when they have them. The others pass on what they get.
    fn pages_due(&self, _step: usize, _pages: usize) {}
    /// A `confirm` node asks whether to go on. An error says why nobody could be asked.
    fn confirm(&self, _node: &str, _text: &str) -> Result<bool, String> {
        Err("there is nobody to ask".into())
    }
    /// The browser for a node that draws the pages of an EPUB. `None` if there is none, and an error
    /// says why nobody could look for one.
    fn find_browser(&self) -> Result<Option<PathBuf>, String> {
        #[cfg(feature = "epub-render")]
        return Ok(nmanga_ebook::epub::render::find_browser());
        #[cfg(not(feature = "epub-render"))]
        Ok(None)
    }
    /// Something about one node, such as the black that most pages share.
    fn note(&self, _node: &str, _text: &str) {}
    fn warning(&self, _text: &str) {}
    /// The node at `step` starts to work, on one page or on what all of them have in common. It can
    /// work on more pages at the same time.
    fn node_started(&self, _step: usize) {}
    /// That ended. `took` is its part of the run: the time, divided by the number of workers. So the
    /// parts of all nodes add up to about the time of the run.
    fn node_stopped(&self, _step: usize, _took: Duration) {}
    /// The node at `step` has changed or looked at so many pixels of a page, which are those of the page
    /// as it came. `gpu` is how long that took on the GPU, if it runs there.
    fn pixels_done(&self, _step: usize, _pixels: u64, _gpu: Option<Duration>) {}
    /// A page left an output of the node at `step`, or was taken by it if it saves.
    fn page_passed(&self, _step: usize, _output: usize) {}
    /// The node at `step` put a page into its archive, which it does once it has taken all of them.
    fn page_packed(&self, _step: usize) {}
}

impl Observer for () {}

#[derive(Debug, Clone)]
pub struct Options {
    /// How many pages are worked on at once.
    pub threads: u32,
    /// Replace files in the targets.
    pub force: bool,
    /// Where `infer` keeps GPU plans and shaders, for the nodes that do not say.
    pub cache_dir: Option<PathBuf>,
    /// Asked before every step of a page. A run can no longer be cancelled once its pages are
    /// being moved into the targets.
    pub cancel: CancelToken,
}

/// Why a run did not happen, or did not finish. Nothing has been saved then, except for
/// [`RunError::Stuck`].
#[derive(Debug, thiserror::Error)]
pub enum RunError {
    #[error(
        "`{node}`: this build of nmanga cannot run `infer`\n\
         It needs to be built with the `vulkan`, `cuda`, `hip` or `metal` feature."
    )]
    NoInference { node: String },
    #[error(
        "`{node}`: this build of nmanga cannot draw the pages of an EPUB\n\
         It needs to be built with the `epub-render` feature."
    )]
    NoBrowserSupport { node: String },
    #[error("{}\nUse another folder, or `-f` to replace files of the same name.", full(.0))]
    NotEmpty(Vec<(String, PathBuf)>),
    #[error(transparent)]
    Source(#[from] ArchiveError),
    #[error("`{node}`: cannot process {}: {error}", page.display())]
    Page {
        node: String,
        page: PathBuf,
        #[source]
        error: Box<dyn Error + Send + Sync>,
    },
    #[error(
        "`{node}`: {} reaches it twice, by `{first}` and by `{second}`",
        page.display()
    )]
    Twice {
        node: String,
        page: PathBuf,
        first: String,
        second: String,
    },
    #[error(
        "two pages would both be saved as {}\nfirst:  {}\nsecond: {}",
        name.display(),
        first.display(),
        second.display()
    )]
    SameName {
        name: PathBuf,
        first: PathBuf,
        second: PathBuf,
    },
    #[error("cannot write {}: {error}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    /// Moving the pages in failed, and so did moving them out again.
    #[error(
        "{error}\nThe targets could not be put back as they were. Files that were replaced are in \
         `replaced` in:\n{}",
        lines(kept)
    )]
    Stuck {
        error: Box<RunError>,
        kept: Vec<PathBuf>,
    },
    #[error("cancelled")]
    Cancelled(#[from] Cancelled),
    /// An archive that could not be packed.
    #[error(transparent)]
    Export(#[from] ExportError),
    /// What a node that needs all pages cannot do with them.
    #[error("`{node}`: {text}")]
    Node { node: String, text: String },
    /// A `confirm` node did not get a yes.
    #[error("`{node}`: stopped, {reason}")]
    Stopped { node: String, reason: String },
    /// A volume of a book or a folder did not work out, so the ones after it were not started.
    #[error("{volume} failed: {error}\n{}", volumes_done(saved, left))]
    Volume {
        volume: String,
        /// The volumes that were saved before it.
        saved: Vec<String>,
        left: Vec<String>,
        #[source]
        error: Box<RunError>,
    },
}

/// What became of the other volumes, when one did not work out.
pub fn volumes_done(saved: &[String], left: &[String]) -> String {
    let mut text = match saved {
        [] => "Nothing was saved before it.".to_owned(),
        saved => format!("Saved already: {}.", saved.join(", ")),
    };
    if !left.is_empty() {
        text.push_str(&format!(" Not started: {}.", left.join(", ")));
    }
    text
}

fn lines(paths: &[PathBuf]) -> String {
    let lines: Vec<String> = paths
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    lines.join("\n")
}

fn full(targets: &[(String, PathBuf)]) -> String {
    let lines: Vec<String> = targets
        .iter()
        .map(|(node, path)| {
            let how = if path.is_dir() {
                "already has files"
            } else {
                "exists already"
            };
            format!("`{node}`: {} {how}", path.display())
        })
        .collect();
    lines.join("\n")
}

/// The first few names of many, as `a, b, c and 2 more`.
pub(crate) fn few(names: &[String]) -> String {
    let shown = names[..names.len().min(3)].join(", ");
    match names.len().saturating_sub(3) {
        0 => shown,
        more => format!("{shown} and {more} more"),
    }
}

/// The page or spread in the name of a page, as `releases` reads it.
pub(crate) fn page_of(name: &Path) -> Option<PageName<'_>> {
    let stem = name.file_stem().and_then(OsStr::to_str)?;
    let comic = parse_comic_name(stem).map(|comic| comic.page);
    comic.or_else(|| parse_page_name(stem))
}

/// The same for the other names that have a number, such as `004`, or `i_0004` of a PDF or an EPUB.
fn plain_number(name: &Path) -> Option<PageSpan> {
    let stem = name.file_stem().and_then(OsStr::to_str)?;
    let stem = stem.strip_prefix("i_").unwrap_or(stem);
    PageRules::default().extract_page_num(stem).ok()
}

/// Whether no page has a number in its name, so that they are counted.
fn is_counted(pages: &[Page]) -> bool {
    let has_none =
        |page: &Page| page_of(&page.name).is_none() && plain_number(&page.name).is_none();
    !pages.is_empty() && pages.iter().all(has_none)
}

/// Gives each page of a source the number that it keeps whatever becomes of its name.
fn number(mut pages: Vec<Page>) -> Vec<Page> {
    let is_counted = is_counted(&pages);
    for (page, place) in pages.iter_mut().zip(1..) {
        let counted = is_counted.then_some(PageSpan {
            first: place,
            last: None,
        });
        page.number = plain_number(&page.name).or(counted).map(number_text);
    }
    pages
}

/// As `p004` or `p004-005`, which [`parse_page_name`] reads.
fn number_text(PageSpan { first, last }: PageSpan) -> String {
    let last = last.map_or_else(String::new, |last| format!("-{last:03}"));
    format!("p{first:03}{last}")
}

/// An encoded file.
#[derive(Debug, Clone)]
pub(crate) enum File {
    /// A source file, or one that waited. It is never written to.
    Path(PathBuf),
    Bytes(Arc<[u8]>),
}

impl File {
    fn open(&self) -> Result<Image, ImageError> {
        match self {
            Self::Path(path) => codec::open(path),
            Self::Bytes(data) => codec::open_bytes(data.to_vec()),
        }
    }

    fn read(&self) -> io::Result<Vec<u8>> {
        match self {
            Self::Path(path) => fs::read(path),
            Self::Bytes(data) => Ok(data.to_vec()),
        }
    }
}

#[derive(Clone)]
enum Content {
    /// A file, with its image once something has looked at it. Branches share that, so that they
    /// do not each decode the file.
    File(File, Arc<OnceLock<Image>>),
    /// An image that was changed, so there is no file of it. Boxed, as it is large.
    Pixels(Box<Image>),
}

#[derive(Clone)]
struct Page {
    /// The `load_folder` step and the place in its folder, which is the source order.
    id: (usize, usize),
    /// The name it would be saved as.
    name: PathBuf,
    /// Its number, for a name that has none like `p004`.
    number: Option<String>,
    /// The file it came from, for messages.
    source: Arc<Path>,
    /// The `id` of each page that was joined into this one.
    merged: Vec<(usize, usize)>,
    /// When that file was written, which `tag` puts into PNG files.
    time: SystemTime,
    content: Content,
    /// The links it has taken.
    trail: Trail,
    /// The pixels that the node it is in has worked on, and how long that took on the GPU.
    done: Option<(u64, Option<Duration>)>,
}

fn pixels(image: &Image) -> u64 {
    let (width, height) = image.size();
    u64::from(width) * u64::from(height)
}

impl Page {
    fn found(&self) -> Option<PageName<'_>> {
        page_of(&self.name).or_else(|| parse_page_name(self.number.as_deref()?))
    }

    /// The same for a node that cannot do without it.
    fn numbered(&self) -> Result<PageName<'_>, &'static str> {
        self.found()
            .ok_or("there is no page number in its name, such as `p004`")
    }

    /// Whether it takes memory while it waits.
    fn is_in_memory(&self) -> bool {
        matches!(self.content, Content::Pixels(_))
    }

    fn image(&self) -> Result<Image, ImageError> {
        match &self.content {
            Content::Pixels(image) => Ok((**image).clone()),
            Content::File(file, decoded) => match decoded.get() {
                Some(image) => Ok(image.clone()),
                None => {
                    let image = file.open()?;
                    Ok(decoded.get_or_init(|| image).clone())
                }
            },
        }
    }

    /// The image, for a node that works on all of its pixels.
    fn work_on(&mut self) -> Result<Image, ImageError> {
        let image = self.image()?;
        self.done = Some((pixels(&image), None));
        Ok(image)
    }

    fn changed(&mut self, image: Image) {
        self.content = Content::Pixels(Box::new(image));
    }

    fn encoded(&mut self, data: Vec<u8>) {
        self.content = Content::File(File::Bytes(data.into()), Arc::default());
    }
}

/// The links that a page took, as the step and output of each.
type Trail = Vec<(usize, usize)>;

/// The page and name of one that a step passed on without changing it.
type Kept = ((usize, usize), String);

/// A page that waits for the others.
struct Waiting {
    page: Page,
    found: Found,
}

/// What its node needs to know of it.
enum Found {
    Nothing,
    Peaks(PagePeaks),
    Edges(Box<EdgeFeatures>),
    Size(ImageSize),
}

/// What a worker starts with.
enum Job {
    /// The page has left this step, which loads.
    Loaded(Page, usize),
    /// The page of a PDF for this step: its place among the others, and its number in the file.
    Draw(usize, (usize, u32)),
    /// The page leaves this step.
    Emit(Page, usize),
    Level(Page, usize, Option<Levels>),
    /// The pages of a spread for this step, in the order of their numbers.
    Join(Vec<Page>, usize, Order),
    /// The page has arrived at this step.
    Enter(Page, usize),
    /// All pages that can get to this step wait in it.
    Resolve(usize),
}

impl Job {
    fn step(&self) -> usize {
        match *self {
            Self::Loaded(_, at)
            | Self::Draw(at, _)
            | Self::Emit(_, at)
            | Self::Level(_, at, _)
            | Self::Join(_, at, _)
            | Self::Enter(_, at)
            | Self::Resolve(at) => at,
        }
    }

    /// The `id` of its first page.
    fn id(&self) -> (usize, usize) {
        match self {
            Self::Loaded(page, _)
            | Self::Emit(page, _)
            | Self::Level(page, ..)
            | Self::Enter(page, _) => page.id,
            Self::Join(pages, ..) => pages[0].id,
            Self::Draw(at, (place, _)) => (*at, *place),
            Self::Resolve(at) => (*at, 0),
        }
    }
}

/// Where the first page of a spread is.
#[derive(Clone, Copy, PartialEq)]
enum Order {
    LeftToRight,
    RightToLeft,
}

fn order_of(spread: &SpreadResult) -> Order {
    match spread.left == spread.first {
        true => Order::LeftToRight,
        false => Order::RightToLeft,
    }
}

/// The spreads that are not given in `options` already.
fn detect(
    entries: &[PageFeatures],
    options: &DetectOptions,
    both_orders: bool,
) -> Result<Vec<SpreadResult>, Box<dyn Error>> {
    let mut found = spreads::detect_from_features(entries, options)?;
    if both_orders {
        let other = DetectOptions {
            rtl: !options.rtl,
            ..options.clone()
        };
        found.extend(spreads::detect_from_features(entries, &other)?);
    }
    found.retain(|spread| !spread.forced);
    // The one that fits best gets a page that is in several, as within one order.
    let fit = |spread: &SpreadResult| {
        let score = spread.score.as_ref();
        score.map_or(f64::INFINITY, |score| match score.distinct.is_nan() {
            true => score.seam_ratio,
            false => score.distinct,
        })
    };
    found.sort_by(|one, other| fit(one).total_cmp(&fit(other)));
    let mut used = HashSet::new();
    found.retain(|spread| {
        let is_free = !used.contains(&spread.first) && !used.contains(&spread.second);
        if is_free {
            used.extend([spread.first, spread.second]);
        }
        is_free
    });
    found.sort_by_key(|spread| spread.first);
    Ok(found)
}

/// How well a detected spread fits, by the parameters of `join_spreads` that decide on it.
fn scores(spread: &SpreadResult, tells_order: bool) -> Option<String> {
    let score = spread.score.as_ref()?;
    // With few pages there is nothing to compare it with.
    let distinct = match score.distinct.is_nan() {
        true => String::new(),
        false => format!("distinct {:.2}, ", score.distinct),
    };
    let order = match order_of(spread) {
        _ if !tells_order => "",
        Order::LeftToRight => "left to right, ",
        Order::RightToLeft => "right to left, ",
    };
    Some(format!(
        "{}-{} {order}{distinct}seam ratio {:.2}, correlation {:.2}, coverage {:.0}%, segments {}",
        spread.first,
        spread.second,
        score.seam_ratio,
        score.corr,
        score.coverage * 100.0,
        score.segments
    ))
}

/// How many workers `infer` has. While one page is on the GPU, the other one gets ready or is put
/// together again.
const GPU_WORKERS: u32 = 2;

/// Whether a node waits until every page has arrived.
pub(crate) fn needs_all(node: &Node) -> bool {
    match node {
        // Without the black of the book, each page only goes by its own.
        Node::Autolevel(autolevel) => autolevel.tolerance.is_some(),
        Node::JoinSpreads(_) | Node::Confirm(_) | Node::Shiftname { .. } => true,
        _ => false,
    }
}

/// A PDF until its last page is drawn, as it can be large.
struct OpenPdf {
    pdf: Mutex<Option<Arc<Pdf>>>,
    /// How many pages are not drawn yet.
    left: AtomicUsize,
}

impl OpenPdf {
    fn new(pdf: Arc<Pdf>, pages: usize) -> Self {
        Self {
            pdf: Mutex::new(Some(pdf)),
            left: pages.into(),
        }
    }
}

struct Runner<'a> {
    workflow: &'a Workflow,
    options: &'a Options,
    observer: &'a dyn Observer,
    volume: Option<&'a BookVolume>,
    email: &'a str,
    /// For each step and output, the steps that read it.
    readers: Vec<Vec<Vec<usize>>>,
    /// How many workers are busy, and how many of those for the GPU.
    busy: [AtomicU32; 2],
    /// Pages that a step passed on without changing them.
    unchanged: Vec<Mutex<Vec<Kept>>>,
    waiting: Vec<Mutex<Vec<Waiting>>>,
    /// The PDF of each step that loads one.
    pdfs: Vec<Option<OpenPdf>>,
    /// The pages that each `join` has seen, with the way they came.
    joined: Vec<Mutex<HashMap<(usize, usize), Trail>>>,
    staging: Staging,
    stash: TempDir,
    stashed: AtomicUsize,
    /// How many threads one image may use.
    share: usize,
    /// What each node made of a page, if that is only to be looked at.
    shown: Option<Mutex<Vec<Shown>>>,
    #[cfg(feature = "pgrt")]
    sessions: &'a crate::infer::Sessions,
}

/// Does the work of the node at `step`, and tells that and how long it took.
pub(crate) fn work_of<T>(
    step: usize,
    workers: u32,
    observer: &dyn Observer,
    work: impl FnOnce() -> T,
) -> T {
    observer.node_started(step);
    let start = Instant::now();
    let made = work();
    observer.node_stopped(step, start.elapsed() / workers.max(1));
    made
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Unpacks the images of an archive into `stash`, so that they are not all kept in memory.
fn unpack(
    (at, node): (usize, &str),
    archive: &Path,
    stash: &Path,
    cancel: &CancelToken,
    observer: &dyn Observer,
) -> Result<Vec<Page>, RunError> {
    let mut source = Source::open(archive)?;
    source.unpack_in(stash);
    let images = source.images();
    if images.is_empty() {
        observer.warning(&format!("there are no images in {}", archive.display()));
    }
    observer.pages_due(at, images.len());
    let time = fs::metadata(archive).and_then(|metadata| metadata.modified());
    let time = time.unwrap_or_else(|_| SystemTime::now());
    let pages = images.iter().enumerate().map(|(place, image)| {
        cancel.check()?;
        let shown = archive.join(&image.name);
        let failed = |error: Box<dyn Error + Send + Sync>| RunError::Page {
            node: node.to_owned(),
            page: shown.clone(),
            error,
        };
        // It is whatever the archive says, and becomes the name of a saved file.
        let name = OsStr::new(&image.file_name);
        if Path::new(name).file_name() != Some(name) || image.file_name.contains('\0') {
            return Err(failed("its name cannot be the name of a file".into()));
        }
        let taken = source.take(image)?;
        let path = stash.join(format!("{at}-{place}.{}", image.extension));
        taken
            .save(&path)
            .and_then(|()| set_file_times(&path, time).map_err(std::io::Error::other))
            .map_err(|error| failed(error.into()))?;
        observer.page_passed(at, 0);
        Ok(Page {
            id: (at, place),
            name: name.into(),
            number: None,
            source: shown.as_path().into(),
            time,
            content: Content::File(File::Path(path), Arc::default()),
            trail: Vec::new(),
            done: None,
            merged: Vec::new(),
        })
    });
    pages.collect::<Result<_, _>>().map(number)
}

/// The images right in a folder. If they come from a `book`, messages name that. `counted` if the
/// observer has been told of them.
fn listed(
    (at, node): (usize, &str),
    folder: &Path,
    (book, counted): (Option<&Path>, bool),
    observer: &dyn Observer,
) -> Result<Vec<Page>, RunError> {
    let images = Source::open(folder)?.images();
    let shown = book.unwrap_or(folder);
    if images.is_empty() {
        observer.warning(&format!("there are no images in {}", shown.display()));
    }
    let written = |path: &Path| {
        let time = fs::metadata(path).and_then(|metadata| metadata.modified());
        time.unwrap_or_else(|_| SystemTime::now())
    };
    if let (Some(book), Ok(files)) = (book, fs::read_dir(folder)) {
        let files = files.filter_map(|file| Some(file.ok()?.file_name().to_string_lossy().into()));
        let mut others: Vec<String> = files
            .filter(|name| !images.iter().any(|image| image.file_name == *name))
            .collect();
        others.sort();
        if !others.is_empty() {
            observer.warning(&format!(
                "`{node}`: left out of {}, as they are no images that can be read: {}",
                book.display(),
                few(&others)
            ));
        }
    }
    if !counted {
        observer.pages_due(at, images.len());
    }
    let paths = images.iter().filter_map(|image| image.path.as_ref());
    let pages = paths.enumerate().map(|(place, path)| {
        let name = PathBuf::from(path.file_name().unwrap_or_default());
        let time = written(book.unwrap_or(path));
        let source = shown.join(&name);
        if book.is_some() {
            // What nothing changes is saved with the time of its file.
            set_file_times(path, time).map_err(|error| RunError::Page {
                node: node.to_owned(),
                page: source.clone(),
                error: error.into(),
            })?;
        }
        if !counted {
            observer.page_passed(at, 0);
        }
        Ok(Page {
            id: (at, place),
            name,
            number: None,
            source: source.into(),
            time,
            content: Content::File(File::Path(path.clone()), Arc::default()),
            trail: Vec::new(),
            done: None,
            merged: Vec::new(),
        })
    });
    pages.collect::<Result<_, _>>().map(number)
}

/// Where the save nodes save to in a run, each with its step and name.
fn saves<'a>(workflow: &'a Workflow, run: Scope) -> Vec<(usize, &'a str, SaveTarget)> {
    let steps = workflow.steps.iter().enumerate();
    steps
        .filter_map(|(at, step)| {
            let target = save_target(&step.node, run)?;
            Some((at, step.name.as_str(), target))
        })
        .collect()
}

/// Refuses a workflow with a model if there is nothing to run one, and gets a session ready for each.
fn can_infer(
    workflow: &Workflow,
    #[cfg(feature = "pgrt")] sessions: &mut crate::infer::Sessions,
) -> Result<(), RunError> {
    for step in &workflow.steps {
        if let Node::Infer(_infer) = &step.node {
            #[cfg(feature = "pgrt")]
            if !nmanga_infer::backends::get_providers().is_empty() {
                sessions.add(_infer);
                continue;
            }
            return Err(RunError::NoInference {
                node: step.name.clone(),
            });
        }
    }
    Ok(())
}

/// Runs a workflow that was checked, once for each volume of a book or for each folder
/// and archive if it is recursive. Nothing of one is saved unless all of it works, so without `force`
/// those that are there already are done, and left out.
pub fn run(
    workflow: &Workflow,
    options: &Options,
    observer: &dyn Observer,
) -> Result<Vec<Saved>, RunError> {
    #[cfg(feature = "pgrt")]
    let mut sessions = crate::infer::Sessions::default();
    can_infer(
        workflow,
        #[cfg(feature = "pgrt")]
        &mut sessions,
    )?;

    let mut runs = runs(&workflow.volumes, &workflow.folders);
    // All targets are looked at before the first volume starts.
    if !options.force {
        let (mut left, mut done, mut there) = (Vec::new(), Vec::new(), Vec::new());
        for run in runs {
            let saves = saves(workflow, run);
            let full = with_files(&saves)?;
            match run.label() {
                Some(label) if !full.is_empty() && full.len() == saves.len() => done.push(label),
                // With only some of its targets, it cannot be told whether a volume is done.
                _ => {
                    there.extend(full);
                    left.push(run);
                }
            }
        }
        if !there.is_empty() {
            return Err(RunError::NotEmpty(there));
        }
        if !done.is_empty() {
            observer.warning(&format!(
                "Saved already, so not done again: {}. Use `-f` to do them again.",
                few(&done)
            ));
        }
        runs = left;
    }
    let mut saved = Vec::new();
    for (at, run) in runs.iter().enumerate() {
        let label = run.label();
        if let Some(label) = &label {
            observer.volume_started(label, at + 1, runs.len());
        }
        let done = run_volume(
            workflow,
            *run,
            options,
            observer,
            #[cfg(feature = "pgrt")]
            &sessions,
        );
        match done {
            Ok(done) => saved.extend(done),
            Err(error) => {
                let Some(volume) = label else {
                    return Err(error);
                };
                let labels = |runs: &[Scope]| runs.iter().filter_map(|run| run.label()).collect();
                return Err(RunError::Volume {
                    volume,
                    saved: labels(&runs[..at]),
                    left: labels(&runs[at + 1..]),
                    error: Box::new(error),
                });
            }
        }
    }
    Ok(saved)
}

fn run_volume(
    workflow: &Workflow,
    run: Scope,
    options: &Options,
    observer: &dyn Observer,
    #[cfg(feature = "pgrt")] sessions: &crate::infer::Sessions,
) -> Result<Vec<Saved>, RunError> {
    let volume = run.volume();
    let staging = Staging::new(saves(workflow, run), options.force)?;
    let stash = staging.stash()?;

    let mut pages = Vec::new();
    let mut pdfs: Vec<_> = workflow.steps.iter().map(|_| None).collect();
    let mut most = 0;
    for (at, step) in workflow.steps.iter().enumerate() {
        let Some((path, _)) = step.node.source() else {
            continue;
        };
        let Some(path) = run.source(path) else {
            unreachable!("refused before the run without a book")
        };
        let node = (at, step.name.as_str());
        let cancel = &options.cancel;
        let loaded = match &step.node {
            Node::LoadPdf(settings) => {
                let open = || Pdf::open(&step.name, path, settings, observer);
                let (pdf, numbers) = work_of(at, 1, observer, open)?;
                pdfs[at] = Some(OpenPdf::new(pdf.into(), numbers.len()));
                observer.pages_due(at, numbers.len());
                most = most.max(numbers.len());
                let numbers = numbers.into_iter().enumerate();
                pages.extend(numbers.map(|page| Job::Draw(at, page)));
                continue;
            }
            Node::LoadEpub(settings) => work_of(at, 1, observer, || {
                let folder = open_epub(node, path, settings, stash.path(), cancel, observer)?;
                listed(
                    node,
                    &folder,
                    (Some(path), settings.render.is_some()),
                    observer,
                )
            }),
            Node::LoadFolder(_) if path.is_dir() => listed(node, path, (None, false), observer),
            // Also one that a recursive run has found.
            _ => work_of(at, 1, observer, || {
                unpack(node, path, stash.path(), cancel, observer)
            }),
        }?;
        if volume.is_some() && is_counted(&loaded) {
            let text = "there are no page numbers in the names, so the first page is 1";
            observer.note(&step.name, text);
        }
        most = most.max(loaded.len());
        pages.extend(loaded.into_iter().map(|page| Job::Loaded(page, at)));
    }
    let total = u32::try_from(most).unwrap_or(u32::MAX);
    for step in &workflow.steps {
        if let Node::DetectColor(_) = step.node
            && volume.is_some_and(|volume| volume.color_pages.is_some())
        {
            observer.note(&step.name, "took the color pages from the book");
        }
        if let Node::Select(Select::Pages(selection)) = &step.node {
            let beyond: Vec<String> = selection.beyond(total).map(|p| p.to_string()).collect();
            if !beyond.is_empty() {
                observer.warning(&format!(
                    "`{}`: there is no page {}, there are {total}",
                    step.name,
                    beyond.join(", ")
                ));
            }
        }
    }

    let threads = options.threads.max(1) as usize;
    let mut runner = Runner::new(
        workflow,
        run,
        options,
        observer,
        (staging, stash),
        #[cfg(feature = "pgrt")]
        sessions,
    );
    runner.pdfs = pdfs;
    runner.share = threads::share_of(pages.len().min(threads));
    runner.run(pages)
}

impl<'a> Runner<'a> {
    /// Without any PDF, and with all cores for one page.
    fn new(
        workflow: &'a Workflow,
        run: Scope<'a>,
        options: &'a Options,
        observer: &'a dyn Observer,
        (staging, stash): (Staging, TempDir),
        #[cfg(feature = "pgrt")] sessions: &'a crate::infer::Sessions,
    ) -> Self {
        let steps = &workflow.steps;
        let mut readers: Vec<Vec<Vec<usize>>> = steps
            .iter()
            .map(|step| vec![Vec::new(); step.kind.outputs.len().max(1)])
            .collect();
        for (at, step) in steps.iter().enumerate() {
            for link in &step.from {
                readers[link.step][link.output].push(at);
            }
        }
        Self {
            workflow,
            options,
            observer,
            volume: run.volume(),
            email: &workflow.email,
            busy: Default::default(),
            unchanged: steps.iter().map(|_| Mutex::default()).collect(),
            waiting: steps.iter().map(|_| Mutex::default()).collect(),
            pdfs: steps.iter().map(|_| None).collect(),
            joined: steps.iter().map(|_| Mutex::default()).collect(),
            readers,
            staging,
            stash,
            stashed: AtomicUsize::new(0),
            share: threads::share_of(1),
            shown: None,
            #[cfg(feature = "pgrt")]
            sessions,
        }
    }

    fn run(self, pages: Vec<Job>) -> Result<Vec<Saved>, RunError> {
        self.carry_all(pages)?;
        self.options.cancel.check()?;
        for (step, kept) in self.workflow.steps.iter().zip(&self.unchanged) {
            let mut kept = std::mem::take(&mut *lock(kept));
            kept.sort();
            self.tell_unchanged(&step.name, &step.node, &kept);
        }
        self.staging
            .commit(self.email, &self.options.cancel, self.observer)
    }

    fn work<T>(&self, at: usize, work: impl FnOnce() -> T) -> T {
        let is_gpu = matches!(self.workflow.steps[at].node, Node::Infer(_));
        let workers = self.busy[usize::from(is_gpu)].load(Ordering::Relaxed);
        work_of(at, workers, self.observer, work)
    }

    fn keep(&self, at: usize, page: &Page) {
        let name = page.name.display().to_string();
        lock(&self.unchanged[at]).push((page.id, name));
    }

    fn tell_unchanged(&self, name: &str, node: &Node, kept: &[Kept]) {
        let pages = kept.len();
        if pages == 0 {
            return;
        }
        let s = if pages == 1 { "" } else { "s" };
        match node {
            Node::Optimize { .. } => self.observer.warning(&format!(
                "`{name}`: did not optimize {pages} page{s}, only PNG and JPEG can be"
            )),
            Node::Posterize {
                bits,
                min_score,
                banding,
                ..
            } => {
                let why = match (bits, min_score.is_some(), banding.is_some()) {
                    (Bits::Fixed(_), _, true) | (Bits::Auto(_), _, true) => {
                        "that would band or look too different"
                    }
                    (Bits::Fixed(_), _, false) => "that would look too different",
                    (Bits::Auto(_), false, false) => "with too many shades for 4 bits",
                    (Bits::Auto(_), true, false) => {
                        "with too many shades for 4 bits, or that would look too different"
                    }
                };
                self.observer
                    .note(name, &format!("kept {pages} page{s} {why}"));
            }
            Node::Tag => self.observer.warning(&format!(
                "`{name}`: did not tag {pages} page{s}, only JPEG, PNG, WebP, TIFF, AVIF and \
                 JPEG XL can be"
            )),
            Node::Rename => {
                let names: Vec<String> = kept.iter().map(|(_, name)| name.clone()).collect();
                self.observer.warning(&format!(
                    "`{name}`: {pages} page{s} not in any chapter, so not renamed: {}",
                    few(&names)
                ));
            }
            _ => self
                .observer
                .note(name, &format!("did not level {pages} page{s}")),
        }
    }

    /// Does all jobs, and those that come out of them.
    fn carry_all(&self, jobs: Vec<Job>) -> Result<(), RunError> {
        let workers = jobs.len().clamp(1, self.options.threads.max(1) as usize);
        let is_run = self.shown.is_none();
        let mut steps = self.workflow.steps.iter();
        let has_gpu = is_run && steps.any(|step| matches!(step.node, Node::Infer(_)));
        let schedule = Schedule::new(self.workflow, &self.readers, is_run);
        schedule.start(jobs);
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| self.do_jobs(&schedule, Lane::Cpu));
            }
            for _ in 0..if has_gpu { GPU_WORKERS } else { 0 } {
                scope.spawn(|| self.do_jobs(&schedule, Lane::Gpu(0)));
            }
        });
        self.options.cancel.check()?;
        schedule.end()
    }

    fn do_jobs(&self, schedule: &Schedule, mut lane: Lane) {
        threads::limit(self.share);
        let busy = &self.busy[usize::from(matches!(lane, Lane::Gpu(_)))];
        while let Some((job, running)) = schedule.take(&mut lane, &self.options.cancel) {
            busy.fetch_add(1, Ordering::Relaxed);
            let mut id = job.id();
            if let Err(error) = self.carry(schedule, job, &lane, &mut id) {
                schedule.fail(id, error);
            }
            busy.fetch_sub(1, Ordering::Relaxed);
            drop(running);
        }
    }

    /// Does a job, and carries its page on until it is saved, waits, or something else comes first.
    /// `id` is the page it is at.
    fn carry(
        &self,
        schedule: &Schedule,
        job: Job,
        lane: &Lane,
        id: &mut (usize, usize),
    ) -> Result<(), RunError> {
        let at = job.step();
        let is_leaving = !matches!(job, Job::Enter(..));
        // Those that this worker still has to look at, the last one first.
        let mut pages = match job {
            Job::Loaded(page, at) => self.send(at, 0, page),
            Job::Draw(at, page) => self.emit(at, 0, self.draw(at, page)?),
            Job::Emit(page, at) => self.emit(at, 0, page),
            Job::Level(page, at, levels) => self.emit(at, 0, self.level(at, page, levels)?),
            Job::Join(pages, at, order) => self.emit(at, 0, self.join(at, pages, order)?),
            Job::Enter(page, at) if matches!(lane, Lane::Gpu(_)) => {
                let next = self.enter(at, page)?;
                schedule.passed(at, &next);
                next
            }
            Job::Enter(page, at) => vec![(at, page)],
            Job::Resolve(at) => {
                let jobs = self.resolve(at)?;
                self.observer.pages_due(at, jobs.len());
                schedule.resolved(at, jobs);
                return Ok(());
            }
        };
        if is_leaving {
            schedule.left(at, &pages);
        }
        pages.reverse();
        while let Some((at, page)) = pages.pop() {
            *id = page.id;
            self.options.cancel.check()?;
            let Some((at, page)) = self.put_off(schedule, lane, at, page)? else {
                continue;
            };
            let next = self.enter(at, page)?;
            schedule.passed(at, &next);
            pages.extend(next.into_iter().rev());
        }
        Ok(())
    }

    /// Leaves a page to others if that is better, and gives it back if not.
    fn put_off(
        &self,
        schedule: &Schedule,
        lane: &Lane,
        at: usize,
        mut page: Page,
    ) -> Result<Option<(usize, Page)>, RunError> {
        // To look at a page, everything is done here.
        if self.shown.is_some() {
            return Ok(Some((at, page)));
        }
        let source = page.source.clone();
        let failed = |error| self.failed(at, &source, error);
        if matches!(self.workflow.steps[at].node, Node::Infer(_)) {
            // The model takes what a PNG does not hold.
            // shortcut: these stay in memory, stash them as TIFF if someone has a whole volume.
            self.put_away(&mut page, codec::fits_png).map_err(failed)?;
            schedule.push_gpu(at, page);
            return Ok(None);
        }
        // The GPU is to go on, but not to fill the memory with what comes out of it.
        if matches!(lane, Lane::Gpu(_)) && schedule.in_memory() < self.options.threads as usize {
            schedule.push(at, page);
            return Ok(None);
        }
        if schedule.has_better_than(at, &page) {
            // What is saved must not depend on who was busy.
            self.put_away(&mut page, codec::is_same_as_png)
                .map_err(failed)?;
            if !page.is_in_memory() {
                schedule.push(at, page);
                return Ok(None);
            }
        }
        Ok(Some((at, page)))
    }

    /// Draws a page of a PDF.
    fn draw(&self, at: usize, (place, number): (usize, u32)) -> Result<Page, RunError> {
        let Some(OpenPdf { pdf, left }) = &self.pdfs[at] else {
            unreachable!("only a step with a PDF has such pages")
        };
        let Some(open) = lock(pdf).clone() else {
            unreachable!("it is closed after its last page")
        };
        let drawn = self.work(at, || open.draw(number)).map_err(|error| {
            let page = open.path.join(format!("page {number}"));
            self.failed(at, &page, error.into())
        })?;
        let (page, name) = drawn;
        let (width, height) = page.size;
        self.observer
            .pixels_done(at, u64::from(width) * u64::from(height), None);
        let page = Page {
            id: (at, place),
            source: open.path.join(&name).into(),
            number: plain_number(Path::new(&name)).map(number_text),
            name: name.into(),
            time: open.time,
            content: Content::File(File::Bytes(page.data.into()), Arc::default()),
            trail: Vec::new(),
            done: None,
            merged: Vec::new(),
        };
        if self.shown.is_none() && left.fetch_sub(1, Ordering::AcqRel) == 1 {
            let name = &self.workflow.steps[at].name;
            for problem in open.problems() {
                self.observer.warning(&format!("`{name}`: {problem}"));
            }
            lock(pdf).take();
        }
        Ok(page)
    }

    /// Sends a page out of an output, to every node that reads it.
    fn emit(&self, at: usize, output: usize, page: Page) -> Vec<(usize, Page)> {
        self.observer.page_passed(at, output);
        self.send(at, output, page)
    }

    fn send(&self, at: usize, output: usize, mut page: Page) -> Vec<(usize, Page)> {
        page.trail.push((at, output));
        self.show_loaded(at, &page);
        let Some((&last, others)) = self.readers[at][output].split_last() else {
            return Vec::new();
        };
        let mut next: Vec<(usize, Page)> = others.iter().map(|&at| (at, page.clone())).collect();
        next.push((last, page));
        next
    }

    /// A page arrives at a node. Gives where it goes from there.
    fn enter(&self, at: usize, page: Page) -> Result<Vec<(usize, Page)>, RunError> {
        let left = self.work(at, || match &self.shown {
            Some(shown) => self.visit_shown(at, page, shown),
            None => self.visit(at, page),
        })?;
        Ok(left.map_or_else(Vec::new, |(page, output)| self.emit(at, output, page)))
    }

    /// The page as it leaves, and the output it leaves through. `None` if it stays here.
    fn visit(&self, at: usize, mut page: Page) -> Result<Option<(Page, usize)>, RunError> {
        let step = &self.workflow.steps[at];
        let output = match &step.node {
            Node::Join => {
                self.arrive(at, &page)?;
                0
            }
            Node::SaveFolder(_) | Node::SaveArchive { .. } => {
                // The checks only let files into a node that saves.
                let Content::File(file, _) = &page.content else {
                    unreachable!("pixels reached a save node")
                };
                self.staging.add(at, &page.name, &page.source, file)?;
                self.observer.page_passed(at, 0);
                return Ok(None);
            }
            node if needs_all(node) => {
                let source = page.source.clone();
                return self
                    .wait(at, page)
                    .map(|()| None)
                    .map_err(|error| self.failed(at, &source, error));
            }
            _ => self
                .process(at, &mut page)
                .map_err(|error| self.failed(at, &page.source, error))?,
        };
        self.tell_pixels(at, &mut page);
        Ok(Some((page, output)))
    }

    fn tell_pixels(&self, at: usize, page: &mut Page) {
        if let Some((pixels, gpu)) = page.done.take() {
            self.observer.pixels_done(at, pixels, gpu);
        }
    }

    fn failed(&self, at: usize, page: &Path, error: Box<dyn Error + Send + Sync>) -> RunError {
        RunError::Page {
            node: self.workflow.steps[at].name.clone(),
            page: page.to_path_buf(),
            error,
        }
    }

    /// Refuses a page that a `join` has had already.
    fn arrive(&self, at: usize, page: &Page) -> Result<(), RunError> {
        let mut joined = lock(&self.joined[at]);
        let mut ids = std::iter::once(&page.id).chain(&page.merged);
        let Some(first) = ids.find_map(|&id| joined.insert(id, page.trail.clone())) else {
            return Ok(());
        };
        let node = &self.workflow.steps[at].name;
        let way = |trail: &[(usize, usize)]| {
            let mut names: Vec<String> = trail
                .iter()
                .map(|&(step, output)| self.workflow.link_name(crate::graph::Link { step, output }))
                .collect();
            names.push(node.clone());
            names.join(" > ")
        };
        Err(RunError::Twice {
            node: node.clone(),
            page: page.source.to_path_buf(),
            first: way(&first),
            second: way(&page.trail),
        })
    }

    /// What a node does with one page, and the output it leaves through.
    fn process(&self, at: usize, page: &mut Page) -> Result<usize, Box<dyn Error + Send + Sync>> {
        match &self.workflow.steps[at].node {
            Node::DetectColor(model) => {
                let listed = self.volume.and_then(|volume| volume.color_pages.as_ref());
                let color = match listed {
                    Some(listed) => {
                        let found = page.numbered()?;
                        let last = found.last.unwrap_or(found.first);
                        listed.range(found.first..=last).next().is_some()
                    }
                    None => color::detect(&page.work_on()?, Some(model))?.0,
                };
                return Ok(usize::from(!color));
            }
            Node::Select(select) => {
                let matches = match select {
                    Select::Pages(pages) => {
                        let number = u32::try_from(page.id.1 + 1)?;
                        pages.contains(number)
                    }
                    Select::Format(format) => page.name.extension().is_some_and(|extension| {
                        format_of(&extension.to_string_lossy().to_ascii_lowercase()) == *format
                    }),
                    Select::Size { width, height } => {
                        let size = page.image()?.size();
                        (width.0..=width.1).contains(&size.0)
                            && (height.0..=height.1).contains(&size.1)
                    }
                };
                return Ok(usize::from(!matches));
            }
            #[cfg(feature = "pgrt")]
            Node::Infer(infer) => {
                let image = page.work_on()?;
                let (made, gpu) = self.sessions.run(
                    &self.workflow.steps[at].name,
                    infer,
                    self.options.cache_dir.as_ref(),
                    &image,
                    &self.options.cancel,
                    self.observer,
                )?;
                page.done = Some((pixels(&image), Some(gpu)));
                page.changed(made);
            }
            Node::Autolevel(autolevel) => {
                let peaks = levels::measure(&page.image()?, &autolevel.peaks)?;
                let (_, levels) = levels::of_pages(&[peaks], autolevel.offset, None);
                self.leveled(at, page, autolevel, levels.into_iter().flatten().next())?;
            }
            Node::Rescale { kernel, target } => {
                let image = page.work_on()?;
                page.changed(resize(&image, *target, kernel)?);
            }
            Node::Posterize {
                bits,
                method,
                min_score,
                banding,
            } => {
                let image = page.work_on()?;
                let made = match (bits, banding) {
                    (Bits::Auto(_), Some(limits)) => {
                        match posterize::auto_bits(&image, 4..=4, *method, *limits)? {
                            posterize::AutoPosterize::Lossless { image, .. }
                            | posterize::AutoPosterize::Posterized { image, .. } => image,
                            posterize::AutoPosterize::Skipped(_) => {
                                self.keep(at, page);
                                return Ok(0);
                            }
                        }
                    }
                    (Bits::Fixed(bits), Some(limits)) => {
                        let (made, _) =
                            posterize::by_bits_checked(&image, *bits, *method, *limits)?;
                        let Some(made) = made else {
                            self.keep(at, page);
                            return Ok(0);
                        };
                        made
                    }
                    (Bits::Fixed(bits), None) => posterize::by_bits(&image, *bits, *method)?,
                    (Bits::Auto(threshold), None) => {
                        let shades = posterize::shades(&image, *threshold)?.len();
                        let bits = posterize::bits_for(shades);
                        // With 8 bits nothing is gained, and without a shade nothing is known.
                        if shades == 0 || bits == 8 {
                            self.keep(at, page);
                            return Ok(0);
                        }
                        posterize::by_bits(&image, bits, *method)?
                    }
                };
                match min_score {
                    Some(least) if posterize::similarity(&image, &made)? < *least => {
                        self.keep(at, page);
                    }
                    _ => page.changed(made),
                }
            }
            Node::Optimize { aggressive, level } => {
                let Content::File(file, _) = &page.content else {
                    unreachable!("pixels reached `optimize`")
                };
                let Some(kind) = Optimizable::of(&page.name) else {
                    self.keep(at, page);
                    return Ok(0);
                };
                let data = file.read()?;
                let before = data.len();
                // Only reads the header, for the speed. Without it the file can still get smaller.
                let _ = page.work_on();
                let best = optimize(data, kind, *aggressive, *level)?;
                if best.len() < before {
                    page.encoded(best);
                }
            }
            Node::Level {
                levels,
                keep_colorspace,
            } => {
                let made = levels::level(&page.work_on()?, Some(*levels), *keep_colorspace)?;
                page.changed(made);
            }
            Node::Rename => {
                let Some(volume) = self.volume else {
                    unreachable!("refused before the run without a book")
                };
                let found = page.numbered()?;
                let release = volume.release();
                let numbers: Vec<Number> = volume.chapters.iter().map(|c| c.number).collect();
                let Some(name) = release.volume_page(
                    &volume.chapters,
                    &numbers,
                    &volume.page_names,
                    volume.named_number(),
                    found,
                ) else {
                    self.keep(at, page);
                    return Ok(0);
                };
                // The height the page has now.
                let height = || page.image().map(|image| image.height() as usize);
                let image_quality =
                    quality_suffix(volume.quality, &volume.quality_mapping, height)?;
                let stem = format_daiz_like_filename(&ImageName {
                    image_quality,
                    ..name
                });
                page.name = renamed(&page.name, &stem).1;
            }
            Node::Tag => {
                let (Content::File(file, _), Some(volume)) = (&page.content, self.volume) else {
                    unreachable!("pixels or no book reached `tag`")
                };
                if !can_tag(&page.name) {
                    self.keep(at, page);
                    return Ok(0);
                }
                let title = volume.archive_title();
                let tagged = tag_bytes(&page.name, &file.read()?, &title, self.email, page.time)?;
                page.encoded(tagged);
            }
            Node::EncodePng { pack_gray } => {
                let image = page.work_on()?;
                let data = if *pack_gray {
                    codec::encode_png_packed(&image)?
                } else {
                    codec::encode_png(&image)?
                };
                page.encoded(data);
                page.name.set_extension("png");
            }
            Node::EncodeJpeg { quality, search } => {
                let data = codec::encode_jpeg(&page.work_on()?, *quality, *search)?;
                page.encoded(data);
                page.name.set_extension("jpg");
            }
            Node::EncodeJxl { target, effort } => {
                let data = codec::encode_jxl(&page.work_on()?, *target, *effort, self.share)?;
                page.encoded(data);
                page.name.set_extension("jxl");
            }
            _ => unreachable!("handled by the caller, or refused before the run"),
        }
        Ok(0)
    }

    /// Keeps a page as a file until the others are there, with what its node needs to know.
    fn wait(&self, at: usize, mut page: Page) -> Result<(), Box<dyn Error + Send + Sync>> {
        let mut found = match &self.workflow.steps[at].node {
            Node::Autolevel(autolevel) => {
                Found::Peaks(levels::measure(&page.image()?, &autolevel.peaks)?)
            }
            Node::JoinSpreads(join)
                if join.detect.is_some()
                    && self.listed_spreads().is_none()
                    && page.found().is_some_and(|found| found.last.is_none()) =>
            {
                Found::Edges(Box::new(spreads::features(&page.image()?)?))
            }
            _ => Found::Nothing,
        };
        self.put_away(&mut page, |_| true)?;
        // It is a file now, so its size can be read without decoding it.
        if let (
            Node::Shiftname {
                spreads_aware: true,
                ..
            },
            Content::File(File::Path(path), _),
        ) = (&self.workflow.steps[at].node, &page.content)
        {
            found = Found::Size(image_size(path)?);
        }
        lock(&self.waiting[at]).push(Waiting { page, found });
        Ok(())
    }

    /// Makes a file of a page, so that it takes no memory. One that does not fit stays as it is.
    fn put_away(
        &self,
        page: &mut Page,
        fits: impl Fn(&Image) -> bool,
    ) -> Result<(), Box<dyn Error + Send + Sync>> {
        let file = match &page.content {
            Content::File(File::Path(path), _) => File::Path(path.clone()),
            Content::File(File::Bytes(data), _) => {
                self.stash(data, page.name.extension().unwrap_or_default())?
            }
            Content::Pixels(image) if !fits(image) => return Ok(()),
            // PNG keeps the depth, the profile and the Exif.
            // shortcut: PNG holds no CMYK, float samples become 8 bits, and 10 or 12 bits become
            // 16. Only what `rescale` makes of such a file comes here like that.
            Content::Pixels(image) => {
                self.stash(&codec::encode_png_fast(image)?, "png".as_ref())?
            }
        };
        page.content = Content::File(file, Arc::default());
        Ok(())
    }

    fn listed_spreads(&self) -> Option<&Vec<Vec<u32>>> {
        self.volume.and_then(|volume| volume.spreads.as_ref())
    }

    fn stash(&self, data: &[u8], extension: &std::ffi::OsStr) -> io::Result<File> {
        let number = self.stashed.fetch_add(1, Ordering::Relaxed);
        let path = self.stash.path().join(number.to_string());
        let path = path.with_extension(extension);
        fs::write(&path, data)?;
        Ok(File::Path(path))
    }

    /// What becomes of the pages that waited, now that all are there.
    fn resolve(&self, at: usize) -> Result<Vec<Job>, RunError> {
        let mut waiting = std::mem::take(&mut *lock(&self.waiting[at]));
        waiting.sort_by_key(|waiting| waiting.page.id);
        let step = &self.workflow.steps[at];
        match &step.node {
            Node::Autolevel(autolevel) => Ok(self.work(at, || self.levels(at, autolevel, waiting))),
            Node::JoinSpreads(join) => self.work(at, || self.pairs(at, join, waiting)),
            Node::Shiftname {
                start,
                head,
                spreads_aware,
            } => {
                let counts = if *spreads_aware {
                    let sizes = waiting.iter().filter_map(|waiting| match waiting.found {
                        Found::Size(size) => Some(size),
                        _ => None,
                    });
                    page_counts(&sizes.collect::<Vec<_>>())
                } else {
                    vec![1; waiting.len()]
                };
                let stems = shift_stems(head, *start, &counts);
                let pages = waiting.into_iter().zip(stems);
                Ok(pages
                    .map(|(Waiting { mut page, .. }, stem)| {
                        page.name = renamed(&page.name, &stem).1;
                        Job::Emit(page, at)
                    })
                    .collect())
            }
            Node::Confirm(text) => {
                self.options.cancel.check()?;
                let reason = match self.observer.confirm(&step.name, text) {
                    Ok(true) => {
                        let pages = waiting.into_iter();
                        return Ok(pages.map(|waiting| Job::Emit(waiting.page, at)).collect());
                    }
                    // Ctrl+C while the question was asked is not an answer.
                    Ok(false) if self.options.cancel.is_cancelled() => return Err(Cancelled.into()),
                    Ok(false) => "the answer was no".into(),
                    Err(reason) => reason,
                };
                Err(RunError::Stopped {
                    node: step.name.clone(),
                    reason,
                })
            }
            _ => unreachable!("no other node has pages that wait"),
        }
    }

    fn levels(&self, at: usize, autolevel: &Autolevel, waiting: Vec<Waiting>) -> Vec<Job> {
        let peaks: Vec<PagePeaks> = waiting
            .iter()
            .filter_map(|waiting| match waiting.found {
                Found::Peaks(peaks) => Some(peaks),
                _ => None,
            })
            .collect();
        let (shared, levels) = levels::of_pages(&peaks, autolevel.offset, autolevel.tolerance);
        if let Some(black) = shared {
            let node = &self.workflow.steps[at].name;
            self.observer.note(
                node,
                &format!("most pages have a black of {black}, used for those without a usable one"),
            );
        }
        waiting
            .into_iter()
            .zip(levels)
            .map(|(waiting, levels)| Job::Level(waiting.page, at, levels))
            .collect()
    }

    /// Finds the pages of each spread. The other pages go on as they are.
    fn pairs(
        &self,
        at: usize,
        join: &JoinSpreads,
        waiting: Vec<Waiting>,
    ) -> Result<Vec<Job>, RunError> {
        let node = &self.workflow.steps[at].name;
        let failed = |text: String| RunError::Node {
            node: node.clone(),
            text,
        };
        // The pages with each number, leaving out what is joined already.
        let mut numbers: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        let mut unnamed = Vec::new();
        for (index, Waiting { page, .. }) in waiting.iter().enumerate() {
            match page.found() {
                Some(found) if found.last.is_none() => {
                    numbers.entry(found.first).or_default().push(index);
                }
                Some(_) => {}
                None => unnamed.push(page.name.display().to_string()),
            }
        }
        if !unnamed.is_empty() {
            self.observer.warning(&format!(
                "`{node}`: there is no page number in the name of {}",
                few(&unnamed)
            ));
        }
        let is_skipped = |page| join.skip.as_ref().is_some_and(|skip| skip.contains(page));
        let usual = match join.reverse {
            true => Order::RightToLeft,
            false => Order::LeftToRight,
        };
        let as_given = |pages: &Vec<u32>| (pages.clone(), usual);
        let spreads: Vec<(Vec<u32>, Order)> = match self.listed_spreads() {
            Some(listed) => listed.iter().map(as_given).collect(),
            None if join.detect.is_none() && !join.spreads.is_empty() => {
                join.spreads.iter().map(as_given).collect()
            }
            None if let Some(options) = &join.detect => {
                let entries: Vec<PageFeatures> = numbers
                    .iter()
                    .filter_map(|(&number, pages)| match (&pages[..], pages.first()) {
                        ([_], Some(&index)) => match &waiting[index].found {
                            Found::Edges(features) => Some(PageFeatures {
                                number: number.into(),
                                features: (!is_skipped(number)).then(|| (**features).clone()),
                            }),
                            _ => None,
                        },
                        _ => {
                            self.observer.warning(&format!(
                                "`{node}`: page {number} has more than one image, so it is in no \
                                 spread"
                            ));
                            None
                        }
                    })
                    .collect();
                let found = detect(&entries, options, join.both_orders)
                    .map_err(|error| failed(format!("cannot detect the spreads: {error}")))?;
                let scores: Vec<String> = found
                    .iter()
                    .filter_map(|spread| scores(spread, join.both_orders))
                    .collect();
                let names: Vec<String> = found
                    .iter()
                    .map(|spread| format!("{}-{}", spread.first, spread.second))
                    .collect();
                let mut found: Vec<(Vec<u32>, Order)> = found
                    .iter()
                    .filter_map(|spread| {
                        let first = u32::try_from(spread.first).ok()?;
                        let pages = vec![first, u32::try_from(spread.second).ok()?];
                        Some((pages, order_of(spread)))
                    })
                    .collect();
                self.observer.note(
                    node,
                    &match names[..] {
                        [] => "detected no spreads".into(),
                        _ => format!("detected the spreads {}", names.join(", ")),
                    },
                );
                if !scores.is_empty() {
                    self.observer
                        .note(node, &format!("their scores: {}", scores.join("; ")));
                }
                found.extend(join.spreads.iter().map(as_given));
                found.sort_unstable_by(|(one, _), (other, _)| one.cmp(other));
                found
            }
            None => {
                self.observer.warning(&format!(
                    "`{node}`: the book lists no `spreads` for this volume, so none were joined"
                ));
                Vec::new()
            }
        };

        let mut problems = Vec::new();
        for &number in spreads.iter().flat_map(|(pages, _)| pages) {
            match numbers.get(&number).map(Vec::as_slice) {
                Some([_]) => {}
                None | Some([]) => problems.push(format!("there is no page {number}")),
                Some(pages) => {
                    let names: Vec<String> = pages
                        .iter()
                        .map(|&index| waiting[index].page.name.display().to_string())
                        .collect();
                    problems.push(format!(
                        "page {number} has more than one image: {}",
                        few(&names)
                    ));
                }
            }
        }
        if !problems.is_empty() {
            return Err(failed(problems.join("\n")));
        }
        let mut pages: Vec<Option<Page>> = waiting.into_iter().map(|w| Some(w.page)).collect();
        let mut jobs: Vec<Job> = spreads
            .iter()
            .map(|(spread, order)| {
                let taken = spread
                    .iter()
                    .filter_map(|number| pages[numbers[number][0]].take())
                    .collect();
                Job::Join(taken, at, *order)
            })
            .collect();
        jobs.extend(pages.into_iter().flatten().map(|page| Job::Emit(page, at)));
        Ok(jobs)
    }

    /// Makes one page of a spread, which takes the place of its first page.
    fn join(&self, at: usize, mut pages: Vec<Page>, order: Order) -> Result<Page, RunError> {
        let Node::JoinSpreads(join) = &self.workflow.steps[at].node else {
            unreachable!("only `join_spreads` joins")
        };
        let source = pages[0].source.clone();
        let made = || -> Result<(Image, PathBuf, String), Box<dyn Error + Send + Sync>> {
            let mut images = pages
                .iter()
                .map(Page::image)
                .collect::<Result<Vec<_>, _>>()?;
            if order == Order::RightToLeft {
                images.reverse();
            }
            let jpeg = pages.iter().all(|page| {
                page.name.extension().is_some_and(|extension| {
                    extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg")
                })
            });
            let (Some(first), Some(last)) = (
                pages.first().and_then(Page::found),
                pages.last().and_then(Page::found),
            ) else {
                unreachable!("the pages were found by their numbers")
            };
            let extension = if jpeg { "jpg" } else { "png" };
            let number = PageSpan {
                first: first.first,
                last: Some(last.first),
            };
            let name = match page_of(&pages[0].name) {
                Some(first) => first.joined(last.first),
                // It stays in order with the names of the others, such as `i_0004-0005`.
                None => {
                    let stem = pages[0].name.file_stem().unwrap_or_default();
                    let stem = stem.to_string_lossy();
                    let digits =
                        stem.len() - stem.trim_end_matches(|c: char| c.is_ascii_digit()).len();
                    format!("{stem}-{:0width$}", last.first, width = digits.max(3))
                }
            };
            let name = format!("{name}.{extension}").into();
            Ok((spreads::join(&images, join.gap)?, name, number_text(number)))
        };
        let (image, name, number) = self
            .work(at, made)
            .map_err(|error| self.failed(at, &source, error))?;
        let mut page = pages.remove(0);
        for other in pages {
            page.merged.push(other.id);
            page.merged.extend(other.merged);
        }
        page.name = name;
        page.number = Some(number);
        self.observer.pixels_done(at, pixels(&image), None);
        page.changed(image);
        Ok(page)
    }

    fn level(&self, at: usize, mut page: Page, levels: Option<Levels>) -> Result<Page, RunError> {
        let Node::Autolevel(autolevel) = &self.workflow.steps[at].node else {
            unreachable!("only `autolevel` has pages that wait")
        };
        self.work(at, || self.leveled(at, &mut page, autolevel, levels))
            .map_err(|error| self.failed(at, &page.source, error.into()))?;
        self.tell_pixels(at, &mut page);
        Ok(page)
    }

    fn leveled(
        &self,
        at: usize,
        page: &mut Page,
        autolevel: &Autolevel,
        levels: Option<Levels>,
    ) -> Result<(), ImageError> {
        if levels.is_none() {
            self.keep(at, page);
        }
        if levels.is_some() || autolevel.force_gray {
            let image = page.work_on()?;
            page.changed(levels::level(&image, levels, autolevel.keep_colorspace)?);
        }
        Ok(())
    }
}

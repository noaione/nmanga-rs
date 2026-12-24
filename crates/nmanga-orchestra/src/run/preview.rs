//! What a workflow makes of one page, to look at. Nothing is saved.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use nmanga_ebook::epub::RenderOptions;
use nmanga_image::codec::{Image, ImageError};
use nmanga_image::levels;
use tempfile::TempDir;

use super::{Content, File, Job, Observer, Options, Page, RunError, Runner, can_infer};
use super::{listed, lock, needs_all, unpack};
use crate::graph::{Workflow, runs};
use crate::nodes::Node;
use crate::open::{Pdf, open_epub};
use crate::save::Staging;

/// A page on its way.
pub struct Picture(Content);

impl Picture {
    pub fn image(&self) -> Result<Image, ImageError> {
        match &self.0 {
            Content::Pixels(image) => Ok((**image).clone()),
            Content::File(file, decoded) => {
                decoded.get().map_or_else(|| file.open(), |i| Ok(i.clone()))
            }
        }
    }

    /// How large its file is. `None` if there is none, as its pixels were changed.
    pub fn file_size(&self) -> Option<u64> {
        match &self.0 {
            Content::Pixels(_) => None,
            Content::File(File::Bytes(data), _) => Some(data.len() as u64),
            Content::File(File::Path(path), _) => Some(fs::metadata(path).ok()?.len()),
        }
    }
}

/// What one node made of the page.
pub struct Shown {
    /// The place of the node among the steps.
    pub step: usize,
    /// The output that the page left through, if there are several.
    pub output: Option<&'static str>,
    /// The name that the page has then.
    pub name: PathBuf,
    pub before: Picture,
    pub after: Picture,
}

pub struct Preview {
    /// How many pages there are to pick from.
    pub pages: usize,
    /// The nodes that the page came to, in that order. The first one loads it. Empty if there are no pages.
    pub shown: Vec<Shown>,
}

/// The pages of an archive or an EPUB, which take a while to get.
struct Unpacked {
    step: usize,
    path: PathBuf,
    time: Option<SystemTime>,
    render: Option<RenderOptions>,
    pages: Vec<Page>,
    /// Has the files of the pages.
    _stash: TempDir,
}

/// Shows single pages, and keeps what takes a while to open for the next one.
#[derive(Default)]
pub struct Previewer {
    unpacked: Vec<Unpacked>,
    #[cfg(feature = "pgrt")]
    sessions: crate::infer::Sessions,
}

fn temp_folder() -> Result<TempDir, RunError> {
    Staging::new(Vec::new(), false)?.stash()
}

impl Previewer {
    /// Takes the page at `place`, or the last one, through a workflow that was checked. With a book or
    /// several folders it is one of the first of them.
    pub fn show(
        &mut self,
        workflow: &Workflow,
        place: usize,
        options: &Options,
        observer: &dyn Observer,
    ) -> Result<Preview, RunError> {
        can_infer(
            workflow,
            #[cfg(feature = "pgrt")]
            &mut self.sessions,
        )?;
        let run = runs(&workflow.volumes, &workflow.folders)[0];
        let mut pdfs: Vec<Option<Pdf>> = workflow.steps.iter().map(|_| None).collect();
        let mut pages = Vec::new();
        let mut used = Vec::new();
        for (at, step) in workflow.steps.iter().enumerate() {
            let Some((path, _)) = step.node.source() else {
                continue;
            };
            let Some(path) = run.source(path) else {
                unreachable!("refused before without a book")
            };
            match &step.node {
                Node::LoadFolder(_) => {
                    let found = listed((at, &step.name), path, (None, false), observer)?;
                    pages.extend(found.into_iter().map(|page| Job::Loaded(page, at)));
                }
                // shortcut: it is opened again for each page, keep it if a large one takes long.
                Node::LoadPdf(settings) => {
                    let (pdf, numbers) = Pdf::open(&step.name, path, settings, observer)?;
                    pdfs[at] = Some(pdf);
                    let numbers = numbers.into_iter().enumerate();
                    pages.extend(numbers.map(|page| Job::Draw(at, page)));
                }
                node => {
                    let found = self.unpacked((at, &step.name), node, path, options, observer)?;
                    pages.extend(found.pages.iter().map(|page| Job::Loaded(page.clone(), at)));
                    used.push(at);
                }
            }
        }
        // What the workflow no longer has can be large.
        self.unpacked.retain(|files| used.contains(&files.step));

        let count = pages.len();
        let mut runner = Runner::new(
            workflow,
            run,
            options,
            observer,
            (Staging::new(Vec::new(), false)?, temp_folder()?),
            #[cfg(feature = "pgrt")]
            &self.sessions,
        );
        runner.pdfs = pdfs;
        runner.shown = Some(Mutex::default());
        if let Some(last) = count.checked_sub(1) {
            runner.round(vec![pages.swap_remove(place.min(last))])?;
        }
        let shown = runner.shown.map(|shown| std::mem::take(&mut *lock(&shown)));
        Ok(Preview {
            pages: count,
            shown: shown.unwrap_or_default(),
        })
    }

    fn unpacked(
        &mut self,
        (at, name): (usize, &str),
        node: &Node,
        path: &Path,
        options: &Options,
        observer: &dyn Observer,
    ) -> Result<&Unpacked, RunError> {
        let time = fs::metadata(path).and_then(|metadata| metadata.modified());
        let time = time.ok();
        let render = match node {
            Node::LoadEpub(settings) => settings.render,
            _ => None,
        };
        let is_same = |files: &Unpacked| {
            files.step == at && files.path == path && files.time == time && files.render == render
        };
        if let Some(found) = self.unpacked.iter().position(is_same) {
            return Ok(&self.unpacked[found]);
        }
        self.unpacked.retain(|files| files.step != at);
        let stash = temp_folder()?;
        let pages = match node {
            Node::LoadEpub(settings) => {
                let (folder, cancel) = (stash.path(), &options.cancel);
                let folder = open_epub((at, name), path, settings, folder, cancel, observer)?;
                listed((at, name), &folder, (Some(path), true), observer)?
            }
            _ => unpack((at, name), path, stash.path(), &options.cancel, observer)?,
        };
        self.unpacked.push(Unpacked {
            step: at,
            path: path.to_path_buf(),
            time,
            render,
            pages,
            _stash: stash,
        });
        Ok(&self.unpacked[self.unpacked.len() - 1])
    }
}

impl Runner<'_> {
    /// Notes the page as it was loaded, if this step loads and the pages are looked at.
    pub(super) fn show_loaded(&self, at: usize, page: &Page) {
        if let Some(shown) = &self.shown
            && self.workflow.steps[at].from.is_empty()
        {
            lock(shown).push(Shown {
                step: at,
                output: None,
                name: page.name.clone(),
                before: Picture(page.content.clone()),
                after: Picture(page.content.clone()),
            });
        }
    }

    /// What a node does with the page if there are no others, and nothing is to be saved.
    pub(super) fn visit_shown(
        &self,
        at: usize,
        mut page: Page,
        shown: &Mutex<Vec<Shown>>,
    ) -> Result<Option<(Page, usize)>, RunError> {
        let step = &self.workflow.steps[at];
        let before = Picture(page.content.clone());
        let note = |text: &str| self.observer.note(&step.name, text);
        let left = match &step.node {
            Node::SaveFolder(_) | Node::SaveArchive { .. } => {
                lock(shown).push(Shown {
                    step: at,
                    output: None,
                    name: page.name,
                    before,
                    after: Picture(page.content),
                });
                return Ok(None);
            }
            // shortcut: the black of the book is not known, measure all pages if that is missed.
            Node::Autolevel(autolevel) if autolevel.tolerance.is_some() => {
                note("goes by this page alone here, a run compares it with the others");
                let source = page.source.clone();
                let failed = |error: ImageError| self.failed(at, &source, error.into());
                let image = page.image().map_err(failed)?;
                let peaks = levels::measure(&image, &autolevel.peaks).map_err(failed)?;
                let (_, found) = levels::of_pages(&[peaks], autolevel.offset, autolevel.tolerance);
                let found = found.into_iter().flatten().next();
                self.leveled(at, &mut page, autolevel, found)
                    .map_err(failed)?;
                (page, 0)
            }
            Node::Infer(_) => {
                let output = self
                    .process(at, &mut page)
                    .map_err(|error| self.failed(at, &page.source, error))?;
                (page, output)
            }
            node if needs_all(node) => {
                match node {
                    Node::JoinSpreads { .. } => note("does not join pages here"),
                    Node::Shiftname { .. } => note("does not change the name here"),
                    _ => {}
                }
                (page, 0)
            }
            _ => match self.visit(at, page)? {
                Some(left) => left,
                None => return Ok(None),
            },
        };
        lock(shown).push(Shown {
            step: at,
            output: step.kind.outputs.get(left.1).copied(),
            name: left.0.name.clone(),
            before,
            after: Picture(left.0.content.clone()),
        });
        Ok(Some(left))
    }
}

//! `releases` and `releasesch`, from `cli/releases.py`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use clap::Args;
use color_eyre::eyre::{Report, WrapErr, ensure};
use nmanga_core::archive::Source;
use nmanga_core::config::Defaults;
use nmanga_core::naming::MangaPublication;
use nmanga_core::number::{Number, Volume};
use nmanga_core::release::{
    ChapterRelease, Quality, QualityMapping, Release, ReleasePlan, VolumeRelease,
    check_volume_folder, plan_chapter_release, plan_volume_release,
};
use nmanga_core::rename::{Move, RenameError, RenameResult, apply_rename_order};
use nmanga_image::tag::tag_image;

use super::pack::current_year;
use super::{plural, questions};
use crate::options::{
    BracketTypeArg, ChapterPublicationTypeArg, CreditArg, EmailArg, ExtraMetaArg, FolderArg,
    OneshotArg, PublicationTypeArg, PublisherArg, RevisionArg, ThreadsArg, TitleArg, VolumeArg,
    YearArg, one_of,
};
use crate::settings::defaults;
use crate::{UsageError, console};

const RELEASE: &str = "Release Options";

#[derive(Debug, Args)]
pub struct Releases {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    shared: Shared,
    #[command(flatten)]
    publication_type: PublicationTypeArg,
    #[command(flatten)]
    oneshot: OneshotArg,
    /// Combine all the auto-detected volume numbers into an omnibus range (e.g. `v01-02`) for the
    /// archive filename
    #[arg(long, help_heading = RELEASE)]
    omni: bool,
}

#[derive(Debug, Args)]
pub struct Releasesch {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    shared: Shared,
    // Not `ChapterArg`, which is optional.
    /// The chapter of the series release
    #[arg(
        long,
        alias = "ch",
        value_name = "CHAPTER",
        required = true,
        allow_negative_numbers = true,
        help_heading = RELEASE
    )]
    chapter: Number,
    #[command(flatten)]
    volume: VolumeArg,
    /// Chapter title that will be included between the publication type and publisher
    #[arg(
        long,
        alias = "cht",
        value_name = "CHAPTER_TITLE",
        allow_hyphen_values = true,
        help_heading = RELEASE
    )]
    chapter_title: Option<String>,
    #[command(flatten)]
    publication_type: ChapterPublicationTypeArg,
}

/// What both commands take.
#[derive(Debug, Args)]
pub struct Shared {
    #[command(flatten)]
    title: TitleArg,
    #[command(flatten)]
    year: YearArg,
    #[command(flatten)]
    publisher: PublisherArg,
    #[command(flatten)]
    credit: CreditArg,
    #[command(flatten)]
    email: EmailArg,
    #[command(flatten)]
    revision: RevisionArg,
    #[command(flatten)]
    extra_meta: ExtraMetaArg,
    #[command(flatten)]
    bracket_type: BracketTypeArg,
    /// Image quality of this release
    #[arg(
        long,
        alias = "mq",
        value_name = "QUALITY",
        value_parser = one_of([
            ("LQ", Quality::Low),
            ("HQ", Quality::High),
            ("auto", Quality::Auto),
        ]),
        default_value = "auto",
        overrides_with = "is_high_quality",
        help_heading = RELEASE
    )]
    quality: Quality,
    /// Same as `-mq HQ`
    #[arg(
        long,
        alias = "hq",
        overrides_with = "quality",
        help_heading = "Deprecated Options"
    )]
    is_high_quality: bool,
    /// Do exif metadata tagging on the files, which is the default
    #[arg(long, overrides_with = "no_tag")]
    tag: bool,
    /// Do not tag the files
    #[arg(long, overrides_with = "tag")]
    no_tag: bool,
    /// Optimize the images losslessly, not available yet
    #[arg(long, overrides_with = "no_optimize")]
    optimize: bool,
    /// Do not optimize the images, which is the default
    #[arg(long, overrides_with = "optimize")]
    no_optimize: bool,
    #[command(flatten)]
    threads: ThreadsArg,
}

/// How the renamed images are tagged.
#[derive(Debug, Clone, Copy)]
pub struct Tagging<'a> {
    pub email: &'a str,
    pub threads: u32,
}

impl Shared {
    /// What is refused or said before anything else happens.
    fn check(&self) -> color_eyre::Result<()> {
        ensure!(
            !self.optimize,
            UsageError(
                "`--optimize` is not available yet, the image optimizers are not ported\n\
                 Nothing was changed. Run this without it."
                    .into()
            )
        );
        if self.is_high_quality {
            console::deprecated("-hq", "`-mq HQ`");
        }
        Ok(())
    }

    fn release<'a>(
        &'a self,
        publication: &'a MangaPublication,
        defaults: &'a Defaults,
    ) -> Release<'a> {
        Release {
            title: &self.title.title,
            publisher: &self.publisher.publisher,
            year: self.year.year.unwrap_or_else(current_year),
            publication,
            ripper_credit: &self.credit.credit,
            bracket_type: self.bracket_type.bracket_type,
            revision: Some(self.revision.revision),
            extra_metadata: self.extra_meta.extra_meta.as_deref(),
            quality: if self.is_high_quality {
                Quality::High
            } else {
                self.quality
            },
            quality_mapping: QualityMapping {
                lq: defaults.lq_threshold as usize,
                hq: defaults.hq_threshold as usize,
            },
            chapter_c_prefix: defaults.chapter_add_c_prefix,
            chapter_separator: &defaults.chapter_special_tag,
        }
    }

    fn tagging(&self) -> Option<Tagging<'_>> {
        (!self.no_tag).then(|| Tagging {
            email: &self.email.email,
            threads: self.threads.threads,
        })
    }
}

fn cannot_prepare(folder: &Path) -> String {
    format!(
        "cannot prepare the release in {}, nothing was changed",
        folder.display()
    )
}

impl Releases {
    pub fn run(self) -> color_eyre::Result<()> {
        let shared = &self.shared;
        shared.check()?;
        let folder = &self.folder.path;
        check_volume_folder(folder).wrap_err_with(|| cannot_prepare(folder))?;

        let titled = console::confirm("Does this release have chapter titles?", false)?;
        let chapters = questions::chapter_ranges(titled, false, None)?;
        let mut special_names = HashMap::new();
        if console::confirm("Do you want to add some special naming?", false)? {
            special_names.extend(questions::pages_with("Page type, such as Cover")?);
        }

        release_volume(
            folder,
            &shared.release(self.publication_type.publication_type, defaults()),
            &VolumeRelease {
                chapters: &chapters,
                special_names: &special_names,
                oneshot: self.oneshot.is_oneshot,
                omnibus: self.omni,
            },
            shared.tagging(),
        )
    }
}

impl Releasesch {
    pub fn run(self) -> color_eyre::Result<()> {
        let volume = match self.volume.volume {
            Some(Volume::Omnibus(..)) => {
                let message = "`releasesch` does not take an omnibus volume such as `1-2`";
                return Err(UsageError(message.into()).into());
            }
            Some(Volume::Single(number)) => Some(number),
            None => None,
        };
        let shared = &self.shared;
        shared.check()?;
        let folder = &self.folder.path;
        let release = shared.release(self.publication_type.publication_type, defaults());
        let options = ChapterRelease {
            chapter: self.chapter,
            chapter_title: self.chapter_title.as_deref(),
            volume,
        };
        let plan = plan_chapter_release(folder, &release, &options)
            .wrap_err_with(|| cannot_prepare(folder))?;
        apply(folder, &plan, shared.tagging())
    }
}

/// Everything `releases` does once its questions are answered.
pub fn release_volume(
    folder: &Path,
    release: &Release<'_>,
    options: &VolumeRelease<'_>,
    tagging: Option<Tagging<'_>>,
) -> color_eyre::Result<()> {
    let plan =
        plan_volume_release(folder, release, options).wrap_err_with(|| cannot_prepare(folder))?;
    console::info(&format!(
        "Preparing a release of {}",
        plural(options.chapters.len(), "chapter")
    ));
    if options.oneshot {
        console::warn(
            "marked as oneshot, pages are named OShot and the archive title has no volume",
        );
    }
    apply(folder, &plan, tagging)
}

/// [`apply_rename_order`], saying which folder it was and whether anything changed.
pub(super) fn rename(
    moves: &[Move],
    folder: &Path,
    dry_run: bool,
) -> color_eyre::Result<RenameResult> {
    apply_rename_order(moves, dry_run).map_err(|error| {
        // A failure part way says itself what could not be put back.
        let kept = match error {
            RenameError::Failed { .. } => "",
            _ => ", nothing was changed",
        };
        let what = format!("cannot rename the images in {}{kept}", folder.display());
        Report::new(error).wrap_err(what)
    })
}

/// Renames the pages of `plan`, says what was left out, then tags.
fn apply(
    folder: &Path,
    plan: &ReleasePlan,
    tagging: Option<Tagging<'_>>,
) -> color_eyre::Result<()> {
    let renamed = rename(&plan.moves, folder, false)?;
    console::done(&format!(
        "Renamed {}",
        plural(renamed.applied.len(), "image")
    ));
    if !plan.skipped.is_empty() {
        console::warn(&format!(
            "{} not in any chapter range, so not renamed: {}",
            plural(plan.skipped.len(), "page"),
            console::few(plan.skipped.iter().map(|path| console::file_name(path)))
        ));
    }
    if plan.missing_volume {
        console::warn("some page names have no volume, those pages are named OShot");
    }
    if plan.omnibus_ignored {
        console::warn("--omni was given but fewer than 2 volumes were found, so it is ignored");
    }
    match tagging {
        Some(tagging) => tag(folder, &plan.archive_title, tagging),
        None => Ok(()),
    }
}

/// Tags every image in `folder`. One that cannot be tagged is only warned about.
fn tag(folder: &Path, title: &str, tagging: Tagging<'_>) -> color_eyre::Result<()> {
    let source = Source::open(folder).wrap_err_with(|| {
        format!(
            "cannot tag the images in {}, they are renamed already",
            folder.display()
        )
    })?;
    let images = source.images();
    let paths: Vec<&Path> = images
        .iter()
        .filter_map(|image| image.path.as_deref())
        .collect();

    let next = AtomicUsize::new(0);
    let failed = Mutex::new(Vec::new());
    let progress = console::progress("Tagging", paths.len() as u64);
    std::thread::scope(|scope| {
        for _ in 0..paths.len().min(tagging.threads as usize) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = paths.get(index) else {
                        break;
                    };
                    if let Err(error) = tag_image(path, title, tagging.email) {
                        let mut failed = failed.lock().unwrap_or_else(PoisonError::into_inner);
                        failed.push((index, error));
                    }
                    progress.inc();
                }
            });
        }
    });
    drop(progress);

    let mut failed = failed.into_inner().unwrap_or_else(PoisonError::into_inner);
    // Back into page order.
    failed.sort_by_key(|(index, _)| *index);
    let tagged = paths.len() - failed.len();
    if tagged > 0 {
        console::done(&format!("Tagged {}", plural(tagged, "image")));
    }
    if let Some((_, first)) = failed.first() {
        let names = failed
            .iter()
            .map(|(index, _)| console::file_name(paths[*index]));
        console::warn(&format!(
            "could not tag {}: {}\nThe first one: {first}",
            plural(failed.len(), "image"),
            console::few(names)
        ));
    }
    Ok(())
}

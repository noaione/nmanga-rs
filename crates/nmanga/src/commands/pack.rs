//! `pack`, `packepub` and `packcomment`, from `cli/archive.py`.

use std::path::{Path, PathBuf};

use clap::Args;
use color_eyre::eyre::{OptionExt, WrapErr, ensure};
use nmanga_core::archive::Source;
use nmanga_core::export::{ExportError, ExportFormat, Exporter, pack_epub_folder};
use nmanga_core::naming::{ArchiveName, format_archive_filename, release_filename};
use nmanga_core::number::format_volume_text;

use super::plural;
use crate::options::{
    ArchiveArg, BracketTypeArg, ChapterArg, CompressionArg, CreditArg, EmailArg, ExtraMetaArg,
    FolderArg, OutputModeArg, PublicationTypeArg, RevisionArg, TitleArg, VolumeArg, YearArg,
};
use crate::settings::defaults;
use crate::{UsageError, console};

#[derive(Debug, Args)]
pub struct Pack {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    name: NameArgs,
    #[command(flatten)]
    mode: OutputModeArg,
    #[command(flatten)]
    compression: CompressionArg,
}

// What the name of an archive is made of, and the email that goes with it.
#[derive(Debug, Args)]
pub struct NameArgs {
    #[command(flatten)]
    title: TitleArg,
    #[command(flatten)]
    year: YearArg,
    #[command(flatten)]
    volume: VolumeArg,
    #[command(flatten)]
    chapter: ChapterArg,
    #[command(flatten)]
    publication_type: PublicationTypeArg,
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
}

#[derive(Debug, Args)]
pub struct Packepub {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    title: TitleArg,
    /// The source where this is ripped from
    #[arg(
        short,
        long,
        value_name = "TEXT",
        allow_hyphen_values = true,
        help_heading = "Release Options"
    )]
    source: String,
    #[command(flatten)]
    volume: VolumeArg,
    #[command(flatten)]
    credit: CreditArg,
    #[command(flatten)]
    compression: CompressionArg,
}

#[derive(Debug, Args)]
pub struct Packcomment {
    #[command(flatten)]
    archive: ArchiveArg,
    #[command(flatten)]
    change: CommentChange,
}

// Exactly one of the two.
#[derive(Debug, Args)]
#[group(required = true, multiple = false)]
struct CommentChange {
    /// The comment for this file
    #[arg(short, long, value_name = "TEXT", allow_hyphen_values = true)]
    comment: Option<String>,
    /// Remove the comment from the archive
    #[arg(long)]
    remove: bool,
}

/// The year at UTC-8, as the Python version takes it.
pub(super) fn current_year() -> u32 {
    let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(-8));
    let year = jiff::Timestamp::now().to_zoned_datetime(zone).year();
    u32::try_from(year).unwrap_or_default()
}

/// Where the output goes: next to the folder.
fn beside(folder: &Path, name: &str, extension: impl std::fmt::Display) -> PathBuf {
    let parent = folder.parent().unwrap_or(folder);
    parent.join(format!("{}.{extension}", release_filename(name)))
}

fn packed(
    what: &str,
    target: &Path,
    replaced: bool,
    not_deleted: Option<(PathBuf, std::io::Error)>,
) {
    let replaced = if replaced {
        ", replacing the old file"
    } else {
        ""
    };
    console::done(&format!(
        "Packed {what} into {}{replaced}",
        target.display()
    ));
    if let Some((old, error)) = not_deleted {
        console::warn(&format!(
            "could not delete the old file, which is now {}: {error}",
            old.display()
        ));
    }
}

impl NameArgs {
    /// The archive name, without an extension and not made safe for a file yet.
    pub(super) fn archive_name(&self) -> Result<String, UsageError> {
        let defaults = defaults();
        let volume = format_volume_text(
            self.volume.volume,
            self.chapter.chapter,
            defaults.chapter_add_c_prefix,
            &defaults.chapter_special_tag,
        )
        .ok_or_else(|| UsageError("give a volume with -vol or a chapter with -ch".into()))?;
        Ok(format_archive_filename(&ArchiveName {
            title: &self.title.title,
            year: self.year.year.unwrap_or_else(current_year),
            publication: self.publication_type.publication_type,
            ripper_credit: &self.credit.credit,
            bracket_type: self.bracket_type.bracket_type,
            volume_text: Some(&volume),
            extra_metadata: self.extra_meta.extra_meta.as_deref(),
            revision: Some(self.revision.revision),
        }))
    }

    pub(super) fn email(&self) -> &str {
        &self.email.email
    }
}

impl Pack {
    pub fn run(self) -> color_eyre::Result<()> {
        let mode = self.mode.mode;
        let name = self.name.archive_name()?;

        let folder = &self.folder.path;
        let target = beside(folder, &name, mode);
        let failed = || format!("cannot pack {}, nothing was written", folder.display());
        let images = Source::open(folder).wrap_err_with(failed)?.images();
        ensure!(
            !images.is_empty(),
            "there are no images in {}\nNothing was written.",
            folder.display()
        );

        let cancel = console::watch_ctrl_c()?;
        let replaced = target.exists();
        let level = self.compression.compression_level;
        let mut exporter = Exporter::in_place(&target, mode, level, &self.name.title.title)
            .wrap_err_with(failed)?;
        let email = self.name.email();
        exporter.set_comment(email).wrap_err_with(failed)?;
        if mode == ExportFormat::Cb7 && !email.is_empty() {
            console::warn("a cb7 cannot hold a comment, so the email was left out");
        }
        console::info(&format!(
            "Packing {} from {}",
            plural(images.len(), "page"),
            folder.display()
        ));
        let progress = console::progress("Packing", Some(images.len() as u64));
        for image in images.iter() {
            if cancel.is_cancelled() {
                drop(progress);
                return Err(console::stopped("nothing was written"));
            }
            let path = image.path.as_deref().ok_or_eyre("a page has no file")?;
            exporter
                .add_file(&image.file_name, path)
                .wrap_err_with(failed)?;
            progress.inc();
        }
        let written = exporter.finish().wrap_err_with(failed)?;
        drop(progress);

        packed(
            &plural(images.len(), "page"),
            &target,
            replaced,
            written.not_deleted,
        );
        Ok(())
    }
}

impl Packepub {
    pub fn run(self) -> color_eyre::Result<()> {
        let volume = format_volume_text(
            self.volume.volume,
            None,
            false,
            &defaults().chapter_special_tag,
        )
        .ok_or_else(|| UsageError("give a volume with -vol".into()))?;
        let name = format!(
            "{} {volume} [{}] [{}]",
            self.title.title, self.source, self.credit.credit
        );

        let folder = &self.folder.path;
        let target = beside(folder, &name, ExportFormat::Epub);
        let replaced = target.exists();
        console::info(&format!("Packing {}", folder.display()));
        let cancel = console::watch_ctrl_c()?;
        let mut progress = None;
        let done = pack_epub_folder(
            folder,
            &target,
            self.compression.compression_level,
            &cancel,
            |_, total| {
                progress
                    .get_or_insert_with(|| console::progress("Packing", Some(total as u64)))
                    .inc();
            },
        );
        drop(progress);
        if let Err(ExportError::Cancelled(_)) = done {
            return Err(console::stopped("nothing was written"));
        }
        let done = done
            .wrap_err_with(|| format!("cannot pack {}, nothing was written", folder.display()))?;

        if let Some(first) = done.linked_folders.first() {
            console::warn(&format!(
                "left out {}, such as {}",
                plural(done.linked_folders.len(), "linked folder"),
                first.display()
            ));
        }
        packed(
            &plural(done.files, "file"),
            &target,
            replaced,
            done.not_deleted,
        );
        Ok(())
    }
}

impl Packcomment {
    pub fn run(self) -> color_eyre::Result<()> {
        let path = &self.archive.path;
        // Without a comment, `--remove` was given.
        let comment = self.change.comment.as_deref();
        let failed = || format!("cannot change {}, it is as it was", path.display());
        Source::open(path)
            .wrap_err_with(failed)?
            .set_comment(comment)
            .wrap_err_with(failed)?;
        let what = if comment.is_some_and(|comment| !comment.is_empty()) {
            "Saved the comment in"
        } else {
            "Removed the comment from"
        };
        console::done(&format!("{what} {}", path.display()));
        Ok(())
    }
}

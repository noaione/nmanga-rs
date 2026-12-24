//! `tag`, `rawtag` and `strip`, from `cli/image_tagging.py`.

use std::path::Path;

use clap::Args;
use nmanga_image::tag::{TagError, strip_image, tag_image};

use super::pack::NameArgs;
use super::{Failure, images_in, plural, warn_failed};
use crate::options::{EmailArg, FolderArg, ThreadsArg, TitleArg};
use crate::{console, jobs};

#[derive(Debug, Args)]
pub struct Tag {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    name: NameArgs,
    #[command(flatten)]
    threads: ThreadsArg,
}

#[derive(Debug, Args)]
pub struct Rawtag {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    title: TitleArg,
    #[command(flatten)]
    email: EmailArg,
    #[command(flatten)]
    threads: ThreadsArg,
}

#[derive(Debug, Args)]
pub struct Strip {
    #[command(flatten)]
    folder: FolderArg,
    /// Keep colour-space related tags (ICC profile, ColorSpace, etc.). Removing them may shift the
    /// colors of the image
    #[arg(
        short,
        long,
        alias = "keep-colorspace",
        help_heading = "Metadata Options"
    )]
    keep_color_space: bool,
    #[command(flatten)]
    threads: ThreadsArg,
}

impl Tag {
    pub fn run(self) -> color_eyre::Result<()> {
        let title = self.name.archive_name()?;
        tag_folder(
            &self.folder.path,
            &title,
            self.name.email(),
            self.threads.threads,
        )
    }
}

impl Rawtag {
    pub fn run(self) -> color_eyre::Result<()> {
        let (title, email) = (&self.title.title, &self.email.email);
        tag_folder(&self.folder.path, title, email, self.threads.threads)
    }
}

impl Strip {
    pub fn run(self) -> color_eyre::Result<()> {
        let words = Words {
            label: "Stripping",
            done: "Stripped the metadata of",
            failed: "strip the metadata of",
        };
        each_image(&self.folder.path, self.threads.threads, &words, |path| {
            strip_image(path, self.keep_color_space)
        })
    }
}

/// Tags every image in `folder`.
pub(super) fn tag_folder(
    folder: &Path,
    title: &str,
    email: &str,
    threads: u32,
) -> color_eyre::Result<()> {
    let words = Words {
        label: "Tagging",
        done: "Tagged",
        failed: "tag",
    };
    each_image(folder, threads, &words, |path| {
        tag_image(path, title, email)
    })
}

/// How a change of tags is called in the messages.
struct Words {
    label: &'static str,
    done: &'static str,
    failed: &'static str,
}

/// Changes every image in `folder`. One that cannot be changed is only warned about.
fn each_image(
    folder: &Path,
    threads: u32,
    words: &Words,
    change: impl Fn(&Path) -> Result<bool, TagError> + Sync,
) -> color_eyre::Result<()> {
    let paths = images_in(folder)?;
    if paths.is_empty() {
        return Ok(());
    }

    let results = jobs::run(words.label, &paths, threads, |path| change(path))?;
    let failed: Vec<Failure> = paths
        .iter()
        .zip(results)
        .filter_map(|(path, result)| Some((path.as_path(), result.err()?.to_string())))
        .collect();
    let changed = paths.len() - failed.len();
    if changed > 0 {
        console::done(&format!("{} {}", words.done, plural(changed, "image")));
    }
    warn_failed(words.failed, &failed);
    Ok(())
}

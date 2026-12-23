//! `shiftname`, from `cli/renamer.py`.

use clap::Args;
use color_eyre::eyre::WrapErr;
use nmanga_core::release::{ShiftOptions, plan_shift};

use super::plural;
use super::releases::rename;
use crate::console::{self, Cell};
use crate::options::{FolderArg, OptionalTitleArg, VolumeArg};

#[derive(Debug, Args)]
pub struct Shiftname {
    #[command(flatten)]
    folder: FolderArg,
    /// The starting index to rename the files to
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE x>=0",
        allow_negative_numbers = true,
        default_value_t = 0
    )]
    start: u32,
    /// Number the pages bottom up, so the last file becomes the first page
    #[arg(short, long)]
    reverse: bool,
    /// Consider spreads when renaming
    #[arg(long, alias = "sa")]
    spreads_aware: bool,
    /// Show the order the files would be renamed in, without renaming anything
    #[arg(short = 'n', long)]
    dry_run: bool,
    #[command(flatten)]
    title: OptionalTitleArg,
    #[command(flatten)]
    volume: VolumeArg,
}

impl Shiftname {
    pub fn run(self) -> color_eyre::Result<()> {
        let folder = &self.folder.path;
        console::info(&format!(
            "Renaming the images in {}, starting at {}",
            folder.display(),
            self.start
        ));
        let options = ShiftOptions {
            start_index: self.start,
            title: self.title.title.as_deref(),
            volume: self.volume.volume,
            spreads_aware: self.spreads_aware,
            reverse: self.reverse,
        };
        let moves = plan_shift(folder, &options).wrap_err_with(|| {
            format!(
                "cannot plan the new names in {}, nothing was changed",
                folder.display()
            )
        })?;
        if moves.is_empty() {
            console::warn(&format!("no images in {}, nothing to do", folder.display()));
            return Ok(());
        }

        let result = rename(&moves, folder, self.dry_run)?;
        if !self.dry_run {
            console::done(&format!(
                "Renamed {}",
                plural(result.applied.len(), "image")
            ));
            return Ok(());
        }
        let title = format!(
            "Would rename {}, in this order:",
            plural(result.planned.len(), "image")
        );
        let rows: Vec<Vec<Cell>> = result
            .planned
            .iter()
            .map(|(from, to)| {
                vec![
                    console::file_name(from).into(),
                    console::file_name(to).into(),
                ]
            })
            .collect();
        console::table(&title, &["old name", "new name"], &rows);
        Ok(())
    }
}

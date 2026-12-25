//! `gui`: the window of `nmanga-gui`.

use std::path::PathBuf;

use clap::Args;
use color_eyre::eyre::Report;

#[derive(Debug, Args)]
pub struct Gui {
    // Not checked here, as the window tells what is wrong with it.
    /// A workflow, a book file, or a folder or an archive to split
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,
}

impl Gui {
    pub fn run(self) -> color_eyre::Result<()> {
        nmanga_gui::run(self.path).map_err(Report::msg)
    }
}

//! `gui`: the window of `nmanga-gui`.

use std::env;
use std::path::PathBuf;
use std::process::Command;

use clap::Args;
use color_eyre::eyre::{Report, WrapErr};
use nmanga_gui::Host;

#[derive(Debug, Args)]
pub struct Gui {
    // Not checked here, as the window tells what is wrong with it.
    /// A workflow, a book file, or a folder or an archive to split
    #[arg(value_name = "PATH")]
    path: Option<PathBuf>,
}

impl Gui {
    pub fn run(self) -> color_eyre::Result<()> {
        // Asked for now, as Linux gives another name once an update has replaced the file.
        let program = env::current_exe();
        let starts_again = nmanga_gui::run(self.path, host()).map_err(Report::msg)?;
        if starts_again {
            program
                .and_then(|program| Command::new(program).arg("gui").spawn())
                .wrap_err("cannot start nmanga again")?;
        }
        Ok(())
    }
}

/// What the features of this build can download.
fn host() -> Host {
    Host {
        #[cfg(feature = "self-update")]
        update: Some(|| super::self_update::look().map_err(|error| format!("{error:#}"))),
        #[cfg(not(feature = "self-update"))]
        update: None,
        #[cfg(feature = "epub-render")]
        browser: Some(|| super::browser::look().map_err(|error| format!("{error:#}"))),
        #[cfg(not(feature = "epub-render"))]
        browser: None,
    }
}

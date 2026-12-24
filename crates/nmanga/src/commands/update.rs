//! `update`: replaces this program with the newest release.

use clap::Args;

#[derive(Debug, Args)]
pub struct Update {
    /// Only say whether there is a newer version
    #[arg(long)]
    check: bool,
}

impl Update {
    #[cfg(feature = "self-update")]
    pub fn run(self) -> color_eyre::Result<()> {
        super::self_update::run(self.check)
    }

    #[cfg(not(feature = "self-update"))]
    pub fn run(self) -> color_eyre::Result<()> {
        let to = if self.check { "look for" } else { "install" };
        color_eyre::eyre::bail!(
            "this build cannot {to} updates, only the ones from the release page can\n\
             Update your copy of the repository and run `cargo install` again."
        )
    }
}

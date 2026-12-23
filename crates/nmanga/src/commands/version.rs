//! `version`

use color_eyre::eyre::WrapErr;

use crate::console;

pub fn run() -> color_eyre::Result<()> {
    let folder = std::env::current_dir().wrap_err("cannot tell which folder this is")?;
    console::info(&format!(
        "nmanga version: {}\nCreated by: noaione\nWorking directory: {}\nPlatform: {}",
        env!("CARGO_PKG_VERSION"),
        folder.display(),
        std::env::consts::OS
    ));
    Ok(())
}

//! `version`

use color_eyre::eyre::WrapErr;

use crate::console;

pub fn run() -> color_eyre::Result<()> {
    console::out(&format!("nmanga version: {}", env!("CARGO_PKG_VERSION")));
    console::out("Created by: noaione");
    let folder = std::env::current_dir().wrap_err("cannot tell which folder this is")?;
    console::out(&format!("Working directory: {}", folder.display()));
    console::out(&format!("Platform: {}", std::env::consts::OS));
    Ok(())
}

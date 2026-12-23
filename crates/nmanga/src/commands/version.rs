//! `version`

use crate::console;

pub fn run() -> anyhow::Result<()> {
    console::out(&format!("nmanga version: {}", env!("CARGO_PKG_VERSION")));
    console::out("Created by: noaione");
    let folder = std::env::current_dir()?;
    console::out(&format!("Working directory: {}", folder.display()));
    console::out(&format!("Platform: {}", std::env::consts::OS));
    Ok(())
}

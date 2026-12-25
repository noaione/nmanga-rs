//! Gives the program its icon on Windows, which shows it for the file.

use std::env;

fn main() {
    let icon = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../nmanga-gui/icon/windows.res"
    );
    println!("cargo:rerun-if-changed={icon}");
    // Only this linker takes such a file as it is.
    if env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        println!("cargo:rustc-link-arg-bins={icon}");
    }
}

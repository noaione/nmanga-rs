//! Opens the window of `nmanga`, which has all of it as `nmanga gui`. This is only for a start without a
//! terminal, as Windows opens a console for `nmanga` itself.

#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::env::{self, consts::EXE_SUFFIX};
use std::io;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

/// The `nmanga` next to this program or next to what a link to it leads to, or else the one on the `PATH`.
fn nmanga() -> PathBuf {
    let name = format!("nmanga{EXE_SUFFIX}");
    let this = env::current_exe().ok();
    let real = this.as_ref().and_then(|this| this.canonicalize().ok());
    let mut places = [this, real].into_iter().flatten();
    let found = places.find_map(|this| Some(this.with_file_name(&name)).filter(|at| at.is_file()));
    found.unwrap_or_else(|| name.into())
}

/// Turns into `nmanga`, so this only returns if that fails.
#[cfg(unix)]
fn start(command: &mut Command) -> io::Result<ExitCode> {
    use std::os::unix::process::CommandExt;
    Err(command.exec())
}

#[cfg(not(unix))]
fn start(command: &mut Command) -> io::Result<ExitCode> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let status = command.status()?;
    // What it says about an unknown command cannot be seen. The window tells its own errors.
    if status.code() == Some(2) {
        return Err(io::Error::other(
            "it is too old, or was built without the window",
        ));
    }
    Ok(match status.success() {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    })
}

fn main() -> ExitCode {
    let program = nmanga();
    let mut command = Command::new(&program);
    command.arg("gui").args(env::args_os().skip(1));
    start(&mut command).unwrap_or_else(|error| {
        let text = format!("Cannot start {}: {error}", program.display());
        eprintln!("{text}");
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("nmanga")
            .set_description(text)
            .show();
        ExitCode::FAILURE
    })
}

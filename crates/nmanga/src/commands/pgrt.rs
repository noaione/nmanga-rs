//! `pgrt`, from `cli/pgrt.py`: `.ummodel` packages and running them.

use std::path::PathBuf;

use anstyle::{AnsiColor, Style};
use clap::{Args, Subcommand};
use nmanga_infer::backends;

use crate::console::{self, Cell};
use crate::options::existing_folder;

pub(super) mod infer;
mod packages;

#[derive(Debug, Subcommand)]
pub enum Pgrt {
    /// Show which GPU backends can run on this machine
    Backends(Backends),
    /// Show what `.ummodel` packages declare
    Peek(packages::Peek),
    /// Pack checkpoints into `.ummodel` packages, next to them or in the output folder
    ToUmmodel(packages::ToUmmodel),
    /// Denoise or upscale images by running a `.ummodel` package over them
    Infer(infer::Infer),
}

/// Where to look for GPU libraries.
#[derive(Debug, Args)]
pub struct LibraryFolders {
    /// Another folder to look in for GPU libraries or the Vulkan loader, can be repeated
    #[arg(long, value_name = "DIRECTORY", value_parser = existing_folder())]
    dll_dir: Vec<PathBuf>,
}

#[derive(Debug, Args)]
pub struct Backends {
    #[command(flatten)]
    libraries: LibraryFolders,
}

impl Pgrt {
    pub fn run(self) -> color_eyre::Result<()> {
        match self {
            Self::Backends(command) => command.run(),
            Self::Peek(command) => command.run(),
            Self::ToUmmodel(command) => command.run(),
            Self::Infer(command) => {
                super::warn_if_first_time();
                command.run()
            }
        }
    }
}

impl Backends {
    fn run(self) -> color_eyre::Result<()> {
        let libraries = backends::load_libraries(&self.libraries.dll_dir)?;
        let built = backends::get_providers();
        let working = backends::available_providers();
        let green = AnsiColor::Green.on_default();
        let rows: Vec<Vec<Cell>> = backends::ORDER
            .iter()
            .map(|backend| {
                let (compiled, status) = if working.contains(backend) {
                    (Cell::new(green, "yes"), Cell::new(green, "available"))
                } else if built.contains(backend) {
                    let yellow = AnsiColor::Yellow.on_default();
                    (Cell::new(green, "yes"), Cell::new(yellow, "not available"))
                } else {
                    let dim = Style::new().dimmed();
                    (Cell::new(dim, "no"), Cell::new(dim, "-"))
                };
                vec![backends::name(*backend).into(), compiled, status]
            })
            .collect();
        console::table("GPU backends:", &["backend", "compiled", "status"], &rows);
        for backend in built {
            let name = backends::name(backend);
            let devices = match backends::devices(backend) {
                Ok(devices) => devices,
                Err(error) => {
                    console::warn(&format!("cannot list the GPUs of {name}: {error}"));
                    continue;
                }
            };
            if devices.is_empty() {
                continue;
            }
            let rows: Vec<Vec<Cell>> = devices
                .into_iter()
                .map(|device| {
                    vec![
                        device.index.into(),
                        device.name.into(),
                        device.driver.into(),
                        device.kind.into(),
                        device.version.into(),
                        device.features.into(),
                    ]
                })
                .collect();
            let headers = ["device", "name", "driver", "type", "vulkan", "features"];
            console::table(&format!("GPUs for {name}:"), &headers, &rows);
        }
        match working.first() {
            Some(&first) => {
                console::info(&format!("`auto` starts with {}", backends::name(first)));
            }
            None => console::warn("no backend works on this machine"),
        }
        for (library, error) in libraries {
            match error {
                // Without a working backend, this is the reason.
                Some(error) if working.is_empty() => {
                    console::warn(&format!("cannot load {library}: {error}"));
                }
                Some(error) => console::debug(&format!("cannot load {library}: {error}")),
                None => console::debug(&format!("loaded {library}")),
            }
        }
        Ok(())
    }
}

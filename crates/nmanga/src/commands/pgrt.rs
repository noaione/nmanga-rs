//! `pgrt`, from `cli/pgrt.py`: `.ummodel` packages and running them.

use std::path::PathBuf;

use clap::{Args, Subcommand};
use nmanga_infer::backends;

use crate::console;
use crate::options::existing_folder;

#[derive(Debug, Subcommand)]
pub enum Pgrt {
    /// Show which GPU backends can run on this machine
    Backends(Backends),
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
        }
    }
}

impl Backends {
    fn run(self) -> color_eyre::Result<()> {
        let libraries = backends::load_libraries(&self.libraries.dll_dir)?;
        let built = backends::get_providers();
        let working = backends::available_providers();
        for backend in backends::ORDER {
            let name = backends::name(backend);
            let state = if working.contains(&backend) {
                "works"
            } else if built.contains(&backend) {
                "does not work here"
            } else {
                "is not in this build"
            };
            console::info(&format!("{name} {state}"));
            if !built.contains(&backend) {
                continue;
            }
            match backends::devices(backend) {
                Ok(devices) if devices.is_empty() => {}
                Ok(devices) => console::info(&devices.join("\n")),
                Err(error) => console::warn(&format!("cannot list the GPUs of {name}: {error}")),
            }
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

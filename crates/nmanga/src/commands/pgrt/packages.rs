//! `pgrt peek`, which needs no GPU.

use std::fs;
use std::path::{Path, PathBuf};

use clap::Args;
use color_eyre::eyre::{WrapErr, ensure};
use nmanga_core::archive::natural_cmp;
use nmanga_infer::package::{self, PackageModelInfo};

use crate::commands::plural;
use crate::console;
use crate::options::existing_path;

#[derive(Debug, Args)]
pub struct Peek {
    /// Packages, or folders of them
    #[arg(value_name = "MODEL", required = true, value_parser = existing_path())]
    models: Vec<PathBuf>,
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension().is_some_and(|extension| {
        extensions
            .iter()
            .any(|wanted| extension.eq_ignore_ascii_case(wanted))
    })
}

/// The files of `folder` with one of `extensions`, in natural order.
fn files_in(folder: &Path, extensions: &[&str]) -> color_eyre::Result<Vec<PathBuf>> {
    let failed = || format!("cannot list {}", folder.display());
    let mut files = Vec::new();
    for entry in fs::read_dir(folder).wrap_err_with(failed)? {
        let path = entry.wrap_err_with(failed)?.path();
        if has_extension(&path, extensions) && path.is_file() {
            files.push(path);
        }
    }
    files.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    Ok(files)
}

fn show(info: &PackageModelInfo) {
    let facts = package::facts(info);
    let width = facts
        .iter()
        .map(|(label, _)| label.len())
        .max()
        .unwrap_or(0);
    let lines: Vec<String> = facts
        .iter()
        .map(|(label, value)| format!("{label:width$}  {value}"))
        .collect();
    console::info(&lines.join("\n"));
}

impl Peek {
    pub fn run(self) -> color_eyre::Result<()> {
        let mut models = Vec::new();
        for path in self.models {
            if path.is_dir() {
                models.extend(files_in(&path, &["ummodel"])?);
            } else {
                models.push(path);
            }
        }
        ensure!(!models.is_empty(), "there are no .ummodel packages there");

        let mut failed = 0;
        for model in &models {
            match package::read(model) {
                Ok(info) => {
                    show(&info);
                    failed += usize::from(!info.supported());
                }
                Err(error) => {
                    console::error(&format!("cannot read {}\n{error}", model.display()));
                    failed += 1;
                }
            }
        }
        ensure!(
            failed == 0,
            "cannot use {failed} of {}",
            plural(models.len(), "package")
        );
        Ok(())
    }
}

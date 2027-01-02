//! `lookup unsize`, from `cli/lookup.py`.

use std::path::Path;
use std::sync::Mutex;

use clap::Args;
use nmanga_image::original_size::{Detection, Resolution, Scoring, detect, estimate};

use super::{Failure, open_from_source, open_source, plural, volumes, warn_failed};
use crate::console::Cell;
use crate::options::{PathOrArchiveArg, RecursiveArg, ShortThreadsArg, one_of};
use crate::{console, jobs};

#[derive(Debug, Args)]
pub struct Unsize {
    #[command(flatten)]
    folder: PathOrArchiveArg,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    threads: ShortThreadsArg,
    /// Edge correlation scoring method
    #[arg(
        short,
        long,
        default_value = "sign",
        value_parser = one_of([("sign", Scoring::Sign), ("magnitude", Scoring::Magnitude)])
    )]
    method: Scoring,
    /// Number of candidate steps to test per axis
    #[arg(
        long,
        value_name = "INTEGER RANGE x>=1",
        value_parser = clap::value_parser!(u32).range(1..),
        allow_negative_numbers = true,
        default_value_t = 12
    )]
    range: u32,
    /// Minimum normalized confidence to keep a candidate
    #[arg(
        long,
        alias = "th",
        value_name = "FLOAT RANGE 0.0<=x<=1.0",
        value_parser = confidence,
        allow_negative_numbers = true
    )]
    threshold: Option<f32>,
}

fn confidence(text: &str) -> Result<f32, &'static str> {
    text.parse()
        .ok()
        .filter(|confidence| (0.0..=1.0).contains(confidence))
        .ok_or("not a number from 0 to 1")
}

/// Such as `12 (0.91), 14 (0.62)`. The size of the image itself is left out.
fn candidates(found: &[Resolution]) -> String {
    let found: Vec<String> = found
        .iter()
        .filter(|candidate| candidate.confidence >= 0.0)
        .map(|candidate| format!("{} ({:.2})", candidate.size, candidate.confidence))
        .collect();
    if found.is_empty() {
        "none".into()
    } else {
        found.join(", ")
    }
}

impl Unsize {
    pub fn run(self) -> color_eyre::Result<()> {
        for volume in volumes(&self.folder.path, self.recursive.recursive, None, false)? {
            self.volume(&volume)?;
        }
        Ok(())
    }

    fn volume(&self, volume: &Path) -> color_eyre::Result<()> {
        let name = console::file_name(volume);
        let source = open_source(volume)?;
        let images = source.images();
        if images.is_empty() {
            console::warn(&format!("there are no images in {}", volume.display()));
            return Ok(());
        }
        let source = Mutex::new(source);
        let results = jobs::run("Checking", &images, self.threads.threads, |image| {
            let opened = open_from_source(&source, image)?;
            let detection = detect(&opened, self.method, self.range as usize, self.threshold)?;
            Ok::<_, color_eyre::Report>((opened.size(), detection))
        })?;

        let mut read = 0;
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        let mut upscaled: Vec<(String, Detection)> = Vec::new();
        let mut failed: Vec<(String, String)> = Vec::new();
        for (image, result) in images.iter().zip(results) {
            let ((width, height), detection) = match result {
                Ok(found) => found,
                Err(error) => {
                    failed.push((image.file_name.clone(), error.to_string()));
                    continue;
                }
            };
            read += 1;
            let Some((wide, high)) = estimate((width, height), &detection) else {
                continue;
            };
            let file_name = &image.file_name;
            rows.push(vec![
                file_name.as_str().into(),
                format!("{width}x{height}").into(),
                format!("{}x{}", wide.size, high.size).into(),
                format!("{:.2}", wide.confidence).into(),
                format!("{:.2}", high.confidence).into(),
            ]);
            upscaled.push((file_name.clone(), detection));
        }

        if !rows.is_empty() {
            let title = format!(
                "Found {} in {name} ({} at native size), with how sure that is:",
                plural(rows.len(), "upscaled image"),
                read - rows.len()
            );
            let headers = ["image", "size", "before", "width", "height"];
            console::table(&title, &headers, &rows);
        } else if read > 0 {
            let read = plural(read, "image");
            console::info(&format!("No upscaled images detected in {read} in {name}"));
        }
        for (name, detection) in &upscaled {
            console::debug(&format!(
                "{name}:\nwidths: {}\nheights: {}",
                candidates(&detection.widths),
                candidates(&detection.heights)
            ));
        }
        let failed: Vec<Failure> = failed
            .iter()
            .map(|(name, error)| (Path::new(name), error.clone()))
            .collect();
        warn_failed("read", &failed);
        Ok(())
    }
}

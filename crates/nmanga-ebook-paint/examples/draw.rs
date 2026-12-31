//! Draws pages of an EPUB that is unpacked, for a look at them:
//!
//! `cargo run -p nmanga-ebook-paint --example draw -- <folder for the images> <page.xhtml>...`
//!
//! With `--flow 1400x2000` before all of that, the text goes on as many pages of that size as it needs.
//! It prints each word with its place in CSS pixels, to compare them with a browser.

mod library;

use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use nmanga_ebook_paint::{File, Options, Page, Painter, Paper};
use nmanga_image::codec;

fn main() -> ExitCode {
    let mut all = std::env::args_os().skip(1).map(PathBuf::from).peekable();
    let paper = all.next_if(|one| one == Path::new("--flow")).and_then(|_| {
        let size = all.next()?;
        let (width, height) = size.to_str()?.split_once('x')?;
        Some(Paper {
            size: (width.parse().ok()?, height.parse().ok()?),
            dpi: 300.0,
            margin: 0.08,
        })
    });
    let Some(folder) = all.next() else {
        eprintln!("usage: draw <folder for the images> <page.xhtml>...");
        return ExitCode::FAILURE;
    };
    let painter = Painter::new(library::Library);
    let mut result = ExitCode::SUCCESS;
    for page in all {
        if let Err(error) = draw(&painter, &folder, &page, paper) {
            eprintln!("{}: {error}", page.display());
            result = ExitCode::FAILURE;
        }
    }
    result
}

fn draw(
    painter: &Painter,
    folder: &Path,
    path: &Path,
    paper: Option<Paper>,
) -> Result<(), Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(path)?;
    let files = |base: &str, link: &str| {
        // shortcut: no `%20` and the like, `nmanga-ebook` reads links properly.
        let link = link.split(['#', '?']).next()?;
        let path = clean(&Path::new(base).parent()?.join(link));
        let data = std::fs::read(&path).ok()?;
        let path = path.to_str()?.to_owned();
        Some(File { path, data })
    };
    let name = path.to_str().ok_or("its path is not Unicode")?;
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let Some(paper) = paper else {
        let page = painter.paint(name, &text, &files, Options::default())?;
        return save(folder, &stem, &page);
    };
    let mut result = Ok(());
    painter.pages(
        name,
        &text,
        &files,
        &paper,
        |_| true,
        |number, page| {
            if result.is_ok() {
                result = save(folder, &format!("{stem}-{number:03}"), &page);
            }
            Ok(())
        },
    )?;
    result
}

fn save(folder: &Path, name: &str, page: &Page) -> Result<(), Box<dyn std::error::Error>> {
    let to = folder.join(format!("{name}.png"));
    std::fs::write(&to, codec::encode_png_fast(&library::whole(page)?)?)?;
    for word in &page.words {
        let (x, y, width, height) = (word.x, word.y, word.width, word.height);
        println!(
            "{name}\t{x:.2}\t{y:.2}\t{width:.2}\t{height:.2}\t{}",
            word.text
        );
    }
    Ok(())
}

/// Without `..`, so that the same file always has the same path.
fn clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => drop(out.pop()),
            Component::CurDir => {}
            other => out.push(other),
        }
    }
    out
}

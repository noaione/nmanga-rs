//! Draws pages of an EPUB that is unpacked, for a look at them:
//!
//! `cargo run -p nmanga-ebook-paint --example draw -- <folder for the images> <page.xhtml>...`
//!
//! It prints each word with its place in CSS pixels, to compare them with a browser.

use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;

use nmanga_ebook_paint::{File, Options, Painter};
use nmanga_image::codec;

fn main() -> ExitCode {
    let mut all = std::env::args_os().skip(1).map(PathBuf::from);
    let Some(folder) = all.next() else {
        eprintln!("usage: draw <folder for the images> <page.xhtml>...");
        return ExitCode::FAILURE;
    };
    let painter = Painter::default();
    let mut result = ExitCode::SUCCESS;
    for page in all {
        if let Err(error) = draw(&painter, &folder, &page) {
            eprintln!("{}: {error}", page.display());
            result = ExitCode::FAILURE;
        }
    }
    result
}

fn draw(painter: &Painter, folder: &Path, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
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
    let page = painter.paint(name, &text, &files, Options::default())?;
    let stem = path.file_stem().unwrap_or_default();
    let mut to = folder.join(stem);
    to.as_mut_os_string().push(".png");
    std::fs::write(&to, codec::encode_png_fast(&page.image()?)?)?;
    let stem = stem.to_string_lossy();
    for word in &page.words {
        let (x, y, width, height) = (word.x, word.y, word.width, word.height);
        println!(
            "{stem}\t{x:.2}\t{y:.2}\t{width:.2}\t{height:.2}\t{}",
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

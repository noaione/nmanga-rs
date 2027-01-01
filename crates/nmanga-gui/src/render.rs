//! Rendering the pages of a PDF or EPUB into images for the Book tab.

use std::fs;
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::thread::available_parallelism;

use nmanga_core::cancel::CancelToken;
use nmanga_ebook::epub::render::{RenderOptions, render as render_epub, unpack};
use nmanga_ebook::pdf::PdfFile;
use nmanga_ebook::pdf::render::{Options as PdfOptions, Shades};
use tempfile::{Builder, TempDir};

/// Whether this volume is a PDF or EPUB whose pages have to be made first.
pub fn is_rendered(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("pdf") || extension.eq_ignore_ascii_case("epub")
    })
}

/// Makes the pages of a volume in a folder that is removed with the returned guard.
pub fn render_volume(path: &Path) -> Result<(TempDir, PathBuf), String> {
    let root = Builder::new()
        .prefix("nmanga-pages-")
        .tempdir()
        .map_err(|error| format!("cannot make a folder for the pages: {error}"))?;
    let folder = root.path().join("pages");
    fs::create_dir_all(&folder)
        .map_err(|error| format!("cannot make the folder {}: {error}", folder.display()))?;
    let extension = path
        .extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    match extension.as_str() {
        "pdf" => render_pdf(path, &folder)?,
        "epub" => render_book_epub(path, &folder, root.path())?,
        _ => return Err(format!("{} is not a PDF or EPUB", path.display())),
    }
    Ok((root, folder))
}

fn render_pdf(path: &Path, folder: &Path) -> Result<(), String> {
    let data =
        fs::read(path).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let file =
        PdfFile::open(data).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let count = file.page_count();
    if count == 0 {
        return Err(format!("{} has no pages", path.display()));
    }
    let numbers: Vec<u32> = (1..=count).collect();
    let options = PdfOptions {
        most: Some(600.0),
        shrink_scans: false,
        most_in_color: None,
        coverage: 0.15,
        black: true,
        overprint: true,
        copy: true,
        model: None,
        shades: Shades::All,
        optimize: false,
    };
    let renderer = file
        .renderer(&numbers, options)
        .map_err(|error| format!("cannot draw {}: {error}", path.display()))?;
    let next = AtomicUsize::new(0);
    let failed = Mutex::new(None);
    let workers = available_parallelism()
        .map_or(1, |cores| cores.get())
        .min(numbers.len())
        .min(4);
    thread::scope(|scope| {
        let mut threads = Vec::new();
        for _ in 0..workers {
            threads.push(scope.spawn(|| {
                loop {
                    if failed
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .is_some()
                    {
                        break;
                    }
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&number) = numbers.get(at) else {
                        break;
                    };
                    let made = renderer
                        .page(number)
                        .map_err(|error| {
                            format!("cannot draw page {number} of {}: {error}", path.display())
                        })
                        .and_then(|page| {
                            let extension = if page.is_copy { "jpg" } else { "png" };
                            let target = folder.join(format!("{number:04}.{extension}"));
                            fs::write(&target, &page.data).map_err(|error| {
                                format!("cannot write {}: {error}", target.display())
                            })
                        });
                    if let Err(error) = made {
                        let mut slot = failed
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if slot.is_none() {
                            *slot = Some(error);
                        }
                        break;
                    }
                }
            }));
        }
        // The scope would only say that one of them panicked, and not why.
        for thread in threads {
            thread.join().unwrap_or_else(|panic| resume_unwind(panic));
        }
    });
    if let Some(error) = failed
        .into_inner()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
    {
        return Err(error);
    }
    Ok(())
}

fn render_book_epub(path: &Path, folder: &Path, root: &Path) -> Result<(), String> {
    let unpacked = root.join("book");
    fs::create_dir_all(&unpacked)
        .map_err(|error| format!("cannot make the folder {}: {error}", unpacked.display()))?;
    unpack(path, &unpacked).map_err(|error| format!("cannot read {}: {error}", path.display()))?;
    let options = RenderOptions {
        default_size: None,
        dpi: None,
        scale: 1.0,
        margin: RenderOptions::MARGIN,
        fonts: Vec::new(),
        pages: None,
        fix_black: true,
        force: true,
    };
    let cancel = CancelToken::default();
    let result = render_epub(&unpacked, folder, &options, &cancel, |_, _| {})
        .map_err(|error| format!("cannot draw {}: {error}", path.display()))?;
    let _ = fs::remove_dir_all(&unpacked);
    if let Some((page, reason)) = result.failed.first() {
        return Err(format!(
            "cannot draw page {page} of {}: {reason}",
            path.display()
        ));
    }
    let mut made: Vec<PathBuf> = fs::read_dir(folder)
        .map_err(|error| format!("cannot read {}: {error}", folder.display()))?
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    made.sort();
    if made.len() != result.total {
        return Err(format!(
            "{} has {} pages, but {} were drawn",
            path.display(),
            result.total,
            made.len()
        ));
    }
    for (at, old) in made.into_iter().enumerate() {
        let extension = old.extension().map_or_else(
            || "png".to_owned(),
            |extension| extension.to_string_lossy().into_owned(),
        );
        let new = folder.join(format!("{:04}.{extension}", at + 1));
        if new != old {
            fs::rename(&old, &new).map_err(|error| {
                format!(
                    "cannot rename {} to {}: {error}",
                    old.display(),
                    new.display()
                )
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::Write;

    use tempfile::TempDir;
    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;

    #[test]
    fn draws_a_small_epub() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("book.epub");
        let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let mut add = |name: &str, data: &[u8]| {
            zip.start_file(name, options).unwrap();
            zip.write_all(data).unwrap();
        };
        add("mimetype", b"application/epub+zip");
        add(
            "META-INF/container.xml",
            b"<container><rootfile full-path=\"content.opf\"/></container>",
        );
        add(
            "content.opf",
            b"<package unique-identifier=\"u\"><metadata>\
              <dc:identifier id=\"u\">abc</dc:identifier>\
              <meta property=\"rendition:layout\">pre-paginated</meta></metadata>\
              <manifest><item id=\"page\" href=\"page.xhtml\" \
              media-type=\"application/xhtml+xml\"/></manifest>\
              <spine><itemref idref=\"page\"/></spine></package>",
        );
        add(
            "page.xhtml",
            b"<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>x</title>\
              <meta name=\"viewport\" content=\"width=40, height=60\"/></head>\
              <body></body></html>",
        );
        zip.finish().unwrap();
        let (_guard, folder) = render_volume(&path).unwrap();
        let files: Vec<_> = fs::read_dir(&folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(files, ["0001.png"]);
    }
}

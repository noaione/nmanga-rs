//! Zipping the folder of an unpacked EPUB.

use std::fs::{self, File};
use std::io::{self, BufReader};
use std::path::{Path, PathBuf};

use zip::ZipWriter;

use crate::cancel::CancelToken;

use super::{
    ExportError, OldFile, create_in_place, epub, persist, text_options, write_entry, zip_date,
    zip_options,
};

/// What [`pack_epub_folder`] did.
#[derive(Debug, Default)]
pub struct PackedFolder {
    /// How many files of the folder went in, without the `mimetype`.
    pub files: usize,
    /// Links to folders, which were left out.
    pub linked_folders: Vec<PathBuf>,
    /// The file that was replaced, under the name it has now, if it could not be deleted.
    pub not_deleted: Option<(PathBuf, io::Error)>,
}

/// Zip `folder`, an unpacked EPUB, into `output`, replacing any file of that name.
///
/// `progress` gets the number of files added and the total after each file.
/// It is written in place, see [`Exporter::in_place`](super::Exporter::in_place).
pub fn pack_epub_folder(
    folder: &Path,
    output: &Path,
    level: u8,
    cancel: &CancelToken,
    mut progress: impl FnMut(usize, usize),
) -> Result<PackedFolder, ExportError> {
    if level > 9 {
        return Err(ExportError::Level(level));
    }

    let mut files = Vec::new();
    let mut packed = PackedFolder::default();
    list(folder, "", &mut files, &mut packed.linked_folders)?;
    files.sort();
    if !files
        .iter()
        .any(|(name, _)| name == "META-INF/container.xml")
    {
        return Err(ExportError::NotEpub(folder.to_path_buf()));
    }

    let failed = |error| ExportError::Write {
        path: output.to_path_buf(),
        error,
    };
    // Before `zip`, so that a half written file is gone before the old one returns.
    let old = OldFile::set_aside(output).map_err(failed)?;
    let mut zip = ZipWriter::new(create_in_place(output).map_err(failed)?);
    epub::write_mimetype(&mut zip).map_err(failed)?;
    for (name, path) in &files {
        cancel.check()?;
        let unreadable = |error| ExportError::Read {
            path: path.clone(),
            error,
        };
        let file = File::open(path).map_err(unreadable)?;
        let modified = file
            .metadata()
            .and_then(|metadata| metadata.modified())
            .map_err(unreadable)?;
        let extension = path.extension().and_then(|extension| extension.to_str());
        let options = match extension.unwrap_or_default().to_ascii_lowercase().as_str() {
            "avif" | "gif" | "jpeg" | "jpg" | "jxl" | "png" | "webp" => zip_options(level),
            _ => text_options(level),
        };
        let options = options.last_modified_time(zip_date(modified));
        write_entry(&mut zip, name, options, &mut BufReader::new(file)).map_err(|error| {
            ExportError::Add {
                name: name.clone(),
                path: output.to_path_buf(),
                error,
            }
        })?;
        packed.files += 1;
        progress(packed.files, files.len());
    }
    let temp = zip.finish().map_err(|error| failed(error.into()))?;
    persist(temp, output).map_err(failed)?;
    packed.not_deleted = old.delete();
    Ok(packed)
}

/// Collect every file to pack below `folder`, as its name in the EPUB and its path.
fn list(
    folder: &Path,
    prefix: &str,
    files: &mut Vec<(String, PathBuf)>,
    linked_folders: &mut Vec<PathBuf>,
) -> Result<(), ExportError> {
    let unreadable = |path: &Path, error| ExportError::Read {
        path: path.to_path_buf(),
        error,
    };
    for entry in fs::read_dir(folder).map_err(|error| unreadable(folder, error))? {
        let entry = entry.map_err(|error| unreadable(folder, error))?;
        let path = entry.path();
        let file_name = entry.file_name();
        let Some(file_name) = file_name.to_str() else {
            return Err(ExportError::BadName(path.display().to_string()));
        };
        // What Finder and Explorer leave behind. The `mimetype` is written on its own.
        if file_name == ".DS_Store"
            || file_name == "__MACOSX"
            || file_name.starts_with("._")
            || file_name.eq_ignore_ascii_case("Thumbs.db")
            || (prefix.is_empty() && file_name == "mimetype")
        {
            continue;
        }
        let name = format!("{prefix}{file_name}");
        let mut kind = entry
            .file_type()
            .map_err(|error| unreadable(&path, error))?;
        if kind.is_dir() {
            list(&path, &format!("{name}/"), files, linked_folders)?;
            continue;
        }
        if kind.is_symlink() {
            kind = fs::metadata(&path)
                .map_err(|error| unreadable(&path, error))?
                .file_type();
            // A link to a folder could lead back here.
            if kind.is_dir() {
                linked_folders.push(path);
                continue;
            }
        }
        if kind.is_file() {
            files.push((name, path));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn a_cancelled_pack_writes_nothing() {
        let dir = TempDir::new().unwrap();
        let folder = dir.path().join("book");
        fs::create_dir_all(folder.join("META-INF")).unwrap();
        fs::write(folder.join("META-INF/container.xml"), "c").unwrap();
        let output = dir.path().join("book.epub");
        // In the middle, after the first file.
        fs::write(folder.join("page.xhtml"), "p").unwrap();
        let cancel = CancelToken::default();

        let stopped = pack_epub_folder(&folder, &output, 5, &cancel, |_, _| cancel.cancel());
        assert!(matches!(stopped, Err(ExportError::Cancelled(_))));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);

        fs::write(&output, "old").unwrap();
        let cancel = CancelToken::default();
        let stopped = pack_epub_folder(&folder, &output, 5, &cancel, |_, _| cancel.cancel());
        assert!(matches!(stopped, Err(ExportError::Cancelled(_))));
        assert_eq!(fs::read(&output).unwrap(), b"old");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}

//! Writing pages to a folder, CBZ, CB7 or EPUB.
//!
//! Nothing appears under its final name until it is complete. It is written to a temporary file
//! in the same folder first, then renamed.

mod epub;
mod unpacked;

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Cursor, Seek, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::SystemTime;

use sevenz_rust2::encoder_options::Lzma2Options;
use sevenz_rust2::{ArchiveEntry, ArchiveWriter};
use tempfile::NamedTempFile;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

pub use unpacked::{PackedFolder, pack_epub_folder};

/// What an [`Exporter`] writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportFormat {
    Folder,
    Cbz,
    Cb7,
    Epub,
}

impl ExportFormat {
    const ALL: [Self; 4] = [Self::Folder, Self::Cbz, Self::Cb7, Self::Epub];

    fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Cbz => "cbz",
            Self::Cb7 => "cb7",
            Self::Epub => "epub",
        }
    }
}

impl fmt::Display for ExportFormat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

impl FromStr for ExportFormat {
    type Err = ExportError;

    fn from_str(word: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|format| word.eq_ignore_ascii_case(format.as_str()))
            .ok_or_else(|| ExportError::UnknownFormat(word.to_owned()))
    }
}

/// Why the output was not written.
#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("unknown output format {0:?}, expected folder, cbz, cb7 or epub")]
    UnknownFormat(String),
    #[error("compression level {0} is out of range, expected 0 to 9")]
    Level(u8),
    #[error("cannot create {}, an EPUB needs a title", .0.display())]
    MissingTitle(PathBuf),
    #[error("cannot use {0:?} as an image name")]
    BadName(String),
    #[error("more than one image is named {name:?} in {}", path.display())]
    DuplicateName { name: String, path: PathBuf },
    #[error("cannot read {}: {error}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("cannot read the size of image {0:?}")]
    ImageSize(String),
    #[error("cannot add {name:?} to {}: {error}", path.display())]
    Add {
        name: String,
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("cannot write {}: {error}", path.display())]
    Write {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    /// An earlier [`ExportError::Add`] may have left half a page behind.
    #[error("cannot finish {} after a failed write", .0.display())]
    Broken(PathBuf),
    #[error("cannot create {} without any pages", .0.display())]
    NoPages(PathBuf),
    #[error("{} is not an unpacked EPUB, it has no META-INF/container.xml", .0.display())]
    NotEpub(PathBuf),
    #[error("packing {} was cancelled", .0.display())]
    Cancelled(PathBuf),
}

/// One output being written. Dropping it without [`Exporter::finish`] discards an archive.
/// Images already added to a folder stay there.
pub struct Exporter {
    path: PathBuf,
    level: u8,
    names: HashSet<String>,
    broken: bool,
    output: Output,
}

enum Output {
    Folder,
    Cbz(Box<ZipWriter<NamedTempFile>>),
    Cb7(Box<ArchiveWriter<NamedTempFile>>),
    Epub(Box<epub::Epub>),
}

impl Exporter {
    /// Start writing `path`, which is the full name including any extension.
    ///
    /// `level` goes from 0 to 9. `title` is only used by EPUB.
    pub fn new(
        path: impl Into<PathBuf>,
        format: ExportFormat,
        level: u8,
        title: &str,
    ) -> Result<Self, ExportError> {
        let path = path.into();
        if level > 9 {
            return Err(ExportError::Level(level));
        }
        if format == ExportFormat::Epub && title.trim().is_empty() {
            return Err(ExportError::MissingTitle(path));
        }

        let dir = match format {
            ExportFormat::Folder => path.as_path(),
            _ => dir_of(&path),
        };
        let failed = |error| ExportError::Write {
            path: path.clone(),
            error,
        };
        fs::create_dir_all(dir).map_err(failed)?;
        let temp = || temp_in(dir).map_err(failed);

        let output = match format {
            ExportFormat::Folder => Output::Folder,
            ExportFormat::Cbz => Output::Cbz(Box::new(ZipWriter::new(temp()?))),
            ExportFormat::Cb7 => {
                let mut writer =
                    ArchiveWriter::new(temp()?).map_err(|error| failed(io::Error::other(error)))?;
                writer.set_content_methods(vec![Lzma2Options::from_level(level.into()).into()]);
                Output::Cb7(Box::new(writer))
            }
            ExportFormat::Epub => Output::Epub(Box::new(
                epub::Epub::new(temp()?, zip_options(level), title).map_err(failed)?,
            )),
        };

        Ok(Self {
            path,
            level,
            names: HashSet::new(),
            broken: false,
            output,
        })
    }

    /// Add an image. Only the last part of `name` is used.
    pub fn add_bytes(&mut self, name: &str, data: &[u8]) -> Result<(), ExportError> {
        self.add(name, SystemTime::now(), Cursor::new(data))
    }

    /// Add the image at `source` as `name`. Only the last part of `name` is used.
    ///
    /// CBZ and CB7 keep the modification date of the file.
    pub fn add_file(&mut self, name: &str, source: &Path) -> Result<(), ExportError> {
        let failed = |error| ExportError::Read {
            path: source.to_path_buf(),
            error,
        };
        let file = File::open(source).map_err(failed)?;
        let modified = file.metadata().map_err(failed)?.modified();
        self.add(
            name,
            modified.unwrap_or_else(|_| SystemTime::now()),
            BufReader::new(file),
        )
    }

    fn add(
        &mut self,
        name: &str,
        modified: SystemTime,
        mut image: impl BufRead + Seek,
    ) -> Result<(), ExportError> {
        if self.broken {
            return Err(ExportError::Broken(self.path.clone()));
        }
        let mut name = base_name(name)?.to_owned();
        if matches!(self.output, Output::Epub(_)) {
            name = epub::safe_name(&name);
        }
        // macOS and Windows would unpack names that only differ in case into one file.
        let key: String = name.chars().flat_map(char::to_lowercase).collect();
        if self.names.contains(&key) {
            return Err(ExportError::DuplicateName {
                name,
                path: self.path.clone(),
            });
        }

        let failed = |error| ExportError::Add {
            name: name.clone(),
            path: self.path.clone(),
            error,
        };
        let result = match &mut self.output {
            Output::Folder => write_file(&self.path, &name, &mut image).map_err(failed),
            Output::Cbz(zip) => {
                let options = zip_options(self.level).last_modified_time(zip_date(modified));
                write_entry(zip, &name, options, &mut image).map_err(failed)
            }
            Output::Cb7(writer) => {
                let mut entry = ArchiveEntry::new_file(&name);
                if let Ok(date) = modified.try_into() {
                    entry.last_modified_date = date;
                    entry.has_last_modified_date = true;
                }
                writer
                    .push_archive_entry(entry, Some(image))
                    .map(drop)
                    .map_err(|error| failed(io::Error::other(error)))
            }
            Output::Epub(epub) => epub.add(&name, &mut image).map_err(|error| match error {
                epub::PageError::Size => ExportError::ImageSize(name.clone()),
                epub::PageError::Write(error) => failed(error),
            }),
        };
        match result {
            Ok(()) => {
                self.names.insert(key);
            }
            Err(ExportError::Add { .. }) => self.broken = true,
            Err(_) => {}
        }
        result
    }

    /// Set the archive comment. CB7 and folders have none, so it is ignored there.
    pub fn set_comment(&mut self, comment: &str) -> Result<(), ExportError> {
        let zip = match &mut self.output {
            Output::Cbz(zip) => zip,
            Output::Epub(epub) => &mut epub.zip,
            Output::Folder | Output::Cb7(_) => return Ok(()),
        };
        zip.set_comment(comment)
            .map_err(|error| ExportError::Write {
                path: self.path.clone(),
                error: error.into(),
            })
    }

    /// Complete the output, replacing any file of that name, and give back its path.
    pub fn finish(self) -> Result<PathBuf, ExportError> {
        let path = self.path;
        if self.broken {
            return Err(ExportError::Broken(path));
        }
        let failed = |error| ExportError::Write {
            path: path.clone(),
            error,
        };
        let temp = match self.output {
            Output::Folder => return Ok(path),
            Output::Cbz(zip) => zip.finish().map_err(|error| failed(error.into()))?,
            Output::Cb7(writer) => writer.finish().map_err(failed)?,
            Output::Epub(epub) if epub.is_empty() => return Err(ExportError::NoPages(path)),
            Output::Epub(epub) => epub.finish().map_err(failed)?,
        };
        persist(temp, &path).map_err(failed)?;
        Ok(path)
    }
}

/// The part of `name` after the last `/` or `\`, if it is a plain file name.
fn base_name(name: &str) -> Result<&str, ExportError> {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    // `file_name` also refuses `..`, and on Windows `C:x`, which would leave the folder.
    if Path::new(base).file_name() != Some(OsStr::new(base)) || base.contains('\0') {
        return Err(ExportError::BadName(name.to_owned()));
    }
    Ok(base)
}

fn dir_of(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn temp_in(dir: &Path) -> io::Result<NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    // tempfile makes files only the owner can read. Ask for the usual mode, the umask trims it.
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    builder.prefix(".nmanga-").suffix(".tmp").tempfile_in(dir)
}

/// Puts a complete temporary file under its final name, replacing what is there.
fn persist(temp: NamedTempFile, path: &Path) -> io::Result<()> {
    // Callers delete their sources after this, so the data has to be on disk first.
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn write_file(dir: &Path, name: &str, image: &mut impl BufRead) -> io::Result<()> {
    let mut temp = temp_in(dir)?;
    io::copy(image, &mut temp)?;
    temp.persist(dir.join(name))?;
    Ok(())
}

fn zip_options(level: u8) -> SimpleFileOptions {
    let options = SimpleFileOptions::default();
    // The deflate levels start at 1.
    if level == 0 {
        options.compression_method(CompressionMethod::Stored)
    } else {
        options
            .compression_method(CompressionMethod::Deflated)
            .compression_level(Some(level.into()))
    }
}

/// Zip dates are local time from 1980 to 2107. Anything else becomes the start of 1980.
fn zip_date(time: SystemTime) -> zip::DateTime {
    jiff::ZonedDateTime::try_from(time)
        .ok()
        .and_then(|time| time.datetime().try_into().ok())
        .unwrap_or_default()
}

fn write_entry(
    zip: &mut ZipWriter<NamedTempFile>,
    name: &str,
    options: SimpleFileOptions,
    data: &mut impl BufRead,
) -> io::Result<()> {
    zip.start_file(name, options)?;
    io::copy(data, zip)?;
    zip.flush()
}

#[cfg(test)]
mod tests;

//! Writing pages to a folder, CBZ, CB7 or EPUB.
//!
//! [`Exporter::new`] writes to a temporary file in the same folder and renames it when it is
//! complete, so a file with the final name is never half written. [`Exporter::in_place`] writes
//! under the final name right away, and keeps the file it replaces until it is done.

mod epub;
mod unpacked;

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, File};
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{self, BufRead, BufReader, Cursor, Seek, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::SystemTime;

use sevenz_rust2::encoder_options::Lzma2Options;
use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderConfiguration, EncoderMethod};
use tempfile::{NamedTempFile, TempPath};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::cancel::Cancelled;
use crate::rename::{dir_of, fold};
use crate::times::set_file_times;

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
    #[error("cancelled")]
    Cancelled(#[from] Cancelled),
}

/// One output being written. Dropping it without [`Exporter::finish`] discards an archive.
/// Images already added to a folder stay there.
pub struct Exporter {
    path: PathBuf,
    level: u8,
    names: HashSet<String>,
    broken: bool,
    output: Output,
    /// After `output`, so that a half written file is gone before the old one returns.
    old: Option<OldFile>,
}

/// What [`Exporter::finish`] wrote.
#[derive(Debug)]
pub struct Written {
    pub path: PathBuf,
    /// The file that was replaced, under the name it has now, if it could not be deleted.
    pub not_deleted: Option<(PathBuf, io::Error)>,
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
        Self::open(path.into(), format, level, title, false)
    }

    /// Like [`Exporter::new`], but an archive is written under its final name from the start.
    ///
    /// A file that has the name gets a random suffix. It is deleted once the new one is complete,
    /// and gets its name back if there is an error or the exporter is dropped.
    pub fn in_place(
        path: impl Into<PathBuf>,
        format: ExportFormat,
        level: u8,
        title: &str,
    ) -> Result<Self, ExportError> {
        Self::open(path.into(), format, level, title, true)
    }

    fn open(
        path: PathBuf,
        format: ExportFormat,
        level: u8,
        title: &str,
        in_place: bool,
    ) -> Result<Self, ExportError> {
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
        let mut old = None;
        let mut temp = || {
            if in_place {
                old = Some(OldFile::set_aside(&path).map_err(failed)?);
                create_in_place(&path).map_err(failed)
            } else {
                temp_in(dir).map_err(failed)
            }
        };

        let output = match format {
            ExportFormat::Folder => Output::Folder,
            ExportFormat::Cbz => Output::Cbz(Box::new(ZipWriter::new(temp()?))),
            ExportFormat::Cb7 => {
                let mut writer =
                    ArchiveWriter::new(temp()?).map_err(|error| failed(io::Error::other(error)))?;
                // Level 0 of LZMA2 still searches, for 2% of a JPEG.
                let method = match level {
                    0 => EncoderConfiguration::new(EncoderMethod::COPY),
                    _ => Lzma2Options::from_level(level.into()).into(),
                };
                writer.set_content_methods(vec![method]);
                Output::Cb7(Box::new(writer))
            }
            ExportFormat::Epub => Output::Epub(Box::new(
                epub::Epub::new(temp()?, level, title).map_err(failed)?,
            )),
        };

        Ok(Self {
            path,
            level,
            names: HashSet::new(),
            broken: false,
            output,
            old,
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
        let key = fold(&name);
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

    /// Complete the output, replacing any file of that name.
    pub fn finish(self) -> Result<Written, ExportError> {
        let path = self.path;
        if self.broken {
            return Err(ExportError::Broken(path));
        }
        let failed = |error| ExportError::Write {
            path: path.clone(),
            error,
        };
        let temp = match self.output {
            Output::Folder => {
                return Ok(Written {
                    path,
                    not_deleted: None,
                });
            }
            Output::Cbz(zip) => zip.finish().map_err(|error| failed(error.into()))?,
            Output::Cb7(writer) => writer.finish().map_err(failed)?,
            Output::Epub(epub) if epub.is_empty() => return Err(ExportError::NoPages(path)),
            Output::Epub(epub) => epub.finish().map_err(failed)?,
        };
        persist(temp, &path).map_err(failed)?;
        let not_deleted = self.old.and_then(OldFile::delete);
        Ok(Written { path, not_deleted })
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

fn temp_in(dir: &Path) -> io::Result<NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    // tempfile makes files only the owner can read. Ask for the usual mode, the umask trims it.
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    builder.prefix(".nmanga-").suffix(".tmp").tempfile_in(dir)
}

/// A new file at `path` that is deleted again unless it goes through [`persist`].
fn create_in_place(path: &Path) -> io::Result<NamedTempFile> {
    let file = File::create_new(path)?;
    Ok(NamedTempFile::from_parts(
        file,
        TempPath::try_from_path(path)?,
    ))
}

/// The file that had the name of an output, moved aside while the new one is written. Dropping
/// this moves it back.
struct OldFile {
    path: PathBuf,
    /// Its name for now, if there was a file.
    aside: Option<PathBuf>,
}

impl OldFile {
    fn set_aside(path: &Path) -> io::Result<Self> {
        let aside = match path.symlink_metadata() {
            Ok(metadata) if metadata.is_dir() => return Err(io::ErrorKind::IsADirectory.into()),
            Ok(_) => {
                // The standard library has no other source of random numbers.
                let random = RandomState::new().build_hasher().finish() as u32;
                let mut aside = path.as_os_str().to_owned();
                // At the end, so that nothing takes it for another volume.
                aside.push(format!(".old-{random:08x}"));
                fs::rename(path, &aside)?;
                Some(aside.into())
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        Ok(Self {
            path: path.to_path_buf(),
            aside,
        })
    }

    /// Gives back the file and the error if it is still there.
    fn delete(mut self) -> Option<(PathBuf, io::Error)> {
        let aside = self.aside.take()?;
        let error = fs::remove_file(&aside).err()?;
        Some((aside, error))
    }
}

impl Drop for OldFile {
    fn drop(&mut self) {
        if let Some(aside) = self.aside.take() {
            // If this fails, the file is still there under its other name.
            let _ = fs::rename(aside, &self.path);
        }
    }
}

/// Puts a complete file under its final name, replacing what is there. One that was written in
/// place is renamed to itself, which only keeps it from being deleted.
fn persist(temp: NamedTempFile, path: &Path) -> io::Result<()> {
    // Callers delete their sources after this, so the data has to be on disk first.
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

/// Write a file so that it is either complete or as it was. One that is replaced keeps its
/// permissions, and a link stays a link.
pub fn write_bytes(path: &Path, data: &[u8]) -> io::Result<()> {
    write_with(path, |file| file.write_all(data))
}

/// [`write_bytes`] for data that is made while it is written.
pub fn write_with(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let target = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut temp = temp_in(dir_of(&target))?;
    write(temp.as_file_mut())?;
    if let Ok(metadata) = fs::metadata(&target) {
        temp.as_file().set_permissions(metadata.permissions())?;
    }
    temp.persist(target)?;
    Ok(())
}

/// Copy a file with its times, so that the copy is either complete or not there. A link that has the
/// name stays a link.
///
/// The system does it, which can share the data of both files instead of writing it again.
pub fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let to = to.canonicalize().unwrap_or_else(|_| to.to_path_buf());
    let time = fs::metadata(from)?.modified()?;
    let mut builder = tempfile::Builder::new();
    builder.prefix(".nmanga-").suffix(".tmp");
    // A file that is there already could not share anything.
    let copy = builder.make_in(dir_of(&to), |path| fs::copy(from, path))?;
    set_file_times(copy.path(), time).map_err(io::Error::other)?;
    copy.into_temp_path().persist(to)?;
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

/// For the text of an EPUB, which is worth to compress when the images are only stored.
fn text_options(level: u8) -> SimpleFileOptions {
    zip_options(if level == 0 { 6 } else { level })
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

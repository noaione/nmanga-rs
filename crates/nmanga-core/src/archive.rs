//! Reading the images of a folder, zip, rar, 7z or tar.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::num::NonZeroUsize;
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::{ptr, thread};

use bzip2::read::MultiBzDecoder;
use encoding_rs::SHIFT_JIS;
use flate2::read::MultiGzDecoder;
use lzma_rust2::XzReader;
use sevenz_rust2::{Archive, ArchiveReader, BlockDecoder, Password};
use tempfile::{NamedTempFile, SpooledTempFile, TempDir, spooled_tempfile};
use zip::ZipArchive;

/// What Python's `mimetypes` and its additions in `nmanga` call an image.
const IMAGE_EXTENSIONS: [&str; 26] = [
    "avif", "bmp", "gif", "heic", "heif", "ico", "ief", "jp2", "jpe", "jpeg", "jpg", "jxl", "pbm",
    "pgm", "png", "pnm", "ppm", "ras", "rgb", "svg", "tif", "tiff", "webp", "xbm", "xpm", "xwd",
];

/// The extensions of the archives looked for in a folder. The content decides what one really is.
pub const ARCHIVE_EXTENSIONS: [&str; 8] = ["cb7", "cbr", "cbt", "cbz", "7z", "rar", "tar", "zip"];

/// Code page 437 from byte 128 up, what a zip name is in when nothing else fits.
const CP437: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐\
                     └┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";

/// The signature of the record that ends a zip.
const ZIP_END: &[u8] = b"PK\x05\x06";

/// The size of that record without its comment.
const ZIP_END_LEN: u64 = 22;

/// The most that is unpacked into memory. A larger archive goes to a temporary file instead.
const MEMORY_LIMIT: usize = 512 * 1024 * 1024;

/// How many blocks of a 7z are unpacked at once. Each can need 64 MB.
const UNPACK_THREADS: usize = 6;

/// Why a source or one of its images could not be used.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// Missing, unreadable or damaged.
    #[error("cannot open {}: {error}", path.display())]
    Open {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    #[error("{} is not a folder, zip, rar, 7z or tar archive", path.display())]
    Unknown { path: PathBuf },
    #[error("{} is encrypted, which is not supported", path.display())]
    Encrypted { path: PathBuf },
    #[error(
        "{} holds {repeated} file(s) under a name that is used more than once. Unpack it and \
         rename them, or a page would be lost",
        path.display()
    )]
    RepeatedNames { path: PathBuf, repeated: usize },
    #[error("cannot read {image} from {}: {error}", path.display())]
    Read {
        path: PathBuf,
        image: String,
        #[source]
        error: io::Error,
    },
    #[error("{}: {reason}", path.display())]
    CommentUnsupported { path: PathBuf, reason: &'static str },
    /// The archive is as it was.
    #[error("cannot save the comment of {}: {error}", path.display())]
    SaveComment {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
}

/// One image of a [`Source`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// The full name inside the archive, or the file name in a folder. It is whatever the archive
    /// says, so never use it as a path.
    pub name: String,
    /// The last part of `name`.
    pub file_name: String,
    pub stem: String,
    /// In lower case, without the dot.
    pub extension: String,
    /// The file itself, for a folder.
    pub path: Option<PathBuf>,
    /// The uncompressed size of the image in bytes.
    pub size: u64,
    /// The position of the entry in its archive.
    index: usize,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    Folder,
    Zip,
    Rar,
    SevenZip,
    Tar,
}

/// The start and length of every image in one file, by its position in the archive.
type Places = HashMap<usize, (u64, u64)>;

/// How the images of a source are read.
#[derive(Debug)]
enum Reader {
    Folder,
    Zip(ZipArchive<BufReader<File>>),
    /// A tar that is not compressed holds its images as they are.
    Tar(File, Places),
    /// The rest cannot be read at random, so the first read unpacks every image.
    Packed(Kind, Option<Unpacked>),
}

#[derive(Debug)]
enum Unpacked {
    /// All in one, in memory if they fit.
    Together(SpooledTempFile, Places),
    /// A file for each image, named by its position in the archive.
    Apart(TempDir),
}

/// An image that was taken out of a source.
#[derive(Debug)]
pub enum Taken {
    Data(Vec<u8>),
    File(PathBuf),
}

impl Taken {
    /// Makes the file `to`, which cannot be there yet.
    pub fn save(self, to: &Path) -> io::Result<()> {
        match self {
            Self::Data(data) => File::create_new(to)?.write_all(&data),
            // Renaming would replace it.
            Self::File(_) if to.symlink_metadata().is_ok() => {
                Err(io::ErrorKind::AlreadyExists.into())
            }
            Self::File(file) => fs::rename(file, to),
        }
    }
}

/// A folder or an archive of images.
#[derive(Debug)]
pub struct Source {
    path: PathBuf,
    reader: Reader,
    images: Arc<[Image]>,
    /// Where to unpack each image into its own file.
    temp: Option<PathBuf>,
}

/// An entry that is a regular file.
struct Entry {
    index: usize,
    name: String,
    size: u64,
    encrypted: bool,
}

impl Source {
    /// Open a folder, or an archive whose kind is found from its content.
    ///
    /// This lists the images without unpacking anything.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ArchiveError> {
        let path = path.as_ref().to_path_buf();
        let failed = |error| ArchiveError::Open {
            path: path.clone(),
            error,
        };
        let encrypted = || ArchiveError::Encrypted { path: path.clone() };

        let metadata = fs::metadata(&path).map_err(failed)?;
        let kind = if metadata.is_dir() {
            Some(Kind::Folder)
        } else if metadata.is_file() {
            sniff(&path).map_err(failed)?
        } else {
            None
        };
        let Some(kind) = kind else {
            return Err(ArchiveError::Unknown { path });
        };

        let mut images = Vec::new();
        let (reader, entries) = match kind {
            Kind::Folder => {
                images = list_folder(&path).map_err(failed)?;
                (Reader::Folder, Vec::new())
            }
            Kind::Zip => {
                let file = BufReader::new(File::open(&path).map_err(failed)?);
                let mut archive = ZipArchive::new(file).map_err(|e| failed(e.into()))?;
                let entries = list_zip(&mut archive).map_err(failed)?;
                let repeated = zip_entry_count(&path, archive.central_directory_start())
                    .map_err(failed)?
                    .saturating_sub(archive.len());
                if repeated > 0 {
                    return Err(ArchiveError::RepeatedNames { path, repeated });
                }
                (Reader::Zip(archive), entries)
            }
            Kind::Rar => {
                let entries = list_rar(&path).map_err(|error| match error {
                    rar_reader::Error::Unsupported(rar_reader::Unsupported::EncryptedHeaders) => {
                        encrypted()
                    }
                    error => failed(io::Error::other(error)),
                })?;
                (Reader::Packed(kind, None), entries)
            }
            Kind::SevenZip => {
                let entries = list_7z(&path).map_err(|error| match error {
                    sevenz_rust2::Error::PasswordRequired => encrypted(),
                    // Without the AES feature, encrypted headers look like an unknown method.
                    sevenz_rust2::Error::UnsupportedCompressionMethod(method)
                        if method.contains("AES") =>
                    {
                        encrypted()
                    }
                    error => failed(io::Error::other(error)),
                })?;
                (Reader::Packed(kind, None), entries)
            }
            Kind::Tar => list_tar(&path).map_err(failed)?,
        };

        for entry in entries {
            if let Some(image) = image(entry.index, entry.name, None, entry.size) {
                if entry.encrypted {
                    return Err(encrypted());
                }
                images.push(image);
            }
        }
        images.sort_by(|a, b| natural_cmp(&a.name, &b.name));

        Ok(Self {
            path,
            reader,
            images: images.into(),
            temp: None,
        })
    }

    /// The images in natural order of their full names.
    ///
    /// The list is shared, so it can be walked while [`Source::read`] borrows the source.
    pub fn images(&self) -> Arc<[Image]> {
        Arc::clone(&self.images)
    }

    /// For a source whose images all get saved into `folder`. An archive that cannot be read at random is
    /// then unpacked right there, so [`Source::take`] only has to give the files.
    pub fn unpack_in(&mut self, folder: &Path) {
        self.temp = Some(folder.to_path_buf());
    }

    /// Read one of [`Source::images`], in any order.
    pub fn read(&mut self, image: &Image) -> Result<Vec<u8>, ArchiveError> {
        self.unpack_once(image)?;
        let result = match &mut self.reader {
            Reader::Folder => match &image.path {
                Some(file) => fs::read(file),
                None => Err(io::ErrorKind::NotFound.into()),
            },
            Reader::Zip(zip) => read_zip(zip, image.index),
            Reader::Tar(file, places) => read_place(file, places, image.index),
            Reader::Packed(_, Some(Unpacked::Together(file, places))) => {
                read_place(file, places, image.index)
            }
            Reader::Packed(_, Some(Unpacked::Apart(folder))) => {
                fs::read(folder.path().join(image.index.to_string()))
            }
            Reader::Packed(_, None) => unreachable!("it was unpacked above"),
        };
        result.map_err(|error| self.failed(&image.name, error))
    }

    /// Like [`Source::read`], but after [`Source::unpack_in`] it can give the file of the image. That is
    /// only there until the source is dropped, and an image can only be taken once.
    pub fn take(&mut self, image: &Image) -> Result<Taken, ArchiveError> {
        self.unpack_once(image)?;
        match &self.reader {
            Reader::Packed(_, Some(Unpacked::Apart(folder))) => {
                Ok(Taken::File(folder.path().join(image.index.to_string())))
            }
            _ => self.read(image).map(Taken::Data),
        }
    }

    fn failed(&self, image: &str, error: io::Error) -> ArchiveError {
        ArchiveError::Read {
            path: self.path.clone(),
            image: image.to_owned(),
            error,
        }
    }

    /// Unpacks what cannot be read at random, if that was not done yet.
    fn unpack_once(&mut self, image: &Image) -> Result<(), ArchiveError> {
        let Reader::Packed(kind, None) = self.reader else {
            return Ok(());
        };
        let wanted = self.images.iter().map(|image| image.index).collect();
        // A failure keeps nothing, so half an image is never served.
        let mut current = image.index;
        let done = match &self.temp {
            Some(folder) => unpack_apart(kind, &self.path, &wanted, folder, &mut current),
            None => unpack_together(kind, &self.path, &wanted, MEMORY_LIMIT, &mut current),
        };
        let done = done.map_err(|error| {
            let broken = self.images.iter().find(|image| image.index == current);
            self.failed(&broken.unwrap_or(image).name, error)
        })?;
        self.reader = Reader::Packed(kind, Some(done));
        Ok(())
    }

    /// The comment of a zip. Folders, 7z and tar have none, and the one of a rar cannot be read.
    pub fn comment(&self) -> Result<Option<String>, ArchiveError> {
        match &self.reader {
            Reader::Zip(zip) => {
                Ok(Some(decode_name(zip.comment())).filter(|comment| !comment.is_empty()))
            }
            Reader::Packed(Kind::Rar, _) => Err(ArchiveError::CommentUnsupported {
                path: self.path.clone(),
                reason: "the comment of a rar archive cannot be read",
            }),
            _ => Ok(None),
        }
    }

    /// Set the comment of a zip, or remove it with `None`.
    ///
    /// A new file is written next to the archive and renamed over it, so this closes the source.
    pub fn set_comment(self, comment: Option<&str>) -> Result<(), ArchiveError> {
        let Self { path, reader, .. } = self;
        let unsupported = |reason| ArchiveError::CommentUnsupported {
            path: path.clone(),
            reason,
        };
        let Reader::Zip(zip) = reader else {
            return Err(unsupported(
                "only a zip archive can have its comment changed",
            ));
        };
        let comment = comment.unwrap_or_default().as_bytes();
        let Ok(length) = u16::try_from(comment.len()) else {
            return Err(unsupported("a zip comment can be at most 65535 bytes"));
        };
        // Readers search for this from the end, and would take the comment for the archive.
        if comment.windows(ZIP_END.len()).any(|part| part == ZIP_END) {
            return Err(unsupported("the comment holds a zip signature"));
        }

        let old_length = zip.comment().len();
        // Windows cannot replace a file that is still open.
        drop(zip);
        replace_comment(&path, old_length, length, comment)
            .map_err(|error| ArchiveError::SaveComment { path, error })
    }
}

/// Whether `path` is a file that looks like a supported archive. It may still be damaged.
pub fn is_archive(path: &Path) -> bool {
    path.is_file() && matches!(sniff(path), Ok(Some(_)))
}

/// The folders and the archives in `folder`, in natural order. Without the `.nmanga-` folders, where a
/// run of a workflow keeps its pages until it is done.
pub fn collect_all_comics(folder: &Path) -> Result<Vec<PathBuf>, ArchiveError> {
    let failed = |error| ArchiveError::Open {
        path: folder.to_path_buf(),
        error,
    };
    let mut found = Vec::new();
    for entry in fs::read_dir(folder).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        if entry.file_name().to_string_lossy().starts_with(".nmanga-") {
            continue;
        }
        let path = entry.path();
        let comic = path.extension().is_some_and(|extension| {
            ARCHIVE_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        });
        if path.is_dir() || (comic && is_archive(&path)) {
            found.push(path);
        }
    }
    found.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    Ok(found)
}

/// The volumes in `folder` that a recursive command goes through, in natural order: the folders with
/// images right in them, and the archives of comics. Not a plain `.zip`, which can be anything.
pub fn collect_volumes(folder: &Path) -> Result<Vec<PathBuf>, ArchiveError> {
    let mut found = Vec::new();
    for path in collect_all_comics(folder)? {
        let is_volume = if path.is_dir() {
            !Source::open(&path)?.images().is_empty()
        } else {
            let extension = path.extension().unwrap_or_default();
            ["cbz", "cbr", "cb7"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        };
        if is_volume {
            found.push(path);
        }
    }
    Ok(found)
}

/// Compare names so that `p2` comes before `p10`.
///
/// Runs of ASCII digits compare as numbers and everything else by character. Names that are equal
/// that way, such as `p1` and `p01`, compare as plain text, so the order is total.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    /// Split off the leading digits, without their leading zeros.
    fn number(text: &[u8]) -> (&[u8], &[u8]) {
        let end = text.iter().position(|byte| !byte.is_ascii_digit());
        let (digits, rest) = text.split_at(end.unwrap_or(text.len()));
        let zeros = digits.iter().take_while(|&&digit| digit == b'0').count();
        (&digits[zeros..], rest)
    }

    // The bytes of UTF-8 sort like the characters they encode.
    let (mut left, mut right) = (a.as_bytes(), b.as_bytes());
    while let (Some(&x), Some(&y)) = (left.first(), right.first()) {
        let order = if x.is_ascii_digit() && y.is_ascii_digit() {
            let (m, n);
            (m, left) = number(left);
            (n, right) = number(right);
            m.len().cmp(&n.len()).then_with(|| m.cmp(n))
        } else {
            (left, right) = (&left[1..], &right[1..]);
            x.cmp(&y)
        };
        if order.is_ne() {
            return order;
        }
    }
    left.len().cmp(&right.len()).then_with(|| a.cmp(b))
}

/// The image an entry or a file is, if it is one.
fn image(index: usize, name: String, path: Option<PathBuf>, size: u64) -> Option<Image> {
    // Archives made on Windows may use either separator. A file in a folder is only itself.
    let file_name = match path {
        Some(_) => name.as_str(),
        None => name.rsplit(['/', '\\']).next()?,
    };
    // What macOS leaves behind.
    if file_name.starts_with("._") || name.split(['/', '\\']).any(|part| part == "__MACOSX") {
        return None;
    }
    // This also drops empty names, `.` and `..`.
    let (stem, extension) = file_name.rsplit_once('.')?;
    let extension = extension.to_ascii_lowercase();
    if stem.is_empty() || !IMAGE_EXTENSIONS.contains(&extension.as_str()) {
        return None;
    }
    Some(Image {
        file_name: file_name.to_string(),
        stem: stem.to_string(),
        extension,
        name,
        path,
        size,
        index,
    })
}

/// A name from a zip or a tar, which may not say what it is encoded in.
fn decode_name(bytes: &[u8]) -> String {
    if let Ok(name) = str::from_utf8(bytes) {
        return name.to_string();
    }
    if let Some(name) = SHIFT_JIS.decode_without_bom_handling_and_without_replacement(bytes) {
        return name.into_owned();
    }
    bytes
        .iter()
        .filter_map(|&byte| match byte.checked_sub(128) {
            None => Some(char::from(byte)),
            Some(high) => CP437.chars().nth(high.into()),
        })
        .collect()
}

fn first_bytes(reader: impl Read, count: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(count).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The kind of archive `path` is. An error means it could not be read or decompressed.
fn sniff(path: &Path) -> io::Result<Option<Kind>> {
    let head = first_bytes(File::open(path)?, 8)?;
    Ok(if head.starts_with(b"Rar!\x1a\x07") {
        Some(Kind::Rar)
    } else if head.starts_with(b"7z\xbc\xaf\x27\x1c") {
        Some(Kind::SevenZip)
    } else if head.starts_with(b"PK\x03\x04") || head.starts_with(ZIP_END) {
        Some(Kind::Zip)
    } else if is_tar(&first_bytes(tar_stream(path)?.0, 1024)?) {
        Some(Kind::Tar)
    } else if ends_like_zip(path)? {
        // A zip with something in front of it. Checked last, as a tar may end with a zip.
        Some(Kind::Zip)
    } else {
        None
    })
}

/// Whether `start`, the first 1024 bytes, begins a tar.
fn is_tar(start: &[u8]) -> bool {
    let Some(header) = start.get(..512) else {
        return false;
    };
    // The checksum counts its own field as spaces.
    let sum: u32 = header
        .iter()
        .enumerate()
        .map(|(at, &byte)| u32::from(if (148..156).contains(&at) { b' ' } else { byte }))
        .sum();
    let empty = start.len() == 1024 && start.iter().all(|&byte| byte == 0);
    empty || tar::Header::from_byte_slice(header).cksum().ok() == Some(sum)
}

fn ends_like_zip(path: &Path) -> io::Result<bool> {
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let search = ZIP_END_LEN + u64::from(u16::MAX);
    file.seek(SeekFrom::Start(length.saturating_sub(search)))?;
    let tail = first_bytes(file, search)?;
    Ok(tail.windows(ZIP_END.len()).any(|part| part == ZIP_END))
}

/// The bytes of a tar, decompressed if needed, and whether that was needed.
fn tar_stream(path: &Path) -> io::Result<(Box<dyn Read>, bool)> {
    let mut file = BufReader::new(File::open(path)?);
    let magic = file.fill_buf()?;
    let stream: Box<dyn Read> = if magic.starts_with(b"\x1f\x8b") {
        Box::new(MultiGzDecoder::new(file))
    } else if magic.starts_with(b"BZh") {
        Box::new(MultiBzDecoder::new(file))
    } else if magic.starts_with(b"\xfd7zXZ\0") {
        Box::new(XzReader::new(file, true))
    } else {
        return Ok((Box::new(file), false));
    };
    Ok((stream, true))
}

fn list_folder(path: &Path) -> io::Result<Vec<Image>> {
    let mut images = Vec::new();
    for (index, entry) in fs::read_dir(path)?.enumerate() {
        let entry = entry?;
        let file = entry.path();
        if file.is_file() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let size = entry.metadata()?.len();
            images.extend(image(index, name, Some(file), size));
        }
    }
    Ok(images)
}

fn list_zip(zip: &mut ZipArchive<BufReader<File>>) -> io::Result<Vec<Entry>> {
    let mut entries = Vec::new();
    for index in 0..zip.len() {
        let entry = zip.by_index_raw(index)?;
        if entry.is_file() {
            entries.push(Entry {
                index,
                name: decode_name(entry.name_raw()),
                size: entry.size(),
                encrypted: entry.encrypted(),
            });
        }
    }
    Ok(entries)
}

/// How many files the listing of a zip really holds. The `zip` crate silently keeps one per name.
fn zip_entry_count(path: &Path, listing: u64) -> io::Result<usize> {
    let mut file = BufReader::new(File::open(path)?);
    file.seek(SeekFrom::Start(listing))?;
    let mut count = 0;
    loop {
        let header = first_bytes(&mut file, 46)?;
        if header.len() < 46 || !header.starts_with(b"PK\x01\x02") {
            return Ok(count);
        }
        count += 1;
        // The name, the extra field and the comment follow.
        let length = |at: usize| i64::from(u16::from_le_bytes([header[at], header[at + 1]]));
        file.seek_relative(length(28) + length(30) + length(32))?;
    }
}

fn open_rar(path: &Path) -> rar_reader::Result<rar_reader::Archive<BufReader<File>>> {
    rar_reader::Archive::open_path(path, rar_reader::Limits::default())
}

fn list_rar(path: &Path) -> rar_reader::Result<Vec<Entry>> {
    Ok(open_rar(path)?
        .entries()
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.is_file())
        .map(|(index, entry)| Entry {
            index,
            name: entry.name.clone(),
            size: entry.size,
            encrypted: entry.encrypted,
        })
        .collect())
}

fn list_7z(path: &Path) -> Result<Vec<Entry>, sevenz_rust2::Error> {
    let archive = sevenz_rust2::Archive::open(path)?;
    Ok(archive
        .files
        .iter()
        .enumerate()
        .filter(|(_, entry)| {
            // 7-Zip keeps the Unix mode in the high half of the attributes.
            let link = entry.windows_attributes & 0x8000 != 0
                && (entry.windows_attributes >> 16) & 0o170000 == 0o120000;
            !entry.is_directory && !entry.is_anti_item && !link
        })
        .map(|(index, entry)| Entry {
            index,
            name: entry.name.clone(),
            size: entry.size,
            encrypted: archive.is_file_encrypted(index),
        })
        .collect())
}

/// List a tar, and find out whether its images can be read where they are.
fn list_tar(path: &Path) -> io::Result<(Reader, Vec<Entry>)> {
    let (stream, compressed) = tar_stream(path)?;
    if compressed {
        let mut tar = tar::Archive::new(stream);
        let (entries, _) = list_tar_entries(tar.entries()?)?;
        // The checksum of a compressed stream is only checked at its end.
        io::copy(&mut tar.into_inner(), &mut io::sink())?;
        return Ok((Reader::Packed(Kind::Tar, None), entries));
    }
    let mut tar = tar::Archive::new(BufReader::new(File::open(path)?));
    let (entries, places) = list_tar_entries(tar.entries_with_seek()?)?;
    let reader = match places {
        Some(places) => Reader::Tar(File::open(path)?, places),
        None => Reader::Packed(Kind::Tar, None),
    };
    Ok((reader, entries))
}

/// The files of a tar and where they are, or no places if one of them is sparse.
fn list_tar_entries<R: Read>(
    found: tar::Entries<'_, R>,
) -> io::Result<(Vec<Entry>, Option<Places>)> {
    let mut entries = Vec::new();
    let mut places = Some(Places::new());
    for (index, entry) in found.enumerate() {
        let entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_gnu_sparse() {
            places = None;
        } else if !kind.is_file() && !kind.is_contiguous() {
            continue;
        }
        if let Some(places) = &mut places {
            places.insert(index, (entry.raw_file_position(), entry.size()));
        }
        entries.push(Entry {
            index,
            name: decode_name(&entry.path_bytes()),
            size: entry.size(),
            encrypted: false,
        });
    }
    Ok((entries, places))
}

fn read_zip(zip: &mut ZipArchive<BufReader<File>>, index: usize) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    zip.by_index(index)?.read_to_end(&mut data)?;
    Ok(data)
}

fn read_place(file: &mut (impl Read + Seek), places: &Places, index: usize) -> io::Result<Vec<u8>> {
    let &(start, length) = places.get(&index).ok_or(io::ErrorKind::NotFound)?;
    file.seek(SeekFrom::Start(start))?;
    let data = first_bytes(file, length)?;
    if data.len() as u64 != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(data)
}

/// Copies an entry into a file.
type Copy<'a> = &'a mut dyn FnMut(&mut dyn Write) -> io::Result<()>;

/// Unpack into one file, in memory up to `limit` bytes. The bytes are counted as they come, not as the
/// archive says.
fn unpack_together(
    kind: Kind,
    path: &Path,
    wanted: &HashSet<usize>,
    limit: usize,
    current: &mut usize,
) -> io::Result<Unpacked> {
    let mut file = spooled_tempfile(limit);
    let mut places = Places::new();
    unpack(kind, path, wanted, current, &mut |index, copy| {
        let start = file.stream_position()?;
        copy(&mut file)?;
        let length = file.stream_position()? - start;
        places.insert(index, (start, length));
        Ok(length)
    })?;
    Ok(Unpacked::Together(file, places))
}

/// Unpack into a file for each entry, in a new folder in `folder`.
fn unpack_apart(
    kind: Kind,
    path: &Path,
    wanted: &HashSet<usize>,
    folder: &Path,
    current: &mut usize,
) -> io::Result<Unpacked> {
    let files = tempfile::Builder::new()
        .prefix(".nmanga-")
        .tempdir_in(folder)?;
    let save = |index: usize, copy: Copy<'_>| {
        let file = File::create_new(files.path().join(index.to_string()))?;
        // They come in small pieces.
        let mut file = BufWriter::with_capacity(1 << 20, file);
        copy(&mut file)?;
        file.flush()?;
        file.stream_position()
    };
    match kind {
        Kind::SevenZip => unpack_blocks(path, wanted, &save).map_err(|(index, error)| {
            *current = index.unwrap_or(*current);
            error
        })?,
        _ => unpack(kind, path, wanted, current, &mut { save })?,
    }
    Ok(Unpacked::Apart(files))
}

/// Unpack the blocks of a 7z on several threads. Only a solid one has many images in a block.
///
/// An error comes with the entry it is about, if that is known.
fn unpack_blocks(
    path: &Path,
    wanted: &HashSet<usize>,
    save: &(dyn Fn(usize, Copy<'_>) -> io::Result<u64> + Sync),
) -> Result<(), (Option<usize>, io::Error)> {
    let other = |error| (None, io::Error::other(error));
    let open = || File::open(path).map_err(|error| (None, error));
    let archive = Archive::read(&mut open()?, &Password::empty()).map_err(other)?;
    for (index, entry) in archive.files.iter().enumerate() {
        // These are in no block.
        if wanted.contains(&index) && !entry.has_stream {
            save(index, &mut |_| Ok(())).map_err(|error| (Some(index), error))?;
        }
    }
    let next = AtomicUsize::new(0);
    let work = || {
        let mut file = open()?;
        loop {
            let block = next.fetch_add(1, AtomicOrdering::Relaxed);
            if block >= archive.blocks.len() {
                return Ok(());
            }
            let mut current = None;
            let password = Password::empty();
            BlockDecoder::new(1, block, &archive, &password, &mut file)
                .for_each_entries(&mut |entry, data| {
                    let index = archive.files.iter().position(|file| ptr::eq(file, entry));
                    if let Some(index) = index.filter(|index| wanted.contains(index)) {
                        current = Some(index);
                        let length = save(index, &mut |file| io::copy(data, file).map(drop))?;
                        check_size(Some(entry.size), length)?;
                    }
                    Ok(true)
                })
                .map_err(|error| {
                    // No other thread has to go on.
                    next.store(archive.blocks.len(), AtomicOrdering::Relaxed);
                    (current, io::Error::other(error))
                })?;
        }
    };
    let cores = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let threads = cores.min(UNPACK_THREADS).min(archive.blocks.len());
    thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        let mut results = threads.into_iter().map(|thread| {
            let result = thread.join();
            result.unwrap_or_else(|panic| resume_unwind(panic))
        });
        results.try_for_each(|result| result)
    })
}

/// `size` is what the archive says, for the formats that do not check it.
fn check_size(size: Option<u64>, length: u64) -> io::Result<()> {
    if size.is_some_and(|size| size != length) {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// Give the `wanted` entries of an archive to `save` one after another, which says how long they were.
///
/// `current` is left at the entry being written, to name it if that fails.
fn unpack(
    kind: Kind,
    path: &Path,
    wanted: &HashSet<usize>,
    current: &mut usize,
    save: &mut dyn FnMut(usize, Copy<'_>) -> io::Result<u64>,
) -> io::Result<()> {
    match kind {
        // Read directly.
        Kind::Folder | Kind::Zip => {}
        Kind::Rar => {
            let mut rar = open_rar(path).map_err(io::Error::other)?;
            // In archive order, which a solid archive needs.
            for index in 0..rar.entries().len() {
                if wanted.contains(&index) {
                    *current = index;
                    save(index, &mut |file| {
                        rar.extract(index, file).map(drop).map_err(io::Error::other)
                    })?;
                }
            }
        }
        Kind::SevenZip => {
            let mut archive = ArchiveReader::new(File::open(path)?, Password::empty())
                .map_err(io::Error::other)?;
            // shortcut: the multithreaded decoder took about 40 ms for a few bytes. Measure it on
            // a large archive if unpacking one is slow.
            archive.set_thread_count(1);
            // Entries are handed out by reference, and names can repeat.
            let indexes: HashMap<_, _> = archive
                .archive()
                .files
                .iter()
                .enumerate()
                .map(|(index, entry)| (ptr::from_ref(entry), index))
                .collect();
            archive
                .for_each_entries(|entry, data| {
                    if let Some(&index) = indexes.get(&ptr::from_ref(entry))
                        && wanted.contains(&index)
                    {
                        *current = index;
                        let length = save(index, &mut |file| io::copy(data, file).map(drop))?;
                        check_size(Some(entry.size), length)?;
                    }
                    Ok(true)
                })
                .map_err(io::Error::other)?;
        }
        Kind::Tar => {
            let mut tar = tar::Archive::new(tar_stream(path)?.0);
            for (index, entry) in tar.entries()?.enumerate() {
                let mut entry = entry?;
                if wanted.contains(&index) {
                    *current = index;
                    let size = entry.size();
                    let length = save(index, &mut |file| io::copy(&mut entry, file).map(drop))?;
                    check_size(Some(size), length)?;
                }
            }
            io::copy(&mut tar.into_inner(), &mut io::sink())?;
        }
    }
    Ok(())
}

/// Copy the zip up to its comment, add the new one, and rename the copy over the original.
fn replace_comment(path: &Path, old_length: usize, length: u16, comment: &[u8]) -> io::Result<()> {
    // Replace the file itself, not a link to it.
    let path = path.canonicalize()?;
    let mut file = File::open(&path)?;
    let metadata = file.metadata()?;

    // The comment and its length are the last things in a zip, so nothing else has to change.
    let mut record = [0; ZIP_END_LEN as usize];
    let start = metadata.len().checked_sub(ZIP_END_LEN + old_length as u64);
    if let Some(start) = start {
        file.seek(SeekFrom::Start(start))?;
        file.read_exact(&mut record)?;
    }
    let Some(start) = start.filter(|_| {
        record.starts_with(ZIP_END)
            && usize::from(u16::from_le_bytes([record[20], record[21]])) == old_length
    }) else {
        return Err(io::Error::other("there is data after the end of the zip"));
    };
    file.rewind()?;

    let dir = path.parent().unwrap_or(Path::new("."));
    let mut copy = NamedTempFile::new_in(dir)?;
    io::copy(&mut file.take(start + ZIP_END_LEN - 2), copy.as_file_mut())?;
    copy.write_all(&length.to_le_bytes())?;
    copy.write_all(comment)?;
    // A temporary file is private, the archive may not be.
    copy.as_file().set_permissions(metadata.permissions())?;
    copy.as_file().sync_all()?;
    copy.persist(&path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bzip2::write::BzEncoder;
    use flate2::write::GzEncoder;
    use lzma_rust2::{XzOptions, XzWriter};
    use sevenz_rust2::{ArchiveEntry, ArchiveWriter, SourceReader};
    use std::io::Cursor;
    use tempfile::TempDir;
    use zip::write::{SimpleFileOptions, ZipWriter};

    type Files<'a> = &'a [(&'a str, &'a [u8])];

    /// Out of order, nested, and with things that are not pages.
    const FILES: Files = &[
        ("p10.jpg", b"ten"),
        ("p2.PNG", b"two"),
        ("ch10/p1.jxl", b"chapter ten"),
        ("ch2/p1.webp", b"chapter two"),
        ("deep/a/b/p3.jpeg", b"deep"),
        ("notes.txt", b"notes"),
        (".jpg", b"only an extension"),
        ("__MACOSX/p1.jpg", b"leftover"),
        ("ch2/._p1.webp", b"leftover"),
    ];

    const PAGES: Files = &[
        ("ch2/p1.webp", b"chapter two"),
        ("ch10/p1.jxl", b"chapter ten"),
        ("deep/a/b/p3.jpeg", b"deep"),
        ("p2.PNG", b"two"),
        ("p10.jpg", b"ten"),
    ];

    fn zip_of(files: Files) -> Vec<u8> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in files {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// The names go straight into the header, because `tar` refuses to write unsafe ones.
    fn tar_of(files: &[(&[u8], &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(Vec::new());
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.as_old_mut().name[..name.len()].copy_from_slice(name);
            header.set_size(data.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            tar.append(&header, *data).unwrap();
        }
        tar.into_inner().unwrap()
    }

    fn tar_named(files: Files) -> Vec<u8> {
        let files: Vec<_> = files.iter().map(|(n, d)| (n.as_bytes(), *d)).collect();
        tar_of(&files)
    }

    /// In two members, like `pigz` writes.
    fn gz(data: &[u8]) -> Vec<u8> {
        let (first, second) = data.split_at(data.len() / 2);
        [first, second]
            .into_iter()
            .flat_map(|part| {
                let mut out = GzEncoder::new(Vec::new(), Default::default());
                out.write_all(part).unwrap();
                out.finish().unwrap()
            })
            .collect()
    }

    fn bz2(data: &[u8]) -> Vec<u8> {
        let mut out = BzEncoder::new(Vec::new(), Default::default());
        out.write_all(data).unwrap();
        out.finish().unwrap()
    }

    fn xz(data: &[u8]) -> Vec<u8> {
        let mut out = XzWriter::new(Vec::new(), XzOptions::with_preset(1)).unwrap();
        out.write_all(data).unwrap();
        out.finish().unwrap()
    }

    fn sevenz_of(files: Files, solid: bool) -> Vec<u8> {
        let mut out = ArchiveWriter::new(Cursor::new(Vec::new())).unwrap();
        if solid {
            let entries = files.iter().map(|(n, _)| ArchiveEntry::new_file(n));
            let data = files.iter().map(|(_, d)| SourceReader::new(*d));
            out.push_archive_entries(entries.collect(), data.collect())
                .unwrap();
        } else {
            for (name, data) in files {
                out.push_archive_entry(ArchiveEntry::new_file(name), Some(*data))
                    .unwrap();
            }
        }
        out.finish().unwrap().into_inner()
    }

    fn crc32(data: &[u8]) -> u32 {
        !data.iter().fold(!0, |crc, &byte| {
            (0..8).fold(crc ^ u32::from(byte), |crc, _| {
                (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1))
            })
        })
    }

    fn rar_block(kind: u8, flags: u16, body: &[u8]) -> Vec<u8> {
        let mut block = vec![kind];
        block.extend(flags.to_le_bytes());
        block.extend((7 + body.len() as u16).to_le_bytes());
        block.extend(body);
        let mut out = (crc32(&block) as u16).to_le_bytes().to_vec();
        out.extend(block);
        out
    }

    /// A RAR 4 archive of stored files, written by hand as nothing free can create one.
    fn rar_of(files: Files, flags: u16) -> Vec<u8> {
        let mut out = b"Rar!\x1a\x07\x00".to_vec();
        out.extend(rar_block(0x73, 0, &[0; 6]));
        for (name, data) in files {
            let size = (data.len() as u32).to_le_bytes();
            let mut body = [size, size].concat();
            body.push(3); // made on Unix
            body.extend(crc32(data).to_le_bytes());
            body.extend([0; 4]); // time
            body.extend([29, 0x30]); // version and "stored"
            body.extend((name.len() as u16).to_le_bytes());
            body.extend(0o100644_u32.to_le_bytes());
            body.extend(name.as_bytes());
            out.extend(rar_block(0x74, 0x8000 | flags, &body));
            out.extend(*data);
        }
        out.extend(rar_block(0x7b, 0x4000, &[]));
        out
    }

    /// Every format, each saved under an extension that says something else.
    fn every_format(files: Files) -> Vec<(&'static str, Vec<u8>)> {
        let tar = tar_named(files);
        vec![
            ("zip.cbr", zip_of(files)),
            ("rar.cbz", rar_of(files, 0)),
            ("7z.zip", sevenz_of(files, false)),
            ("solid.tar", sevenz_of(files, true)),
            ("gz.cb7", gz(&tar)),
            ("bz2.jpg", bz2(&tar)),
            ("xz", xz(&tar)),
            ("tar.rar", tar),
        ]
    }

    fn save_as(dir: &TempDir, name: &str, data: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, data).unwrap();
        path
    }

    fn names(source: &Source) -> Vec<String> {
        source.images().iter().map(|i| i.name.clone()).collect()
    }

    /// Read back to front, so nothing depends on the order.
    fn assert_pages(source: &mut Source, pages: Files, case: &str) {
        let images = source.images();
        assert_eq!(images.len(), pages.len(), "{case}: {images:?}");
        for (image, (name, data)) in images.iter().zip(pages).rev() {
            assert_eq!(image.name, *name, "{case}");
            assert_eq!(source.read(image).unwrap(), *data, "{case}: {name}");
        }
    }

    #[test]
    fn natural_order() {
        let ordered = [
            "",
            "Ch 1",
            "a b",
            "ab",
            "ch2/p1",
            "ch10/p1",
            "p",
            "p01",
            "p1",
            "p1a",
            "p2",
            "p10",
            "p99999999999999999999999999",
            "p100000000000000000000000000",
            "é1",
        ];
        for (at, a) in ordered.iter().enumerate() {
            for (other, b) in ordered.iter().enumerate() {
                assert_eq!(natural_cmp(a, b), at.cmp(&other), "{a:?} and {b:?}");
            }
        }
    }

    #[test]
    fn every_format_is_found_listed_and_read() {
        let dir = TempDir::new().unwrap();
        for (file, data) in every_format(FILES) {
            let path = save_as(&dir, file, &data);
            assert!(is_archive(&path), "{file}");
            let mut source = Source::open(&path).unwrap();
            assert!(
                !matches!(source.reader, Reader::Packed(_, Some(_))),
                "{file}: listing unpacked"
            );
            let images = source.images();
            let parts: Vec<_> = images
                .iter()
                .map(|i| (&*i.file_name, &*i.stem, &*i.extension, i.path.is_none()))
                .collect();
            assert_eq!(parts[3], ("p2.PNG", "p2", "png", true), "{file}");
            assert_pages(&mut source, PAGES, file);
        }
    }

    #[test]
    fn folders_are_read_at_the_top_level() {
        let dir = TempDir::new().unwrap();
        for name in ["p10.jpg", "p2.JPG", "._p2.jpg", "notes.txt"] {
            save_as(&dir, name, name.as_bytes());
        }
        fs::create_dir(dir.path().join("folder.jpg")).unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/p1.jpg"), "nested").unwrap();

        let mut source = Source::open(dir.path()).unwrap();
        assert!(!is_archive(dir.path()));
        assert_eq!(source.images()[0].path, Some(dir.path().join("p2.JPG")));
        assert_eq!(source.comment().unwrap(), None);
        assert_pages(
            &mut source,
            &[("p2.JPG", b"p2.JPG"), ("p10.jpg", b"p10.jpg")],
            "folder",
        );
        assert!(matches!(
            source.set_comment(None),
            Err(ArchiveError::CommentUnsupported { .. })
        ));
    }

    #[test]
    fn unsafe_names_are_only_names() {
        const UNSAFE: Files = &[
            ("..\\..\\back.jpg", b"1"),
            ("../../dots.jpg", b"2"),
            ("/root.jpg", b"3"),
            ("..", b"4"),
            (".", b"5"),
            ("x/..", b"6"),
            ("x\\", b"7"),
        ];
        let dir = TempDir::new().unwrap();
        for (file, data) in every_format(UNSAFE) {
            let mut source = Source::open(save_as(&dir, file, &data)).unwrap();
            let images = source.images();
            let mut files: Vec<_> = images.iter().map(|i| &*i.file_name).collect();
            files.sort_unstable();
            assert_eq!(files, ["back.jpg", "dots.jpg", "root.jpg"], "{file}");
            for image in images.iter() {
                let (_, data) = UNSAFE
                    .iter()
                    .find(|(name, _)| name.ends_with(&image.file_name))
                    .unwrap();
                assert_eq!(source.read(image).unwrap(), *data, "{file}");
            }
        }
    }

    #[test]
    fn large_archives_go_to_a_temporary_file() {
        let dir = TempDir::new().unwrap();
        let mut packed = 0;
        for (file, data) in every_format(FILES) {
            let path = save_as(&dir, file, &data);
            let source = Source::open(&path).unwrap();
            let images = source.images();
            let wanted = images.iter().map(|image| image.index).collect();
            let Reader::Packed(kind, _) = source.reader else {
                continue;
            };
            packed += 1;
            let sizes: Vec<usize> = PAGES.iter().map(|(_, page)| page.len()).collect();
            let total = sizes.iter().sum();
            let missing = dir.path().join("missing");
            assert!(unpack_apart(kind, &path, &wanted, &missing, &mut 0).is_err());
            // Nothing in memory, the change in the middle of a page, and everything in memory.
            for limit in [0, sizes[0] + 1, total] {
                let unpacked = unpack_together(kind, &path, &wanted, limit, &mut 0).unwrap();
                let Unpacked::Together(mut pages, places) = unpacked else {
                    unreachable!()
                };
                assert_eq!(pages.is_rolled(), limit < total, "{file}: {limit}");
                // Backwards, as pages can be read in any order.
                for (image, (_, page)) in images.iter().zip(PAGES).rev() {
                    let read = read_place(&mut pages, &places, image.index).unwrap();
                    assert_eq!(read, *page, "{file}: {limit}");
                }
            }
        }
        // rar, 7z twice, and three kinds of compressed tar.
        assert!(packed >= 5, "{packed}");
    }

    #[test]
    fn images_are_taken_as_files() {
        let dir = TempDir::new().unwrap();
        let mut files = 0;
        // A 7z keeps an empty file apart from the others.
        const PAGES: Files = &[("p1.jpg", b"one"), ("p2.jpg", b""), ("p3.jpg", b"three")];
        for (file, data) in every_format(PAGES) {
            let mut source = Source::open(save_as(&dir, file, &data)).unwrap();
            let images = source.images();
            let to = TempDir::new().unwrap();
            source.unpack_in(to.path());
            for (image, (_, page)) in images.iter().zip(PAGES).rev() {
                let taken = source.take(image).unwrap();
                files += usize::from(matches!(taken, Taken::File(_)));
                let path = to.path().join(&image.file_name);
                taken.save(&path).unwrap();
                assert_eq!(fs::read(&path).unwrap(), *page, "{file}");
                // Never over another page.
                let again = Taken::File(path.clone()).save(&path).unwrap_err();
                assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
            }
            drop(source);
            assert_eq!(fs::read_dir(to.path()).unwrap().count(), images.len());
        }
        assert!(files >= 5 * PAGES.len(), "{files}");
    }

    #[test]
    fn names_that_are_not_utf8() {
        // "表" in Shift-JIS ends in a backslash byte, and 0x82 0x20 is not Shift-JIS.
        let sjis: &[u8] = b"\x95\x5c\x8e\x86.jpg";
        let cp437: &[u8] = b"caf\x82 .jpg";
        let mut zip = zip_of(&[("AAAA.jpg", b"1"), ("BBBBB.jpg", b"2")]);
        for (from, to) in [(&b"AAAA.jpg"[..], sjis), (b"BBBBB.jpg", cp437)] {
            // Both the local and the central header hold the name.
            for at in 0..zip.len() - from.len() {
                if zip[at..].starts_with(from) {
                    zip[at..at + from.len()].copy_from_slice(to);
                }
            }
        }
        let dir = TempDir::new().unwrap();
        for data in [zip, tar_of(&[(sjis, b"1"), (cp437, b"2")])] {
            let source = Source::open(save_as(&dir, "names", &data)).unwrap();
            assert_eq!(names(&source), ["café .jpg", "表紙.jpg"]);
        }
        assert_eq!(CP437.chars().count(), 128);
    }

    #[test]
    fn empty_archives_have_no_images() {
        let dir = TempDir::new().unwrap();
        for (file, data) in every_format(&[]) {
            let source = Source::open(save_as(&dir, file, &data)).unwrap();
            assert_eq!(names(&source), [""; 0], "{file}");
        }
    }

    #[test]
    fn other_files_are_unknown() {
        let dir = TempDir::new().unwrap();
        for data in [&b""[..], b"just some text", &[0; 100], &gz(b"text")] {
            let path = save_as(&dir, "other.cbz", data);
            assert!(!is_archive(&path));
            assert!(matches!(
                Source::open(&path),
                Err(ArchiveError::Unknown { .. })
            ));
        }
        assert!(matches!(
            Source::open(dir.path().join("missing")),
            Err(ArchiveError::Open { .. })
        ));
    }

    #[test]
    fn a_zip_with_a_prefix_and_a_tar_ending_in_a_zip() {
        let dir = TempDir::new().unwrap();
        let zip = zip_of(&[("p1.jpg", b"1")]);
        let prefixed = [b"#!/bin/sh\n", &zip[..]].concat();
        let source = Source::open(save_as(&dir, "prefixed", &prefixed)).unwrap();
        assert_eq!(names(&source), ["p1.jpg"]);

        let tar = tar_named(&[("p2.jpg", b"2"), ("last.cbz", &zip)]);
        let source = Source::open(save_as(&dir, "tar", &tar)).unwrap();
        assert_eq!(names(&source), ["p2.jpg"]);
    }

    #[test]
    fn a_name_used_twice_is_refused() {
        let dir = TempDir::new().unwrap();
        // The writer refuses to repeat a name, so change the second one afterwards.
        let mut zip = zip_of(&[("p1.jpg", b"one"), ("p2.jpg", b"two"), ("p3.jpg", b"three")]);
        for at in 0..zip.len() - 6 {
            if &zip[at..at + 6] == b"p2.jpg" {
                zip[at + 1] = b'1';
            }
        }
        for data in [zip.clone(), [b"prefix", &zip[..]].concat()] {
            let error = Source::open(save_as(&dir, "book.cbz", &data)).unwrap_err();
            assert!(
                matches!(error, ArchiveError::RepeatedNames { repeated: 1, .. }),
                "{error}"
            );
        }
    }

    /// Cut or changed anywhere, an archive must not panic. Cut, it must not give wrong data.
    #[test]
    fn damaged_archives() {
        const SMALL: Files = &[("p1.jpg", &[1; 600]), ("p2.jpg", b"second page")];
        let dir = TempDir::new().unwrap();
        for (file, data) in every_format(SMALL) {
            // A tar is mostly zeros, so most of its 10 KiB of positions are all alike.
            let step = if file == "tar.rar" { 13 } else { 1 };
            for length in (0..data.len()).step_by(step) {
                let path = save_as(&dir, file, &data[..length]);
                let Ok(mut source) = Source::open(&path) else {
                    continue;
                };
                let mut apart = Source::open(&path).unwrap();
                apart.unpack_in(dir.path());
                for image in source.images().iter() {
                    let (_, right) = SMALL.iter().find(|(n, _)| *n == image.name).unwrap();
                    for read in [source.read(image), apart.read(image)]
                        .into_iter()
                        .flatten()
                    {
                        assert_eq!(read, *right, "{file} cut at {length}");
                    }
                }
            }
            for at in (0..data.len()).step_by(step) {
                let mut changed = data.clone();
                changed[at] ^= 0xFF;
                let path = save_as(&dir, file, &changed);
                let Ok(mut source) = Source::open(&path) else {
                    continue;
                };
                for image in source.images().iter() {
                    let _ = source.read(image);
                }
            }
        }
    }

    #[test]
    fn the_damaged_image_is_named() {
        let dir = TempDir::new().unwrap();
        for (file, mut data) in [
            ("zip", zip_of(&[])),
            ("rar", rar_of(&[("p1.jpg", b"one"), ("p2.jpg", b"two")], 0)),
        ] {
            if file == "zip" {
                let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
                let stored =
                    SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
                for (name, page) in [("p1.jpg", "one"), ("p2.jpg", "two")] {
                    zip.start_file(name, stored).unwrap();
                    zip.write_all(page.as_bytes()).unwrap();
                }
                data = zip.finish().unwrap().into_inner();
            }
            let at = data.windows(3).position(|part| part == b"two").unwrap();
            data[at] = b'T';
            let mut source = Source::open(save_as(&dir, file, &data)).unwrap();
            let images = source.images();
            // Unpacking reads every page, so asking for the first finds the second.
            let asked = if file == "zip" { 1 } else { 0 };
            let error = source.read(&images[asked]).unwrap_err();
            assert!(
                matches!(&error, ArchiveError::Read { image, .. } if image == "p2.jpg"),
                "{error}"
            );
        }
    }

    #[test]
    fn encrypted_archives_are_refused() {
        // `7zz a -pa` of a one byte `p1.jpg`, without and with `-mhe=on`.
        const SEVENZ: &[u8] = b"\x37\x7a\xbc\xaf\x27\x1c\x00\x04\x0d\x45\xd3\x12\x10\x00\x00\x00\x00\x00\x00\x00\x6a\x00\x00\x00\x00\x00\x00\x00\x93\x01\xd5\x15\x33\xca\xd8\xab\xed\x03\xc5\x68\x11\xfd\xef\x5a\x69\xf6\x1d\xf4\x01\x04\x06\x00\x01\x09\x10\x00\x07\x0b\x01\x00\x02\x24\x06\xf1\x07\x01\x12\x53\x0f\xec\x4c\xc2\xea\x0e\xe4\xbf\xf4\xb5\x1b\xd1\x0a\x8b\x4f\x63\x46\x21\x21\x01\x00\x01\x00\x0c\x05\x01\x00\x08\x0a\x01\x83\x16\xdc\x8c\x00\x00\x05\x01\x19\x01\x00\x11\x0f\x00\x70\x00\x31\x00\x2e\x00\x6a\x00\x70\x00\x67\x00\x00\x00\x19\x04\x00\x00\x00\x00\x14\x0a\x01\x00\x5f\x8a\x5a\x33\xd0\x92\xdd\x01\x15\x06\x01\x00\x20\x80\xa4\x81\x00\x00";
        const HEADERS: &[u8] = b"\x37\x7a\xbc\xaf\x27\x1c\x00\x04\x29\x47\x42\x6d\x80\x00\x00\x00\x00\x00\x00\x00\x2e\x00\x00\x00\x00\x00\x00\x00\x3c\xcc\xe2\x3f\xc4\x89\xe6\x39\x05\xeb\x07\x23\x54\x37\xb5\x38\xe4\xb1\x74\xb3\xe9\x5e\xef\x74\x88\xc2\x3b\x60\x7a\xcc\x73\x1d\x9a\x00\x00\xca\x7b\x11\x47\x3b\xd3\x3c\xb7\x9e\xf3\x88\x84\xa9\x0d\xfb\x58\x19\xa1\x30\x0a\xc4\x08\xcb\xeb\xa6\x6d\x83\x48\xab\xa1\xdb\xbb\x85\xc7\xf1\x74\xff\xc7\x76\x38\xad\x60\xc0\x2e\x50\x4a\x47\xb4\xc5\x12\xe4\x7c\xff\x79\x10\x2e\x54\x7f\x1b\x03\x73\x1b\x76\xc0\xec\xac\xda\x80\xaf\xd7\x20\x5a\xbd\x9f\xaf\x21\x16\x3f\x08\x1a\xf8\x00\x6f\xf2\x63\x7d\xbb\xf9\xea\x4f\x90\xb9\xed\x96\x81\x9c\x4b\x17\x06\x10\x01\x09\x70\x00\x07\x0b\x01\x00\x01\x24\x06\xf1\x07\x01\x12\x53\x0f\xec\x5b\xc8\xbd\x03\x3e\x1d\x34\xa3\x29\x1a\x58\x48\xd8\xec\xda\x0c\x6a\x0a\x01\x25\xca\x70\xbd\x00\x00";

        let mut zip = zip_of(&[("p1.jpg", b"1")]);
        // Set the encryption flag of the local and the central header.
        zip[6] |= 1;
        let central = zip
            .windows(4)
            .position(|part| part == b"PK\x01\x02")
            .unwrap();
        zip[central + 8] |= 1;
        let rar = rar_of(&[("p1.jpg", b"1")], 0x04);

        let dir = TempDir::new().unwrap();
        for data in [&zip[..], &rar, SEVENZ, HEADERS] {
            let result = Source::open(save_as(&dir, "locked", data));
            assert!(
                matches!(result, Err(ArchiveError::Encrypted { .. })),
                "{result:?}"
            );
        }
    }

    #[test]
    fn a_zip_comment_is_set_replaced_and_removed() {
        let dir = TempDir::new().unwrap();
        let path = save_as(&dir, "book.cbz", &zip_of(FILES));
        let original = fs::read(&path).unwrap();
        #[cfg(unix)]
        let permissions = {
            use std::os::unix::fs::PermissionsExt;
            let permissions = fs::Permissions::from_mode(0o640);
            fs::set_permissions(&path, permissions.clone()).unwrap();
            permissions
        };

        for comment in [
            Some("a rather long first comment"),
            Some("短い"),
            None,
            Some("last"),
            Some(""),
        ] {
            Source::open(&path).unwrap().set_comment(comment).unwrap();
            let mut source = Source::open(&path).unwrap();
            let expected = comment.filter(|c| !c.is_empty());
            assert_eq!(source.comment().unwrap().as_deref(), expected);
            let zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
            assert_eq!(zip.comment(), expected.unwrap_or_default().as_bytes());
            assert_pages(&mut source, PAGES, "commented");
        }
        // Removing puts back the very same file, so nothing but the comment was touched.
        assert_eq!(fs::read(&path).unwrap(), original);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, permissions.mode());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_comment_goes_through_a_symlink() {
        let dir = TempDir::new().unwrap();
        let path = save_as(&dir, "book.cbz", &zip_of(&[("p1.jpg", b"1")]));
        let link = dir.path().join("link.cbz");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        Source::open(&link)
            .unwrap()
            .set_comment(Some("hi"))
            .unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        let source = Source::open(&path).unwrap();
        assert_eq!(source.comment().unwrap().as_deref(), Some("hi"));
    }

    #[test]
    fn a_refused_comment_changes_nothing() {
        let dir = TempDir::new().unwrap();
        let trailing = [zip_of(&[("p1.jpg", b"1")]), b"junk".to_vec()].concat();
        let long = "a".repeat(65536);
        for (data, comment) in [
            (trailing, "fine"),
            (zip_of(&[]), &*long),
            (zip_of(&[]), "PK\x05\x06"),
            (rar_of(&[], 0), "rar"),
            (tar_named(&[]), "tar"),
            (sevenz_of(&[], false), "7z"),
        ] {
            let path = save_as(&dir, "book", &data);
            let source = Source::open(&path).unwrap();
            source.set_comment(Some(comment)).unwrap_err();
            assert_eq!(fs::read(&path).unwrap(), data);
        }
        let rar = Source::open(save_as(&dir, "book", &rar_of(&[], 0))).unwrap();
        assert!(matches!(
            rar.comment(),
            Err(ArchiveError::CommentUnsupported { .. })
        ));
    }

    #[test]
    fn comics_are_folders_and_archives() {
        let dir = TempDir::new().unwrap();
        let zip = zip_of(&[]);
        for name in ["v10.cbz", "v2.CBR", "v3.cb7", "v4.zip", "v6.epub"] {
            save_as(&dir, name, &zip);
        }
        save_as(&dir, "v5.cbz", b"not an archive");
        for name in ["v1", ".nmanga-waiting-a1B2c3.tmp"] {
            fs::create_dir(dir.path().join(name)).unwrap();
        }

        let found = collect_all_comics(dir.path()).unwrap();
        let expected =
            ["v1", "v2.CBR", "v3.cb7", "v4.zip", "v10.cbz"].map(|name| dir.path().join(name));
        assert_eq!(found, expected);

        let volumes = |names: &[&str]| {
            let expected: Vec<PathBuf> = names.iter().map(|name| dir.path().join(name)).collect();
            assert_eq!(collect_volumes(dir.path()).unwrap(), expected);
        };
        volumes(&["v2.CBR", "v3.cb7", "v10.cbz"]);
        fs::write(dir.path().join("v1/p1.png"), "").unwrap();
        volumes(&["v1", "v2.CBR", "v3.cb7", "v10.cbz"]);
    }
}

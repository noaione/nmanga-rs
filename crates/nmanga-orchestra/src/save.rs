//! Saving: pages wait in a temporary folder next to their target, and are moved in, or packed
//! and moved in, when the whole run has worked.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use nmanga_core::archive::natural_cmp;
use nmanga_core::cancel::CancelToken;
use nmanga_core::export::{ExportFormat, Exporter};
use nmanga_core::naming::release_filename;
use nmanga_core::rename::fold;
use nmanga_core::times::set_file_times;
use tempfile::TempDir;

use crate::book::BookVolume;
use crate::graph::Scope;
use crate::nodes::Node;
use crate::run::{File, Observer, RunError, work_of};

/// The folder in a temporary folder for the files that were replaced. No page has this name.
const REPLACED: &str = "replaced";
/// The folder in a temporary folder for the pages of an archive. No archive has this name.
const PAGES: &str = "pages";

struct Target {
    /// Where files are moved into: the folder itself, or that of the archive.
    folder: PathBuf,
    /// The name of the archive that the pages are packed into.
    archive: Option<(OsString, Archive)>,
    temp: TempDir,
    names: Mutex<Vec<PathBuf>>,
}

/// What a save node writes for a volume.
pub(crate) struct SaveTarget {
    /// The folder, or the archive.
    pub path: PathBuf,
    pub archive: Option<Archive>,
}

pub(crate) struct Archive {
    format: ExportFormat,
    level: u8,
    /// Only an EPUB has one.
    title: String,
}

/// Where a node saves in a run, if it saves at all.
pub(crate) fn save_target(node: &Node, run: Scope) -> Option<SaveTarget> {
    // Each has a folder of the same name in the target.
    let inside = |target: &Path| match run {
        Scope::Folder(archive) if archive.is_file() => {
            target.join(archive.file_stem().unwrap_or_default())
        }
        Scope::Folder(folder) => target.join(folder.file_name().unwrap_or_default()),
        _ => target.to_path_buf(),
    };
    let volume = run.volume();
    match node {
        Node::SaveFolder(folder) => Some(SaveTarget {
            path: match volume {
                // Without the extension if it is an archive.
                Some(volume) if volume.folder.is_file() => {
                    folder.join(volume.folder.file_stem().unwrap_or_default())
                }
                Some(volume) => folder.join(volume.folder_name()),
                None => inside(folder),
            },
            archive: None,
        }),
        Node::SaveArchive {
            folder,
            format,
            level,
            name,
        } => {
            let name = name
                .clone()
                .or_else(|| volume.map(BookVolume::archive_title))?;
            let title = volume.map_or_else(|| name.clone(), |volume| volume.title.clone());
            let file = format!("{}.{format}", release_filename(&name));
            Some(SaveTarget {
                path: inside(folder).join(file),
                archive: Some(Archive {
                    format: *format,
                    level: *level,
                    title,
                }),
            })
        }
        _ => None,
    }
}

/// A folder or an archive that was saved.
#[derive(Debug)]
pub struct Saved {
    pub path: PathBuf,
    pub pages: usize,
}

/// The targets that already have files or exist, each with the name of its node.
pub(crate) fn with_files(
    saves: &[(usize, &str, SaveTarget)],
) -> Result<Vec<(String, PathBuf)>, RunError> {
    let mut full = Vec::new();
    for (_, node, target) in saves {
        let path = resolve(&target.path);
        let taken = match target.archive {
            Some(_) => path.symlink_metadata().is_ok(),
            None => path.is_dir() && has_files(&path).map_err(write_error(&path))?,
        };
        if taken {
            full.push(((*node).to_owned(), path));
        }
    }
    Ok(full)
}

pub(crate) struct Staging {
    targets: Vec<Target>,
    /// The target of each save step.
    of_step: HashMap<usize, usize>,
    /// The page that has each name, by folder and name as a disk without case sees them.
    taken: Mutex<HashMap<(String, String), PathBuf>>,
    force: bool,
}

fn write_error(path: &Path) -> impl Fn(io::Error) -> RunError + '_ {
    |error| RunError::Write {
        path: path.to_path_buf(),
        error,
    }
}

/// The folder as it is on the disk, as far as it exists.
fn resolve(folder: &Path) -> PathBuf {
    let existing = folder.ancestors().find(|path| path.exists());
    let resolved = existing.and_then(|existing| {
        let rest = folder.strip_prefix(existing).ok()?;
        let mut resolved = existing.canonicalize().ok()?;
        // Joining nothing would add a separator at the end.
        resolved.extend(rest);
        Some(resolved)
    });
    resolved.unwrap_or_else(|| folder.to_path_buf())
}

fn has_files(folder: &Path) -> io::Result<bool> {
    for entry in fs::read_dir(folder)? {
        if !entry?.file_type()?.is_dir() {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Staging {
    /// Makes a temporary folder for each target of the save steps. Without `force`, a target
    /// that has files or exists is refused.
    pub(crate) fn new(
        saves: Vec<(usize, &str, SaveTarget)>,
        force: bool,
    ) -> Result<Self, RunError> {
        let full = if force {
            Vec::new()
        } else {
            with_files(&saves)?
        };
        if !full.is_empty() {
            return Err(RunError::NotEmpty(full));
        }
        let mut staging = Self {
            targets: Vec::new(),
            of_step: HashMap::new(),
            taken: Mutex::default(),
            force,
        };
        for (step, _, target) in saves {
            let path = resolve(&target.path);
            let (folder, archive) = match target.archive {
                Some(archive) => {
                    let folder = path.parent().unwrap_or(Path::new(".")).to_path_buf();
                    let file = path.file_name().unwrap_or_default().to_owned();
                    (folder, Some((file, archive)))
                }
                None => (path.clone(), None),
            };
            // Two nodes may save into the same folder.
            let shared = staging.targets.iter().position(|other| {
                archive.is_none() && other.archive.is_none() && other.folder == folder
            });
            if let Some(at) = shared {
                staging.of_step.insert(step, at);
                continue;
            }
            // Next to the target, so that moving a file into it does not copy it.
            let beside = path.ancestors().skip(1).find(|path| path.is_dir());
            let temp = tempfile::Builder::new()
                .prefix(".nmanga-")
                .suffix(".tmp")
                .tempdir_in(beside.unwrap_or(Path::new(".")))
                .map_err(write_error(&path))?;
            if archive.is_some() {
                let pages = temp.path().join(PAGES);
                fs::create_dir(&pages).map_err(write_error(&pages))?;
            }
            staging.of_step.insert(step, staging.targets.len());
            staging.targets.push(Target {
                folder,
                archive,
                temp,
                names: Mutex::default(),
            });
        }
        Ok(staging)
    }

    /// Makes a folder for the pages that wait. It is next to the first target too, as they can need a
    /// lot of space, and the disk of the system may be small.
    pub(crate) fn stash(&self) -> Result<TempDir, RunError> {
        let beside = self
            .targets
            .first()
            .and_then(|target| target.temp.path().parent());
        // Without a target nothing is saved.
        let beside = beside.map_or_else(std::env::temp_dir, Path::to_path_buf);
        tempfile::Builder::new()
            .prefix(".nmanga-waiting-")
            .suffix(".tmp")
            .tempdir_in(&beside)
            .map_err(write_error(&beside))
    }

    /// Takes a page for the target of `step`, as `name`. `page` says where it came from.
    pub(crate) fn add(
        &self,
        step: usize,
        name: &Path,
        page: &Path,
        file: &File,
    ) -> Result<(), RunError> {
        let at = self.of_step[&step];
        let target = &self.targets[at];
        let whole = target.path();
        let key = (
            fold(&whole.to_string_lossy()),
            fold(&name.to_string_lossy()),
        );
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(first) = taken.insert(key, page.to_path_buf()) {
            return Err(RunError::SameName {
                name: whole.join(name),
                first,
                second: page.to_path_buf(),
            });
        }
        drop(taken);

        let staged = target.staged().join(name);
        match file {
            // The file as it was, with its time, like the commands copy one.
            File::Path(source) => copy(source, &staged),
            File::Bytes(data) => fs::write(&staged, data),
        }
        .map_err(write_error(&whole.join(name)))?;
        let mut names = target.names.lock().unwrap_or_else(PoisonError::into_inner);
        names.push(name.to_path_buf());
        Ok(())
    }

    /// Packs the archives, with `comment`, and moves everything into its target. After an error,
    /// the targets are as they were, or the error says where the files are that could not be put
    /// back.
    pub(crate) fn commit(
        self,
        comment: &str,
        cancel: &CancelToken,
        observer: &dyn Observer,
    ) -> Result<Vec<Saved>, RunError> {
        for (at, target) in self.targets.iter().enumerate() {
            // An archive belongs to one step.
            let step = self.of_step.iter().find(|(_, target)| **target == at);
            if let (Some(_), Some((&step, _))) = (&target.archive, step) {
                work_of(step, 1, observer, || {
                    target.pack(step, comment, cancel, observer)
                })?;
            }
        }
        let mut done = Vec::new();
        self.move_in(&mut done).map_err(|error| {
            let kept = self.take_back(done);
            if kept.is_empty() {
                return error;
            }
            RunError::Stuck {
                error: Box::new(error),
                kept,
            }
        })
    }

    /// Undoes the moves. If one fails, the temporary folders stay, as they can hold the only copy
    /// of a file that was replaced.
    fn take_back(self, done: Vec<Undo>) -> Vec<PathBuf> {
        let mut stuck = false;
        for undo in done.into_iter().rev() {
            match undo {
                Undo::Move { from, to } => stuck |= fs::rename(to, from).is_err(),
                // An empty folder that is left does no harm.
                Undo::Create(folder) => {
                    let _ = fs::remove_dir(folder);
                }
            }
        }
        if !stuck {
            return Vec::new();
        }
        self.targets
            .into_iter()
            .map(|target| target.temp.keep())
            .collect()
    }

    fn move_in(&self, done: &mut Vec<Undo>) -> Result<Vec<Saved>, RunError> {
        let mut saved = Vec::new();
        for target in &self.targets {
            let folder = &target.folder;
            let mut names = target.names.lock().unwrap_or_else(PoisonError::into_inner);
            names.sort();
            let pages = names.len();
            // An archive is one file, however many pages it has.
            let files = match &target.archive {
                Some((file, _)) if pages > 0 => vec![PathBuf::from(file)],
                _ => names.clone(),
            };
            if !files.is_empty() {
                let missing: Vec<&Path> = folder
                    .ancestors()
                    .take_while(|path| !path.exists())
                    .collect();
                for path in missing.into_iter().rev() {
                    fs::create_dir(path).map_err(write_error(path))?;
                    done.push(Undo::Create(path.to_path_buf()));
                }
            }
            let replaced = target.temp.path().join(REPLACED);
            for name in &files {
                let (from, to) = (target.temp.path().join(name), folder.join(name));
                match to.symlink_metadata() {
                    Ok(there) if there.is_dir() => {
                        return Err(write_error(&to)(io::ErrorKind::IsADirectory.into()));
                    }
                    // Checked before the run, so it has appeared since.
                    Ok(_) if !self.force => {
                        return Err(write_error(&to)(io::ErrorKind::AlreadyExists.into()));
                    }
                    Ok(_) => {
                        fs::create_dir_all(&replaced).map_err(write_error(&replaced))?;
                        move_file(to.clone(), replaced.join(name), done)?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(write_error(&to)(error)),
                }
                move_file(from, to, done)?;
            }
            saved.push(Saved {
                path: target.path(),
                pages,
            });
        }
        Ok(saved)
    }
}

impl Target {
    /// The folder or the archive that this is for.
    fn path(&self) -> PathBuf {
        match &self.archive {
            Some((file, _)) => self.folder.join(file),
            None => self.folder.clone(),
        }
    }

    fn staged(&self) -> PathBuf {
        match &self.archive {
            Some(_) => self.temp.path().join(PAGES),
            None => self.temp.path().to_path_buf(),
        }
    }

    /// Packs the pages of an archive into the temporary folder, in the order that `pack` takes.
    fn pack(
        &self,
        step: usize,
        comment: &str,
        cancel: &CancelToken,
        observer: &dyn Observer,
    ) -> Result<(), RunError> {
        let Some((file, archive)) = &self.archive else {
            return Ok(());
        };
        let mut names = self.names.lock().unwrap_or_else(PoisonError::into_inner);
        if names.is_empty() {
            return Ok(());
        }
        names.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
        let packed = self.temp.path().join(file);
        let mut exporter = Exporter::new(packed, archive.format, archive.level, &archive.title)?;
        exporter.set_comment(comment)?;
        for name in names.iter() {
            cancel.check()?;
            exporter.add_file(&name.to_string_lossy(), &self.staged().join(name))?;
            observer.page_packed(step);
        }
        exporter.finish()?;
        Ok(())
    }
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    // Not read here, as the system can share the data of both files.
    fs::copy(from, to)?;
    set_file_times(to, fs::metadata(from)?.modified()?).map_err(io::Error::other)
}

/// What to take back if a later move fails.
enum Undo {
    Move { from: PathBuf, to: PathBuf },
    Create(PathBuf),
}

fn move_file(from: PathBuf, to: PathBuf, done: &mut Vec<Undo>) -> Result<(), RunError> {
    fs::rename(&from, &to).map_err(write_error(&to))?;
    done.push(Undo::Move { from, to });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(path: &Path) -> SaveTarget {
        SaveTarget {
            path: path.to_path_buf(),
            archive: None,
        }
    }

    #[test]
    fn a_failed_move_takes_back_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("new/second"));
        fs::create_dir_all(first.join("p002.png")).unwrap();
        fs::write(first.join("p001.png"), "old").unwrap();
        let saves = vec![(0, "a", folder(&second)), (1, "b", folder(&first))];
        let staging = Staging::new(saves, true).unwrap();
        let page = |step, name: &str| {
            let data = File::Bytes(b"new".as_slice().into());
            let name = Path::new(name);
            staging.add(step, name, name, &data).unwrap();
        };
        page(0, "p001.png");
        page(1, "p001.png");
        // A folder has this name, which is found after the other pages were moved.
        page(1, "p002.png");
        assert!(matches!(
            staging.commit("", &CancelToken::default(), &()),
            Err(RunError::Write { .. })
        ));
        assert_eq!(fs::read(first.join("p001.png")).unwrap(), b"old");
        assert!(!dir.path().join("new").exists());
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }

    #[test]
    fn replaced_files_are_kept_if_they_cannot_be_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let saves = vec![(0, "a", folder(dir.path()))];
        let staging = Staging::new(saves, true).unwrap();
        let replaced = staging.targets[0].temp.path().join("p001.png");
        fs::write(&replaced, "old").unwrap();
        let undo = Undo::Move {
            from: dir.path().join("p001.png"),
            to: dir.path().join("gone/p001.png"),
        };
        let kept = staging.take_back(vec![undo]);
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read(&replaced).unwrap(), b"old");
        fs::remove_dir_all(&kept[0]).unwrap();
    }
}

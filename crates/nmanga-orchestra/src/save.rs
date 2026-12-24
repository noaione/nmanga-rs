//! Saving: pages wait in a temporary folder next to their target, and are moved in when the whole
//! run has worked.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use nmanga_core::rename::fold;
use nmanga_core::times::set_file_times;
use tempfile::TempDir;

use crate::book::BookVolume;
use crate::nodes::Node;
use crate::run::{File, RunError};

/// The folder in a temporary folder for the files that were replaced. No page has this name.
const REPLACED: &str = "replaced";

struct Target {
    folder: PathBuf,
    temp: TempDir,
    names: Mutex<Vec<PathBuf>>,
}

/// Where a node saves a volume, if it saves at all.
pub(crate) fn save_target(node: &Node, volume: Option<&BookVolume>) -> Option<PathBuf> {
    match node {
        Node::SaveFolder(folder) => Some(match volume {
            Some(volume) => folder.join(volume.folder_name()),
            None => folder.clone(),
        }),
        _ => None,
    }
}

/// A folder that was saved into.
#[derive(Debug)]
pub struct Saved {
    pub path: PathBuf,
    pub pages: usize,
}

/// The targets that already have files, each with the name of its node.
pub(crate) fn with_files(
    saves: &[(usize, &str, PathBuf)],
) -> Result<Vec<(String, PathBuf)>, RunError> {
    let mut full = Vec::new();
    for (_, node, folder) in saves {
        let folder = resolve(folder);
        if folder.is_dir() && has_files(&folder).map_err(write_error(&folder))? {
            full.push(((*node).to_owned(), folder));
        }
    }
    Ok(full)
}

pub(crate) struct Staging {
    targets: Vec<Target>,
    /// The target of each `save_folder` step.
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
    /// Makes a temporary folder for each target of the `save_folder` steps. Without `force`, a
    /// target that has files is refused.
    pub(crate) fn new(saves: &[(usize, &str, PathBuf)], force: bool) -> Result<Self, RunError> {
        let full = if force {
            Vec::new()
        } else {
            with_files(saves)?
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
        let mut folders: Vec<PathBuf> = Vec::new();
        for (step, _, folder) in saves {
            let (step, folder) = (*step, resolve(folder));
            // Two nodes may save into the same folder.
            let at = folders.iter().position(|other| *other == folder);
            let at = at.unwrap_or_else(|| {
                folders.push(folder);
                folders.len() - 1
            });
            staging.of_step.insert(step, at);
        }
        for folder in folders {
            // Next to the target, so that moving a file into it does not copy it.
            let beside = folder.ancestors().skip(1).find(|path| path.is_dir());
            let temp = tempfile::Builder::new()
                .prefix(".nmanga-")
                .suffix(".tmp")
                .tempdir_in(beside.unwrap_or(Path::new(".")))
                .map_err(write_error(&folder))?;
            staging.targets.push(Target {
                folder,
                temp,
                names: Mutex::default(),
            });
        }
        Ok(staging)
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
        let key = (
            fold(&target.folder.to_string_lossy()),
            fold(&name.to_string_lossy()),
        );
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(first) = taken.insert(key, page.to_path_buf()) {
            return Err(RunError::SameName {
                name: target.folder.join(name),
                first,
                second: page.to_path_buf(),
            });
        }
        drop(taken);

        let staged = target.temp.path().join(name);
        match file {
            // The file as it was, with its time, like the commands copy one.
            File::Path(source) => copy(source, &staged),
            File::Bytes(data) => fs::write(&staged, data),
        }
        .map_err(write_error(&target.folder.join(name)))?;
        let mut names = target.names.lock().unwrap_or_else(PoisonError::into_inner);
        names.push(name.to_path_buf());
        Ok(())
    }

    /// Moves every page into its target. After an error, the targets are as they were, or the
    /// error says where the files are that could not be put back.
    pub(crate) fn commit(self) -> Result<Vec<Saved>, RunError> {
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
            if !names.is_empty() {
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
            for name in names.iter() {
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
                path: folder.clone(),
                pages: names.len(),
            });
        }
        Ok(saved)
    }
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    fs::write(to, fs::read(from)?)?;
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

    #[test]
    fn a_failed_move_takes_back_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let (first, second) = (dir.path().join("first"), dir.path().join("new/second"));
        fs::create_dir_all(first.join("p002.png")).unwrap();
        fs::write(first.join("p001.png"), "old").unwrap();
        let saves = [(0, "a", second.clone()), (1, "b", first.clone())];
        let staging = Staging::new(&saves, true).unwrap();
        let page = |step, name: &str| {
            let data = File::Bytes(b"new".as_slice().into());
            let name = Path::new(name);
            staging.add(step, name, name, &data).unwrap();
        };
        page(0, "p001.png");
        page(1, "p001.png");
        // A folder has this name, which is found after the other pages were moved.
        page(1, "p002.png");
        assert!(matches!(staging.commit(), Err(RunError::Write { .. })));
        assert_eq!(fs::read(first.join("p001.png")).unwrap(), b"old");
        assert!(!dir.path().join("new").exists());
        let left: Vec<_> = fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(left.len(), 1, "{left:?}");
    }

    #[test]
    fn replaced_files_are_kept_if_they_cannot_be_put_back() {
        let dir = tempfile::tempdir().unwrap();
        let saves = [(0, "a", dir.path().to_path_buf())];
        let staging = Staging::new(&saves, true).unwrap();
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

//! Renaming many files without ever overwriting one.

use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use unicode_normalization::UnicodeNormalization;

/// One rename, as `(source, destination)`.
pub type Move = (PathBuf, PathBuf);

/// What [`apply_rename_order`] did, or would have done under `dry_run`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameResult {
    /// Every move in the order it is applied. Files that keep their name are left out.
    pub planned: Vec<Move>,
    /// The moves that were performed. Empty under `dry_run`.
    pub applied: Vec<Move>,
}

/// Why nothing, or not everything, was renamed.
///
/// Every variant except [`RenameError::Failed`] is found before the first rename, so the folder
/// is untouched.
#[derive(Debug, thiserror::Error)]
pub enum RenameError {
    #[error(
        "cannot rename, the same file is given more than once:{}",
        lines(.0, |path| name(path).to_string())
    )]
    DuplicateSource(Vec<PathBuf>),
    #[error(
        "cannot rename, no safe order exists:{}\nThese files would overwrite each other in a \
         cycle. Move them out of the way first, or change the starting index.",
        lines(.0, |(from, to)| format!("{}  ->  {}", name(from), name(to)))
    )]
    Cycle(Vec<Move>),
    #[error(
        "cannot rename, {} source file(s) do not exist:{}",
        .0.len(),
        lines(.0, |path| name(path).to_string())
    )]
    MissingSources(Vec<PathBuf>),
    /// Each entry is a destination and the sources that want it.
    #[error(
        "cannot rename, {} name(s) are wanted by more than one file:{}",
        .0.len(),
        lines(.0, |(to, sources)| {
            let sources: Vec<String> = sources.iter().map(|path| name(path).to_string()).collect();
            format!("{}  <-  {}", name(to), sources.join(", "))
        })
    )]
    DuplicateDestinations(Vec<(PathBuf, Vec<PathBuf>)>),
    #[error(
        "cannot rename, {} destination(s) are already taken by another file:{}",
        .0.len(),
        lines(.0, |path| name(path).to_string())
    )]
    Occupied(Vec<PathBuf>),
    #[error("cannot rename, failed to look at {}: {error}. Nothing was changed", path.display())]
    Inspect {
        path: PathBuf,
        #[source]
        error: io::Error,
    },
    /// A move failed part way, and the ones before it were undone as far as possible.
    #[error(
        "rename failed at {} -> {} ({error}){}",
        name(from),
        name(to),
        outcome(*rolled_back, still_displaced)
    )]
    Failed {
        from: PathBuf,
        to: PathBuf,
        #[source]
        error: io::Error,
        /// How many completed moves were undone.
        rolled_back: usize,
        /// `(original, current)` for the moves that could not be undone.
        still_displaced: Vec<Move>,
    },
}

fn name(path: &Path) -> std::path::Display<'_> {
    Path::new(path.file_name().unwrap_or(path.as_os_str())).display()
}

fn lines<T>(items: &[T], line: impl Fn(&T) -> String) -> String {
    items
        .iter()
        .map(|item| format!("\n  {}", line(item)))
        .collect()
}

fn outcome(rolled_back: usize, still_displaced: &[Move]) -> String {
    if still_displaced.is_empty() {
        return format!("\nrolled back all {rolled_back} completed move(s), nothing was changed");
    }
    format!(
        "\nrolled back {rolled_back} of {} completed move(s)\nSTILL DISPLACED, fix by hand:{}",
        rolled_back + still_displaced.len(),
        lines(still_displaced, |(original, current)| format!(
            "{} is now at {}",
            name(original),
            name(current)
        ))
    )
}

/// Order `moves` so that each file leaves its name before another one takes it.
///
/// This only orders, without looking at the file system, so names are compared exactly.
/// [`apply_rename_order`] does the validation.
///
/// Cycles are refused. They cannot be done as a series of renames, and going through temporary
/// names would hide that.
pub fn compute_rename_order(moves: &[Move]) -> Result<Vec<Move>, RenameError> {
    order(moves, moves)
}

/// `keys` holds `moves` with each path as the file system compares it.
fn order(moves: &[Move], keys: &[Move]) -> Result<Vec<Move>, RenameError> {
    let mut by_source: HashMap<&Path, usize> = HashMap::new();
    let mut repeated = Vec::new();
    for (index, (key, _)) in keys.iter().enumerate() {
        if by_source.insert(key, index).is_some() {
            repeated.push(moves[index].0.clone());
        }
    }
    if !repeated.is_empty() {
        return Err(RenameError::DuplicateSource(repeated));
    }

    #[derive(Clone, Copy)]
    enum State {
        New,
        InChain,
        Done,
    }
    let mut states = vec![State::New; moves.len()];
    let mut ordered = Vec::new();
    for start in 0..moves.len() {
        // A move waits for at most one other, the one holding its destination, so the
        // dependencies are walked as a chain instead of recursing over it.
        let mut chain = Vec::new();
        let mut next = Some(start);
        while let Some(index) = next {
            match states[index] {
                State::Done => break,
                State::InChain => {
                    // Whatever led into the cycle is not part of it.
                    let cycle = chain.iter().skip_while(|&&member| member != index);
                    return Err(RenameError::Cycle(
                        cycle.map(|&member: &usize| moves[member].clone()).collect(),
                    ));
                }
                State::New => {
                    states[index] = State::InChain;
                    chain.push(index);
                    let (from, to) = &moves[index];
                    next = by_source
                        .get(keys[index].1.as_path())
                        .copied()
                        // A file keeping its name, or only changing case, waits for nobody.
                        .filter(|&holder| from != to && holder != index);
                }
            }
        }
        for index in chain.into_iter().rev() {
            states[index] = State::Done;
            let (from, to) = &moves[index];
            if from != to {
                ordered.push(moves[index].clone());
            }
        }
    }
    Ok(ordered)
}

/// Validate and apply `moves`, undoing everything if a move fails part way.
///
/// Validation finishes before the first rename. No rename, including the undoing ones, replaces
/// an existing file. With `dry_run` it only validates and plans.
pub fn apply_rename_order(moves: &[Move], dry_run: bool) -> Result<RenameResult, RenameError> {
    let planned = validate(moves)?;
    if dry_run {
        return Ok(RenameResult {
            planned,
            applied: Vec::new(),
        });
    }
    execute(planned, rename_no_replace)
}

fn validate(moves: &[Move]) -> Result<Vec<Move>, RenameError> {
    let inspect = |path: &Path, error| RenameError::Inspect {
        path: path.to_path_buf(),
        error,
    };

    let mut missing = Vec::new();
    for (from, _) in moves {
        if !exists(from).map_err(|error| inspect(from, error))? {
            missing.push(from.clone());
        }
    }
    if !missing.is_empty() {
        return Err(RenameError::MissingSources(missing));
    }

    let mut folds: HashMap<PathBuf, bool> = HashMap::new();
    let mut key = |path: &Path| {
        let dir = dir_of(path);
        let fold = match folds.get(dir) {
            Some(&fold) => fold,
            None => {
                let fold = ignores_case(dir).map_err(|error| inspect(dir, error))?;
                folds.insert(dir.to_path_buf(), fold);
                fold
            }
        };
        Ok(if fold {
            folded(path)
        } else {
            path.to_path_buf()
        })
    };
    let keys = moves
        .iter()
        .map(|(from, to)| Ok((key(from)?, key(to)?)))
        .collect::<Result<Vec<Move>, RenameError>>()?;

    let planned = order(moves, &keys)?;

    // Files keeping their name count here, because they hold on to it.
    let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    let mut group_of: HashMap<&Path, usize> = HashMap::new();
    for ((from, to), (_, to_key)) in moves.iter().zip(&keys) {
        let group = *group_of.entry(to_key).or_insert_with(|| {
            groups.push((to.clone(), Vec::new()));
            groups.len() - 1
        });
        groups[group].1.push(from.clone());
    }
    groups.retain(|(_, sources)| sources.len() > 1);
    if !groups.is_empty() {
        return Err(RenameError::DuplicateDestinations(groups));
    }

    // An existing destination must be one of the files that is moving away.
    let sources: HashSet<&Path> = keys.iter().map(|(from, _)| from.as_path()).collect();
    let mut occupied = Vec::new();
    for ((from, to), (_, to_key)) in moves.iter().zip(&keys) {
        if from != to
            && exists(to).map_err(|error| inspect(to, error))?
            && !sources.contains(to_key.as_path())
        {
            occupied.push(to.clone());
        }
    }
    if !occupied.is_empty() {
        return Err(RenameError::Occupied(occupied));
    }

    Ok(planned)
}

/// `rename` is a parameter so the tests can fail a move at a chosen point.
fn execute(
    planned: Vec<Move>,
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<RenameResult, RenameError> {
    for (done, (from, to)) in planned.iter().enumerate() {
        let Err(error) = rename(from, to) else {
            continue;
        };
        let mut still_displaced = Vec::new();
        for (original, current) in planned[..done].iter().rev() {
            if rename(current, original).is_err() {
                still_displaced.push((original.clone(), current.clone()));
            }
        }
        // Application order reads better than the order of undoing.
        still_displaced.reverse();
        return Err(RenameError::Failed {
            from: from.clone(),
            to: to.clone(),
            error,
            rolled_back: done - still_displaced.len(),
            still_displaced,
        });
    }
    Ok(RenameResult {
        applied: planned.clone(),
        planned,
    })
}

pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    match rename_exclusive(from, to) {
        // This file system cannot do it in one step.
        Err(error) if error.kind() == ErrorKind::Unsupported => rename_checked(from, to),
        // Some file systems that ignore case see the file itself in the way of a new case.
        Err(error) if error.kind() == ErrorKind::AlreadyExists && same_entry(from, to)? => {
            fs::rename(from, to)
        }
        result => result,
    }
}

#[cfg(unix)]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    use rustix::io::Errno;

    match renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE) {
        // What kernels and file systems without this flag answer, exFAT on macOS for one.
        Err(Errno::INVAL | Errno::NOSYS | Errno::NOTSUP) => Err(ErrorKind::Unsupported.into()),
        result => Ok(result?),
    }
}

// shortcut: renamore does not use the `\\?\` form, so paths over 260 characters fail (and roll
// back). Prefix them here if that turns out to matter.
#[cfg(windows)]
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    renamore::rename_exclusive(from, to)
}

/// Check, then rename. Another program can still take the name in between.
fn rename_checked(from: &Path, to: &Path) -> io::Result<()> {
    if exists(to)? && !same_entry(from, to)? {
        return Err(ErrorKind::AlreadyExists.into());
    }
    fs::rename(from, to)
}

/// Unlike [`Path::exists`], this sees a dangling symlink, and does not hide errors.
fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Whether an existing `to` is only another spelling of the directory entry of `from`.
///
/// The listing tells it apart from a second file, or a hard link, with that exact name.
// shortcut: lists the folder on every call, index it if thousands of case-only renames get slow.
fn same_entry(from: &Path, to: &Path) -> io::Result<bool> {
    let Some(to_name) = to.file_name() else {
        return Ok(false);
    };
    Ok(folded(from) == folded(to) && !names_in(dir_of(to))?.contains(to_name))
}

/// The folder that `path` is in.
pub(crate) fn dir_of(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn names_in(dir: &Path) -> io::Result<HashSet<OsString>> {
    fs::read_dir(dir)?
        .map(|entry| entry.map(|entry| entry.file_name()))
        .collect()
}

/// A name as macOS and Windows compare it: without case, and on macOS an accent may be a character
/// of its own.
pub fn fold(name: &str) -> String {
    // Per character, because `str::to_lowercase` treats a final sigma differently.
    name.nfc().flat_map(char::to_lowercase).collect()
}

/// `path` with its file name as [`fold`] gives it. A name that is not UTF-8 is kept as it is.
fn folded(path: &Path) -> PathBuf {
    match path.file_name().and_then(OsStr::to_str) {
        Some(name) => path.with_file_name(fold(name)),
        None => path.to_path_buf(),
    }
}

/// Whether `dir` finds names regardless of case, without writing anything to it.
fn ignores_case(dir: &Path) -> io::Result<bool> {
    let names = names_in(dir)?;
    for name in names.iter().filter_map(|name| name.to_str()) {
        let swapped: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_lowercase() {
                    c.to_ascii_uppercase()
                } else {
                    c.to_ascii_lowercase()
                }
            })
            .collect();
        if swapped == name {
            continue;
        }
        // Two entries differing only in case can only exist where case matters.
        return Ok(!names.contains(OsStr::new(&swapped)) && exists(&dir.join(swapped))?);
    }
    // No name to try, so assume it does: that only refuses more.
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tempfile::{TempDir, tempdir};

    use super::*;

    fn page(number: i32) -> String {
        format!("Series - v01 - p{number:03}.jpg")
    }

    fn mapping(dir: &Path, pairs: &[(&str, &str)]) -> Vec<Move> {
        pairs
            .iter()
            .map(|(from, to)| (dir.join(from), dir.join(to)))
            .collect()
    }

    fn pages(dir: &Path, pairs: &[(i32, i32)]) -> Vec<Move> {
        pairs
            .iter()
            .map(|&(from, to)| (dir.join(page(from)), dir.join(page(to))))
            .collect()
    }

    fn shift(dir: &Path, numbers: std::ops::RangeInclusive<i32>, offset: i32) -> Vec<Move> {
        pages(dir, &numbers.map(|n| (n, n + offset)).collect::<Vec<_>>())
    }

    fn write(dir: &Path, name: &str, contents: &str) {
        fs::write(dir.join(name), contents).unwrap();
    }

    /// Pages 1 to 5, each with its own contents, so a clobbered file is a lost marker.
    fn folder() -> TempDir {
        let dir = tempdir().unwrap();
        for number in 1..=5 {
            write(dir.path(), &page(number), &format!("content-{number}"));
        }
        dir
    }

    /// Every file as name and contents.
    fn snapshot(dir: &Path) -> BTreeMap<String, String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .filter(|entry| entry.file_type().unwrap().is_file())
            // macOS keeps extended attributes in these on file systems without them.
            .filter(|entry| !entry.file_name().to_string_lossy().starts_with("._"))
            .map(|entry| {
                (
                    entry.file_name().to_string_lossy().into_owned(),
                    fs::read_to_string(entry.path()).unwrap(),
                )
            })
            .collect()
    }

    fn files(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|&(name, contents)| (name.to_owned(), contents.to_owned()))
            .collect()
    }

    /// What the file system does, found by writing, to check the code under test against.
    fn case_folding(dir: &Path) -> bool {
        write(dir, "case-probe", "");
        let folds = dir.join("CASE-PROBE").exists();
        fs::remove_file(dir.join("case-probe")).unwrap();
        folds
    }

    fn sources(moves: &[Move]) -> Vec<String> {
        moves
            .iter()
            .map(|(from, _)| name(from).to_string())
            .collect()
    }

    fn numbered(numbers: impl IntoIterator<Item = i32>) -> Vec<String> {
        numbers.into_iter().map(page).collect()
    }

    /// A move that fails on every platform, a folder into itself.
    fn impossible(dir: &Path) -> Move {
        fs::create_dir(dir.join("sub")).unwrap();
        (dir.join("sub"), dir.join("sub").join("inner"))
    }

    #[test]
    fn shift_right_is_descending() {
        let moves = compute_rename_order(&shift(Path::new(""), 1..=5, 1)).unwrap();
        assert_eq!(sources(&moves), numbered([5, 4, 3, 2, 1]));
    }

    #[test]
    fn shift_left_is_ascending() {
        let moves = compute_rename_order(&shift(Path::new(""), 1..=5, -1)).unwrap();
        assert_eq!(sources(&moves), numbered(1..=5));
    }

    #[test]
    fn right_shift_of_two_is_dependency_order() {
        let moves = compute_rename_order(&shift(Path::new(""), 2..=5, 2)).unwrap();
        assert_eq!(sources(&moves), numbered([4, 2, 5, 3]));
    }

    #[test]
    fn disjoint_names_keep_the_given_order() {
        let moves = compute_rename_order(&shift(Path::new(""), 1..=5, 100)).unwrap();
        assert_eq!(sources(&moves), numbered(1..=5));
    }

    #[test]
    fn identity_produces_no_moves() {
        let moves = compute_rename_order(&shift(Path::new(""), 1..=5, 0)).unwrap();
        assert!(moves.is_empty());
    }

    #[test]
    fn cycles_are_refused() {
        let dir = Path::new("");
        let reversal = pages(dir, &[(1, 5), (2, 4), (3, 3), (4, 2), (5, 1)]);
        let three = pages(dir, &[(1, 2), (2, 3), (3, 1)]);
        let beside_a_chain = pages(dir, &[(1, 2), (2, 1), (3, 4), (4, 5)]);
        for moves in [reversal, three, beside_a_chain] {
            let error = compute_rename_order(&moves).unwrap_err();
            assert!(matches!(error, RenameError::Cycle(_)), "{error}");
            assert!(error.to_string().contains(&page(1)), "{error}");
        }
    }

    #[test]
    fn a_cycle_lists_only_its_own_files() {
        let moves = pages(Path::new(""), &[(1, 2), (2, 3), (3, 2)]);
        let Err(RenameError::Cycle(cycle)) = compute_rename_order(&moves) else {
            panic!("expected a cycle");
        };
        assert_eq!(sources(&cycle), numbered([2, 3]));
    }

    #[test]
    fn long_chains_do_not_use_the_stack() {
        let mut moves = shift(Path::new(""), 1..=100_000, 1);
        let ordered = compute_rename_order(&moves).unwrap();
        assert_eq!(ordered.first(), moves.last());
        assert_eq!(ordered.last(), moves.first());

        moves.push((page(100_001).into(), page(1).into()));
        let error = compute_rename_order(&moves).unwrap_err();
        assert!(matches!(error, RenameError::Cycle(cycle) if cycle.len() == 100_001));
    }

    #[test]
    fn a_source_given_twice_is_refused() {
        let dir = folder();
        let before = snapshot(dir.path());
        for moves in [
            pages(dir.path(), &[(1, 8), (1, 9)]),
            pages(dir.path(), &[(1, 9), (1, 9)]),
        ] {
            for result in [
                compute_rename_order(&moves).map(|_| ()),
                apply_rename_order(&moves, false).map(|_| ()),
            ] {
                assert!(matches!(result, Err(RenameError::DuplicateSource(_))));
            }
        }
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn shifts_keep_every_page() {
        for (offset, order) in [(1, [5, 4, 3, 2, 1]), (-1, [1, 2, 3, 4, 5])] {
            let dir = folder();
            let moves = shift(dir.path(), 1..=5, offset);
            let result = apply_rename_order(&moves, false).unwrap();

            let expected: BTreeMap<_, _> = (1..=5)
                .map(|n| (page(n + offset), format!("content-{n}")))
                .collect();
            assert_eq!(snapshot(dir.path()), expected);
            assert_eq!(sources(&result.applied), numbered(order));
            assert_eq!(result.applied, result.planned);
        }
    }

    #[test]
    fn a_long_shift_on_disk_keeps_every_page() {
        let dir = tempdir().unwrap();
        for number in 1..=10_000 {
            write(dir.path(), &page(number), &number.to_string());
        }
        apply_rename_order(&shift(dir.path(), 1..=10_000, 1), false).unwrap();

        let expected: BTreeMap<_, _> = (1..=10_000).map(|n| (page(n + 1), n.to_string())).collect();
        assert_eq!(snapshot(dir.path()), expected);
    }

    #[test]
    fn a_reversal_leaves_the_folder_untouched() {
        let dir = folder();
        let before = snapshot(dir.path());
        // The second is what `shiftname --reverse` builds from numbered pages.
        for moves in [
            pages(dir.path(), &[(1, 5), (2, 4), (3, 3), (4, 2), (5, 1)]),
            pages(dir.path(), &[(5, 0), (4, 1), (3, 2), (2, 3), (1, 4)]),
        ] {
            let result = apply_rename_order(&moves, false);
            assert!(matches!(result, Err(RenameError::Cycle(_))));
        }
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn identity_is_a_no_op() {
        let dir = folder();
        let before = snapshot(dir.path());
        let result = apply_rename_order(&shift(dir.path(), 1..=5, 0), false).unwrap();
        assert!(result.planned.is_empty() && result.applied.is_empty());
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn a_dry_run_changes_nothing() {
        let dir = folder();
        let before = snapshot(dir.path());
        let result = apply_rename_order(&shift(dir.path(), 1..=5, 1), true).unwrap();
        assert_eq!(result.planned.len(), 5);
        assert!(result.applied.is_empty());
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn a_missing_source_is_refused() {
        let dir = folder();
        let before = snapshot(dir.path());
        let error = apply_rename_order(&pages(dir.path(), &[(1, 9), (7, 8)]), false).unwrap_err();
        assert!(matches!(error, RenameError::MissingSources(_)));
        assert!(error.to_string().contains(&page(7)), "{error}");
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn a_missing_destination_folder_is_refused() {
        let dir = folder();
        let before = snapshot(dir.path());
        let mut moves = shift(dir.path(), 1..=2, 10);
        moves.push((dir.path().join(page(3)), dir.path().join("gone").join("a")));
        let result = apply_rename_order(&moves, false);
        assert!(matches!(result, Err(RenameError::Inspect { .. })));
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn a_duplicate_destination_is_refused() {
        let dir = folder();
        let before = snapshot(dir.path());
        // The second takes the name of a file that stays where it is.
        for moves in [
            pages(dir.path(), &[(1, 9), (2, 9), (3, 3)]),
            pages(dir.path(), &[(1, 3), (3, 3)]),
        ] {
            let error = apply_rename_order(&moves, false).unwrap_err();
            assert!(matches!(error, RenameError::DuplicateDestinations(_)));
            assert!(error.to_string().contains(&page(1)), "{error}");
        }
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn a_foreign_file_on_a_destination_is_refused() {
        let dir = folder();
        write(dir.path(), &page(6), "FOREIGN");
        let before = snapshot(dir.path());
        let error = apply_rename_order(&shift(dir.path(), 1..=5, 1), false).unwrap_err();
        assert!(matches!(error, RenameError::Occupied(_)));
        assert!(error.to_string().contains(&page(6)), "{error}");
        assert_eq!(snapshot(dir.path()), before);
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_on_a_destination_is_refused() {
        let dir = folder();
        let link = dir.path().join(page(9));
        std::os::unix::fs::symlink("nowhere", &link).unwrap();
        let before = snapshot(dir.path());

        let result = apply_rename_order(&pages(dir.path(), &[(1, 9)]), false);
        assert!(matches!(result, Err(RenameError::Occupied(_))));
        for rename in [rename_no_replace, rename_checked] {
            let error = rename(&dir.path().join(page(1)), &link).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        }
        assert_eq!(snapshot(dir.path()), before);
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("nowhere"));
    }

    #[test]
    fn a_failure_on_the_first_move_changes_nothing() {
        let dir = folder();
        let before = snapshot(dir.path());
        let mut moves = vec![impossible(dir.path())];
        moves.extend(shift(dir.path(), 1..=5, 1));

        let error = apply_rename_order(&moves, false).unwrap_err();
        assert!(error.to_string().contains("nothing was changed"), "{error}");
        let RenameError::Failed {
            from,
            rolled_back,
            still_displaced,
            ..
        } = error
        else {
            panic!("expected a failed move");
        };
        assert_eq!(from, moves[0].0);
        assert_eq!(rolled_back, 0);
        assert!(still_displaced.is_empty());
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn a_failure_half_way_is_rolled_back() {
        let dir = folder();
        write(dir.path(), &page(7), "content-7");
        let before = snapshot(dir.path());
        let mut moves = shift(dir.path(), 1..=5, 1);
        moves.push(impossible(dir.path()));
        moves.extend(pages(dir.path(), &[(7, 8)]));

        let error = apply_rename_order(&moves, false).unwrap_err();
        assert!(matches!(
            &error,
            RenameError::Failed { rolled_back: 5, still_displaced, .. } if still_displaced.is_empty()
        ));
        assert_eq!(snapshot(dir.path()), before);
    }

    #[test]
    fn rolling_back_never_replaces_a_file() {
        let dir = folder();
        write(dir.path(), &page(7), "content-7");
        let mut moves = pages(dir.path(), &[(7, 8)]);
        moves.extend(shift(dir.path(), 1..=5, 1));
        let mut calls = 0;
        // 7, 5 and 4 move. Before 3 fails, something else takes the name page 4 just left, so
        // neither page 4 nor page 5 behind it can go back.
        let error = execute(validate(&moves).unwrap(), |from, to| {
            calls += 1;
            if calls == 4 {
                write(dir.path(), &page(4), "INTRUDER");
                return Err(ErrorKind::PermissionDenied.into());
            }
            rename_no_replace(from, to)
        })
        .unwrap_err();

        assert!(error.to_string().contains("STILL DISPLACED"), "{error}");
        let RenameError::Failed {
            rolled_back,
            still_displaced,
            ..
        } = error
        else {
            panic!("expected a failed move");
        };
        assert_eq!(rolled_back, 1);
        assert_eq!(still_displaced, pages(dir.path(), &[(5, 6), (4, 5)]));
        let expected: BTreeMap<_, _> = [
            (1, "content-1"),
            (2, "content-2"),
            (3, "content-3"),
            (4, "INTRUDER"),
            (5, "content-4"),
            (6, "content-5"),
            (7, "content-7"),
        ]
        .map(|(n, contents)| (page(n), contents.to_owned()))
        .into();
        assert_eq!(snapshot(dir.path()), expected);
    }

    #[test]
    fn neither_rename_replaces_a_file() {
        for rename in [rename_no_replace, rename_checked] {
            let dir = tempdir().unwrap();
            write(dir.path(), "source", "SOURCE");
            write(dir.path(), "destination", "DESTINATION");
            let error =
                rename(&dir.path().join("source"), &dir.path().join("destination")).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::AlreadyExists);
            assert_eq!(
                snapshot(dir.path()),
                files(&[("destination", "DESTINATION"), ("source", "SOURCE")])
            );
        }
    }

    #[test]
    fn a_change_of_case_is_not_a_conflict() {
        for rename in [rename_no_replace, rename_checked] {
            let dir = tempdir().unwrap();
            write(dir.path(), "page001.jpg", "PAGE");
            rename(
                &dir.path().join("page001.jpg"),
                &dir.path().join("PAGE001.jpg"),
            )
            .unwrap();
            assert_eq!(snapshot(dir.path()), files(&[("PAGE001.jpg", "PAGE")]));
        }

        let dir = tempdir().unwrap();
        write(dir.path(), "page001.jpg", "PAGE");
        let moves = mapping(dir.path(), &[("page001.jpg", "Page001.jpg")]);
        apply_rename_order(&moves, false).unwrap();
        assert_eq!(snapshot(dir.path()), files(&[("Page001.jpg", "PAGE")]));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn another_form_of_an_accent_is_not_a_conflict() {
        let dir = TempDir::new().unwrap();
        let [old, new] = ["Cafe\u{301}.png", "Caf\u{e9}.png"].map(|name| dir.path().join(name));
        fs::write(&old, "x").unwrap();
        apply_rename_order(&[(old, new.clone())], false).unwrap();
        let names = names_in(dir.path()).unwrap();
        assert_eq!(names, HashSet::from([new.file_name().unwrap().to_owned()]));
        assert_eq!(fs::read_to_string(new).unwrap(), "x");
    }

    #[test]
    fn case_is_detected_without_writing() {
        let dir = tempdir().unwrap();
        let folds = case_folding(dir.path());
        write(dir.path(), "page.jpg", "");
        assert_eq!(ignores_case(dir.path()).unwrap(), folds);
        assert_eq!(snapshot(dir.path()), files(&[("page.jpg", "")]));
    }

    #[test]
    fn destinations_differing_in_case_clash_only_where_case_is_ignored() {
        let dir = tempdir().unwrap();
        write(dir.path(), "a", "A");
        write(dir.path(), "b", "B");
        let folds = case_folding(dir.path());
        let result = apply_rename_order(&mapping(dir.path(), &[("a", "new"), ("b", "NEW")]), false);
        if folds {
            assert!(matches!(result, Err(RenameError::DuplicateDestinations(_))));
            assert_eq!(snapshot(dir.path()), files(&[("a", "A"), ("b", "B")]));
        } else {
            result.unwrap();
            assert_eq!(snapshot(dir.path()), files(&[("new", "A"), ("NEW", "B")]));
        }
    }

    #[test]
    fn a_chain_through_another_case_is_ordered() {
        let dir = tempdir().unwrap();
        write(dir.path(), "p1", "one");
        write(dir.path(), "p2", "two");
        // Where case is ignored, `p2` has to leave before `P2` can be taken.
        let moves = mapping(dir.path(), &[("p1", "P2"), ("p2", "p3")]);
        apply_rename_order(&moves, false).unwrap();
        assert_eq!(snapshot(dir.path()), files(&[("P2", "one"), ("p3", "two")]));
    }

    #[test]
    fn a_bare_name_is_in_the_current_folder() {
        assert_eq!(dir_of(Path::new("a.jpg")), Path::new("."));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_are_not_utf8_are_renamed() {
        use std::os::unix::ffi::OsStrExt;

        let dir = tempdir().unwrap();
        let first = dir.path().join(OsStr::from_bytes(b"p\xff1"));
        let second = dir.path().join(OsStr::from_bytes(b"p\xfe2"));
        let third = dir.path().join(OsStr::from_bytes(b"p\xfd3"));
        fs::write(&first, "one").unwrap();
        fs::write(&second, "two").unwrap();

        let moves = [(first, second.clone()), (second.clone(), third.clone())];
        apply_rename_order(&moves, false).unwrap();
        assert_eq!(fs::read_to_string(second).unwrap(), "one");
        assert_eq!(fs::read_to_string(third).unwrap(), "two");
    }
}

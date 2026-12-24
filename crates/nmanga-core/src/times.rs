//! Setting the times of a file.

use std::fs::{File, FileTimes};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Why the times of a file were not changed.
#[derive(Debug, thiserror::Error)]
#[error("cannot set the time of {}", path.display())]
pub struct SetTimeError {
    path: PathBuf,
    #[source]
    error: io::Error,
}

/// The moment `seconds` after 1970, or before it when negative. `None` if the system cannot
/// hold it.
pub fn unix_time(seconds: i64) -> Option<SystemTime> {
    let distance = Duration::from_secs(seconds.unsigned_abs());
    if seconds < 0 {
        UNIX_EPOCH.checked_sub(distance)
    } else {
        UNIX_EPOCH.checked_add(distance)
    }
}

/// Set the access and modification time of the file at `path`, and on Windows its creation time.
pub fn set_file_times(path: &Path, time: SystemTime) -> Result<(), SetTimeError> {
    let times = FileTimes::new().set_accessed(time).set_modified(time);
    #[cfg(windows)]
    let times = std::os::windows::fs::FileTimesExt::set_created(times, time);
    open(path)
        .and_then(|file| file.set_times(times))
        .map_err(|error| SetTimeError {
            path: path.to_path_buf(),
            error,
        })
}

/// The owner of a file can change its times without being able to write to it.
#[cfg(not(windows))]
fn open(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Asks for `FILE_WRITE_ATTRIBUTES` only, which a read-only file also gives.
#[cfg(windows)]
fn open(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    std::fs::OpenOptions::new().access_mode(0x100).open(path)
}

/// The year at UTC-8, as the Python version takes it.
pub fn current_year() -> u32 {
    let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(-8));
    let year = jiff::Timestamp::now().to_zoned_datetime(zone).year();
    u32::try_from(year).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seconds_count_both_ways() {
        let second = Duration::from_secs(1);
        assert_eq!(unix_time(1), Some(UNIX_EPOCH + second));
        assert_eq!(unix_time(-1), Some(UNIX_EPOCH - second));
    }
}

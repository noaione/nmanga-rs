//! Work on many things at once.

use std::cell::Cell;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use nmanga_image::codec::{self, Image, ImageError};
use nmanga_image::threads::{limit, share_of};

use crate::console;

thread_local! {
    /// Of the images that this thread opened for its item.
    static PIXELS: Cell<u64> = const { Cell::new(0) };
}

/// Opens the image that an item of [`run`] is about, and counts its pixels for the speed.
pub fn open(path: &Path) -> Result<Image, ImageError> {
    let image = codec::open(path)?;
    count(image.size());
    Ok(image)
}

/// Like [`open`], for the contents of a file.
pub fn open_bytes(data: impl Into<Arc<[u8]>>) -> Result<Image, ImageError> {
    let image = codec::open_bytes(data)?;
    count(image.size());
    Ok(image)
}

/// Counts the pixels of an image that an item of [`run`] made without opening one.
pub fn count((width, height): (u32, u32)) {
    PIXELS.set(PIXELS.get() + u64::from(width) * u64::from(height));
}

/// Calls `work` for each item, on up to `threads` threads, with a progress line. The results are
/// in the order of the items. After Ctrl+C no other item is started, and this gives an error.
pub fn run<T: Sync, R: Send>(
    label: &str,
    items: &[T],
    threads: u32,
    work: impl Fn(&T) -> R + Sync,
) -> color_eyre::Result<Vec<R>> {
    let cancel = console::watch_ctrl_c()?;
    let next = AtomicUsize::new(0);
    let results = Mutex::new(Vec::with_capacity(items.len()));
    let progress = console::progress(label, Some(items.len() as u64));
    let workers = items.len().min(threads as usize);
    let share = share_of(workers);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                limit(share);
                while !cancel.is_cancelled() {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else {
                        break;
                    };
                    let result = work(item);
                    let mut results = results.lock().unwrap_or_else(PoisonError::into_inner);
                    results.push((index, result));
                    progress.add_pixels(PIXELS.take());
                    progress.inc();
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    if results.len() < items.len() {
        let text = format!("{} of {} were done", results.len(), items.len());
        return Err(console::stopped(&text));
    }
    results.sort_by_key(|(index, _)| *index);
    Ok(results.into_iter().map(|(_, result)| result).collect())
}

#[cfg(test)]
mod tests {
    use std::thread::sleep;
    use std::time::Duration;

    use super::*;

    #[test]
    fn results_keep_their_order_and_threads_are_limited() {
        let items: Vec<u64> = (0..12).collect();
        for threads in [1, 3, 50] {
            let (running, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let results = run("Testing", &items, threads, |item| {
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                most.fetch_max(now, Ordering::SeqCst);
                // The first ones finish last.
                sleep(Duration::from_millis(12 - item));
                running.fetch_sub(1, Ordering::SeqCst);
                item * 2
            })
            .unwrap();
            assert_eq!(
                results,
                items.iter().map(|item| item * 2).collect::<Vec<_>>()
            );
            assert!(most.into_inner() <= threads as usize);
        }
        assert!(run("Testing", &[(); 0], 4, |()| ()).unwrap().is_empty());
    }
}

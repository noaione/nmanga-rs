//! How many threads one image may use.
//!
//! The libraries take all cores for each image. If several workers each have an image, that makes many
//! more threads than cores, and they only get in the way of each other.

use std::cell::{Cell, OnceCell};
use std::num::NonZeroUsize;
use std::thread::available_parallelism;

use rayon::{ThreadPool, ThreadPoolBuilder};

thread_local! {
    static LIMIT: Cell<Option<NonZeroUsize>> = const { Cell::new(None) };
    static POOL: OnceCell<Option<ThreadPool>> = const { OnceCell::new() };
}

/// For a worker, before its first image: how many threads its images may use.
pub fn limit(threads: usize) {
    LIMIT.set(Some(
        NonZeroUsize::new(threads).unwrap_or(NonZeroUsize::MIN),
    ));
}

/// The share of each worker, if there are so many of them. Rounded up, or 6 workers would leave 4 of 10
/// cores without work.
pub fn share_of(workers: usize) -> usize {
    cores().get().div_ceil(workers.max(1))
}

fn cores() -> NonZeroUsize {
    available_parallelism().unwrap_or(NonZeroUsize::MIN)
}

/// The limit of this thread. None if it may use what the library likes.
pub(crate) fn limited() -> Option<NonZeroUsize> {
    LIMIT.get().filter(|&limit| limit < cores())
}

/// Calls `work`, which uses `rayon`, with no more threads than the limit of this one.
pub(crate) fn in_pool<R: Send>(work: impl FnOnce() -> R + Send) -> R {
    let Some(limit) = limited() else {
        return work();
    };
    POOL.with(|pool| {
        let pool = pool.get_or_init(|| {
            let pool = ThreadPoolBuilder::new().num_threads(limit.get());
            pool.build().ok()
        });
        match pool {
            Some(pool) => pool.install(work),
            None => work(),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worker_only_uses_its_share() {
        assert_eq!(share_of(0), cores().get());
        assert_eq!(share_of(10_000), 1);
        assert_eq!(limited(), None);
        std::thread::spawn(|| {
            limit(1);
            if cores() > NonZeroUsize::MIN {
                assert_eq!(limited(), Some(NonZeroUsize::MIN));
                assert_eq!(in_pool(rayon::current_num_threads), 1);
            }
        })
        .join()
        .unwrap();
        // The others keep theirs.
        assert_eq!(limited(), None);
    }
}

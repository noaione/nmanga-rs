//! Small images of the pages, which are made in the background.

use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, available_parallelism};

use eframe::egui::{ColorImage, Context, TextureHandle, TextureOptions};
use nmanga_core::archive::{ArchiveError, Image, Source};
use nmanga_core::cancel::CancelToken;
use nmanga_image::codec;
use nmanga_image::resize::{ResizeTarget, resize};
use nmanga_image::threads::limit;

/// In pixels.
const WIDEST: u32 = 320;
/// Below this a page cannot be made out.
const NARROWEST: u32 = 72;
/// What all of them together may use, so that a large book does not fill the memory. In bytes.
const MOST: f64 = 256.0 * 1024.0 * 1024.0;

/// A width at which that many pages fit into [`MOST`], if there is one.
fn width_for(pages: usize) -> u32 {
    // 4 bytes for each pixel, of pages that are about 1.45 times as high as wide.
    let affordable = (MOST / (pages.max(1) as f64 * 4.0 * 1.45)).sqrt();
    (affordable as u32).clamp(NARROWEST, WIDEST)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Queue {
    waiting: BTreeSet<usize>,
    /// These come first.
    shown: Range<usize>,
}

impl Queue {
    fn next(&mut self) -> Option<usize> {
        let mut shown = self.waiting.range(self.shown.clone());
        let next = shown.next().or(self.waiting.first()).copied()?;
        self.waiting.remove(&next);
        Some(next)
    }
}

struct Shared {
    queue: Mutex<Queue>,
    /// Only one at a time reads, as some archives would be unpacked again by each one. The images are
    /// decoded without it.
    source: Mutex<Source>,
    images: Arc<[Image]>,
    width: u32,
    cancel: CancelToken,
}

type Made = (usize, Option<ColorImage>);

/// Reads a page in full size, in the background of what shows it.
#[derive(Clone)]
pub struct PageSource(Arc<Shared>);

impl PageSource {
    /// The RGB bytes of the page, and its size.
    pub fn read(&self, at: usize) -> Result<(Vec<u8>, (u32, u32)), String> {
        let data = lock(&self.0.source)
            .read(&self.0.images[at])
            .map_err(|error| error.to_string())?;
        let image = codec::open_bytes(data).map_err(|error| error.to_string())?;
        codec::rgb8(&image).map_err(|error| error.to_string())
    }
}

pub enum Thumbnail {
    Waiting,
    Failed,
    Ready(TextureHandle),
}

pub struct Thumbnails {
    shared: Arc<Shared>,
    made: Receiver<Made>,
    thumbnails: Vec<Thumbnail>,
    /// The page, size and whether it is at real size of the last large one that was asked for.
    asked: Option<(usize, [u32; 2], bool)>,
    making: Option<Receiver<Option<ColorImage>>>,
    large: Option<(usize, bool, Thumbnail)>,
}

fn load(name: String, image: Option<ColorImage>, context: &Context) -> Thumbnail {
    image.map_or(Thumbnail::Failed, |image| {
        Thumbnail::Ready(context.load_texture(name, image, TextureOptions::LINEAR))
    })
}

impl Thumbnails {
    pub fn start(path: &Path, context: &Context) -> Result<Self, ArchiveError> {
        let source = Source::open(path)?;
        let images = source.images();
        let count = images.len();
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                waiting: (0..count).collect(),
                shown: 0..0,
            }),
            source: Mutex::new(source),
            images,
            width: width_for(count),
            cancel: CancelToken::default(),
        });
        let (sender, made) = channel();
        let threads = available_parallelism().map_or(1, |cores| cores.get() - 1);
        for _ in 0..threads.clamp(1, 6) {
            let (shared, sender, context) = (shared.clone(), sender.clone(), context.clone());
            thread::spawn(move || {
                limit(1);
                shared.work(&sender, &context);
            });
        }
        Ok(Self {
            shared,
            made,
            thumbnails: (0..count).map(|_| Thumbnail::Waiting).collect(),
            asked: None,
            making: None,
            large: None,
        })
    }

    /// Takes over what was made since the last call.
    pub fn update(&mut self, context: &Context) {
        for (at, image) in self.made.try_iter() {
            self.thumbnails[at] = load(format!("page {at}"), image, context);
        }
    }

    pub fn get(&self, image: usize) -> &Thumbnail {
        self.thumbnails.get(image).unwrap_or(&Thumbnail::Failed)
    }

    pub fn page_source(&self) -> PageSource {
        PageSource(self.shared.clone())
    }

    /// A page that fills this many pixels, or at its real size. Its thumbnail stands in until that
    /// is made.
    ///
    /// Only one is made at a time, so that going through the pages quickly skips some.
    pub fn large(
        &mut self,
        at: usize,
        room: [u32; 2],
        real: bool,
        context: &Context,
    ) -> &Thumbnail {
        if let (Some(making), Some((page, _, is_real))) = (&self.making, self.asked) {
            match making.try_recv() {
                Err(TryRecvError::Empty) => {}
                made => {
                    let image = made.ok().flatten();
                    self.large =
                        Some((page, is_real, load("large page".to_owned(), image, context)));
                    self.making = None;
                }
            }
        }
        if self.making.is_none() && self.asked != Some((at, room, real)) {
            let (sender, receiver) = channel();
            let (shared, context) = (self.shared.clone(), context.clone());
            thread::spawn(move || {
                let [width, height] = room;
                let target = match real {
                    true => ResizeTarget::Multiply(1.0),
                    false => ResizeTarget::Fit { width, height },
                };
                // The window may be gone by now.
                let _ = sender.send(shared.make(at, target));
                context.request_repaint();
            });
            (self.asked, self.making) = (Some((at, room, real)), Some(receiver));
        }
        match &self.large {
            Some((page, is_real, large)) if *page == at && *is_real == real => large,
            _ => self.get(at),
        }
    }

    /// Whether the texture of the large page is ready for this mode.
    pub fn large_ready(&self, at: usize, real: bool) -> bool {
        matches!(&self.large, Some((page, is_real, Thumbnail::Ready(_))) if *page == at && *is_real == real)
    }

    #[cfg(test)]
    pub fn has_large(&self, at: usize) -> bool {
        matches!(self.large, Some((page, _, Thumbnail::Ready(_))) if page == at)
    }

    /// Makes those that are on the screen before the others.
    pub fn show_first(&self, shown: Range<usize>) {
        lock(&self.shared.queue).shown = shown;
    }
}

impl Drop for Thumbnails {
    fn drop(&mut self) {
        self.shared.cancel.cancel();
    }
}

impl Shared {
    fn work(&self, sender: &Sender<Made>, context: &Context) {
        while !self.cancel.is_cancelled() {
            let Some(next) = lock(&self.queue).next() else {
                return;
            };
            if sender
                .send((next, self.make(next, ResizeTarget::Width(self.width))))
                .is_err()
            {
                return;
            }
            context.request_repaint();
        }
    }

    /// No page gets larger than it is.
    fn make(&self, at: usize, target: ResizeTarget) -> Option<ColorImage> {
        let data = lock(&self.source).read(&self.images[at]).ok()?;
        let mut image = codec::open_bytes(data).ok()?;
        if target.size(image.size()).0 < image.size().0 {
            image = resize(&image, target, "area").ok()?;
        }
        let (pixels, (width, height)) = codec::rgb8(&image).ok()?;
        Some(ColorImage::from_rgb(
            [width as usize, height as usize],
            &pixels,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_shown_comes_first() {
        let mut queue = Queue {
            waiting: (0..6).collect(),
            shown: 3..5,
        };
        let order: Vec<usize> = std::iter::from_fn(|| queue.next()).collect();
        assert_eq!(order, [3, 4, 0, 1, 2, 5]);
    }

    #[test]
    fn many_pages_are_smaller() {
        assert_eq!(width_for(0), WIDEST);
        assert_eq!(width_for(200), WIDEST);
        assert!((90..WIDEST).contains(&width_for(2000)));
        assert_eq!(width_for(1_000_000), NARROWEST);
    }
}

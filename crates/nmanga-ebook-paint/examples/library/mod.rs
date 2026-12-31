//! All that `nmanga-ebook-paint` needs from an image library, here with `nmanga-image`. The tests use it too.

use std::any::Any;
use std::sync::Arc;

use nmanga_ebook_paint::{Images, Page, Picture, Pixels, Under};
use nmanga_image::codec::{self, Image};
use nmanga_image::resize::{ResizeTarget, resize};

pub struct Library;

/// An image of the book, as the library has it.
struct Loaded(Image);

impl Images for Library {
    fn open(&self, data: Vec<u8>) -> Result<Arc<dyn Picture>, String> {
        let image = codec::open_bytes(data).map_err(|error| error.to_string())?;
        Ok(Arc::new(Loaded(image)))
    }

    fn resize(&self, pixels: Pixels, (width, height): (u32, u32)) -> Result<Pixels, String> {
        let image = codec::from_pixels(pixels.data, pixels.size);
        let target = ResizeTarget::Exact { width, height };
        let image = image.and_then(|image| resize(&image, target, "lanczos3"));
        pixels_of(&image.map_err(|error| error.to_string())?)
    }
}

impl Picture for Loaded {
    fn size(&self) -> (u32, u32) {
        self.0.size()
    }

    fn has_alpha(&self) -> bool {
        self.0.has_alpha()
    }

    fn pixels(&self) -> Result<Pixels, String> {
        pixels_of(&codec::rgba8(&self.0).map_err(|error| error.to_string())?)
    }
}

fn pixels_of(image: &Image) -> Result<Pixels, String> {
    let data = image.tobytes().map_err(|error| error.to_string())?;
    let size = image.size();
    Ok(Pixels { data, size })
}

/// The page as one image.
pub fn whole(page: &Page) -> Result<Image, String> {
    let under = page.under.as_ref().map(|under| {
        // What `open` has made is given back.
        let under: &dyn Any = &**under;
        let Loaded(image) = under.downcast_ref().ok_or("an image of another library")?;
        Ok::<_, String>(image)
    });
    let under = under.transpose()?;
    let Some(over) = page.over.clone() else {
        return under.cloned().ok_or("an empty page".into());
    };
    let size = over.size;
    let flat = match under {
        Some(image) => {
            // shortcut: 8 bits for each color, `nmanga-ebook` keeps those that have more.
            let is_gray = codec::is_stored_gray(image);
            let image = match is_gray {
                true => codec::to_gray(image),
                false => codec::to_rgb(image),
            };
            let data = image.map_err(|error| error.to_string())?.tobytes();
            let data = data.map_err(|error| error.to_string())?;
            let channels = if is_gray { 1 } else { 3 };
            let under = Under {
                data: &data,
                channels,
            };
            over.flat(Some(under), false)
        }
        None => over.flat(None, false),
    };
    codec::from_pixels(flat.data, size).map_err(|error| error.to_string())
}

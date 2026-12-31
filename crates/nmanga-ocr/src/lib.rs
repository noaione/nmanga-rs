//! Reading lines of text from page images, without an image library.
//!
//! The caller decodes the page, and gives it as pixels. The detector is built in, and the reader
//! is a file that the user points to.

#![forbid(unsafe_code)]

pub mod det;
mod onnx;
pub mod rec;

pub use det::{Detector, TextBox};
pub use nmanga_core::contents::Line;
pub use onnx::OnnxError;
pub use rec::Reader;

/// Why reading text failed.
#[derive(Debug, thiserror::Error)]
pub enum OcrError {
    #[error("cannot read the model: {0}")]
    Read(String),
    #[error(transparent)]
    Onnx(#[from] OnnxError),
    #[error("cannot use the image: {0}")]
    Image(String),
    #[error("cannot use the model: {0}")]
    Model(String),
}

/// A page in RGB pixels, three bytes for each pixel from the left to the right and then down.
#[derive(Clone, Copy)]
pub struct Image<'a> {
    pub pixels: &'a [u8],
    pub width: u32,
    pub height: u32,
}

impl Image<'_> {
    pub fn check(&self) -> Result<(), OcrError> {
        let width = self.width as usize;
        let height = self.height as usize;
        if width == 0 || height == 0 {
            return Err(OcrError::Image("the image has no pixels".to_owned()));
        }
        let needed = width
            .checked_mul(height)
            .and_then(|count| count.checked_mul(3))
            .ok_or_else(|| OcrError::Image("the image is too large".to_owned()))?;
        if self.pixels.len() < needed {
            return Err(OcrError::Image(format!(
                "the image needs {needed} bytes for {width}x{height} pixels, but has {}",
                self.pixels.len()
            )));
        }
        Ok(())
    }
}

impl std::fmt::Debug for Image<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Image")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bytes", &self.pixels.len())
            .finish()
    }
}

/// Finds the lines on a page and reads their text.
pub fn read_lines(
    detector: &Detector,
    reader: &Reader,
    image: &Image<'_>,
) -> Result<Vec<Line>, OcrError> {
    let boxes = detector.detect(image)?;
    let mut lines = Vec::with_capacity(boxes.len());
    for text_box in &boxes {
        if let Some(line) = reader.read(image, text_box)? {
            lines.push(line);
        }
    }
    Ok(lines)
}

//! The OCR models that the window keeps loaded once a reader is chosen.

use std::path::Path;

use nmanga_ocr::{Detector, Reader};

/// The built-in detector and the reader model that is loaded from the file in the settings.
#[derive(Debug)]
pub struct Ocr {
    pub(crate) detector: Detector,
    pub(crate) reader: Reader,
}

impl Ocr {
    pub fn load(reader: &Path) -> Result<Self, String> {
        let reader = Reader::open(reader).map_err(|error| error.to_string())?;
        let detector = Detector::new().map_err(|error| error.to_string())?;
        Ok(Self { detector, reader })
    }
}

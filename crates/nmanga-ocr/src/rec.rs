//! Reading one line of text from a tilted box with the PP-OCRv6 reader.

use std::path::Path;

use rayon::prelude::*;

use crate::det::TextBox;
use crate::onnx::{FloatTensor, Model, Value};
use crate::{Image, Line, OcrError};

/// The characters of the reader, without the blank and space that the model has at either end.
const KEYS: &str = include_str!("../models/ppocrv6_keys.txt");
/// The height that every line is resized to.
const HEIGHT: usize = 48;
/// The widest line that the reader is given.
const WIDEST: usize = 3200;
/// How many lines are read in one run of the model.
const MAX_BATCH: usize = 4;
/// For a turned box, how much longer its line is taken to be than the box, because the detector
/// clips the ends of sideways lettering such as a vertical chapter heading.
const TURNED_LONGER: f32 = 1.5;
/// For a turned box, how much thinner its line is taken across the letters, to leave out the
/// banner or arrow around them.
const TURNED_THINNER: f32 = 0.85;

/// The reader model that the user points to.
#[derive(Debug)]
pub struct Reader {
    model: Model,
    keys: Vec<&'static str>,
}

impl Reader {
    /// Opens a reader ONNX file.
    pub fn open(path: &Path) -> Result<Self, OcrError> {
        let bytes = std::fs::read(path).map_err(|error| OcrError::Read(error.to_string()))?;
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, OcrError> {
        let model = Model::load(bytes)?;
        let keys: Vec<&'static str> = KEYS.lines().collect();
        if keys.is_empty() {
            return Err(OcrError::Model("the reader has no characters".to_owned()));
        }
        let classes = keys.len() + 2;
        if let Some(written) = model.output_last_dim()
            && written != classes as i64
        {
            return Err(OcrError::Model(format!(
                "the reader has {written} outputs, but {classes} are needed for its characters"
            )));
        }
        Ok(Self { model, keys })
    }

    pub fn character_count(&self) -> usize {
        self.keys.len()
    }

    /// Reads the text of one box, and keeps its place on the page.
    pub fn read(&self, image: &Image<'_>, text_box: &TextBox) -> Result<Option<Line>, OcrError> {
        let mut lines = self.read_many(image, std::slice::from_ref(text_box))?;
        Ok(lines.pop().flatten())
    }

    /// Reads a page of boxes. Lines with similar widths are read together, padded to the same
    /// width, so that the model is called once for each batch instead of once for each line.
    pub fn read_many(
        &self,
        image: &Image<'_>,
        boxes: &[TextBox],
    ) -> Result<Vec<Option<Line>>, OcrError> {
        image.check()?;
        let mut results: Vec<Option<Line>> = vec![None; boxes.len()];
        let mut work: Vec<(usize, usize, &TextBox, bool)> = Vec::new();
        for (at, text_box) in boxes.iter().enumerate() {
            if text_box.size[0] <= 0.0 || text_box.size[1] <= 0.0 {
                continue;
            }
            let turned = text_box.angle.abs() > std::f32::consts::FRAC_PI_4;
            let (longer, thinner) = if turned {
                (TURNED_LONGER, TURNED_THINNER)
            } else {
                (1.0, 1.0)
            };
            let width = ((text_box.size[0] * longer / (text_box.size[1] * thinner)) * HEIGHT as f32)
                .round()
                .clamp(1.0, WIDEST as f32) as usize;
            work.push((at, width, text_box, false));
            if turned {
                // The angle of a turned box does not say which way the letters run.
                work.push((at, width, text_box, true));
            }
        }
        work.sort_by_key(|&(at, width, _, flipped)| (width, at, flipped));
        let classes = self.keys.len() + 2;
        for chunk in work.chunks(MAX_BATCH) {
            let batch = chunk.len();
            let width = chunk
                .iter()
                .map(|&(_, width, _, _)| width)
                .max()
                .unwrap_or(1);
            let mut data = vec![0f32; batch * 3 * HEIGHT * width];
            data.par_chunks_mut(3 * HEIGHT * width)
                .zip(chunk.par_iter())
                .for_each(|(out, &(_, line_width, text_box, flipped))| {
                    crop_into(image, text_box, line_width, width, flipped, out);
                });
            let output = self.model.run(Value::Float(FloatTensor {
                shape: vec![batch, 3, HEIGHT, width],
                data,
            }))?;
            let tensor = match output {
                Value::Float(tensor) => tensor,
                Value::Int(_) => {
                    return Err(OcrError::Model(
                        "the reader made integers instead of probabilities".to_owned(),
                    ));
                }
            };
            if tensor.shape.len() != 3 || tensor.shape[0] != batch || tensor.shape[2] != classes {
                return Err(OcrError::Model(format!(
                    "the reader output shape {:?} does not match {batch} lines of {width} columns",
                    tensor.shape
                )));
            }
            let steps = tensor.shape[1];
            for (at, &(original, _, text_box, _)) in chunk.iter().enumerate() {
                let start = at * steps * classes;
                let probabilities = &tensor.data[start..start + steps * classes];
                let (text, confidence) = decode(probabilities, steps, classes, &self.keys);
                if !text.is_empty()
                    && results[original]
                        .as_ref()
                        .is_none_or(|line| confidence > line.confidence)
                {
                    results[original] = Some(Line {
                        text,
                        confidence,
                        center: text_box.center,
                        size: text_box.size,
                        angle: text_box.angle,
                    });
                }
            }
        }
        Ok(results)
    }
}

fn decode(probabilities: &[f32], steps: usize, classes: usize, keys: &[&str]) -> (String, f32) {
    let mut text = String::new();
    let mut scores = Vec::new();
    let mut previous = 0usize;
    for step in 0..steps {
        let row = &probabilities[step * classes..(step + 1) * classes];
        let mut best = 0usize;
        let mut best_score = f32::NEG_INFINITY;
        for (at, &score) in row.iter().enumerate() {
            if score > best_score {
                best = at;
                best_score = score;
            }
        }
        if best != 0 && best != previous {
            if best <= keys.len() {
                text.push_str(keys[best - 1]);
            } else if best == keys.len() + 1 {
                text.push(' ');
            }
            scores.push(best_score);
        }
        previous = best;
    }
    let confidence = if scores.is_empty() {
        0.0
    } else {
        scores.iter().sum::<f32>() / scores.len() as f32
    };
    (text, confidence)
}

/// Crops the tilted box from the page, straightens it, resizes it to 48 pixels high, and makes
/// the normalized BGR planes of the reader in `out`, which has room for `stride` pixels in each
/// row. What is past the line stays zero, as padding. A turned box is widened along its letters
/// and thinned across them, and `flipped` reads it the other way up.
fn crop_into(
    image: &Image<'_>,
    text_box: &TextBox,
    width: usize,
    stride: usize,
    flipped: bool,
    out: &mut [f32],
) {
    let (original_w, original_h) = (image.width as usize, image.height as usize);
    let turned = text_box.angle.abs() > std::f32::consts::FRAC_PI_4;
    let angle = if flipped {
        text_box.angle + std::f32::consts::PI
    } else {
        text_box.angle
    };
    let (sin, cos) = angle.sin_cos();
    let (longer, thinner) = if turned {
        (TURNED_LONGER, TURNED_THINNER)
    } else {
        (1.0, 1.0)
    };
    let half_w = text_box.size[0] * longer / 2.0;
    let half_h = text_box.size[1] * thinner / 2.0;
    let plane = HEIGHT * stride;
    for (channel, plane) in out.chunks_mut(plane).enumerate() {
        let source_channel = 2 - channel;
        for y in 0..HEIGHT {
            let v = ((y as f32 + 0.5) / HEIGHT as f32 * 2.0 - 1.0) * half_h;
            let row = &mut plane[y * stride..y * stride + width];
            for (x, out) in row.iter_mut().enumerate() {
                let u = ((x as f32 + 0.5) / width as f32 * 2.0 - 1.0) * half_w;
                let px = text_box.center[0] + u * cos - v * sin;
                let py = text_box.center[1] + u * sin + v * cos;
                let px = px.clamp(0.0, original_w.saturating_sub(1) as f32);
                let py = py.clamp(0.0, original_h.saturating_sub(1) as f32);
                let x0 = px.floor() as usize;
                let y0 = py.floor() as usize;
                let x1 = (x0 + 1).min(original_w - 1);
                let y1 = (y0 + 1).min(original_h - 1);
                let fx = px - x0 as f32;
                let fy = py - y0 as f32;
                let sample = |sx: usize, sy: usize| -> f32 {
                    let at = (sy * original_w + sx) * 3 + source_channel;
                    f32::from(image.pixels[at])
                };
                let top = sample(x0, y0) * (1.0 - fx) + sample(x1, y0) * fx;
                let bottom = sample(x0, y1) * (1.0 - fx) + sample(x1, y1) * fx;
                let value = top * (1.0 - fy) + bottom * fy;
                *out = (value / 255.0 - 0.5) / 0.5;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_characters_are_one_for_each_output() {
        let keys: Vec<&str> = KEYS.lines().collect();
        assert_eq!(keys.len(), 18_708);
        assert!(keys.iter().all(|key| key.chars().count() == 1));
        assert_eq!(keys[0], "!");
        assert_eq!(keys[6], "'");
        assert_eq!(keys[keys.len() - 1], "🛅");
    }

    #[test]
    fn ctc_keeps_a_letter_after_a_blank() {
        let keys = ["a", "b"];
        // Classes are blank, a, b, space.
        let mut scores = vec![0f32; 4 * 4];
        let at = |step: usize, class: usize| step * 4 + class;
        scores[at(0, 0)] = 1.0; // blank
        scores[at(1, 1)] = 0.8; // a
        scores[at(2, 0)] = 0.9; // blank
        scores[at(3, 1)] = 0.7; // a after a blank is kept again
        let (text, confidence) = decode(&scores, 4, 4, &keys);
        assert_eq!(text, "aa");
        assert!((confidence - 0.75).abs() < 1e-6);

        let mut scores = vec![0f32; 2 * 4];
        scores[0] = 0.6; // not the best at step 0
        scores[1] = 0.9; // best is a
        scores[4 + 2] = 0.8; // best is b
        let (text, confidence) = decode(&scores, 2, 4, &keys);
        assert_eq!(text, "ab");
        assert!((confidence - 0.85).abs() < 1e-6);
    }
}

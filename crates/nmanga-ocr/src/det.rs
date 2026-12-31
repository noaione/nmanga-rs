//! Finding the tilted boxes of text lines on a page with the built-in PP-OCRv6 tiny detector.

use std::collections::VecDeque;

use rayon::prelude::*;

use crate::onnx::{FloatTensor, Model, Value};
use crate::{Image, OcrError};

const MODEL: &[u8] = include_bytes!("../models/PP-OCRv6_tiny_det.onnx");

/// The longest side that the page is resized to.
const LONGEST: usize = 1280;
/// Both sides of the model input are a multiple of this.
const MULTIPLE: usize = 32;
/// A pixel of the map counts as text from this probability.
const PIXEL_THRESHOLD: f32 = 0.2;
/// A box counts from this mean probability.
const BOX_THRESHOLD: f32 = 0.45;
/// How much the boxes grow to take all of the letters.
const UNCLIP_RATIO: f32 = 1.4;
/// The most boxes kept.
const MAX_BOXES: usize = 3000;

/// One line of text found on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct TextBox {
    /// In pixels, on the original page.
    pub center: [f32; 2],
    /// In pixels, along and across the line.
    pub size: [f32; 2],
    /// In radians, the turn of the line from upright.
    pub angle: f32,
    pub confidence: f32,
}

/// The built-in detector.
#[derive(Debug)]
pub struct Detector {
    model: Model,
}

impl Detector {
    pub fn new() -> Result<Self, OcrError> {
        Ok(Self {
            model: Model::load(MODEL)?,
        })
    }

    /// Finds the boxes of the lines of text on a page.
    pub fn detect(&self, image: &Image<'_>) -> Result<Vec<TextBox>, OcrError> {
        image.check()?;
        let resized = resize_page(image);
        let input = Value::Float(FloatTensor {
            shape: vec![1, 3, resized.height, resized.width],
            data: resized.data,
        });
        let output = self.model.run(input)?;
        let map = match output {
            Value::Float(tensor) => tensor,
            Value::Int(_) => {
                return Err(OcrError::Model(
                    "the detector made an integer map instead of a probability map".to_owned(),
                ));
            }
        };
        if map.shape.len() != 4 || map.shape[2] == 0 || map.shape[3] == 0 {
            return Err(OcrError::Model(
                "the detector output is not a four dimensional map".to_owned(),
            ));
        }
        boxes(&map, image.width as usize, image.height as usize)
    }
}

struct Resized {
    data: Vec<f32>,
    width: usize,
    height: usize,
}

/// Resizes the page so its longest side is 1280, both sides are a multiple of 32, and makes the
/// normalized BGR planes that the detector takes.
fn resize_page(image: &Image<'_>) -> Resized {
    let (original_w, original_h) = (image.width as usize, image.height as usize);
    let longest = original_w.max(original_h);
    let scale = if longest > LONGEST {
        LONGEST as f32 / longest as f32
    } else {
        1.0
    };
    let round = |value: f32| -> usize {
        (((value / MULTIPLE as f32).round() as usize) * MULTIPLE).max(MULTIPLE)
    };
    let width = round(original_w as f32 * scale);
    let height = round(original_h as f32 * scale);
    let planes = width * height;
    let mut data = vec![0f32; 3 * planes];
    let means = [0.485f32, 0.456, 0.406];
    let stds = [0.229f32, 0.224, 0.225];
    for (channel, plane) in data.chunks_mut(planes).enumerate() {
        let source_channel = 2 - channel;
        let mean = means[channel];
        let std = stds[channel];
        plane
            .par_chunks_mut(width)
            .enumerate()
            .for_each(|(y, row)| {
                let source_y = ((y as f32 + 0.5) * original_h as f32 / height as f32 - 0.5)
                    .clamp(0.0, original_h.saturating_sub(1) as f32);
                let y0 = source_y.floor() as usize;
                let y1 = (y0 + 1).min(original_h - 1);
                let fy = source_y - y0 as f32;
                for (x, out) in row.iter_mut().enumerate() {
                    let source_x = ((x as f32 + 0.5) * original_w as f32 / width as f32 - 0.5)
                        .clamp(0.0, original_w.saturating_sub(1) as f32);
                    let x0 = source_x.floor() as usize;
                    let x1 = (x0 + 1).min(original_w - 1);
                    let fx = source_x - x0 as f32;
                    let sample = |px: usize, py: usize| -> f32 {
                        let at = (py * original_w + px) * 3 + source_channel;
                        f32::from(image.pixels[at]) / 255.0
                    };
                    let top = sample(x0, y0) * (1.0 - fx) + sample(x1, y0) * fx;
                    let bottom = sample(x0, y1) * (1.0 - fx) + sample(x1, y1) * fx;
                    *out = ((top * (1.0 - fy) + bottom * fy) - mean) / std;
                }
            });
    }
    Resized {
        data,
        width,
        height,
    }
}

struct Component {
    points: Vec<(f32, f32)>,
    probability: f64,
}

fn boxes(
    map: &FloatTensor,
    original_w: usize,
    original_h: usize,
) -> Result<Vec<TextBox>, OcrError> {
    let height = map.shape[2];
    let width = map.shape[3];
    let plane = width * height;
    let probabilities = &map.data[map.data.len() - plane..];
    let offset_x = original_w as f32 / width as f32;
    let offset_y = original_h as f32 / height as f32;
    let mut seen = vec![false; plane];
    let mut components = Vec::new();
    for start in 0..plane {
        if seen[start] || probabilities[start] <= PIXEL_THRESHOLD {
            continue;
        }
        seen[start] = true;
        let mut queue = VecDeque::new();
        queue.push_back(start);
        let mut points = Vec::new();
        let mut sum = 0f64;
        while let Some(at) = queue.pop_front() {
            let x = at % width;
            let y = at / width;
            points.push((x as f32 + 0.5, y as f32 + 0.5));
            sum += f64::from(probabilities[at]);
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    if dx == 0 && dy == 0 {
                        continue;
                    }
                    let nx = x as i32 + dx;
                    let ny = y as i32 + dy;
                    if nx < 0 || ny < 0 || nx >= width as i32 || ny >= height as i32 {
                        continue;
                    }
                    let next = ny as usize * width + nx as usize;
                    if !seen[next] && probabilities[next] > PIXEL_THRESHOLD {
                        seen[next] = true;
                        queue.push_back(next);
                    }
                }
            }
        }
        if points.len() >= 4 {
            let count = points.len() as f64;
            components.push(Component {
                points,
                probability: sum / count,
            });
        }
    }
    Ok(components_to_boxes(components, offset_x, offset_y))
}

/// Extents along and across an angle around a center.
fn extents(points: &[(f32, f32)], center_x: f32, center_y: f32, angle: f32) -> [f32; 2] {
    let (sin, cos) = angle.sin_cos();
    let mut min_u = f32::INFINITY;
    let mut max_u = f32::NEG_INFINITY;
    let mut min_v = f32::INFINITY;
    let mut max_v = f32::NEG_INFINITY;
    for &(x, y) in points {
        let (dx, dy) = (x - center_x, y - center_y);
        let u = dx * cos + dy * sin;
        let v = -dx * sin + dy * cos;
        min_u = min_u.min(u);
        max_u = max_u.max(u);
        min_v = min_v.min(v);
        max_v = max_v.max(v);
    }
    [max_u - min_u, max_v - min_v]
}

fn upright_angle(angle: f32) -> f32 {
    let mut angle = angle;
    while angle > std::f32::consts::FRAC_PI_2 {
        angle -= std::f32::consts::PI;
    }
    while angle <= -std::f32::consts::FRAC_PI_2 {
        angle += std::f32::consts::PI;
    }
    angle
}

fn components_to_boxes(components: Vec<Component>, scale_x: f32, scale_y: f32) -> Vec<TextBox> {
    struct Raw {
        center: [f32; 2],
        size: [f32; 2],
        angle: f32,
        probability: f32,
        points: Vec<(f32, f32)>,
    }
    let mut raw = Vec::with_capacity(components.len());
    for component in components {
        let count = component.points.len() as f32;
        let mean_x = component.points.iter().map(|(x, _)| *x).sum::<f32>() / count;
        let mean_y = component.points.iter().map(|(_, y)| *y).sum::<f32>() / count;
        let mut xx = 0f32;
        let mut yy = 0f32;
        let mut xy = 0f32;
        for &(x, y) in &component.points {
            let (dx, dy) = (x - mean_x, y - mean_y);
            xx += dx * dx;
            yy += dy * dy;
            xy += dx * dy;
        }
        let mut angle = 0.5 * (2.0 * xy).atan2(xx - yy);
        let size = extents(&component.points, mean_x, mean_y, angle);
        let (mut width, mut height) = (size[0], size[1]);
        if width < height {
            std::mem::swap(&mut width, &mut height);
            angle += std::f32::consts::FRAC_PI_2;
        }
        angle = upright_angle(angle);
        raw.push(Raw {
            center: [mean_x, mean_y],
            size: [width, height],
            angle,
            probability: component.probability as f32,
            points: component.points,
        });
    }
    // The usual turn of the page, from the long lines.
    let mut angles: Vec<f32> = raw
        .iter()
        .filter(|box_| box_.size[0] >= box_.size[1] * 2.0 && box_.size[0] >= 8.0)
        .map(|box_| box_.angle)
        .collect();
    let page_tilt = if angles.is_empty() {
        0.0
    } else {
        angles.sort_by(f32::total_cmp);
        angles[angles.len() / 2]
    };
    let mut boxes = Vec::with_capacity(raw.len());
    for box_ in raw {
        if box_.probability < BOX_THRESHOLD {
            continue;
        }
        let long = box_.size[0] >= box_.size[1] * 2.0;
        let (width, height, angle) = if long {
            (box_.size[0], box_.size[1], box_.angle)
        } else {
            // A short box follows the page, as its own angle is not sure.
            let size = extents(&box_.points, box_.center[0], box_.center[1], page_tilt);
            let width = size[0].max(size[1]);
            let height = size[0].min(size[1]);
            (width, height, page_tilt)
        };
        let area = width * height;
        let perimeter = 2.0 * (width + height);
        let grow = if perimeter > 0.0 {
            area * UNCLIP_RATIO / perimeter
        } else {
            0.0
        };
        let width = width + 2.0 * grow;
        let height = height + 2.0 * grow;
        if width <= 0.0 || height <= 0.0 {
            continue;
        }
        boxes.push(TextBox {
            center: [box_.center[0] * scale_x, box_.center[1] * scale_y],
            size: [width * scale_x, height * scale_y],
            angle,
            confidence: box_.probability,
        });
    }

    if boxes.len() > MAX_BOXES {
        boxes.truncate(MAX_BOXES);
    }
    boxes.sort_by(|a, b| {
        a.center[1]
            .total_cmp(&b.center[1])
            .then(a.center[0].total_cmp(&b.center[0]))
    });
    boxes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_detector_loads() {
        let detector = Detector::new().unwrap();
        let image = Image {
            pixels: &[],
            width: 10,
            height: 10,
        };
        assert!(detector.detect(&image).is_err());
    }

    #[test]
    fn a_short_box_follows_the_page() {
        let line_at = |angle: f32| {
            let (sin, cos) = angle.sin_cos();
            let mut points = Vec::new();
            for step in 0..50 {
                for off in [-1.0f32, 0.0, 1.0] {
                    let along = step as f32;
                    points.push((along * cos - off * sin, along * sin + off * cos));
                }
            }
            Component {
                points,
                probability: 0.9,
            }
        };
        let mut short = Vec::new();
        for y in 0..3 {
            for x in 0..3 {
                short.push((x as f32, y as f32));
            }
        }
        let components = vec![
            line_at(0.2),
            line_at(0.3),
            Component {
                points: short,
                probability: 0.9,
            },
            Component {
                points: vec![(0.0, 0.0); 4],
                probability: 0.3,
            },
        ];
        let boxes = components_to_boxes(components, 1.0, 1.0);
        assert_eq!(boxes.len(), 3);
        let mut angles: Vec<f32> = boxes.iter().map(|box_| box_.angle).collect();
        angles.sort_by(f32::total_cmp);
        assert!((angles[0] - 0.2).abs() < 1e-4);
        assert!((angles[1] - 0.3).abs() < 1e-4);
        let short_box = boxes
            .iter()
            .find(|box_| box_.size[0] < 20.0)
            .expect("the short box is there");
        assert!((short_box.angle - 0.3).abs() < 1e-4);
        assert!(short_box.size[0] > 3.0);
    }
}

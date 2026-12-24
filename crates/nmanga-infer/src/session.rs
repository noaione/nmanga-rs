//! A model that is open on a GPU, and what a page goes through on the way in and out of it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use nmanga_image::codec::{self, Image, ImageError};
use pemulih_gambar_common::{CommonError, InspectError};
use pemulih_gambar_rt::InferenceSession;
pub use pemulih_gambar_rt::{
    ModelFamily, OverlapMethod, Precision, SessionOptions, TileLayout, TilingOptions,
};

use crate::backends::{self, Backend, InferError};
use crate::{fit, package};

/// Why a package cannot be used.
#[derive(Debug, thiserror::Error)]
pub enum ModelError {
    #[error(transparent)]
    Read(#[from] InspectError),
    #[error("this build cannot run it:\n- {}", .0.join("\n- "))]
    Unsupported(Vec<String>),
}

/// Why a page could not be run.
#[derive(Debug, thiserror::Error)]
pub enum PageError {
    #[error(transparent)]
    Image(#[from] ImageError),
    #[error(transparent)]
    Gpu(#[from] InferError),
    #[error("cancelled")]
    Cancelled,
}

/// Whether the GPU had too little memory, for which smaller tiles or batches help.
pub fn is_out_of_memory(error: &InferError) -> bool {
    matches!(
        error,
        InferError::OutOfMemory(_) | InferError::Common(CommonError::Allocation(_))
    )
}

/// The kernel family of a package that this build can run. No GPU is needed for this.
pub fn family(model: &Path) -> Result<ModelFamily, ModelError> {
    let info = package::read(model)?;
    match ModelFamily::from_id(info.family) {
        Ok(family) if info.supported() => Ok(family),
        _ => Err(ModelError::Unsupported(info.problems)),
    }
}

/// Whether the backend has kernels for the family at this precision. With `auto` the runtime says
/// so itself, and the next backend is tried.
pub fn supports(backend: Backend, family: ModelFamily, precision: Precision) -> bool {
    !(backend == Backend::Cuda
        && precision == Precision::Fp32
        && matches!(family, ModelFamily::GateRV2 | ModelFamily::MoESR))
}

/// The kernel switches that are worth changing from their defaults in the runtime.
fn recommended(
    backend: Backend,
    family: ModelFamily,
    precision: Precision,
) -> &'static [(&'static str, i64)] {
    match (backend, family, precision) {
        (Backend::Cuda, ModelFamily::GateRV3, _) => &[("tune_projections", 1)],
        (Backend::Cuda, ModelFamily::FiGSR, Precision::Fp32) => {
            &[("tune_convolutions", 1), ("fp32_nchw", 1)]
        }
        (Backend::Vulkan, _, Precision::Fp16) => &[("fp16_accumulation", 1)],
        _ => &[],
    }
}

fn kernel_options(
    backend: Backend,
    family: ModelFamily,
    precision: Precision,
    chosen: &BTreeMap<String, i64>,
) -> BTreeMap<String, i64> {
    let mut options: BTreeMap<String, i64> = recommended(backend, family, precision)
        .iter()
        .map(|&(name, value)| (name.to_owned(), value))
        .collect();
    options.extend(chosen.clone());
    options
}

/// How pages are cut up and prepared.
#[derive(Debug, Clone, Copy)]
pub struct Pages {
    pub tiling: TilingOptions,
    /// Whether the tiles at the edges may have other shapes.
    pub variable: bool,
    /// Average the 8 flips and rotations of each page.
    pub tta: bool,
    pub contrast_stretch: bool,
}

/// A backend that did not open the model, and why.
pub type Failure = (Backend, InferError);

/// An open model. Any thread can use it, and one page at a time is on the GPU.
pub struct Session {
    gpu: Mutex<InferenceSession>,
    pub backend: Backend,
    /// How many times as wide and high the pages come out.
    pub scale: u32,
    /// The free and total VRAM when the first page was fitted.
    // shortcut: what other programs take or give back later is not seen, measure again when
    // the runtime tells how much this session holds.
    vram: OnceLock<(u64, u64)>,
}

impl Session {
    /// Open `model` on the backend of `options`, or with `auto` on the first one of this build that
    /// takes it. The kernel options of `options` win over the recommended ones.
    ///
    /// The failures are those of the backends that were tried before.
    pub fn open(
        model: &Path,
        family: ModelFamily,
        options: &SessionOptions,
    ) -> Result<(Self, Vec<Failure>), Vec<Failure>> {
        let tried = match options.backend {
            Backend::Auto => backends::get_providers(),
            backend => vec![backend],
        };
        let mut failures = Vec::new();
        for backend in tried {
            let mut options = options.clone();
            options.backend = backend;
            options.kernel_options =
                kernel_options(backend, family, options.precision, &options.kernel_options);
            let opened = InferenceSession::open(model, options).and_then(|gpu| {
                let io = gpu.tensors();
                let channels = [io.input, io.output].map(|tensor| tensor.shape.dimensions[1]);
                if channels == [3, 3] {
                    Ok(gpu)
                } else {
                    Err(InferError::InvalidArgument(format!(
                        "the model reads {} channels and gives {}, only RGB works",
                        channels[0], channels[1]
                    )))
                }
            });
            match opened {
                Ok(gpu) => {
                    let scale = gpu.model_info().scale;
                    let gpu = Mutex::new(gpu);
                    let session = Self {
                        gpu,
                        backend,
                        scale,
                        vram: OnceLock::new(),
                    };
                    return Ok((session, failures));
                }
                Err(error) => failures.push((backend, error)),
            }
        }
        Err(failures)
    }

    /// The tile size for `image`: the largest one that fits in the free VRAM, or else the one of
    /// `pages`. It is always the latter on a backend that does not [tell its VRAM].
    ///
    /// [tell its VRAM]: backends::reports_vram
    pub fn fit_tile_size(&self, image: &Image, pages: &Pages) -> u32 {
        let gpu = self.gpu.lock().unwrap_or_else(PoisonError::into_inner);
        let info = gpu.model_info();
        let io = gpu.tensors();
        let model = fit::Model {
            scale: info.scale,
            context: info.context,
            channels: [io.input, io.output].map(|tensor| tensor.shape.dimensions[1]),
            constraints: gpu.tiling_constraints(),
            backend: self.backend,
        };
        fit::largest(pages.tiling.tile_size, |tile_size| {
            let tiling = TilingOptions {
                tile_size,
                ..pages.tiling
            };
            let mut vram = None;
            let needed = fit::needed(
                &model,
                image.size(),
                &tiling,
                pages.variable,
                |shape| gpu.describe(shape).ok(),
                |shape| {
                    let memory = gpu.estimate_memory(shape).ok()?;
                    // Measured before any page ran. Later the buffers of this session count as
                    // taken, and the next page would get smaller tiles.
                    let now = (memory.device_free, memory.device_total);
                    vram = Some(*self.vram.get_or_init(|| now));
                    Some(memory.buffer_bytes)
                },
            )?;
            let (free, total) = vram?;
            Some((needed, free, total))
        })
    }

    /// The page that the model makes of `image`, and how long the GPU worked on it.
    ///
    /// `cancelled` is asked each time before the GPU starts, as a page can wait long for its turn.
    // shortcut: what the GPU has started runs to its end, stop between tiles when the runtime can.
    pub fn run(
        &self,
        image: &Image,
        pages: &Pages,
        cancelled: impl Fn() -> bool,
    ) -> Result<(Image, Duration), PageError> {
        let mut spent = Duration::ZERO;
        let made = page(image, self.scale, pages.contrast_stretch, |pixels, size| {
            // Held for all turns of a page, so that other pages do not change the prepared shape.
            let mut gpu = self.gpu.lock().unwrap_or_else(PoisonError::into_inner);
            let mut run = |pixels: &[u8], (width, height): (u32, u32)| {
                if cancelled() {
                    return Err(PageError::Cancelled);
                }
                let scale = self.scale as usize;
                let mut output = vec![0; pixels.len() * scale * scale];
                let start = Instant::now();
                gpu.run_tiled(
                    height,
                    width,
                    pages.tiling,
                    pixels,
                    &mut output,
                    pages.variable,
                )?;
                spent += start.elapsed();
                Ok(output)
            };
            if pages.tta {
                augmented(pixels, size, self.scale, run)
            } else {
                run(pixels, size)
            }
        })?;
        Ok((made, spent))
    }
}

/// `gpu` gets the page as 8-bit RGB with its width and height, and returns it `scale` times as
/// wide and high.
fn page(
    image: &Image,
    scale: u32,
    contrast_stretch: bool,
    gpu: impl FnOnce(&[u8], (u32, u32)) -> Result<Vec<u8>, PageError>,
) -> Result<Image, PageError> {
    let (mut pixels, size) = codec::rgb8(image)?;
    if contrast_stretch {
        stretch(&mut pixels);
    }
    let output = gpu(&pixels, size)?;
    let size = (size.0 * scale, size.1 * scale);
    Ok(codec::from_rgb8(output, size, image)?)
}

/// Make the darkest sample of the page black and the lightest one white.
fn stretch(pixels: &mut [u8]) {
    let low = pixels.iter().copied().min().unwrap_or_default();
    let high = pixels.iter().copied().max().unwrap_or_default();
    if high <= low {
        return;
    }
    // In `f32`, as the Python version has it in numpy.
    let factor = (255.0 / f64::from(high - low)) as f32;
    for pixel in pixels {
        *pixel = (f32::from(*pixel - low) * factor).round_ties_even() as u8;
    }
}

/// Where the pixel at `(x, y)` of a turned page is in the page of `width` by `height`. The bits of
/// `turn` swap the sides, mirror left to right and mirror top to bottom.
fn turned(turn: u8, (x, y): (usize, usize), (width, height): (usize, usize)) -> usize {
    let (x, y) = if turn & 4 == 0 { (x, y) } else { (y, x) };
    let x = if turn & 1 == 0 { x } else { width - 1 - x };
    let y = if turn & 2 == 0 { y } else { height - 1 - y };
    y * width + x
}

/// The average of `run` over the 8 flips and rotations of an RGB page, each turned back.
fn augmented<E>(
    pixels: &[u8],
    (width, height): (u32, u32),
    scale: u32,
    mut run: impl FnMut(&[u8], (u32, u32)) -> Result<Vec<u8>, E>,
) -> Result<Vec<u8>, E> {
    let size = (width as usize, height as usize);
    let large = (size.0 * scale as usize, size.1 * scale as usize);
    // 8 times 255 fits.
    let mut sums = vec![0u16; large.0 * large.1 * 3];
    // The ones with swapped sides come last, so that the shape of the tiles changes once.
    for turn in 0..8 {
        let (wide, high) = if turn & 4 == 0 {
            (width, height)
        } else {
            (height, width)
        };
        let mut input = Vec::with_capacity(pixels.len());
        for y in 0..high as usize {
            for x in 0..wide as usize {
                let at = turned(turn, (x, y), size) * 3;
                input.extend_from_slice(&pixels[at..at + 3]);
            }
        }
        let output = run(&input, (wide, high))?;
        let row = (wide * scale) as usize;
        for (index, pixel) in output.as_chunks::<3>().0.iter().enumerate() {
            let at = turned(turn, (index % row, index / row), large) * 3;
            for (sum, &sample) in sums[at..at + 3].iter_mut().zip(pixel) {
                *sum += u16::from(sample);
            }
        }
    }
    Ok(sums.into_iter().map(|sum| ((sum + 4) / 8) as u8).collect())
}

#[cfg(test)]
mod tests {
    use pemulih_gambar_common::write_package;

    use super::*;

    /// Twice the size, with each pixel repeated.
    fn double(pixels: &[u8], (width, _): (u32, u32)) -> Result<Vec<u8>, InferError> {
        let mut output = Vec::new();
        for row in pixels.chunks_exact(width as usize * 3) {
            let wide: Vec<u8> = row
                .as_chunks::<3>()
                .0
                .iter()
                .flat_map(|p| [*p; 2])
                .flatten()
                .collect();
            output.extend(wide.repeat(2));
        }
        Ok(output)
    }

    #[test]
    fn every_turn_is_undone() {
        // 3 by 2 pixels, each of its own shade.
        let pixels: Vec<u8> = (0..18).map(|at| at * 10).collect();
        let mut seen = Vec::new();
        let mut sizes = Vec::new();
        let average = augmented(&pixels, (3, 2), 2, |input, size| {
            seen.push(input.to_vec());
            sizes.push(size);
            double(input, size)
        })
        .unwrap();
        assert_eq!(average, double(&pixels, (3, 2)).unwrap());
        assert_eq!(sizes, [[(3, 2); 4], [(2, 3); 4]].concat());
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len(), 8);
    }

    #[test]
    fn turns_are_averaged_with_rounding() {
        let mut calls = 0;
        let average = augmented(&[0; 3], (1, 1), 1, |_, _| {
            calls += 1;
            // 4 of 8 are one higher, which rounds up.
            Ok::<_, PageError>(vec![10 + calls % 2; 3])
        })
        .unwrap();
        assert_eq!(average, [11; 3]);
    }

    #[test]
    fn contrast_is_stretched_over_the_whole_page() {
        let mut pixels = [50, 100, 150];
        stretch(&mut pixels);
        assert_eq!(pixels, [0, 128, 255]);
        let mut flat = [7; 6];
        stretch(&mut flat);
        assert_eq!(flat, [7; 6]);
    }

    #[test]
    fn switches_depend_on_the_backend() {
        let chosen = BTreeMap::from([("fp16_accumulation".to_owned(), 0)]);
        let options = |backend, family, precision, chosen: &_| {
            let options = kernel_options(backend, family, precision, chosen);
            options.into_iter().collect::<Vec<_>>()
        };
        let none = BTreeMap::new();
        let (vulkan, cuda) = (Backend::Vulkan, Backend::Cuda);
        let (gate, fp16) = (ModelFamily::GateRV3, Precision::Fp16);
        let accumulation = |value| vec![("fp16_accumulation".to_owned(), value)];
        assert_eq!(options(vulkan, gate, fp16, &none), accumulation(1));
        assert_eq!(options(vulkan, gate, fp16, &chosen), accumulation(0));
        assert_eq!(options(vulkan, gate, Precision::Mixed, &none), []);
        let projections = [("tune_projections".to_owned(), 1)];
        assert_eq!(options(cuda, gate, fp16, &none), projections);
        assert_eq!(options(Backend::Hip, gate, fp16, &none), []);
        assert_eq!(options(cuda, ModelFamily::MoSR, fp16, &none), []);
    }

    #[test]
    fn only_cuda_lacks_fp32() {
        for family in ModelFamily::ALL {
            let lacks = matches!(family, ModelFamily::GateRV2 | ModelFamily::MoESR);
            assert_eq!(supports(Backend::Cuda, family, Precision::Fp32), !lacks);
            assert!(supports(Backend::Cuda, family, Precision::Mixed));
            assert!(supports(Backend::Auto, family, Precision::Fp32));
        }
    }

    #[test]
    fn a_package_says_what_is_wrong_with_it() {
        let folder = std::env::temp_dir().join(format!("nmanga-infer-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let model = folder.join("newer.ummodel");
        std::fs::write(&model, write_package(99, 1, &[(1, b"x")]).unwrap()).unwrap();
        let unknown = family(&model).map_err(|error| error.to_string());
        std::fs::write(&model, "no package").unwrap();
        let broken = family(&model);
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(
            unknown
                .unwrap_err()
                .contains("this build cannot run it:\n- ")
        );
        assert!(matches!(broken, Err(ModelError::Read(_))));
    }
}

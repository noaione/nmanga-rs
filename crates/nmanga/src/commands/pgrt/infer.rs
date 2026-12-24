//! `pgrt infer`, from `cli/pgrt.py`: denoise or upscale the images of a folder with a package.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use clap::Args;
use color_eyre::eyre::{OptionExt, WrapErr, bail, ensure};
use nmanga_image::codec;
use nmanga_infer::backends::{self, Backend};
use nmanga_infer::session::{
    self, OverlapMethod, PageError, Pages, Precision, Session, SessionOptions, TileLayout,
    TilingOptions,
};

use super::LibraryFolders;
use crate::commands::convert::Conversion;
use crate::options::{
    FolderArg, ForceArg, RecursiveArg, RequiredOutputFolderArg, ThreadsArg, existing_file, one_of,
};
use crate::{UsageError, console, jobs};

#[derive(Debug, Args)]
pub struct Infer {
    #[command(flatten)]
    folder: FolderArg,
    #[command(flatten)]
    output: RequiredOutputFolderArg,
    /// The `.ummodel` package to run, a x1 model denoises and a x2/x4 model upscales
    #[arg(short, long, value_name = "FILE", value_parser = existing_file())]
    model: PathBuf,
    /// The GPU backend to run on, `auto` tries CUDA, AMD HIP, then Vulkan
    #[arg(
        long,
        alias = "be",
        default_value = "auto",
        ignore_case = true,
        value_parser = one_of([
            ("auto", Backend::Auto),
            ("cuda", Backend::Cuda),
            ("hip", Backend::Hip),
            ("vulkan", Backend::Vulkan),
        ])
    )]
    backend: Backend,
    /// The GPU device index in the selected backend
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE x>=0",
        value_parser = clap::value_parser!(i32).range(0..),
        allow_negative_numbers = true,
        default_value_t = 0
    )]
    device: i32,
    /// How many tiles to run per inference call, higher values use more VRAM
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE x>=1",
        value_parser = clap::value_parser!(u32).range(1..),
        allow_negative_numbers = true,
        default_value_t = 1
    )]
    batch_size: u32,
    /// The largest tile edge to feed the model, the runtime keeps it aligned to the model and fits
    /// larger pages
    #[arg(
        short,
        long,
        value_name = "INTEGER RANGE x>=1",
        value_parser = clap::value_parser!(u32).range(1..),
        allow_negative_numbers = true,
        default_value_t = 512
    )]
    tile_size: u32,
    /// Total overlap between two neighbouring tiles (stride is tile-size minus this)
    #[arg(
        long,
        alias = "to",
        value_name = "INTEGER RANGE x>=0",
        allow_negative_numbers = true,
        default_value_t = 0
    )]
    tile_overlap: u32,
    /// Apply contrast stretching in pre-processing, in some cases this could make it worse
    #[arg(long, alias = "cs")]
    contrast_stretch: bool,
    /// Average each page over its 8 flips/rotations (test-time augmentation), about 8x slower
    #[arg(long)]
    tta: bool,
    /// The background color to use for padding non-overlapping runs
    #[arg(
        long,
        alias = "bg",
        default_value = "black",
        value_parser = one_of([("black", 0_u32), ("white", 255)])
    )]
    background: u32,
    /// The precision the session runs at (GateRV2 and MoESR on CUDA only support mixed/fp16)
    #[arg(
        short,
        long,
        default_value = "fp16",
        ignore_case = true,
        value_parser = one_of([
            ("mixed", Precision::Mixed),
            ("fp16", Precision::Fp16),
            ("fp32", Precision::Fp32),
        ])
    )]
    precision: Precision,
    /// Where to keep tuned GPU plans and Vulkan shader pipelines, defaults to nmanga's data
    /// directory
    #[arg(long, alias = "cd", value_name = "DIRECTORY")]
    cache_dir: Option<PathBuf>,
    /// Do not save or reuse cached GPU plans/pipelines, every run builds them again
    #[arg(long)]
    no_cache: bool,
    /// Capture the forward pass into a CUDA graph (CUDA backend only), which is the default
    #[arg(long, alias = "cg", overrides_with = "no_cuda_graph")]
    cuda_graph: bool,
    /// Do not capture the forward pass into a CUDA graph
    #[arg(long, overrides_with = "cuda_graph")]
    no_cuda_graph: bool,
    /// Backend/family kernel switch that overrides the recommended one, can be repeated
    #[arg(long, alias = "ko", value_name = "NAME=VALUE", value_parser = kernel_option)]
    kernel_option: Vec<(String, i64)>,
    #[command(flatten)]
    libraries: LibraryFolders,
    /// The page layout: `fixed` pads every tile, `variable` shrinks or expands the edges, `even`
    /// and `fewest-even` round every tile to a similar shape
    #[arg(
        long,
        alias = "tm",
        default_value = "even",
        ignore_case = true,
        value_parser = one_of([
            ("fixed", (TileLayout::Default, false)),
            ("variable", (TileLayout::Default, true)),
            ("even", (TileLayout::Even, false)),
            ("fewest-even", (TileLayout::FewestEven, false)),
        ])
    )]
    tiling: (TileLayout, bool),
    /// How neighbouring tiles blend, `centered` caps the blend at half the tile's body
    #[arg(
        long,
        default_value = "centered",
        ignore_case = true,
        value_parser = one_of([
            ("centered", OverlapMethod::Centered),
            ("linear", OverlapMethod::Linear),
        ])
    )]
    overlap_method: OverlapMethod,
    /// Raise `--tile-size` to 1024 or 768 for each page that fits that in the free VRAM, not on
    /// Vulkan
    #[arg(long, conflicts_with = "tta")]
    fit_vram: bool,
    #[command(flatten)]
    threads: ThreadsArg,
    #[command(flatten)]
    recursive: RecursiveArg,
    #[command(flatten)]
    force: ForceArg,
}

fn kernel_option(text: &str) -> Result<(String, i64), &'static str> {
    text.split_once('=')
        .map(|(name, value)| (name.trim(), value.trim().parse()))
        .and_then(|(name, value)| Some((name.to_owned(), value.ok()?)))
        .filter(|(name, _)| !name.is_empty())
        .ok_or("not `NAME=VALUE` with a whole number as the value")
}

/// The folder that the Python version uses.
pub(crate) fn default_cache() -> Option<PathBuf> {
    let parent = if cfg!(windows) {
        "AppData/Local"
    } else {
        ".cache"
    };
    Some(std::env::home_dir()?.join(parent).join("nmanga/pgrt"))
}

/// Each backend that was tried, with why it did not open.
fn reasons(failures: &[session::Failure]) -> String {
    failures
        .iter()
        .map(|(backend, error)| format!("{}: {error}", backends::name(*backend)))
        .collect::<Vec<_>>()
        .join("\n")
}

const OUT_OF_MEMORY: &str =
    "the GPU ran out of memory, use a smaller `--batch-size` or `--tile-size`";

const NO_VRAM: &str = "`--fit-vram` needs the free VRAM, which Vulkan does not tell\n\
                       Set `--tile-size` instead.";

impl Infer {
    pub fn run(self) -> color_eyre::Result<()> {
        let model = &self.model;
        let is_package = model
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("ummodel"));
        ensure!(
            is_package,
            UsageError(format!(
                "{} is not a `.ummodel` package\nMake one with `pemulih-gambar`, for example `python -m pemulih_gambar export IN -o OUT`.",
                console::file_name(model)
            ))
        );
        ensure!(
            u64::from(self.tile_overlap) * 2 < u64::from(self.tile_size),
            UsageError("`--tile-overlap` must be less than half the `--tile-size`".into())
        );
        ensure!(
            !self.fit_vram || backends::reports_vram(self.backend),
            UsageError(NO_VRAM.into())
        );
        let family =
            session::family(model).wrap_err_with(|| format!("cannot use {}", model.display()))?;
        ensure!(
            session::supports(self.backend, family, self.precision),
            UsageError(format!(
                "{} models have no `--precision fp32` on CUDA\n\
                 Use `mixed` or `fp16`, or another `--backend`.",
                family.name()
            ))
        );
        let mut conversion = Conversion {
            folder: &self.folder.path,
            recursive: self.recursive.recursive,
            output: &self.output.output,
            force: self.force.force,
            threads: self.threads.threads,
            extension: "png",
            words: ("Denoising", "Denoised", "denoise"),
        };
        let plans = conversion.plans()?;
        if plans.is_empty() {
            return Ok(());
        }
        ensure!(
            !backends::get_providers().is_empty(),
            "this build of nmanga has no GPU backend\n\
             It needs to be built with the `vulkan`, `cuda` or `hip` feature."
        );
        let session = self.open(model, family)?;
        // With `--backend auto`, only now is it known.
        ensure!(
            !self.fit_vram || backends::reports_vram(session.backend),
            NO_VRAM
        );
        if session.scale > 1 {
            conversion.words = ("Upscaling", "Upscaled", "upscale");
        }

        let (layout, variable) = self.tiling;
        let pages = Pages {
            tiling: TilingOptions {
                tile_size: self.tile_size,
                batch_size: self.batch_size,
                overlap: self.tile_overlap,
                background: self.background,
                overlap_method: self.overlap_method,
                layout,
                ..TilingOptions::default()
            },
            variable,
            tta: self.tta,
            contrast_stretch: self.contrast_stretch,
        };
        let out_of_memory = AtomicBool::new(false);
        let fitted = AtomicU32::new(0);
        let result = conversion.run_plans(plans, |image, _| {
            let image = jobs::open(image)?;
            let mut pages = pages;
            if self.fit_vram {
                let tile = session.fit_tile_size(&image, &pages);
                pages.tiling.tile_size = tile;
                if fitted.swap(tile, Ordering::Relaxed) != tile {
                    let (width, height) = image.size();
                    console::info(&format!(
                        "Fitting a {width}x{height} page into {tile}px tiles"
                    ));
                }
            }
            let page = session.run(&image, &pages, || false);
            if let Err(PageError::Gpu(error)) = &page
                && session::is_out_of_memory(error)
            {
                out_of_memory.store(true, Ordering::Relaxed);
            }
            Ok::<_, PageError>(codec::encode_png(&page?.0)?)
        });
        if out_of_memory.into_inner() {
            console::warn(OUT_OF_MEMORY);
        }
        result
    }

    fn open(&self, model: &Path, family: session::ModelFamily) -> color_eyre::Result<Session> {
        let cache_dir = if self.no_cache {
            None
        } else {
            let folder = self.cache_dir.clone().or_else(default_cache);
            let folder = folder.ok_or_eyre("cannot find your home folder, give `--cache-dir`")?;
            fs::create_dir_all(&folder)
                .wrap_err_with(|| format!("cannot make the folder {}", folder.display()))?;
            Some(folder)
        };
        let dll_dirs = self.libraries.dll_dir.clone();
        for (library, error) in backends::load_libraries(&dll_dirs)? {
            if let Some(error) = error {
                console::debug(&format!("cannot load {library}: {error}"));
            }
        }
        let options = SessionOptions {
            backend: self.backend,
            device_id: self.device,
            precision: self.precision,
            // The later of `--cuda-graph` and `--no-cuda-graph` is the only one that is set.
            enable_cuda_graph: self.cuda_graph || !self.no_cuda_graph,
            cache_dir,
            dll_dirs,
            kernel_options: self.kernel_option.iter().cloned().collect(),
        };

        // The first run may tune plans or compile shaders.
        let progress = console::progress("Opening", None);
        let opened = Session::open(model, family, &options);
        drop(progress);
        match opened {
            Ok((session, failures)) => {
                if !failures.is_empty() {
                    console::debug(&format!("Passed over:\n{}", reasons(&failures)));
                }
                console::done(&format!(
                    "Opened {} on {}",
                    console::file_name(model),
                    backends::name(session.backend)
                ));
                Ok(session)
            }
            Err(failures) => {
                let hint = if failures
                    .iter()
                    .any(|(_, error)| session::is_out_of_memory(error))
                {
                    format!("\n{OUT_OF_MEMORY}")
                } else {
                    String::new()
                };
                bail!(
                    "cannot open {}\n{}{hint}",
                    model.display(),
                    reasons(&failures)
                );
            }
        }
    }
}

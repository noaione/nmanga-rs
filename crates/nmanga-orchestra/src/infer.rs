//! The sessions of the `infer` nodes, one for each model and set of options.

use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock, PoisonError};
use std::time::Duration;

use nmanga_core::cancel::CancelToken;
use nmanga_image::codec::Image;
use nmanga_infer::backends::{self, Backend};
use nmanga_infer::session::{
    self, ModelFamily, OverlapMethod, PageError, Pages, Precision, Session, SessionOptions,
    TileLayout, TilingOptions,
};

use crate::Observer;
use crate::nodes::{Infer, SessionSettings};

fn backend(word: &str) -> Backend {
    match word {
        "cuda" => Backend::Cuda,
        "hip" => Backend::Hip,
        "vulkan" => Backend::Vulkan,
        _ => Backend::Auto,
    }
}

fn precision(word: &str) -> Precision {
    match word {
        "mixed" => Precision::Mixed,
        "fp32" => Precision::Fp32,
        _ => Precision::Fp16,
    }
}

/// The family of the model, if this build can run it with these settings. No GPU is needed.
pub(crate) fn check(settings: &SessionSettings) -> Result<ModelFamily, String> {
    let model = settings.model.display();
    let family =
        session::family(&settings.model).map_err(|error| format!("cannot use {model}: {error}"))?;
    let precision = precision(settings.precision);
    if !session::supports(backend(settings.backend), family, precision) {
        return Err(format!(
            "{} models have no `precision` `fp32` on CUDA, use `mixed` or `fp16`",
            family.name()
        ));
    }
    Ok(family)
}

/// The sessions, each opened when its first page gets there.
#[derive(Default)]
pub(crate) struct Sessions {
    opened: Vec<(SessionSettings, OnceLock<Result<Session, String>>)>,
    /// With more than one model, only one of them may have a page on the GPU.
    // shortcut: also when they are on different GPUs, lock for each GPU when someone uses two.
    gpu: Mutex<()>,
}

impl Sessions {
    pub(crate) fn add(&mut self, infer: &Infer) {
        let settings = &infer.session;
        if !self.opened.iter().any(|(other, _)| other == settings) {
            self.opened.push((settings.clone(), OnceLock::new()));
        }
    }

    /// The page that the model of `infer` makes of `image`, and how long the GPU worked on it.
    pub(crate) fn run(
        &self,
        node: &str,
        infer: &Infer,
        cache_dir: Option<&PathBuf>,
        image: &Image,
        cancel: &CancelToken,
        observer: &dyn Observer,
    ) -> Result<(Image, Duration), String> {
        let found = self
            .opened
            .iter()
            .find(|(other, _)| *other == infer.session);
        let Some((settings, session)) = found else {
            return Err("there is no session for it".into());
        };
        let session = session
            .get_or_init(|| open(node, settings, cache_dir, observer))
            .as_ref()
            .map_err(Clone::clone)?;
        let settings = &infer.pages;
        let mut pages = Pages {
            tiling: TilingOptions {
                tile_size: settings.tile_size,
                batch_size: settings.batch_size,
                overlap: settings.tile_overlap,
                background: if settings.background == "white" {
                    255
                } else {
                    0
                },
                overlap_method: match settings.overlap_method {
                    "linear" => OverlapMethod::Linear,
                    _ => OverlapMethod::Centered,
                },
                layout: match settings.tiling {
                    "even" => TileLayout::Even,
                    "fewest-even" => TileLayout::FewestEven,
                    _ => TileLayout::Default,
                },
                ..TilingOptions::default()
            },
            variable: settings.tiling == "variable",
            tta: settings.tta,
            contrast_stretch: settings.contrast_stretch,
        };
        let _one = (self.opened.len() > 1)
            .then(|| self.gpu.lock().unwrap_or_else(PoisonError::into_inner));
        if settings.fit_vram {
            // With `auto`, only an open session says which backend it is.
            if !backends::reports_vram(session.backend) {
                return Err("`fit_vram` needs the free VRAM, which Vulkan does not tell".into());
            }
            pages.tiling.tile_size = session.fit_tile_size(image, &pages);
        }
        let made = session.run(image, &pages, || cancel.is_cancelled());
        made.map_err(|error| match &error {
            PageError::Gpu(gpu) if session::is_out_of_memory(gpu) => format!(
                "{error}\nThe GPU ran out of memory, use a smaller `batch_size` or `tile_size`."
            ),
            _ => error.to_string(),
        })
    }
}

fn open(
    node: &str,
    settings: &SessionSettings,
    cache_dir: Option<&PathBuf>,
    observer: &dyn Observer,
) -> Result<Session, String> {
    let cache_dir = settings.cache_dir.as_ref().or(cache_dir);
    let cache_dir = cache_dir.filter(|_| !settings.no_cache).cloned();
    if let Some(folder) = &cache_dir {
        fs::create_dir_all(folder)
            .map_err(|error| format!("cannot make the folder {}: {error}", folder.display()))?;
    }
    let dll_dirs: Vec<PathBuf> = settings.dll_dir.iter().cloned().collect();
    // One that does not load shows when its backend is tried.
    backends::load_libraries(&dll_dirs).map_err(|error| error.to_string())?;
    let options = SessionOptions {
        backend: backend(settings.backend),
        device_id: settings.device,
        precision: precision(settings.precision),
        enable_cuda_graph: settings.cuda_graph,
        cache_dir,
        dll_dirs,
        kernel_options: settings.kernel_options.clone(),
    };
    let model = settings.model.display();
    match Session::open(&settings.model, check(settings)?, &options) {
        Ok((session, _)) => {
            let backend = backends::name(session.backend);
            observer.note(node, &format!("opened {model} on {backend}"));
            Ok(session)
        }
        Err(failures) => {
            let reasons: Vec<String> = failures
                .iter()
                .map(|(backend, error)| format!("{}: {error}", backends::name(*backend)))
                .collect();
            Err(format!("cannot open {model}\n{}", reasons.join("\n")))
        }
    }
}

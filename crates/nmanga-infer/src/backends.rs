//! Which GPU backends there are, and the libraries they need.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use pemulih_gambar_rt::{Backend, InferError, available_providers, get_providers};

/// The backends in the order `auto` tries them.
pub const ORDER: [Backend; 3] = [Backend::Cuda, Backend::Hip, Backend::Vulkan];

/// The name of a backend as it is given to `--backend`.
pub fn name(backend: Backend) -> &'static str {
    match backend {
        Backend::Auto => "auto",
        Backend::Cuda => "cuda",
        Backend::Hip => "hip",
        Backend::Vulkan => "vulkan",
    }
}

/// Whether the kernels of `backend` say how much VRAM is free, which fitting tiles to it needs.
/// The ones of Vulkan give zero.
pub fn reports_vram(backend: Backend) -> bool {
    backend != Backend::Vulkan
}

/// Load the GPU libraries of the backends in this build. `folders` are searched first.
///
/// The result has the name of each library, and why it could not be loaded.
pub fn load_libraries(
    folders: &[PathBuf],
) -> Result<BTreeMap<&'static str, Option<String>>, InferError> {
    let mut folders = folders.to_vec();
    folders.extend(vulkan_folders());
    let folders: Vec<&Path> = folders.iter().map(PathBuf::as_path).collect();
    pemulih_gambar_rt::preload_dll_libraries(&folders)
}

/// Where Homebrew and the Vulkan SDK put the Vulkan loader, as macOS does not look there itself.
fn vulkan_folders() -> Vec<PathBuf> {
    if !cfg!(target_os = "macos") {
        return Vec::new();
    }
    let sdk = std::env::var_os("VULKAN_SDK").map(|sdk| Path::new(&sdk).join("lib"));
    sdk.into_iter()
        .chain(["/usr/local/lib".into(), "/opt/homebrew/lib".into()])
        .filter(|folder| folder.join("libvulkan.dylib").is_file())
        .collect()
}

/// A GPU. What its backend does not tell is empty.
#[derive(Debug, Default)]
pub struct Device {
    /// What `--device` takes.
    pub index: String,
    pub name: String,
    pub driver: String,
    pub kind: &'static str,
    /// The version of Vulkan.
    pub version: String,
    pub features: String,
}

/// The GPUs that `backend` finds. CUDA does not list them.
pub fn devices(backend: Backend) -> Result<Vec<Device>, InferError> {
    match backend {
        #[cfg(feature = "vulkan")]
        Backend::Vulkan => Ok(pemulih_gambar_rt::vulkan_adapters()
            .map_err(|error| InferError::InvalidArgument(error.to_string()))?
            .iter()
            .map(vulkan_device)
            .collect()),
        #[cfg(feature = "hip")]
        Backend::Hip => Ok(pemulih_gambar_rt::hip_adapters()?
            .iter()
            .map(|device| Device {
                index: device.index.to_string(),
                name: device.device_name.clone(),
                ..Device::default()
            })
            .collect()),
        _ => Ok(Vec::new()),
    }
}

#[cfg(feature = "vulkan")]
fn vulkan_device(device: &pemulih_gambar_rt::VulkanAdapter) -> Device {
    let kind = match device.device_type {
        1 => "integrated",
        2 => "discrete",
        3 => "virtual",
        4 => "CPU",
        _ => "other",
    };
    let version = device.api_version;
    let mut features = Vec::new();
    if device.shader_float16 && device.storage_buffer16 {
        features.push("fp16");
    }
    if device.cooperative_matrix {
        features.push("matrix cores");
    }
    Device {
        index: device.index.to_string(),
        name: device.device_name.clone(),
        driver: format!("{} {}", device.driver_name, device.driver_info),
        kind,
        version: format!(
            "{}.{}.{}",
            version >> 22,
            (version >> 12) & 0x3ff,
            version & 0xfff
        ),
        features: features.join(", "),
    }
}

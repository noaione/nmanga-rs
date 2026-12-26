//! Which GPU backends there are, and the libraries they need.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub use pemulih_gambar_rt::{Backend, InferError, available_providers, get_providers};

/// The backends in the order `auto` tries them.
pub const ORDER: [Backend; 4] = [Backend::Cuda, Backend::Hip, Backend::Metal, Backend::Vulkan];

/// The name of a backend as it is given to `--backend`.
pub fn name(backend: Backend) -> &'static str {
    match backend {
        Backend::Auto => "auto",
        Backend::Cuda => "cuda",
        Backend::Hip => "hip",
        Backend::Vulkan => "vulkan",
        Backend::Metal => "metal",
    }
}

/// Whether the Metal GPU `device` is an Apple10 (M5) or newer, which runs the faster Metal 4
/// MPP `tensor_ops` kernels.
pub fn metal_tensor_ops(device: i32) -> bool {
    #[cfg(all(feature = "metal", target_os = "macos"))]
    {
        use pemulih_gambar_rt::metal_adapters;
        let Ok(adapters) = metal_adapters() else {
            return false;
        };
        usize::try_from(device)
            .ok()
            .and_then(|index| adapters.get(index))
            .is_some_and(|adapter| uses_tensor_ops(adapter.apple_family, adapter.supports_metal4))
    }
    #[cfg(not(all(feature = "metal", target_os = "macos")))]
    {
        let _ = device;
        false
    }
}

#[cfg(any(all(feature = "metal", target_os = "macos"), test))]
fn uses_tensor_ops(apple_family: Option<u32>, supports_metal4: bool) -> bool {
    supports_metal4 && apple_family.is_some_and(|family| family >= 10)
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
    /// The version of the backend's API.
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
        #[cfg(all(feature = "metal", target_os = "macos"))]
        Backend::Metal => Ok(pemulih_gambar_rt::metal_adapters()?
            .iter()
            .map(metal_device)
            .collect()),
        _ => Ok(Vec::new()),
    }
}

#[cfg(all(feature = "metal", target_os = "macos"))]
fn metal_device(device: &pemulih_gambar_rt::MetalAdapter) -> Device {
    let version = match (device.supports_metal4, device.supports_metal3) {
        (true, _) => "Metal 4",
        (_, true) => "Metal 3",
        _ => "Metal",
    };
    Device {
        index: device.index.to_string(),
        name: device.device_name.clone(),
        driver: String::new(),
        kind: if device.has_unified_memory {
            "unified"
        } else {
            "discrete"
        },
        version: version.into(),
        features: metal_features(device.apple_family, device.supports_metal4),
    }
}

#[cfg(any(all(feature = "metal", target_os = "macos"), test))]
fn metal_features(apple_family: Option<u32>, supports_metal4: bool) -> String {
    let mut features = Vec::new();
    if apple_family.is_some_and(|family| family >= 7) {
        features.push("simd-coop-mat");
    }
    if supports_metal4 {
        features.push("metal4");
    }
    if uses_tensor_ops(apple_family, supports_metal4) {
        features.push("tensor-ops");
    }
    features.join(", ")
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

#[cfg(test)]
mod tests {
    use super::{metal_features, uses_tensor_ops};

    #[test]
    fn tensor_ops_need_apple10_with_metal4() {
        assert!(uses_tensor_ops(Some(10), true));
        assert!(uses_tensor_ops(Some(11), true));
        assert!(!uses_tensor_ops(Some(9), true));
        assert!(!uses_tensor_ops(Some(10), false));
        assert!(!uses_tensor_ops(None, true));
    }

    #[test]
    fn metal_features_follow_the_gpu_generation() {
        assert_eq!(metal_features(Some(7), false), "simd-coop-mat");
        assert_eq!(metal_features(Some(9), true), "simd-coop-mat, metal4");
        assert_eq!(
            metal_features(Some(10), true),
            "simd-coop-mat, metal4, tensor-ops"
        );
        assert_eq!(metal_features(None, false), "");
    }
}

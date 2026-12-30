# installation and setup

## prebuilt binaries

A zip for each system is attached to each
[GitHub release](https://github.com/noaione/nmanga-rs/releases/latest):

| file | system | GPU |
| --- | --- | --- |
| `nmanga-windows-x64.zip` | Windows x64 | CUDA, HIP and Vulkan |
| `nmanga-linux-x64.zip` | Linux x64 with glibc 2.34 or newer | CUDA, HIP and Vulkan |
| `nmanga-macos-arm64.zip` | macOS on Apple silicon | Metal and Vulkan |

Each has `nmanga`, which works on its own, and `nmanga-gui`, which is small and opens
[the window](gui.md#without-a-console) without a terminal.

The Windows and Linux binaries need a CPU with AVX2, which Intel has since 2013 and AMD since 2015. The
image codecs use AVX-512 if the CPU has it.

Unpack both into one folder on your `PATH`.

The files without `.zip` are only `nmanga`. They are there so that `nmanga update` of 0.1.0 still works.

Release binaries link `dav1d` statically and include GPU inference (`pgrt`), EPUB page rendering
(`epub render`), the window (`gui`) and self-updating (`update`).

### updating

In a release binary, `nmanga update` downloads and installs the newest release after verifying its
minisign signature:

```sh
nmanga update --check
nmanga update
```

It replaces `nmanga` and the `nmanga-gui` next to it, or adds that one if it is not there. 0.1.0 updates to
0.2.0 first and only replaces `nmanga`. Later versions and `nmanga-gui` come with the next `nmanga update`.

The window can do the same, see [its settings](gui.md#settings).

Binaries built from source do not include `self-update` by default and are updated with Cargo.

## upscaling and denoising (`pgrt`)

`nmanga pgrt` (aliased as `nmanga umzi`) runs `.ummodel` packages on a GPU using
[pemulih-gambar-rt](https://github.com/noaione/pemulih-gambar-rt). It is included in every release
binary; from source it requires at least one GPU feature flag.

Check which backends and devices are ready on your machine, then run a package:

```sh
nmanga pgrt backends
nmanga pgrt infer ./c012 -o ./c012-2x -m 2x_model.ummodel
```

Create `.ummodel` packages from `.safetensors` or `.pth` checkpoints with `pemulih-gambar` itself
(there is no `nmanga pgrt to-ummodel`).

### backend requirements

With `--backend auto` (the default), `nmanga` tries CUDA, then AMD HIP, then Metal on macOS,
then Vulkan.

- **Metal** (macOS arm64): macOS 14 or newer on Apple silicon, with no extra libraries. The
  `tensor_ops` option is turned on for Apple10 (M5) GPUs, which need macOS 26 or newer
- **CUDA** (Windows and Linux x64): NVIDIA GPU with compute capability 7.5 or newer (RTX 20 series
  and up), CUDA 13 runtime, cuBLASLt 13 and cuDNN 9 (plus cuFFT 12 for GFISRv2 and FiGSR). Searches
  `CUDA_PATH`, `CUDA_HOME`, `CUDA_ROOT`, `CUDNN_HOME`, `CUDNN_ROOT`, the OS library path and any
  folder passed via `--dll-dir`
- **AMD HIP** (Windows and Linux x64): compatible AMD GPU with the ROCm 10.2 runtime (plus hipFFT
  for GFISRv2 and FiGSR). Searches `ROCM_PATH`, `HIP_PATH`, `ROCM_HOME` and `--dll-dir`
- **Vulkan** (Windows, Linux and macOS): any GPU with a Vulkan 1.2 driver; no CUDA or HIP libraries
  are needed

On macOS, Metal needs nothing else. To use Vulkan instead, install the
[Vulkan SDK](https://vulkan.lunarg.com/sdk/home) with its system-wide files, or install
`vulkan-loader` and `molten-vk` with Homebrew:

```sh
brew install vulkan-loader molten-vk
```

`nmanga` checks `$VULKAN_SDK/lib`, `/usr/local/lib` and `/opt/homebrew/lib` for `libvulkan.dylib`.
If you use Homebrew's `molten-vk` without the Vulkan SDK, also point `VK_DRIVER_FILES` at its ICD
file:

```sh
export VK_DRIVER_FILES="$(brew --prefix molten-vk)/etc/vulkan/icd.d/MoltenVK_icd.json"
```

## rendering EPUB pages

Some EPUB files place text on top of their images. `nmanga epub render` draws the pages with
that text. It takes an `.epub`, or the folder of an unpacked one. It is included in release
binaries; from source it requires the `epub-render` feature.

`epub render` uses a Chromium, Google Chrome, Microsoft Edge, Vivaldi or Helium that you already
have. If it does not find yours, or to pick another, set `CHROME` to the path of its program.

Without any of them, it asks in a terminal whether to download Chrome Headless Shell from Google
(about 100 MB). The [settings](gui.md#settings) of the window can download it too. The browser goes to `~/.cache/nmanga/chromium` on Linux and macOS, or
`AppData/Local/nmanga/chromium` on Windows, and stays there until you delete that folder. Page
scripts do not run and nothing outside the book is loaded.

With `--engine nmanga`, `epub render` draws the pages itself and needs no browser. This is new and cannot
draw every book yet, such as novels in Japanese. A page with something that it does not know fails and says
what it is, and the others are still saved.

```sh
nmanga epub render novel.epub -o pages --engine nmanga --dpi 300
```

A novel has no size for its pages. They get the one that most pages with only an image have, and without such
images you have to give it with `--default-w` and `--default-h`. `--dpi` makes the text larger or smaller on
them. At the end it says which fonts of your system it used, as most novels have none.

## building from source

You need Rust 1.101 or newer, a C++ compiler (Clang on Linux and Windows), CMake, pkg-config and
[dav1d](https://code.videolan.org/videolan/dav1d), which is also needed at runtime for self-built
binaries. x86 machines also need `nasm`. `.cargo/config.toml` asks for Clang and for a CPU with AVX2, so
change it if yours is older.

Install the native dependencies for your system:

- **macOS** (with Xcode Command Line Tools):
  ```sh
  brew install cmake dav1d pkg-config
  ```
- **Linux** (Debian / Ubuntu):
  ```sh
  sudo apt-get install clang cmake libdav1d-dev nasm pkg-config
  ```
- **Windows**: MSVC (x64), `clang-cl`, `nasm`, `cmake` and `dav1d` + `pkgconf` (for example via
  `vcpkg install dav1d:x64-windows-static-md pkgconf:x64-windows`, with `PKG_CONFIG` and
  `PKG_CONFIG_PATH` pointing to them)

Then install from a copy of the repository:

```sh
cargo install --path crates/nmanga --locked
```

### optional Cargo features

Pass any combination with `--features`:

| feature | what it enables |
| --- | --- |
| `vulkan` | `nmanga pgrt` and `orchestra`'s `infer` node over Vulkan; shaders are precompiled |
| `metal` | `nmanga pgrt` and `infer` over Metal; macOS arm64 only, needs no extra libraries |
| `cuda` | `nmanga pgrt` and `infer` over CUDA; needs CUDA 13.2+ headers and NVRTC to build |
| `hip` | `nmanga pgrt` and `infer` over AMD HIP; needs the ROCm 10.2 SDK to build |
| `pgrt` | `nmanga pgrt peek` without compiling a GPU backend |
| `epub-render` | `nmanga epub render` and `mode` `render` of `orchestra`'s `load_epub` node |
| `gui` | `nmanga gui`, [the window](gui.md) |
| `self-update` | `nmanga update` (for release builds; source builds are updated with Cargo) |

For example, to build with Vulkan inference and EPUB rendering:

```sh
cargo install --path crates/nmanga --locked --features vulkan,epub-render
```

For `cuda` and `hip` build environment variables (`PGRT_CUDA_ROOT`, `PGRT_HIP_ROOT`,
`PGRT_KERNEL_CACHE` and target architectures), see the
[pemulih-gambar-rt setup guide](https://github.com/noaione/pemulih-gambar-rt/blob/master/docs/setup.md#building-from-source).

# nmanga

![rust powered](https://img.shields.io/badge/_-rust_powered-%23F74C00?logo=rust&labelColor=%23000)
[![License](https://img.shields.io/github/license/noaione/nmanga-rs)](https://github.com/noaione/nmanga-rs/blob/master/LICENSE)
[![CI](https://github.com/noaione/nmanga-rs/actions/workflows/ci.yml/badge.svg)](https://github.com/noaione/nmanga-rs/actions/workflows/ci.yml)

A command line tool for releasing and collecting manga from a certain cat website: naming pages,
processing images, packing archives and splitting volumes into chapters. It is a Rust port of
[nao-manga-rls](https://github.com/noaione/nao-manga-rls), which is written in Python.

Image decoding, encoding, analysis, metadata and GPU inference are all handled in-process, so no
external image binary is needed.

> **serik.at image toolkit**
>
> built on the `serik.at image toolkit`:
> - [gambaran](https://github.com/noaione/gambaran-python) — image decoding, conversion, resizing, colour management and HDR mapping
> - [goresan](https://github.com/noaione/goresan-python) — manga page analysis, filtering and optional Vulkan acceleration
> - [pemulih-gambar-rt](https://github.com/noaione/pemulih-gambar-rt) — upscaling and restoration inference with CUDA/HIP/Metal/Vulkan backends
> - [cetak-buku](https://github.com/noaione/cetak-buku) — EPUB pages to images, for manga and novels
> - [lukisan](https://github.com/noaione/lukisan-python) — still-image encoding, optimization and SSIMULACRA2 scoring
> - [prasasti-gambar](https://github.com/noaione/prasasti-gambar) — exiftool-like image metadata reader and writer in pure Rust

## install

Download the zip for your system from the
[newest release](https://github.com/noaione/nmanga-rs/releases/latest):

| file | system | GPU |
| --- | --- | --- |
| `nmanga-windows-x64.zip` | Windows x64 | CUDA, HIP and Vulkan |
| `nmanga-linux-x64.zip` | Linux x64 with glibc 2.34 or newer | CUDA, HIP and Vulkan |
| `nmanga-macos-arm64.zip` | macOS on Apple silicon | Metal and Vulkan |

Unpack it into a folder on your `PATH`. It has `nmanga`, and the small `nmanga-gui` that opens the window
without a terminal. `nmanga update` installs newer releases of both. On Windows and Linux, the CPU needs
AVX2, which most have since 2013 (Intel) or 2015 (AMD).

Release binaries include GPU inference (`nmanga pgrt`), EPUB page rendering (`nmanga epub render`),
a window (`nmanga gui`) and `nmanga update`. For GPU runtime setup or building from source with Cargo,
see [installation and setup](docs/setup.md).

## quick start

Set your ripper name and email, and turn on completion for your shell:

```sh
nmanga config
nmanga install-completion
```

The config file is shared with the Python version, so an existing one keeps working. See
[configuration](docs/configuration.md) for all keys and defaults.

Common tasks:

```sh
# rename the pages of a chapter, then pack them
nmanga releasesch ./c012 -t "Some Series" -pub "Some Publisher" -ch 12 -y 2026 --pack

# see what a rename would do without changing anything
nmanga shiftname ./pages -t "Some Series" -vol 1 --dry-run

# denoise or upscale on a GPU with a .ummodel package
nmanga pgrt backends
nmanga pgrt infer ./c012 -o ./c012-2x -m 2x_model.ummodel
```

`nmanga --help` lists every command and `nmanga <command> -h` explains its options. Short options
can have more than one letter, such as `-vol` for `--volume`. See [CLI commands](docs/commands.md)
for the full list and more examples.

`orchestra` is a new design that does not read the workflow files of the Python version. See
[orchestra workflows](docs/orchestra.md).

## documentation

- [installation, GPU setup and source builds](docs/setup.md)
- [configuration and shell completion](docs/configuration.md)
- [CLI commands](docs/commands.md)
- [orchestra workflows](docs/orchestra.md)
- [the window, for workflows, book files and splitting volumes](docs/gui.md)
- [changelog](CHANGELOG.md)
- internal design notes, port plans and release guides live in [`docs/dev/`](docs/dev/)

## licence

[MPL-2.0](LICENSE)

The licences of what else is in the binaries are in the `THIRD-PARTY-LICENSES.txt` of each release.

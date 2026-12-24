# nmanga

A command line tool that helps with archiving manga: naming pages, packing releases and splitting
volumes into chapters. It is a port of [nao-manga-rls](https://github.com/noaione/nao-manga-rls),
which is written in Python.

`orchestra` is a new design that does not read the files of the Python version.

## install

Download the file for your system from the
[newest release](https://github.com/noaione/nmanga-rs/releases/latest):

| file | system | GPU |
| --- | --- | --- |
| `nmanga-windows-x64.exe` | Windows | CUDA, HIP and Vulkan |
| `nmanga-linux-x64` | Linux with glibc 2.34 or newer | CUDA, HIP and Vulkan |
| `nmanga-macos-arm64` | macOS on Apple silicon | Vulkan |

Rename it to `nmanga`, or `nmanga.exe` on Windows, and put it in a folder that is in your `PATH`. On
Linux and macOS, also run `chmod +x nmanga`. `nmanga update` installs newer releases.

Then set your ripper name and email, and turn on completion for your shell:

```sh
nmanga config
nmanga install-completion
```

Completion supports bash, zsh, fish and PowerShell 7. The config is the same file the Python version
uses, so an existing one keeps working.

### from source

You need Rust 1.95 or newer, a C++ compiler, CMake, pkg-config and
[dav1d](https://code.videolan.org/videolan/dav1d), which is needed to run it too. An x86 machine also
needs nasm. On a Mac with the Xcode tools:

```sh
brew install cmake dav1d pkg-config
```

Then run this in a copy of the repository:

```sh
cargo install --path crates/nmanga --locked
```

## upscaling and denoising

`nmanga pgrt` is in the builds of a release. From source it is only there in a build for the GPU: add `--features vulkan` to the `cargo install`
command, or `cuda` or `hip`, which need the tools of NVIDIA or AMD to build. Vulkan works on most GPUs.
On a Mac, install the [Vulkan SDK](https://vulkan.lunarg.com/sdk/home) with its system-wide files first.

```sh
nmanga pgrt backends
nmanga pgrt infer ./c012 -o ./c012-2x -m 2x_model.ummodel
```

[pemulih-gambar](https://github.com/noaione/pemulih-gambar-rt) makes a package from a `.safetensors` or
`.pth` checkpoint.

## rendering EPUB pages

Some EPUB files have text on top of their images. `nmanga epub render` draws the pages of an unpacked
EPUB, with the text. It is in the builds of a release, and from source only in a build with it:

```sh
cargo install --path crates/nmanga --features epub-render
```

It uses a Chromium, Google Chrome, Microsoft Edge, Vivaldi or Helium that you already have. If it does
not find yours, or to pick another, set `CHROME` to the path of its program.

Without any of them it asks whether to download Chrome Headless Shell from Google, about 100 MB. It only
asks in a terminal. The browser goes to `~/.cache/nmanga/chromium`, or `AppData/Local/nmanga/chromium`
on Windows, and stays there until you delete that folder.

## commands

| command | what it does |
| --- | --- |
| `releases`, `releasesch` | Rename and tag the pages of a volume or of a chapter. |
| `shiftname` | Number the images of a folder again. |
| `tag`, `rawtag` | Write a title and your email into the images of a folder. |
| `strip` | Remove all metadata from the images of a folder. |
| `jpegify`, `jxlify` | Convert the images of a folder to JPEG or JPEG XL. |
| `optimize` | Make PNG and JPEG files smaller without changing a pixel. |
| `rescale`, `rescale2` | Resize images, `rescale2` with another kernel for gray pages. |
| `autolevel2` | Stretch the shades of pages so that ink is black and paper is white. |
| `posterize` | Reduce images to gray with a fixed number of shades. |
| `autoposterize` | Do that only as far as each page allows, for smaller files. |
| `forcegray` | Convert images to gray PNG. |
| `imops chop` | Cut pixels off the sides of images. |
| `imops deblur` | Sharpen soft pages. |
| `spreads` | Find two-page spreads, join their pages into one image, or split them again. |
| `mixmatch` | Take the smaller file of each pair from two folders. |
| `lookup` | Find sizes, broken images, images in color, the black and white or the shades of pages, the size a page had before it was upscaled, or the quality of JPEG, WebP and AVIF files. |
| `pgrt` | Denoise or upscale images on a GPU with a `.ummodel` package, or look at such a package. See below. |
| `orchestra run`, `orchestra validate` | Run a workflow of nodes over a folder or the volumes of a book, or check one. See [docs/orchestra.md](docs/orchestra.md). |
| `epub` | Take the images out of an EPUB, put new images into an unpacked one, or compare two EPUB files. Some builds can also draw the pages, see below. |
| `pdf expand`, `pdf wide` | Make the page boxes of a PDF larger, or show the whole of spreads that were cropped to one page. |
| `timewizard` | Set the date of the images in a folder, or of an archive. |
| `pack`, `packepub` | Pack a folder into a CBZ, CB7 or EPUB. |
| `packcomment` | Change the comment of an archive. |
| `autosplit` | Split volumes into chapters by the names of the pages. |
| `manualsplit` | Split a volume into chapters by page numbers you type in. |
| `merge` | Merge archives into one. This deletes the originals. |
| `calc` | Work out a DPI or a size in pixels. |
| `update` | Install the newest release, or only look for it with `--check`. Only in the builds of a release, others are updated with Cargo. |

`nmanga <command> -h` explains the options. Short options can have more than one letter, such as
`-vol` for `--volume`.

## examples

Rename the pages of a chapter, then pack them:

```sh
nmanga releasesch ./c012 -t "Some Series" -pub "Some Publisher" -ch 12 -y 2026
nmanga pack ./c012 -t "Some Series" -ch 12 -y 2026
```

See what a rename would do, without changing anything:

```sh
nmanga shiftname ./pages -t "Some Series" -vol 1 --dry-run
```

Convert the pages of every volume in a folder to JPEG XL:

```sh
nmanga jxlify ./volumes --recursive -o ./volumes-jxl -d 1.0
```

Split every volume in a folder into chapters:

```sh
nmanga autosplit ./volumes -t "Some Series" -pub "Some Publisher"
```

## licence

[MPL-2.0](https://www.mozilla.org/en-US/MPL/2.0/)

The licenses of what else is in the binaries are in the `THIRD-PARTY-LICENSES.txt` of each release.

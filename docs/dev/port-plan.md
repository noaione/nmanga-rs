# port plan

How `nao-manga-rls` moves to this repository. What gets ported is in
[port-inventory.md](port-inventory.md).

## crates

| crate | contents | depends on |
| --- | --- | --- |
| `nmanga-core` | names, archives, exporters, renaming, chapter splitting, config | no image code |
| `nmanga-image` | open, save, filter, detect, tag, optimize | core |
| `nmanga-infer` | `.ummodel` inference | image |
| `nmanga-orchestra` | config models, rules, runner, actions | core, image, infer (optional) |
| `nmanga` | the command line | all of the above |
| `nmanga-ebook` | EPUB and PDF, later | core, image |
| `nmanga-gui` | later | the same libraries as the command line |

Create a crate when its phase starts, not before.

The split follows what is expensive to build. `nmanga-core` compiles fast and needs no C
compiler. `nmanga-image` builds jpegli, libaom and libwebp, so it needs cmake and a C and C++
compiler. `nmanga-infer` brings in the GPU backends.

## rules for the libraries

These are what make a GUI possible later.

- No printing, prompts, progress bars, `clap` types or `process::exit` outside `nmanga`.
- Long work takes an observer for progress and warnings, and a way to cancel.
  `ChapterSplitObserver` in the Python code is the model for this.
- Anything that asks the user, such as the `pause` action, goes through that observer.
- Settings are passed in. Only the command line and the GUI read the config file.
- Each library has its own `thiserror` error type.
- Work runs on plain threads. The process pool and the log queue in Python only exist
  because of the interpreter lock.
- Never write over a file directly. Write a temporary file next to it, then rename.

## image crates

These are git dependencies, because none of them are used from crates.io here.

`lukisan` pins `gambaran-dasar` to one commit. `gambaran` must come from that same commit, or
the two disagree on what an image is and nothing encodes. Checked on 2026-12-23: gambaran
`8fd839f` with lukisan `ebfd910` does not compile together, and gambaran `cc2570a` does.

Start with these:

```toml
[workspace.dependencies]
gambaran = { git = "https://github.com/noaione/gambaran-python.git", rev = "cc2570a0ac41df85e885b33539fd69f857f8148b" }
lukisan = { git = "https://github.com/noaione/lukisan-python.git", rev = "ebfd910" }
prasasti-gambar = { git = "https://github.com/noaione/prasasti-gambar.git", rev = "9b7a019" }
mangafilters = { git = "https://github.com/noaione/goresan-python.git", rev = "0e2c521" }
mangaspreads = { git = "https://github.com/noaione/goresan-python.git", rev = "0e2c521" }
mangacolor = { git = "https://github.com/noaione/goresan-python.git", rev = "0e2c521" }
unsize = { git = "https://github.com/noaione/goresan-python.git", rev = "0e2c521" }
```

To move gambaran forward, bump the revision in lukisan first, then both revisions here.
To work on a local checkout, add a `[patch]` for `gambaran-dasar` and point `gambaran` at the
same checkout. If gambaran lacks something, add it there and not here.

`goresan` itself stays a Python extension. Depending on the four crates under it means that
repository does not have to be split.

### what was tried

On a Mac, a small program did this, once with the revisions above and once with local
checkouts and that `[patch]`: encode a PNG with lukisan, decode it with gambaran, find the black peak and level it with
`mangafilters`, encode and optimize it again, and read its tags with `prasasti-gambar`. It
also linked `mangaspreads`, `mangacolor` and `unsize`.

Two results matter for releases:

- The program linked `libdav1d` from Homebrew. AVIF reading
  therefore needs dav1d on the user's machine, unless it is linked statically or the `avif`
  feature is turned off.
- `pemulih-gambar-rt` built with only its `vulkan` feature and listed Vulkan as available. No
  model was run.

Linux and Windows were not tried.

## phases

Each phase ends with something usable. Port the matching Python tests in the same phase.

### 1. core

Names, regexes, the archive reader, exporters, the rename planner, config and chapter
splitting. Commands: `releases`, `releasesch`, `shiftname`, `pack`, `packepub`,
`packcomment`, `autosplit`, `manualsplit`, `merge`, `timewizard`, `calc`, `config`.

Do the number type and the rename planner first, because most of the rest uses them. Set up
CI for Linux, macOS and Windows here, while builds are still quick.

### 2. images

Open and save, then `jpegify`, `jxlify`, `optimize`, `rescale`, `forcegray`, `tag`, `rawtag`,
`strip`, `imops chop`, `mixmatch`, and the lookups that only read files.

Compare against the Python version on the same pages. Lossless output must have equal pixels.
For JPEG and JXL, compare the bytes first, since both versions use the same encoder.

### 3. levels and detection

`autolevel2`, `analyze-peaks`, `posterize`, `autoposterize`, `analyze-shades`, `spreads`,
`imops deblur`, `lookup colorama`, `lookup unsize`.

This is where the code from the goresan bindings is rebuilt. Test gray, palette, 16-bit and
colour pages, because those take different paths.

### 4. inference

`pgrt infer`, `peek`, `backends`, `to-ummodel`. Off by default until the release builds are
sorted out. CUDA and HIP need testing on machines that have them.

### 5. orchestra

Goes after inference, so that `denoise` and `upscale` are not stubs. The files in the
Python `samples/` folder must load, apart from any that use an ONNX or npz model.
Generate the JSON schema from the Rust types.

### 6. ebooks

`epub extract`, `merge-images` and `diff`, then `pdf` once its library is decided.

### the GUI

Can start any time after phase 2, beginning with manual splitting. It needs the core and
image crates and nothing from the command line.

## open questions

For the maintainer:

- **Short flags.** `-vol`, `-pub`, `-ch` and others have several letters after one dash.
  `clap` does not support that. Either only keep `--volume` and friends, or rewrite the
  arguments before parsing. Proposal: long names only. Old scripts would need changes.
- **PDF editing.** `hayro` reads and renders, and `hayro-write` describes itself as internal.
  `lopdf` (MIT) changed a `CropBox` and saved it on one sample file. Proposal: `lopdf` for
  boxes, `hayro` for rendering.
- **RAR.** The `unrar` crate is MIT or Apache-2.0, but it builds the UnRAR source, whose
  licence forbids using it to make a RAR compressor. Proposal: an optional feature.
- **Broken archive names.** Python repairs them with `ftfy`. Decide whether to look for a
  port, or only decode Shift-JIS names from zip files.
- **`epub render`.** Dropped above. Say so if it is still in use.
- **The runtime repository.** The inference crates are in `umzi-native`, while their
  metadata says `pemulih-gambar-rt`. Settle the name before pinning it. If it is private, CI
  needs access.

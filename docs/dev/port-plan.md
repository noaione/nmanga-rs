# port plan

How `nao-manga-rls` moves to this repository. What gets ported is in
[port-inventory.md](port-inventory.md). The new orchestrator is in
[orchestra-design.md](orchestra-design.md), and what the commands print is in
[console-output.md](console-output.md). Bugs and limits are in [known-issues.md](known-issues.md).

## crates

| crate | contents | depends on |
| --- | --- | --- |
| `nmanga-core` | names, archives, exporters, renaming, chapter splitting, config | no image code |
| `nmanga-image` | open, save, filter, detect, tag, optimize | core |
| `nmanga-infer` | `.ummodel` inference | image |
| `nmanga-ebook` | EPUB and PDF | core, image |
| `nmanga-orchestra` | the workflow graph, its nodes and the runner | core, image, infer (optional) |
| `nmanga` | the command line | all of the above |
| `nmanga-gui` | the window, with egui | core, image, orchestra |

Create a crate when its phase starts, not before.

The split follows what is expensive to build. `nmanga-core` needs no C compiler, only dav1d, because
it reads page sizes with gambaran. `nmanga-image` builds jpegli, libaom and libwebp, so it needs cmake
and a C and C++ compiler. `nmanga-infer` brings in the GPU backends.

`nmanga-image` started in phase 1 with tagging only, because `releases` tags its pages by default.
Tagging is all Rust, so nothing needs a C compiler yet, except the build of `renamore` on Windows.

## rules for the libraries

These are what make a GUI possible later.

- No printing, prompts, progress bars, `clap` types or `process::exit` outside `nmanga`.
- Long work takes an observer for progress and warnings. `ChapterSplitObserver` in the Python code is
  the model for this.
- Long work also takes a `CancelToken`, and asks it between pages. It then returns early with an error,
  and what it had not finished is removed when it is dropped, such as a temporary file or a browser.
- Anything that asks the user, such as the `pause` action, goes through that observer.
- Settings are passed in. Only the command line and the GUI read the config file.
- Each library has its own `thiserror` error type.
- Work runs on plain threads. The process pool and the log queue in Python only exist
  because of the interpreter lock.
- Never write over a file directly. Write a temporary file next to it, then rename. `pack` and
  `packepub` rename the old file instead, see the decisions below.

## image crates

These are git dependencies, because none of them are used from crates.io here.

`lukisan` reads images through `gambaran-dasar`. That must come from the same commit as `gambaran`,
or the two disagree on what an image is and nothing encodes. So neither lukisan nor this workspace
gives a `rev` for gambaran, and `Cargo.lock` holds the commit for both.

Start with these:

```toml
[workspace.dependencies]
gambaran = { git = "https://github.com/noaione/gambaran-python.git" }
lukisan = { git = "https://github.com/noaione/lukisan-python.git", rev = "469422c" }
prasasti-gambar = { git = "https://github.com/noaione/prasasti-gambar.git", rev = "9b7a019" }
mangafilters = { git = "https://github.com/noaione/goresan-python.git", rev = "0e2c521" }
mangaspreads = { git = "https://github.com/noaione/goresan-python.git", rev = "0e2c521" }
mangacolor = { git = "https://github.com/noaione/goresan-python.git", rev = "0e2c521" }
unsize = { git = "https://github.com/noaione/goresan-python.git", rev = "0e2c521" }
```

To move gambaran, run this. lukisan only needs a change if `gambaran-dasar` breaks something in it.

```sh
cargo update gambaran-dasar --precise <commit>
```

Never give one of them a `rev` alone, because Cargo then builds `gambaran-dasar` twice.
To work on a local checkout, add a `[patch]` for both `gambaran` and `gambaran-dasar`.
If gambaran lacks something, add it there and not here.

`goresan` itself stays a Python extension. Depending on the four crates under it means that
repository does not have to be split.

### what was tried

On a Mac, a small program did this, once with gambaran `cc2570a` and lukisan `ebfd910`, and once
with local checkouts and that `[patch]`: encode a PNG with lukisan, decode it with gambaran, find
the black peak and level it with `mangafilters`, encode and optimize it again, and read its tags
with `prasasti-gambar`. It also linked `mangaspreads`, `mangacolor` and `unsize`.

Two results matter for releases:

- The program linked `libdav1d` from Homebrew. AVIF reading therefore needs dav1d on the
  user's machine, unless it is linked statically or the `avif` feature is turned off.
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

`--optimize` of `releases` and `releasesch` stops with a message until phase 2.

### 2. images

Open and save, then `jpegify`, `jxlify`, `optimize`, `rescale`, `rescale2`, `forcegray`,
`tag`, `rawtag`, `strip`, `imops chop`, `mixmatch`, and the lookups that only read files.

Compare against the Python version on the same pages. Lossless output must have equal pixels.
For JPEG and JXL, compare the bytes first, since both versions use the same encoder.

Done on 2026-12-23 with 16 small pages of every kind: gray, 16-bit, alpha, palette, with a profile,
and JPEG, JXL, WebP and AVIF. What Python can do had the same bytes, except for:

- 16-bit gray, which stays gray here on purpose.
- `jxlify`, where `jixel` 0.5.17 differs from the 0.5.16 in lukisan 0.0.8. With 0.5.16 lossless files
  were the same. Effort 9 was only the same with one page at a time, tried on two pages, because it
  varies in both versions.
- `optimize -ax`, because the Python binding of lukisan always uses compression 11. With 11 the files
  were the same.

### 3. levels and detection

Done: `autolevel2`, `posterize`, `autoposterize`, `spreads`, `imops deblur`, and the lookups `peaks`,
`shades`, `colorama` and `unsize`. `lookup peaks` and `lookup shades` were `analyze-peaks` and
`analyze-shades`.

This is where the code from the goresan bindings is rebuilt. Test gray, palette, 16-bit and
colour pages, because those take different paths.

`autolevel2` was compared with the Python version on 17 pages: gray, RGB, palette, with alpha, and a
JPEG. The PNG files are the same byte for byte, with the defaults, with `-nbp`, and with
`-kc --no-white`. JPEG files have the same pixels but no JFIF header, as in `jpegify`. `lookup peaks`
gave the same JSON for them, and for 24 random pages with 7 sets of options. 16-bit pages differ,
because the Python version never levels them.

`posterize` with 5 combinations of `-b` and `-m`, `-ssim`, and `autoposterize` with and without `-pm`
gave the same files on 13 pages, except for a 16-bit page and a page in color. `lookup shades` found
the same shades.

The rest was compared on generated pages too:

- `spreads join` and `split` made the same PNG files, except where 16-bit or CMYK pages are padded.
- `spreads detect` found the same spreads with the same scores as goresan 0.0.4, when built with the
  `mangaspreads` of that release. The one used here is newer and can find others.
- `imops deblur` made the same files for 27 of 28 pages with 6 sets of options. The Python version
  refuses the other one, a float page with samples outside 0 to 1.
- `lookup unsize` gave the same 296 results.
- `lookup colorama` gave the same verdicts and scores for 42 pages with both models, except for 16-bit
  gray and lossy gray WebP.

None of this has been tried on real scans.

### 4. inference

Done: `pgrt infer`, `peek`, `backends`. Off by default until the release builds are
sorted out, with a feature for each of `vulkan`, `cuda` and `hip`. `pgrt` alone builds without a GPU
backend, which is enough for `peek`.

Compared with the Python version on a Mac with Vulkan:

- `infer` gave the same pixels with a 1x and a 2x model, for every `--tiling` and the other options.
  Palette and 16-bit pages differ, because the Python version breaks or limits them.
- `--tta` turns whole pages instead of tiles, so it is off by 0.3 of 255 on average at most.

Left to do:

- CUDA and HIP were neither built nor run, so `--fit-vram` never picked a tile size on a GPU. They need
  machines that have them.
- `--fit-vram` on Vulkan. The kernels there give no free VRAM, so the runtime has to add it.
- Very small tiles, such as `-t 8 -to 3`, crash the Metal driver. The Python version does the same.

### 5. ebooks

`epub extract`, `merge-images` and `diff`, then `pdf expand` and `pdf wide`. `epub render`
goes last, as an optional feature. All of it is done.

### 6. orchestra

The new design in [orchestra-design.md](orchestra-design.md), not a port. It goes near the end
because its nodes are thin wrappers over what the earlier phases built. The nodes that clean a
folder came first, then the book file and the nodes for a release. This phase is done.

### the GUI

`nmanga-gui` is a binary of its own, so that the command line does not carry a window toolkit. It uses
the libraries and nothing from the command line. Manual splitting and the editor for `orchestra` with its
runner are done, see [gui.md](../gui.md).

Ideas the maintainer wants, in about this order:

1. A page preview: a double click shows a page large, with the arrow keys to go on.
2. Undo and redo in manual splitting. Workflows have it.
3. An editor for book files, in which chapters, spreads and color pages are picked from the page grid.
4. One page before and after a workflow, to tune `autolevel` or `infer`.
5. A queue: several volumes that run one after another.
6. Remembering recent files, the size of the window and the last output folder.

It also needs a place in the releases.

## decisions

As of 2026-12-23.

### names and numbers

- `1.05` is read as `1.5`, and `1.10` stays `1.10`. `1.9` sorts before `1.10`.
- A split chapter such as `2.1` is written `002.1`, and an extra one such as `2.5` is `002x1`.
  Python gives some of them the same name.
- `p` right after a letter is not a page number, so `mangap001` is not read.
- Names of releases stay as written on Linux and macOS, except for `/`. On Windows, characters that
  cannot be in a file name are replaced. Tags always keep the text as it was given.

### archives

- Folders, zips and plain tars are read directly. Rar, 7z and compressed tars are unpacked once,
  into memory up to 512 MB and into a temporary file past that.
- File names in a zip are read as UTF-8, then Shift-JIS, then code page 437. There is no port of
  `ftfy`.
- An archive with two files of the same name is refused, because one of them would be lost.
- `merge` keeps the page order of its archives, and `manualsplit` sorts by page number. Where the names
  sort differently without their folders, every page gets a number in front. `autosplit` needs none,
  because the names it accepts sort by page.
- `merge` and the split commands write under a temporary name and rename the file when it is
  complete. They skip or read files by name, so half a file must never have the final name.
- `pack` and `packepub` write under the final name. An old file gets a random suffix such as
  `.old-1a2b3c4d`, is deleted when the new one is complete, and gets its name back after an error.

### errors

The libraries have `thiserror` types that keep their cause. The command line uses `color-eyre`. See
[console-output.md](console-output.md).

### short flags

`clap` stays, and flags such as `-vol` and `-pub` keep working. It has no multi-letter short
flags of its own, so two small pieces go around it:

- Each one is a hidden alias of its long name. Before parsing, `-vol` becomes `--vol` if the
  current command has that alias. Tried with `-vol 1`, `-vol=1`, a negative number as a value,
  and `-- -vol`.
- The options part of the help is drawn by us, with the layout of the Python version.

An alias wins over a group of one-letter flags spelled the same way.

Other parsers were tried. `bpaf` accepts `-vol 1`, but not `-vol=1`, and each flag has to be
declared twice. `getopts` accepts both, but has no subcommands. `pico-args` and `argparse`
refuse such names.

### PDF

`flpdf` (MIT or Apache-2.0) edits page boxes. It is a port of `qpdf`, which the Python version uses
through `pikepdf`, and writes the whole file again. Stream data is copied as it is. A file that needs a
password is refused, and one that is damaged is repaired with a warning. It took the place of `lopdf`,
which is older and slower.

It is pinned to a commit. `flate2` has `zlib-rs` turned on for it, as it leaves that choice to us.
`hayro` draws pages for `pdf render`, and calculates the functions of ink color spaces for
`pdf fix-black`, see [pdf-plan.md](pdf-plan.md). It is taken from git, as its last release needs older
versions of `moxcms`, `skrifa` and others than our other crates do. `png` and `zune-jpeg` are patched to
the commits that `lukisan` and `gambaran` use, so there is only one of each. `fontdb` finds the installed
fonts.

### `epub render`

An optional feature that uses a Chromium browser the user already has. `epub/chromium.rs` finds the browser, starts it and talks to it over one blocking
connection:

- `chromey_cdp` and `chromey_types` (MIT or Apache-2.0) are the types of the DevTools protocol.
- `tungstenite` is the WebSocket. `chromey` itself needs tokio.
- `headless_chrome` was used before. It always builds `ureq`, even with `offline`, and waits up to
  100 ms for each message.

A book is not trusted. The browser asks for every file at an address that does not exist, and nmanga
answers from the folder of the book or refuses.

A book of 21 pages with text took 5.5 s instead of 23 s with `headless_chrome`, in a debug build, and
gave the same files. The Chromium of Playwright, both kinds of it, and Vivaldi were tried.

If there is none, `commands/browser.rs` asks and downloads Chrome Headless Shell with `ureq`. Google
gives no checksum that is signed, so it relies on HTTPS. It never looks for a newer one, which is fine as
the pages run no scripts and cannot reach the network.

### updates

`nmanga update` reads plain files over HTTPS, from an S3 bucket behind a domain. Only the workflow that
uploads them knows it is S3. The files are signed with minisign, as a checksum from the same server would
prove nothing. It is a feature for release builds only, and nothing looks for updates by itself. See
[releasing.md](releasing.md).

### RAR

We use `rar-reader` (BSD-2-Clause), for reading only. It is safe Rust with no dependencies, ported
from the RAR readers in libarchive. It states that no UnRAR code was used.

It cannot read these, and says so in its errors:

- Solid RAR 4 archives, after the first file.
- Compression older than RAR 2.9, and the newest RAR 7 kind.
- Archives with a password.

`rars` (Apache-2.0) reads the first two. Both were run on 127 archives from the tests of
`rars`:

- 59 gave the same files, and no archive gave different files.
- 38 were read by `rars` only. 15 of them use old compression and 5 are solid RAR 4.
- 12 were read by `rar-reader` only. All are split archives, where `rars` needs another call
  that was not tried.
- 18 were read by neither.

That set is made of odd cases on purpose, so try real CBR files too. Keep the crate behind the
archive reader. If solid archives turn out to be common, `rars` can take its place.

The `unrar` crate is out. It builds the UnRAR source, whose licence allows handling RAR files
but not recreating the RAR compression algorithm. A limit on use means it is not an open
source licence. The wrapper also crashed on 11 of the 127 in a debug build.

### the inference runtime

Pin it from `https://github.com/noaione/pemulih-gambar-rt.git`. A local checkout may still be
in a folder with the old name, `umzi-native`.

### orchestra

- A node that answers a question has an output for each answer, such as `color` and `gray` of
  `detect_color`. There is no general `split` node.
- Volume facts are in a book file of their own, which only the nodes for a release read.
- There is no `orchestra gen`. Example workflows in the docs take its place.

# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/), and the
project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

`epub render` no longer needs a browser, and the Book tab can read chapters from a contents page.

### Added

- **Book tab**
  - Click or drag over a page to read its text.
  - Fill in the chapters from the contents page.
  - See the pages of PDF and EPUB volumes.
  - Give a chapter its own volume, for omnibus books.
  - `C` starts a chapter, and `S` toggles a spread.
- **Window**: show a page at its real size with `Z`, and choose or download the text reader model in Settings.
- **EPUB**
  - `epub render` takes several books, and `--pages` for only some pages.
  - `--dpi`, `--size`, `--scale` and `--margin` change how novels look.
  - `--font` (`fonts` in `load_epub`) is for text that has no font in the book.
  - Dark gray text becomes real black.
- **Color detection**: OGSOX v2 models (`ogsox-v2.mclrpack`) work wherever a color model is used.

### Changed

- **EPUB**
  - `epub render` and `load_epub` draw pages without a browser, in less than half of the time and memory.
  - They no longer need a page size.
  - `epub render` says so if a book is copy protected.
  - `--size` replaces `--default-w` and `--default-h`, and `--no-fix-black` replaces `--no-autolevel`. The old
    ones still work for now.
  - **Breaking**: `no_autolevel` of `load_epub` is now `no_fix_black`.
- **Color detection**: `lookup colorama` and `detect_color` are much faster for pages stored in gray.
  - They no longer decode those, so use `lookup broken-images` to find broken ones.

### Removed

- **EPUB**
  - **Breaking**: `--upper-limit`, `--peak-min-pct`, `--peak-prominence-pct` and `--peak-offset`, also in
    `load_epub`. Black is found without them.
  - The browser download. You can delete `~/.cache/nmanga/chromium`, or `AppData/Local/nmanga/chromium` on
    Windows.
- **Book tab**: the Color button, `O` key and Color pages list, as the color model finds those pages.
- **Building**: the `epub-render` feature, as it is always included.

### Fixed

- **Contents pages**: columns, sideways headings, split words and extra chapters are read correctly.
- **EPUB**
  - Blurry images no longer make the text blurry.
  - Pages with a cropped, turned or covered image are drawn, and not copied.
  - More CSS for lists, fonts, spacing and margins works.

## [0.2.0] - 2026-12-30

`nmanga pgrt` can use Metal on macOS, `pdf render` is a lot faster, and each
release now is a zip that has `nmanga-gui`.

### Added

- **GPU inference**
  - Metal on Apple Silicon, with `--backend metal`.
  - `--fit-vram` on Vulkan and Metal.
  - `--precision fp32` for GateRV2 and MoESR models on CUDA.
- **Posterizing**: `--check-banding` for `posterize` and `autoposterize` skips pages that would show banding.
- **Workflows**: `pack_gray` for `encode_png` makes smaller files of gray pages with few shades.
- **Releases**: `--pack` for `releases` and `releasesch` also makes a CBZ.

### Changed

- **Downloads**: one zip for each system, with `nmanga` and `nmanga-gui`.
  - `nmanga update` installs both from now on, but updating from 0.1.0 only replaces `nmanga`.
- **PDF**
  - `pdf render` takes less time and memory, mostly for scans.
  - Optimized pages save in a quarter of the time, but are about 10% larger. `nmanga optimize` still makes them
    as small as before.
  - Black-and-white scans are sharper and smaller.
  - Pages without images have at least 600 DPI. `--max-dpi 300` makes them smaller.
  - More gray pages are found without `--color-model`.
  - CMYK pages with only black ink get real black. `--no-fix-black` turns that off.
- **Images**
  - `posterize`, `autoposterize` and `pdf render --bits` save gray pages with few shades as smaller PNG files.
  - Making a gray image smaller takes half of the time.

### Fixed

- **PDF**
  - JPEG pages with other colors or a rotation in the PDF are no longer copied as they are.
  - Crop marks and hidden images no longer change the resolution of a page.
  - Gray images with a color profile, and scans that are turned a bit, keep their brightness.
  - A3 pages work with 1200 DPI.
  - More fonts show all of their letters, and more unusual files open.

## [0.1.0] - 2026-12-25

nmanga has a window now, and much of what it does to images, archives, EPUB and PDF files takes less time.

### Added

- **Window**: `nmanga gui`, see [docs/gui.md](docs/gui.md).
  - Edit, run and queue workflows.
  - Compare pages before and after a workflow.
  - Make the book file of a release, or split a volume by eye.
  - Change settings and install updates.
- **Windows**: `nmanga-gui-windows-x64.exe` opens the window without a console.
  - It is a separate download that `nmanga update` does not bring.

### Changed

- **Recursive**: `--recursive` also does each `.cbz`, `.cbr` and `.cb7` in the folder. Commands that change images
  in place only do the folders.
- **Workflows**
  - `orchestra run` with `--recursive` or `--book` skips finished volumes. `-f` does them again.
  - `infer` runs next to the other nodes.
  - `join_spreads` works without a book, and `level` takes `auto` as `gamma`.
- **File sizes**
  - Archives store images as they are, for files that are 2% larger. `--compression-level 7` is what it was before.
  - `optimize` takes half of the time, for PNG files that are 1% larger. `-l 2` is what it was before.
- **Speed**: `epub render`, `epub diff`, `pdf render`, `jxlify`, `--use-ssimulacra2`, CB7 and CBR files, and the
  preview of a workflow take less time.
- **EPUB**: `epub render` takes an `.epub` file, and not only an unpacked folder.
- **Building**: needs Rust 1.101 or newer.

### Fixed

- **PDF**: `pdf render` draws the other pages if one cannot be read.
- **Workflows**: `join_spreads`, `rename` and `color_pages` work on PDF and EPUB pages, and on names without a
  `p004`, see [docs/orchestra.md](docs/orchestra.md#the-book-file).

## [0.0.1] - 2026-12-24

Initial Rust port of `nao-manga-rls`: page naming, archive packing and splitting, image conversion
and optimization, leveling, posterizing, sharpening, page analysis, GPU inference, EPUB/PDF tools,
and node-based release workflows.

### Added

- **Release, packing & splitting**: `releases`, `releasesch`, `shiftname`, `timewizard`, `tag`,
  `rawtag`, `strip` (including `.tif`), `pack`, `packepub`, `packcomment`, `autosplit`,
  `manualsplit` (with missing/overlap page warnings and confirmation), and `merge`.
- **Image processing**: `jpegify`, `jxlify`, `optimize` (plus `--optimize` on
  `releases`/`releasesch`), `rescale`, `rescale2`, `forcegray`, `autolevel2`, `posterize`,
  `autoposterize`, `spreads` (`detect`, `join`, `split`), `imops` (`chop`, `deblur`), and
  `mixmatch`.
- **Analysis**: `calc`, and `lookup` (`imagesize`, `nongray`, `colorama` via channel comparison or
  `.mclrpack` models, `broken-images`, `peaks`, `shades` with `-r`/`-t`, `unsize` with `-t`,
  `jpeg-quality`, `webp-quality`, `avif-quality`).
- **GPU inference**: `pgrt` (`backends`, `infer`, `peek`) for `.ummodel` packages on CUDA, AMD HIP,
  and Vulkan (only in builds with inference).
- **EPUB**: `epub` (`extract`, `merge-images`, `diff`, and `render` in builds with `epub-render`).
- **PDF**: `pdf` (`expand`, `wide`, `recrop`, `inspect`, `unwatermark`, `fix-black`, and `render`,
  which copies single-JPEG pages verbatim and draws other pages on their original image pixels, with
  installed fonts for those the PDF lacks; `--max-dpi`, `--color-dpi`, `--bits`, `--color-model`,
  `--box`, `--reverse`, and `--dry-run` set size, shades, and order; overprinted spot inks mix with
  what is below them, and `inspect` lists them).
- **Workflows**: `orchestra` (`run`, `validate`) with a new JSON node format (`docs/orchestra.md`,
  not compatible with Python workflow files), per-node live progress and timings, `--book` (and
  `-vol`), `-r`/`--recursive`, and full release nodes (`shiftname`, `rename`, `tag`,
  `join_spreads`, `load_archive`, `save_archive`, `level`, `confirm`). `load_pdf` and `load_epub`
  take pages right out of a PDF or EPUB, without `pdf render`, `epub extract` or `epub render` first.
- **Setup & updates**: `config`, `install-completion`, `version`, and signed self-updates via
  `update` (`--check` to check only).

### Changed

Differences from the Python version:

- **Output & errors**: coloured status dots instead of `[INFO]`, thinner progress bars with MPx/s
  for image commands, table output for lookups/`spreads detect`/`shiftname --dry-run`, clearer error
  context, and `"Done in"` excludes prompt wait time.
- **Safety & signals**: pre-flight collision checks before renaming, joining/splitting spreads, or
  converting into the same output path; atomic temporary writes (with `.old-*` backup swap on
  `pack`/`packepub`); `merge` refuses to overwrite non-inputs and deletes originals last; Ctrl+C
  finishes in-flight pages/renames and cleans up (press twice to stop immediately).
- **Naming & splitting**: natural number sorting (`2` before `10`, `1.05` as `1.5`, `1.10` after
  `1.9`), volume-less releases omit chapter numbers from archive titles, `autosplit` also reads
  zip/rar/7z/tar and keeps chapter titles as-is, and `merge`/`manualsplit` prefix page numbers when
  names collide or span folders.
- **Config & completion**: `install-completion` offers multi-letter flags like `-vol`; `config`
  removes the unused `png_tag` toggle (PNG files are always tagged).
- **Image processing**: unreadable/failing pages no longer abort the rest of a batch; `--recursive`
  skips the output folder; 16-bit gray is preserved in `jpegify`/`rescale2` and treated as gray in
  `lookup nongray`; `optimize --level` scales PNG compression directly; `mixmatch` pairs by name;
  `forcegray` creates `backup` only in place; `autolevel2` and `lookup peaks` drop `--legacy`
  (`autolevel2 -gr -f jpg` writes JPEG consistently, `peaks` sorts naturally); `posterize` and
  `autoposterize` skip existing outputs and keep color pages intact; `spreads` uses a newer
  detector, limits `-f auto` JPEG output to JPEG inputs, and ignores 3+ page spreads in `split`;
  `imops deblur --iterations` goes up to 64.
- **Color detection**: `lookup colorama` uses `.mclrpack` models only (auto-detecting kind, dropping
  `-m`, `-csm`, `-fm`, `--gpu`), skips existing outputs without `-f`, and `--force-gray` backs up
  originals unless `-f` is given (converting BMP/TIFF to `.png`).
- **GPU inference**: `pgrt infer` skips existing outputs unless `-f`, handles 16-bit/CMYK/WebP and
  color profiles, supports `--tta` with every `--tiling` mode, and stops on `--fit-vram` under
  Vulkan (which does not report free VRAM). `pgrt peek` fails on unusable packages, and `to-ummodel`
  is removed (use `pemulih-gambar`).
- **EPUB & PDF**: `epub extract` skips existing files, keeps numbering across missing pages, and
  warns instead of making blanks for text-only pages; `epub merge-images` only rewrites replaced
  image links; `epub diff` aligns by image, compares transparency, and exits 1 on diffs;
  `epub render` uses a local Chromium browser (or asks to download Chrome Headless Shell), blocks
  scripts/network, fixes SVG/offset text placement, and drops `--legacy`; `pdf` commands follow
  reader orientation (including rotated pages), keep passwordless encryption, warn on repairs and
  invalidated signatures, and `pdf expand` no longer swaps top and bottom.
- **Requirements**: Windows and Linux builds need a CPU with AVX2. The JPEG and AVIF encoders are built
  with Clang there, and use AVX-512 where the CPU has it.

### Fixed

- **Image processing**: WebP/AVIF support in `jxlify`, `rescale`, `rescale2`, `imops chop`, and
  `imops deblur` (plus out-of-range float samples in `deblur`); off-by-one height/width in
  `rescale`; 16-bit/CMYK white padding and `-g` profile preservation in `spreads join`.
- **Levels & posterizing**: 16-bit support in `autolevel2`, `lookup peaks`, and `autoposterize`;
  `autolevel2 -gr` no longer overwrites or miscounts existing files; fixed `-po` offsets (negative
  values, missing black peaks, `lookup peaks -po`) and black peaks >= 128; `posterize`/
  `autoposterize` preserve extensions when copying and `-pm` no longer forces B&W when no shade
  passes the threshold.
- **Lookups**: `lookup colorama -f` and `lookup nongray -f` refuse moving files into their own
  directory (and guard against case-insensitive collisions); 16-bit gray and lossy gray WebP are no
  longer flagged as color; `lookup colorama --force-gray` works with models; unreadable pages no
  longer abort `colorama`, `unsize`, or `spreads detect`.
- **Naming, archives & splitting**: `packcomment` saves comments; CBZ/CB7 entries keep file
  timestamps; `-hq` works on `releases`/`releasesch`; `releases` reads omnibus volumes from
  `shiftname -vol 1-2`; `shiftname --spreads-aware` numbers spreads without matching-height pages;
  `manualsplit` regex matches page numbers after text; `autosplit` handles path characters in titles
  (e.g. `Fate/Zero`), curly-bracket credits on `--limit-to`, and split chapters like `2.1`.
- **Config & completion**: invalid config values name the offending key; `install-completion`
  respects `ZDOTDIR`.

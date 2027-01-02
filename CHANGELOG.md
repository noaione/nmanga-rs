# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/), and the
project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

`epub render` no longer needs a browser, and the Book tab can read chapters from a contents page.

### Added

- **Book tab**
  - Read text from a page with a PP-OCRv6 model. Click a text box to put its text into the last field, or drag
    over the page to read only that part.
  - "Fill in chapters" reads a contents page into a table to check, and marks what it is unsure about. "Use these"
    replaces the chapters, and undo brings the old ones back.
  - PDF and EPUB volumes show their pages, which can be viewed large and read like those of images.
  - A chapter can have its own volume, such as `2` or `2-3`, so the pages of an omnibus are named after the volume
    they come from.
  - `C` starts a chapter and `S` toggles a spread for the selected pages.
- **Workflow tab**
  - While a workflow runs, each node shows its speed in MPx/s and img/s and about how long it still takes, like
    `nmanga orchestra` does. Nodes that are done keep their speed and time.
  - A list below the graph and in the Queue tab shows the same for all nodes, also if the graph is too small to read.
  - The title of the window says how far a run is, such as `62% · clean`. The icon in the Dock or the taskbar calls for
    you when a run fails, when all runs are done, and when "Ask to go on" waits for an answer.
  - Workflow inputs now have a `path` type for a folder or a file (such as an archive). `load_folder` and
    `load_archive` take `path` and accept either one; existing `folder` and `file` inputs still work with them.
    In the Workflow tab, `path` fields show `Folder…` and `File…` buttons and accept either on drop.
  - The nodes on the left and in the menus are in groups: Load, Pages, Images, Files and Save.
- **Crash reports**: if something in the window crashes, it now says what went wrong, with a report that can be copied
  for an issue. It is also in `crash.txt`, next to `gui.json`, so the next start can tell about a crash that closed the
  window. The report can have names of your files and folders in it.
- **Large pages**: `Z` or a button shows a page at its real size in the Book tab and Manual split. Scroll or drag
  to move around.
- **Settings**: the new Text section chooses the model file that reads text, or downloads the official one from
  Hugging Face.
- **EPUB**
  - `epub diff` now accepts unpacked EPUB folders as well as `.epub` files (including comparing an `.epub` against an
    unpacked folder).
  - `epub merge-images` now accepts an archive (such as a `.cbz`) for the replacement images without unpacking it to a
    temporary folder.
  - `epub render` draws fixed pages, rolls and novels, with the fonts of the book, tables, SVG, and vertical
    Japanese text with furigana. It says what it cannot draw.
  - It takes more than one book, only needs `-o` for another output folder, and draws only some pages with `--pages`.
  - `--dpi` and `--size` set how sharp the pages of a novel are, and `--scale` and `--margin` how they look.
  - `--font` sets an installed font or a file for text without a font in the book, such as `--font Literata` or
    `--font sans-serif=Inter.ttf`. `load_epub` has `fonts` for that.
  - Text in the dark gray of printed ink, such as (35, 31, 32), becomes real black.
- **Color detection**: `--color-model` of `lookup colorama` and `pdf render`, and `color_model` in workflows, take
  OGSOX v2 models (`ogsox-v2.mclrpack`).

### Changed

- **EPUB**
  - `epub render` takes less than half of the time and memory for manga with text on its images.
  - `load_epub` with `mode` `render` no longer needs a browser either, and can draw novels.
  - A book without a page size gets the one that most of its image pages have, or 1200x1800. `default_w` and
    `default_h` of `load_epub` are optional now.
  - `epub render` says so if a book is copy protected, and uses the first layout if a book has more than one.
  - Updated `cetak-buku` to 0.0.1 for `epub render` and `load_epub`, adding color and bitmap glyphs, CSS masks,
    filters, blending, reflections, `shape-outside`, SVG filters and `<foreignObject>` HTML, local `<iframe>`s,
    static form controls, MathML effects and line breaks, mixed writing modes, and `revert-layer`.
- **Renamed options**
  - `epub render`: `--size` replaces `--default-w` and `--default-h`, and `--no-fix-black` replaces
    `--no-autolevel`. The old ones still work, but are deprecated.
  - **Breaking**: `load_epub` has `no_fix_black` in place of `no_autolevel`, like `load_pdf`.
- **Color detection**: `lookup colorama` and `detect_color` no longer decode pages that are stored in gray, which
  takes almost no time now. They do not notice if such a page is broken, but `lookup broken-images` does.
- **JXL**: `jxlify -d 0` and `encode_jxl` with `distance: 0` now losslessly transcode unmodified JPEG files with
  JPEG reconstruction data instead of re-encoding their pixels, and only write `JXLEffort` in Exif. Lossy targets,
  edited images, and unsupported JPEGs still re-encode as before.
- **Archives**: `jpegify`, `jxlify`, `rescale`, `rescale2`, `imops chop`, `imops deblur`, `pgrt infer`, `autolevel2`,
  `posterize`, `autoposterize`, `forcegray` (with `-o`), `lookup broken-images`, `lookup jpeg-quality`,
  `lookup webp-quality`, `lookup avif-quality`, `lookup shades`, `lookup unsize`, `lookup nongray` (without `-f`), and
  `lookup colorama` (without `-f` or `-gr`) now accept a single archive directly, not only a folder.
  - Passing `-r` on an archive, or using in-place options (`forcegray` without `-o`, `lookup nongray -f`,
    `lookup colorama -f`/`-gr`) on a single archive, now stops with a usage error.
  - `lookup` commands (`peaks`, `broken-images`, `shades`, `unsize`, `jpeg-quality`, `webp-quality`, `avif-quality`,
    `nongray`, and `colorama`), `spreads detect`, and `mixmatch` now read images straight from archives without
    unpacking them to a temporary folder, and print the archive's name. `lookup peaks`, `spreads detect`, and
    `mixmatch` also accept single archives directly now.

### Removed

- **EPUB**
  - nmanga no longer uses or downloads a browser. If it downloaded one before, you can delete
    `~/.cache/nmanga/chromium`, or `AppData/Local/nmanga/chromium` on Windows.
  - **Breaking**: `--upper-limit`, `--peak-min-pct`, `--peak-prominence-pct` and `--peak-offset` of `epub render`,
    and the same options of `load_epub`. Black text is found by its color now.
- **Book tab**: the Color button, the `O` key and the Color pages list. The color model looks at the pages itself.
- **Building**: the `epub-render` feature. All builds have `epub render` now.

### Fixed

- **Window**
  - The queue goes on while the window is minimized or covered. It waited after each run until the window was seen again.
  - Closing a minimized or covered window asks about unsaved changes and stops what runs, as it does otherwise.
- **Contents pages**
  - Sideways headings, such as banners, are read both ways up and in full.
  - Columns side by side keep their own titles and page numbers.
  - Words that are split across two lines are joined, and page numbers such as `PAGE 005` are not taken for chapters.
  - Special Story, Short Story, Bonus Story, Extra, Extra Story, Extra Manga and Bonus Manga count as extra chapters.
- **EPUB**
  - Pages with images keep the resolution you asked for, and a blurry image no longer makes the text blurry.
  - A page is only copied if its image fills it. One that is cropped, turned, stretched or has something over it is
    drawn.
  - List markers, `bolder` and `lighter` text, letter and word spacing, `font` shorthands and percentage margins
    follow the CSS of the book.
  - Variable fonts keep their weight and optical size when a book also changes their width.

## [0.2.0] - 2026-12-30

`nmanga pgrt` can use Metal on macOS, `pdf render` is a lot faster, and each
release now is a zip that has `nmanga-gui`.

### Added

- **GPU inference**
  - Metal on macOS arm64 for `nmanga pgrt` and the `infer` node, with `--backend metal`. `auto` tries it before
    Vulkan. Builds from source need the `metal` feature.
  - `--fit-vram` and `fit_vram` work on Vulkan and Metal.
  - GateRV2 and MoESR models also run with `--precision fp32` on CUDA.
- **Posterizing**: `--check-banding` of `posterize`, `autoposterize` and the node skips pages that would show bands
  or change in smooth areas. `--max-fc` and `--max-smooth-mae` set the limits.
- **Workflows**: `pack_gray` of `encode_png` saves gray pages with at most 16 shades in 1, 2 or 4 bits.
- **Releases**: `--pack` of `releases` and `releasesch` also packs the folder into a CBZ, like `nmanga pack`.

### Changed

- **Downloads**: a release is one zip for each system, with `nmanga` and `nmanga-gui`, which only Windows had
  before. `nmanga update` installs both from now on, but updating from 0.1.0 still only replaces `nmanga`.
- **PDF speed**
  - `pdf render` starts sooner, mostly for scans, 1200 DPI books and `--pages`.
  - Optimized pages take about a quarter of the time to save, for files that are about 10% larger. `nmanga optimize`
    still makes them as small as before.
  - Scans with text on top take about two thirds of the time, and black-and-white scans half of the CPU time.
  - Reading a PDF takes half of the memory. On macOS, rendering a whole book takes about 40% less.
  - `--no-optimize` and `load_pdf` are faster, for larger PNG files.
- **PDF quality**
  - Pages without images have at least 600 DPI, even if the rest of the book has less. `--max-dpi 300` makes them as
    small as before.
  - Black-and-white scans stay sharper when they are made smaller, and their files are smaller too. This includes
    scans that are stored in gray.
  - `--bits auto` is faster, and protects gradients on pages that are otherwise black and white.
  - `--bits 2` and `--bits 3` no longer make scans lighter.
- **PDF pages in gray**
  - Most gray pages that are stored in color are found without `--color-model`. If the page is one JPEG, it becomes
    gray without encoding it again.
  - CMYK pages with only black ink get real black, and are saved in gray. `--no-fix-black` turns that off.
- **Copied pages**: `pdf render` copies the JPEG of more pages, such as those with something on it that cannot be seen.
- **Posterizing**: `posterize`, `autoposterize` and `pdf render --bits` save gray pages with at most 16 shades in 1, 2
  or 4 bits right away, without `optimize`.
- **Resizing**: making a gray image smaller takes about half of the time. A few pixels can be one shade off from
  before.

### Fixed

- **PDF pages**
  - A JPEG is no longer copied if the PDF shows it with other colors, or if its tags turn it. You get a warning if the
    end of one is missing.
  - Crop marks, file names and hidden images no longer change the resolution of a page, also with `--box trim`.
  - A3 pages can be drawn with 1200 DPI.
  - PDF files with pages as large as posters no longer give huge images.
- **PDF colors**
  - Gray images with a color profile keep their shades. They could be too dark or too light.
  - Scans that are turned a bit in the PDF are no longer about 1.5% too dark.
- **PDF files**: letters such as small caps show in fonts that are not in the PDF, and more files with an unusual
  structure open.

## [0.1.0] - 2026-12-25

nmanga has a window now, and much of what it does to images, archives, EPUB and PDF files takes less time.

### Added

- **Window**: `nmanga gui` opens nmanga in a window, see [docs/gui.md](docs/gui.md).
  - Edit the workflows of `orchestra` as a graph, and run them with the progress on each node.
  - Queue up several volumes or workflows, which run one after another.
  - Compare a page before and after a workflow or one of its nodes, without saving anything.
  - Make the book file of a release: pick the chapters, spreads, color pages and page names of each volume.
  - Split a volume like `manualsplit`, by picking the pages of each chapter by eye.
  - Go on where the last window was closed, or open a recent file.
  - Change what `nmanga config` has, and install new versions, in its settings.
- **Windows**: `nmanga-gui-windows-x64.exe` opens the window without a console. It is a download of its own, which
  `nmanga update` does not bring.
- **Icon**: for the window and for the `.exe` files on Windows.

### Changed

- **Recursive**: `--recursive` also does each `.cbz`, `.cbr` and `.cb7` in the folder, and leaves out folders without
  images. Commands that change images in place only do the folders.
- **Workflows**
  - `orchestra run` with `--recursive` or `--book` goes on after a stop, as it skips volumes that are saved already.
    `-f` does them again.
  - `join_spreads` takes the `spreads` to join without a book, pages to `skip`, and every limit of the detection.
  - `infer` runs next to the other nodes, and no longer waits for all of them first.
  - `level` takes `auto` as its `gamma`, which is what it did without one.
- **Archives**: images are stored as they are, as they are compressed already. A CBZ of 168 pages takes 0.5 s and not
  2.7 s, for files that are 2% larger. `--compression-level 7` is what it was before.
- **Optimizing**: PNG files take half of the time, and are about 1% larger. `-l 2` is what it was before.
- **EPUB**
  - `epub render` takes an `.epub` file, and not only the folder of an unpacked one.
  - It takes 15 s and not 50 s for a book of 211 pages, and so does `load_epub`.
  - `epub diff` takes 1.8 s and not 7.2 s for 168 changed images.
- **PDF**: a large one opens in 2.4 s and not 3.8 s, and drawing its pages takes about a quarter less time and memory.
  The preview of a workflow shows the next page after 0.3 s.
- **Images**
  - Images that are worked on at the same time share the cores, and `jxlify` uses all of them.
  - `--use-ssimulacra2` of `posterize` is about four times as fast on gray pages, and `pdf render -b auto` takes 40%
    less time.
- **CB7 and CBR**: unpacking takes less time and 200 MB less memory.
- **Building**: needs Rust 1.101 or newer.

### Fixed

- **PDF**: `pdf render` draws the other pages of a PDF if the content of one cannot be read.
- **Workflows**: `join_spreads`, `rename` and the `color_pages` of a book work on the pages of a PDF or an EPUB, and on
  other names without a `p004`. Every page has a number now, see
  [docs/orchestra.md](docs/orchestra.md#the-book-file).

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

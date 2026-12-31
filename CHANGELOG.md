# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/), and the
project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- The Book tab of the window can find the text lines of a large page and draw their boxes over
  it, with a PP-OCRv6 reader ONNX file chosen in Settings. A click on a box puts its cleaned text
  into the field that was typed into last, and a drag over the page reads only the lines inside it.
- The Book tab can fill in chapters from a contents page: "Fill in chapters" shows a table with a
  tick, the number, the title and the first page of each entry, marks what is unsure, and "Use
  these" replaces the chapters and names the page `ToC` if it has no name yet. Undo takes both back.
- The large page of the Book tab and Manual split can be shown at its real size with `Z` or a
  button, and scrolled or dragged when it is larger than the window.
- `C` and `S` start a chapter and toggle Spread for the selected pages in the Book tab, while no
  field is typed into.
- A chapter in the Book tab can have its own Volume, such as `2` or `2-3`, so the chapters of an
  omnibus can name their pages with the volume they come from. An omnibus volume is listed as
  "Volumes 1-2", and adding a volume named for a range does not overlap one that is there.
- Settings has a Text section to choose or drop the PP-OCRv6 reader model file, or download the
  official model from Hugging Face with its checksum checked. It is loaded once when chosen and
  kept loaded for reading text until another is chosen.
- The Book tab shows the pages of PDF and EPUB volumes, drawn into a temporary folder, so their
  pages can be viewed large and read for chapters like those of an image volume.

- `epub render` draws the pages without a browser, with all text, SVG and the fonts of the book, also if they
  are scrambled. It knows fixed pages, rolls and novels, with tables and text around images and large
  first letters, and also in Japanese with vertical text in both directions and furigana, and says what it
  cannot draw.
- `epub render` takes more than one book, and only needs `-o` for another folder than one with the name of the
  book. `--pages` draws only some pages.
- `epub render --dpi` and `--size` say how sharp the pages of a novel are, and `--scale` and `--margin` how
  they look.
- `epub render` makes text black that a publisher left at the dark gray of black ink on paper, such as
  (35, 31, 32).

- `epub render --font` takes an installed font or a file for text without a font in the book, such as
  `--font Literata` or `--font sans-serif=Inter.ttf`. `load_epub` of `orchestra` has `fonts` for that.

### Changed

- `epub render` takes less than half of the time and memory that it did with a browser, for manga with text on its
  images.
- `load_epub` of `orchestra` with `mode` `render` draws the pages without a browser too, also those of a novel.
  `default_w` and `default_h` are optional now.
- `epub render` no longer needs a size for a book that gives none. It takes the one that most pages with only
  an image have, or 1200x1800. `--size` replaces `--default-w` and `--default-h`, which are deprecated.
- `epub render --no-fix-black` replaces `--no-autolevel`, which is deprecated.
- `no_fix_black` of `load_epub` replaces `no_autolevel`, as in `load_pdf`.
- `epub render` says so if a book is protected against copies.
- `epub render` uses the first layout, and not the last, if a book gives more than one.

### Removed

- The Book tab no longer has the Color button, the `O` key or the Color pages list; the color model
  looks at the pages itself.
- nmanga neither uses nor downloads a browser anymore, also not in the settings of the window. If it downloaded
  one before, you can delete `~/.cache/nmanga/chromium`, or `AppData/Local/nmanga/chromium` on Windows.
- The Cargo feature `epub-render`. All builds have `epub render` now.
- `--upper-limit`, `--peak-min-pct`, `--peak-prominence-pct` and `--peak-offset` of `epub render`, and the same
  parameters of `load_epub`. The black of text comes from its color now, and is not measured in the pixels.

### Fixed

- Reading a contents page with sideways chapter headings, such as banners, reads them both ways up
  and wide enough to keep the whole heading, and fills the chapters from their columns with the
  page numbers below. A word broken with a hyphen across two title lines is joined.
- Special Story, Short Story, Bonus Story, Extra, Extra Story, Extra Manga and Bonus Manga are
  extra chapter headings, and the heading is the title when nothing else is printed under it.
- More contents pages are read: columns side by side keep their own titles and page numbers, `PAGE
  005` lines are pages and not labels, a label with its number on the line below takes that number,
  and `Contents`, very unsure lines and stray single letters are left out.
- `epub render` keeps the resolution asked for by `--dpi`, `--size`, or the size of the book's
  pages on pages with images. A sharper image can still make a page sharper, but a blurry one no
  longer makes the text blurry.
- `epub render` copies a page that shows only an image only when that image fills the page, keeps
  its shape, and has nothing else drawn over or around it. A page that CSS crops, turns, stretches,
  or gives a background is drawn instead.
- `epub render` takes string markers in the `list-style` shorthand, relative `bolder` and `lighter`
  weights, and the old `-webkit-` names of `text-align`. The `font` shorthand resets what it
  replaces, and calculated or percentage `letter-spacing` and `word-spacing` are drawn.
- `epub render` keeps `wght` and `opsz` when it applies `font-stretch` or `font-variation-settings`
  to a variable font, and resolves percentage margins at forced page breaks against the page.

## [0.2.0] - 2026-12-30

`nmanga pgrt` can use Metal on macOS, `pdf render` is a lot faster, and each
release now is a zip that has `nmanga-gui`.

### Added

- **Metal inference** on macOS arm64 through `pemulih-gambar-rt` 0.4: `nmanga pgrt` and
  `orchestra`'s `infer` node take `--backend metal`, and `auto` tries Metal before Vulkan on macOS.
  The macOS release includes it; source builds need the `metal` feature. Apple10 (M5) GPUs turn on
  the Metal 4 `tensor_ops` option themselves.
- `--fit-vram` and `fit_vram` work on Vulkan and Metal, which now report their free VRAM.
- GateRV2 and MoESR packages run at `--precision fp32` on CUDA as well.
- `posterize`, `autoposterize` and `orchestra`'s `posterize` node take `--check-banding`
  (`check_banding`) with `--max-fc` and `--max-smooth-mae` to skip pages where posterizing would
  cause local false contours or smooth-area tone shift.
- `orchestra`'s `encode_png` node takes `pack_gray` to pack gray pages with at most 16 shades into
  1, 2 or 4-bit gray or indexed PNG.
- `releases` and `releasesch` take `--pack` to also pack the folder into a CBZ, as `nmanga pack` does.

### Changed

- Releases are a zip for each system now, with `nmanga` and `nmanga-gui`, which was only there for Windows.
  `nmanga update` installs both from now on. Updating from 0.1.0 still only replaces `nmanga`.
- `pdf render` takes less time before it saves the pages, mostly for scans, for books with 1200 DPI, and with
  `--pages`, which no longer prepares the whole file.
- `pdf render --bits auto` now checks local banding and smooth-area error instead of running
  SSIMULACRA2 at each depth, which is faster and protects gradient panels on otherwise black-and-white
  pages.
- `posterize`, `autoposterize` and `pdf render --bits` pack gray pages with at most 16 shades
  directly into 1, 2 or 4-bit gray or indexed PNG without waiting for `optimize`.
- `pdf render` takes about a quarter of the time to save optimized pages, and the files are about a tenth
  larger. `nmanga optimize` still makes them as small as before.
- `pdf render` and `load_pdf` draw gray and black-and-white scans with text on top in about two thirds of the
  time.
- `pdf render` and `load_pdf` draw pages without images with at least 600 DPI, also if the images in the rest of
  the book have less. Before, that could be as low as 300. `--max-dpi 300` makes them that small again, and
  pages with images above 300 DPI too.
- `pdf render` and `load_pdf` keep black-and-white scans sharper when they make them smaller, and the files are
  smaller too. At 600 DPI, pages that are turned a bit in the PDF take less than half of the space, and scans
  whose resolution is not a multiple of that, such as 1050 DPI, about 15% less.
- `pdf render` saves black-and-white scans with 5 shades of gray and a palette if their resolution is not a
  multiple of `--max-dpi`, such as 1050 DPI with a limit of 600. The files are about a third as large, and the
  pages as light as before. Pages where that could be seen keep 16 or all shades, and `--bits 8` keeps all.
- `pdf render` also saves black-and-white scans with 16 shades and a palette if their resolution is a multiple of
  `--max-dpi`, such as 1200 DPI with a limit of 600. The files are about an eighth smaller.
- `pdf render` needs about half of the CPU time for black-and-white scans and for text.
- `pdf` commands and `load_pdf` read a PDF with half of the memory, and `pdf render` needs less for color pages.
- On macOS, `pdf render` takes about 40% less memory for a whole book, as `nmanga` gives back what it no longer needs.
- `pdf render --bits 2` and `--bits 3` no longer make such scans lighter.
- `pdf render` and `load_pdf` also find black-and-white scans that are stored in gray or have gray ink, and keep
  them as sharp.
- `pdf render --no-optimize` and `load_pdf` take less time, for PNG files that are larger than before. They are
  meant for pages that are changed again.
- Making a gray image smaller takes about half of the time with any kernel, and less with `area`. A few pixels
  can be one of 256 shades lighter or darker than before.
- `pdf render` and `load_pdf` find most gray pages that are stored in color without `--color-model`. A JPEG that
  is the whole page becomes gray without encoding it again, also if the model finds it.
- `pdf render` and `load_pdf` make black real black on pages that are a CMYK image with only black ink, and save
  them in gray. `--no-fix-black` turns that off.
- `pdf render` copies the JPEG of more pages: with something on it that cannot be seen, with a mask that hides
  nothing, up to half a point smaller or larger than the page, or described in an unusual way.

### Fixed

- `pdf render` no longer copies a JPEG that has other colors in the PDF than on its own, or that viewers turn
  because of its tags. It warns if the end of one is missing.
- `pdf render` draws A3 pages with 1200 DPI, and says to use a lower `--max-dpi` for larger ones only if that
  helps. Before, it said so even with one.
- `pdf render` and `load_pdf` no longer change the resolution of a page for crop marks, file names and other
  things around the page that cannot be seen, also with `--box trim`. A scan with 1200 DPI and such marks
  became 600 DPI, and one with 150 DPI got twice its size.
- `pdf render` and `load_pdf` keep the shades of gray images with a color profile, and only make their black real
  black. Before, the profile was left out, so other grays could be too dark or too light.
- `pdf render` and `load_pdf` keep the brightness of scans that are turned a bit in the PDF, as publishers do to
  straighten them. Such gray and black-and-white pages were about 1.5% too dark, also if the scan is in
  several parts.
- `pdf render` draws letters whose name has a suffix, such as `h.smcp`, in fonts that are not in the PDF, and
  reads more PDF files with an unusual table of objects.
- `pdf render` no longer makes a page larger for a sharper image that is hidden or mostly cut off, or for text in
  a PDF whose pages are as large as posters, as they have one point for each pixel.

## [0.1.0] - 2026-12-25

nmanga has a window now, and much of what it does to images, archives, EPUB and PDF files takes less time.

### Added

- `nmanga gui` opens nmanga in a window, see [docs/gui.md](docs/gui.md). On Windows,
  `nmanga-gui-windows-x64.exe` does that without a console. It is a download of its own, which `nmanga update`
  does not bring.
  - Edit the workflows of `orchestra` as a graph, and run them with the progress on each node.
  - Go on where the last window was closed, with the same files, inputs and chapters, or open a recent one.
  - Queue up several volumes or workflows, which then run one after another.
  - Compare a page before and after a workflow, or one of its nodes, without saving anything.
  - Make the book file of a release: pick the chapters, spreads, color pages and page names of each
    volume from its pages.
  - Split a volume like `manualsplit`: pick the pages of each chapter by eye, from the grid or
    one large page at a time, then split. Changes can be undone.
  - Change what `nmanga config` has, the colors and the size of the window in its settings.
  - See when a new version is out, install it and start it from the settings. They can also download a browser
    for `load_epub`.
- An icon, for the window and for the `.exe` files on Windows.

### Changed

- `--recursive` also does each `.cbz`, `.cbr` and `.cb7` in the folder, and leaves out folders without images.
  Commands that change images in place only do the folders.
- `orchestra run` with `--recursive` or `--book` leaves out the volumes that are saved already, so it goes on
  after a stop. It refused to start. `-f` does them again.
- `join_spreads` in a workflow takes the `spreads` to join without a book, pages to `skip`, and every limit
  of the detection. It can detect them in `both_orders`, and tells the scores of the spreads that it found.
- `infer` in a workflow starts with its first page and runs next to the other nodes. It waited until all other
  branches were done, such as the gray pages of a book when only the color ones are for the GPU.
- Images that are worked on at the same time share the cores. Optimizing a PNG and making an image smaller took
  up to all of them for each image.
- Archives store the images as they are, as those are compressed already: a CBZ of 168 pages takes 0.5 s
  and not 2.7 s, and a CB7 0.3 s and not 14.6 s, for files that are 2% larger. `--compression-level 7` is what
  it was before. The text of an EPUB is still compressed. `autosplit` and `manualsplit` do the same.
- `optimize` uses the oxipng preset 1 for PNG and not 2, which takes half the time for files that are about 1%
  larger. So do the node, `releases` and `pdf render`, which takes 30% less time. `-l 2` is what it was before.
- `--use-ssimulacra2` of `posterize`, and of the node, scores gray pages about four times as fast: 168 pages take 2.9 s
  and not 6.7 s. `pdf render -b auto` takes 40% less time.
- `jxlify` uses all cores, and takes a fifth less time.
- The preview of a workflow keeps a PDF open, so the next page of a large one is there after 0.3 s and not 3.8 s.
- Opening a large PDF to draw it takes 2.4 s and not 3.8 s, for its first preview and for `pdf render`.
- Workflows spend less time on pages that wait for others, such as for `autolevel` or `join_spreads`.
- Files that stay as they are get copied by the system, which on macOS and some Linux file systems writes and
  stores nothing twice.
- `epub render` takes less than a third of the time: 15 s and not 50 s for a book of 211 pages. So does `mode`
  `render` of the `load_epub` node.
- `epub diff` compares images on several threads: 1.8 s and not 7.2 s for 168 images that changed.
- Commands and workflows unpack a CB7 or CBR right into files, with 200 MB less memory, and the images of a CB7
  that is not solid at the same time: `jpegify -r` of 168 pages takes 2 s and not 4.8 s.
- Drawing the pages of a PDF starts sooner, and needs about a quarter less memory and time.
- `epub render` takes an `.epub` file, and not only the folder of an unpacked one.
- `level` in a workflow takes `auto` as its `gamma`. That is what it already did without one.
- Making a gray page smaller needs less memory.
- Building from source needs Rust 1.101 or newer.
- Release builds no longer contain the folders of whoever built them.

### Fixed

- `pdf render` draws the other pages of a PDF if the content of one cannot be read, also when it makes black ink
  black.
- `join_spreads`, `rename` and the `color_pages` of a book work on the pages of a PDF or an EPUB in a
  workflow, and on other names without a `p004`. Every page has a number now, see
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

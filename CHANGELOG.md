# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/), and the
project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.0.1] - 2026-12-24

The first release, a port of `nao-manga-rls`: names, archives and chapters, converting and optimizing
images, levels, posterizing, sharpening, finding color pages, spreads and upscaled pages, EPUB and PDF
files, and workflows for whole releases.

### Added

- `releases`, `releasesch`, `shiftname`, `timewizard`, `pack`, `packepub`, `packcomment`,
  `autosplit`, `manualsplit`, `merge`, `calc`, `config`, `install-completion` and `version`, with the
  names and options of the Python version.
- `tag`, `rawtag` and `strip`. They also take `.tif` files.
- `jpegify`, `jxlify`, `optimize`, `rescale`, `rescale2`, `forcegray`, `imops chop` and `mixmatch`, and
  `--optimize` of `releases` and `releasesch`.
- `lookup` with `imagesize`, `nongray`, `broken-images`, `jpeg-quality`, `webp-quality` and
  `avif-quality`.
- `autolevel2`, and `lookup peaks`, which was `analyze-peaks`.
- `posterize`, `autoposterize`, and `lookup shades`, which was `analyze-shades`. It also takes `-r` and
  `-t`.
- `spreads detect`, `spreads join` and `spreads split`.
- `imops deblur`.
- `lookup colorama`, with a `.mclrpack` model or by comparing the channels.
- `lookup unsize`. `-t` is how many pages are checked at once.
- `pgrt backends`, `pgrt infer` and `pgrt peek`, only in builds with inference.
- `update`, which installs the newest release after checking its signature. `--check` only looks for it.
- `epub extract`, `epub merge-images` and `epub diff`.
- `epub render`, only in builds with the `epub-render` feature.
- `pdf expand` and `pdf wide`.
- `pdf recrop`, which shows another box of the pages and can be undone, `pdf inspect`, which shows the boxes
  and images of a PDF, and `pdf unwatermark`, which removes an image that is on many pages.
- `pdf fix-black`, which makes black real black again where the export for a press made it a dark RGB.
- `pdf render`, which saves the pages as images. A page that is only one JPEG is copied, and others are
  drawn on the pixels of their images, so that they stay as sharp as they are in the PDF.
- `orchestra run` and `orchestra validate`, which run a workflow of nodes over the pages of a folder. The
  file format is new, and files of the Python version are not read. See `docs/orchestra.md`.
- `orchestra run` has a progress line for each node and highlights those that work right now. At the end
  they show how long each one took.
- `--book` for both, to run a workflow once for each volume of a book file with titles, chapters, spreads
  and color pages. `-vol` of `orchestra run` picks single volumes.
- `-r` or `--recursive` for both, to run a workflow once for each folder inside of the one that it loads.
- The nodes `shiftname`, `rename`, `tag`, `join_spreads`, `save_archive`, `load_archive`, `level` and
  `confirm`, which are enough for a whole release.
- `manualsplit` warns about pages that are in no chapter or in more than one, and asks before it
  writes.

### Changed

These are the differences from the Python version.

- Messages have a coloured dot instead of `[INFO]`. The progress bar is thinner, and has
  the speed in MPx/s for commands that work on images.
- The lookups, `spreads detect` and `shiftname --dry-run` print tables.
- Errors say what was being done, why it failed and whether anything was changed.
- `releases`, `releasesch` and `shiftname` check every new name first. If two files would get the same
  name, or a name is taken, nothing is renamed.
- Files are written next to their destination first, so a failure does not leave half a file.
- Ctrl+C lets the pages that were started finish, removes temporary files and says what was done. A
  rename is always finished. Pressing it again stops at once.
- Completion offers flags such as `-vol`.
- `config` has no choice for tagging PNG files. Nothing read it, and they are always tagged.
- `pack` and `packepub` rename an old file of the same name, such as to `T v01.cbz.old-1a2b3c4d`, and
  delete it when the new one is complete. After an error the old file gets its name back.
- `merge` does not overwrite a file that is not one of its inputs, and deletes the originals only
  after the result is written.
- `merge` puts the number of the archive in front of every page when two pages have the same name, or
  when the pages would sort in another order than the archives. If an archive has folders that keep its
  pages apart or in order, every page gets its own number instead.
- `manualsplit` does the same for a chapter with pages from several folders.
- `autosplit` also takes zip, rar, 7z and tar files in a folder, not only CBZ, CBR and CB7.
- Splitting keeps chapter titles as they are in the page names.
- "Done in" does not count the time spent on answering questions.
- `shiftname` and `autosplit` sort numbers naturally, so `2` comes before `10`.
- `1.05` is read as `1.5`, while `1.10` stays `1.10` and comes after `1.9`.
- The archive title of a release without a volume has no number, instead of its first chapter.
- An image that cannot be converted no longer stops the others. The command fails at the end.
- Two images that would become one file, such as `a.jpg` and `a.png`, are refused before anything is
  written.
- With `--recursive`, a folder is left out if it is the output folder.
- `jpegify` keeps 16-bit gray images gray, and `rescale2` uses the gray kernel for them.
- `optimize --level` above 3 makes slightly smaller PNG files, because the compression of that level is
  used. Below 2 it is faster and the files are larger.
- `mixmatch` pairs images by name, so a page that is missing in one folder does not matter.
- `lookup nongray` does not count 16-bit gray as color. Without `-f` it skips files that exist.
- `forcegray` makes a `backup` folder only when it works in place. It leaves gray PNG files alone then,
  and never replaces an older backup.
- `autolevel2` and `lookup peaks` have no `--legacy`, which was for an older peak detection.
- `autolevel2 -gr -f jpg` writes every image it changes as JPEG, not the gray ones as PNG.
- `lookup peaks` lists the pages in natural order.
- `posterize` and `autoposterize` skip files that exist, instead of only some of them.
- `autoposterize` copies pages in color, which became gray if they had few shades.
- `spreads join` and `spreads split` check everything first, and never replace a file. If a page is
  missing, is in two spreads or has two images, nothing is changed. The pages of a spread have to follow
  each other.
- `spreads` with `-f auto` makes JPEG only from JPEG, and PNG from everything else.
- `pgrt infer` skips pages that exist, `-f` replaces them. A page that fails does not stop the others.
- `pgrt infer` no longer breaks 16-bit, CMYK and WebP pages, and keeps color profiles. Palette pages come
  out in gray or RGB.
- `pgrt infer --tta` works with every `--tiling`. Its pixels differ slightly.
- `pgrt infer --fit-vram` stops on Vulkan, which does not tell its free VRAM. The Python version kept
  `--tile-size` there without saying so. Every page is fitted to what was free before the first one.
- `pgrt peek` fails when a package cannot be used.
- There is no `pgrt to-ummodel`. Make packages with `pemulih-gambar` itself.
- `epub extract` skips files that exist, and `-f` replaces them. A page or image that is missing keeps
  its number free. A page with text and no image is left out with a warning, not made a blank page.
- `epub merge-images` only changes the links to the replaced images, and leaves the rest of every
  document as it is.
- `epub diff` lines the pages up by their images, so an inserted page does not make the later ones
  differ. Pages that only have other page numbers are counted in one line. It also compares
  transparency, and exits with 1 when the books differ.
- `epub render` uses a Chromium browser that you have, and asks before it downloads one. The scripts of a
  page do not run, and nothing outside of the book is loaded. Text is in the right place when the image is not
  in the corner of the page, is stretched, or is in an `svg`. There is no `--legacy`.
- `pdf expand` no longer swaps top and bottom. Both `pdf` commands take the sides as the reader sees
  them, also on rotated pages, and keep the encryption of a file that opens without a password.
- The `pdf` commands warn about a damaged PDF, which they repair, and about a signature, which is not valid
  for the changed file.
- `spreads split` leaves out names of more than two pages, such as `p001-003`.
- `spreads detect` uses a newer detector, which can find other spreads than the Python version.
- `imops deblur --iterations` goes up to 64.
- `lookup colorama` takes only `.mclrpack` models, and the file says which kind it is. So `-clm` is
  optional, and `-m`, `-csm`, `-fm` and `--gpu` are gone. Without `-f` it skips files that exist.
- `lookup colorama --force-gray` moves the originals into `backup`, unless `-f` is given. BMP and TIFF
  files become `.png` files.

### Fixed

- `spreads join` pads pages of different height with white in 16-bit and CMYK images, and `-g` keeps the
  color profile.
- `imops deblur` takes lossy WebP and AVIF pages in color, and float pages with samples a little past
  black or white.
- `lookup colorama -f` refuses to move images to the folder they are in, which deleted them. Gray pages
  with 16 bits or in lossy WebP are not in color.
- `lookup colorama --force-gray` also works with a model.
- An unreadable page no longer stops `lookup colorama`, `lookup unsize` and `spreads detect`.
- `jxlify`, `rescale`, `rescale2` and `imops chop` take WebP and AVIF files.
- `rescale` no longer makes some images a pixel too small.
- `lookup nongray -f` refuses to move images to the folder they are in, which deleted them. It also
  leaves an image where it is if one moved before it has the same name, or a name that differs only in
  case on a disk that takes both for one file.
- `autolevel2` levels 16-bit pages, and they stay at 16 bits. `lookup peaks` shows their black and white
  from 0 to 255, like those of the other pages.
- `autolevel2 -gr` does not overwrite files. Images that exist are no longer counted as copied.
- `autolevel2 -po` can take the black below 0, which was an error. Without a black it changes nothing.
- `lookup peaks -po` works. It is added to the black, and the gamma stays that of the page.
- A black of 128 or more, which needs a high `-ul`, no longer ends in `math domain error`.
- `posterize` and `autoposterize` copy a page under its own name, not a JPEG as `.png`.
- `autoposterize` takes 16-bit pages. Both commands write them with 8 bits or fewer.
- `autoposterize -pm` no longer makes a page black and white if no shade is above the threshold.
- `packcomment` saves the comment.
- `-hq` of `releases` and `releasesch` works. It is the same as `-mq HQ`, and still deprecated.
- `shiftname --spreads-aware` gives a spread the right numbers when no page has its height.
- `manualsplit` in regex mode finds a page number that comes after other text.
- `autosplit` finds titles with characters that cannot be in a file name, such as `Fate/Zero`.
- `autosplit --limit-to` finds a credit in curly brackets.
- `autosplit` no longer calls a part of a split chapter, such as `2.1`, an extra.
- `releases` reads the omnibus volume in names from `shiftname -vol 1-2`.
- A wrong word in the config is reported as such.
- `install-completion` uses `ZDOTDIR` if it is set.
- Pages in a CBZ or CB7 keep the date of their file.

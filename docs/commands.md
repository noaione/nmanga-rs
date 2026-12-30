# CLI commands

Run `nmanga --help` for the grouped overview, or `nmanga <command> -h` for the full options of any
command.

Global options:

- `-V`, `--version` — show the version and exit
- `-v`, `--verbose` — enable debug output
- `-h`, `--help` — show help and exit

Short options can have more than one letter, such as `-vol` for `--volume`, `-pub` for `--publisher`
and `-ch` for `--chapter`.

## analyze

| command | what it does |
| --- | --- |
| `lookup imagesize` | Show image dimensions inside a folder or archive |
| `lookup nongray` | Find non-L/LA images in a folder and move them aside |
| `lookup colorama` | Find color pages in a folder (by channel comparison or a `.mclrpack` model) and move them aside |
| `lookup broken-images` | Find unreadable or corrupt images in a folder |
| `lookup peaks` | Find the black and white peaks of each page and write them to JSON |
| `lookup shades` | Count how many shades each page uses and how many bits they need |
| `lookup unsize` | Estimate the original size of upscaled images in a folder |
| `lookup jpeg-quality` | Estimate the JPEG quality of images in a folder |
| `lookup webp-quality` | Estimate the WebP quality of images in a folder |
| `lookup avif-quality` | Estimate the AVIF quality of images in a folder |
| `calc dpi` | Calculate DPI from pixel dimensions and physical page size |
| `calc size` | Calculate pixel dimensions from DPI and physical page size |

## auto processing

| command | what it does |
| --- | --- |
| `orchestra run` | Run a node workflow over a folder, folders (`-r`) or a book file (`--book`). See [orchestra.md](orchestra.md) |
| `orchestra validate` | Check a workflow and show its execution order without reading pages |
| `autolevel2` | Stretch the shades of pages so that ink is black and paper is white |
| `autoposterize` | Reduce gray pages to as few shades as each page allows, for smaller files |

## ML processing

Included in release builds and in source builds with a GPU feature (`vulkan`, `cuda`, `hip`,
`metal`) or `pgrt`. Aliased as `umzi`. See [setup.md](setup.md#upscaling-and-denoising-pgrt).

| command | what it does |
| --- | --- |
| `pgrt backends` | Show which GPU backends and devices can run on this machine |
| `pgrt peek` | Inspect what `.ummodel` packages declare |
| `pgrt infer` | Denoise or upscale images on a GPU with a `.ummodel` package |

## archive processing

| command | what it does |
| --- | --- |
| `epub extract` | Extract all referenced images from an EPUB |
| `epub merge-images` | Merge replacement images into an unpacked EPUB |
| `epub diff` | Compare two EPUB files and report differences |
| `epub render` | Draw the pages of an EPUB, or of an unpacked one, with layered text (requires `epub-render`, included in releases). See [setup.md](setup.md#rendering-epub-pages) |
| `pdf expand` | Expand PDF page bounding boxes by a fixed amount |
| `pdf wide` | Detect spreads cropped down to a fraction of the MediaBox and expand them back out |
| `pdf recrop` | Show another box of the pages, such as the TrimBox. `--to original` undoes it |
| `pdf inspect` | Show the page boxes, the size, color and DPI of the images on each page, and the spot inks |
| `pdf fix-black` | Make black real black again where it was exported as a dark RGB, such as (35, 31, 32). `--dry-run` only shows what would change |
| `pdf render` | Save the pages as images, see [below](#pages-of-a-pdf) |
| `pdf unwatermark` | Remove an image that is on many pages. Without `--remove` it shows them and asks |

### pages of a PDF

`pdf render` copies a page that is only one JPEG. It draws the others as PNG, on the pixels of their
images. Pages without color are saved in gray, also if their images are stored in color. Fonts that are
not in the PDF are taken from the system, with a warning if another one had to be used.

Pages have 600 DPI at most, and those that are only one image keep their size. These options change
that:

| option | what it does |
| --- | --- |
| `--max-dpi 600` | Also makes pages smaller that are only one image. `native` keeps every page at the resolution of its images |
| `--color-dpi 300` | A lower limit for pages in color |
| `--min-coverage 15` | How much of a page the sharpest images have to cover, in percent, to give it their resolution |
| `--bits 4` | Saves gray pages with 16 shades. `auto` uses as few as still look the same, for each page, and `8` keeps all |
| `--color-model x.mclrpack` | Finds pages in color that only show gray, and saves them in gray |
| `--box media` | Draws another box than the one that viewers show |
| `--no-overprint` | Lets spot inks, such as a Pantone red, hide the lines below them. Without it they are mixed on pages that ask for it |
| `--no-copy` | Draws pages that are only one JPEG too |
| `--no-optimize` | Is faster, but the files are about twice as large. Use it if you change the pages afterwards |

`--dry-run` shows the size, DPI and file size that each page would have. Try your options on a few
pages first:

```sh
nmanga pdf render book.pdf --dry-run -p 1-20 --bits auto
```

`nmanga optimize` makes the saved pages about a tenth smaller, but takes much longer than drawing them.

For a 1200 DPI scan in black and white, use 600, 400 or 300 as the limit. Then a pixel is exactly 2x2,
3x3 or 4x4 dots, and the screentones stay even. With a limit in between, such as 625, the files were
about 60% larger in our tests.

If the DPI of such a scan is not a multiple of the limit, such as 1050 with a limit of 600, the page is saved
with 5 shades of gray that together are as light as before. That takes about a third of the space. Pages
with smooth shades keep 16 or all of them. Use `--bits 4` for 16 shades, or `--bits 8` to keep all.

These pages have a palette, which some programs take for a page in color. With `--bits 8` they are stored in
gray, but `nmanga optimize` can still change that.

## release management

| command | what it does |
| --- | --- |
| `releases` | Rename and tag the pages of a volume |
| `releasesch` | Rename and tag the pages of a chapter |
| `tag` | Tag images in a folder with series metadata |
| `rawtag` | Tag images in a folder with a title and email of your choice |
| `strip` | Strip all metadata from images in a folder |
| `shiftname` | Renumber the images in a folder with a padded start number |
| `timewizard` | Set the timestamp of images in a folder or of an archive |

`releases` and `releasesch` take `--pack` to also make a CBZ next to the folder at the end. It has the name
and comment that `nmanga pack` gives it with the same options.

## packing utilities

| command | what it does |
| --- | --- |
| `pack` | Pack a folder into a CBZ, CB7 or EPUB archive |
| `packepub` | Pack a folder into an EPUB archive |
| `packcomment` | Set or change the comment of an archive |

## splitting utilities

| command | what it does |
| --- | --- |
| `autosplit` | Split volumes into chapters automatically by page filenames |
| `manualsplit` | Split a volume into chapters by page numbers or regex |
| `merge` | Merge archives into one, deleting the originals after the result is written |

## image utilities

| command | what it does |
| --- | --- |
| `forcegray` | Convert images in a folder to gray PNG |
| `posterize` | Reduce images to gray with a fixed number of shades |
| `rescale` | Resize images using a chosen kernel |
| `rescale2` | Resize images using separate kernels for color and gray pages |
| `spreads detect` | Detect which consecutive pages form a two-page spread |
| `spreads join` | Join two-page spreads into single images |
| `spreads split` | Split joined spreads back into two images |
| `jpegify` | Convert images in a folder to JPEG |
| `jxlify` | Convert images in a folder to JPEG XL |
| `optimize` | Optimize PNG and JPEG files without changing a pixel |
| `mixmatch` | Take the smaller file of each pair from two folders |
| `imops chop` | Crop pixels off the sides of images |
| `imops deblur` | Sharpen soft pages |

## window

| command | what it does |
| --- | --- |
| `gui` | Open the window, for workflows, book files and splitting volumes by hand. See [gui.md](gui.md) |

## configuration

| command | what it does |
| --- | --- |
| `config` | Configure defaults interactively. See [configuration.md](configuration.md) |
| `install-completion` | Install shell completion for the current shell |
| `update` | Install the newest release, or check with `--check` (release builds only) |
| `version` | Show version, working directory and platform |

## several volumes

`--recursive`, or `-r`, takes a folder of volumes and does each of them:

| in the folder | taken |
| --- | --- |
| a folder with images right in it | yes |
| `.cbz`, `.cbr`, `.cb7` | yes, unpacked into a temporary folder one at a time |
| the folder given with `--output` | no |
| anything else, such as a PDF, an EPUB or a `.zip` | no |

- With `--output`, `v01` and `v01.cbz` go into a folder `v01` there. With both of them nothing is started.
- Archives are never changed. `optimize`, `lookup nongray --force`, `lookup colorama --force` and
  `lookup colorama --force-gray` change or move the images where they are, so they only do the folders and say
  which archives were left out.
- `lookup imagesize` also looks into other archives, such as a `.zip`.

## examples

Rename the pages of a chapter, then pack them:

```sh
nmanga releasesch ./c012 -t "Some Series" -pub "Some Publisher" -ch 12 -y 2026
nmanga pack ./c012 -t "Some Series" -ch 12 -y 2026
```

Or both at once:

```sh
nmanga releasesch ./c012 -t "Some Series" -pub "Some Publisher" -ch 12 -y 2026 --pack
```

See what a rename would do without changing anything:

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

Check available GPUs and run a `.ummodel` package:

```sh
nmanga pgrt backends
nmanga pgrt infer ./c012 -o ./c012-2x -m 2x_model.ummodel
```

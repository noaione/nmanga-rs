# pdf plan

What `npdf` and `post-processor` do with PDF files, and what of it fits nmanga. The table says what is built.

## where ideas come from

- `npdf` is GPL-3.0 and by the maintainer, who may relicense their own code. Its `tiny-poppler` and
  everything that calls poppler stay out, as poppler is GPL.
- `post-processor` has no license file. Only take ideas from it, not code.
- The image coverage of `npdf` follows `sandbox/pdf_coverage.py`, and `post-processor` has a port of a
  `coverage.py`. Ask who wrote it before that code is moved here.
- `fix-black` was written for nmanga, not moved here, for the same reason.

Editing is done with `flpdf` and rendering with `hayro`, not with `lopdf` and poppler as they do.

## what to build

| command | what it does | from | state |
| --- | --- | --- | --- |
| `pdf recrop` | sets the CropBox to another box, or to what all of them share, and can undo it | both | done |
| `pdf inspect` | the boxes, images, colors and DPI of each page | both | done |
| `pdf unwatermark` | shows images that repeat on many pages, and removes the ones you pick | both | done |
| `pdf fix-black` | makes black real black again if it was stored as a dark RGB, also called prepress black | both | done |
| `pdf render` | pages as images: a stored JPEG is copied out, the others are drawn | both | done |
| spot colors | `hayro` ignores overprint, so a second ink can hide the black under it. A part of `render` | `post-processor` | done |

The other PDF commands of `post-processor` are left out, as the maintainer does not need them: removing the
OutputIntent, dumping a page, and advice for `render`.

`recrop` keeps the old CropBox in the page as `OriginalCropBox`, the same as `npdf`.

`unwatermark` puts an empty form in the place of the image. `npdf` takes the name out of the resources of
the page, so the page still draws something that is not there, and an image inside a form stays. An image
that is written into the page itself, one in a pattern or annotation, and a watermark of text are not found.

`fix-black` does what `fix-black` and `fix-color` do in `npdf`:

- A color space with only black ink and an RGB alternative becomes linear gray. Its old function tells which
  amount of ink an RGB color or a palette came from, so those become the same gray.
- On a page where every image is a stencil, which is one bit of ink or no ink, almost black colors become
  black. `fix-color` makes all colors black or white there. This leaves gray and real colors alone.
- Black ink with a CMYK alternative and the pixels of RGB images are not changed.

`render` also changes black ink that is stored as ink, but only for the images that it makes: colors in CMYK
with only black, black ink with a CMYK alternative, and the black of gray with an ICC profile. The other
shades of such a profile stay as light as it says, and one that is nearly sRGB or gamma 2.2 counts as plain
gray. `--no-fix-black` turns that off. The pixels of CMYK images are not changed.

## rendering pages

1. A page that is only one JPEG is copied with its bytes. That needs plain gray, RGB or sRGB, and an image
   that is upright and as large as the page, up to half a point. If something else is on the page, it is
   drawn first, and the JPEG is taken if that gives exactly its pixels. Tags that say it is turned and other
   color profiles are left out of the copy, as a PDF does not follow those.
   One in color that shows a gray page loses its colors, but its brightness is not encoded again.
2. Other pages become PNG, in gray if they have no color, see [below](#gray-or-color). They get the DPI of their images. The sharpest
   ones count first, until they cover 15% of the page, so a small logo does not decide. What a clip or a
   later image of the whole page hides does not count.
3. A page with text or shapes on an image below 300 DPI gets a multiple of the pixels of that image. Crop
   marks, clipped shapes and invisible text do not count. `hayro` tells where they are, as only a font says
   how wide text is.
4. A page without images gets the DPI that is in the middle of the book, but at least 600, as its text can be
   that sharp also if the images of the book are not. If the page is larger than A2, its size says nothing,
   as some files have one point for each pixel. Text is drawn as if it was A5 then, here and in 3.
5. `--max-dpi` makes a page smaller after it was drawn. Black-and-white scans are averaged over the exact area
   of each pixel. Compared to the softer kernel for other pages, six pages with 1050 DPI were 15 to 19% smaller at
   600 DPI, with sharper edges and more even screentones. A page counts as one if less than 2% of its pixels
   have another shade, as some of these scans are stored in gray.
6. Such a scan gets 5 shades if its pixels did not become one in blocks of 2x2 or more, which only have so
   many anyway. Each shade gets the light that its pixels had together, and the ones between make up for those
   that became black or white. The closest shades made pages up to 0.4% lighter. If `--check-banding` of
   `posterize` would skip the page, it gets 16 evenly spaced shades, or keeps all if that is not enough either.
   Blocks keep their shades, as moving those to the closest of 16 made pages 0.2% darker.

A book with 1050 DPI and 196 pages, at 600 DPI and after `nmanga optimize`, in MB. How uneven the tones are
is from four pages, as the usual difference of 10x10 pixels to those of the scan:

| | size | light | uneven tones |
| --- | --- | --- | --- |
| 5 shades | 237 | the same | 0.7% |
| poppler, which has 5 shades too | 266 | 2.4% darker | 4.8% |

Annotations are left out on purpose.

A font that is not in the PDF is searched for with `fontdb` in the fonts of the system:

1. By its name, or else its family with the same weight and slant. Then the text looks as intended.
2. For Chinese, Japanese and Korean, from a list of fonts that systems come with, with or without serifs.
3. Everything else gets the built-in font of `hayro` that is the closest.

There is a warning for the last two. `hayro` asks for a font with its name only for text with a character
collection, which is what Japanese has. Other text would always get a built-in font, so an installed one is
put into the copy of the PDF in memory.

## gray or color

A page is gray in these cases, and the first that fits counts:

1. All images and shapes on it are gray.
2. Red, green and blue of a pixel are never more than 12 apart. In 366 color JPEGs of three books, the 144
   gray pages had up to 11, and the other 222 had more than 32. Without this rule only 9 were found.
3. The model says so, if there is one. It agreed on all of these pages, also at 400 pixels high.

One colored pixel is enough for 2, so a small stamp or a yellowed page keeps its color. The color space
says nothing here, as all of these pages were in RGB.

`hayro` shows full black ink as (35, 31, 32), also in images. A page that is only a CMYK image without a
profile, and uses no other ink, gets its amounts of black back. They are found by comparing with the colors
that `hayro` gives to each amount, as it does not tell the ink. A few are 1 of 256 shades off, because
neighbours have the same color. `--no-fix-black` keeps the dark gray.

## sharp pages with hayro

`post-processor` uses poppler by default. For `hayro` it only rounds the page size up as poppler does,
which does not keep an image sharp.

A page of a volume was put into a PDF as an image, and rendered at 350 DPI. PSNR says how close that is to
the image, where 99 is the same pixels:

| page | hayro | hayro at 700, halved | poppler | hayro on the pixels of the image |
| --- | --- | --- | --- | --- |
| the whole image | 20.4 | 38.6 | 22.0 | 99 |
| cut by the CropBox | 99 | 18.9 | 18.4 | 99 |
| cut, and really 349.7 DPI | 15.8 | 16.4 | 15.8 | 99 |

So the loss is from pixels that do not line up, in both of them. `hayro` moves an image by parts of a pixel
and leaves out or repeats some, or scales all of it with a soft filter if the page is a little smaller.
The last column has no such loss. It does not use `hayro::render`, but `render_into` with its own
transform:

- The scale is that of the main image, `pixels / points` for each side, and not a round DPI.
- The page is moved by less than a pixel, so that the image starts on a whole one.

This only works for one image, or for several with the same DPI that line up. Text and thin lines were as
sharp as with poppler at 300 and 600 DPI: 28.6% and 14.4% of their pixels were between black and white,
with poppler 30.5% and 15.4%. That was one page made for the test, with one font.

`pdf render` gave the same pixels as `pdfimages` for all 9 image pages of two sample PDFs, one of them with
1 bit at 1200 DPI and cut by its page. Compare more real books before relying on it.

### scans with text on top

`hayro` draws with four bytes for each pixel, which took half of the time for a page with 1200 DPI. If the
only image of a page is a gray or black-and-white scan below all else, its pixels are taken in gray instead.
`hayro` then only paints the rest on them, from a copy of the file in memory without those scans.

- A straight scan is copied, and gave the same pixels as before on all 129 of those pages in one book.
- One that is turned by up to about 5 degrees is mixed from the four closest pixels, as `hayro` does. But it is
  their light that is mixed, as mixing their shades made pages of a turned black-and-white scan 1.5% darker
  once they were smaller. At the sides of the scan a few pixels can be missing.
- A turned scan in black and white gets the closest pixel instead, as new shades only make it soft. At 600 DPI,
  four such pages with 1200 DPI had less than half of the file size, the same brightness and sharper edges.
- A black-and-white scan can also be in up to 8 parts with clips, as publishers cut some along a line that is
  not quite straight. Whether a pixel is in a clip is decided in its middle. `hayro` made five such pages
  1.3% darker and twice as large.
- Colors, blend modes, masks, clips and several images in gray, or anything below the scan are left to `hayro`.

## making it faster

Nearly all of the time is for saving the PNG, and not for drawing. This is one page at 600 DPI with one thread
on an M4, from 5 to 32 pages of each kind:

| page | CPU time | for `optimize` |
| --- | --- | --- |
| scan, 1200 DPI | 0.26 s | 53% |
| turned scan, 1200 DPI | 0.33 s | 44% |
| scan, 1050 DPI | 0.71 s | 66% |
| gray with photos | 0.31 s | 59% |
| color | 0.62 s | 61% |
| text, letter size | 0.59 s | 85% |
| novel | 0.11 s | 84% |

`oxipng` compresses each page with two filters at level 0, `None` and `MinSum`, and again for each way to store
its colors. It keeps the smallest one. The compression alone is 34 to 57% of the time.

The [open issues](#open-issues) come first, as they change what is saved. Then, in this order:

1. **Only try `None` for pages with few shades.** It was the smaller one for all 29 scans, and the time went down
   by 26 to 32%. For text that was 45%, with files that are up to 0.4% larger. A page has few shades if the
   five most common ones are on 90% of it. Of 92 mixed pages, none of those got more than 4% larger. Pages with
   photos still need both filters, as `None` alone made some a third larger.
2. **Copy the rows of turned scans.** Placing each pixel is a quarter of the time for them.
3. **Do not encode twice.** The page is saved as a fast PNG that `oxipng` has to read again, which is 5 to 10%.
   `lukisan` has to take pixels for that.
4. **Find out what needs the memory.** One page in color took 1.7 GB, and one of text 1.4 GB.

Choosing the shades is only 6% for 1050 DPI, and not worth a change. The filter for smaller files with
`nmanga optimize` is not a part of this, as it is meant to take longer.

## open issues

Findings from reviewing the `hayro` rendering and B&W scan changes:

- **Integer blocks are not packed into a palette.** At 1200 to 600 DPI, `blocks` gives 5 exact linear-light
  shades (`0, 137, 188, 225, 255`), but `can_lose_shades` is false so `Shades::Usual` leaves `has_few` false.
  `optimize_gray` then forbids a palette and the shades are not multiples of 17, so the page stays 8-bit gray
  while 1050 to 600 DPI gets a 4-bit palette. Packing block-downscaled scans with 16 or fewer shades (2x2 or
  3x3) would save space without changing a pixel.
- **`light_lut` bins in sRGB, which clips highlights.** With 5 shades, `(shade * 4 + 127) / 255` maps
  `224..=255` (25.5% of linear light) to white and `0..=31` (1.4%) to black. Light screentones and fine dots
  at 1050 to 600 DPI can vanish into white, and redistributing `missing` globally darkens midtones elsewhere
  on the page to keep the overall brightness the same. `measure_lut_banding` does not catch this on
  screentones. Try binning in linear light (or linear-light Lloyd-Max), where white only clips `241..=255`
  and matches 2x2 blocks.
- **`by_light` panics on `count < 2`.** `usize::from(count) - 1` underflows for `0` and overwrites black with
  white for `1`. Return `ImageError::Edit` when `count < 3` (or `< 2`), as `even_lut` and `lloyd_lut` do.
- **`below.rs` ignores stencil alpha and transparency group opacity or soft masks.** `to_rgba8()` drops the
  alpha byte on stencils, and `push_transparency_group` only checks `blend_mode`, not `alpha < 1.0` or
  `mask.is_some()`.
- **Tilted 8-bit B&W scans still get mixed.** `plan.is_bilevel` only checks `bits == Some(1)`, so a slightly
  turned B&W scan stored in 8-bit gray goes through bilinear mixing in `below.rs` instead of nearest-neighbor.
- **`are_few_shades` only checks `0` and `255`.** A two-tone scan with `--no-fix-black` or gray stencil ink
  is not treated as line art when ink covers 2% or more of the page.
- **`turned()` can copy more bilevel runs.** Applying `closest` before `is_still` lets tilted B&W runs take
  the `copy_from_slice` path whenever the rounded offset does not change across the run.

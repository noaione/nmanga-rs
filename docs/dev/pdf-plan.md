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
   have another shade than its two most common ones, as some of these scans are stored in gray, and ink is not
   always black.
6. Such a scan gets 5 shades if its pixels did not become one in blocks of 2x2 or more, which only have so
   many anyway. They are evenly spaced in light, as those of blocks are. Spaced by how they look, 3% of the pixels
   lost a faint gray to white, for files that were a tenth smaller. Each shade gets the light that its pixels had
   together, and the ones between make up for those that joined the darkest or lightest one. The closest shades
   made pages up to 0.4% lighter. If `--check-banding` of `posterize` would skip the page, it gets 16 evenly
   spaced shades, or keeps all if that is not enough either.
   Blocks only have so many shades but for text on top. That is changed to fit in 16 shades with the others, and
   12 pages with 1200 DPI became 12% smaller. Evenly spaced ones made such pages 0.2% darker.

A book with 1050 DPI and 196 pages, at 600 DPI and after `nmanga optimize`, in MB. How uneven the tones are
is from four pages, as the usual difference of 10x10 pixels to those of the scan:

| | size | light | uneven tones |
| --- | --- | --- | --- |
| 5 shades | 261 | the same | 0.4% |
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

Most of the time is for saving the PNG, and not for drawing. This is the CPU time for one page at 600 DPI on an
M4 with four threads, and from 5 to 32 pages of each kind:

| page | two filters | now |
| --- | --- | --- |
| scan, 1200 DPI | 0.58 s | 0.39 s |
| turned scan, 1200 DPI | 0.61 s | 0.41 s |
| scan, 1050 DPI | 0.78 s | 0.54 s |
| gray with photos | 0.36 s | 0.36 s |
| color | 0.69 s | 0.67 s |
| text, letter size | 0.69 s | 0.38 s |
| novel | 0.12 s | 0.06 s |

`oxipng` compresses each page with two filters at level 0, `None` and `MinSum`, and again for each way to store
its colors. It keeps the smallest one. That was more than half of the time for most pages.

- Pages with few shades only get `None`. It was the smaller one for all 29 scans, and one page of a novel got
  3.5% larger. A page has few shades if the five most common ones are on 90% of it.
- So do pages that are saved with up to 16 shades, also with photos. With the up to 64 shades of `--bits auto` some
  got a quarter larger, so those get both.
- Such a page is already packed in as few bits as it needs. `oxipng` would try it with 8 bits too, which never was
  smaller. Without that, scans take 40 to 47% less CPU time than in the table, and are 0.1 to 0.3% larger.
- The rows of turned scans in black and white are copied where they can be.

The page is still saved as a fast PNG that `oxipng` has to read again. Giving it the pixels with its `RawImage` only
took 2 to 9% less CPU time, and gray pages with photos got 1% larger, as the fast PNG is the smaller one for some.
So that stays.

### memory

On macOS, look at the footprint that `/usr/bin/time -l` tells, as Activity Monitor does. The resident size also has
pages that were given back. Runs differ by up to 0.5 GB, as it depends on which pages are drawn at the same time.

A whole book with a PDF of 392 MB takes 2.0 to 2.5 GB with four threads. It was 3.7 to 4.0 GB with the allocator of
macOS, which keeps large memory that is free again. So `nmanga` has `mimalloc` there, and is as fast. Other systems were not
measured and have their own.

- 540 MB is the PDF with its changes, and a copy of it without the scans. Both stay until the last page.
- While it starts, there also is the PDF as it was. It is no longer copied once more after reading it.
- `hayro` makes each image four bytes for each pixel, also in gray. That is 220 MB for one of 6215x8881.
- A page of text in color took twice as much as it needed, as its pixels had to grow. Eight of them went
  from 0.8 to 0.3 GB with one thread.

Choosing the shades is only 6% for 1050 DPI, and not worth a change. The filter for smaller files with
`nmanga optimize` is not a part of this, as it is meant to take longer.

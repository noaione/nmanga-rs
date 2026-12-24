# pdf plan

What `npdf` and `post-processor` do with PDF files, and what of it fits nmanga. The table says what is built.

## where ideas come from

- `npdf` is GPL-3.0 and by the maintainer, who may relicense their own code. Its `tiny-poppler` and
  everything that calls poppler stay out, as poppler is GPL.
- `post-processor` has no license file. Only take ideas from it, not code.
- `fix-black` and the image coverage of `npdf` follow `sandbox/pdf_black.py` and `sandbox/pdf_coverage.py`.
  `post-processor` says that its own are a port of `post_processor/pdf/black.py` and `coverage.py`. Ask who
  wrote those before that code is moved here.

Editing is done with `flpdf` and rendering with `hayro`, not with `lopdf` and poppler as they do.

## what to build

| command | what it does | from | state |
| --- | --- | --- | --- |
| `pdf recrop` | sets the CropBox to another box, or to what all of them share, and can undo it | both | done |
| `pdf inspect` | the boxes, images, colors and DPI of each page | both | done |
| `pdf unwatermark` | shows images that repeat on many pages, and removes the ones you pick | both | done |
| `pdf fix-black` | makes black real black again if it was stored as a dark RGB | both | waits for its license |
| `pdf extract` | pages as images: a stored scan is copied out, the others are rendered | both | last, large |
| spot colors | `hayro` ignores overprint, so a second ink can hide the black under it. A part of `extract` | `post-processor` | with `extract` |

`post-processor` has more, which nobody asked for yet:

| what | note |
| --- | --- |
| remove the OutputIntent | drops the color profile meant for the printer, small |
| read the bookmarks | could fill in the chapters of a book file |
| advice in `inspect` | reads some pages to suggest options for `extract`, so it comes after that |
| `dump-page-xref-info` | the raw objects of a page, `qpdf --show-object` does that |
| options of `extract` | books in reverse order, webtoons, bits per page, a dry run, scaling in linear light |

`recrop` keeps the old CropBox in the page as `OriginalCropBox`, the same as `npdf`.

`unwatermark` puts an empty form in the place of the image. `npdf` takes the name out of the resources of
the page, so the page still draws something that is not there, and an image inside a form stays. An image
that is written into the page itself, one in a pattern or annotation, and a watermark of text are not found.

## extracting pages

1. A page that is only one image is not rendered. That needs no text, no drawing, no mask, no rotation,
   and an image that covers the page. A JPEG in plain gray or RGB is copied with its bytes, everything
   else becomes PNG.
2. Other pages get the DPI of their images. The sharpest ones count first, until they cover enough of the
   page, so a small logo does not decide. `npdf` does it like that.
3. Text needs more than a soft image does, so a page with text does not go below a set DPI.
4. A page that is rendered larger than asked for is scaled down after that.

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
with poppler 30.5% and 15.4%. That was one page made for the test, with one font. Compare real books before
relying on it.

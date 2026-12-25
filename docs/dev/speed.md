# speed

Where the time and the memory go, and what would make it better. Written after an audit of nmanga and the
crates under it (`gambaran`, `lukisan`, `goresan`, `pemulih-gambar-rt`, `prasasti-gambar`) on 2026-12-25, at
commit `9b29a2f`.

Add new entries with what you ran and how long it took. When one is fixed, move its numbers to the table.

The numbers are from an Apple M4 with 10 cores and 16 GB. The pages are a volume of 168 JPEG files of
1800x2565 (186 MB), and drawn PDF pages of 3023x4298 in gray.

## what was done

All of it was timed before and after on 2026-12-25, with release builds, and gave the same pages. Only the
archives and the optimized files are different, as they use other levels.

| what | before | after |
| --- | --- | --- |
| `optimize`, 8 drawn pages with 16 shades | 3.3 s | 1.6 s, files 1.0% larger |
| `optimize`, 8 drawn pages with all shades | 4.9 s | 2.3 s, files 1.1% larger |
| `pdf render -b 4`, 48 pages | 22.3 s | 14.4 s |
| `pack -m cbz`, 168 pages | 2.7 s | 0.5 s, 1.8% larger |
| `pack -m cb7`, 168 pages | 14.6 s, 211 MB | 0.3 s, 30 MB, 1.8% larger |
| `jxlify -e 7`, 12 pages | 19.2 s | 14.9 s |
| first page of a PDF with 196 pages, drawn or as a preview | 3.8 s | 2.4 s |
| preview of the next page of it | 3.8 s | 0.3 s |
| a workflow with `rescale` and `autolevel`, 8 pages | 0.66 s, 1.5 GB | 0.46 s, 1.2 GB |
| a workflow that only copies 168 pages | 0.06 to 0.26 s | 0.05 s |
| `epub render`, 211 pages | 50.4 s | 14.7 s |
| `epub diff`, 168 images that changed | 6.8 to 7.7 s, 138 MB | 1.8 s, 431 MB |
| `jpegify -r` from a CB7 with LZMA2 | 4.8 s, 490 MB | 2.0 s, 297 MB |
| `jpegify -r` from a solid CB7 | 5.6 s, 525 MB | 5.5 s, 332 MB |

- The content of a PDF was read three times: for stencils, for overprint and fonts, and to plan the pages. Now one
  look gives all of it, and only pages that the changes can matter for get a second one.
- `optimize` opened each file twice, once for its size in pixels. That was only 10 ms for 168 files.
- The browser of `epub render` was not only waiting for us. The page gets its files while a command waits for an
  answer, so each sleep of 10 ms held them up. Now it is 1 ms.
- Making a gray page smaller in `gambaran` freed two buffers too late. That is 200 MB for 48 pages of a PDF.

## what is left

### the similarity check does gray pages three times

`similarity` in `crates/nmanga-image/src/posterize.rs`.

A gray page of 13 megapixels takes 290 ms. It becomes RGB, and all three channels are scored although they are
the same. It is the slowest step after optimizing. It needs a path for one channel in `ssimu2-lite`, which is not
ours.

### opening a PDF to draw it

Of the 2.4 s that are left for 196 pages, about 0.4 s are the page itself. The rest is mostly in `flpdf`, which is
not ours: it reads the content once for a first look and once to change black, and then writes and opens the file
again.

## tried or looked at, and left as it is

- Preparing a page once for all scores of `pdf render -b auto`: no difference, as most pages need only one.
- `Image::thumbnail` of `gambaran` for the window, which decodes a JPEG at a smaller size: 1.3 s and not 2.2 s of
  work for 168 pages, so 0.15 s less on 6 threads. It does not average gray as light, so pages are 8 of 255 shades
  darker on average, and up to 23. Doing only the first part that way, down to 450 pixels, is still up to 21
  darker, and down to 900 pixels it is no faster.
- `autolevel2` decodes each page twice, as the levels depend on all pages. Keeping up to 256 MB of them took 2.06 s
  and not 2.18 s for 168 pages, but 485 MB and not 320 MB.

## already fast

On one thread, for a gray page of 13 megapixels:

| step | time |
| --- | --- |
| decode | 10 ms |
| spread features | 6 ms |
| measure the levels | 9 ms |
| apply levels | 17 ms |
| count the shades, then posterize | 31 ms |
| detect color, if it is stored as RGB | 53 ms |
| make it half as large | 28 ms |
| encode PNG | 65 ms |
| encode JPEG | 72 ms |
| optimize JPEG | 185 ms |

- Tagging a volume took 0.8 s, also with the sync of each file.
- `epub extract` took 0.27 s and 20 MB for a book of 134 pages. The images are the same bytes as in the book.
- A gray page takes longer to make smaller than one in color, because only gray is averaged as light. That is on
  purpose, as in the Python version.

## not checked

- `deblur`, `unsize`, AVIF, RAR files, and all of it on Windows and Linux.
- The Vulkan, CUDA and HIP code of `pemulih-gambar-rt`, and most of `prasasti-gambar`.
- A real CBR, as there was none here. The tests have small ones.

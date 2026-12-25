# speed

Where the time and the memory go, and what would make it better. Written after an audit of nmanga and the
crates under it (`gambaran`, `lukisan`, `goresan`, `pemulih-gambar-rt`, `prasasti-gambar`) on 2026-12-25, at
commit `9b29a2f`.

Remove an entry in the commit that fixes it, and move its numbers to the changelog if a user can feel them.
Add new ones with what you ran and how long it took.

The numbers are from an Apple M4 with 10 cores and 16 GB. The pages are a volume of 168 JPEG files of
1800x2565 (186 MB), and drawn PDF pages of 3023x4298 in gray. "Tried" means that the fix was timed too.

## overview

| | what | now | after | helps with |
| --- | --- | --- | --- | --- |
| 1 | optimize PNG, 3 posterized pages | 3.7 s | 1.7 s, tried | speed, threads |
| 2 | `pack -m cb7`, a volume | 14.4 s, 201 MB | 0.5 s, tried | speed, memory |
| 3 | `pack -m cbz`, a volume | 2.6 s | 0.24 s, tried | speed |
| 4 | preview of one PDF page | 3.9 s, 1.8 GB | not tried | speed, I/O |
| 5 | drawing 48 PDF pages at 1200 dpi and making them smaller | 26.7 s, 5.3 to 5.7 GB | 21.1 s, 4.6 to 4.7 GB, tried | memory, speed |
| 6 | `epub render`, 211 pages | 49.3 s | not tried | speed, threads |
| 7 | `epub diff`, 168 images that changed | 7.9 s | not tried | speed |
| 8 | `jxlify`, 12 pages with effort 7 | 20.8 s | 16.2 s, tried | threads |
| 9 | saving 3 pages that wait | 215 ms | 29 ms, tried | speed |
| 10 | copying 168 pages that stay as they are | 92 to 121 ms | 16 ms, tried | I/O |
| 11 | `jpegify -r` from a CB7 | 4.8 s, 528 MB | not tried | I/O, memory |
| 12 | `use_ssimulacra2` on a gray page | 290 ms | not tried | speed |

1, 2, 3 and 8 are a few lines each, so they come first. 4, 5 and 6 matter most for books that are not a folder
of images.

## should be fixed

### 1. optimizing works too hard by default

`LEVEL` in `crates/nmanga/src/commands/optimize.rs` and the `level` of `optimize` in
`crates/nmanga-orchestra/src/nodes.rs`.

Nearly all of the time is the search of libdeflate. More filters cost time and give nothing on gray pages.
Sizes and times of one thread:

| setting | 4 gray pages | 3 posterized pages at 600 dpi |
| --- | --- | --- |
| level 0 | 215 ms, 7310 KB | 329 ms, 2748 KB |
| only the filter `none`, libdeflate 9 | 437 ms, 7245 KB | 582 ms, 2621 KB |
| level 1 | 1154 ms, 7016 KB | 1675 ms, 2511 KB |
| level 2, the default | 2405 ms, 6961 KB | 3650 ms, 2474 KB |

- Level 1 takes less than half the time, for files that are 0.8 to 2.1% larger. Color pages are at the upper
  end.
- Level 3 made a gray page 0.3% smaller at best and took half as long again.
- The fix is a default of 1 in both places. Workflows that set `level` themselves have to be changed too.

### 2. cb7 compresses pages that are compressed already

`Exporter::open` in `crates/nmanga-core/src/export.rs`.

LZMA2 runs on one core over every JPEG and PNG, and level 0 does that too: 12.4 s for 182.4 MB instead of
185.7 MB. Use `EncoderMethod::COPY` for level 0. `Source` reads such an archive in 0.04 s and not in 3.5 s.

### 3. archives use level 7 for images

`compression_level` in `crates/nmanga/src/options.rs` and in the save nodes of
`crates/nmanga-orchestra/src/nodes.rs`, and `COMPRESSION_LEVEL` in `crates/nmanga-core/src/chapters.rs`, which
is 5.

It saves 2% on the JPEG volume and nothing on optimized PNG pages (76.2 of 76.3 MB), for ten times the time.
Make 0 the default. The text of an EPUB should stay compressed.

### 4. the preview reads the whole PDF for each page

`Previewer` in `crates/nmanga-orchestra/src/run/preview.rs`, which has a `shortcut:` comment about it.

About 3 of the 3.9 seconds go into the content of every page of the book. It is read three times: for the
stencils in `black.rs`, for overprint, and for the plans of the pages in `render.rs`. Keep the opened PDF until
the file or its settings change, as `unpacked` does for archives.

### 5. shrinking a gray page holds three copies of it

`linear` in `gambaran-operasi/src/resize.rs` of `gambaran`.

Gray pages are averaged as light, which needs floats. `values` and `light` stay in memory after their last use,
and each takes about 200 MB for a page at 1200 dpi. Add `drop(values)` after `data` is made and `drop(light)`
after the resize. The pages come out the same.

### 6. `epub render` waits for itself

`render` and `draw` in `crates/nmanga-ebook/src/epub/render.rs`.

A book of 211 pages took 49.3 s, with 193 pages drawn and 18 copied, so about 255 ms for a drawn page. One
thread does everything in turn. In a profile of 5 seconds:

| part of the time | what it does |
| --- | --- |
| 30% | waits for the answer of the browser |
| 11% | sleeps 10 ms at a time until the page is loaded |
| 59% | our own work: putting the text on the image, leveling it, and encoding the PNG |

The browser does nothing during the last part. Give the screenshot to other threads, for `composite` and
`encode_png`, and go on with the next page. About 20 s should be left, which is only calculated. Let only a few
pages wait, as each screenshot takes memory.

### 7. `epub diff` uses one core

`diff` in `crates/nmanga-ebook/src/epub/diff.rs`.

Only images that changed cost time, so this is for a manga that was encoded again. Two versions of a novel with
42 pages and 2 changed images took 0.12 s. Read the pairs in order, but compare the pixels on several threads.

### 8. `jxlify` leaves cores idle

`Conversion::run_plans` in `crates/nmanga/src/commands/convert.rs`.

It rounds the threads of a page down. With 10 cores and 6 pages at once, each page gets one and 4 cores do
nothing. `threads::share_of` rounds up, and is used everywhere else.

## nice to have

### 9. pages that wait are compressed like final ones

`Runner::put_away` in `crates/nmanga-orchestra/src/run.rs`.

The files are deleted after the run. `ultra_fast` of `PngOptions` in `lukisan` writes them in a seventh of the
time. They take 12% more space, or twice as much if they are posterized.

### 10. pages that stay as they are get read and written

`copy` in `crates/nmanga-orchestra/src/save.rs` and in `crates/nmanga/src/commands/convert.rs`.

`fs::copy` lets macOS clone a file without moving its data. The second one also has to stay safe, so copy into
the temporary file before it is renamed.

### 11. archives are unpacked twice

`unpack` in `crates/nmanga-core/src/archive.rs` and `unpack` in `crates/nmanga/src/commands/mod.rs`.

A CB7 or CBR goes into a buffer of up to 512 MB, then into the temporary folder, and is then read again. The same
volume as a CBZ took 1.8 s and 322 MB. Unpack those two right into the folder.

### 12. the similarity check does gray pages three times

`similarity` in `crates/nmanga-image/src/posterize.rs`.

A gray page becomes RGB, and all three channels are scored although they are the same. It is the slowest step
after optimizing. It needs a path for one channel in `ssimu2-lite`, which is not ours.

### smaller ones

- Thumbnails of the window decode the whole page. `Image::thumbnail` of `gambaran` can decode a JPEG at a
  smaller size: 31 ms and not 51 ms for 4 pages.
- `optimize` opens each file twice, once for its size in pixels.
- `autolevel2` decodes each page twice, as the levels depend on all pages.
- `epub render` could ask for screenshots with `optimize_for_speed`, which nobody has timed.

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
- How much 1, 8, 9 and 10 change a whole workflow, as only the steps themselves were timed.

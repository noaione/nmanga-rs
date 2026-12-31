# epub plan

For 0.3.0: `epub render` draws the pages itself and no longer needs a browser. All of it is done.

The drawing began here as `nmanga-ebook-paint`, and is a project of its own since 2026-12-31:
[cetak-buku](https://github.com/noaione/cetak-buku). It has the guides to
[how it draws, and what is left](https://github.com/noaione/cetak-buku/blob/master/docs/implementation.md), and to
[comparing pages with Chrome](https://github.com/noaione/cetak-buku/blob/master/docs/comparing.md). This is about what
nmanga does with it.

## why

- A browser had to be found or downloaded, which is about 100 MB. It had its own crashes, and was different on each
  computer.
- It only drew what is on top of the largest image of a page. A page without an image became white, so a novel
  had no text at all.
- Most of what drawing needs is in the build already, for PDF files and the window.

## what was thrown away

There is no way back to the browser. What the crate cannot draw, it says.

- `epub/chromium.rs`, the parts of `epub/render.rs` that talk to it, and `commands/browser.rs`.
- `chromey_cdp`, `chromey_types`, `tungstenite`, `base64` and the feature `epub-render`. All builds can draw then.
- The browser in the settings of the window, in `setup.md`, and in the workflows for the CI and releases.

To still compare with one, `cetak-buku` has a script that starts Chrome by itself.

## who does what

| part | where |
| --- | --- |
| a document as pixels, with its CSS, fonts and SVG | `cetak-buku` |
| the package, the order of the pages, links, encodings and scrambled fonts | `cetak-buku-epub` |
| the order of the work, what is copied, the size of a page, rolls, black, and saving | `epub/paint.rs` and `epub/render.rs` |
| reading and resizing images for it | `nmanga-image`, behind the traits `Images` and `Picture` |

Both crates are pinned to one commit in `Cargo.toml`. To try a change in them, add this and leave it out of the commit:

```toml
[patch."https://github.com/noaione/cetak-buku.git"]
cetak-buku = { path = "../cetak-buku/crates/cetak-buku" }
cetak-buku-epub = { path = "../cetak-buku/crates/cetak-buku-epub" }
```

`vello_cpu` there should stay at the version that `hayro` has, or two are built.

## the size of a page

No EPUB says how large the page of a flowing book is, not even in 3.4. A reader decides that. So nmanga takes the
first of these:

1. What the user says.
2. The size that most pages have that are only an image and are not wide. All of those in The Fearsome Witch are 1400
   pixels wide and 1965 to 1991 high. At least half of them have to be within 2% of each other.
3. 1200x1800, and it says so.

All novels end up at 2, also those from Yen Press, which are 1200x1800. A publisher whose images all have other sizes
ends up at 3.

Text needs to know how large the page is on paper. It is always 6 inches high, so 1800 pixels are 300 DPI and 12 pt are
50 of them. So the text is as large on the page in each book, and only gets sharper with more pixels:

- `--dpi` and `--size` say how many pixels a page has. Where it ends stays the same, as in `pdf render`.
- `--scale` and `--margin` say how the page looks, so they change how many there are.

Pages with only an image keep its pixels. Fixed pages do not need any of this, as they are drawn on their image. One
without an image, such as an empty page or a page of contents that is an SVG, is as high as the size above, or has the
DPI that was given.

An image that has as many pixels as it gets on the page is put on whole pixels, as in a browser, so it stays sharp.

The margins are 8% of the width of the page. 6% looks cramped, and 10% loses a line. A page that is only an image has
none.

Pages are counted through the whole book, so the names stay `i_0001` and so on. A document that fails takes one number.

## black

Some books have the black of a press as the color of their text. In Sora & Haena! it is `#231f1f`, as the text was
taken from what was made for printing. `pdf fix-black` finds out what black became from the color spaces of the PDF, but
an EPUB does not have those. So a color of the CSS becomes black if all of its channels are at most 40, and not more
than 16 apart. That has the blacks of InDesign (35, 31, 32), Japan (35, 24, 21) and Europe (29, 29, 27), and leaves
`#333` alone, which is meant to be gray. Pixels of images and shapes in an SVG are not changed.

Until 2026-12-31 the pixels on top of an image were leveled after that too, as with a browser. That is gone. Of 5,172
pages in 14 books, it only changed 5: it made the titles of Sora & Haena! black, which are `#2d3036`, and also changed
the orange next to them. Text that is itself an image with alpha keeps its gray now, which changed no page of these
books.

## next to the browser

Both on an M-series Mac on 2026-12-31, with Chrome Headless Shell 159. The time is the middle one of three runs, and the
memory is that of all processes added up:

| | browser | nmanga |
| --- | --- | --- |
| Sora & Haena!, 211 pages, 193 drawn | 13.9 s, 860 MB | 8.3 s, 416 MB |
| 月刊Gファンタジー, 585 pages, 1 drawn | 2.9 s, 348 MB | 2.2 s, 110 MB |
| 東京エイリアンズ 12, 253 pages, 1 drawn | 1.7 s, 343 MB | 1.4 s, 93 MB |
| what it needs next to nmanga | 206 MB | nothing |

On the 48 drawn pages of Sora & Haena! that were compared, at most 0.5% of the pixels are different, all on the edges
of letters on the one that was looked at. Manga that only have images are copied by both, in the same time. Novels
cannot be compared, as the browser way makes their text white pages.

### faster and with less memory

After that our own way got faster on the same day, so these are two builds of nmanga. The memory is the peak footprint:

| | time | time of all cores | memory | size of the pages |
| --- | --- | --- | --- | --- |
| Sora & Haena! | 8.4 to 5.6 s | 27.4 to 17.3 s | 433 to 319 MB | 447 to 445 MB |
| 超かぐや姫, 522 pages | 4.5 to 2.0 s | 15.2 to 6.8 s | 453 to 289 MB | 101 to 93 MB |
| 灯台 8, 582 pages | 4.3 to 2.2 s | 12.4 to 5.8 s | 296 to 173 MB | 102 to 94 MB |
| Cosmic Princess Kaguya, 376 pages | 2.8 to 1.6 s | 8.1 to 4.3 s | 329 to 224 MB | 101 to 97 MB |

Of the 5,172 pages of the 14 books that have something to draw, 4 have one pixel that is a shade off, and all others
have the same pixels. What helped:

- A page is put together in the memory that it was drawn in, and the next page is drawn in that again. There were up to
  eight copies of each page before.
- `libdeflate` compresses the PNGs. Text gets smaller without a filter, and art with the one called Paeth, so a page is
  looked at for which of them it is. A lower level for art would take a fifth less time, for files that are 1% larger.
- The images of a chapter are only decoded while they are drawn.
- A file with more than one font is only read once, and the pages of a chapter are only counted once.

Two thirds of the time for art still goes into compressing. Much of the memory is what the allocator keeps.

# epub plan

For 0.3.0: `epub render` draws the pages itself, in a new crate `nmanga-ebook-paint`, and no longer needs a browser.
All four [steps](#steps) are done. The target is [EPUB 3.4](#the-target).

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

To still compare with one, `scripts/ebook_compare.py` [starts Chrome by itself](#comparing-with-chrome).

## what books need

From the first 17 books in `sandbox/our-epub`, of 12 publishers, most of them from Kobo:

| books | pages | what they use |
| --- | --- | --- |
| 9 comics, one of them a magazine with 585 pages | fixed | one image for each page, which is copied and not drawn |
| Sora & Haena! v01 | fixed | 193 of 211 pages have text with a place in `px`, in 43 fonts of the book, some turned or skewed |
| 4 novels in English | flowing | paragraphs, headings, images, lists, `em` and `pt` |
| 3 novels in Japanese | flowing | vertical text, furigana, numbers that stand upright in it, and the names `serif-ja` and `sans-serif-ja` |

Four more novels came later, all from Yen Press, one of them from BookWalker, and two webtoons from Kadokawa, whose
pages are all one image.

None has a roll, as that is too new. The books of the W3C have four, and our own tests get some.

- The Japanese novels have about 2000 rules each, from a template that both of their publishers use, and few of the
  rules match anything. No novel uses `float`, tables or marks next to text, though the template has rules for them.
  So only a rule that matches something on the page can make it fail.
- None of the novels has a font. All rely on the ones of the reader.
- Kobo adds a script to each page and a `span` around each sentence. Neither changes how a page looks.
- None needs a script.

## the target

[EPUB 3.4](https://www.w3.org/TR/epub-34/) and what it asks of
[reading systems](https://www.w3.org/TR/epub-rs-34/). In December 2026 both are drafts of a candidate
recommendation, so look at their change logs again before 0.3.0. Most books are older, and what 3.4 calls outdated is
still in them.

"Must" and "should" are the words of the specification for a reading system. nmanga is not one: it makes images. So
the target is all that can be seen on a page, and not to be conforming.

| what | 3.4 | step |
| --- | --- | --- |
| AVIF and JPEG XL images, new in 3.4 | must | `nmanga-image` opens them already |
| GIF, JPEG, PNG and WebP images | must | the same |
| roll layouts, new in 3.4: pages of the same width below each other without a gap, as webtoons are | should | 1 |
| one page for each document of a fixed layout, and nothing drawn outside of its size | must | 1 |
| the size of a page from `viewport`, also if it is not quite valid, or from the `viewBox` of an SVG | must | 1 |
| documents that are an SVG | must | 1, with [what it has](#1-fixed-pages) |
| images that are a page on their own, with a document as the `fallback` | may | 1 |
| a layout for each document, as `rendition:layout-pre-paginated` in a flowing book | must | 1 |
| fonts as TrueType, OpenType, WOFF and WOFF2 | must | 1 |
| scrambled fonts, outdated | should | 1 |
| flowing layouts | must | 2 |
| `-epub-` names of properties, outdated | should | with the property |
| vertical text, furigana and marks next to text | should | 3 |
| MathML | must | never |
| all of CSS that browsers have | should | only what books use |
| scripts, sound and video | should | never |

Older webtoons from Japan have `rendition:flow` as `scrolled-continuous` with fixed pages. They are rolls too.

Few devices support much of this, so books use little of it. That is why the list of CSS for each step comes from
books, and not from the specification.

## the crate

`nmanga-ebook-paint` takes one document of a book and gives pages as pixels. It does not unpack books, find pages,
write files or use the network. What it needs, it asks the caller for by the name in the book. So a book that is not
trusted cannot reach anything else, and a test does not need an EPUB.

- In: the document, a way to read the other files of the book, the size of the page, and the fonts to use for those
  that are missing.
- In: something that opens and resizes images, as the traits `Images` and `Picture`. The crate has no image library, so
  another project can use it with its own.
- Out: the pages, and what could not be drawn. A page has the image that is under all of it, if there is one, and the
  pixels on top of that. `Pixels::flat` makes both one.

`nmanga-ebook` keeps reading the package and its order of pages, copying pages that are only an image, and saving.
All that another project needs is in `examples/library/mod.rs`, which the tests use too.

An example in the crate, `cargo run -p nmanga-ebook-paint --example draw -- folder page.xhtml`, draws pages of a book
that is unpacked, and says where each word is.

It works in five steps, and each can be tested without the next one:

1. **Read** the document into a tree.
2. **Style**: read the CSS, and find what each element gets.
3. **Shape**: fonts, and the glyphs of each piece of text.
4. **Lay out**: a place for each box and line, and for flowing books, pages.
5. **Paint** boxes, images and glyphs.

### what it is made of

| part | crate | in the build already |
| --- | --- | --- |
| documents | `quick-xml` | yes |
| CSS | `cssparser`, MPL-2.0 | no |
| which rule is for an element | our own, as the selectors are simple | |
| finding fonts | `fontdb` | yes |
| placing glyphs and their outlines | `harfrust` | only with the window |
| layout | our own | |
| places in `flex` and `grid` | `taffy`, MIT | no |
| painting | `vello_cpu` and `kurbo` | yes, from `hayro` |
| images | whatever the caller has, `nmanga-image` for `nmanga-ebook` | yes |
| WOFF and WOFF2 | `wuff`, MIT | no |
| shapes and text of SVG | `usvg`, painted by our own | no |
| `data:` links | `data-url` | no |
| where a line may break | `icu_segmenter` | no |
| which characters stand upright in vertical text | `icu_properties` | yes |

Use the versions that `hayro` has. With the window there are two of `skrifa` and `vello_cpu` already, and there should
not be a third. `blitz` does all of this, but is a beta and has `stylo`, the whole CSS engine of Firefox.
`taffy` is only called for `flex` and `grid`, see [below](#flex-and-grid).

## when something is not supported

A page that looks nearly right is worse than none, as nobody finds it among 200. Each property is one of these:

- **Drawn**.
- **Without a look**, such as `cursor`. It is left out and not told.
- **Not supported**. The page fails, and the message has the property, its value and the element. This only counts
  if it is on an element that can be seen, and would change something.

What CSS says is not valid is skipped, as a browser does. `width:1468` without a unit is in each page from Kobo. The
same goes for `-o-transform`, while `-webkit-transform` is another name for `transform`.

A font that is missing or broken is told too. For fixed pages, text in another font does not fit into its place.

The other pages of the book are still drawn, and the command ends with an error, as it does now.

## steps

### 1. fixed pages

Done, apart from what is told below. All 211 pages of the book from Kobo are drawn, and 12182 of
its 12183 words that could be compared are less than a pixel from where Chromium 159 has them.
With what came later, it draws 79 of the 87 books of the W3C that
show something.

Lines are as high as `hhea` in the font says, also if the font asks for the values in `OS/2`. Chromium does that on
macOS, and with the others the text of that book is a fifth of its size too high in the bubbles.

All that the book from Kobo has:

- `position`, `top`, `left`, `width`, `height`, `margin`, `overflow` and `z-index`
- `display` as `block`, `inline`, `inline-block` and `none`
- `font-family` with `@font-face`, `font-size`, `color`, `opacity`, `letter-spacing`, `word-spacing` and
  `white-space`
- `transform` with `rotate` and `skewX`
- `img`, `svg` with an `image`, and colors behind them

And what the specification has around it:

- Rolls. The specification only asks for one strip without gaps, and says nothing about files, as it is about
  screens. So all documents are drawn as wide as the widest one, and are saved as one image each. Put below each
  other they are the strip, with no row missing or twice. One that is higher than 16384 has to be cut there, which is
  the largest page that `epub render` takes. For now it fails, and says so.
- The layout of the book and of each document, and images in the spine.
- WOFF, WOFF2 and scrambled fonts. Unscrambling needs SHA-1 of the identifier of the book.

The page is drawn on the pixels of its largest image, as now, so the image keeps every pixel that has no text on it.
Making the text black also stays, but can use its color from the CSS and does not have to guess it from the pixels.

It is done when all 193 pages are drawn, and each word is at most one pixel of the page away from where the browser
has it.

### 2. novels

Done. All pages of the eight novels in English are drawn, in about 2
seconds and with less than 350 MB of memory for each book. On the seven that were compared, more than 99% of the words
are less than a pixel from where Chromium 159 has them. The others are mostly on a line that ends one word earlier or
later, as the widths differ by a few hundredths of a pixel.

- Paragraphs, headings, lists, and images between text
- `text-align` with `justify`, `text-indent`, `line-height`, bold and italic
- Where a line may break, from `icu_segmenter`
- Borders of all kinds and round corners, but not for images
- Tables as in CSS 2.1 and Chromium, with borders that become one, captions, and cells in more than one row or column.
  None of the books here has one, so they are only compared on pages made for that. A page ends between two rows. A
  header is only on the first page, and a row that is higher than a page is an error if it has more than one cell.
- `float` and `clear`, as in Chromium. A page never ends in the middle of a float, and one that is higher than a page
  is an error. No book here has one on a page, so they are only compared on pages made for that.
- `::first-letter`, with the marks around it as in Chromium, so also large letters with text around them
- `::before` and `::after` with texts, `attr()`, counters and quotation marks, which `<q>` also gets
- Pages: their size and margins, what stays together, `orphans` and `widows`, and breaks before a chapter

#### the size of a page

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

#### black

Some books have the black of a press as the color of their text. In Sora & Haena! it is `#231f1f`, as the text was
taken from what was made for printing. `pdf fix-black` finds out what black became from the color spaces of the PDF, but
an EPUB does not have those. So a color of the CSS becomes black if all of its channels are at most 40, and not more
than 16 apart. That has the blacks of InDesign (35, 31, 32), Japan (35, 24, 21) and Europe (29, 29, 27), and leaves
`#333` alone, which is meant to be gray. Pixels of images and shapes in an SVG are not changed.

Until 2026-12-31 the pixels on top of an image were leveled after that too, as with a browser. That is gone. Of 5,172
pages in 14 books, it only changed 5: it made the titles of Sora & Haena! black, which are `#2d3036`, and also changed
the orange next to them. Text that is itself an image with alpha keeps its gray now, which changed no page of these books.

#### what the book does not say

A book that says something else wins, except for the margins.

| what | default |
| --- | --- |
| margins | 8% of the width of the page, on all four sides |
| size of text | 12 pt, which is the 16 px of browsers |
| height of a line | `normal`, so what the font says |
| side of the text | `start`, so not justified |
| colors | black on white |

At 1424x2000, 8% leaves 25 lines of about 57 letters in Times with the `line-height` of 140% that one of the books has.
At 1307x1920, it leaves 12 vertical lines of 34 characters with 175%. 6% looks cramped, and 10% loses a line.

- The margins are added by nmanga, as readers do. Those in `@page` are not used, as they are 0 in the two books that
  have one, and the text would touch the edge. Those of `body` come on top, but not the 8 px that browsers have.
- A page that is only an image has no margins.
- `hyphens: auto` is drawn without hyphens, which CSS allows. All Japanese novels have it.

Pages are counted through the whole book, so the names stay `i_0001` and so on. A document that fails takes one number.

#### fonts

As browsers do, for each character: the fonts in `font-family` in their order, then those of the system for the
language of the text, then any that has the character. If there is none, the page fails and names the character.

| name | font | without it, such as on Linux |
| --- | --- | --- |
| `serif`, `cursive`, and no name at all | Times New Roman | Liberation Serif, then what fontconfig says |
| `sans-serif` | Arial | Liberation Sans, then the same |
| `monospace` | Courier New | Liberation Mono, then the same |
| `fantasy` | Impact | as `sans-serif` |

These are what Chrome Headless Shell 159 takes on a Mac, except for `monospace`, which is Menlo there. All of them come
with macOS and Windows, and the letters of Liberation have the same widths, so the lines of a book in English break at
the same places on all three. A name that is not installed is skipped.

- Text in Japanese, Chinese and Korean takes the lists that `pdf/fonts.rs` has, with Hiragino, Yu, Noto and others. They
  move to where both can use them. The language is the `lang` of the text, or that of the book. For Japanese and Korean
  the browser takes the first ones of the lists too, but it draws Chinese with a Japanese font.
- `serif-ja`, `serif-ja-v`, `sans-serif-ja` and `sans-serif-ja-v` are names for the Japanese lists, not fonts.
- Text in those languages still differs between systems. So `epub render` says which fonts it took. There is no
  option yet to take another one.
- Bold and slanted letters are made from the normal ones if a font has none, as browsers do.

It is done when no text of a book is missing or cut off, also between two pages. A test compares the text of the
pages with that of the book.

### 3. Japanese

Done, apart from what is told below. All pages of the three novels in Japanese are drawn, in about 4 seconds for each.
Of their 401,000 characters, 99.7% are less than a pixel from where Chromium 159 has them, and 14 lines end somewhere
else.

- Vertical text with `writing-mode`, `text-orientation` and `text-combine-upright`
- Furigana with `ruby`, and `text-emphasis`
- Which characters may not start or end a line
- Names of sides that go with the text, such as `margin-block-start`

Vertical text is laid out as if its lines went from left to right, with the sides of each box turned, and only the
drawing turns it back. So there is one layout for both. `vertical-lr` is laid out the same way, and then each page puts
its boxes and lines in the other order, from the left. A line itself stays as it is, as furigana is on its right in
both. `sideways-rl` and `sideways-lr` are horizontal text that is only drawn on its side.

As in Chromium:

- Brackets and stops next to each other lose their empty half, and so does a bracket that would not fit at the end of
  a line.
- Furigana that is longer than its text goes over the text around by up to half of its size, and moves lines apart that
  have no room for it. The padding of the box that a line is in is room too, but its border is not. What is free
  between two boxes is only for the first line of a box, and not if that is in one more box.

Not as in Chromium: the marks of `text-emphasis` in `sideways-lr` are over the text, as furigana is. An absolutely
placed box without a height has the same room for furigana as any other.

Chromium does not know `-epub-text-underline-position`, but the template of the Japanese novels uses it to have its
lines on the right side of the text, so it counts here.

Not supported:

- `sideways-*` in a line of other vertical text, or the other way around.
- `text-transform: full-size-kana`. `full-width` is there, which Chromium does not know.
- A paragraph with lines that go another way than those of the page. Something in a line can have them, as the template
  puts images in the middle of the page with that.

### 4. without the browser

[All of it](#what-was-thrown-away) is gone, and workflows draw with our own way too.

This is what both needed before that.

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

#### faster and with less memory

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

### later

What a book may have and we do not draw, sorted by how likely manga and novels are to need it. EPUB 3.4 says that a
reader should support the CSS that browsers have, so nearly all of it counts. None of it stops one of the 26 books in
the sandbox, so the order is a guess for others. The most useful comes first in each group.

#### 1. missed without a word

Each item is either drawn, partial, or refused. `done` means that it is drawn, and [what it found](#what-it-found) has
what is still wrong with it:

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | `hyphens` | partial | `none` and `manual` work for soft hyphens. `auto` uses `hypher` for 11 common languages (`en`, `fr`, `de`, `it`, `es`, `pt`, `nl`, `pl`, `ru`, `uk`, `sv`). CJK (`ja`, `zh`, `ko`) breaks per character via `icu_segmenter` rather than hyphenation. Other languages stay unhyphenated. |
| 2 | CSS nesting | done | `div { p { … } }`, `&.alt`, `> span`, and nested `@media` / `@supports`. |
| 3 | closed `<details>` | done | Hides its content (including direct text nodes) and keeps only its first `<summary>`. |
| 4 | Japanese spacing | done | `text-autospace` adds a 1/8em gap between wide CJK and ASCII letters/digits, `text-spacing-trim` trims brackets and stops (`normal`, `trim-start`, `trim-both`, `trim-all`, `space-all`), and `hanging-punctuation` lets end stops hang (`allow-end`, `force-end`, `last`). |
| 5 | wrapping / shape / tabs / box-decoration-break | done | `shape-outside` (`circle`, `ellipse`, `inset`, `polygon`), `text-wrap` / `text-wrap-mode` / `text-wrap-style` (`balance` for 2–6 lines with no floats), `tab-size` stops, and `box-decoration-break: clone` across line and page breaks. |
| 5 | logical corners | done | `border-start-start-radius` and the other logical corners follow the writing mode. |
| 5 | underline gaps | done | Underlines skip descenders via `text-decoration-skip-ink` (`auto`, `none`, `all`). |

#### 2. likely in a book

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | selectors | done | `:nth-child()` (with `of`), `:nth-last-child()`, `:nth-of-type()`, `:nth-last-of-type()`, `:first-of-type`, `:last-of-type`, `:only-child`, `:only-of-type`, `:empty`, `:is()`, `:where()`, `:not()` with selector lists, `:has()`, `:lang()` and `:scope`. |
| 2 | `@supports` | done | Declarations, `not` / `and` / `or`, and `selector()`. |
| 2 | `@layer` | done | Cross-sheet ordering, anonymous/nested layers, and reversed `!important` layers. |
| 2 | `@container` | done | `container-type`, `container-name`, `container` shorthand, named and anonymous queries, `min-`/`max-` and range syntax, `inline-size`/`block-size`/`width`/`height`/`orientation`, `not`/`and`/`or`, and nested `@container` (up to 3 layout passes). |
| 3 | background images and shorthand | done | `url(...)` images, `background-clip` (including `text`), `background-origin`, `background-size: contain`/`cover`, and the `background` shorthand. |
| 4 | `border-radius` with `overflow` / images | done | Clips `overflow` containers, `<img>` and `<svg>`. |
| 5 | `text-shadow`, `box-shadow`, `text-stroke` | done | Outer and inset `box-shadow` and `text-shadow` (with `vello_cpu` Gaussian blur), `-webkit-text-stroke` and `-webkit-text-fill-color`. |
| 6 | inline `position: relative` / `sticky`, `vertical-align: top` / `bottom` | done | For inline elements in a line. |
| 7 | `::first-line`, `::marker`, images in `content` and list markers | done | `::first-line`, `::marker`, `list-style-image: url(...)`, and `content: url(...)`. |
| 8 | block with another writing mode | done | Works for in-flow and out-of-flow (`absolute` / `fixed`) blocks. |
| 9 | block inside styled inline | done | Splits the inline box around block children so outer edges stay only on the first/last parts. |

#### 3. sometimes

| # | item | status | notes |
| --- | --- | --- | --- |
| 1 | `outline`, `aspect-ratio` and `object-position` | done | `outline` shorthand and longhands draw outside the border box (solid, dashed, dotted, double, respecting `border-radius` and `outline-offset`). `aspect-ratio` applies to blocks, out-of-flow boxes, inline-blocks, and replaced elements. `object-position` positions `<img>`, `<svg>`, and `content: url(...)`. |
| 2 | font features | done | `font-feature-settings`, `font-kerning`, `font-variant-ligatures`, `font-variant-numeric`, `font-variant-east-asian`, `font-variant-position`, `font-variation-settings`, `font-stretch`, `font-size-adjust`, and `petite-caps`, `all-petite-caps`, `unicase`, and `titling-caps` via `harfrust`. |
| 3 | `initial-letter` and ruby properties | done | `initial-letter` floats and scales `::first-letter` (with raised cap offset when sink is smaller than size). `ruby-align`, `ruby-merge`, `ruby-overhang`, and `ruby-position: inter-character` are supported. |
| 4 | columns | done | `columns` with its longer forms, `column-gap`, `column-rule`, `column-fill`, `column-span`, and `break-*` for columns, also with `-webkit-`, in all directions, and from one page to the next. Columns in columns, `column-span` on something that is not directly in the box, a new page in columns, and a `float` that is higher than a column are refused. |
| 5 | `scale`, `rotate` and `translate` properties | done | Applied before `transform` in CSS Transforms 2 order (`translate`, `rotate`, `scale`, `transform`), respecting `transform-origin`. Fixes the silent drop of `translate`. |
| 6 | other gradients, vertical gradients, and `border-image` | done | `radial-gradient`, `conic-gradient`, `repeating-*` gradients, and gradients behind vertical text are done, and go on from one page to the next. So is `border-image` with all of its parts, also with `-webkit-`, but not on an element in more than one line. `-webkit-linear-gradient` and the other old forms, and a hint between two colors are refused. |
| 7 | `clip-path`, `mask`, `filter` and blend modes | partial | `clip-path` (all shapes but `shape()`, with `padding-box` and such), `isolation`, all 16 `mix-blend-mode` values, and `filter` (`blur`, `drop-shadow`, `opacity`) are done, also for a part of a line. `clip-path: url()`, `mask`, `background-blend-mode`, `-webkit-box-reflect` and color-matrix `filter` functions are refused, and so are these effects on an element in a line that has a block, a float or an absolute position in it. |
| 8 | SVG gaps | partial | Filters, HTML (`<foreignObject>`) and small capitals in an SVG are refused. Its text is drawn by `usvg` with our choice of fonts; if a text has letters of two scripts, all of them take the font of the second one if that has them all, where a browser uses two fonts. |
| 9 | `text-overflow: ellipsis` | done | In each direction. A text of its own, such as `text-overflow: "-"`, is refused. |
| 9 | `<fieldset>`, `<legend>` and `<dialog>` | done | The legend is on the border. A legend in a `<fieldset>` with `overflow` is refused. A closed dialog is not there. |
| 10 | unusual table captions | refused | A caption of a table that is in a line, in `flex` or `grid`, or has `position: absolute`. |

#### 4. rare

1. Colors made from another one with `from`, and `currentcolor` in `color-mix()`.
2. `calc()` where only a number can be, such as in `z-index`, and its larger functions such as `round()` and `mod()`.
3. String markers (`list-style-type: "<string>"`) and `arabic-indic`, `persian`, `hebrew`, `armenian`, `georgian`,
   `cjk-ideographic`, and `disclosure-*` counters are done, and so is `<ol reversed>`. `counter-reset: reversed()`,
   `@counter-style` and a gradient as the marker are refused.
4. `word-break: auto-phrase`, and the fonts of the system by name, such as `font: caption`.
5. `-webkit-box`, the older `flex`.
6. `subgrid`, `masonry` and `last baseline`.
7. `perspective`, a `matrix3d()` that has one, `zoom`, `clip` and `offset-path`. All other 3D transforms are done.

#### 5. large, for other kinds of books

1. Text from right to left, such as Arabic and Hebrew. **Done** (`unicode-bidi` already in `Cargo.lock` + `harfrust` RTL shaping; supports `direction`, `unicode-bidi`, `dir` attribute, `<bdi>`, `<bdo>`, logical properties, `text-align`/`text-indent`, wrapped inline start/end borders, `::first-line` backgrounds, outside/inside list markers, RTL `table` columns, and RTL `flex`/`grid` via `taffy`).
2. `<iframe>`, `<object>`, `<embed>` and forms.

#### 6. never

MathML, scripts with `<canvas>`, video, sound and animations. No manga or novel here has MathML, so a page with it only
says that it is not supported. 17 of the books have scripts, and are drawn without them.

### flex and grid

`display: flex` and `grid` have their places from [`taffy`](https://github.com/DioxusLabs/taffy) (MIT), which is only
layout. Everything else is ours:

- `src/boxes.rs` reads the properties, and `src/layout/flex.rs` calls `taffy` for one box at a time. It asks how large
  each thing in the box is, and our own layout answers. Text, tables, floats and Japanese stay ours.
- Only its features `std`, `calc`, `flexbox` and `grid` are used, which bring nothing that was not there before.
- It never sees that a text is vertical, as our layout already has everything on its side by then.
- On pages, things next to each other are a row like that of a table. A page can end between rows and not in one, and
  a row that is higher than a page is an error.
- At most 40 of these boxes can be in each other, as each one takes a lot of the stack.

`subgrid`, `masonry`, `last baseline`, and an absolute position in an area of a grid are not supported, and neither is
`-webkit-box`, which is an older `flex` with other rules.

### sticky

Nothing scrolls here. On a page with a fixed size such a box moves away from the edges as its rule says, as in a
browser that shows the top of the page. In a novel it stays where it is.

## tests

### the tests of the W3C

[`w3c/epub-tests`](https://github.com/w3c/epub-tests) has 206 small books for 3.4, each for one sentence of the
specification. They are not in git. To have them:

```sh
git clone --depth 1 https://github.com/w3c/epub-tests.git sandbox/epub-tests
```

`epub render` takes the folders in `tests` as they are. 87 of them are about something that can be seen, and the rest is
about links, sound, scripts, and what a library shows. This is what the browser made of the 87 on 2026-12-30, with
commit `dbbe050`:

| result | tests |
| --- | --- |
| all pages are white | 59 |
| some pages are white | 4 |
| something is on each page | 17 |
| a page failed | 7 |

White is what a page without an image becomes. That something is drawn does not mean that a test passes, as text next
to an image is missing. Of those that failed:

- Two have to, as their XML is broken.
- Two have an SVG file as their image, and one has its image in a `data:` address, which nmanga cannot read.
- Two have something in the spine that is no page. One of them has a page as its `fallback`, which is not looked at.

The text of a test says when it passes, and there are no pictures to compare with. So someone has to look at each one
once. After that, a list in the crate has the result, and what the page looked like. A page that changes is shown
again.

Chrome Headless Shell 159 and Vivaldi gave the same for all 87.

For how text flows, there is something to compare with. Chrome prints a document to a PDF with `Page.printToPDF` and a
size and margins in `@page`, and `pdf render` draws that. A chapter of an English novel became 32 pages, and one of a
Japanese novel 65, with furigana and the frame around its title.

### our own

- Small pages in the crate, each for one thing, with a font that has a free licence. Books stay in
  `sandbox`, which is not in git.
- For each one, the place of every word as the browser has it, saved as numbers. That is done once, so tests
  never need a browser.
- Pixels are not compared with the browser. The sides of letters are never the same. A changed picture of our own is
  shown instead, to look at.
- Broken input: documents that are cut off, circles of links, fonts and images that are damaged, and huge sizes. None
  may panic, hang or need more memory than the largest page allows.

### comparing with Chrome

`scripts/ebook_compare.py` finds what our own tests do not: things that are drawn, but not right. It needs
[uv](https://docs.astral.sh/uv/), builds the example `draw` by itself, and puts everything in `target/ebook-compare`.
Run it from the root of the project:

```sh
uv run scripts/ebook_compare.py pages            # every small page next to Chrome, 20 seconds
uv run scripts/ebook_compare.py pages bg- sh-    # only those whose name starts like this
uv run scripts/ebook_compare.py breaks           # boxes that go on over the end of a page
uv run scripts/ebook_compare.py extreme          # values that may hang or crash
uv run scripts/ebook_compare.py books old-draw sandbox/our-epub/*.epub --every 3
```

**`pages`** draws each page of `scripts/ebook_compare.json` with both, and lists the worst first. `pixels` is how many
of the 48,000 CSS pixels are clearly not the same, and `words` how many words are more than 0.6 pixels off. Then look
at `pages/side-00.png` and the ones after it, as numbers do not say who is right.

- It needs the path of a Chrome Headless Shell in `--chrome`, or takes the one that nmanga downloaded before 0.3.0. Take
  `chrome-headless-shell` from [Chrome for Testing](https://googlechromelabs.github.io/chrome-for-testing/).
- A new page is a new line in the JSON file: a name, its CSS and what is in `<body>`. `QQ` is a picture with four
  colors, `TT` a small tile and `SV` an SVG. One thing for each page is best, as one that is refused hides the rest.
- The pages use fonts of macOS, so the numbers are only worth something there.
- Both draw with 300 DPI. A page whose images do not have that size has its size listed as wrong.
- Chrome on a Mac makes letters bolder than the font says. The pages turn that off with `-webkit-font-smoothing`. With
  that, both have the same amount of black, to 0.3 percent.

These are not bugs:

- A word that is "not there" while `pixels` is 0. It is in two parts for one of the two, as after a first letter or with
  a hyphen in it.
- Dashes of a border or an outline that start at another place.
- Words that break at another place with `hyphens: auto`, as Chrome has other dictionaries.
- `:lang()` with a list or `*`, `hanging-punctuation: allow-end` and `text-spacing-trim: trim-all`. Chrome does not have
  them, and we follow the specification.

**`breaks`** has nothing to compare with, so look at `breaks/sheet.png`. It has the first three pages of each.

**`extreme`** ends with an error if a page needs more than 10 seconds or crashes. To refuse one is fine.

**`books`** shows whether a change did something to real books. Keep the program from before it first, under a new name,
as macOS stops a program that was written over:

```sh
cargo build --release -p nmanga-ebook-paint --example draw
cp target/release/examples/draw old-draw
```

It lists how many pages look different and how many words moved. Pages that differ stay in `books/<number>-old` and
`-new`. `--every 3` takes each third document, and needs a minute for the 26 books.

For the tests of the W3C, run `epub render` on each folder, as [above](#the-tests-of-the-w3c).

### what it found

Updated on 2026-12-31, after looking for what was ignored or drawn wrong without a message, and with columns. Of 389
pages, **307** match Chrome Headless Shell (205 of the first 269, 49 of the next 58, and 53 of the 62 for columns and
`<hr>`), **0** hang, **0** crash, and **1** is refused (`wm-table`). Of the 40 `extreme` pages, 36 are drawn, and
`tile-tiny`, `border-image-thin`, `columns-in-columns` and `columns-low-empty` are refused. No page and no word of the
26 books changed (each 6th document of them), and 193 of the 209 books of the W3C are drawn as before.

#### fixed

- **Ignored or wrong without a message:**
  - A block that is higher than a page and has `opacity` or `transform` lost all text after its first page. It goes
    on now, and one that is turned stays in one piece if it fits on a page.
  - Backgrounds go on from where the page before ended, and do not start again on each page. One with `no-repeat` is
    on the page where its place is.
  - `clip-path` takes `path()`, `rect()`, `xywh()`, `evenodd`, `calc()` and the boxes, cuts the shadow of its own box,
    and has the right sides in vertical text (`cp-*`).
  - Blending stops at a box with `isolation`, `z-index`, `transform`, `opacity` or such (`bl-*`).
  - Filters are one after the other in the order that they have, and go along with a box that is turned (`fi-*`).
  - `opacity`, `filter`, `clip-path` and `mix-blend-mode` on a part of a line take its background too (`in-*`).
  - 3D transforms, and `calc()` with angles and functions such as `sin()` (`t3-*`).
  - `text-overflow: ellipsis` (`ell*`). A line from right to left that is too wide goes over the left end.
  - `<fieldset>` with `<legend>` (`fs-*`), a closed `<dialog>`, `inset`, `outset`, `groove` and `ridge` for `outline`
    (`ol-3d`), and the size of the triangles of `<summary>` and lists (`ls-open`, `details` 934 → 524 px).
  - An SVG behind a box or next to a list that has its own `width` and `height` was drawn into a corner of its place
    (`bg-svgsize`).
  - `vertical-lr` text in a block of `vertical-rl` had its lines the wrong way around, and is refused now.
  - With `box-decoration-break: clone`, the borders and paddings where a page ends and the next one starts had no room,
    so text was over them (`breaks/clone`, `breaks/vertical-clone`). If they leave no room for a line, it is an error.
  - An `<hr>`, and each border with `inset`, `outset`, `groove` or `ridge` without a color, had the color of the text
    (`hr`, `border-3d`).
  - The words of a page are in the order of the text, and not in the one in which they are drawn.

- **CI:** installed `fonts-noto-cjk` on Linux in `.github/workflows/ci.yml` and added the missing test glyphs
  (`六七八九十えしやつゃォオカケツヶ１ＡＢ`) to `crates/nmanga-ebook-paint/tests/square.py` / `square.ttf` (Linux and macOS
  CI green on run `52865579743`); split out a 60 s `START_TIMEOUT` for Chromium cold launches in `epub/chromium.rs` so
  parallel browser tests on loaded Windows CI runners do not hit the 20 s command timeout.
- **Hangs and crashes:** `tab-in-code`, `tabs-past`, `tab-1000`, `nth-of`, `nesting-lists`, and `shadow-inset`
  (`vello_common` blur/pad clamp). `vertical-tall` and `vertical-wide` now refuse with an error instead of silently
  cutting text off.
- **Shadows and vertical backgrounds:** outer `box-shadow` cutout (`sh-*`, `st-half`, `sh-alpha`), sharp spread corners
  (`sh-spread`), `push_clip_layer` for inset shadows (`sh-inset`, `st-inset2`), vertical background orientation
  (`vbg-*`, `bg-vertical`), and vertical `box-shadow` / `text-shadow` rotation in both `vertical-rl` and `vertical-lr`
  (`vsh`, `v-shadow-lr`).
- **Layout and pagination:** `overflow` + `border-radius` corners square off across page breaks; `text-wrap:
  balance` aligns inside the full box width (`bal-*`, `balance` up
  to 10 lines); `shape-outside: inset(... round ...)` parses (`shape-inset`); `aspect-ratio` works in flex, grid,
  height-only `atom()` floats, content growth, and `auto <ratio>` (`ar-*`, `ar-grid`);
  `cqw`/`cqh`/`cqi`/`cqb`/`cqmin`/`cqmax` units resolve against `size` vs `inline-size` containers with 5-pass
  stabilization and float tolerance (`cq`, `cq-min`, `cq-nest`, `cq-named-nest`, `cq-layer`).
- **Backgrounds, `content`, and markers:** `viewBox`-only SVG backgrounds use default-object-size `contain` scaling
  (`bg-svgcover`); mixed text + image `content` (`content`, `content2`) and `list-style: inside <image>` (`marker`);
  outside `::marker` height pushes the item baseline down and SVG markers scale to `0.625em` (`marker`, down from
  2544 px to 320 px); SVG backgrounds (`bg-svg`).
- **`::first-line`, `initial-letter`, and font stretch:** full line-1 shaping, line-height, `text-transform`,
  `letter-spacing`, `word-spacing`, `font-weight`, `text-decoration`, `var(...)`, and `div::first-line` propagation
  (`fl`, `fl-size`, `fl-lh`, `fl-upper`, `fl-space`, `fl-wspace`, `fl-bold`, `fl-color`, `fl-nested`,
  `fl-indent`, `fl-just`, `vfl`, `fl-vars` 18 px); `initial-letter` uses actual `FontUnit::Line` height and vertical
  CJK em ratio (`il-v` 3332 → 1367 px / 1 word, `il-2` 610 → 183 px, `il-25` 1567 → 969 px, `il-3`/`il-drop`
  2457 → 1623 px, `il-32` 1944 → 1311 px, `il-raise` 1433 → 994 px), shifts line 1 down instead of negative
  `margin-top`, clears inherited `text-indent` on `::first-letter`, and consumes `text-indent` once it moves an
  `initial-letter` float (`drop-ind` 0 px; Chrome 147 double-indents `il-ind` by `2em`); static `font-stretch` families
  (`ff-stretch` 0 px).
- **Individual transforms, gradients, list styles, and effects:** `translate`, `rotate`, and `scale` (fixing the silent
  drop of `translate`; `tr-indiv` 0/0); `radial-gradient`, `conic-gradient` (rotated via `paint_transform` to avoid
  `vello_cpu`'s 0/2π seam clamp), `repeating-linear-gradient`, `repeating-radial-gradient`, `repeating-conic-gradient`,
  and gradients behind vertical text (`grad-radial` 0/0, `grad-conic` 0/0, `grad-vert` 0/0); `list-style-type: "<string>"`
  and `arabic-indic`, `persian`, `hebrew`, `armenian`, `georgian`, `cjk-ideographic`, `disclosure-*` counters
  (`list-extra` 0 px); `clip-path` (`circle`, `ellipse`, `inset`, `polygon`), all 16 `mix-blend-mode` values, and
  `filter` (`blur`, `drop-shadow`, `opacity`) (`fx-clip` 0/0, `fx-blend` 0/0, `fx-filter` 7 px).
- **RTL and bidi:** `direction` / `unicode-bidi` CSS properties, HTML `dir="ltr"|"rtl"|"auto"`, `<bdi>` (`isolate`),
  `<bdo>` (`bidi-override` / `isolate-override`), `harfrust` RTL shaping with Arabic joining/harakat, Hebrew niqqud,
  bracket mirroring, `<br>` preserving open overrides, UAX #9 Rule L1/L2 visual line reordering, logical properties
  flipped in RTL, `text-align` / `text-indent` / `::first-line` backgrounds anchored on the right, wrapped inline
  start/end edges flipped per element direction, logical word text order in `Piece::Text::words`, outside/inside list
  markers, RTL `table` column reversal, RTL `flex`/`grid` via `taffy`, logical `float`/`clear`
  (`inline-start`/`inline-end`, with `initial-letter` defaulting to `inline-start`), `box-decoration-break: clone` edge
  accounting in bidi lines, and `white-space: pre-wrap` hanging spaces in RTL. Of 32 RTL/bidi pages, **26** match
  Chrome 147 at `0 px / 0 words` (`rtl-ar`, `rtl-he`, `rtl-mixed`, `ltr-mixed`, `rtl-parens`, `rtl-bdo`, `rtl-bdi`,
  `rtl-auto`, `rtl-wrap`, `rtl-align`, `rtl-logical`, `rtl-inline`, `rtl-wrap-span`, `rtl-flex`, `rtl-br`,
  `rtl-float`, `rtl-nest`, `rtl-justify`, `rtl-table`, `rtl-clone`, `rtl-prewrap`, `rtl-embed-iso`,
  `rtl-table-colspan`, `rtl-inline-split`, plus `rtl-ol-out`, `rtl-harakat`, `rtl-join-span`, `rtl-punct-num`, and
  `rtl-dropcap` at `0 px`).
- **Text, inlines, and chrome:** `box-decoration-break: clone` reserves leading/trailing edges and wrap width (`clone`,
  `vclone`); `position: relative` and `vertical-align` shift open multi-line inline backgrounds (`breaks/relative`);
  wrapped inline backgrounds slice horizontally across lines (`bg-inline` 17 px / 0 words); `position: relative` inline
  boxes act as containing blocks for `position: absolute` children (`rel-abs` 0/0, `rel-abs2` 0/0, `rel-inline`
  359 px); split-inline `position: relative` offsets inner blocks (`bi2` 2 px / 0 words); block-inside-inline keeps
  sibling text on the same line (`bi`, `bi-bg`, `bi-before`, `bi-plain`); `border-radius` on images with padding clips
  at the image (`rad-img`); `outline: auto` draws a 2 px rounded focus ring straddling the box edge (`ol-auto` 0/0),
  and inline `outline` (`ol-inline`, `ol-nested`); `<details><summary>` draws a path disclosure triangle (`details`
  1454 → 934 px); `drop-fl` keeps `::first-letter` blue under `::first-line { color: red }` (0 px); `pwid` disables
  `text-spacing-trim` (`ff-ja` 0/0); `petite-caps` / `all-petite-caps` fall back to `smcp` / `c2sc` (`ff-petite`
  1412 → 285 px); `paint-order: stroke fill` (`stroke`); `background-attachment: fixed` (`bgfix`); `font-size-adjust`
  metrics and `from-font` (`ff-adjust`); `font-variant` multi-keyword shorthand (`ff-short`, `ff-combo`); Skia `wght`
  axis scale guard (`ff-var`).

#### still open

| what | pages |
| --- | --- |
| `initial-letter` `il-ind` (Chrome 147 double-indents `T` by `2em` while ours indents by `1em` per CSS Inline 3 §2.5), ~0.7 px cap-height/width difference on `il-*`, and `il-v` bounding box (`縦` only). | `il-*`, `il-v` |
| Small-caps height/width differences (`fl2`, `fl-caps`, `ff-petite` 285 px, `ff-allsmall` 853 px). | `fl2`, `fl-caps`, `ff-petite`, `ff-allsmall` |
| Ruby vertical headroom differs from Chrome 147 by ~6 px on `line-height: normal` paragraphs (`ru-*`, kept as-is to preserve the 99.7% real-novel match), `ru-v` obeys `ruby-overhang: none` while Chrome 147 ignores it (wrapping `字` to column 2), `ruby-position: inter-character` is unsupported in Chrome 147, and `ruby-merge` does not visually merge yet. | `ru-*`, `ru-v` |
| `text-spacing-trim` differs where Chrome lacks full CSS Text 4 support (`trim-start`, `trim-both`, `space-first`). | `tr-*`, `trim-*` |
| `rel-inline` is off by +8.9 px (Chrome 147 anchors `right: 0` to `b`'s unshifted line-1 end instead of its `left: 10px`-shifted padding box), `sh-inline` has a 260 px shadow difference, and `marker` (`four`) is off by +1.0 px. | `rel-inline`, `sh-inline`, `marker` |
| A `drop-shadow()` on a part of a text that has more than one line is over the line before, as each line is drawn on its own. | `in-lines` |
| A background that goes on from one column to the next starts the height of the upper border too late in Chrome. | `col-box` |
| A text that is too short for both `orphans` and `widows` is cut in columns, as in Chrome, but not at the end of a page. | |
| `…` in vertical text is in the middle of the line, where Chrome has it more to the left. | `ell-vert` |
| A box in the middle can be half a pixel off, as Chrome starts boxes at whole pixels. | `dialog` |
| The marker of `list-style: inside` with `disclosure-*` is a letter of the font, which is smaller. | |
| `box-shadow` clipping across cut edges on page breaks (`shadow`, `vertical-novel`). | `shadow`, `vertical-novel` |
| `rtl-first-line` background height differs by 1–2 device px (< 0.7 CSS px) on Geeza Pro (`x` bounds match identically), `rtl-list` outside bullet is ~0.96 CSS px off, `rtl-underline` has 12 px diff, and `rtl-harakat` / `rtl-ol-out` report `+4.0` / `+1.0` vertical box offsets at 0 diff px. | `rtl-first-line`, `rtl-list`, `rtl-underline`, `rtl-harakat`, `rtl-ol-out` |
| `<details>` default `"Details"` label (intentionally omitted per `closed_details_hides_its_content`), `balance` (751 px; UA-defined), `shape-inset` (490 px), and `wm-table` (vertical `display: table-cell` still refused per `a_page_says_what_it_cannot_draw`). | `details`, `balance`, `shape-inset`, `wm-table` |

## open questions

- Are there other fixed books with text? Only one of the ten has some.

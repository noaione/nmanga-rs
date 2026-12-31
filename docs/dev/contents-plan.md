# contents page plan

Fill in the chapters of a book from its contents page: the number, the title and the first page of each.
The parser, the OCR crate and the window part are built.

## how it fits together

```text
page image -> detector -> tilted boxes -> reader -> lines -> parser -> entries -> the user checks -> book
```

| piece | where | what it does |
| --- | --- | --- |
| detector and reader | `nmanga-ocr`, a new crate | an image in, lines of text out |
| parser | `nmanga-core::contents` | lines in, entries out, without a model |
| text on the large page | Book tab of `nmanga-gui` | writes `chapters` of the volume |

The detector and reader are in `crates/nmanga-ocr`. The parser and its text cleaning are in
`crates/nmanga-core/src/contents.rs`. The window part is in `crates/nmanga-gui/src/book/text.rs`,
`book.rs` and `pages.rs`.

Only two types go between them:

```rust
struct Line {
    text: String,
    confidence: f32,
    center: [f32; 2],
    size: [f32; 2],
    angle: f32,
}

struct Entry {
    number: Option<Number>,
    title: Option<String>,
    printed: Option<u32>,
    notes: Vec<Note>,
}
```

## models

- The detector is PP-OCRv6 tiny (1.8 MB, Apache-2.0). It is built into the program from
  `crates/nmanga-ocr/models/PP-OCRv6_tiny_det.onnx`.
- The reader is PP-OCRv6 small (21 MB, Apache-2.0). It is a file of its own that the user points to, and
  nmanga does not download it for now. Without it the button says what is missing.
- Both run on the CPU with our own code and `rayon`, plus `matrixmultiply` (MIT/Apache-2.0) for the
  matrix products of the 1x1 convolutions and `MatMul`. Its unsafe SIMD kernels were vetted: it has
  no file or network code, and its only other dependency is the small `rawpointer` crate. Our own
  unsafe code is only the two calls into it in `crates/nmanga-ocr/src/gemm.rs`, with the slice
  lengths checked first. `pemulih-gambar-rt` is not used, as it needs a GPU.
- The official ONNX files are used as they are. Our own ONNX parser takes them, without a new
  dependency. See [reading ONNX](#reading-onnx). It is in `crates/nmanga-ocr/src/onnx.rs` and
  evaluates the 28 kinds of node that the two models use on the CPU with `rayon`.
- The medium models are slower and were no better on 24 pages. The small detector is close to the tiny one
  and has the same structure, so it can replace it by its weights alone.
- The boxes of long lines follow their own angle, and short boxes follow the usual angle of the page.
  Both the detector boxes and the reader crop were checked with the Easy Kana contents page turned 8
  degrees each way: it still read the same 29 entries.

## optimized runtime

- The `Identity` nodes are left out when a model is loaded, and elementwise operators have fast
  paths for scalars and single repeated lines or planes, such as a bias or a layer norm.
- 1x1 convolutions and `MatMul` use `matrixmultiply`, with single-batch work split across output
  columns and batches spread across threads. Larger elementwise and unary work, softmax rows and
  resizing rows run in parallel.
- The reader reads lines of similar width together, up to 4 in one run of the model, padded to the
  widest line of the batch. Four keeps the wide output rows small enough in memory while staying
  fast.
- A line box turned past 45 degrees does not say which way its letters run, so the reader reads it
  both ways up and keeps the surer one. It also takes such a box 1.5 times as long and 0.85 times as
  thin, because the detector clips the ends of sideways lettering such as chapter banners and keeps
  their arrows or borders across the line.
- The five nodes of each GELU (div, erf, add, mul, mul) are fused into one pass, and the last
  linear, its bias and the softmax are fused into `LinearSoftmax`, which does the product, bias and
  softmax per class row without three very wide tensors. A bias that follows a convolution or a
  transposed convolution is put into its bias input. Unary operators such as `Relu`, `Sigmoid`,
  `Erf` and `Softmax` work in place when their input is not needed again.
- `exp`, `erf` and `sigmoid` use a small in-crate approximation instead of the system math
  library, `Pow` with a scalar 2, 3 or 0.5 is a multiply or a square root, `ReduceMean` over the
  last axis or the whole plane of a four dimensional tensor averages each chunk in parallel, and
  a batch of two dimensional convolutions is done as an im2col matrix product. Wide im2col batches
  reuse one buffer and run one batch at a time, to keep the memory down. A broadcast where one
  operand repeats a block, such as a channel gate, copies over contiguous chunks.
- On the Easy Kana contents page, finding the 65 boxes went from about 2.2 seconds to about 0.2
  seconds, and reading its 64 lines from about 16 seconds to about 1.2 seconds, on the development
  machine. The peak memory of the whole page went from about 914 MiB (`time -l` with the RGB page)
  to about 310 MiB; 219 MiB of that is the detector and the page, and the reader adds about 90 MiB.

Settings that worked in the tests:

- The longest side of the page is 1280, and both sides are a multiple of 32. The channels are BGR.
- A pixel is text from 0.2, a box counts from 0.45, and boxes grow by 1.4.
- The reader takes lines that are 48 pixels high.
- A box follows the angle of its line. A short one takes the usual angle of the page. With upright boxes,
  tilted pages cannot be read.

## reading ONNX

An ONNX file is protobuf, and both models use little of it: a list of nodes with their attributes, and tensors
stored as raw little-endian bytes. A test parser of about 60 lines found the same tensors as the `onnx` library
in both files.

- The nodes run in the order of the file, each as one function. The detector has 14 kinds of them, the reader
  25, and both together 28.
- Because the network comes from the file, a larger PP-OCRv6 model needs no new code for its shape, only for a
  kind of node that is not there yet.
- A kind of node, attribute or tensor type that is not known is an error with its name, before anything runs.
  The parser checks tensor lengths and shapes, refuses external data, and reads the last output
  dimension when the model writes it down.
- The file of the reader comes from the user, so every length, offset and shape is checked against
  its size.
- The characters of the reader are in a file next to the model. They are 73 KB and are built into the
  program as `crates/nmanga-ocr/models/ppocrv6_keys.txt`, so that the user only needs the ONNX file.
  There are 18,708 characters, and the 18,710 outputs of the model are checked against them: blank,
  the characters, then space.

A format of our own would need a script, and a place to download the converted reader from.

For development both are in `sandbox/ocr-models`, which git ignores:

| file | from | SHA-256 starts with |
| --- | --- | --- |
| `PP-OCRv6_tiny_det.onnx` | `PaddlePaddle/PP-OCRv6_tiny_det_onnx` on Hugging Face | `193bab7a04fc` |
| `PP-OCRv6_small_rec.onnx` | `PaddlePaddle/PP-OCRv6_small_rec_onnx` on Hugging Face | `5435fd747c9e` |

## parser

Built in `nmanga-core::contents` (`parse`, `clean_text`, `clean_title`), with tests made of lines
without images. It uses the usual angle of the lines as the tilt of the page, joins rows into
entries, pairs page columns, and tries a layout with loose rows below, above, nearest or not attached
to a label. The layout with the most labelled entries with a page number, the numbers going up and
the fewest lines left over is kept.

1. Turn all lines back by the tilt of the page. Leave out lines that are not sure, only one letter, or
   the page title `Contents`; a page line such as `PAGE 005` is a page and not a label.
2. Find the entries. The label is a word that repeats with different numbers, such as Chapter, Day, Shift,
   Verse, Lesson or episode. Bonus, Prologue and `第58話` are known. A line with only a page number can be an
   entry too. Other known labels are Act, Part, Stage, Case, File, Arc, Route, Round, Mission, Quest,
   Level, Rank, Phase, Movement, Track, Issue, Section, Trial, Task, Episode, Ch, Chap and Incident.
   Interlude, Epilogue, Epilog, Extra, Omake, Special, Gaiden and Intermission are extras like Bonus;
   Side Story, Short Story, Special Story, Bonus Story, Extra Story, Bonus Manga, Extra Manga and
   Bonus/Extra/Special Chapter are known as two-word labels, and take the second word as the title
   only when it is not part of the heading. Any other word that repeats with different numbers
   becomes a label too. A missing number on the line below a label, as in a Shift box, belongs to it.
3. Try a few layouts, with the title and the page number beside, below or above the label. Keep the one where
   most entries have one page number, the numbers go up, and few lines are left over. Lines far apart on a
   row are split into columns side by side, and a page number far to the right stays with its title. A page
   with sideways headings also tries a column layout, where each heading heads the lines below it and the
   page numbers share a row further down, leaving out anything above the headings or below the numbers.
4. Sort by the page number, which also handles columns that are read from right to left.

## what goes into the book

### number

- A printed number stays as it is, also `61.5`.
- An extra takes the next free `.5`, `.6` after the chapter before it. "Bonus 1" after 46 is `46.5`, which
  names show as `046x1`. Interlude, Epilogue and the other extra words do the same; a label with no other
  text uses its word, such as `Bonus` or `Interlude`, as the title.
- A Prologue or Prelude is `0`. If there is a chapter 0 already, or the volume starts with a later chapter, it
  is an extra.
- `O` and `l` are read as digits, but only inside of numbers.
- A missing number is filled in if the ones around it leave one choice, and is marked.

### title

- The lines of a long title are joined, and the text is [cleaned up](#cleaning-up-text).
- Without a title it stays empty. "Bonus" is the title if nothing else is printed.

### first page

- The first entry always starts on page 0, so that the cover and the pages after it belong to it.
- The others start on their printed page plus a shift, which is 0 at first. Changing one start can move those
  after it.
- Without a printed page it stays empty, and "Start on the selected page" fills it.
- A page number that does not go up is marked and never changed silently.

### what is skipped

An afterword, author's or translation notes, credits, a copyright page and the like are no chapters. They get no
row, and their pages stay with the chapter before them. A line below the table names what was skipped.
The parser knows afterword, author's notes, translation notes, translator's notes, credits, copyright,
acknowledgements and about the author/creator, and leaves those rows out.

### in the table of the window

The first entry starts on page 0, and the others on their printed page. Changing a start moves those
after it by the same shift. A missing page stays empty and the row menu fills it from the selected
page. The rows that are ticked go into `chapters`; the page is named `ToC` if it has no name yet, and
Undo takes both back. What is unsure is marked below the row, and the skipped headings are named
below the table.

## cleaning up text

This is for text that was read from a page, also when it goes into a field by a click. What the user types or has
in a book is never changed.

| what | becomes | example |
| --- | --- | --- |
| curly quotes, primes and backticks | straight quotes | `Don’t` is `Don't` |
| the hyphens and minus of Unicode | `-` | |
| `…`, and two or more dots | `...` | `Senpai…?` is `Senpai...?` |
| dots that lead to the page number | nothing | `Easy Kana · · ·` is `Easy Kana` |
| one full stop at the end | nothing | |
| wide letters and digits | normal ones | `第５８話` is `第58話` |
| wide punctuation in a title without Japanese or Chinese | normal ones | `Ｗｈａｔ？` is `What?` |
| the kanji `一` right after katakana | `ー` | `モ一ド` is `モード` |
| more than one space, or one before `!?,;:` | one, or none | |
| a title in capitals | title case | `PRELUDE TO WAR` is `Prelude to War` |
| a title where each word has a capital | small words without one | `Went To Find` is `Went to Find` |

- Kept as they are: accents, `「」`, long dashes, and circled digits in a title. In a chapter number, `②` is 2.
- Leading dots often touch the last word. If other rows of the page have such dots, all dots at the end go.
- Small words are a, an, the, and, but, or, nor, for, of, to, in, on, at, by and as. They keep their capital at
  the start, at the end, and after `:`, `.`, `!` or `?`. A title that has some in lower case already is left alone.
- Title case loses names in capitals, such as NASA, so a title that was in capitals is marked.
- Characters that a file system refuses are not touched here. `secure_filename` does that when files are named.

The first titles of 12 test pages came out as the maintainer named them.

## in the window

The large page of the Book tab is the place to tag and to read text. There is no separate reader. It
already has the buttons above it, the chapters next to it, and the arrow keys. Three things are added.

### zoom

- `Z` or a button changes between the whole page and its real size. Scrolling or dragging moves a zoomed page.
- Manual split has the same view, so it gets this too.

### keys for the tags

They do what the buttons do, for the pages that are selected, and only while no field is typed into.
The Color pages part was removed from the Book tab, since the color model looks at the pages itself.

| key | does |
| --- | --- |
| `C` | starts a chapter |
| `S` | spread, or not any more |

### text

1. "Read text" finds the lines on the page and draws their boxes over it.
2. A click on a box puts its text into the field that was typed into last, such as the title of a chapter. This
   works on any page, also on the title page of a chapter.
3. If the lines look like a contents page, "Fill in chapters" shows a table in place of the chapters, with a
   tick, the number, the title and the first page of each entry. What is unsure is marked, and a click on a box
   corrects it in the same way.
4. A drag over the page reads only the lines inside, for pages with other text.
5. "Use these" replaces the chapters of the volume, and names the page `ToC` if it has no name yet. "Undo" takes
   both back.

### in the code

- `PageGrid::large` in `pages.rs` gets the zoom, and says where the page is on the screen, so that the Book tab
  can draw boxes over it.
- `book/text.rs` is new. It has the lines of the page, the thread that reads them, and the table.
- The text is read from the page in its full size, not from the image on the screen.
- A click on a box takes the focus from the field, so the field has to be remembered before that.

## order of work

1. Built: the parser, with tests of lines without images and the first titles of the 12 test pages.
2. Built: the ONNX parser and the detector, checked against `onnxruntime` outside of the repository.
3. Built: the text reader, checked the same way and on the Easy Kana contents page.
4. Built: the text on the page, the boxes, the contents table and the reader model setting. The
   reader path lives in the window state (`gui.json`), not the shared config. The settings view loads
   the model once when the path changes and shares it with the reading threads.

The zoom and the keys are built in `PageGrid::large` and the Book tab, and the optimized runtime is
built; see [optimized runtime](#optimized-runtime).

## known weak spots

- Page numbers are read worst. Single digits and old-style numerals get lost or cut. On the Easy Kana
  page, page 107 was read as 10 and was marked as not going up.
- Numbers in colored circles can be missed.
- The detector finds connected text regions and fits a turned box with the principal axis. A short box
  follows the angle of the page.

## not for now

- Two pages next to each other, comparing versions, levels or anything else that changes or checks an image
- Finding the contents page without the user
- Vertical text and Korean
- PDF and EPUB volumes, as the Book tab does not show their pages
- Downloading the reader

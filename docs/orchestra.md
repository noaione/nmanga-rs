# orchestra

`nmanga orchestra` runs a workflow over manga pages. A workflow is a graph of nodes in a JSON file.
Pages flow along the links, and each node does one thing with them, such as leveling or encoding.
Color and gray pages can take their own branches, and only the last step writes your files.

```text
nmanga orchestra run clean.json --set folder=./v01 --set output=./out
nmanga orchestra validate clean.json --set folder=./v01 --set output=./out
```

`run` runs a workflow. `validate` checks it and shows its nodes in the order they run, without
reading a page.

| option | what it does |
| --- | --- |
| `--set NAME=VALUE` | gives an input of the file its value, can be repeated |
| `--book FILE` | a [book file](#the-book-file), to run the workflow for each of its volumes |
| `-r`, `--recursive` | runs the workflow for [each folder and archive](#several-folders) inside of the input |
| `-vol`, `--volume` | only runs this volume of the book, such as `2` or `2-3`, can be repeated, for `run` |
| `-t`, `--threads` | how many pages are worked on at once, for `run` |
| `-f`, `--force` | lets `run` save into a folder that has files or over an archive that exists |

## clean a folder

Denoise everything, level the gray pages, save the color pages as JPEG, then optimize both.

```json
{
  "version": 1,
  "name": "clean a folder",
  "inputs": {
    "folder": { "type": "folder" },
    "color_model": { "type": "file" },
    "model": { "type": "file" },
    "output": { "type": "folder" }
  },
  "nodes": {
    "load": { "type": "load_folder", "params": { "path": "$folder" } },
    "denoise": { "type": "infer", "from": "load", "params": { "model": "$model" } },
    "detect": { "type": "detect_color", "from": "denoise", "params": { "color_model": "$color_model" } },
    "jpeg": { "type": "encode_jpeg", "from": "detect.color", "params": { "quality": 95 } },
    "level": { "type": "autolevel", "from": "detect.gray" },
    "png": { "type": "encode_png", "from": "level" },
    "join": { "type": "join", "from": ["png", "jpeg"] },
    "optimize": { "type": "optimize", "from": "join" },
    "save": { "type": "save_folder", "from": "optimize", "params": { "path": "$output" } }
  }
}
```

```text
load > denoise > detect - color > jpeg --------- join > optimize > save
                        \ gray  > level > png --/
```

```text
nmanga orchestra run clean.json --set folder=./v01 --set color_model=./x.mclrpack \
  --set model=./x.ummodel --set output=./out
```

`infer` needs a build of nmanga with a GPU backend. Without it, take `denoise` out and let `detect`
read from `load`.

## color pages on their own

Copy the color pages into one folder and the others into another. Nothing is encoded again.

```json
{
  "version": 1,
  "inputs": {
    "folder": { "type": "folder" },
    "color_model": { "type": "file" },
    "color": { "type": "folder" },
    "gray": { "type": "folder" }
  },
  "nodes": {
    "load": { "type": "load_folder", "params": { "path": "$folder" } },
    "detect": { "type": "detect_color", "from": "load", "params": { "color_model": "$color_model" } },
    "color": { "type": "save_folder", "from": "detect.color", "params": { "path": "$color" } },
    "gray": { "type": "save_folder", "from": "detect.gray", "params": { "path": "$gray" } }
  }
}
```

## cover, color and gray

`select` takes the cover off first, so that `detect_color` only sees the other pages. Every page
ends up in one folder, under its own name.

```json
{
  "version": 1,
  "inputs": {
    "folder": { "type": "folder" },
    "color_model": { "type": "file" },
    "cover": { "type": "text" },
    "output": { "type": "folder" }
  },
  "nodes": {
    "load": { "type": "load_folder", "params": { "path": "$folder" } },
    "cover": { "type": "select", "from": "load", "params": { "pages": "$cover" } },
    "detect": { "type": "detect_color", "from": "cover.rest", "params": { "color_model": "$color_model" } },
    "best": { "type": "join", "from": ["cover.match", "detect.color"] },
    "jxl": { "type": "encode_jxl", "from": "best", "params": { "distance": 0.5, "effort": 7 } },
    "small": { "type": "posterize", "from": "detect.gray" },
    "png": { "type": "encode_png", "from": "small" },
    "join": { "type": "join", "from": ["jxl", "png"] },
    "save": { "type": "save_folder", "from": "join", "params": { "path": "$output" } }
  }
}
```

```text
nmanga orchestra run cover.json --set folder=./v01 --set color_model=./x.mclrpack \
  --set cover=1 --set output=./out
```

## denoise a volume

Number the pages, join the spreads that are found, denoise everything, level the gray pages and save the
color pages as JPEG at quality 100. A gray page without a usable black gets the one that most pages
share.

```json
{
  "version": 1,
  "name": "denoise a volume",
  "inputs": {
    "folder": { "type": "folder" },
    "color_model": { "type": "file" },
    "model": { "type": "file" },
    "output": { "type": "folder" }
  },
  "nodes": {
    "load": { "type": "load_folder", "params": { "path": "$folder" } },
    "number": { "type": "shiftname", "from": "load" },
    "spreads": {
      "type": "join_spreads",
      "from": "number",
      "params": { "detect": true, "reverse": true }
    },
    "detect": { "type": "detect_color", "from": "spreads", "params": { "color_model": "$color_model" } },
    "denoise_color": { "type": "infer", "from": "detect.color", "params": { "model": "$model" } },
    "denoise_gray": { "type": "infer", "from": "detect.gray", "params": { "model": "$model" } },
    "jpeg": { "type": "encode_jpeg", "from": "denoise_color", "params": { "quality": 100 } },
    "level": { "type": "autolevel", "from": "denoise_gray" },
    "png": { "type": "encode_png", "from": "level" },
    "join": { "type": "join", "from": ["png", "jpeg"] },
    "save": { "type": "save_folder", "from": "join", "params": { "path": "$output" } }
  }
}
```

```text
nmanga orchestra run denoise.json --set folder=./v01 --set color_model=./x.mclrpack \
  --set model=./x.ummodel --set output=./out
```

Both `infer` nodes use the same model, so it is only opened once.

## a PDF or EPUB

`load_pdf` and `load_epub` read a book as it is, so its pages do not have to be exported first. This draws
the pages of a PDF, saves the color ones as JPEG and gives the gray ones only the shades they need:

```json
{
  "version": 1,
  "name": "a PDF",
  "inputs": {
    "pdf": { "type": "file" },
    "color_model": { "type": "file" },
    "output": { "type": "folder" }
  },
  "nodes": {
    "load": { "type": "load_pdf", "params": { "path": "$pdf", "color_model": "$color_model" } },
    "detect": { "type": "detect_color", "from": "load", "params": { "color_model": "$color_model" } },
    "jpeg": { "type": "encode_jpeg", "from": "detect.color", "params": { "quality": 95 } },
    "shades": { "type": "posterize", "from": "detect.gray", "params": { "bits": "auto" } },
    "png": { "type": "encode_png", "from": "shades" },
    "join": { "type": "join", "from": ["png", "jpeg"] },
    "optimize": { "type": "optimize", "from": "join" },
    "save": { "type": "save_folder", "from": "optimize", "params": { "path": "$output" } }
  }
}
```

```text
nmanga orchestra run pdf.json --set pdf=./v01.pdf --set color_model=./x.mclrpack --set output=./out
```

- `load_pdf` has the options of [`pdf render`](commands.md#pages-of-a-pdf). Its pages are not optimized
  and keep all of their shades, as `optimize` and `posterize` do that. Without another node that writes
  them, the files are large.
- `load_epub` has two modes. `extract`, the default, takes the images as `epub extract` does. `render`
  draws the pages as `epub render --engine browser` does, and needs the size for those that do not give
  one. The other options of it are only for that mode.

```text
"load": { "type": "load_epub", "params": { "path": "$epub" } }
"load": { "type": "load_epub", "params": { "path": "$epub", "mode": "render", "default_w": 1440, "default_h": 2048 } }
```

- `render` needs a build with `epub-render` and [a browser](setup.md#rendering-epub-pages). It takes the
  EPUB file, which does not have to be unpacked.
- A page that cannot be read or drawn stops the run. Pages of an EPUB with text and no image are left out
  by `extract`, with a warning.

## a whole release

Join the spreads, level the gray pages, name everything as `releases` does, then optimize, tag and
pack each volume of a book into a CBZ.

```json
{
  "version": 1,
  "name": "release",
  "inputs": { "color_model": { "type": "file" }, "output": { "type": "folder" } },
  "nodes": {
    "load": { "type": "load_folder" },
    "spreads": { "type": "join_spreads", "from": "load", "params": { "reverse": true } },
    "detect": { "type": "detect_color", "from": "spreads", "params": { "color_model": "$color_model" } },
    "jpeg": { "type": "encode_jpeg", "from": "detect.color", "params": { "quality": 95 } },
    "level": { "type": "autolevel", "from": "detect.gray" },
    "png": { "type": "encode_png", "from": "level" },
    "join": { "type": "join", "from": ["png", "jpeg"] },
    "rename": { "type": "rename", "from": "join" },
    "optimize": { "type": "optimize", "from": "rename" },
    "tag": { "type": "tag", "from": "optimize" },
    "pack": { "type": "save_archive", "from": "tag", "params": { "path": "$output" } }
  }
}
```

```text
nmanga orchestra run release.json --book book.json --set color_model=./x.mclrpack \
  --set output=./release
nmanga orchestra run release.json --book book.json --set color_model=./x.mclrpack \
  --set output=./release -vol 2-3
```

`optimize` comes before `tag`, as it removes some of the tags. You get a warning the other way
around.

## the book file

A book holds what only you know about each volume. It is a JSON file of its own, given with
`--book`, so that one workflow serves every series.

```json
{
  "title": "Some Manga",
  "publisher": "Some Publisher",
  "volumes": [
    {
      "number": 1,
      "folder": "v01",
      "year": 2024,
      "chapters": [
        { "number": 1, "title": "The Beginning", "start": 0 },
        { "number": 2, "title": "The Second One", "start": 59 },
        { "number": 2.5, "start": 101 }
      ],
      "spreads": [[4, 5]],
      "color_pages": [0, 1],
      "page_names": { "Cover": [0], "ToC": [3] }
    },
    {
      "number": [2, 3],
      "folder": "v02-03",
      "extra": "Omnibus",
      "chapters": [{ "number": 3, "title": "Home", "start": 0 }]
    }
  ]
}
```

Only these have to be there: `title`, `publisher`, `volumes`, the `folder` of a volume, its
`number` unless it is a `oneshot`, and the `number` and `start` of a chapter.

| where | key | what it is | when it is left out |
| --- | --- | --- | --- |
| book | `credit`, `email`, `bracket` | as for `releases` | from the nmanga config |
| volume | `folder` | the pages of the volume, counted from the folder of the book | |
| volume | `number` | such as `1`, or `[1, 2]` for an omnibus | |
| volume | `title` | the title of this volume | the title of the book |
| volume | `year` | the year of the release | this year |
| volume | `publication` | such as `digital` or `scan` | from the nmanga config |
| volume | `quality` | `auto`, `LQ` or `HQ` | `auto`, by the height of each page |
| volume | `revision` | the revision of the release | `1` |
| volume | `extra` | a text for the archive title | nothing |
| volume | `oneshot` | names say `OShot` instead of a volume | `false` |
| volume | `chapters` | the chapters in reading order | none, which `rename` cannot do without |
| volume | `spreads` | lists of pages that follow each other, such as `[4, 5]` | none, or what `join_spreads` has or detects |
| volume | `color_pages` | the pages that are in color | `detect_color` looks at each page |
| volume | `page_names` | names for single pages | none |
| chapter | `number` | such as `1`, `2.5` or `"1.10"` | |
| chapter | `title` | the title of the chapter | the chapter has no title |
| chapter | `start` | its first page | |

- Page numbers are the ones in the file names, such as `p004` or `004`. The pages of a PDF or an EPUB are
  named `i_0004`, which is page 4. If no name has a number, the first page is 1 and the others are counted
  from there. A page keeps its number when its name changes.
- A chapter ends before the next one starts, and the last one at the end of the volume.
- `"spreads": []` says that a volume has none. Left out, `join_spreads` takes those of its own `spreads`,
  detects them, or warns that it joined nothing.
- `1.10` comes after `1.9` and is not `1.1`, as everywhere in nmanga. It can also be written as a
  text, `"1.10"`.

The book is checked together with the workflow, and all mistakes in both are listed at once, each
with its place, such as `volume 2, chapter 3`.

With a book the whole workflow runs once for each volume:

- The nodes that load read the `folder` of the volume if they have no `path`. It may name an archive for
  `load_archive`, a PDF for `load_pdf` and an EPUB for `load_epub`.
- `save_folder` saves into a folder of the same name below its `path`, without the extension if the
  volume is an archive.
- A volume is saved when it is done. If a later one fails or is stopped, those before it stay, and
  you are told which ones they are. The ones after it are not started.
- A volume that is saved already is not done again, and you are told which ones those are. So the same command
  goes on after a stop. That only looks at whether the targets are there, so use `-f` after a change of the
  workflow.
- The targets of all volumes are checked before the first one starts. If a volume has files in only some of
  its targets, none starts, as it cannot be told whether that one is done.

`rename`, `tag`, and `save_archive` without a `name`, need a book. So does `join_spreads` without
`detect` or `spreads`.

## several folders

`--recursive`, or `-r`, runs the workflow once for each volume inside of the folder that `load_folder`
reads. That is each folder with images, and each `.cbz`, `.cbr` and `.cb7`. It needs no book:

```sh
nmanga orchestra run clean.json -r --set folder=./volumes --set color_model=./x.mclrpack \
  --set model=./x.ummodel --set output=./out
```

- `./volumes/v01` is saved into `./out/v01`, as is `./volumes/v01.cbz`, and the next one after that. With
  both of them the workflow does not start. `save_archive` puts its archive
  into such a folder too, and needs a `name`.
- Images next to the folders are left out, and so are other files such as a PDF or an EPUB, and whatever is
  in a folder inside of the folders.
- A target that is one of the folders is not run, and neither are the `.nmanga-….tmp` folders of a run.
- The workflow needs one `load_folder`, and no other node that loads. `-r` cannot be used with `--book`.
- Each volume is saved when it is done, and one that is saved already is left out, as with a book.
- `autolevel` looks for the black of each one.

## the file

- `version` is `1`.
- `name` is shown when the workflow runs. It can be left out.
- `inputs` are the values that are given with `--set`, each with a `type`: `folder`, `file` or
  `text`. Every input needs a value.
- `nodes` has the nodes by their names, which cannot have a `.`.
- `layout` is ignored. It is where an editor may keep node positions.

A node has a `type`, its `params`, and `from`, which names the node its pages come from. A parameter
takes the value of an input with `$name`. There are no other expressions. Relative paths in the file
count from the folder of the file, and those in `--set` from the current folder.

All mistakes in a file are listed together, before any page is read.

## links

A link carries `files`, which are encoded, or `images`, which are decoded. A node that takes images
also takes files, and decodes them. Getting files from images needs an encode node, because the
format is your choice. `detect_color`, `select` and `join` pass on what they got.

A node that answers a question has an output for each answer, such as `detect.color` and
`detect.gray`. Each page leaves through one of them. Pages of an output that no node reads are not
saved, and you get a warning.

Several nodes can read one output. A `join` takes each page once, so a page that reaches it twice
is an error.

## names, order and saving

- A folder or an archive is read in natural order, so `p2` comes before `p10`. `select` counts pages
  from 1 in that order.
- Only the images right in a folder are read, not those in folders inside of it. An archive is read with
  all of its folders.
- A page keeps its name. An encode node changes the extension, and `rename` the rest. A page in no
  chapter keeps its name, with a warning.
- A joined spread is named as `spreads join` names it, such as `p004-005`, and takes the place of
  its first page.
- A page that no node changed is saved as the file it was, with its time.
- Two pages with the same name in one folder stop the run, also if only the case differs.
- Pages wait in temporary folders next to the target, and are moved in when the whole run has
  worked. A failed or cancelled run, also with Ctrl+C, leaves your folders as they were.
- `save_folder` refuses a folder that has files, and `save_archive` an archive that exists. With `-r` or a
  book, the volumes [that are done](#the-book-file) are left out instead.
- With `-f`, `save_folder` replaces the files of the same name and leaves the others alone.
- With `-f`, `save_archive` replaces the archive. The pages are in the order of their names, and the email
  goes into the comment, as for `pack`.
- It cannot save into a folder that the workflow reads.
- A page that fails stops the run.
- `confirm` asks once all pages before it are done, and once for each volume of a book. A no stops
  the run as Ctrl+C does. So does a run without a terminal to ask on.

## finding spreads

With `detect`, `join_spreads` compares the edges of pages that follow each other, and tells which spreads it
found with their scores. Look at them before you trust them:

| what is wrong | what helps |
| --- | --- |
| a spread was found that is none | put one of its pages into `skip`, or make the limit stricter that its scores are closest to |
| a spread was missed | put it into `spreads`, or loosen the limits, `max_distinct` first |
| many are wrong, or all were missed | turn `reverse` on or off, as it decides which edges are compared. Manga usually needs it, but some PDFs have the left half of a spread first |
| some have the left half first, and others the right one | `both_orders` |

- With fewer than 18 pages there is too little to compare a spread with. It then has to have a seam ratio of 2 or
  less, a correlation of 0.5 and a coverage of 20%, also if the limits are looser than that.
- `spreads`, `skip` and the limits do nothing for a volume that lists its `spreads` in the book.

## speed and memory

A worker takes one page and carries it as far through the graph as it can, so `-t` is also about how many
pages are in memory. What other nodes wait for comes first: if the color pages go to `infer` and the gray
ones to `posterize`, all pages go through `detect_color` before the first gray one goes on. Until then the
gray ones wait as files in a temporary folder.

`infer` has two workers of its own, which `-t` does not count. The GPU starts with the first page that gets
there, and works while the other nodes do. The pages that come out of it go before those that wait as files.

`autolevel` needs the blacks of all pages before it can level one. Its pages wait as files too, and are
leveled once all of them are measured. With `no_book_peak_fallback` each page is leveled on its own, so
nothing waits.

`join_spreads`, `shiftname` and `confirm` also wait for all pages, which wait the same way. `confirm` only
asks once nothing else is left to do before the answer. `load_archive` and `load_epub` put all of their
pages there first. The pages of a PDF are drawn one by one as the workers get to them.

They are in a folder named `.nmanga-waiting-….tmp` next to the first target, so they are on the same disk
as what you save. Pages that a save node has taken are next to its target in `.nmanga-….tmp`, and are
moved into the target at the end. These folders are removed when the run ends or is stopped. In the
`denoise.json` above, color pages are soon in the second one, and gray ones stay in the first until
`level` has all of them.

While it runs, each node has a line. It is yellow while the node works, blue while it waits for
pages and green when it is done. It has the count of its own pages and the time that it worked. That
time stands still while there is no page for it, such as for `save` between the color pages and the
gray ones. The speed is there after a moment, and the time left once all of its pages have arrived.
A node that waits for all pages has no bar until they are there, and only counts them. For `level`
that is while it measures the black of each page, and its bar starts when it levels them. The count
has no end as long as nobody knows how many pages will come, such as for `jpeg` before `detect` has
seen all of them:

```text
  ✓ load           168 pages                                                             0s
  ✓ detect         4 color · 164 gray                         1422 MPx/s   308 img/s  532.8ms
  ✓ denoise_color  4 pages                                     1.5 MPx/s   0.3 img/s    12.3s
  ⠸ denoise_gray   ━━━╸───────────────  19%  32/164 · 0:01:32 · eta 0:06:19 · 1.6 MPx/s · 0.3 img/s
  · level          waits for all pages, 32/164 here
  · png
```

In a terminal that is too low for all of them, those that are done, wait or did not start are left out. All of
them are there at the end, and their times show which node is slow. With a book the numbers start again
for each volume, and are added up at the end.

If the run fails or you cancel it with Ctrl+C, the lines stay too, and the nodes that were not done are
red. The page that is on the GPU is finished first, which takes a moment.

`MPx/s` is how many million pixels a node works through in a second. It is there for the nodes that work
on the pixels, and can be compared between books with other page sizes, which `img/s` cannot. The pixels
are those of the page as it comes to the node, so also before a model makes it larger. For both speeds
the time is that in which the node had a page to work on. For `infer` it is only the time on the GPU,
without opening the model or waiting for another `infer`. Speeds are left out below a tenth of a second.

The time at the end is the part of the run that a node took, so all of them add up to about the
whole run, whatever `-t` is. Reading a page counts for the first node that looks at its pixels, and
packing an archive for the node that saves it. The time that a page waits for the GPU counts for
`infer`.

`infer` opens the GPU when the first page gets there, once for each model and set of options, and
runs one page at a time on it. It stays open for the next volume.

## what differs from the commands

The nodes call the same code as `autolevel2`, `posterize`, `rescale`, `optimize`, `jpegify`,
`jxlify`, `lookup colorama`, `pdf render`, `epub extract`, `epub render` and `pgrt infer`, so a page comes out the same. A command copies a page
that it does not change. In a workflow, an encode node after it encodes the page again.

`shiftname` numbers the pages that reach it from `start`. A page that was joined before gets one number,
or all of its numbers with `spreads_aware`.
`rename` names pages as `releases` does, `tag` writes what `tag` writes, `join_spreads` joins as
`spreads join` does and `save_archive` packs as `pack` does. A format that cannot be tagged goes on
as it is, with a warning. `join_spreads` decodes every page, so an encode node has to follow it.

PNG holds no CMYK, so a CMYK page that was rescaled cannot wait for `autolevel`, `join_spreads` or
`confirm`.

## nodes

| node | takes | gives | what it does |
| --- | --- | --- | --- |
| `load_folder` | nothing | files | The images of a folder, in natural order |
| `load_archive` | nothing | files | The images of an archive, in natural order |
| `load_pdf` | nothing | files | The pages of a PDF, drawn as `pdf render` does |
| `load_epub` | nothing | files | The images of an EPUB as `epub extract` gives them, or its pages as `epub render` draws them |
| `save_folder` | files | nothing | Puts the pages into a folder when the whole run has worked |
| `save_archive` | files | nothing | Packs the pages into an archive when the whole run has worked |
| `detect_color` | files or images | what came in, from `color` or `gray` | Sends color pages one way and the others another |
| `select` | files or images | what came in, from `match` or `rest` | Splits off pages by number, format or size |
| `join` | several links of one kind | what came in | Puts branches back together |
| `infer` | images | images | Denoises or upscales with a `.ummodel` package, on a GPU |
| `autolevel` | images | images | Stretches shades so that ink is black and paper is white, as `autolevel2` does |
| `rescale` | images | images | Changes the size of pages |
| `posterize` | images | images | Turns pages gray with a few shades |
| `optimize` | files | files | Makes PNG and JPEG files smaller |
| `level` | images | images | Stretches the shades between the black and white that are given |
| `join_spreads` | images | images | Joins the two pages of each spread into one |
| `confirm` | files or images | what came in | Waits for all pages before it, and asks whether to go on |
| `shiftname` | files or images | what came in | Numbers pages again in their order, as `shiftname` does |
| `rename` | files or images | what came in | Names pages as `releases` does, from the book and the page numbers they have |
| `tag` | files | files | Writes the archive title of the book and the email into pages |
| `encode_png` | images | files | Encodes pages as PNG |
| `encode_jpeg` | images | files | Encodes pages as JPEG |
| `encode_jxl` | images | files | Encodes pages as JPEG XL |

## parameters

| node | parameter | takes | default | what it is |
| --- | --- | --- | --- | --- |
| `load_folder` | `path` | a folder | the `folder` of the volume | The folder to read |
| `load_archive` | `path` | a file | the `folder` of the volume | The archive to read |
| `load_pdf` | `path` | a file | the `folder` of the volume | The PDF to read |
| `load_pdf` | `pages` | page numbers |  | The pages to draw, such as `1,3-5,odd`, or all of them |
| `load_pdf` | `max_dpi` | a whole number from 36 to 2400 or `native` |  | The most dots per inch of a page. Without it that is 600, and pages that are only one image keep their size |
| `load_pdf` | `color_dpi` | a whole number from 36 to 2400 |  | The same for pages in color |
| `load_pdf` | `min_coverage` | a number from 0 to 100 | `15.0` | The percentage of a page that its sharpest images have to cover to give it their resolution |
| `load_pdf` | `color_model` | a file |  | The `.mclrpack` model that says which pages are only gray, to draw them as that |
| `load_pdf` | `box` | one of `media`, `bleed`, `trim`, `art` |  | The box to draw, instead of the one that viewers show |
| `load_pdf` | `reverse` | `true` or `false` | `false` | Take the last page as the first one |
| `load_pdf` | `no_fix_black` | `true` or `false` | `false` | Show black ink as the dark gray that it is on paper |
| `load_pdf` | `no_overprint` | `true` or `false` | `false` | Let spot inks hide what is below them |
| `load_pdf` | `no_copy` | `true` or `false` | `false` | Draw a page that is only one JPEG too |
| `load_epub` | `path` | a file | the `folder` of the volume | The EPUB to read |
| `load_epub` | `mode` | one of `extract`, `render` | `extract` | `extract` takes the images as they are. `render` draws pages with text on them in a browser, and the parameters below are only for it |
| `load_epub` | `default_w` | a whole number from 1 to 16384 |  | The width of a page that does not give one, and of a blank one. `render` needs it |
| `load_epub` | `default_h` | a whole number from 1 to 16384 |  | The height of such a page. `render` needs it |
| `load_epub` | `upper_limit` | a whole number from 1 to 255 | `60` | The darkest black of the text that is leveled |
| `load_epub` | `peak_min_pct` | a number from 0 to 100 | `0.25` | The percentage of the pixels that a peak needs to be preferred over the others |
| `load_epub` | `peak_prominence_pct` | a number from 0 to 100 |  | The percentage of the pixels by which such a peak has to stand out from nearby shades |
| `load_epub` | `peak_offset` | a whole number from -100 to 100 | `0` | Added to the black that was found |
| `load_epub` | `no_autolevel` | `true` or `false` | `false` | Leave the text as the browser draws it |
| `save_folder` | `path` | a folder | required | The folder to save into |
| `save_archive` | `path` | a folder | required | The folder to save the archive into |
| `save_archive` | `format` | one of `cbz`, `cb7`, `epub` | `cbz` | The kind of archive |
| `save_archive` | `compression_level` | a whole number from 0 to 9 | `0` | How hard to compress. 0 stores images as they are |
| `save_archive` | `name` | a text | the archive title of the volume | The name of the archive, without the extension |
| `detect_color` | `color_model` | a file | required | The `.mclrpack` model that says what is in color |
| `select` | `pages` | page numbers |  | Page numbers from 1, such as `1,3-5,odd` |
| `select` | `format` | one of `png`, `jpg`, `jpeg`, `jxl`, `webp`, `avif`, `gif`, `bmp`, `tiff`, `tif` |  | The format that the extension names |
| `select` | `min_width` | a whole number from 1 |  | The least width |
| `select` | `max_width` | a whole number from 1 |  | The most width |
| `select` | `min_height` | a whole number from 1 |  | The least height |
| `select` | `max_height` | a whole number from 1 |  | The most height |
| `infer` | `model` | a file | required | The `.ummodel` package to run |
| `infer` | `backend` | one of `auto`, `cuda`, `hip`, `metal`, `vulkan` | `auto` | The GPU backend |
| `infer` | `device` | a whole number from 0 to 2147483647 | `0` | The GPU in that backend |
| `infer` | `batch_size` | a whole number from 1 | `1` | Tiles in one call |
| `infer` | `tile_size` | a whole number from 1 | `512` | The largest tile edge |
| `infer` | `tile_overlap` | a whole number from 0 | `0` | Overlap of two tiles, less than half a tile |
| `infer` | `contrast_stretch` | `true` or `false` | `false` | Stretch the contrast of a page first |
| `infer` | `tta` | `true` or `false` | `false` | Average the 8 flips and rotations of a page |
| `infer` | `background` | one of `black`, `white` | `black` | The color of padding |
| `infer` | `precision` | one of `mixed`, `fp16`, `fp32` | `fp16` | The precision to run at |
| `infer` | `cache_dir` | a folder |  | Where GPU plans and shaders are kept, if not with those of `pgrt infer` |
| `infer` | `no_cache` | `true` or `false` | `false` | Build GPU plans and shaders every time |
| `infer` | `cuda_graph` | `true` or `false` | `true` | Capture the model in a CUDA graph |
| `infer` | `kernel_option` | names with whole numbers |  | Kernel switches, such as `{"fp16_accumulation": 0}` |
| `infer` | `dll_dir` | a folder |  | Another folder to look in for GPU libraries |
| `infer` | `tiling` | one of `fixed`, `variable`, `even`, `fewest-even` | `even` | How a page is cut into tiles |
| `infer` | `overlap_method` | one of `centered`, `linear` | `centered` | How neighboring tiles blend |
| `infer` | `fit_vram` | `true` or `false` | `false` | Raise `tile_size` to 1024 or 768 for pages that fit that in the free VRAM |
| `autolevel` | `upper_limit` | a whole number from 1 to 255 | `64` | How far from black and white to look for peaks |
| `autolevel` | `peak_min_pct` | a number from 0 to 100 | `0.25` | Percentage of pixels that a preferred peak has |
| `autolevel` | `peak_prominence_pct` | a number from 0 to 100 |  | Percentage of pixels by which a peak stands out |
| `autolevel` | `peak_offset` | a whole number from -100 to 100 | `0` | Added to the black that was found |
| `autolevel` | `no_white` | `true` or `false` | `false` | Only look for black |
| `autolevel` | `no_book_peak_fallback` | `true` or `false` | `false` | Level each page only by its own black |
| `autolevel` | `book_peak_tolerance` | a whole number from 0 to 127 | `6` | How far above the book's black a page's black may be |
| `autolevel` | `force_gray` | `true` or `false` | `false` | Turn pages that are not leveled gray too |
| `autolevel` | `keep_colorspace` | `true` or `false` | `false` | Keep the colors of leveled pages |
| `rescale` | `kernel` | a name | required | The rescaling kernel, one of those of `rescale -h` |
| `rescale` | `mode` | one of `exact`, `height`, `width`, `fit`, `multiply` | `fit` | How the new size is found |
| `rescale` | `width` | a whole number from 1 |  | The target width |
| `rescale` | `height` | a whole number from 1 |  | The target height |
| `rescale` | `factor` | a number above 0 |  | The factor for `multiply` |
| `posterize` | `bits` | a whole number from 1 to 8 or `auto` | `4` | Bits that the shades fit in, or `auto` for as many as the shades of each page need |
| `posterize` | `threshold` | a number above 0 | `0.01` | The percentage of the pixels that need to have a shade for `auto` to count it |
| `posterize` | `method` | one of `even`, `lloyd` | `lloyd` | Evenly spaced shades, or the closest to those of the page |
| `posterize` | `use_ssimulacra2` | `true` or `false` | `false` | Leave pages alone that would look too different |
| `posterize` | `ssim_min` | a number from 0 to 100 | `80.0` | The lowest SSIMULACRA2 score that is good enough |
| `posterize` | `check_banding` | `true` or `false` | `false` | Leave pages alone where posterizing would cause banding in smooth areas |
| `posterize` | `max_fc` | a number from 0 to 100 | `1.5` | The highest false-contour percentage allowed in any block |
| `posterize` | `max_smooth_mae` | a number from 0 to 255 | `1.5` | The highest smooth-area mean absolute error (0..=255) allowed in any block |
| `optimize` | `aggressive` | `true` or `false` | `false` | Spend more on PNG, and re-encode a JPEG at quality 97 if smaller |
| `optimize` | `level` | a whole number from 0 to 6 | `1` | The oxipng preset for PNG |
| `level` | `black` | a whole number from 0 to 255 | required | The shade that becomes black |
| `level` | `white` | a whole number from 0 to 255 | `255` | The shade that becomes white |
| `level` | `gamma` | a number above 0 or `auto` | `auto` | The gamma of the shades in between, or `auto` for the one that `autolevel` takes for this `black` |
| `level` | `keep_colorspace` | `true` or `false` | `false` | Keep the colors of the pages |
| `join_spreads` | `detect` | `true` or `false` | `false` | Find the spreads of a volume that lists none |
| `join_spreads` | `reverse` | `true` or `false` | `false` | Put the page with the higher number on the left, as manga has it |
| `join_spreads` | `gap` | a whole number from 0 | `0` | Pixels of white on each side of a seam |
| `join_spreads` | `spreads` | a text |  | Spreads to join for certain in a volume that lists none, such as `4-5,12-13` |
| `join_spreads` | `both_orders` | `true` or `false` | `false` | Let `detect` compare pages in both orders, and join each spread in the one that fits. `reverse` is then only for those that are listed |
| `join_spreads` | `skip` | page numbers |  | Pages that `detect` leaves alone, such as `1,20-23`. The parameters below are for it too |
| `join_spreads` | `max_distinct` | a number above 0 | `0.7` | How well two pages have to fit together compared to all others. Higher finds more, and 1 is no better than another page |
| `join_spreads` | `max_seam_ratio` | a number above 0 | `2.5` | How much the drawing may change at the seam, where 1 is as little as within a page. Higher finds more |
| `join_spreads` | `min_correlation` | a number from 0 to 1 | `0.25` | How alike the details on both sides of the seam have to be. Lower finds more |
| `join_spreads` | `min_coverage` | a number from 0 to 100 | `5.0` | The percentage of the inner edges that has to be drawn on. Lower finds more |
| `join_spreads` | `min_segments` | a whole number from 0 to 12 | `3` | How many of the 12 parts of the seam need details on both sides. Lower finds more |
| `join_spreads` | `min_variation` | a number from 0 to 128 | `6.0` | How much the shades have to change along the seam, so that flat margins do not count. Lower finds more |
| `join_spreads` | `height_tolerance` | a number from 0 to 100 | `2.0` | By which percentage the heights of the two pages may differ |
| `confirm` | `text` | a text | `Continue?` | What to ask |
| `shiftname` | `start` | a whole number from 0 | `0` | The number of the first page |
| `shiftname` | `title` | a text |  | What comes before the number, such as `Some Manga - v01` |
| `shiftname` | `spreads_aware` | `true` or `false` | `false` | Give a wide page the numbers of all pages it covers, such as `p004-005` |
| `encode_png` | `pack_gray` | `true` or `false` | `false` | Pack gray pages with at most 16 shades into 1, 2 or 4 bits |
| `encode_jpeg` | `quality` | a whole number from 1 to 100 | `98` | The quality |
| `encode_jpeg` | `progressive_search` | `true` or `false` | `false` | Search for the smallest progressive scan script |
| `encode_jxl` | `quality` | a whole number from 1 to 100 |  | The quality, instead of a distance |
| `encode_jxl` | `distance` | a number from 0 to 25 | `1.0` | The visual distance, where 0 is lossless |
| `encode_jxl` | `effort` | a whole number from 1 to 10 | `9` | Higher is slower and smaller |

The parameters are those of the matching commands. See the help of those for more, such as
`nmanga autolevel2 -h`.

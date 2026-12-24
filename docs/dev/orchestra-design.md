# orchestra design

A new orchestrator, built around a graph of nodes. It replaces the one in `nao-manga-rls`
and does not read its files. See [port-plan.md](port-plan.md).

## why not port the old one

The Python version assumes a whole release from start to finish.

- A config needs a title, publisher, credit, email and a list of volumes, even to denoise one
  folder.
- Actions run in one line and pass a current folder along. Doing different things to color
  and gray pages means moving files out to a `colors` folder, and pointing later steps at it.
- Every step writes its result to disk for the next one to read back.
- Each action repeats its own handling of threads, skipped pages, color pages and dry runs.

## the idea

A workflow is a graph. Pages flow along the links, and nodes do the work. A page carries its name,
its place in the source order, and its content, which is either a file or a decoded image.

A node that answers a question about a page has an output for each answer. `detect_color` sends
color pages out of `color` and the others out of `gray`, so each kind can go down its own branch. A
`join` puts them back in the source order. Nothing has to know about volumes or chapters.

## example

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

The command line fills in the inputs, so one file works for any folder:

```text
nmanga orchestra run clean.json --set folder=./v01 --set model=./x.ummodel --set output=./out
```

## the file

- Links are named by the node they come from: `detect.gray` is the `gray` output of `detect`. A node
  with one output is just its name. For a node with more, the output has to be named.
- An output that no node reads is allowed, with a warning that its pages are not saved.
- `$name` in a parameter reads an input. There are no expressions beyond that.
- There is one format for the command line and the GUI. The GUI keeps node positions under a
  `layout` key, which the runner ignores.
- Unknown node types, unknown parameters, missing links and cycles are errors before any page
  is read.

## links

Two kinds, so mistakes show up when nodes are connected:

| kind | content | made by |
| --- | --- | --- |
| `files` | encoded bytes | load, encode, optimize, tag |
| `images` | decoded pixels | level, infer, rescale, posterize |

A `files` output can go into an `images` input, and is decoded on the way. The other way needs
an encode node, because the format is a choice. `detect_color`, `select` and `join` pass on the
kind they were given, and a join needs all its inputs to be the same kind.

An output can feed several nodes. If the same page then reaches a join twice, it is an error.

## nodes

| old action | new nodes |
| --- | --- |
| the current folder, `change_cwd` | links, `load_folder`, `load_archive` |
| `color_detect` | `detect_color`, with the outputs `color` and `gray` |
| `move_color` | `save_folder` after `detect.color` |
| `skip_actions`, `conditions` | `select` by page list, size or format, with the outputs `match` and `rest` |
| `denoise`, `upscale` | `infer`, and `rescale` after it if wanted |
| `autolevel`, `level`, `rescale`, `posterize` | the same |
| `jpegify`, `color_jpegify`, `jxlify` | `encode_jpeg`, `encode_jxl`, `encode_png` |
| `optimize`, `tagging` | `optimize`, `tag` |
| `spreads` | `join_spreads`, with detected or listed pairs |
| `shift_rename`, `rename` | `rename` |
| `pack` | `save_archive` |
| `pause`, `interrupt` | `confirm` |

For three groups, such as cover, color and gray, `select` the cover, and put `detect_color` on `rest`.

## three kinds of work

What a node needs decides how it runs:

- **One page at a time**: encode, level, optimize. These run in parallel and pages stream
  through.
- **The whole set**: book-wide peaks in `autolevel`, `join_spreads`, `rename`. These wait until
  every page of their input has arrived.
- **One device**: `infer`. One page at a time for each GPU.

A whole-set node cannot hold a volume of decoded pages in memory. It keeps what it needs, such
as histograms, and the runner writes the waiting pages to a temporary work folder.

The runner owns the threads. One limit covers the whole graph, instead of a `threads` option
on every action. The number of pages in flight is limited too.

## safety

- Saving goes to a temporary folder next to the target, and is moved into place when the run
  finishes. Pages that wait are next to the first target, not on the disk of the system. A failed or cancelled run leaves the target as it was.
- A save node refuses a target that already has files, unless told to replace them.
- Two pages with the same output name stop the run before anything is moved.
- A page that fails stops the run by default. A node can be set to pass the page on unchanged,
  and the report lists each one.
- `orchestra validate` checks a file and shows the plan without running it.

## the book file

Volume facts are data for a few nodes, and not the frame around everything. They live in a separate
file, given with `--book`. A workflow with none of these nodes never asks for one:

| node | what it reads from the book |
| --- | --- |
| `rename` | all but the folder and the spreads, for names like the ones of `releases` |
| `tag` | what the archive title is made of |
| `save_archive` | the same, for the file name |
| `join_spreads` | the spreads, if there are any |
| `detect_color` | the color pages, if there are any, instead of asking its model |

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
    { "number": [2, 3], "folder": "v02-03", "extra": "Omnibus" }
  ]
}
```

Only these have to be there: `title`, `publisher`, `volumes`, the `folder` of a volume, its `number`
unless it is a `oneshot`, and the `number` and `start` of a chapter.

| where | key | when it is left out |
| --- | --- | --- |
| book | `credit`, `email`, `bracket` | from the nmanga config, as for `releases` |
| volume | `title` | the title of the book |
| volume | `year` | this year |
| volume | `publication` | from the nmanga config, such as `digital` |
| volume | `quality` | `auto`, or else `LQ` or `HQ` |
| volume | `revision` | `1` |
| volume | `extra` | nothing, or a text for the archive title |
| volume | `oneshot` | `false` |
| volume | `chapters` | none, which only `rename` needs |
| volume | `spreads`, `color_pages` | they are detected, if the node is told to |
| volume | `page_names` | none |
| chapter | `title` | the chapter has no title |

- A chapter ends before the next one starts, and the last one at the end of the volume.
- Page numbers are the ones in the file names, such as `p004`, as for `releases`.
- A spread is a list of pages that follow each other, such as `[4, 5, 6]`. The first and last page alone,
  as the Python version has them, are refused for more than two pages.
- `folder` counts from the folder of the book file.
- The book is checked together with the workflow, and all mistakes in both are listed at once.

Given a book, the runner does the whole graph once for each volume. `load_folder` and
`load_archive` without a `path` read the folder of the volume, and `save_folder` saves into a folder
of the same name below its `path`. A volume is saved when it is done, so an error in a later one does
not undo it. The targets of all volumes are checked before the first one starts.

## what the GUI needs from this

- A list of node types with their inputs, outputs and parameters, including ranges, defaults
  and labels. The JSON schema and the checks come from the same definitions, so nothing is
  described twice.
- Checking a link without running anything.
- Progress, warnings and errors for each node, plus cancel.
- Answers for `confirm`, through the observer that the libraries already use.

## not in the first version

- Loops, expressions, scripts and workflows inside workflows.
- Running only what changed since last time. It needs every node to give the same result for
  the same input, so keep to that from the start.
- Previewing one page at any node. Whole-set nodes need an answer for what one page means.
- A converter for old config files.
- Skipping a step for some pages of a volume (`skip_actions`), or values that differ for each volume.

## order of the work

1. The graph, the checks and the runner, with the nodes that clean a folder: `load_folder`,
   `save_folder`, `detect_color`, `select`, `join`, `infer`, `autolevel`, `rescale`, `posterize`,
   `optimize` and the encoders. This is done, see the guide in [orchestra.md](../orchestra.md).
2. The book file, with the nodes for a release: `rename`, `tag`, `join_spreads`, `save_archive`,
   and also `load_archive`, `level` and `confirm`. This is done too.

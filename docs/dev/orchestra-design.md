# orchestra design

A new orchestrator, built around a graph of nodes. It replaces the one in `nao-manga-rls`
and does not read its files. This is a proposal, and it is ported near the end. See
[port-plan.md](port-plan.md).

## why not port the old one

The Python version assumes a whole release from start to finish.

- A config needs a title, publisher, credit, email and a list of volumes, even to denoise one
  folder.
- Actions run in one line and pass a current folder along. Doing different things to colour
  and gray pages means moving files out to a `colors` folder, and pointing later steps at it.
- Every step writes its result to disk for the next one to read back.
- Each action repeats its own handling of threads, skipped pages, colour pages and dry runs.

## the idea

A workflow is a graph. Pages flow along the links, and nodes do the work. A page carries:

- its name and its place in the source order.
- its content, which is either a file or a decoded image.
- tags that nodes add, such as whether it is a colour page.

Because the tags travel with the page, a split can send pages down different branches, and a
join puts them back in the source order. Nothing has to know about volumes or chapters.

## example

Find the colour pages, denoise everything, level the gray pages, save the colour pages as
JPEG, then optimize both.

```json
{
  "version": 1,
  "name": "clean a folder",
  "inputs": {
    "folder": { "type": "folder" },
    "model": { "type": "file" },
    "output": { "type": "folder" }
  },
  "nodes": {
    "load": { "type": "load_folder", "params": { "path": "$folder" } },
    "detect": { "type": "detect_color", "from": "load" },
    "denoise": { "type": "infer", "from": "detect", "params": { "model": "$model" } },
    "split": { "type": "split", "from": "denoise", "params": { "by": "color" } },
    "level": { "type": "autolevel", "from": "split.no" },
    "png": { "type": "encode_png", "from": "level" },
    "jpeg": { "type": "encode_jpeg", "from": "split.yes", "params": { "quality": 95 } },
    "join": { "type": "join", "from": ["png", "jpeg"] },
    "optimize": { "type": "optimize", "from": "join" },
    "save": { "type": "save_folder", "from": "optimize", "params": { "path": "$output" } }
  }
}
```

```text
load > detect > denoise > split - no  > level > png - join > optimize > save
                                \ yes > jpeg ------/
```

The command line fills in the inputs, so one file works for any folder:

```text
nmanga orchestra run clean.json --set folder=./v01 --set model=./x.ummodel --set output=./out
```

## the file

- Links are named by the node they come from: `split.no` is the `no` output of `split`. A node
  with one output is just its name.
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
an encode node, because the format is a choice. `detect_color`, `split` and `join` pass on the
kind they were given, and a join needs all its inputs to be the same kind.

An output can feed several nodes. If the same page then reaches a join twice, it is an error.

## nodes

| old action | new nodes |
| --- | --- |
| the current folder, `change_cwd` | links, `load_folder`, `load_archive` |
| `color_detect` | `detect_color` |
| `move_color` | `split`, then `save_folder` |
| `skip_actions`, `conditions` | `split` by page list, colour, size or format |
| `denoise`, `upscale` | `infer`, and `rescale` after it if wanted |
| `autolevel`, `level`, `rescale`, `posterize` | the same |
| `jpegify`, `color_jpegify`, `jxlify` | `encode_jpeg`, `encode_jxl`, `encode_png` |
| `optimize`, `tagging` | `optimize`, `tag` |
| `spreads` | `join_spreads`, with detected or listed pairs |
| `shift_rename`, `rename` | `rename` |
| `pack` | `save_archive` |
| `pause`, `interrupt` | `confirm` |

`split` asks one question about each page, and has an output for each answer. "Is it a colour
page?" sends colour pages out of `yes` and the others out of `no`. For three groups, such as
cover, colour and gray, put a second split on the `no` output of the first.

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
  finishes. A failed or cancelled run leaves the target as it was.
- A save node refuses a target that already has files, unless told to replace them.
- Two pages with the same output name stop the run before anything is moved.
- A page that fails stops the run by default. A node can be set to pass the page on unchanged,
  and the report lists each one.
- `orchestra check` validates a file and shows the plan without running it.

## releases

Volume facts are still useful for a full release, but they become data and not the frame
around everything. They live in a separate book file: title, publisher, volumes, chapters,
spreads and colour pages.

```json
{
  "title": "Some Manga",
  "publisher": "Some Publisher",
  "volumes": [
    {
      "number": 1,
      "folder": "v01",
      "spreads": [[4, 5]],
      "chapters": [{ "number": 1, "start": 0 }, { "number": 2, "start": 59 }]
    }
  ]
}
```

`rename`, `tag`, `join_spreads` and `save_archive` can read from a book. A workflow that uses
none of it never asks for one. Given a book, the runner does the whole graph once for each
volume.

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

## open questions

- Is a book file the right place for volume facts? The other way is to pass each one with
  `--set`, which gets long once there are chapters and spreads.
- Is one question per split enough, or should a split be able to have any number of outputs?

# nmanga-gui

`nmanga-gui` is a program of its own with a window for nmanga. It has two tabs:

- **Workflow** edits and runs the workflows of [`orchestra`](orchestra.md).
- **Manual split** does what `nmanga manualsplit` does: it splits a volume into chapters, by pages that you
  pick by eye.

It is not in the releases yet. Build it from a copy of the repository, with what
[building from source](setup.md#building-from-source) needs:

```sh
cargo install --path crates/nmanga-gui --locked
nmanga-gui ./clean.json
nmanga-gui ./v01.cbz
```

The path is optional. A folder or an archive is opened in "Manual split". A workflow can also be dropped on
the window, and a folder or an archive on "Manual split". Dropping does not work on Wayland.

`infer` needs a GPU backend, and drawing the pages of an EPUB needs `epub-render`. They are the same
[features](setup.md#building-from-source) as those of `nmanga`:

```sh
cargo install --path crates/nmanga-gui --locked --features vulkan,epub-render
```

## editing a workflow

The window starts with an example. "Open workflow…" opens a file that `nmanga orchestra` can run, and
"Save" writes one. The places of the nodes are kept in its `layout`.

| to | do this |
| --- | --- |
| add a node | drag it from the left to its place or click it there, or right-click the background |
| connect two nodes | drag from a dot on the right of one to the dot on the left of the other |
| add a connected node | drag from a dot to the background |
| remove a link | right-click it |
| change a node | click it, its settings are then on the right |
| remove a node | press Delete, or right-click it |
| move around | drag the background, and zoom with Ctrl or Command and the wheel |
| see everything | "Show all" |
| undo and redo | Ctrl+Z and Ctrl+Shift+Z, or Command on macOS |

The color of a dot says what goes through it: yellow for files, red-orange for images that are decoded.

A setting without a value shows its default. "Input" takes the value from an input of the workflow, so
that it can be different for each run. "Reset" goes back to the default.

Nodes have other names here than in the file, where "Load folder" is `load_folder`. Hold the pointer over
one to see what it does. "Name" is what the file and the messages call this node.

Mistakes are listed below the nodes while you edit, and a node with one has a red outline. A file with
something that the window cannot show, such as an unknown node type, is not opened, so that saving does not
lose it.

## running a workflow

Click the background to see the inputs and options on the right. They are not part of the file:

- Each input needs a value. A folder or a file can be dropped on its field. Dropped elsewhere in this tab,
  it goes to the first empty input that takes a folder or a file.
- "Book file" runs the workflow for each volume of a [book](orchestra.md#the-book-file), or for those in
  "Volumes".
- "Once for each folder inside" is [`--recursive`](orchestra.md#several-folders).
- "Replace files that exist" is `--force`.
- "Pages at once" is `--threads`.

"Run" can be used once there are no mistakes. Each node then shows how many of its pages are done.
Changes during a run count from the next one. "Stop", or closing the window, saves nothing of the volume
that runs.

## splitting a volume

1. Open a folder of images, or a zip, rar, 7z or tar archive. It is only read.
2. Select the pages of a chapter, then choose "Add the selected pages". A strip in the color of
   the chapter then runs under its pages, with its number.
3. Fix the number or the title in the list, and go on with the next chapter.
4. Choose "Split into chapters". Each chapter becomes a `.cbz` in the output folder, which is the folder
   that holds the source unless you choose another.

| to select | do this |
| --- | --- |
| one page | click it |
| a range | drag over it, or click the first page and then the last one with Shift |
| more pages | click them with Ctrl, or Command on macOS |
| all pages | Ctrl+A, or Command+A on macOS |

Double-click a page to see it large, with the list of chapters still next to it. The arrow keys go on to
the other pages, and select them on the way if you hold Shift. "Add the selected pages" then makes a
chapter of them. Escape or another double click goes back.

"Add the next pages" adds a chapter with the first pages that have none. "Split evenly into" replaces the
list with chapters of about the same length, as a start. The `…` of a chapter moves it up, removes it,
or gives it the selected pages. "Undo" and "Redo" are for the list, with the same keys as in a workflow.

Pages can also be typed: `1-20`, `1,5-20`, or `21` for all pages from there to the end. A chapter
without a volume gets the one above the button, if there is one.

Pages that are in no chapter or in more than one are named above the button. The split then asks first.
Chapters that exist are skipped, unless "Replace chapters that exist" is on. "Stop", or closing the
window, keeps the chapters that are complete and removes the one that is not.

## page numbers

The numbers come from the file names, such as `001`, `p001` or `p001-002`. For other names, open
"Page numbers", fill in one of these and choose "Read again":

- **Regex**: a group around the page, and a second one for the other page of a spread, such as
  `page(\d+)(?:-(\d+))?`
- **Pages by name**: a part of the file name and its page, one for each line, such as `cover=1`

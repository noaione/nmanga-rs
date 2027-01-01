# the window

`nmanga gui` opens nmanga in a window. It has five tabs:

- **Workflow** edits and runs the workflows of [`orchestra`](orchestra.md).
- **Book** makes the [book file](orchestra.md#the-book-file) of a release, with the pages of each volume in
  front of you.
- **Manual split** does what `nmanga manualsplit` does: it splits a volume into chapters, by pages that you
  pick by eye.
- **Queue** runs workflows one after another.
- **Settings** has the defaults for releases, the look of the window, and updates.

```sh
nmanga gui
nmanga gui ./clean.json
nmanga gui ./book.json
nmanga gui ./v01.cbz
```

The path is optional. A folder or an archive is opened in "Manual split". A workflow or a book can also be
dropped on the window, and a folder or an archive on "Book" or "Manual split". Dropping does not work on
Wayland.

The window remembers what was open for the next time: the tab, the workflow with its inputs, the queue, the
book, the volume to split with its chapters and its own size. "Recent" has the last ten of each
tab. All of that is in `gui.json`, in `~/.cache/nmanga`, or in `%LOCALAPPDATA%\nmanga` on Windows. It can be
deleted to start over. Whether files may be replaced is only remembered for what waits in the queue.

The release binaries have it since 0.1.0. A build [from source](setup.md#building-from-source) needs
the `gui` feature:

```sh
cargo install --path crates/nmanga --locked --features gui,vulkan
```

`infer` needs a GPU backend such as `vulkan` or `metal`.

## without a console

Windows opens a console for `nmanga gui` if it is not started from one. `nmanga-gui.exe` is a small program
that opens only the window. It starts the `nmanga.exe` in the same folder, or else the one on the `PATH`, so
keep both next to each other and make a shortcut to it. Files can be dropped on it, or opened with it.

The release for each system has it next to `nmanga`, and `nmanga update` replaces both. From source, it is
`cargo install --path crates/nmanga-gui --locked`.

## if it crashes

A crash is a bug in nmanga. The window then says at the top what went wrong, and a run, a preview or a split that was
stopped by it says so too. After a crash that closed the window, the next one tells about it.

- "Crash details" shows the report, which says where in the code it happened.
- "Copy the report" copies it, for an [issue](https://github.com/noaione/nmanga-rs/issues). It can have names of
  your files and folders in it, so look at it before you post it.
- "Show the report" opens its folder. It is `crash.txt`, next to `gui.json`.
- "Close the report" hides it, and renames the file to `crash-old.txt`. Only the last one is kept.

## editing a workflow

The window starts with an example. "Open workflow…" opens a file that `nmanga orchestra` can run, and
"Save" writes one. The places of the nodes are kept in its `layout`. "Save as…" into another folder changes
relative paths, so that they still lead to the same files.

| to | do this |
| --- | --- |
| add a node | drag it from the groups on the left to its place or click it there, or right-click the background |
| connect two nodes | drag from a dot on the right of one, and drop it anywhere on the other |
| add a connected node | drag from a dot to the background |
| move a link | drag it off the dot on its right end to another node |
| remove a link | press the × on it, or drag it off to the background. Delete and a right-click do it too |
| change a node | click it, its settings are then on the right |
| remove a node | press Delete, or right-click it |
| move around | drag the background, and zoom with Ctrl or Command and the wheel |
| see everything | "Show all" |
| undo and redo | Ctrl+Z and Ctrl+Shift+Z, or Command on macOS |

The color of a dot says what goes through it: yellow for files, red-orange for images that are decoded.

A setting without a value shows its default. "Input" takes the value from an input of the workflow, so
that it can be different for each run. Typing `$` and the name of the input does the same. "Reset" goes back
to the default.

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
- "Once for each volume inside" is [`--recursive`](orchestra.md#several-folders).
- "Replace files that exist" is `--force`.
- "Pages at once" is `--threads`.

"Run" can be used once there are no mistakes. Each node then shows how many of its pages are done, how fast it
is in MPx/s and img/s, and about how long the others will take. The speed of a node that uses the GPU only counts
the time of the GPU. A dotted line moves around the nodes that work on a page. Nodes that are done keep their
speed and time. "Progress" below the graph has the same as a list, which can be folded up. A right-click on a
message below copies it.
Changes during a run count from the next one. "Stop", or closing the window, saves nothing of the volume
that runs. Other workflows can be opened meanwhile.

## the queue

"Add to queue" keeps the workflow as it is now, with its inputs and options. Then change the inputs for the next
volume, or open another workflow, and add that too. Later changes do not reach what is in the queue.

While something runs, the queue goes on by itself after it. Otherwise "Start" in the tab "Queue" does. There:

- "Up" and "Down" change the order of those that wait.
- One that fails does not hold up the others. It tells why, and "Run again" puts it back at the end.
- "Nodes" has the progress of each node of the run, like the list below the graph.
- "Details" has everything that a run told, and what its nodes did.
- "Stop" stops the whole queue. The run it was at waits again. If that has several volumes, it goes on with those
  that are not saved yet, unless it replaces files.
- A `confirm` node holds up the queue until it is answered. It asks over any tab.

The queue goes on while the window is minimized or covered. The title of the window then has the percent and the name
of the run, such as `62% · clean`. The window calls for you, with its icon in the Dock or the taskbar, when a run
fails, when all of them are done, and when a `confirm` node waits for an answer.

What waits is still there after the window was closed, and does not start by itself. A workflow can only be added
once it has no mistakes, so a folder that an earlier run is still to make has to exist already.

## seeing a page before and after

"Preview" shows what the workflow makes of one page, without saving anything. It takes the place of the graph
until it is pressed again. The folder to save to can still be empty then.

- Drag the line over the page to compare. "Before" and "After" show only one of them, in the same place.
- The menu above the page has every node, to see only what that one does. Its settings are on the right then.
  "The whole workflow" goes from the page as it was loaded to the one that would be saved.
- Pinch, turn the mouse wheel or double-click to zoom to the pointer. "Fit" shows all of the page again, and
  "100%" its pixels as they are.
- Drag a page that is larger than its room to move it, or scroll on a touchpad. The line stays where it is, and
  moves by its handle.
- The size of the picture and of its file are below the page. There is no file size while a page is not
  encoded.

The page is made again a moment after something is changed. With a book, or with "Once for each volume inside",
the first menu above the page has the volumes to pick from.

A page is on its own here, so nodes that need all pages do less than in a run:

| node | in the preview |
| --- | --- |
| Auto level | goes by the black of this page, and not by the one that most pages share |
| Join spreads | does not join pages |
| Renumber pages | keeps the name |
| Ask to go on | does not ask |

## making a book file

1. Drop the folders of the volumes on the tab, or choose "Add folders…". "Add files…" is for archives, PDFs
   and EPUBs. The number of a volume comes from the end of its name, such as `v01`, and can be changed.
   A PDF or an EPUB is drawn into a temporary folder and shown like a folder of images; its file is
   not changed.
2. Fill in the title and the publisher.
3. Select pages and say what they are, with the buttons above them. They are selected as in
   [Manual split](#splitting-a-volume), also in the large view.
4. Choose "Save". The file can then be the "Book file" of a workflow, or go to `--book`.

| button | what it does |
| --- | --- |
| Start a chapter | a chapter starts on the first page that is selected, and goes on to the next one |
| Spread | the selected pages are one picture, or are not any more if the button is lit |
| Name | gives them the name in the field, such as `Cover` |
| Read text | finds the lines of text on the large page and draws boxes over them |
| Fill in chapters | turns the lines of the large page into a table of chapters, when they are a contents page |

When no field is typed into, `C` and `S` do Start a chapter and Spread for the selected pages.

Double-click a page to see it large, with the chapter list next to it. The arrow keys go on to the
other pages, and select them on the way if you hold Shift. `Z`, or "Actual size", shows the page at
its own size and "Fit page" shows all of it again. Scroll or drag a page that is larger than its
room to move it. Escape or another double click goes back. Manual split has the same large view.

"Read text" needs a PP-OCRv6 reader model chosen in Settings. A click on a box puts its text into the
field that was typed into last, such as the title of a chapter. A drag over the page reads only the
lines inside it.

If the lines are a contents page, "Fill in chapters" shows a table in place of the chapters. Each
row has a tick, the number, the title and the first page. A click on a box corrects the field that
was typed into last. A row that is unsure is marked below it. "Use these" replaces the chapters of
the volume with the ticked rows, and names the page `ToC` if it has no name yet. "Undo" takes both
back. "Start on the selected page" in the row menu fills a row without a printed page. The first
entry always starts on page 0; changing a start moves those after it by the same shift. A line below
the table says what was skipped, such as an afterword or credits.

A volume whose number is a range such as `1-2` is an omnibus, and the list calls it "Volumes 1-2".
A row of the chapters list has a Volume of its own beside its first page: `2` or `2-3`, or empty to
use the volume of the list. That lets the chapters of an omnibus name their pages with the volume
they belong to. The edges of the left and right sides can be dragged wider or narrower, and a long
folder name shows its whole path when the pointer is over it.

What a page is stands on it, and its chapter below it. On the right are the same facts as text, with the
others that a volume can have. A field that is empty shows what is taken instead.

"Spreads" can be left out, so that a workflow looks for them itself. "None" says that
there are none, and "Reset" leaves them out again.

Mistakes are listed below the pages, and a book can be saved with them. The pages need a number in their
name, such as `p004`, as for the workflow. The drawn pages of a PDF or an EPUB are numbered in their
order, so their numbers can be used in the same way.

A folder is written as seen from the book file, if it is inside of the folder of that file. "Save as…" to
another folder changes them to fit.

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
without a volume gets the one above the button, if there is one. The Volume of a row may be `1` or
`1-2` for an omnibus, and names the archive of that chapter.

Pages that are in no chapter or in more than one are named above the button. The split then asks first.
Chapters that exist are skipped, unless "Replace chapters that exist" is on. "Stop", or closing the
window, keeps the chapters that are complete and removes the one that is not.

## page numbers

The numbers come from the file names, such as `001`, `p001` or `p001-002`. For other names, open
"Page numbers", fill in one of these and choose "Read again":

- **Regex**: a group around the page, and a second one for the other page of a spread, such as
  `page(\d+)(?:-(\d+))?`
- **Pages by name**: a part of the file name and its page, one for each line, such as `cover=1`

## settings

Changes are saved by themselves after a moment.

"Text" chooses the PP-OCRv6 small ONNX reader model that "Read text" uses: choose the file,
drop it on the field, or press "Download model" to fetch the official file from Hugging Face (about
21 MB) into the cache folder, checking its SHA-256. The chosen file is kept in `gui.json`, is loaded
once when chosen and kept in memory for reading text; without it the button says what is missing,
and a file that cannot be read says why. A download shows its progress and can be stopped.

"Releases" is the [config file](configuration.md#defaults), which `nmanga config` changes too. A credit or an
email that is empty is not saved. If the file cannot be read, "Start over with the defaults" replaces it, and
keeps the old one as `config.json.broken`.

| "Releases" | in the file |
| --- | --- |
| Credit, Email | `ripper_credit`, `ripper_email` |
| Brackets | `bracket_type` |
| Chapter numbers | `chapter_add_c_prefix` |
| Special chapters | `chapter_special_tag` |
| Type of volumes, Type of chapters | `release_publication_type`, `release_chapter_publication_type` |
| LQ up to, HQ from | `lq_threshold`, `hq_threshold` |

"Window" has the colors, and the size of everything in the window. Ctrl or Command with `+`, `-` and `0` changes
the size too. "Folders" shows where the config and the cache are.

"Downloads" is for what comes from the network:

- **nmanga**: a release binary looks for a new version when the window opens, and tells of one next to
  "Settings". Nothing is downloaded until you choose "Download and install". It does the same as
  [`nmanga update`](setup.md#updating), and "Restart nmanga" then opens the new one. Turn off "Look for updates
  when the window opens" to only look when you press the button.
- **Reader model**: "Download model" in the Text section fetches the PP-OCRv6 small ONNX reader file
  from Hugging Face into the cache folder, checks its SHA-256 and chooses it.

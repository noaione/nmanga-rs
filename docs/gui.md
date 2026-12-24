# nmanga-gui

`nmanga-gui` is a program of its own with a window for nmanga. It has two tabs:

- **Workflow** is for the workflows of [`orchestra`](orchestra.md). It only shows how that will look for
  now, and cannot open, save or run one.
- **Manual split** does what `nmanga manualsplit` does: it splits a volume into chapters, by pages that you
  pick by eye.

It is not in the releases yet. Build it from a copy of the repository, with what
[building from source](setup.md#building-from-source) needs:

```sh
cargo install --path crates/nmanga-gui --locked
nmanga-gui ./v01.cbz
```

The path is optional. A folder or an archive can also be chosen in "Manual split" or dropped on the
window.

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

"Add the next pages" adds a chapter with the first pages that have none. "Split evenly into" replaces the
list with chapters of about the same length, as a start. The `…` of a chapter moves it up, removes it,
or gives it the selected pages.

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

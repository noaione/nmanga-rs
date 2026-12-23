# nmanga

A command line tool that helps with archiving manga: naming pages, packing releases and splitting
volumes into chapters. It is a port of [nao-manga-rls](https://github.com/noaione/nao-manga-rls),
which is written in Python.

The port is not finished. Everything about names and archives works. Image processing, such as
`autolevel2` and `optimize`, is not here yet.

## install

There are no builds to download yet. With Rust 1.95 or newer, run this in a copy of the repository:

```sh
cargo install --path crates/nmanga --locked
```

Then set your ripper name and email, and turn on completion for your shell:

```sh
nmanga config
nmanga install-completion
```

Completion supports bash, zsh, fish and PowerShell 7. The config is the same file the Python version
uses, so an existing one keeps working.

## commands

| command | what it does |
| --- | --- |
| `releases`, `releasesch` | Rename and tag the pages of a volume or of a chapter. |
| `shiftname` | Number the images of a folder again. |
| `tag`, `rawtag` | Write a title and your email into the images of a folder. |
| `strip` | Remove all metadata from the images of a folder. |
| `timewizard` | Set the date of the images in a folder, or of an archive. |
| `pack`, `packepub` | Pack a folder into a CBZ, CB7 or EPUB. |
| `packcomment` | Change the comment of an archive. |
| `autosplit` | Split volumes into chapters by the names of the pages. |
| `manualsplit` | Split a volume into chapters by page numbers you type in. |
| `merge` | Merge archives into one. This deletes the originals. |
| `calc` | Work out a DPI or a size in pixels. |

`nmanga <command> -h` explains the options. Short options can have more than one letter, such as
`-vol` for `--volume`.

## examples

Rename the pages of a chapter, then pack them:

```sh
nmanga releasesch ./c012 -t "Some Series" -pub "Some Publisher" -ch 12 -y 2026
nmanga pack ./c012 -t "Some Series" -ch 12 -y 2026
```

See what a rename would do, without changing anything:

```sh
nmanga shiftname ./pages -t "Some Series" -vol 1 --dry-run
```

Split every volume in a folder into chapters:

```sh
nmanga autosplit ./volumes -t "Some Series" -pub "Some Publisher"
```

## licence

[MPL-2.0](https://www.mozilla.org/en-US/MPL/2.0/)

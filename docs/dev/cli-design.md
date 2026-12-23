# cli design

How the `nmanga` command line looks and behaves. It does not copy the Python version. This is
a proposal.

## messages

One line for each thing that happened, with the verb first, like cargo. No `[INFO]`, no
timestamps and no logger names.

```text
     Reading ./v01 (184 pages)
     Leveled 176 pages, black point 12 to 24
      Copied 8 colour pages
warning: p031.png has no black peak, used the book's (18)
    Finished 184 pages in 6.2s, saved to ./v01-leveled
```

- Green is done, cyan is in progress, yellow is a warning and red is an error. The words carry
  the meaning, so nothing is lost without colour.
- Say what happened to the pages. Leave out settings and thread counts unless `-v` is given.
- Many warnings of one kind become one line with a count. `-v` lists them all.

While work runs, a single progress line sits at the bottom and goes away when it is done:

```text
    Leveling [============>           ] 98/184 p097.png
```

## errors

Say what is wrong, where, and what to do about it.

```text
error: two pages would both be named `c012 - p045.png`
  first:  ./v02/p045.png
  second: ./v02/045.png

help: nothing was renamed. Rename or remove one of them and run this again
```

An error always says whether anything was changed. The exit code is 0 for success, 1 for a
failure and 2 for wrong arguments.

## behaviour

- Results go to stdout and messages go to stderr, so `nmanga inspect size ./v01 > sizes.txt`
  only saves the sizes.
- Commands that report something take `--json`.
- Commands that write take `--dry-run`, and print the plan.
- The source is left alone unless `--in-place` is given. Otherwise `-o` says where to write.
- Questions are only asked in a terminal. Anywhere else, the missing option is an error.
- `-q` prints only warnings and errors. `NO_COLOR` is respected.

## commands

Grouped by what they work on, and the same word means the same thing everywhere.

| new | old |
| --- | --- |
| `image level`, `posterize`, `gray`, `resize`, `crop`, `deblur` | `autolevel2`, `posterize`, `autoposterize`, `forcegray`, `rescale`, `rescale2`, `imops *` |
| `image encode jpeg`, `image encode jxl`, `image optimize` | `jpegify`, `jxlify`, `optimize` |
| `inspect size`, `quality`, `color`, `gray`, `broken`, `scale` | `lookup *` |
| `inspect peaks`, `inspect shades` | `analyze-peaks`, `analyze-shades` |
| `spread detect`, `join`, `split` | `spreads *` |
| `chapter split`, `chapter merge` | `autosplit`, `manualsplit`, `merge` |
| `rename volume`, `rename chapter`, `rename shift` | `releases`, `releasesch`, `shiftname` |
| `tag`, `strip`, `pack`, `comment`, `touch` | `tag`, `rawtag`, `strip`, `pack`, `packepub`, `packcomment`, `timewizard` |
| `infer run`, `show`, `devices`, `convert` | `pgrt infer`, `peek`, `backends`, `to-ummodel` |
| `orchestra run`, `check` | `orchestra *` |
| `epub *`, `pdf *`, `calc *`, `config` | the same |

`inspect` never changes a file. Moving pages out by colour, which `lookup colorama` does now,
becomes an option of a command that is allowed to write.

`mixmatch` has no place yet.

## options

- `-r` is only ever recursive. In Python it is also reverse or revision.
- `-j`, `--jobs` is the number of threads, everywhere. In Python it is `-t` or `-th`.
- Where an option means the same as before, it keeps its names, including the multi-letter
  ones such as `-vol`, `-pub` and `-ch`. How that works with `clap` is in
  [port-plan.md](port-plan.md).

## crates

- `clap` for arguments.
- `anstream` and `anstyle` for colour. `clap` already uses both.
- `indicatif` (MIT) for the progress line.
- `inquire` (MIT) for questions.

The messages above come from a small test program using the first three, not from `nmanga`.
Piped output had no colour codes and stdout stayed empty.

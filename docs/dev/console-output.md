# console output

How `nmanga` looks in a terminal. The commands, their names and their options stay the same
as in the Python version.

## messages

A coloured dot, then what happened. No `[INFO]`, no timestamps and no logger names.

```text
● Leveled 176 pages, black point 12 to 24
● Skipped 8 colour pages
● warning: p031.png has no black peak, used the book's (18)
● Finished 184 pages in 6.2s, saved to ./v01-leveled
```

| dot | meaning |
| --- | --- |
| green | done |
| blue | information, and results such as those of `calc` |
| cyan | working |
| gray | skipped |
| yellow | warning |
| red | error |

- Every message has a dot. Nothing is printed bare.
- Warnings and errors also say so in words, in bold, so they still read without colour.
- Say what happened to the pages. Leave out settings and thread counts.
- Many warnings of one kind become one line with a count.

What has rows and columns is a table under such a message, printed with `console::table`. The
header is bold, the first column is cyan, and a status has its own colour.

```text
● GPU backends:
  backend  compiled  status
  cuda     no        -
  vulkan   yes       available
```

- Numbers go to the right. A column that would be empty is left out.
- In a terminal that is too narrow, the widest columns are folded. Anywhere else, a row is always
  one line.

While work runs, a progress line sits at the bottom. It has what the Python version shows, with a
thinner bar: the count, the speed, the time so far and the time left.

```text
✓ Loading    ━━━━━━━━━━━━━━━━━━━━━━━━ 184/184  61.3 it/s 0:00:03 0:00:00
⠹ Leveling   ━━━━━━╸─────────────────  47/184   9.6 it/s 0:00:05 0:00:14
```

- Jobs on several threads go through `jobs::run`, which draws that line. A long job can add its own
  line below it with `console::progress`.
- `jobs::open` opens the image of a job and counts its pixels, which adds the speed in MPx/s to the line.
- A finished line stays below the messages while others run. Once the last one is done, all of them
  stay in the output.
- Without a known total, the count is `47/?` and a piece of the bar moves.
- A narrow terminal gets fewer columns, not a shorter bar.
- Messages are printed above the lines, from any thread.
- `console::live` keeps a block of text at the bottom and draws it again and again, such as the nodes of
  `orchestra run`. It is gone when the work ends, so print what should stay.
- `nmanga simulate-progress` shows all of this. It is not in the help.

## errors

Say what is wrong, where, whether anything was changed, and what to do about it.

```text
● error: two pages would both be named `c012 - p045.png`
  first:  ./v02/p045.png
  second: ./v02/045.png
  Nothing was renamed. Rename or remove one of them and run this again.
```

Causes the message does not name follow it, then the line of code that gave up:

```text
● error: cannot change /home/me/.zshrc
  caused by: Permission denied (os error 13)
  at crates/nmanga/src/commands/completion.rs:69
```

- Commands wrap every failing call with what they were doing and to which file. Errors in the core
  are types that keep their cause.
- `RUST_BACKTRACE=1` shows the full report of `color-eyre`, with a backtrace.

A mistake in how a command was called exits with 2. It is told like in the Python version, and shows
no line of code:

```text
 Usage: nmanga pack [OPTIONS] FOLDER_PATH

 Try 'nmanga pack -h' for help

● error: Missing option '-t' / '--title'.
```

## help

The help has the layout, the colours and the command groups of the Python version. `clap` cannot
draw that, so `help.rs` does. The commands are grouped by `GROUPS` in `commands/mod.rs`. The value
name of an option is its type, such as `TEXT` or `INTEGER`.

## output streams

- Results, such as the table from `lookup imagesize`, go to stdout with the blue dot. Other messages go to stderr.
- Colour is turned off when the output is not a terminal, or when `NO_COLOR` is set.
- Questions are only asked in a terminal. Anywhere else, a missing answer is an error.

## crates

- `anstream` and `anstyle` for colour. `clap` already uses both.
- `color-eyre` (MIT or Apache-2.0) for errors and crashes.
- `indicatif` (MIT) for the progress line.
- `inquire` (MIT) for questions.

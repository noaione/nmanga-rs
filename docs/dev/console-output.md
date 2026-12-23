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

While work runs, one progress line sits at the bottom and goes away when it is done:

```text
● Leveling [======>                 ] 47/184
```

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

A mistake in how a command was called exits with 2. It names the options the way the help does, and
shows no line of code:

```text
● error: `nmanga calc size` also needs this:
    <PAGE_SIZE>  Physical width x height followed by in, cm, or mm, for example 5.83x8.27in
  Run `nmanga calc size --help` to see how it is used.
```

## help

`clap` can put options under headings, but not commands. We draw the help ourselves, so the commands
are grouped by `GROUPS` in `commands/mod.rs`, with the groups of the Python version.

## output streams

- Results, such as the table from `lookup imagesize`, go to stdout with the blue dot. Other messages go to stderr.
- Colour is turned off when the output is not a terminal, or when `NO_COLOR` is set.
- Questions are only asked in a terminal. Anywhere else, a missing answer is an error.

## crates

- `anstream` and `anstyle` for colour. `clap` already uses both.
- `color-eyre` (MIT or Apache-2.0) for errors and crashes.
- `indicatif` (MIT) for the progress line.
- `inquire` (MIT) for questions.

The messages above come from a small test program using `anstream`, `anstyle` and `indicatif`, not
from `nmanga`.

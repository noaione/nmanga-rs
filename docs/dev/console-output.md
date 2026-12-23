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
| cyan | working |
| gray | skipped |
| yellow | warning |
| red | error |

- Warnings and errors also say so in words, so they still read without colour.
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

## output streams

- Results, such as the table from `lookup imagesize`, go to stdout. Messages go to stderr.
- Colour is turned off when the output is not a terminal, or when `NO_COLOR` is set.
- Questions are only asked in a terminal. Anywhere else, a missing answer is an error.

## crates

- `anstream` and `anstyle` for colour. `clap` already uses both.
- `indicatif` (MIT) for the progress line.
- `inquire` (MIT) for questions.

The messages above come from a small test program using `anstream`, `anstyle` and `indicatif`, not
from `nmanga`.

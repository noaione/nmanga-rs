# known issues

Bugs, limits and code that could be smaller, first written after reading the code of phase 1 on
2026-12-23. Every bug was seen by running the command on a Mac.

Remove an entry in the commit that fixes it. Add new ones with what you ran and what went wrong.

## bugs

- Ctrl+C during `merge` or a split leaves a hidden `.nmanga-*.tmp` file next to the output. It is never
  read as a page.
- Ctrl+C during `pack` or `packepub` leaves half an archive under the final name. An old file is then
  still there as `.old-` with 8 random characters, and has to be renamed back by hand.
- Completion does not offer flags such as `-vol`, and does offer the hidden `simulate-progress`.

## the same as in Python, but surprising

- Running `releases` twice on a folder loses the volume, because the new names are not read back.
- A chapter given as a single page takes every later page. Only `manualsplit` warns about it.
- `jxlify` with effort 9 can write a page a little differently each time if it does more than one page
  at once. Six copies of one page gave six files, within 2% in size and with the same quality. With
  `-t 1` or effort 7 they were the same. Efforts 8 and 10 were not tried.
- `autosplit --publisher` cannot read pages that were released with `-pt none`.

## limits

- Names over about 225 bytes cannot be tagged. That comes from `prasasti-gambar`.
- PNG cannot hold CMYK, Lab or XYZ, so an image in one of them cannot be rescaled or chopped.
- The binary needs dav1d on the machine it runs on. A release has to link it statically.
- Ctrl+C during a rename leaves some files renamed. Nothing is overwritten.
- See the RAR part of [port-plan.md](port-plan.md) for the archives that cannot be read.

## code to simplify

- Remove `imagesize` and use `probe` of gambaran, which is as fast. Of 199 test images of gambaran that
  both could read, `imagesize` gave the wrong size for 3 BMP and 10 HEIC files. Two things have to
  change in gambaran first:
  - `probe` reads AVIF only with the `avif` feature, which needs dav1d. The header is read in Rust, so
    that part can work without it, and the core stays free of C.
  - The `gambaran` crate does not export `probe`, only `gambaran-kerangka` does.
- `experimentals.png_tag` in the config is read by nothing, here and in Python. PNG files are always
  tagged.
- `dir_of` is in both `export.rs` and `rename.rs`, and written out again in `chapters.rs` and
  `config.rs`. Keep one.
- Only tests use `FromStr` of `ExportFormat`, and `page_label`, `number_label`, `is_omnibus` and
  `with_volume` of `ChapterRange`. Delete them, or wait for the GUI if it will use them.

## not tested

- Linux and Windows. CI has not run yet, and neither has its step that installs dav1d, nasm
  and clang.
- The questions of `releases`, `manualsplit` and `config` have no automatic tests.
- RAR files made by real programs.

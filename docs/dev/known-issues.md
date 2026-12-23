# known issues

Bugs, limits and code that could be smaller. From reading the code of phase 1 on 2026-12-23. Every bug
was seen by running the command on a Mac, unless it says otherwise.

Remove an entry in the commit that fixes it. Add new ones with what you ran and what went wrong.

## bugs

Most important first.

### 1. `autosplit` cannot find a title with a `/`

`pack` writes `Fate/Zero` as `Fate／Zero v01 (2026) (Digital) (nao).cbz`, because `/` cannot be in a file
name. `autosplit -t "Fate/Zero"` then finds no volume. Typing the `／` works. On Windows this should
also happen with `:`, `?` and the other characters that are replaced there, which was not run.

Fix: pass the title and the publisher through `release_filename` before `VolumePattern` and
`ChapterPattern` search for them.

### 2. `merge` can put pages in the wrong order

Merging `ch01.cbz` with `Main - p001.png` and `ch02.cbz` with `Extra - p001.png` keeps both names, since
they do not clash. Readers sort pages by name, so chapter 2 comes first. The originals are deleted by
then.

Fix: put the number of the archive in front in this case too, when the names do not sort in the order
the archives were given.

### 3. splitting changes chapter titles

`autosplit` turns the chapter title `Don’t ❤ “Me” #1` into `Don't _ "Me" 1`. `chapter_targets` cleans
names with `secure_filename` and then `unsecure_filename`, while `releases` and `pack` use
`release_filename`, which only changes `/`. `manualsplit` uses the same code.

Fix: use `release_filename` there. `unsecure_filename` can then be deleted.

### 4. `autosplit --limit-to` misses curly brackets

`pack -br curly` writes `{nao}`, but `VolumePattern` only looks for `[nao` and `(nao`.

Fix: add `{` to the bracket set in the pattern.

### 5. `releases` cannot read an omnibus from `shiftname`

`shiftname -vol 1-2` names pages `T - v01-02 - p000`. `releases` does not see a volume in that, warns, and
names the pages `OShot`.

Fix: let `parse_comic_name` read a range, and use its first volume as page names already do.

### 6. `autosplit` calls a split chapter an extra

Chapter `2.1` without a title becomes `01.002.1 - Extra 1.cbz`. Only `2.5` and up are extras. The Python
version does the same.

Fix: in `create_chapter`, add `Extra` only when the decimal is 5 or more.

### 7. `autosplit` skips archives without saying so

In a folder, only `.cbz`, `.cbr` and `.cb7` files are looked at. A `T v02.zip` next to `T v01.cbz` is left
out without a message, although `autosplit "T v02.zip"` works.

Fix: take every file in `collect_all_comics` that `is_archive` accepts.

### 8. `#` is lost in names on Windows

Not run, only read. `secure_filename` drops `#`. With `#` as the separator in the config, chapter `1.5` is
`001#1` and would be written `0011`, which reads as chapter 11.

Fix: keep `#`. Windows allows it in file names.

### 9. accents can block a rename on macOS

A file whose `é` is stored as two characters, as older Macs did, cannot be renamed to the same name with
a normal `é`. `shiftname` says the name is taken by another file. Nothing is changed.

Fix: compare names in one Unicode form in `rename.rs`. This needs a new dependency.

### 10. completion ignores `ZDOTDIR`

`install-completion` always writes `~/.zshrc`. With `ZDOTDIR` set, zsh reads another file and the
completion does not load.

Fix: use the folder in `ZDOTDIR` if it is set.

### 11. small ones

- "Done in" counts the time spent on answering questions.
- Ctrl+C while packing leaves a hidden `.nmanga-*.tmp` file next to the output. It is never read as a page.
- Completion does not offer flags such as `-vol`, and does offer the hidden `simulate-progress`.
- A wrong `bracket_type` in the config is reported as a wrong `--bracket-type`, without naming the config.

## the same as in Python, but surprising

- Running `releases` twice on a folder loses the volume, because the new names are not read back.
- A chapter given as a single page takes every later page. Only `manualsplit` warns about it.
- `autosplit --publisher` cannot read pages that were released with `-pt none`.

## limits

- Names over about 225 bytes cannot be tagged. That comes from `prasasti-gambar`.
- Ctrl+C during a rename leaves some files renamed. Nothing is overwritten.
- See the RAR part of [port-plan.md](port-plan.md) for the archives that cannot be read.

## code to simplify

- `experimentals.png_tag` does nothing here, and nothing in Python either. Remove it from the `config`
  menu, and keep the key when saving.
- `pack` lists `raw` as a mode and then always refuses it. Remove it from the choices.
- Whether a chapter has a page is worked out in `plan_volume_release` and again in `owns` in
  `chapters.rs`. Keep `find_chapter_for_page`.
- `dir_of` is in both `export.rs` and `rename.rs`, and written out again in `chapters.rs` and
  `config.rs`. The lower case comparison of names is in three files. Keep one of each.
- Only tests use `FromStr` of `ExportFormat`, and `page_label`, `number_label`, `is_omnibus` and
  `with_volume` of `ChapterRange`. Delete them, or wait for the GUI if it will use them.

Together this is roughly 130 lines, not counting tests.

## not tested

- Linux and Windows. CI has not run yet.
- The questions of `releases`, `manualsplit` and `config` have no automatic tests.
- RAR files made by real programs.

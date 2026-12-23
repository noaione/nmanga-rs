# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/), and the
project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

The first part of the port of `nao-manga-rls`: names, archives and chapters. Image processing is
not here yet.

### Added

- `releases`, `releasesch`, `shiftname`, `timewizard`, `pack`, `packepub`, `packcomment`,
  `autosplit`, `manualsplit`, `merge`, `calc`, `config`, `install-completion` and `version`, with the
  names and options of the Python version.
- `tag`, `rawtag` and `strip`. They also take `.tif` files.
- `manualsplit` warns about pages that are in no chapter or in more than one, and asks before it
  writes.

### Changed

These are the differences from the Python version.

- Messages have a coloured dot instead of `[INFO]`. The progress bar is thinner.
- Errors say what was being done, why it failed and whether anything was changed.
- `releases`, `releasesch` and `shiftname` check every new name first. If two files would get the same
  name, or a name is taken, nothing is renamed.
- Files are written next to their destination first, so a failure does not leave half a file.
- `pack` and `packepub` rename an old file of the same name, such as to `T v01.cbz.old-1a2b3c4d`, and
  delete it when the new one is complete. After an error the old file gets its name back.
- `merge` does not overwrite a file that is not one of its inputs, and deletes the originals only
  after the result is written.
- `merge` puts the number of the archive in front of every page when two pages have the same name, or
  when the pages would sort in another order than the archives. If an archive has folders that keep its
  pages apart or in order, every page gets its own number instead.
- `manualsplit` does the same for a chapter with pages from several folders.
- `autosplit` also takes zip, rar, 7z and tar files in a folder, not only CBZ, CBR and CB7.
- Splitting keeps chapter titles as they are in the page names.
- "Done in" does not count the time spent on answering questions.
- `shiftname` and `autosplit` sort numbers naturally, so `2` comes before `10`.
- `1.05` is read as `1.5`, while `1.10` stays `1.10` and comes after `1.9`.
- The archive title of a release without a volume has no number, instead of its first chapter.
- `--optimize` of `releases` and `releasesch` stops with a message, as the optimizers are not ported.

### Fixed

- `packcomment` saves the comment.
- `-hq` of `releases` and `releasesch` works. It is the same as `-mq HQ`, and still deprecated.
- `shiftname --spreads-aware` gives a spread the right numbers when no page has its height.
- `manualsplit` in regex mode finds a page number that comes after other text.
- `autosplit` finds titles with characters that cannot be in a file name, such as `Fate/Zero`.
- `autosplit --limit-to` finds a credit in curly brackets.
- `autosplit` no longer calls a part of a split chapter, such as `2.1`, an extra.
- `releases` reads the omnibus volume in names from `shiftname -vol 1-2`.
- A wrong word in the config is reported as such.
- `install-completion` uses `ZDOTDIR` if it is set.
- Pages in a CBZ or CB7 keep the date of their file.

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
- `manualsplit` warns about pages that are in no chapter or in more than one, and asks before it
  writes.

### Changed

These are the differences from the Python version.

- Messages have a coloured dot instead of `[INFO]`. The progress bar is thinner.
- Errors say what was being done, why it failed and whether anything was changed.
- `releases`, `releasesch` and `shiftname` check every new name first. If two files would get the same
  name, or a name is taken, nothing is renamed.
- Files are written next to their destination first, so a failure does not leave half a file.
- `merge` does not overwrite a file that is not one of its inputs, and deletes the originals only
  after the result is written.
- `merge` puts the number of the archive in front of every page when two pages have the same name.
- `shiftname` and `autosplit` sort numbers naturally, so `2` comes before `10`.
- `1.05` is read as `1.5`, while `1.10` stays `1.10` and comes after `1.9`.
- The archive title of a release without a volume has no number, instead of its first chapter.
- `--optimize` of `releases` and `releasesch` stops with a message, as the optimizers are not ported.

### Fixed

- `packcomment` saves the comment.
- `-hq` of `releases` and `releasesch` works. It is the same as `-mq HQ`, and still deprecated.
- `shiftname --spreads-aware` gives a spread the right numbers when no page has its height.
- `manualsplit` in regex mode finds a page number that comes after other text.
- Pages in a CBZ or CB7 keep the date of their file.

# configuration

## config file

Run `nmanga config` to set your defaults interactively, or use the [settings](gui.md#settings) of the window.

The config is stored as JSON at:

- `~/.config/nmanga/config.json` on Linux and macOS
- `%APPDATA%\nmanga\config.json` on Windows

This is the same file the Python version (`nao-manga-rls`) uses, so an existing configuration keeps
working. Unknown keys from Python (such as `executables` or `experimentals`) are kept untouched when
saving, though `nmanga` does not read them: all image operations run in-process and PNG files are
always tagged.

## defaults

| key | default | meaning |
| --- | --- | --- |
| `bracket_type` | `round` | Brackets around the ripper credit in archive names: `round`, `square` or `curly` |
| `ripper_credit` | `nao` | Ripper credit used in filenames |
| `ripper_email` | `noaione@protonmail.ch` | Email written to archive comments and image metadata |
| `chapter_add_c_prefix` | `false` | Add a `c` prefix to chapter numbers, such as `c001` instead of `001` |
| `chapter_special_tag` | `x` | Separator for special chapters, such as `#` for `c001#1` instead of `c001x1` |
| `release_publication_type` | `digital` | Default publication type for `releases` |
| `release_chapter_publication_type` | `digital` | Default publication type for `releasesch` |
| `lq_threshold` | `1500` | Low-quality page height threshold, in pixels |
| `hq_threshold` | `2000` | High-quality page height threshold, in pixels |

### publication types

Used by `release_publication_type`, `release_chapter_publication_type` and `-pt` / `--publication-type`:

| name | image tag | archive tag | meaning |
| --- | --- | --- | --- |
| `digital` | `dig` | `Digital` | Digital manga release (Amazon, Kobo, etc.) |
| `magazine` | `mag` | `c2c` | Magazine release or scanlation batch |
| `scan` | `c2c` | `c2c` | Scanned physical release |
| `web` | `web` | `Digital` | Webcomic release without volume numbering |
| `digital-raw` | `raw-d` | `Digital` | Digital raw release |
| `magazine-raw` | `raw-m` | `c2c` | Magazine raw release |
| `mix` | `mix` | `Digital` | Mixed release format |
| `none` | *(omitted)* | `Digital` | Omit publication type from image filenames |

## shell completion

Turn on completion for your current shell:

```sh
nmanga install-completion
```

Completion supports bash, zsh (respects `ZDOTDIR`), fish and PowerShell 7, and includes multi-letter
short flags such as `-vol`. It writes the same `_NMANGA_COMPLETE` hook as the Python version, so an
existing shell setup keeps working.

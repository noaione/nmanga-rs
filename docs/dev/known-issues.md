# known issues

Bugs, limits and code that could be smaller, first written after reading the code of phase 1 on
2026-12-23. Every bug was seen by running the command on a Mac.

Remove an entry in the commit that fixes it. Add new ones with what you ran and what went wrong.

## bugs

None known.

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
- A binary that you build yourself needs dav1d on the machine it runs on. Those of the release workflow
  have it inside.
- A second Ctrl+C stops at once, and can leave a hidden `.nmanga-*.tmp` file, half an archive or some
  files renamed. An old archive is then still there as `.old-` with 8 random characters.
- When a page crashes the browser of `epub render` on Linux, that page fails after 20 seconds and not at
  once. Chrome did not tell of a crash that a test made on the CI. The next page gets a new browser.
- See the RAR part of [port-plan.md](port-plan.md) for the archives that cannot be read.

## code to simplify

Nothing known.

## not tested

- The questions of `releases`, `manualsplit` and `config` have no automatic tests.
- RAR files made by real programs.
- Completion in fish and PowerShell. bash and zsh were tried by hand.

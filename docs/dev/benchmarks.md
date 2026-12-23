# benchmarks

This measures how fast pages are decoded, in megapixels per second:

```sh
cargo bench -p nmanga-image
```

It draws a gray and a color page of 1600x2400 with some grain, and decodes them from memory in each
format, over and over for a second. Each column is a number of pages decoded at once.

To use your own pages, give a full path. Up to 16 files of each extension are used:

```sh
cargo bench -p nmanga-image -- /path/to/v01
```

- `--threads 1,2,4,8` sets the columns. The default is 1 and the number of cores.
- `--seconds 60` measures longer, to see if the speed holds under load.

Files that compress better decode faster, so compare rows only with the size in mind. A decoder that
already uses several cores for one page, such as that of JPEG XL, gains less from more pages at once.

## results

An Apple M4 with 10 cores, on 2026-12-24:

| format | gray, 1 page | gray, 10 pages | color, 1 page | color, 10 pages |
| --- | --- | --- | --- | --- |
| PNG | 813 | 5847 | 518 | 1734 |
| JPEG | 175 | 963 | 91 | 363 |
| WebP | 163 | 549 | 102 | 548 |
| AVIF | 175 | 1252 | 222 | 1523 |
| JPEG XL | 205 | 477 | 187 | 437 |
| JPEG XL, lossless | 109 | 140 | 224 | 284 |

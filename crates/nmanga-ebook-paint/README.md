# nmanga-ebook-paint

Turns the pages of an EPUB into pixels, without a browser. It is what `nmanga epub render` draws with.

- **Manga**: pages with a fixed size, with text and SVG on top of the art, and rolls.
- **Novels**: text on as many pages as it needs, with tables, floats, columns, flex and grid.
- **Japanese**: vertical text, furigana and emphasis marks. Arabic and Hebrew work too.
- **Fonts** of the book, also WOFF and WOFF2, and those of the system for the rest.

What it cannot draw is an error that says what and where. Scripts never run, and there is no MathML.

## how to use it

It is not on crates.io:

```toml
[dependencies]
nmanga-ebook-paint = { git = "https://github.com/noaione/nmanga-rs" }
```

You give it two things: a function that finds the files of the book, and your image library behind the
`Images` and `Picture` traits. [`examples/library/mod.rs`](examples/library/mod.rs) does that in about 80 lines.

```rust
use nmanga_ebook_paint::{File, Images, Options, Page, PaintError, Painter};

fn first_page(library: impl Images + 'static) -> Result<Page, PaintError> {
    // Keep it for all pages of a book, as it has the fonts.
    let painter = Painter::new(library);
    let text = r#"<html xmlns="http://www.w3.org/1999/xhtml">
        <head><title>1</title><meta name="viewport" content="width=600, height=900"/></head>
        <body><p>Hello!</p></body></html>"#;
    // Gets the path of the document, and the link in it. Unpacking the book is up to you.
    let files = |_document: &str, _link: &str| -> Option<File> { None };
    painter.paint("page.xhtml", text, &files, Options::default())
}
```

A `Page` has the image under the whole page, what is on top of it, and where each word is. `Pixels::flat` makes
one image of both. For a novel, use `Painter::pages` with the size of your `Paper`.

To try it on a page of an unpacked book:

```sh
mkdir out
cargo run --release -p nmanga-ebook-paint --example draw -- out page.xhtml
```

MPL-2.0. How it works is in [epub-plan.md](../../docs/dev/epub-plan.md).

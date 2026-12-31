//! Pages that are drawn, compared with what a browser makes of them.

#[path = "../examples/library/mod.rs"]
mod library;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use nmanga_ebook_paint::{File, Options, Page, PaintError, Painter, Paper, Scale};
use nmanga_image::codec::{self, Image};

use library::Library;

/// So that a test can go on with the image.
trait Whole {
    fn image(&self) -> Result<Image, String>;
}

impl Whole for Page {
    fn image(&self) -> Result<Image, String> {
        library::whole(self)
    }
}

const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255; 3];

/// Red on the left, blue on the right, and green in the middle of the lower half.
const SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 4 2\">\
    <defs><clipPath id=\"half\"><rect y=\"1\" width=\"4\" height=\"1\"/></clipPath></defs>\
    <rect width=\"2\" height=\"2\" fill=\"red\"/><rect x=\"2\" width=\"2\" height=\"2\" fill=\"blue\"/>\
    <g clip-path=\"url(#half)\"><path class=\"line\" d=\"M2 0v2\" stroke=\"#0f0\"/></g></svg>";

/// A gray image of 40x60 pixels that gets lighter to the right.
fn picture() -> Vec<u8> {
    let pixels = (0..60).flat_map(|_| (0..40).map(|x| x * 6)).collect();
    codec::encode_png(&codec::from_pixels(pixels, (40, 60)).unwrap()).unwrap()
}

/// Draws a page of 100x100, with a pixel for each CSS pixel if it has no image.
fn draw(css: &str, body: &str) -> Result<Page, PaintError> {
    draw_as("width=100, height=100", css, body)
}

fn draw_as(view: &str, css: &str, body: &str) -> Result<Page, PaintError> {
    let text = format!(
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>t</title>\
         <meta name=\"viewport\" content=\"{view}\"/><style>{css}</style></head>\
         <body>{body}</body>\n</html>"
    );
    let files = |_: &str, link: &str| {
        let data = match link {
            "a.png" => picture(),
            "font.ttf" => fs::read(font()).ok()?,
            "square.ttf" | "small.woff" | "small.woff2" => fs::read(tests().join(link)).ok()?,
            "a.svg" => format!("<?xml version=\"1.0\"?>\n{SVG}").into_bytes(),
            "red.css" => b"@import 'more.css'; .linked { background: red }".to_vec(),
            "more.css" => b".linked { width: 10px; height: 10px }".to_vec(),
            _ => return None,
        };
        let path = link.to_owned();
        Some(File { path, data })
    };
    let options = Options {
        scale: Scale::Times(1.0),
        ..Options::default()
    };
    Painter::new(Library).paint("page.xhtml", &text, &files, options)
}

fn tests() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

fn font() -> PathBuf {
    tests().join("../../nmanga-gui/fonts/Inter.ttf")
}

fn color(image: &Image, x: usize, y: usize) -> [u8; 3] {
    let (pixels, (width, _)) = codec::rgb8(image).unwrap();
    let at = (y * width as usize + x) * 3;
    [pixels[at], pixels[at + 1], pixels[at + 2]]
}

/// Checks the colors at some places of a page.
fn check(css: &str, body: &str, places: &[(usize, usize, [u8; 3])]) {
    let page = draw(css, body).unwrap_or_else(|error| panic!("{body}: {error}"));
    let image = page.image().unwrap();
    for &(x, y, expected) in places {
        assert_eq!(color(&image, x, y), expected, "{x},{y} of {css} {body}");
    }
}

/// `text.tsv` has the place of each word of `text.xhtml` in Chromium 159, on macOS.
#[test]
fn text_is_where_a_browser_has_it() {
    let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let text = fs::read_to_string(folder.join("text.xhtml")).unwrap();
    let files = |_: &str, link: &str| {
        let data = fs::read(folder.join(link)).ok()?;
        let path = link.to_owned();
        Some(File { path, data })
    };
    let page = Painter::new(Library)
        .paint("text.xhtml", &text, &files, Options::default())
        .unwrap();
    assert_eq!(page.image().unwrap().size(), (1875, 2500), "300 DPI");

    let mut left = page.words;
    let expected = fs::read_to_string(folder.join("text.tsv")).unwrap();
    for line in expected.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        let numbers: Vec<f64> = parts[..4].iter().map(|one| one.parse().unwrap()).collect();
        let found = left.iter().position(|word| {
            let place = [word.x, word.y, word.width, word.height];
            word.text.to_lowercase() == parts[4].to_lowercase()
                && place.iter().zip(&numbers).all(|(a, b)| (a - b).abs() < 0.1)
        });
        let found = found.unwrap_or_else(|| panic!("no word at {line}, but {left:?}"));
        left.remove(found);
    }
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn an_image_that_is_all_of_the_page_keeps_its_pixels() {
    let image = "<div style=\"position: absolute; overflow: hidden; width: 20px; height: 30px\">\
                 <img src=\"a.png\" style=\"position: absolute; height: 100%; z-index: -1\"/>";
    let original = codec::open_bytes(picture()).unwrap();
    let whole = |more: &str| {
        let body = format!("{image}{more}</div>");
        draw_as("width=20,height=30", "body { background: white }", &body).unwrap()
    };

    let page = whole("");
    assert!(page.over.is_none());
    assert_eq!(
        page.image().unwrap().tobytes().unwrap(),
        original.tobytes().unwrap()
    );

    // What is on top only changes its own pixels, and the page only has colors if that has some.
    for (shade, expected) in [("#ffffff", WHITE), ("#ff0000", RED)] {
        let style = format!("position: absolute; background: {shade}; width: 5px; height: 5px");
        let page = whole(&format!("<div style=\"{style}\"/>")).image().unwrap();
        assert_eq!(page.size(), (40, 60));
        assert_eq!(codec::is_stored_gray(&page), expected == WHITE);
        assert_eq!(color(&page, 9, 9), expected);
        assert_eq!(color(&page, 10, 9), [60; 3]);
        assert_eq!(color(&page, 39, 59), [234; 3]);
    }
}

#[test]
fn boxes_are_where_the_rules_say() {
    let css = "div { width: 20px; height: 20px } .r { background: red } .g { background: #0f0 }
               .b { background: rgb(0 0 255) } .a { position: absolute }";
    // Margins that touch are one, and also those of a parent and its first child.
    let body = "<div class=\"r\" style=\"margin: 10px\"/><section style=\"margin-top: 5px\">\
                <div class=\"g\" style=\"margin: 15px 10px\"/></section>";
    check(
        css,
        body,
        &[
            (10, 9, WHITE),
            (10, 10, RED),
            (29, 29, RED),
            (30, 29, WHITE),
            (10, 44, WHITE),
            (10, 45, GREEN),
            (10, 64, GREEN),
            (10, 65, WHITE),
        ],
    );
    // The number says who is on top, and then the order in the document.
    let body = "<div class=\"a r\" style=\"z-index: 1; left: 0\"/>\
                <div class=\"a g\" style=\"left: 10px; top: 0\"/>\
                <div class=\"a b\" style=\"left: 20px; top: 0\"/>\
                <div class=\"g\" style=\"width: 100px\"/>";
    check(css, body, &[(15, 5, RED), (25, 5, BLUE), (45, 5, GREEN)]);
    // From the right and bottom, and between two sides.
    let body = "<div class=\"a r\" style=\"right: 5px; bottom: 5px\"/>\
                <div class=\"a g\" style=\"left: 10px; right: 50%; width: auto; top: 0\"/>";
    check(
        css,
        body,
        &[
            (94, 94, RED),
            (95, 94, WHITE),
            (75, 75, RED),
            (10, 5, GREEN),
            (49, 5, GREEN),
            (50, 5, WHITE),
        ],
    );
    // Cut off, turned, and lighter as one.
    let body = "<div class=\"a\" style=\"overflow: hidden\">\
                <div class=\"r\" style=\"width: 50px\"/></div>\
                <div class=\"a g\" style=\"left: 50px; top: 50px; height: 4px; width: 40px;\
                transform: rotate(90deg)\"/>\
                <div class=\"a r\" style=\"top: 80px; opacity: 0.5\"><div class=\"b\"/></div>";
    check(
        css,
        body,
        &[
            (19, 5, RED),
            (20, 5, WHITE),
            (70, 35, GREEN),
            (55, 52, WHITE),
        ],
    );
    let page = draw(css, body).unwrap().image().unwrap();
    let [r, g, b] = color(&page, 5, 85);
    assert!(
        r.abs_diff(128) <= 1 && g.abs_diff(128) <= 1 && b == 255,
        "{r} {g} {b}"
    );
    // Borders are outside of the width, or inside of it with `border-box`.
    let body = "<div class=\"r\" style=\"border: 5px solid blue\"/>\
                <div class=\"r\" style=\"border: 5px solid blue; box-sizing: border-box\"/>";
    check(
        css,
        body,
        &[
            (4, 4, BLUE),
            (5, 5, RED),
            (29, 29, BLUE),
            (19, 40, BLUE),
            (20, 40, WHITE),
        ],
    );
}

#[test]
fn the_right_rule_wins() {
    let square = "p { margin: 0; width: 10px; height: 10px; background: blue }";
    let body = "<section><p class=\"one two\" id=\"three\" title=\"some words\"/></section>";
    for (rules, expected) in [
        ("p { background: red }", RED),
        ("p.one { background: red } p { background: lime }", RED),
        (
            "#three { background: red } p.one.two { background: lime }",
            RED,
        ),
        (
            "p { background: red !important } #three { background: lime }",
            RED,
        ),
        ("section > p { background: red }", RED),
        ("body section p:first-child { background: red }", RED),
        ("[title~=words], .none { background: red }", RED),
        ("p:not(.none) { background: red }", RED),
        (
            "p:not(.one), body > p, p + p, p:hover { background: red }",
            BLUE,
        ),
        (
            "@media screen and (max-width: 200px) { p { background: red } }",
            RED,
        ),
        (
            "@media print, (min-width: 200px) { p { background: red } }",
            BLUE,
        ),
        (
            "p { background: nonsense; color: ; } p { background: red }",
            RED,
        ),
        ("p { background: red; width: 10 }", RED),
        ("p, p:nonsense { background: red }", BLUE),
        // Not in the way if another one wins.
        (
            "p { display: -webkit-box } p.one { display: block; background: red }",
            RED,
        ),
        ("section { color: red } p { background: currentColor }", RED),
    ] {
        check(&format!("{square} {rules}"), body, &[(5, 5, expected)]);
    }
    check(
        "@import url(red.css);",
        "<p class=\"linked\" style=\"margin: 0\"/>",
        &[(9, 9, RED), (10, 9, WHITE)],
    );
}

#[test]
fn a_style_sheet_can_add_text_and_boxes() {
    // Without the spaces.
    let text = |css: &str, body: &str| {
        let page = draw(css, body).unwrap_or_else(|error| panic!("{body}: {error}"));
        let all: Vec<_> = page.words.into_iter().map(|word| word.text).collect();
        all.concat()
    };
    for (css, body, expected) in [
        ("p::before { content: 'A' ' B ' }", "<p>c</p>", "ABc"),
        (
            "p:after { content: ' ' attr(title) }",
            "<p title=\"x\">c</p>",
            "cx",
        ),
        (
            "p::before { content: 'A' } p.no::before { content: none }",
            "<p class=\"no\">c</p>",
            "c",
        ),
        // `*` and `:first-child` are only for what is in the document.
        (
            "* { display: none } html, body, p { display: block } p::before { content: 'A ' }",
            "<p>c</p>",
            "Ac",
        ),
        (
            "p::before { content: 'A ' } b:first-child { display: none }",
            "<p><b>c</b>d</p>",
            "Ad",
        ),
        ("", "<p><q>a <q>b</q></q></p>", "“a‘b’”"),
        ("", "<p lang=\"ja\"><q>a</q></p>", "「a」"),
        (
            "q { quotes: '(' ')' }",
            "<p><q>a <q>b</q></q></p>",
            "(a(b))",
        ),
        ("q { quotes: none }", "<p><q>a</q></p>", "a"),
        (
            "p::before { content: no-open-quote } p::after { content: close-quote }",
            "<p>a<q>b</q></p>",
            "a‘b’”",
        ),
        (
            "body { counter-reset: a } p { counter-increment: a } p.no { display: none } \
             p::before { content: counter(a, upper-roman) '.' }",
            "<p>x</p><p class=\"no\">x</p><p>x</p><p style=\"counter-set: a 9\">x</p>",
            "I.xII.xIX.x",
        ),
        // One in the other, and one that starts again next to it.
        (
            "ol { counter-reset: a } li { display: block; counter-increment: a } \
             li::before { content: counters(a, '.') ' ' }",
            "<ol><li>x<ol><li>y</li><li>y</li></ol></li><li>x</li></ol><ol><li>z</li></ol>",
            "1x1.1y1.2y2x1z",
        ),
        (
            "p::before { content: counter(a, lower-greek) counter(a, hiragana) counter(a, katakana-iroha) \
             counter(a, cjk-decimal) counter(a, cjk-heavenly-stem) counter(a, japanese-informal) }",
            "<p style=\"counter-set: a 10\">x</p><p style=\"counter-set: a 120\">x</p>",
            "κこヌ一〇癸十xδωいねロノ一二〇一二〇百二十x",
        ),
        // One that nothing started, and one that starts twice.
        (
            "p::before { content: counter(a) counters(a, '.', disc) }",
            "<p>x</p>",
            "0•x",
        ),
        (
            "p { counter-reset: a 3 a 5; counter-increment: a -7 } p::before { content: counter(a) }",
            "<p>x</p>",
            "-2x",
        ),
    ] {
        assert_eq!(text(css, body), expected, "{css} {body}");
    }
    check(
        "body { margin: 0 } div::before { content: ''; display: block; height: 10px; background: red } \
         div { position: relative; height: 40px } \
         div::after { content: ''; position: absolute; right: 0; bottom: 0; width: 10px; height: 10px; \
         background: blue }",
        "<div/>",
        &[
            (50, 5, RED),
            (50, 15, WHITE),
            (95, 35, BLUE),
            (85, 35, WHITE),
        ],
    );
}

#[test]
fn a_page_says_what_it_cannot_draw() {
    for (css, body, message) in [
        (
            "p { display: -webkit-box }",
            "<p class=\"a\">x</p>",
            "`display: -webkit-box` in <p class=\"a\">",
        ),
        (
            "p { -webkit-box-reflect: below 2px }",
            "<p/>",
            "`box-reflect: below 2px`",
        ),
        (
            "p { -webkit-mask-box-image: url(a.png) }",
            "<p/>",
            "`mask-box-image: url(a.png)`",
        ),
        (
            "p { list-style-image: linear-gradient(red, blue) }",
            "<p/>",
            "`list-style-image: linear-gradient(red, blue)`",
        ),
        (
            "p { width: 9px } b { border-image: linear-gradient(red, blue) 1 }",
            "<p><b>a a</b></p>",
            "a `border-image` in more than one line in <b>",
        ),
        (
            "html { writing-mode: vertical-rl } p { writing-mode: vertical-lr }",
            "<p>x</p>",
            "`vertical-lr` text in a block of `vertical-rl` in <p>",
        ),
        (
            "div { columns: 2 }",
            "<div><div>x</div></div>",
            "columns in columns in <div>",
        ),
        (
            "section { columns: 2 } h1 { column-span: all }",
            "<section><div><h1>x</h1></div></section>",
            "`column-span` deeper in columns in <h1>",
        ),
        (
            "p { z-index: calc(1 + 2) }",
            "<p/>",
            "`z-index: calc(1 + 2)`",
        ),
        (
            "p { -webkit-writing-mode: vertical-rl; display: table-cell }",
            "<p/>",
            "text that goes another way and is not in a line in <p>",
        ),
        (
            "div { width: 99px; height: 99px; background-image: linear-gradient(red, blue); \
             background-size: 0.1px 0.1px }",
            "<div/>",
            "a gradient that is there so often",
        ),
        (
            "p::first-letter { filter: grayscale(1) }",
            "<p>x</p>",
            "in `::first-letter` of <p>",
        ),
        (
            "p { counter-reset: reversed(a) 4 }",
            "<p/>",
            "`counter-reset: reversed(a) 4` in <p>",
        ),
        ("@scope (.card) { p { color: red } }", "<p/>", "`@scope`"),
        (
            "",
            "<table><tr>x<td/></tr></table>",
            "text next to the cells in <tr>",
        ),
        (
            "p { display: table-cell }",
            "<p>x</p>",
            "a part of a table that is not in one in <p>",
        ),
        (
            "",
            "<svg viewBox=\"0 0 1 1\"><foreignObject/></svg>",
            "a part of an SVG that is not one in <foreignObject>",
        ),
        (
            "text { font-variant: small-caps }",
            "<svg viewBox=\"0 0 9 9\"><text>x</text></svg>",
            "`font-variant: small-caps` in an SVG",
        ),
        (
            "",
            "<svg viewBox=\"0 0 9 9\"><text font-family=\"None of These\">x</text></svg>",
            "`None of These` is not in the book",
        ),
        (
            "@font-face { font-family: S; src: url(square.ttf) } text { font: bold 9px S }",
            "<svg viewBox=\"0 0 9 9\"><text>一</text></svg>",
            "bold or slanted text with a font that has no such letters in an SVG",
        ),
        ("", "<video/>", "the element in <video>"),
        ("", "<img src=\"none.png\"/>", "the image none.png"),
        ("@import 'none.css';", "", "the style sheet none.css"),
        (
            "p { font-family: 'None of These' }",
            "<p>x</p>",
            "`None of These` is not in the book",
        ),
        ("", "<p>x", "not valid XML"),
        ("", "&nothing;", "not valid XML"),
    ] {
        let error = draw(css, body).err().map(|error| error.to_string());
        let error = error.unwrap_or_else(|| panic!("{css} {body} is drawn"));
        assert!(error.contains(message), "{error} for {css} {body}");
    }
    // What cannot be seen does not matter.
    for (css, body) in [
        (
            "p { float: none; filter: none; cursor: pointer; page-break-after: always }",
            "<p/>",
        ),
        ("p { display: none; float: left }", "<p><video/></p>"),
        (
            "p.none { display: -webkit-box } p.none::before { content: 'x' }",
            "<p/>",
        ),
        (
            "@page { margin: 0 } @keyframes a { from { color: red } }",
            "<p/>",
        ),
    ] {
        assert!(draw(css, body).is_ok(), "{css} {body}");
    }
}

#[test]
fn a_font_that_does_not_fit_is_an_error() {
    let face = "@font-face { font-family: A; src: url(font.ttf) } p { font-family: A }";
    let message = |css: &str, body: &str| {
        let error = draw(&format!("{face} {css}"), body).err();
        error.map(|error| error.to_string()).unwrap_or_default()
    };
    assert_eq!(message("", "<p>words</p>"), "");
    // Bold and slanted letters are made from the normal ones.
    assert_eq!(message("p { font-weight: bold }", "<p>a <i>b</i></p>"), "");
    assert!(message("", "<p>\u{E123}</p>").contains("U+E123"));
}

#[test]
fn fonts_can_be_packed() {
    for link in ["font.ttf", "small.woff", "small.woff2"] {
        let css = format!("@font-face {{ font-family: A; src: url({link}) }} p {{ font: 14px A }}");
        let page = draw(&css, "<p>abc</p>").unwrap_or_else(|error| panic!("{link}: {error}"));
        let word = &page.words[0];
        assert!((word.width - 24.5).abs() < 0.5, "{link} {word:?}");
    }
}

#[test]
fn shapes_are_drawn_from_an_svg() {
    let expected = [
        (5, 5, RED),
        (55, 5, BLUE),
        (45, 30, GREEN),
        (55, 30, GREEN),
        (95, 45, BLUE),
        (5, 55, WHITE),
    ];
    let css = "svg, img { display: block }";
    check(css, SVG, &expected);
    check(css, "<img src=\"a.svg\"/>", &expected);
    let escaped = SVG
        .replace('#', "%23")
        .replace('<', "&lt;")
        .replace('"', "'");
    let link = format!("<img src=\"data:image/svg+xml,{escaped}\"/>");
    check(css, &link, &expected);
    // The rules of the page are for it too, but not for one in a file of its own.
    let css = "svg, img { display: block } .line { stroke: red }";
    check(css, SVG, &[(55, 30, RED)]);
    check(css, "<img src=\"a.svg\"/>", &[(55, 30, GREEN)]);
    // An image in one with shapes.
    let body = "<svg viewBox=\"0 0 100 100\"><rect width=\"9\" height=\"9\" fill=\"red\"/>\
                <image x=\"50\" width=\"40\" height=\"60\" href=\"a.png\"/></svg>";
    let page = draw("", body).unwrap().image().unwrap();
    assert_eq!(color(&page, 5, 5), RED);
    assert!(color(&page, 60, 30)[0].abs_diff(60) < 4);
}

#[test]
fn a_gradient_is_behind_a_box() {
    let one = |rules: &str, expected: &[(usize, usize, [u8; 3])]| {
        let css = format!("div {{ width: 100px; height: 80px; color: red; {rules} }}");
        check(&css, "<div/>", expected);
    };
    // Lines on two sides of each square, as in the tests of the W3C.
    let grid = "background-color: lime; background-size: 20px 40px; background-image: \
                linear-gradient(currentColor 2px, transparent 2px), \
                linear-gradient(to right, blue 2px, transparent 2px)";
    let expected = [(10, 0, RED), (21, 41, RED), (21, 20, BLUE), (81, 79, BLUE)];
    one(grid, &expected);
    one(grid, &[(10, 20, GREEN), (99, 79, GREEN), (10, 85, WHITE)]);
    // Without a place, a color is in the middle of the ones around it.
    let three = "background: linear-gradient(to left, red, lime, blue)";
    one(three, &[(50, 5, [3, 252, 0])]);
    let halves = "background-image: linear-gradient(90deg, red 50%, blue 0)";
    one(halves, &[(49, 40, RED), (50, 40, BLUE)]);
    // The line to a corner has the other two corners in its middle.
    let corner = "background-image: linear-gradient(to top right, red 50%, blue 0)";
    one(
        corner,
        &[(3, 5, RED), (6, 2, BLUE), (93, 78, RED), (98, 75, BLUE)],
    );
    let once = "background-image: linear-gradient(red, red); background-size: 50% 25%; \
                background-position: right bottom; background-repeat: no-repeat";
    one(
        once,
        &[
            (49, 70, WHITE),
            (50, 60, RED),
            (75, 59, WHITE),
            (99, 79, RED),
        ],
    );
    // No pixel is missing where the corners of four of them meet in it.
    let css = "div { width: 90px; height: 90px; background-image: linear-gradient(red, red); \
               background-size: 7.4px 7.4px }";
    let page = draw(css, "<div/>").unwrap().image().unwrap();
    assert!((0..90 * 90).all(|at| color(&page, at % 90, at / 90) == RED));
    // The one of `body` is behind all of the page, and starts where `html` does.
    let css = "html { height: 50px } body { background: linear-gradient(red 50%, blue 50%) }";
    check(
        css,
        "",
        &[(5, 24, RED), (5, 25, BLUE), (99, 74, RED), (99, 99, BLUE)],
    );
}

#[test]
fn an_svg_has_text() {
    let face = "@font-face { font-family: S; src: url(square.ttf) } svg { display: block }";
    // The font and the color are those of the page around it, and a rule or an attribute is first.
    let css = format!("{face} body {{ font: 20px S; color: red }} .other {{ fill: blue }}");
    let body = "<svg viewBox=\"0 0 100 100\"><g fill=\"currentColor\">\
                <text x=\"10\" y=\"40\">一<tspan class=\"other\">二</tspan></text>\
                <text x=\"90\" y=\"80\" text-anchor=\"end\" font-size=\"40\" fill=\"lime\">三</text>\
                </g></svg>";
    let expected = [
        (5, 32, WHITE),
        (20, 32, RED),
        (40, 32, BLUE),
        (60, 32, WHITE),
        (45, 65, WHITE),
        (70, 65, GREEN),
    ];
    check(&css, body, &expected);
    // One in a file has only what is in it.
    let link = format!(
        "<img src=\"data:image/svg+xml,&lt;svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 100'>\
         &lt;style>{} text {{ font: 20px S; fill: blue }}&lt;/style>\
         &lt;text x='10' y='40'>一&lt;/text>&lt;/svg>\"/>",
        &face[..face.find(" svg").unwrap()]
    );
    check(
        "img { display: block }",
        &link,
        &[(20, 32, BLUE), (40, 32, WHITE)],
    );
}

#[test]
fn a_document_that_is_an_svg_is_drawn() {
    let text = "<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" \
                viewBox=\"0 0 20 30\"><image width=\"20\" height=\"30\" xlink:href=\"a.png\"/></svg>";
    let asked = AtomicUsize::new(0);
    let files = |base: &str, link: &str| {
        assert_eq!((base, link), ("page.svg", "a.png"));
        asked.fetch_add(1, Ordering::Relaxed);
        let path = link.to_owned();
        Some(File {
            path,
            data: picture(),
        })
    };
    let page = Painter::new(Library).paint("page.svg", text, &files, Options::default());
    let page = page.unwrap();
    assert_eq!(page.view, (20.0, 30.0));
    assert_eq!(page.image().unwrap().size(), (40, 60));
    let options = Options {
        scale: Scale::Width(30),
        ..Options::default()
    };
    let small = Painter::new(Library).paint("page.svg", text, &files, options);
    assert_eq!(small.unwrap().image().unwrap().size(), (30, 45));
    assert!(page.over.is_none() && asked.load(Ordering::Relaxed) > 0);
}

#[test]
fn the_black_of_a_press_becomes_black() {
    let text = "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>t</title>\
         <meta name=\"viewport\" content=\"width=60, height=10\"/>\
         <style>@font-face { font-family: S; src: url(square.ttf) }\
         body { margin: 0; font: 10px/10px S; color: #231f20 } u { text-decoration: none; color: #333 }\
         b { font-weight: normal; color: transparent; background: #231815 }\
         i { font-style: normal; color: #1d1d1b }</style></head>\
         <body>一<u>一</u><b>一</b><i>一</i></body></html>";
    let files = |_: &str, link: &str| {
        let data = fs::read(tests().join(link)).ok()?;
        let path = link.to_owned();
        Some(File { path, data })
    };
    let options = Options {
        scale: Scale::Times(1.0),
        ..Options::default()
    };
    let colors = |fix_black: bool| {
        let mut painter = Painter::new(Library);
        painter.fix_black = fix_black;
        let page = painter.paint("page.xhtml", text, &files, options);
        let page = page.unwrap().image().unwrap();
        [5, 15, 25, 35].map(|x| color(&page, x, 5))
    };
    // Gray that is meant to be gray stays.
    assert_eq!(colors(true), [[0; 3], [51; 3], [0; 3], [0; 3]]);
    let paper = [[35, 31, 32], [51; 3], [35, 24, 21], [29, 29, 27]];
    assert_eq!(colors(false), paper);
}

#[test]
fn a_border_on_one_side_follows_round_corners() {
    let css = "body { margin: 0 } div { width: 40px; height: 50px; border-left: 10px solid red; \
               border-radius: 20px; background: blue }";
    let places = [
        (1, 1, WHITE),
        (2, 25, RED),
        (12, 25, [0, 0, 255]),
        (48, 1, WHITE),
    ];
    check(css, "<div/>", &places);
}

#[test]
fn each_side_of_a_border_has_its_color() {
    let css = "body { margin: 0 } div { width: 60px; height: 60px; border: 20px solid; \
        border-color: red lime blue black }";
    let [black, dark, light] = [[0; 3], [84; 3], [168; 3]];
    let sides = [
        (50, 5, RED),
        (95, 50, GREEN),
        (50, 95, BLUE),
        (5, 50, black),
    ];
    check(css, "<div/>", &sides);
    let round = "<div style='border-radius: 40px'/>";
    check(css, round, &sides);
    // They meet on the line between the corners of the box and of what is in it.
    check(
        css,
        round,
        &[
            (2, 2, WHITE),
            (22, 15, RED),
            (15, 22, black),
            (77, 15, RED),
            (15, 78, black),
        ],
    );
    // Black has no shadow, so both of its sides are lighter.
    let css = "body { margin: 0 } div { width: 80px; height: 80px; border: 10px inset black }";
    let places = [
        (50, 5, dark),
        (5, 50, dark),
        (95, 50, light),
        (50, 95, light),
    ];
    check(css, "<div/>", &places);
    let groove = [
        (50, 2, dark),
        (50, 7, light),
        (97, 50, light),
        (92, 50, dark),
    ];
    check(css, "<div style='border-style: groove'/>", &groove);
    // The light also comes from the top left if the text is vertical.
    let css = format!("{css} html {{ writing-mode: vertical-rl }}");
    check(&css, "<div/>", &places);
}

#[test]
fn an_image_with_its_own_size_keeps_its_pixels() {
    // Every second pixel is black, which would become gray between two pixels of the page.
    let pixels: Vec<u8> = (0..20 * 20)
        .map(|at| if (at % 20 + at / 20) % 2 == 0 { 0 } else { 255 })
        .collect();
    let image = codec::from_pixels(pixels, (20, 20)).unwrap();
    let image = codec::encode_png(&image).unwrap();
    let files = |_: &str, link: &str| {
        let path = link.to_owned();
        Some(File {
            path,
            data: image.clone(),
        })
    };
    let options = Options {
        scale: Scale::Times(1.0),
        ..Options::default()
    };
    for body in [
        "<img src=\"a.png\" style=\"position: absolute; left: 10.3px; top: 4.4px\"/>",
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 60 40\" width=\"60\" height=\"40\" \
         style=\"display: block\"><image x=\"10\" y=\"4\" width=\"20\" height=\"20\" href=\"a.png\"/>\
         <rect width=\"9\" height=\"3\" fill-opacity=\"0\"/></svg>",
    ] {
        let text = format!(
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>t</title>\
             <meta name=\"viewport\" content=\"width=60, height=40\"/></head>\
             <body style=\"margin: 0\">{body}</body></html>"
        );
        let page = Painter::new(Library).paint("page.xhtml", &text, &files, options);
        let page = page.unwrap().image().unwrap();
        for (x, y) in [(10, 4), (11, 4), (29, 23), (28, 23), (17, 12)] {
            let expected = if (x + y) % 2 == 0 { [0; 3] } else { WHITE };
            assert_eq!(color(&page, x, y), expected, "{x},{y} of {body}");
        }
        assert_eq!(
            [color(&page, 9, 4), color(&page, 30, 23)],
            [WHITE; 2],
            "{body}"
        );
    }
}

#[test]
fn a_page_with_a_small_image_keeps_the_scale_it_was_asked_for() {
    let files = |_: &str, link: &str| {
        let path = link.to_owned();
        Some(File {
            path,
            data: picture(),
        })
    };
    let draw = |style: &str| {
        let text = format!(
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>t</title>\
             <meta name=\"viewport\" content=\"width=100, height=100\"/></head>\
             <body style=\"margin: 0\"><img src=\"a.png\" style=\"{style}\"/><p>text</p></body></html>"
        );
        let page = Painter::new(Library)
            .paint("page.xhtml", &text, &files, Options::default())
            .unwrap();
        page.image().unwrap().size()
    };
    // 300 DPI stays 300 DPI, although the image has only one pixel for each CSS pixel.
    assert_eq!(draw("width: 40px; height: 60px"), (313, 313));
    // An image with more pixels than that can still make the page sharper.
    assert_eq!(draw("width: 10px; height: 15px"), (400, 400));
}

/// A test has a small stack, as a thread that draws pages has.
#[test]
fn odd_pages_do_not_take_all_of_the_stack_or_memory() {
    for style in [
        "",
        "display: inline-block",
        "position: absolute",
        "float: left",
        "opacity: 0.9; padding: 1px",
    ] {
        let nested = |depth: usize| {
            let open = format!("<div style=\"{style}\">").repeat(depth);
            draw("", &format!("{open}{}", "</div>".repeat(depth)))
        };
        assert!(nested(115).is_ok(), "{style}");
        let error = nested(300).err().map(|error| error.to_string());
        assert!(error.is_some_and(|error| error.contains("inside of each other")));
    }
    for style in [
        "display: flex",
        "display: flex; flex-direction: column; align-items: baseline",
        "display: grid",
        "display: inline-flex",
    ] {
        let nested = |depth: usize| {
            let open = format!("<div style=\"{style}\">").repeat(depth);
            draw("", &format!("{open}x{}", "</div>".repeat(depth)))
        };
        assert!(nested(40).is_ok(), "{style}");
        let error = nested(41).err().map(|error| error.to_string());
        assert!(error.is_some_and(|error| error.contains("in each other")));
    }
    let tables = format!(
        "{}{}",
        "<table><tr><td>".repeat(38),
        "</td></tr></table>".repeat(38)
    );
    assert!(draw("", &tables).is_ok());
    let huge = "<img src=\"a.png\" style=\"width: 9000000px; height: 9000000px\"/>";
    let page = draw("", huge).unwrap().image().unwrap();
    assert_eq!(page.size(), (100, 100));
}

/// Draws text that flows on pages that have 200x100 inside of their margins, with lines of 10 pixels.
fn flow(css: &str, body: &str) -> Result<Vec<Page>, PaintError> {
    let text = format!(
        "<html xmlns=\"http://www.w3.org/1999/xhtml\"><head><title>t</title><style>\
         @font-face {{ font-family: A; src: url(font.ttf) }} body {{ font: 8px/10px A }}\
         p {{ margin: 0 }} {css}</style></head><body>{body}</body></html>"
    );
    let files = |_: &str, link: &str| {
        let data = match link {
            "a.png" => picture(),
            "font.ttf" => fs::read(font()).ok()?,
            "square.ttf" => fs::read(tests().join(link)).ok()?,
            _ => return None,
        };
        let path = link.to_owned();
        Some(File { path, data })
    };
    let paper = Paper {
        size: (250, 150),
        dpi: 96.0,
        margin: 0.1,
    };
    let painter = Painter::new(Library);
    let count = painter.count("page.xhtml", &text, &files, &paper)?;
    let mut pages = Vec::new();
    painter.pages(
        "page.xhtml",
        &text,
        &files,
        &paper,
        |_| true,
        |number, page| {
            assert_eq!(number, pages.len());
            pages.push(page);
            Ok(())
        },
    )?;
    assert_eq!(count, pages.len(), "{body}");
    Ok(pages)
}

/// The words on each page.
fn text(pages: &[Page]) -> Vec<String> {
    let words = |page: &Page| {
        let words = page.words.iter().map(|word| word.text.as_str());
        words
            .filter(|word| !word.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    pages.iter().map(words).collect()
}

#[test]
fn text_goes_on_as_many_pages_as_it_needs() {
    let all: Vec<String> = (0..2000).map(|number| format!("w{number}")).collect();
    let body: String = all
        .chunks(70)
        .map(|part| format!("<p>{}</p>", part.join(" ")))
        .collect();
    let pages = flow("p { margin: 7px 0; padding: 1px }", &body).unwrap();
    assert!(pages.len() > 10);
    assert_eq!(text(&pages).join(" "), all.join(" "));
    for page in &pages {
        assert_eq!(page.image().unwrap().size(), (250, 150));
        for word in &page.words {
            assert!(word.x >= 24.9 && word.x + word.width <= 225.1, "{word:?}");
            assert!(word.y >= 23.9 && word.y + word.height <= 126.1, "{word:?}");
        }
    }
}

#[test]
fn a_margin_at_a_forced_break_keeps_its_percentage() {
    let top = |margin: &str| {
        let css = format!("div {{ break-before: always; margin-top: {margin} }}");
        let pages = flow(&css, "<div>a</div><div>b</div>").unwrap();
        let word = pages[1].words.iter().find(|word| word.text == "b").unwrap();
        word.y
    };
    assert!((top("10%") - top("20px")).abs() < 0.01);
}

#[test]
fn a_page_ends_where_it_should() {
    let lines = |names: std::ops::Range<usize>| {
        let all: Vec<String> = names.map(|name| format!("l{name}")).collect();
        format!("<p>{}</p>", all.join("<br/>"))
    };
    let nine = lines(0..9);
    for (css, body, expected) in [
        // Two lines at least are on both sides of the end of a page, or none.
        ("", format!("{nine}{}", lines(20..23)), vec![9, 3]),
        ("", format!("{nine}{}", lines(20..24)), vec![9, 4]),
        ("", format!("{}{}", lines(0..8), lines(20..23)), vec![8, 3]),
        ("", format!("{}{}", lines(0..8), lines(20..24)), vec![10, 2]),
        (
            "p { orphans: 1; widows: 1 }",
            format!("{nine}{}", lines(20..23)),
            vec![10, 2],
        ),
        // As many pages as it takes if a text is longer than one.
        ("", lines(0..21), vec![10, 9, 2]),
        // A title goes with what is after it.
        (
            "h2 { font-size: 8px; margin: 0 }",
            format!("{nine}<h2>t</h2>{nine}"),
            vec![9, 10],
        ),
        (
            "div { break-inside: avoid }",
            format!("{}<div>{nine}</div>", lines(0..2)),
            vec![2, 9],
        ),
        // Where the book says so, also from the inside.
        (
            "b { display: block; page-break-before: always }",
            format!("{}<div><b>x</b></div>{}", lines(0..1), lines(1..2)),
            vec![1, 2],
        ),
        (
            "b { display: block; page-break-after: always }",
            format!("<b>x</b>{}<b>y</b>", lines(1..2)),
            vec![1, 2],
        ),
        // Nothing can be seen on another page.
        ("body { height: 500px }", lines(0..2), vec![2]),
        ("", String::new(), vec![0]),
    ] {
        let found = text(&flow(css, &body).unwrap());
        let counts: Vec<usize> = found
            .iter()
            .map(|page| page.split_whitespace().count())
            .collect();
        assert_eq!(counts, expected, "{css} {body}");
    }
}

#[test]
fn what_is_cut_is_on_both_pages() {
    let lines = "x<br/>".repeat(12);
    let css = "div { background: red; border: 5px solid blue } p { orphans: 1; widows: 1 }";
    let pages = flow(css, &format!("<div><p>{lines}</p></div>")).unwrap();
    assert_eq!(pages.len(), 2);
    let images: Vec<Image> = pages.iter().map(|page| page.image().unwrap()).collect();
    // The border is only where the box starts and ends, and nothing is below the last line.
    for (page, x, y, expected) in [
        (0, 100, 27, BLUE),
        (0, 27, 100, BLUE),
        (0, 100, 118, RED),
        (0, 100, 122, WHITE),
        (1, 100, 26, RED),
        (1, 100, 57, BLUE),
        (1, 100, 62, WHITE),
    ] {
        assert_eq!(
            color(&images[page], x, y),
            expected,
            "page {page} at {x} {y}"
        );
    }
    // An image is as large as it can be, and is never cut.
    let css = "img { display: block; height: 400px }";
    let pages = flow(css, "<p>a</p><img src=\"a.png\"/><p>b</p>").unwrap();
    assert_eq!(text(&pages), ["a", "", "b"]);
    assert_eq!(
        flow("", "<p><img src=\"a.png\" height=\"400\"/></p>")
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_list_shorthand_keeps_a_string_marker() {
    let shown = |css: &str| {
        let page = draw(css, "<ul><li>one</li></ul>").unwrap();
        text(&[page]).concat()
    };
    assert_eq!(shown("ul { list-style: 'X' inside }"), "Xone");
    // A longhand type replaces an inherited string marker.
    let page = draw(
        "ul { list-style: 'X' inside } li { list-style-type: disc }",
        "<ul><li>one</li></ul>",
    )
    .unwrap();
    assert!(!text(&[page]).concat().contains('X'));
}

#[test]
fn lists_have_markers() {
    let page = flow("", "<ol start=\"3\"><li>a</li><li value=\"9\">b</li></ol>").unwrap();
    // The text of the book does not have them.
    assert_eq!(text(&page), ["a b"]);
    let ink = |body: &str| {
        let image = flow("", body).unwrap()[0].image().unwrap();
        let left = |x: usize| (24..127).any(|y| color(&image, x, y) != WHITE);
        (25..65).any(left)
    };
    assert!(ink("<ol><li>a</li></ol>") && ink("<ul><li>a</li></ul>"));
    assert!(!ink("<ul style=\"list-style: none\"><li>a</li></ul>"));
}

#[test]
fn rows_stay_whole_on_pages() {
    let rows = |all: std::ops::Range<usize>, more: &str| {
        let row = |at: usize| format!("<tr><td>a{at}</td><td{more}>b{at}<br/>b</td></tr>");
        all.map(row).collect::<String>()
    };
    let css = "table { border-spacing: 0 } td { padding: 0 }";
    let count = |body: &str| {
        let pages = flow(css, body).unwrap();
        let first = |page: &String| page.split(' ').next().unwrap_or_default().to_owned();
        text(&pages).iter().map(first).collect::<Vec<_>>()
    };
    // Five of them fit on a page.
    let body = format!("<table>{}</table>", rows(0..12, ""));
    assert_eq!(count(&body), ["a0", "a5", "a10"]);
    // A cell in two rows keeps them together.
    let row = "<tr><td>a</td><td rowspan='2'>b</td></tr><tr><td>c<br/>c</td></tr>";
    let body = format!("<table>{}{row}</table>", rows(0..4, ""));
    assert_eq!(count(&body), ["a0", "a"]);
    // One that is only a frame around a text is like any other box.
    let lines = (0..14).map(|at| format!("l{at}<br/>")).collect::<String>();
    let body = format!("<table><tr><td>{lines}</td></tr></table>");
    assert_eq!(count(&body), ["l0", "l10"]);
    let body = format!("<table><tr><td>{lines}</td><td/></tr></table>");
    let error = flow(css, &body).err().map(|error| error.to_string());
    assert!(
        error.is_some_and(|error| error.contains("a row of a table, `flex` or `grid` is higher"))
    );

    // The line between two rows is on both pages, and that at the end only on the last one.
    let css = "table { border-collapse: collapse } td { border: 2px solid red; padding: 0 }";
    let pages = flow(css, &format!("<table>{}</table><p>x</p>", rows(0..5, ""))).unwrap();
    let images: Vec<Image> = pages.iter().map(|page| page.image().unwrap()).collect();
    assert_eq!(images.len(), 2);
    for (page, y, expected) in [
        (0, 26, RED),
        (0, 114, RED),
        (0, 118, WHITE),
        (1, 25, RED),
        (1, 47, RED),
        (1, 52, WHITE),
    ] {
        assert_eq!(color(&images[page], 35, y), expected, "page {page} at {y}");
    }
}

#[test]
fn text_goes_around_a_float() {
    let css = "p { height: auto } i { float: left; width: 30px; height: 30px } b { float: right }";
    for (body, expected) in [
        // As long as the lines are next to it.
        (
            "<p><i/>一二三四五六七八九十一二三四五</p>",
            "一 30,5; 二 40,5; 三 50,5; 四 60,5; 五 70,5; 六 80,5; 七 90,5; \
             八 30,25; 九 40,25; 十 50,25; 一 60,25; 二 70,25; 三 80,25; 四 90,25; 五 0,45",
        ),
        // On the line that it is in if it fits, and else on the next one.
        ("<p>一<b>二</b>三</p>", "二 90,5; 一 0,5; 三 10,5"),
        (
            "<p>一一一一一一一一<i>二</i>三<br/>四</p>",
            "二 0,25; 一 0,5; 一 10,5; 一 20,5; 一 30,5; 一 40,5; 一 50,5; 一 60,5; 一 70,5; \
             三 80,5; 四 30,25",
        ),
        // Out of its box, unless that keeps it in.
        ("<div><i/></div><p>一</p>", "一 30,5"),
        (
            "<div style='overflow: hidden'><i/></div><p>一</p>",
            "一 0,35",
        ),
        (
            "<i/><p style='clear: right'>一</p><p style='clear: left'>二</p>",
            "一 30,5; 二 0,35",
        ),
        ("<p><i/>一<br clear='all'/>二</p>", "一 30,5; 二 0,35"),
        // The margins of the first boxes in a box also move it.
        (
            "<i/><p>一</p><div><div style='margin-top: 10px'>二</div></div>",
            "一 30,5; 二 0,35",
        ),
        // A box that keeps its own floats in is next to it, or below it if there is no room.
        ("<i/><div style='overflow: hidden'>一</div>", "一 30,5"),
        (
            "<i/><div style='overflow: hidden; width: 80px'>一</div>",
            "一 0,35",
        ),
        // Two that do not fit next to each other.
        (
            "<i>一</i><i style='width: 60px'>二</i><i style='width: 20px'>三</i>",
            "一 0,5; 二 30,5; 三 0,35",
        ),
        // As wide as its text, but not wider than the box.
        ("<b>一一</b><p>二</p>", "一 80,5; 一 90,5; 二 0,5"),
    ] {
        assert_eq!(places(css, body), expected, "{body}");
    }
    let css = format!("{css} {VERTICAL}");
    assert_eq!(
        places(&css, "<p><i/>一<br/>二<br/>三</p>"),
        "一 85,30; 二 65,30; 三 45,0"
    );
}

#[test]
fn the_first_letter_can_have_its_own_look() {
    // It is where the letters are 20 wide and not 10.
    let css = "p, div { height: auto } p::first-letter, div::first-letter { font-size: 20px } i { float: left }";
    let large = |body: &str| {
        let page = draw(&format!("{JAPANESE} {css}"), body)
            .unwrap_or_else(|error| panic!("{body}: {error}"));
        let words = page.words.iter().filter(|word| word.height > 15.0);
        words.map(|word| word.text.as_str()).collect::<String>()
    };
    for (body, expected) in [
        ("<p>一二</p><p> 三四</p>", "一三"),
        // With the marks around it.
        ("<p>「一」二</p>", "「一」"),
        ("<p>— 一「二</p>", "—一"),
        ("<p>一、二</p>", "一、"),
        ("<p>「」</p>", ""),
        ("<p>「<b>一</b></p>", "「"),
        // In the elements that are first in it, and only once.
        ("<p><b></b><b>一</b>二</p>", "一"),
        ("<div><p>一</p>二</div>", "一"),
        ("<div><p>「</p><p>一</p></div>", "一"),
        ("<p><i>一</i>二</p>", "二"),
        // Not after something else.
        ("<p><br/>一</p>", ""),
        ("<p><img src=\"a.png\"/>一</p>", ""),
        ("<p><b style=\"display: inline-block\">一</b>二</p>", ""),
        ("<div><table><tr><td>一</td></tr></table>二</div>", ""),
        ("<b>一</b>", ""),
    ] {
        assert_eq!(large(body), expected, "{body}");
    }
    // The way to make a large letter with text around it, which has no size of its own.
    let css = "p { height: auto } p::first-letter { float: left; font-size: 40px; line-height: 40px; width: 90px }";
    let expected = "一 0,0 40x40; 二 40,5; 三 50,5; 四 40,25; 五 0,45";
    assert_eq!(places(css, "<p>一二三<br/>四<br/>五</p>"), expected);
}

#[test]
fn values_can_be_said_in_other_ways() {
    for (value, expected) in [
        ("hsl(0 100% 50%)", RED),
        ("hsla(240deg, 100%, 50%, 1)", BLUE),
        ("hwb(240 0% 0%)", BLUE),
        ("lab(100 0 0)", WHITE),
        ("oklch(1 0 none)", WHITE),
        ("color(srgb 1 0 0)", RED),
    ] {
        check(
            &format!("body {{ background: {value} }}"),
            "",
            &[(50, 50, expected)],
        );
    }
    // The page is 100x100.
    for (css, expected) in [
        ("p { margin-left: 10vmin }", "一 10,5"),
        ("p { margin-left: 10svw }", "一 10,5"),
        (
            "p { text-align: right } p { text-align: match-parent }",
            "一 0,5",
        ),
        (
            "body { text-align: right } p { text-align: match-parent }",
            "一 90,5",
        ),
        ("p { display: inline flow-root }", "一 0,5"),
        ("p { text-align: -webkit-center }", "一 45,5"),
    ] {
        assert_eq!(places(css, "<p>一</p>"), expected, "{css}");
    }
    let css = "i { float: left; width: 20px; height: 30px } p { height: auto; display: flow-root }";
    assert_eq!(places(css, "<i/><p>一</p>"), "一 20,5");
    assert_eq!(places(css, "<p><i/>一</p><p>二</p>"), "一 20,5; 二 0,35");
    assert_eq!(
        places("body { writing-mode: tb-lr }", "<p>一</p>"),
        "一 5,0"
    );
}

#[test]
fn a_length_can_be_calculated() {
    // The page is 100x100.
    for (value, expected) in [
        ("calc(100% - 20px)", "80"),
        ("calc((1em + 5px) * 2 - 25%)", "5"),
        ("calc(100% / 4)", "25"),
        ("min(50%, 30px)", "30"),
        ("max(1em, 25%)", "25"),
        ("clamp(10px, 90%, 60px)", "60"),
        ("calc(min(50%, 100px) + 1em)", "60"),
        ("calc(-1 * 5px)", "-5"),
        // These are not valid.
        ("calc(1px+2px)", "7"),
        ("calc(1px + 2)", "7"),
        ("calc(4)", "7"),
        ("calc()", "7"),
        ("clamp(1px, 2px)", "7"),
        ("min(1px, 2)", "7"),
        ("calc(1px / 0)", "7"),
    ] {
        let css = format!("p {{ margin-left: 7px; margin-left: {value} }}");
        assert_eq!(
            places(&css, "<p>一</p>"),
            format!("一 {expected},5"),
            "{value}"
        );
    }
    // Where it cannot be less than nothing.
    assert_eq!(
        places("p { padding-left: calc(10% - 30px) }", "<p>一</p>"),
        "一 0,5"
    );
    assert_eq!(
        places("p { line-height: calc(2 * 2) }", "<p>一</p>"),
        "一 0,15"
    );
    let deep = format!(
        "p {{ margin-left: {}1px{} }}",
        "(".repeat(9999),
        ")".repeat(9999)
    );
    assert_eq!(
        places(&deep.replace(": (", ": calc("), "<p>一</p>"),
        "一 0,5"
    );
    let spacing = |css: &str| {
        let page = draw(&format!("p {{ font-size: 20px; {css} }}"), "<p>ii</p>").unwrap();
        page.words[0].width
    };
    let plain = spacing("");
    assert!((spacing("letter-spacing: 10%") - plain - 4.0).abs() < 0.1);
    assert!((spacing("letter-spacing: calc(10% + 2px)") - plain - 8.0).abs() < 0.1);
    check(
        "body { margin: 0; height: 100px; background: linear-gradient(red, red); background-repeat: no-repeat; \
         background-size: 20px 10px; background-position: right 10px bottom 5px }",
        "",
        &[
            (75, 90, RED),
            (85, 86, RED),
            (65, 90, WHITE),
            (95, 90, WHITE),
            (75, 97, WHITE),
        ],
    );
}

#[test]
fn a_length_can_be_from_the_font() {
    // Letters are 10x10, and lines are 20 high.
    let at = |css: &str| {
        let found = places(&format!("p {{ {css} }}"), "<p>一</p>");
        let found = found.trim_start_matches("一 ").split(',').next();
        found.and_then(|x| x.parse::<f64>().ok()).unwrap()
    };
    assert_eq!(at("margin-left: 2ic"), 20.0);
    assert_eq!(at("margin-left: 2lh"), 40.0);
    assert_eq!(at("line-height: 15px; margin-left: 2lh"), 30.0);
    assert_eq!(at("margin-left: 2rlh } html { line-height: 12px"), 24.0);
    // Of the lines around it, as it is what says how high its own are.
    assert_eq!(at("line-height: 3lh; margin-left: 1lh"), 60.0);
    assert_eq!(at("margin-left: calc(1ic + 1lh)"), 30.0);
    for unit in ["ch", "ex", "cap", "rch", "rex", "rcap", "ric"] {
        let one = at(&format!("margin-left: 1{unit}"));
        assert!(one > 0.0 && one <= 20.0, "{unit} {one}");
        assert!(
            (at(&format!("margin-left: 3{unit}")) - one * 3.0).abs() < 0.01,
            "{unit}"
        );
    }
}

#[test]
fn a_box_can_be_as_large_as_what_is_in_it() {
    let text = "<p>一二 三四五<b>六</b></p>";
    let at = |css: &str| {
        places(
            &format!("p {{ height: auto; {css} }} b {{ float: right }}"),
            text,
        )
    };
    assert_eq!(
        at("word-break: keep-all; width: min-content"),
        "六 20,45; 一 0,5; 二 10,5; 三 0,25; 四 10,25; 五 20,25"
    );
    assert_eq!(
        at("width: max-content"),
        "六 55,5; 一 0,5; 二 10,5; 三 25,5; 四 35,5; 五 45,5"
    );
    assert_eq!(at("width: fit-content"), at("width: max-content"));
    assert_eq!(at("width: stretch"), at("width: auto"));
    assert_eq!(
        at("width: 20px; min-width: max-content"),
        at("width: max-content")
    );
    assert_eq!(at("max-width: max-content"), at("width: max-content"));
    // The second one shows how high the first is.
    let next = |css: &str| {
        places(
            &format!("p {{ height: auto }} .a {{ {css} }}"),
            "<p class='a'/><p>一</p>",
        )
    };
    assert_eq!(next("height: 30px; max-height: min-content"), "一 0,5");
    let next = |css: &str| {
        let body = "<div><p class='a'>一</p></div><p>二</p>";
        places(
            &format!("div {{ height: 50px }} p {{ height: auto }} .a {{ {css} }}"),
            body,
        )
    };
    assert_eq!(next("height: stretch"), "一 0,5; 二 0,55");
}

#[test]
fn a_line_with_text_has_a_style() {
    // Without ink, so that there are only the lines. The baseline of the first one is at 15.
    let body = "<p>　　<b>　　</b><ruby>　<rt>　</rt></ruby></p>";
    let rows = |css: &str, x: usize| {
        let css = format!(
            "{JAPANESE} b {{ font-weight: 400; font-size: 20px }} p {{ color: red; {css} }}"
        );
        let page = draw(&css, body).unwrap().image().unwrap();
        let is_line = |&y: &usize| color(&page, x, y) != WHITE;
        (0..100).filter(is_line).collect::<Vec<_>>()
    };
    let first = rows("text-decoration: underline", 5);
    assert_eq!(first.len(), 1);
    let top = first[0];
    // It is one line for all of the text, and not next to a note.
    assert_eq!(rows("text-decoration: underline", 25), first);
    assert_eq!(rows("text-decoration: underline", 65), first);
    assert_eq!(
        rows("text-decoration: underline 3px", 5),
        [top + 1, top + 2, top + 3]
    );
    assert_eq!(rows("text-decoration: underline double", 5), [top, top + 2]);
    assert_eq!(
        rows("text-decoration: underline; text-underline-offset: 5px", 5),
        [top + 4]
    );
    assert!(rows("text-decoration: underline transparent", 5).is_empty());
    let many = |css: &str| (0..20).map(|x| rows(css, x)).collect::<Vec<_>>();
    // A dash is as long as three of its height, and then there is a gap.
    let dashed = many("text-decoration: underline dashed");
    assert!(dashed.contains(&vec![]) && dashed[0] == first && dashed[2] == first);
    let dotted = many("text-decoration: dotted underline 3px");
    assert!(dotted[0].len() == 3 && dotted[4].is_empty());
    let wavy = many("text-decoration: underline; text-decoration-style: wavy");
    assert!(wavy.iter().any(|rows| *rows != wavy[0]));
    // What is not valid changes nothing.
    assert!(rows("text-decoration: underline underline", 5).is_empty());
}

#[test]
fn a_value_can_have_a_name() {
    for (value, expected) in [
        ("var(--a)", "20"),
        ("calc(var(--a) * 2)", "40"),
        ("var(--none, 30px)", "30"),
        ("var(--none, var(--a))", "20"),
        // Names are not the same with capital letters.
        ("var(--A)", "35"),
        // It has no value, or one that does not fit, so there is no margin.
        ("var(--none)", "0"),
        ("var(--color)", "0"),
        ("var(--color, 5px)", "0"),
        // Each of the two needs the other one.
        ("var(--one)", "0"),
        ("var(--one, 25px)", "25"),
        ("10var(--unit)", "7"),
        ("env(safe-area-inset-left, 5px)", "0"),
        ("env(something, 5px)", "5"),
        // This is not valid, and that can be seen without the value.
        ("var(a)", "7"),
    ] {
        let css = format!(
            "html {{ --a: 20px; --A: 35px; --color: red; --unit: px; \
             --one: var(--two, 1px); --two: var(--one, 2px) }} \
             p {{ margin-left: 7px; margin-left: {value} }}"
        );
        assert_eq!(
            places(&css, "<p>一</p>"),
            format!("一 {expected},5"),
            "{value}"
        );
    }
    assert!(places("b::before { content: 'var(' }", "<p><b/></p>").starts_with("var 0,5"));
    let css = "div { --a: 5px; --both: 0 var(--a) } p { margin: var(--both); --a: 50px }";
    assert_eq!(places(css, "<div><p>一</p></div>"), "一 5,5");
    // It does not become longer without an end.
    let mut css = "body { --a0: 1px 1px;".to_owned();
    for at in 1..40 {
        css += &format!("--a{at}: var(--a{0}) var(--a{0});", at - 1);
    }
    css += " } p { margin: var(--a30) }";
    assert_eq!(places(&css, "<p>一</p>"), "一 0,5");
}

#[test]
fn an_image_can_be_there_a_whole_number_of_times() {
    let css = "body { margin: 0; height: 50px; background-image: linear-gradient(red, red); \
               background-size: 30px 50px; background-repeat:";
    // The first three have 5 px between them.
    let places = [
        (1, 5, RED),
        (32, 5, WHITE),
        (36, 5, RED),
        (67, 5, WHITE),
        (71, 5, RED),
        (99, 5, RED),
    ];
    check(&format!("{css} space }}"), "", &places);
    // Two colors show where each starts.
    let css = css.replace("red, red", "to right, red 50%, blue 50%");
    let blue = [0, 0, 255];
    let places = [
        (15, 5, RED),
        (18, 5, blue),
        (32, 5, blue),
        (35, 5, RED),
        (98, 5, blue),
    ];
    check(&format!("{css} round }}"), "", &places);
}

#[test]
fn an_element_can_be_only_what_is_in_it() {
    let css = "p { height: auto } .c { display: contents; padding: 20px; width: 5px; color: red } \
               .c > .up { float: right }";
    let plain = places(css, "<p>一二</p><p>三</p>四");
    assert_eq!(
        places(
            css,
            "<div class='c'><p>一<b class='c'>二</b></p><p>三</p>四</div>"
        ),
        plain
    );
    // A child of one is a child of what is around that.
    let body = "<p><i class='c'>一<b class='up'>二</b></i>三</p>";
    assert_eq!(
        places(css, body),
        places(css, "<p>一<b style='float: right'>二</b>三</p>")
    );
    let table = |row: &str| {
        format!("<table><tr><td>一</td></tr><tbody {row}><tr><td>二</td></tr></tbody></table>")
    };
    assert_eq!(places(css, &table("class='c'")), places(css, &table("")));
}

#[test]
fn a_list_has_a_counter() {
    let numbers = |body: &str| {
        let css = format!("{JAPANESE} li::before {{ content: counters(list-item, 'x') }}");
        let page = draw(&css, body).unwrap();
        let words = page.words.iter().map(|word| word.text.as_str());
        words
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(
        numbers("<ol><li/><li/><li value='7'/><li/></ol>"),
        "1 2 7 8"
    );
    assert_eq!(
        numbers("<ol><li/><li><ol><li/></ol></li><li/></ol>"),
        "1 2 2x1 3"
    );
    assert_eq!(numbers("<ol start='4'><div><li/></div><li/></ol>"), "4 5");
    assert_eq!(numbers("<ol reversed='reversed'><li/><li/></ol>"), "2 1");
    let more = "<ol><li/><li style='counter-increment: list-item 5'/><li/></ol>";
    assert_eq!(numbers(more), "1 6 7");
    // Without a list it goes on.
    assert_eq!(numbers("<ol><li/></ol><div><li/><li/></div>"), "1 2 3");
}

#[test]
fn a_place_can_be_fixed_on_the_page() {
    let css =
        "div { position: relative; width: 50px } i { font-style: normal; right: 0; top: 40px }";
    let at = |style: &str, inside: &str| {
        let body = format!("<div style='{style}'>一<i style='{inside}'>二</i></div>");
        places(css, &body)
    };
    // It is 10 px wide in a page of 100 px, and in the middle of a line that is 20 px high.
    assert_eq!(at("", "position: fixed"), "一 0,5; 二 90,45");
    assert_eq!(at("", "position: absolute"), "一 0,5; 二 40,45");
    // One that is moved is like a page.
    assert_eq!(
        at("transform: rotate(0deg)", "position: fixed"),
        at("", "position: absolute")
    );

    let lines = "<p>line</p>".repeat(30);
    let fixed = |look: &str| format!("<b style=\"position: fixed; {look}\">note</b>");
    let pages = flow("", &format!("{}{lines}{}", fixed("bottom: 0"), fixed(""))).unwrap();
    assert!(pages.len() > 2);
    let notes = |page: &Page| {
        let words = page.words.iter().filter(|word| word.text == "note");
        words.map(|word| word.y).collect::<Vec<_>>()
    };
    let (first, last) = (notes(&pages[0]), notes(&pages[pages.len() - 1]));
    assert_eq!(first.len(), 1);
    assert!(pages.iter().all(|page| notes(page).contains(&first[0])));
    // One without a side is only after the last line.
    assert_eq!(last.len(), 2);
}

#[test]
fn numbers_can_be_upright_in_vertical_text() {
    let words = |look: &str, text: &str| {
        let css = format!("body {{ writing-mode: vertical-rl }} b {{ {look} }}");
        places(&css, &format!("<b>{text}</b>"))
    };
    let all = |text: &str| {
        text.replace('(', "<i style='text-combine-upright: all'>")
            .replace(')', "</i>")
    };
    let by_hand = |text: &str| words("font-style: normal", &all(text));
    assert_eq!(
        words("text-combine-upright: digits", "一12二345三6"),
        by_hand("一(12)二345三(6)")
    );
    assert_eq!(
        words("text-combine-upright: digits 3", "12345一345"),
        by_hand("12345一(345)")
    );
    assert_ne!(by_hand("一(345)二"), by_hand("一345二"));
}

#[test]
fn letters_can_be_small_capitals() {
    let face = "@font-face { font-family: I; src: url(font.ttf) } \
                @font-face { font-family: S; src: url(square.ttf) }";
    let word = |css: &str, text: &str| {
        let css = format!("{face} p {{ height: auto; {css} }}");
        let page = draw(&css, &format!("<p>{text}</p>")).unwrap();
        // A letter of another size is a word of its own.
        let all = page.words.iter();
        all.fold((String::new(), 0.0), |(text, width), one| {
            (text + &one.text, width + one.width)
        })
    };
    let wide = |css: &str, text: &str| word(css, text).1;
    let near = |one: f64, other: f64| (one - other).abs() < 0.01;
    // One font has its own, which are 10 px wide here.
    assert_eq!(wide("font: small-caps 10px S", "abc"), 30.0);
    assert_eq!(wide("font: 10px S", "abc"), 15.0);
    // The other has none, so they are made from larger ones. The text is what it was.
    let (text, width) = word("font: small-caps 10px I", "HbH");
    assert_eq!(text, "HbH");
    let made = 2.0 * wide("font: 10px I", "H") + wide("font: 7px I", "B");
    assert!(near(width, made), "{width} and not {made}");
    let all = wide("font: 10px I; font-variant: all-small-caps", "Hb1");
    assert!(near(all, wide("font: 7px I", "HB1")));
}

#[test]
fn spaces_can_be_kept_in_lines() {
    let words = |look: &str, text: &str| {
        let css = format!("p {{ width: 30px; height: auto; {look} }}");
        places(&css, &format!("<p>{text}</p>"))
    };
    // A space is 5 px wide. Those at the end go over it, or each one is as good as a letter.
    let over = words("white-space: pre-wrap", "一二        三");
    assert_eq!(over, words("", "一二<br/>三"));
    let next = words("white-space: break-spaces", "一二        三");
    assert_eq!(next, words("", "一二<br/><br/>三"));
    let right = words("white-space: pre-wrap; text-align: right", "一二    三");
    assert_eq!(right, words("text-align: right", "一二<br/>三"));
}

#[test]
fn colors_can_be_mixed() {
    for (color, expected) in [
        ("color-mix(in srgb, red, blue)", [128, 0, 128]),
        ("color-mix(in srgb, red 25%, blue)", [64, 0, 191]),
        ("color-mix(in hsl, #f00, #0f0)", [255, 255, 0]),
        ("color-mix(in srgb, red 0%, blue 0%)", WHITE),
        ("light-dark(red, blue)", RED),
        ("contrast-color(red)", [0, 0, 0]),
    ] {
        let css = format!("body {{ margin: 0; height: 50px; background-color: {color} }}");
        check(&css, "", &[(10, 10, expected)]);
    }
}

#[test]
fn a_rule_can_go_back_to_what_is_there_without_it() {
    let css = "p { height: auto; margin: 9px; display: inline }";
    let revert = |more: &str| places(&format!("{css} {more}"), "<p>一</p><p>二</p>");
    // The margin of a paragraph is its size.
    assert_eq!(
        revert("p { margin: revert; display: revert }"),
        "一 0,15; 二 0,45"
    );
    assert_eq!(
        revert("p { display: revert; margin-block: revert; margin-left: revert }"),
        "一 0,15; 二 0,45"
    );
    assert_eq!(
        revert("p { color: red; display: revert !important }"),
        "一 9,14; 二 9,43"
    );
    // Nothing of ours is about that, so it is as around it.
    let css = "body { color: red } p { color: blue } p { color: revert } p { text-decoration: underline }";
    let page = draw(css, "<p style=\"font-size: 40px; margin: 0\">x</p>").unwrap();
    let image = page.image().unwrap();
    let has = |wanted| (0..100).any(|y| color(&image, 5, y) == wanted);
    assert!(has(RED) && !has(BLUE));
}

#[test]
fn a_float_is_on_one_page() {
    // Ten lines of 10 fit on a page.
    let css = "i { float: left; width: 50px; height: 40px }";
    let line = |at: usize| format!("l{at}<br/>");
    for before in 0..12 {
        let lines = |all: std::ops::Range<usize>| all.map(line).collect::<String>();
        let body = format!("<p>{}<i>f</i>{}</p>", lines(0..before), lines(before..16));
        let pages = flow(css, &body).unwrap();
        let words: Vec<String> = pages
            .iter()
            .flat_map(|page| page.words.iter().map(|word| word.text.clone()))
            .filter(|word| !word.is_empty())
            .collect();
        assert_eq!(words.len(), 17, "{before}: {words:?}");
        let page = pages
            .iter()
            .find(|page| page.words.iter().any(|word| word.text == "f"));
        let float = page.unwrap().words.iter().find(|word| word.text == "f");
        assert!(float.unwrap().y <= 25.0 + 60.0 + 2.0, "{before}");
    }
    let error = flow("i { float: left; height: 120px }", "<i/><p>x</p>").err();
    assert!(error.is_some_and(|error| error.to_string().contains("does not fit on a page")));
}

/// How the tests for Japanese start: letters of 10x10, and room for a note of 5 next to each line.
const JAPANESE: &str = "@font-face { font-family: S; src: url(square.ttf) }\
    html { font: 10px/20px S } body, p { margin: 0; height: 100px }";

/// Each word on a page as `text x,y`, or with its size if that is not the one of a letter.
fn places(css: &str, body: &str) -> String {
    let css = format!("{JAPANESE} {css}");
    let page = draw(&css, body).unwrap_or_else(|error| panic!("{body}: {error}"));
    let words = page.words.iter().filter(|word| !word.text.is_empty());
    let words = words.map(|word| {
        let size = match (word.width, word.height) {
            (10.0, 10.0) => String::new(),
            (width, height) => format!(" {width}x{height}"),
        };
        format!("{} {},{}{size}", word.text, word.x, word.y)
    });
    words.collect::<Vec<_>>().join("; ")
}

const VERTICAL: &str = "body { writing-mode: vertical-rl }";

#[test]
fn vertical_text_goes_down_and_to_the_left() {
    for (body, vertical, horizontal) in [
        (
            "<p>あい<br/>うab</p>",
            "あ 85,0; い 85,10; う 65,0; ab 65,10",
            "あ 0,5; い 10,5; う 0,25; ab 10,25",
        ),
        // Some digits next to each other.
        (
            "<p>あ<span style='text-combine-upright: all'>12</span>い</p>",
            "あ 85,0; 12 85,10; い 85,20",
            "あ 0,5; 12 10,5; い 20,5",
        ),
        (
            "<p style='text-orientation: upright'>ab</p>",
            "ab 85,0 10x20",
            "ab 0,5",
        ),
        // What has lines that go another way is one box in its line.
        (
            "<p>一<span style='writing-mode: horizontal-tb'>二三</span>四</p>",
            "一 85,0; 二 80,15; 三 90,15; 四 85,30",
            "一 0,5; 二 10,5; 三 20,5; 四 30,5",
        ),
        (
            "<p>一<img src='a.png' width='20' height='30'/>四</p>",
            "一 85,0; 四 85,40",
            "一 0,21; 四 30,21",
        ),
        // Names of sides that go with the text, and those that do not.
        (
            "<p style='margin-block-start: 10px; margin-inline: 7px; padding-inline-start: 3px'>一</p>\
             <p style='margin-right: 5px; margin-top: 2px'>二</p>",
            "一 75,10; 二 50,2",
            "一 10,15; 二 0,117",
        ),
        (
            "<ul style='margin-block: 0; padding-inline-start: 30px'><li>一</li></ul>",
            "一 85,30",
            "一 30,5",
        ),
    ] {
        assert_eq!(places(VERTICAL, body), vertical, "{body}");
        assert_eq!(places("", body), horizontal, "{body}");
    }
}

/// The numbers are the same in Chromium 159.
#[test]
fn the_next_line_is_on_the_right_in_vertical_lr() {
    let css = "body { writing-mode: vertical-lr }";
    for (body, expected) in [
        ("<p>あい<br/>うab</p>", "あ 5,0; い 5,10; う 25,0; ab 25,10"),
        (
            "<p style='margin-block-start: 10px; margin-inline: 7px; padding-inline-start: 3px'>一</p>\
             <p style='margin-left: 5px; margin-right: 9px; margin-top: 2px'>二</p><p>三</p>",
            "一 15,10; 二 40,2; 三 69,0",
        ),
        // A marker is next to its line.
        (
            "<ol style='margin-block: 0; padding-inline-start: 30px'><li>一<br/>二</li></ol>",
            "一 5,30; 二 25,30",
        ),
        // Notes are still on the right, where the next line has room for them.
        (
            "<p>一<ruby>二<rt>い</rt></ruby><br/>三</p>",
            "一 5,0; 二 5,10; い 15.5,12.5 5x5; 三 25,0",
        ),
        (
            "<p style='line-height: 12px'><ruby>二<rt>い</rt></ruby><br/>三</p>",
            "二 1,0; い 11.5,2.5 5x5; 三 16,0",
        ),
        // The first line of a box in a line is on the left too.
        (
            "<p>一<span style='display: inline-block; height: 10px; margin: 0 2px 0 6px'>二三</span></p>",
            "一 31,0; 二 11,10; 三 31,10",
        ),
        (
            "<p>一<span style='writing-mode: horizontal-tb'>二三</span>四</p>",
            "一 5,0; 二 0,15; 三 10,15; 四 5,30",
        ),
        (
            "<p>一</p><p style='position: absolute; left: 50px; top: 3px'>二</p>",
            "一 5,0; 二 55,3",
        ),
    ] {
        assert_eq!(places(css, body), expected, "{body}");
    }
    let css = format!(
        "{JAPANESE} {css} div {{ height: 50px; border: 0 solid red; border-width: 0 1px 0 9px }}"
    );
    let sides = [
        (8, 5, RED),
        (9, 5, WHITE),
        (28, 5, WHITE),
        (29, 5, RED),
        (30, 5, WHITE),
    ];
    check(&css, "<div>　</div>", &sides);
}

#[test]
fn letters_can_be_as_wide_as_japanese_ones() {
    for how in ["full-width uppercase", "uppercase -epub-fullwidth"] {
        let body = format!("<p style='text-transform: {how}'>a1 b<br/>ｶ</p>");
        assert_eq!(
            places(VERTICAL, &body),
            "Ａ 85,0; １ 85,10; Ｂ 85,30; カ 65,0"
        );
    }
    // Small kana are hard to read in furigana.
    let body = "<p style='text-transform: full-size-kana'>しゃっ<br/>ォヶ</p>";
    assert_eq!(
        places(VERTICAL, body),
        "し 85,0; や 85,10; つ 85,20; オ 65,0; ケ 65,10"
    );
    let body = "<p style='text-transform: full-size-kana full-width'>ｯ</p>";
    assert_eq!(places(VERTICAL, body), "ツ 85,0");
    // Nothing goes with `none`, so this is not there.
    let body = "<p style='text-transform: none full-width'>あ1</p>";
    assert_eq!(places(VERTICAL, body), "あ 85,0; 1 85,10 10x5");
}

#[test]
fn text_can_be_on_its_side() {
    let body = "<p>あい<br/>う</p>";
    let css = |mode: &str| format!("html {{ writing-mode: {mode} }}");
    // The page is 100x100. A line is 20 wide, with its letters in the middle.
    assert_eq!(
        places(&css("sideways-rl"), body),
        "あ 85,0; い 85,10; う 65,0"
    );
    assert_eq!(
        places(&css("sideways-lr"), body),
        "あ 5,90; い 5,80; う 25,90"
    );
    // The sides of a box are those of the page.
    let body = "<p style='width: auto; margin: 1px 2px 3px 4px'>あ</p>";
    assert_eq!(places(&css("sideways-rl"), body), "あ 83,1");
    assert_eq!(places(&css("sideways-lr"), body), "あ 9,87");
    let colors = "body { margin: 0 } div { width: 60px; height: 60px; border: 20px solid; \
        border-color: red lime blue black }";
    for mode in ["sideways-rl", "sideways-lr"] {
        let css = format!("{colors} {}", css(mode));
        let sides = [
            (50, 5, RED),
            (95, 50, GREEN),
            (50, 95, BLUE),
            (5, 50, [0; 3]),
        ];
        check(&css, "<div/>", &sides);
    }
}

#[test]
fn other_vertical_text_in_a_line_is_refused() {
    let body = "<p>一<span style='writing-mode: sideways-rl'>二</span></p>";
    let error = draw(&format!("{JAPANESE} {VERTICAL}"), body).err().unwrap();
    assert!(
        error.to_string().contains("in other vertical text"),
        "{error}"
    );
}

#[test]
fn notes_are_next_to_their_text() {
    let note = |text: &str, note: &str| format!("<ruby>{text}<rt>{note}</rt></ruby>");
    // One that is longer than its text only goes over the text around as far as half of its size.
    let body = format!("<p>{}う{}え</p>", note("一", "あい"), note("二", "うっょ"));
    assert_eq!(
        places(VERTICAL, &body),
        "一 85,0; あ 95.5,0 5x5; い 95.5,5 5x5; う 85,10; 二 85,17.5 10x15; う 95.5,17.5 5x5; \
         っ 95.5,22.5 5x5; ょ 95.5,27.5 5x5; え 85,30"
    );
    assert_eq!(
        places("", &body),
        "一 0,5; あ 0,0 5x5; い 5,0 5x5; う 10,5; 二 17.5,5 15x10; う 17.5,0 5x5; \
         っ 22.5,0 5x5; ょ 27.5,0 5x5; え 30,5"
    );
    // They are next to the letters under them, also if those have another size or place.
    for (style, expected) in [
        ("font-size: 20px", "一 0,10 20x20; い 7.5,5 5x5; 二 20,19"),
        ("vertical-align: -4px", "一 0,19; い 2.5,14 5x5; 二 10,15"),
    ] {
        let text = format!("<span style='{style}'>一</span>");
        let body = format!("<p style='padding-top: 10px'>{}二</p>", note(&text, "い"));
        assert_eq!(places("", &body), expected, "{style}");
    }
    // They move lines apart that have no room for them.
    let body = format!(
        "一<br/>{}<br/>{}",
        note("二", "い"),
        note("三", "う").replace("<ruby", "<ruby style='ruby-position: under'")
    );
    let body = format!("<p style='line-height: 12px'>{body}<br/>四</p>");
    assert_eq!(
        places("", &body),
        "一 0,1; 二 0,16; い 2.5,11 5x5; 三 0,28; う 2.5,38 5x5; 四 0,43"
    );
    // What is free between two lines is for them too, if nothing is between that. All as in Chromium.
    let above = note("二", "い");
    let below = note("二", "い").replace("<ruby", "<ruby style='ruby-position: under'");
    for (body, expected) in [
        (format!("<p class='a'>一</p><p>{above}</p>"), 20),
        (format!("<p class='a'>一</p><div><p>{above}</p></div>"), 25),
        (
            format!("<p class='a'>一</p><div class='b'>{above}</div>"),
            22,
        ),
        (
            format!("<p class='a'>一</p><div class='b'><p>{above}</p></div>"),
            27,
        ),
        (format!("<p class='a c'>一</p><p>{above}</p>"), 25),
        (format!("<div class='b'>一</div><p>{above}</p>"), 19),
        (format!("<div class='b'>{below}</div><p>三</p>"), 17),
        (format!("<div class='b'><p>{below}</p></div><p>三</p>"), 19),
    ] {
        let css = "p { height: auto } body { line-height: 10px } .a { line-height: 20px } \
            .b { padding: 2px 0 } .c { overflow: hidden }";
        let all = places(css, &body);
        let last = if body.contains('三') { "三" } else { "二" };
        assert!(
            all.contains(&format!("{last} 0,{expected}")),
            "{body}: {all}"
        );
    }
    // A large letter does not.
    let body = "<p>一<br/><span style='font-size: 20px; line-height: 10px'>二</span><br/>三</p>";
    assert_eq!(places("", body), "一 0,5; 二 0,16 20x20; 三 0,45");
    // Nor do marks touch the text.
    let css = format!("{JAPANESE} p {{ text-emphasis: circle red }}");
    check(
        &css,
        "<p>あ、い</p>",
        &[(5, 2, RED), (15, 2, WHITE), (25, 2, RED), (5, 7, [0; 3])],
    );
    let css = format!("{css} {VERTICAL}");
    let marks = [
        (97, 5, RED),
        (97, 15, WHITE),
        (97, 25, RED),
        (92, 5, [0; 3]),
    ];
    check(&css, "<p>あ、い</p>", &marks);
}

#[test]
fn a_table_has_rows_and_columns() {
    let css = "table { border-spacing: 2px } td { padding: 0 1px }";
    for (style, body, expected) in [
        // As wide as it has to be, and less if there is no room.
        (
            "",
            "<tr><td>一</td><td>二二</td></tr><tr><td>三三三</td><td>四</td></tr>",
            "一 3,7; 二 37,7; 二 47,7; 三 3,29; 三 13,29; 三 23,29; 四 37,29",
        ),
        (
            "width: 60px",
            "<tr><td>一一一一一一</td><td>二二</td></tr>",
            "一 3,7; 一 13,7; 一 23,7; 一 3,27; 一 13,27; 一 23,27; 二 42,7; 二 42,27",
        ),
        // What the columns say, and a part of the table.
        (
            "width: 100px",
            "<tr><td style='width: 20px'>一</td><td style='width: 50%'>二</td><td>三</td></tr>",
            "一 3,7; 二 27,7; 三 75,7",
        ),
        (
            "width: 100px; table-layout: fixed",
            "<col style='width: 30px'/><tr><td>一</td><td>二</td><td>三</td></tr>",
            "一 3,7; 二 35,7; 三 68,7",
        ),
        // Cells in more than one row or column.
        (
            "",
            "<tr><td rowspan='2'>一</td><td colspan='2'>二二二二</td></tr><tr><td>三</td><td>四</td></tr>",
            "一 3,18; 二 17,7; 二 27,7; 二 37,7; 二 47,7; 三 17,29; 四 39,29",
        ),
        // A header is at the top and a footer at the bottom, and all of the height goes to the others.
        (
            "height: 80px",
            "<tfoot><tr><td>一</td></tr></tfoot><tr><td>二</td></tr><thead><tr><td>三</td></tr></thead>",
            "三 3,7; 二 3,35; 一 3,63",
        ),
        // Next to others in a row.
        (
            "",
            "<tr><td>一<br/>一<br/>一</td><td>二</td><td style='vertical-align: top'>三</td>\
             <td style='vertical-align: bottom'>四</td></tr>",
            "一 3,7; 一 3,27; 一 3,47; 二 17,27; 三 31,7; 四 45,47",
        ),
        (
            "margin: auto",
            "<caption>一</caption><tr><td>二二二</td></tr>",
            "一 45,5; 二 35,27; 二 45,27; 二 55,27",
        ),
    ] {
        let body = format!("<table style=\"{style}\">{body}</table>");
        assert_eq!(places(css, &body), expected, "{body}");
    }
    // Parts that are not there are added.
    let css =
        "div { display: table; height: 40px } p { display: table-cell; vertical-align: middle }";
    assert_eq!(
        places(css, "<div><p>一</p><p>二</p></div>"),
        "一 0,45; 二 10,45"
    );
}

#[test]
fn borders_of_cells_can_be_one() {
    let css = "body { margin: 0 } table { border-collapse: collapse; border: 4px solid blue } \
        td { width: 20px; height: 20px; padding: 0; border: 2px solid red }";
    let body =
        "<table><tr><td/><td style='border: 6px solid lime'/></tr><tr><td/><td/></tr></table>";
    check(
        css,
        body,
        &[
            // The wider one wins, and the red one is only between the two below.
            (10, 1, BLUE),
            (1, 15, BLUE),
            (10, 10, WHITE),
            (26, 15, GREEN),
            (40, 1, GREEN),
            (10, 28, RED),
            (40, 28, GREEN),
            (26, 40, RED),
        ],
    );
    let hidden = body.replace("6px solid lime", "hidden");
    check(
        css,
        &hidden,
        &[(40, 1, WHITE), (10, 1, BLUE), (24, 15, WHITE)],
    );
    // What is behind a row is not between its cells.
    let css = "body { margin: 0 } table { border-spacing: 10px } td { padding: 10px } tr { background: red }";
    let places = [
        (15, 15, RED),
        (35, 15, WHITE),
        (45, 15, RED),
        (5, 15, WHITE),
    ];
    check(css, "<table><tr><td/><td/></tr></table>", &places);
}

#[test]
fn stops_and_brackets_have_no_room_for_nothing() {
    for (body, expected) in [
        // Only one half of them has ink.
        (
            "一」「二。」三",
            "一 85,0; 」 85,10; 「 85,20 10x5; 二 85,25; 。 85,35 10x5; 」 85,40; 三 85,50",
        ),
        (
            "一二三四五一二三四。五",
            "一 85,0; 二 85,10; 三 85,20; 四 85,30; 五 85,40; 一 85,50; 二 85,60; 三 85,70; \
             四 85,80; 。 85,90; 五 65,0",
        ),
        // A line does not start with one.
        (
            "一二三四五一二三四五」二",
            "一 85,0; 二 85,10; 三 85,20; 四 85,30; 五 85,40; 一 85,50; 二 85,60; 三 85,70; \
             四 85,80; 五 65,0; 」 65,10; 二 65,20",
        ),
    ] {
        assert_eq!(places(VERTICAL, &format!("<p>{body}</p>")), expected);
    }
    // They look another way in vertical text.
    let black = [0; 3];
    let css = format!("{JAPANESE} {VERTICAL}");
    let turned = [
        (87, 2, WHITE),
        (87, 7, black),
        (87, 12, black),
        (87, 17, WHITE),
    ];
    check(&css, "<p>「」</p>", &turned);
    let along = [
        (2, 10, WHITE),
        (7, 10, black),
        (12, 10, black),
        (17, 10, WHITE),
    ];
    check(JAPANESE, "<p>「」</p>", &along);
}

#[test]
fn lines_are_on_the_right_side_of_vertical_text() {
    for (style, left, right) in [
        ("text-decoration: underline", WHITE, RED),
        ("text-decoration: overline", RED, WHITE),
        (
            "text-decoration: underline; -epub-text-underline-position: under left",
            RED,
            WHITE,
        ),
    ] {
        let css = format!("{JAPANESE} {VERTICAL} p {{ color: red; {style} }}");
        // Without ink, so that there is only the line.
        let body = "<p lang=\"ja\"><span>　　</span></p>";
        check(&css, body, &[(83, 10, left), (96, 10, right)]);
    }
}

#[test]
fn vertical_text_goes_on_to_the_next_page() {
    let css = "@font-face { font-family: S; src: url(square.ttf) }\
               body { writing-mode: vertical-rl; font: 10px/20px S }";
    // Ten lines of ten letters are on each page.
    let body = format!("<p>{}</p>", "一二三四五".repeat(50));
    let pages = flow(css, &body).unwrap();
    let words: Vec<usize> = pages.iter().map(|page| page.words.len()).collect();
    assert_eq!(words, [100, 100, 50]);
    for page in &pages {
        let first = &page.words[0];
        assert_eq!((first.text.as_str(), first.x, first.y), ("一", 210.0, 25.0));
    }

    let pages = flow(&css.replace("vertical-rl", "vertical-lr"), &body).unwrap();
    assert_eq!(pages.len(), 3);
    for page in &pages {
        let (first, eleventh) = (&page.words[0], &page.words[10]);
        assert_eq!((first.x, first.y), (30.0, 25.0));
        assert_eq!((eleventh.x, eleventh.y), (50.0, 25.0));
    }
}

#[test]
fn flex_puts_boxes_next_to_each_other() {
    let three = "<p>あ</p><p>いい</p><p>う</p>";
    for (style, expected) in [
        ("", "あ 0,5; い 10,5; い 20,5; う 30,5"),
        (
            "justify-content: center",
            "あ 30,5; い 40,5; い 50,5; う 60,5",
        ),
        (
            "justify-content: space-between",
            "あ 0,5; い 40,5; い 50,5; う 90,5",
        ),
        (
            "flex-direction: row-reverse",
            "あ 90,5; い 70,5; い 80,5; う 60,5",
        ),
        (
            "flex-direction: column",
            "あ 0,5; い 0,25; い 10,25; う 0,45",
        ),
        (
            "flex-flow: column; align-items: end",
            "あ 90,5; い 80,25; い 90,25; う 90,45",
        ),
        (
            "height: 60px; align-items: center",
            "あ 0,25; い 10,25; い 20,25; う 30,25",
        ),
        ("gap: 5px", "あ 0,5; い 15,5; い 25,5; う 40,5"),
        (
            "width: 30px; flex-wrap: wrap",
            "あ 0,5; い 10,5; い 20,5; う 0,25",
        ),
        (
            "width: 30px; flex-wrap: wrap; row-gap: 10%",
            "あ 0,5; い 10,5; い 20,5; う 0,25",
        ),
        (
            "display: inline-flex; margin-left: 5px",
            "あ 5,5; い 15,5; い 25,5; う 35,5",
        ),
        (
            "display: -webkit-flex; -webkit-justify-content: flex-end",
            "あ 60,5; い 70,5; い 80,5; う 90,5",
        ),
    ] {
        let css = format!("p {{ height: auto }} div {{ display: flex; {style} }}");
        assert_eq!(
            places(&css, &format!("<div>{three}</div>")),
            expected,
            "{style}"
        );
    }
    for (style, expected) in [
        (
            "p { flex: 1 } p:last-child { flex: 2 }",
            "あ 0,5; い 25,5; い 35,5; う 50,5",
        ),
        (
            "p { flex: none } p + p { margin-left: auto }",
            "あ 0,5; い 40,5; い 50,5; う 90,5",
        ),
        (
            "p:last-child { order: -1 }",
            "う 0,5; あ 10,5; い 20,5; い 30,5",
        ),
        ("p { flex: 0 0 40% }", "あ 0,5; い 40,5; い 50,5; う 80,5"),
        (
            "p { padding-left: 10% }",
            "あ 10,5; い 30,5; い 40,5; う 60,5",
        ),
        (
            "p { width: 80px; flex-shrink: 0 } p + p { flex-shrink: 1 }",
            "あ 0,5; い 80,5; い 80,25; う 90,5",
        ),
        (
            "p { float: right; clear: both }",
            "あ 0,5; い 10,5; い 20,5; う 30,5",
        ),
    ] {
        let found = places(
            &format!("p {{ height: auto }} div {{ display: flex }} {style}"),
            &format!("<div>{three}</div>"),
        );
        assert_eq!(found, expected, "{style}");
    }
}

#[test]
fn flex_takes_all_that_can_be_in_a_box() {
    let css = "p { height: auto } div { display: flex } i { position: absolute }";
    for (body, expected) in [
        // Text gets a box of its own, and spaces between others get none.
        (
            "<div>あ <p>い</p> <p>う</p> え</div>",
            "あ 0,5; い 10,5; う 20,5; え 30,5",
        ),
        ("<div>あ<br/>い<p>う</p></div>", "あ 0,5; い 0,25; う 10,5"),
        // What has an absolute position is where it would be alone.
        (
            "<div style='justify-content: center'><p>あい</p><i>う</i></div>",
            "あ 40,5; い 50,5; う 45,5",
        ),
        (
            "<div style='height: 60px; align-items: end'><i>う</i></div>",
            "う 0,45",
        ),
        // A box in a box, where the inner one is as high as the outer one.
        (
            "<div style='height: 80px'><div style='flex-direction: column; justify-content: space-between'>\
             <p>あ</p><p>い</p></div></div>",
            "あ 0,5; い 0,65",
        ),
        (
            "<div style='align-items: baseline'><p>あ</p><p style='padding-top: 10px'>い</p></div>",
            "あ 0,15; い 10,15",
        ),
        (
            "<div><p style='height: 60px'>あ</p><p><b style='display: block; height: 50%'>い</b>う</p></div>",
            "あ 0,5; い 10,5; う 10,35",
        ),
        (
            "<div><table><tr><td>あ</td></tr></table><p>い</p></div>",
            "あ 1,6; い 12,5",
        ),
        ("<div style='display: contents'><p>あ</p></div>", "あ 0,5"),
        (
            "<p>あ<span style='display: inline-flex'><b>い</b><b>う</b></span>え</p>",
            "あ 0,5; い 10,5; う 20,5; え 30,5",
        ),
    ] {
        let css = format!("{css} table {{ border-spacing: 1px }} td {{ padding: 0 }}");
        assert_eq!(places(&css, body), expected, "{body}");
    }
    // An image keeps its shape, but is stretched like all others. It makes the page twice as large.
    for (style, there, white) in [
        ("width: 20px; align-self: start", (30, 56), (30, 64)),
        ("width: 20px", (30, 110), (44, 110)),
        ("height: 30px", (30, 56), (44, 56)),
    ] {
        let body = format!("<div style='height: 60px'><img src='a.png' style='{style}'/></div>");
        let page = draw(css, &body).unwrap().image().unwrap();
        assert_ne!(color(&page, there.0, there.1), WHITE, "{style}");
        assert_eq!(color(&page, white.0, white.1), WHITE, "{style}");
    }
}

#[test]
fn images_in_flex_and_grid_keep_their_shape() {
    let both = "max-width: 100%; max-height: 100%";
    // All of them are 20x30 at the start, and twice as large in the pixels here.
    for (container, style) in [
        ("display: flex; height: 30px", both),
        ("display: flex; height: 30px; align-items: center", both),
        (
            "display: flex; height: 30px; align-items: center",
            "max-height: 100%",
        ),
        (
            "display: flex; flex-direction: column; height: 30px; align-items: start",
            both,
        ),
        (
            "display: flex; flex-direction: column; height: 30px; align-items: start",
            "min-height: 0",
        ),
        ("display: grid; grid-template: 30px / 60px", both),
        ("display: grid; grid-template: 50px / 20px", both),
        (
            "display: grid; grid-template-columns: 20px",
            "max-width: 100%",
        ),
    ] {
        let body = format!("<div style='{container}'><img src='a.png' style='{style}'/></div>");
        let page = draw("", &body).unwrap().image().unwrap();
        for (x, y, is_there) in [(36, 56, true), (44, 56, false), (36, 64, false)] {
            let is_white = color(&page, x, y) == WHITE;
            assert_eq!(is_white, !is_there, "{container} {style} {x},{y}");
        }
    }
}

#[test]
fn grid_puts_boxes_in_rows_and_columns() {
    let four = "<p>あ</p><p>い</p><p>う</p><p>え</p>";
    for (style, expected) in [
        ("", "あ 0,5; い 0,25; う 0,45; え 0,65"),
        (
            "grid-template-columns: 1fr 1fr",
            "あ 0,5; い 50,5; う 0,25; え 50,25",
        ),
        (
            "grid-template-columns: 20px 1fr 3fr",
            "あ 0,5; い 20,5; う 40,5; え 0,25",
        ),
        (
            "grid-template-columns: repeat(auto-fill, 25px)",
            "あ 0,5; い 25,5; う 50,5; え 75,5",
        ),
        (
            "grid-template-columns: repeat(2, 10px 30%)",
            "あ 0,5; い 10,5; う 40,5; え 50,5",
        ),
        (
            "grid-template-columns: max-content minmax(20px, 1fr); gap: 5px 10px",
            "あ 0,5; い 20,5; う 0,30; え 20,30",
        ),
        (
            "grid-template: 30px 40px / 1fr 1fr",
            "あ 0,5; い 50,5; う 0,35; え 50,35",
        ),
        (
            "grid: auto-flow 40px / 1fr 1fr",
            "あ 0,5; い 50,5; う 0,45; え 50,45",
        ),
        (
            "grid-template-rows: 20px 20px; grid-auto-flow: column; grid-auto-columns: 40px",
            "あ 0,5; い 0,25; う 40,5; え 40,25",
        ),
        (
            "grid-template-columns: 1fr 1fr; justify-items: end",
            "あ 40,5; い 90,5; う 40,25; え 90,25",
        ),
        (
            "grid-template-columns: 20px 20px; place-content: center; height: 80px",
            "あ 30,25; い 50,25; う 30,45; え 50,45",
        ),
        (
            "display: inline-grid; grid-template-columns: auto auto",
            "あ 0,5; い 10,5; う 0,25; え 10,25",
        ),
    ] {
        let css = format!("p {{ height: auto }} div {{ display: grid; {style} }}");
        assert_eq!(
            places(&css, &format!("<div>{four}</div>")),
            expected,
            "{style}"
        );
    }
    let columns = "grid-template-columns: [a] 20px [b c] 30px [d] 40px [e]";
    let named = "grid-template: 'x x y' 20px 'z . y' 30px / 20px 30px 40px";
    for (grid, style, expected) in [
        (
            columns,
            "p:first-child { grid-column: 2 / span 2 }",
            "あ 20,5; い 0,25; う 20,25; え 50,25",
        ),
        (
            columns,
            "p:first-child { grid-column: c / e }",
            "あ 20,5; い 0,25; う 20,25; え 50,25",
        ),
        (
            columns,
            "p:last-child { grid-column: -2; grid-row: 1 }",
            "あ 0,5; い 20,5; う 0,25; え 50,5",
        ),
        (
            columns,
            "p:last-child { grid-area: 3 / d }",
            "あ 0,5; い 20,5; う 50,5; え 50,25",
        ),
        (
            named,
            "p { grid-area: y } p + p { grid-area: x } p + p + p { grid-area: z } p + p + p + p { grid-area: auto }",
            "あ 50,5; い 0,5; う 0,25; え 20,25",
        ),
        (
            columns,
            "p { place-self: center end }",
            "あ 10,5; い 40,5; う 80,5; え 10,25",
        ),
        (
            columns,
            "p { padding-left: 50% }",
            "あ 10,5; い 35,5; う 70,5; え 10,25",
        ),
    ] {
        let css = format!("p {{ height: auto }} div {{ display: grid; {grid} }} {style}");
        assert_eq!(
            places(&css, &format!("<div>{four}</div>")),
            expected,
            "{style}"
        );
    }
    // These are not valid, so the one before counts.
    for wrong in [
        "grid-template-columns: 10px, 20px",
        "grid-template-columns: repeat(auto-fill, 1fr)",
        "grid-template-columns: repeat(0, 10px)",
        "grid-template-columns: minmax(1fr, 10px)",
        "grid-template-columns: -10px",
        "grid: 'a b' 'b a'",
        "grid: 'a a' 'b'",
    ] {
        let css = format!(
            "p {{ height: auto }} div {{ display: grid; grid-template-columns: 1fr 1fr; {wrong} }}"
        );
        let expected = "あ 0,5; い 50,5; う 0,25; え 50,25";
        assert_eq!(
            places(&css, &format!("<div>{four}</div>")),
            expected,
            "{wrong}"
        );
    }
    let error = |css: &str| {
        draw(css, "<div><p>x</p></div>")
            .err()
            .map(|error| error.to_string())
    };
    for (css, what) in [
        (
            "div { display: grid; grid-template-columns: subgrid }",
            "subgrid",
        ),
        (
            "div { display: flex; align-items: last baseline }",
            "last baseline",
        ),
        (
            "div { display: grid; position: relative } p { position: absolute; grid-row: 2 }",
            "in an area",
        ),
    ] {
        assert!(
            error(css).is_some_and(|error| error.contains(what)),
            "{css}"
        );
    }
}

#[test]
fn vertical_text_has_flex_that_goes_down() {
    let css = format!("{VERTICAL} p {{ height: auto }} div {{ display: flex; gap: 10px }}");
    let body = "<div><p>あ</p><p>い</p></div>";
    assert_eq!(places(&css, body), "あ 85,0; い 85,20");
}

#[test]
fn pages_end_between_rows_of_flex() {
    let start = |css: &str, body: &str| {
        let pages = flow(css, body).unwrap();
        let first = |page: &Page| page.words[0].text.clone();
        pages.iter().map(first).collect::<Vec<_>>()
    };
    // Ten lines fit on a page.
    let lines = |count: usize| {
        (0..count)
            .map(|at| format!("l{at}<br/>"))
            .collect::<String>()
    };
    let one = format!("<div><p>{}</p></div>", lines(14));
    assert_eq!(start("div { display: flex }", &one), ["l0", "l10"]);
    let boxes: String = (0..14).map(|at| format!("<p>b{at}</p>")).collect();
    let boxes = format!("<div>{boxes}</div>");
    assert_eq!(
        start("div { display: flex; flex-direction: column }", &boxes),
        ["b0", "b10"]
    );
    // Two next to each other are 40 high, so two rows are on a page.
    let css = "div { display: flex; flex-wrap: wrap } p { width: 50%; height: 40px }";
    assert_eq!(start(css, &boxes), ["b0", "b4", "b8", "b12"]);
    let two = format!("<div><p>{}</p><p>x</p></div>", lines(14));
    let error = flow("div { display: flex }", &two)
        .err()
        .map(|error| error.to_string());
    assert!(error.is_some_and(|error| error.contains("`flex` or `grid` is higher")));
}

#[test]
fn sticky_boxes_keep_away_from_the_edges_of_a_page() {
    let css = "p { height: auto; position: sticky } div { height: 40px }";
    for (style, expected) in [
        ("", "あ 0,5; い 0,45"),
        ("top: 10px", "あ 0,15; い 0,45"),
        ("top: 10px; left: 30px; width: 10px", "あ 30,15; い 30,45"),
        // It stays in the box around it.
        ("top: 90px", "あ 0,25; い 0,65"),
        ("bottom: 50px", "あ 0,5; い 0,45"),
        ("position: -webkit-sticky; top: 10px", "あ 0,15; い 0,45"),
    ] {
        let body = "<div><p>あ</p></div><div><p>い</p></div>";
        assert_eq!(
            places(&format!("{css} p {{ {style} }}"), body),
            expected,
            "{style}"
        );
    }
    let body = "<div style='height: 60px'>あ<br/>い<p style='bottom: 60px'>う</p></div>";
    assert_eq!(places(css, body), "あ 0,5; い 0,25; う 0,25");
    let body =
        "<div style='display: flex; justify-content: end'><p style='right: 20px'>あ</p></div>";
    assert_eq!(places(css, body), "あ 70,5");
    // Only what scrolls is a page for what is in it.
    let body = "<div/><div style='overflow: hidden'><p style='top: 10px'>あ<i>い</i></p></div>";
    let moved = format!("{css} i {{ position: absolute; bottom: 0; right: 0 }}");
    assert_eq!(places(&moved, body), "あ 0,55; い 90,55");

    // Nobody scrolls a novel.
    let pages = flow(
        "p { position: sticky; top: 50px }",
        "<p>a <b style='position: sticky; top: 1px'>b</b></p>",
    );
    let first = &pages.unwrap()[0].words[0];
    assert_eq!((first.text.as_str(), first.y), ("a", 25.0));
    let sticky_line = draw(
        "body { margin: 0 } p { margin: 0; height: 60px }",
        "<p>a <b style='position: sticky; top: 20px'>b</b></p>",
    )
    .unwrap();
    let b = sticky_line.words.iter().find(|w| w.text == "b").unwrap();
    assert!((b.y - 20.0).abs() <= 1.0, "{:?}", sticky_line.words);
    // Inline `position: relative` shifts text horizontally and vertically.
    let rel = draw(
        "body { margin: 0 } p { margin: 0 } span { position: relative; left: 20px; top: 10px }",
        "<p>a<span>b</span></p>",
    )
    .unwrap();
    let a = &rel.words[0];
    let b = &rel.words[1];
    assert!(
        b.x > a.x + a.width + 15.0 && (b.y - (a.y + 10.0)).abs() < 1.0,
        "{:?}",
        rel.words
    );
    // Inline `vertical-align: top` and `bottom` align against line box edges.
    let va = draw(
        "body { margin: 0 } p { margin: 0; font-size: 40px } .t { font-size: 10px; vertical-align: top } .b { font-size: 10px; vertical-align: bottom }",
        "<p>X<span class='t'>t</span><span class='b'>b</span></p>",
    )
    .unwrap();
    let t = va.words.iter().find(|w| w.text == "t").unwrap();
    let b = va.words.iter().find(|w| w.text == "b").unwrap();
    assert!(t.y < b.y, "top={t:?} bottom={b:?}");
}

#[test]
fn block_with_different_writing_mode_draws() {
    let page = draw(
        "body { margin: 0 } p { margin: 0 } div { writing-mode: vertical-rl; height: 60px }",
        "<p>top</p><div>あいう</div><p>end</p>",
    )
    .unwrap();
    let top = page.words.iter().find(|w| w.text == "top").unwrap();
    let end = page.words.iter().find(|w| w.text == "end").unwrap();
    let vert = page.words.iter().find(|w| w.text.contains('あ')).unwrap();
    assert!(top.y < vert.y && vert.y < end.y, "{:?}", page.words);
}

#[test]
fn block_inside_styled_inline_splits_cleanly() {
    let page = draw(
        "body { margin: 0 } p { margin: 0 } span { background: red; padding: 0 4px } div { background: blue; height: 20px }",
        "<p><span>before<div/>after</span></p>",
    )
    .unwrap();
    let before = page.words.iter().find(|w| w.text == "before").unwrap();
    let after = page.words.iter().find(|w| w.text == "after").unwrap();
    assert!(before.y < after.y, "{:?}", page.words);
    let image = page.image().unwrap();
    // Red behind `before`, blue on the block between them, red behind `after`.
    let px_at = |x: f64, y: f64| color(&image, x as usize, y as usize);
    assert_eq!(px_at(1.0, before.y + 8.0), RED);
    assert_eq!(px_at(50.0, before.y + before.height + 8.0), BLUE);
    assert_eq!(px_at(after.x + after.width + 2.0, after.y + 8.0), RED);
    // Split ends drop the inner padding: `after` starts at x=0, not x=4.
    assert!(
        before.x >= 4.0 && after.x < 1.0,
        "before={before:?} after={after:?}"
    );
}

#[test]
fn first_line_marker_and_content_images_draw() {
    // `::first-line` colors only the first line red.
    let img = draw(
        "body { margin: 0 } p { margin: 0; width: 45px; font-family: 'f'; font-size: 20px; color: black } p::first-line { background: red } @font-face { font-family: 'f'; src: url('font.ttf') }",
        "<p>one two three</p>",
    )
    .unwrap()
    .image()
    .unwrap();
    let red_rows: Vec<usize> = (0..100).filter(|&y| color(&img, 2, y) == RED).collect();
    assert!(
        !red_rows.is_empty() && *red_rows.last().unwrap() < 40,
        "{red_rows:?}"
    );

    // `::marker` overrides marker text and color.
    let img = draw(
        "body { margin: 0 } ul { margin: 0; padding-left: 40px } li { font-family: 'f'; font-size: 20px } li::marker { content: 'X'; color: red } @font-face { font-family: 'f'; src: url('font.ttf') }",
        "<ul><li>item</li></ul>",
    )
    .unwrap()
    .image()
    .unwrap();
    let (pixels, (width, height)) = codec::rgb8(&img).unwrap();
    let has_red_marker = (0..height as usize).any(|y| {
        (0..40).any(|x| {
            let at = (y * width as usize + x) * 3;
            pixels[at] > 200 && pixels[at + 1] < 50 && pixels[at + 2] < 50
        })
    });
    assert!(has_red_marker, "custom ::marker did not draw red");

    // `list-style-image` draws an image marker left of the item.
    let img = draw(
        "body { margin: 0 } ul { margin: 0; padding-left: 60px } li { list-style-image: url('a.png') }",
        "<ul><li>item</li></ul>",
    )
    .unwrap()
    .image()
    .unwrap();
    let has_marker_px = (0..100).any(|y| (0..52).any(|x| color(&img, x, y) != WHITE));
    assert!(has_marker_px, "list-style-image did not draw");

    // `content: url(...)` draws an image on `::before`.
    let img = draw(
        "body { margin: 0 } p { margin: 0 } p::before { content: url('a.png') }",
        "<p/>",
    )
    .unwrap()
    .image()
    .unwrap();
    assert_ne!(color(&img, 20, 30), WHITE);
}

#[test]
fn a_part_of_the_view_is_without_the_margins_of_paper() {
    // There are 200x100 inside of them.
    let pages = flow(
        "body { margin: 0 } p { margin-left: 50vw } div { height: 50vh }",
        "<div/><p>a</p>",
    );
    let word = &pages.unwrap()[0].words[0];
    assert_eq!((word.x, word.y), (125.0, 75.0));
    let image = "<img src='a.png' style='max-width: 100%; max-height: 100%'/>";
    let css = "body { margin: 0 } div { display: flex; height: 100vh; justify-content: center; align-items: center }";
    let pages = flow(css, &format!("<div>{image}</div><p>a</p>")).unwrap();
    assert_eq!(pages.len(), 2);
}

#[test]
fn missed_spacing_wrapping_and_shape_properties_are_refused() {
    // `hyphens: none` ignores soft hyphens; `manual` breaks at them.
    let soft = "<p style='width: 25px'>aa\u{AD}bb</p>";
    let none = draw("p { hyphens: none }", soft).unwrap().words;
    let manual = draw("p { hyphens: manual }", soft).unwrap().words;
    assert_eq!(none.len(), 1, "{none:?}");
    assert_eq!(manual.len(), 2, "{manual:?}");
    // `hyphens: auto` breaks long words automatically using the document language.
    let auto = draw(
        "p { width: 55px; hyphens: auto }",
        "<p lang='en'>extensive</p>",
    )
    .unwrap()
    .words;
    assert_eq!(
        auto.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(),
        ["exten\u{AD}", "sive"]
    );
    assert!(auto[1].y > auto[0].y, "{auto:?}");
}

#[test]
fn tab_size_aligns_to_stops() {
    let words = |css: &str, body: &str| {
        draw(&format!("body {{ margin: 0 }} pre {{ margin: 0; font-family: 'f'; font-size: 10px; {css} }} @font-face {{ font-family: 'f'; src: url('font.ttf') }}"), body)
            .unwrap()
            .words
    };
    let len = words("tab-size: 40px", "<pre>a\tb</pre>");
    assert!((len[1].x - 40.0).abs() < 1.0, "{len:?}");
    let len2 = words("tab-size: 40px", "<pre>aa\tb</pre>");
    assert!((len2[1].x - 40.0).abs() < 1.0, "{len2:?}");
    let s4 = words("tab-size: 4", "<pre>\tb</pre>");
    let s8 = words("tab-size: 8", "<pre>\tb</pre>");
    assert!((s8[0].x - s4[0].x * 2.0).abs() < 1.0, "s4={s4:?} s8={s8:?}");
}

#[test]
fn box_decoration_break_clone_keeps_borders() {
    // Cloned inline border stays closed on both lines.
    let img = draw(
        "body { margin: 0 } p { margin: 0; width: 45px; font-family: 'f'; font-size: 16px } \
         span { border: 2px solid red; box-decoration-break: clone } \
         @font-face { font-family: 'f'; src: url('font.ttf') }",
        "<p><span>one two</span></p>",
    )
    .unwrap()
    .image()
    .unwrap();
    let red_rows: Vec<usize> = (0..100).filter(|&y| color(&img, 1, y) == RED).collect();
    assert!(red_rows.len() > 20, "{red_rows:?}");
    // Paginated box with clone keeps top border on page 2 and bottom border on page 1.
    let pages = flow(
        "body { margin: 0 } p { margin: 0; font-size: 16px; line-height: 20px; border: 4px solid red; box-decoration-break: clone }",
        "<p>a<br/>b<br/>c<br/>d<br/>e<br/>f<br/>g<br/>h</p>",
    )
    .unwrap();
    assert!(pages.len() >= 2, "pages={}", pages.len());
    let p2 = pages[1].image().unwrap();
    let has_top_border = (0..200).any(|y| color(&p2, 50, y) == RED);
    assert!(has_top_border, "page 2 missing cloned top border");
}

#[test]
fn text_wrap_mode_and_balance_work() {
    // `text-wrap-mode: nowrap` keeps words on a single line.
    let nw = draw(
        "body { margin: 0 } p { margin: 0; width: 30px; text-wrap: nowrap; font-family: 'f'; font-size: 16px } @font-face { font-family: 'f'; src: url('font.ttf') }",
        "<p>one two three</p>",
    )
    .unwrap()
    .words;
    assert!(nw.iter().all(|w| (w.y - nw[0].y).abs() < 0.1), "{nw:?}");

    // `text-wrap: balance` narrows the first line so both lines have similar width.
    let words = |css: &str| {
        draw(
            &format!("body {{ margin: 0 }} p {{ margin: 0; width: 100px; font-family: 'f'; font-size: 16px; {css} }} @font-face {{ font-family: 'f'; src: url('font.ttf') }}"),
            "<p>aa bb cc dd ee ff</p>",
        )
        .unwrap()
        .words
    };
    let auto = words("");
    let bal = words("text-wrap: balance");
    let line1_end = |ws: &[nmanga_ebook_paint::Word]| {
        ws.iter()
            .filter(|w| (w.y - ws[0].y).abs() < 0.1)
            .map(|w| w.x + w.width)
            .fold(0.0_f64, f64::max)
    };
    assert!(
        line1_end(&bal) < line1_end(&auto),
        "auto={auto:?} bal={bal:?}"
    );
}

#[test]
fn japanese_spacing_properties_work() {
    let words = |css: &str, body: &str| {
        draw(
            &format!("body {{ margin: 0 }} p {{ margin: 0; font-size: 20px; {css} }}"),
            body,
        )
        .unwrap()
        .words
    };
    let span =
        |ws: &[nmanga_ebook_paint::Word]| ws.last().unwrap().x + ws.last().unwrap().width - ws[0].x;
    // `text-autospace: normal` adds space between kanji and Latin/digits.
    let no_auto = words("text-autospace: no-autospace", "<p>漢a1</p>");
    let auto = words("text-autospace: normal", "<p>漢a1</p>");
    assert!(
        span(&auto) > span(&no_auto),
        "no_auto={no_auto:?} auto={auto:?}"
    );
    // `text-spacing-trim: trim-all` trims fullwidth brackets unconditionally; `space-all` keeps them.
    let trimmed = words("text-spacing-trim: trim-all", "<p>「漢」</p>");
    let spaced = words("text-spacing-trim: space-all", "<p>「漢」</p>");
    assert!(
        span(&trimmed) < span(&spaced),
        "trimmed={trimmed:?} spaced={spaced:?}"
    );
    // `hanging-punctuation: allow-end` allows trailing stops to fit at line end.
    let normal = words("width: 45px", "<p>漢漢。</p>");
    let hang = words(
        "width: 45px; hanging-punctuation: allow-end",
        "<p>漢漢。</p>",
    );
    assert!(
        hang.len() <= normal.len(),
        "normal={normal:?} hang={hang:?}"
    );
}

#[test]
fn shape_outside_narrows_float_by_shape() {
    let words = |shape: &str| {
        draw(
            &format!(
                "body {{ margin: 0 }} div {{ float: left; width: 40px; height: 40px; {shape} }} \
                 p {{ margin: 0; font-family: 'f'; font-size: 10px; line-height: 10px }} \
                 @font-face {{ font-family: 'f'; src: url('font.ttf') }}"
            ),
            "<div/><p>a<br/>b<br/>c<br/>d</p>",
        )
        .unwrap()
        .words
    };
    let box_float = words("");
    let inset_float = words("shape-outside: inset(0 20px 0 0)");
    assert!((box_float[0].x - 40.0).abs() < 1.0, "{box_float:?}");
    assert!((inset_float[0].x - 20.0).abs() < 1.0, "{inset_float:?}");
    // Circle centered at top-left leaves less width near y=0 than near y=35.
    let circle = words("shape-outside: circle(40px at 0 0)");
    assert!(circle[0].x > circle[3].x, "{circle:?}");
}

#[test]
fn absolute_block_with_different_writing_mode_draws() {
    let page = draw(
        "body { margin: 0 } p { margin: 0; position: absolute; top: 10px; right: 10px; writing-mode: vertical-rl; height: 60px }",
        "<p>あいう</p>",
    )
    .unwrap();
    let vert = page.words.iter().find(|w| w.text.contains('あ')).unwrap();
    assert!(vert.x > 60.0 && vert.y >= 10.0, "{:?}", page.words);
}

#[test]
fn closed_details_hides_its_content() {
    let words = |body| draw("", body).unwrap().words;
    let closed = words("<details><summary>head</summary>body<p>more</p></details>");
    assert_eq!(
        closed.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(),
        ["head"]
    );
    let open = words("<details open=''><summary>head</summary><p>more</p></details>");
    assert_eq!(
        open.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(),
        ["head", "more"]
    );
    let bare = words("<details><p>hidden</p></details>");
    assert!(bare.is_empty(), "{bare:?}");
    // Only the first `<summary>` stays visible when closed.
    let two = words("<details><summary>one</summary><summary>two</summary></details>");
    assert_eq!(
        two.iter().map(|w| w.text.as_str()).collect::<Vec<_>>(),
        ["one"]
    );
}

#[test]
fn logical_border_radius_follows_writing_mode() {
    let css = "div { width: 40px; height: 40px; background: red; border-start-start-radius: 20px }";
    // Horizontal: top-left corner is round (so 1,1 is white).
    check(css, "<div/>", &[(1, 1, WHITE), (38, 1, RED), (1, 38, RED)]);
    // Vertical-rl: start-start is top-right.
    check(
        &format!("body {{ writing-mode: vertical-rl }} {css}"),
        "<div/>",
        &[(98, 1, WHITE), (61, 1, RED), (98, 38, RED)],
    );
    // Vertical-lr: start-start is top-left.
    check(
        &format!("body {{ writing-mode: vertical-lr }} {css}"),
        "<div/>",
        &[(1, 1, WHITE), (38, 1, RED), (1, 38, RED)],
    );
}

#[test]
fn underline_skips_descenders_unless_turned_off() {
    let body = "<p>g</p>";
    let base = "body { margin: 0 } p { margin: 0; font-family: 'f'; font-size: 60px; color: black; text-decoration: underline; text-decoration-color: red; text-underline-offset: 2px; text-decoration-thickness: 4px } @font-face { font-family: 'f'; src: url('font.ttf') }";
    let count_red = |css: &str| {
        let image = draw(&format!("{base} {css}"), body)
            .unwrap()
            .image()
            .unwrap();
        let (pixels, (width, height)) = codec::rgb8(&image).unwrap();
        let mut count = 0;
        for y in 0..height as usize {
            for x in 0..width as usize {
                let at = (y * width as usize + x) * 3;
                if pixels[at] > 200 && pixels[at + 1] < 50 && pixels[at + 2] < 50 {
                    count += 1;
                }
            }
        }
        count
    };
    let auto = count_red("p { text-decoration-skip-ink: auto }");
    let none = count_red("p { text-decoration-skip-ink: none }");
    assert!(auto < none, "auto={auto} none={none}");
}

#[test]
fn structural_and_logical_selectors_match() {
    let words = |css: &str, body: &str| {
        draw(&format!("span, p, div {{ display: inline }} {css}"), body)
            .unwrap()
            .words
            .into_iter()
            .map(|w| w.text)
            .collect::<Vec<_>>()
    };
    let hide_non = |sel: &str, body: &str| {
        words(
            &format!("b {{ display: none }} {sel} {{ display: inline }}"),
            body,
        )
    };

    let list = "<div><b>1</b><i></i><b>2</b><b>3</b><b class='k'>4</b></div>";
    assert_eq!(hide_non("b:nth-child(even)", list), ["3"]);
    assert_eq!(hide_non("b:nth-child(2n+1)", list), ["1", "2", "4"]);
    let nums = "<div><b>1</b><b>2</b><b>3</b><b>4</b></div>";
    assert_eq!(hide_non("b:nth-child(2n+1)", nums), ["1", "3"]);
    assert_eq!(hide_non("b:nth-last-child(2)", nums), ["3"]);
    assert_eq!(
        hide_non(
            "b:nth-child(2 of .k)",
            "<div><b class='k'>1</b><b>2</b><b class='k'>3</b></div>"
        ),
        ["3"]
    );
    assert_eq!(hide_non("b:first-of-type", list), ["1"]);
    assert_eq!(hide_non("b:last-of-type", list), ["4"]);
    assert_eq!(hide_non("b:nth-of-type(2)", list), ["2"]);
    assert_eq!(hide_non("b:nth-last-of-type(2)", list), ["3"]);
    assert_eq!(
        hide_non(
            "b:only-child",
            "<div><b>a</b></div><div><b>b</b><i></i></div>"
        ),
        ["a"]
    );
    assert_eq!(
        hide_non(
            "b:only-of-type",
            "<div><b>b</b><i></i></div><div><b>x</b><b>y</b></div>"
        ),
        ["b"]
    );

    // `:empty`
    let empty_css =
        "div { width: 10px; height: 10px; background: blue } div:empty { background: red }";
    check(
        empty_css,
        "<div/><div>x</div>",
        &[(5, 5, RED), (5, 15, BLUE)],
    );

    // `:is()` vs `:where()` specificity
    check(
        "p { margin: 0; width: 10px; height: 10px } :is(#a, .b) { background: red } .b { background: blue }",
        "<p id='a'/>",
        &[(5, 5, RED)],
    );
    check(
        "p { margin: 0; width: 10px; height: 10px } :where(#a) { background: red } p { background: blue }",
        "<p id='a'/>",
        &[(5, 5, BLUE)],
    );

    // `:not()` with selector list
    assert_eq!(
        hide_non(
            "b:not(.x, .y)",
            "<b class='x'>1</b><b class='y'>2</b><b class='z'>3</b>"
        ),
        ["3"]
    );

    // `:has()`
    assert_eq!(
        hide_non(
            "div:has(> i) b",
            "<div><i></i><b>1</b></div><div><span><i></i></span><b>2</b></div>"
        ),
        ["1"]
    );
    assert_eq!(
        hide_non(
            "div:has(i) b",
            "<div><span><i></i></span><b>1</b></div><div><b>2</b></div>"
        ),
        ["1"]
    );
    assert_eq!(
        hide_non(
            "i:has(+ b) + b",
            "<div><i></i><b>1</b><span></span><b>2</b></div>"
        ),
        ["1"]
    );

    // `:lang()`
    assert_eq!(
        hide_non(
            "b:lang(en)",
            "<div lang='en-US'><b>1</b></div><div lang='fr'><b>2</b></div><div lang='eng'><b>3</b></div>"
        ),
        ["1"]
    );
    assert_eq!(
        hide_non(
            "b:lang(ja, fr)",
            "<div lang='fr-FR'><b>1</b></div><div lang='de'><b>2</b></div>"
        ),
        ["1"]
    );
}

#[test]
fn nested_rules_apply() {
    let css = "div {
        width: 10px; height: 10px; background: blue;
        p { margin: 0; width: 10px; height: 10px; background: red; }
        &amp;.alt { background: #0f0; }
        &gt; span { display: block; width: 10px; height: 10px; background: red; }
        @media screen and (min-width: 50px) {
            i { display: block; width: 10px; height: 10px; background: #0f0; }
        }
    }";
    check(
        css,
        "<div><p/></div><div class='alt'><span></span><i></i></div><div class='alt'/>",
        &[(5, 5, RED), (5, 15, RED), (5, 25, GREEN), (5, 25, GREEN)],
    );
    // Verify `&.alt` applies green on its own box (y=20..30 for the third div, shifted by span+i overflow).
    check(
        "div { width: 10px; height: 10px; background: blue; &amp;.alt { background: #0f0; } }",
        "<div/><div class='alt'/>",
        &[(5, 5, BLUE), (5, 15, GREEN)],
    );
    // Relative child rule does not match grandchildren.
    let css = "div { width: 10px; height: 10px; span { display: block; width: 10px; height: 10px; background: blue; } &gt; span { display: block; width: 10px; height: 10px; background: red; } }";
    let body = "<div><section><span/></section></div>";
    check(css, body, &[(5, 5, BLUE)]);
    let body = "<div><span/></div>";
    check(css, body, &[(5, 5, RED)]);
}

#[test]
fn supports_and_layer_work() {
    let base = "div { width: 10px; height: 10px; background: blue }";
    check(
        &format!(
            "{base} @supports (display: grid) {{ div {{ background: red }} }} \
             @supports (no-such: 1) {{ div {{ background: #0f0 }} }} \
             @supports not (no-such: 1) and selector(:has(p)) {{ div {{ width: 20px }} }}"
        ),
        "<div/>",
        &[(5, 5, RED), (15, 5, RED)],
    );
    // Layer order beats specificity, and unlayered beats layered.
    check(
        "@layer a, b; @layer b { div { background: red } } @layer a { #x { width: 10px; height: 10px; background: blue } }",
        "<div id='x'/>",
        &[(5, 5, RED)],
    );
    check(
        "@layer a { #x { background: blue } } div { width: 10px; height: 10px; background: red }",
        "<div id='x'/>",
        &[(5, 5, RED)],
    );
}

#[test]
fn initial_letter_and_ruby_properties_work() {
    // initial-letter scales and floats the ::first-letter drop cap.
    let normal = draw("p { margin: 0; font-size: 12px }", "<p>Hello world</p>")
        .unwrap()
        .words;
    let drop_cap = draw(
        "p { margin: 0; font-size: 12px } p::first-letter { initial-letter: 3 }",
        "<p>Hello world</p>",
    )
    .unwrap()
    .words;
    assert!(drop_cap[0].width > normal[0].width || drop_cap.len() > normal.len());
    assert_eq!(drop_cap[0].text, "H");
    assert!(drop_cap[1].x > drop_cap[0].x);

    // ruby-align, ruby-merge, ruby-overhang, and ruby-position: inter-character are accepted and laid out.
    let css = "p { margin: 0; font-size: 16px } \
               ruby { ruby-align: space-between; ruby-merge: collapse; ruby-overhang: none; ruby-position: inter-character } \
               rt { font-size: 8px }";
    let page = draw(css, "<p><ruby>漢<rt>か</rt></ruby></p>").unwrap();
    assert!(page.words.iter().any(|w| w.text == "漢"));
    assert!(page.words.iter().any(|w| w.text == "か"));
    let base = page.words.iter().find(|w| w.text == "漢").unwrap();
    let rt = page.words.iter().find(|w| w.text == "か").unwrap();
    assert!(rt.x > base.x);
}

#[test]
fn font_features_and_variants_are_accepted_and_shape() {
    let css = "p { margin: 0; font-size: 20px; font-kerning: none; \
               font-variant-ligatures: no-common-ligatures; \
               font-variant-numeric: oldstyle-nums tabular-nums; \
               font-variant-east-asian: proportional-width; \
               font-variant-position: super; \
               font-variant-caps: petite-caps; \
               font-feature-settings: 'liga' 0, 'kern' off; \
               font-variation-settings: 'wght' 600; \
               font-stretch: condensed }";
    let page = draw(css, "<p>Hello 123</p>").unwrap();
    assert!(!page.words.is_empty());

    // font-size-adjust rescales glyphs relative to x-height, widening the rendered word.
    let normal = draw("p { margin: 0; font-size: 16px }", "<p>Hello</p>")
        .unwrap()
        .words;
    let adjusted = draw(
        "p { margin: 0; font-size: 16px; font-size-adjust: 1.0 }",
        "<p>Hello</p>",
    )
    .unwrap()
    .words;
    assert!(adjusted[0].width > normal[0].width);
}

#[test]
fn outline_aspect_ratio_and_object_position_work() {
    // Outline sits outside the border box with outline-offset.
    check(
        "div { margin: 10px; width: 20px; height: 20px; outline: 4px solid red; outline-offset: 2px }",
        "<div/>",
        &[(10, 6, RED), (10, 9, WHITE), (20, 20, WHITE)],
    );
    // aspect-ratio derives height from width when height is auto.
    check(
        "div { width: 40px; aspect-ratio: 2 / 1; background: red }",
        "<div/>",
        &[(20, 10, RED), (20, 19, RED), (20, 22, WHITE)],
    );
    // object-position: right bottom places the 40x60 image in the bottom-right corner.
    let image = draw(
        "img { display: block; width: 80px; height: 80px; object-fit: none; object-position: right bottom }",
        "<img src='a.png'/>",
    )
    .unwrap()
    .image()
    .unwrap();
    // Top-left is empty white; bottom-right contains the image.
    assert_eq!(color(&image, 10, 10), WHITE);
    assert_ne!(color(&image, 70, 70), WHITE);
}

#[test]
fn container_queries_match_size_and_name() {
    let blue = [0, 0, 255];
    // Anonymous inline-size container matches min-width and range syntax, not max-width.
    check(
        ".wrap { container-type: inline-size; width: 40px } \
         .box { width: 10px; height: 10px; background: blue } \
         @container (min-width: 30px) { .box { background: red } } \
         @container (max-width: 20px) { .box { background: #00ff00 } }",
        "<div class='wrap'><div class='box'/></div>",
        &[(5, 5, RED)],
    );
    // Range syntax and logical inline-size query.
    check(
        ".wrap { container: card / inline-size; width: 50px } \
         .box { width: 10px; height: 10px; background: blue } \
         @container card (inline-size >= 40px) { .box { background: red } } \
         @container other (inline-size >= 10px) { .box { background: #00ff00 } }",
        "<div class='wrap'><div class='box'/></div>",
        &[(5, 5, RED)],
    );
    // Named outer container is queried even when an unnamed inner container sits between.
    check(
        ".outer { container: outer / size; width: 60px; height: 30px } \
         .inner { container-type: inline-size; width: 20px } \
         .box { width: 10px; height: 10px; background: blue } \
         @container outer (min-width: 50px) and (min-height: 25px) { .box { background: red } } \
         @container (min-width: 50px) { .box { background: #00ff00 } }",
        "<div class='outer'><div class='inner'><div class='box'/></div></div>",
        &[(5, 5, RED)],
    );
    // `inline-size` container does not match height queries.
    check(
        ".wrap { container-type: inline-size; width: 40px; height: 40px } \
         .box { width: 10px; height: 10px; background: blue } \
         @container (min-height: 10px) { .box { background: red } }",
        "<div class='wrap'><div class='box'/></div>",
        &[(5, 5, blue)],
    );
}

#[test]
fn border_radius_clips_overflow_and_images() {
    // Rounded box with overflow: hidden clips its red child at the rounded corner.
    check(
        "div { width: 40px; height: 40px; overflow: hidden; border-radius: 20px } \
         p { margin: 0; width: 40px; height: 40px; background: red }",
        "<div><p/></div>",
        &[(1, 1, WHITE), (20, 20, RED)],
    );
    // Rounded image clips its corners to white.
    check(
        "img { display: block; width: 40px; height: 40px; border-radius: 20px }",
        "<img src='a.png'/>",
        &[(1, 1, WHITE), (38, 1, WHITE)],
    );
    let mid = color(
        &draw(
            "img { display: block; width: 40px; height: 40px; border-radius: 20px }",
            "<img src='a.png'/>",
        )
        .unwrap()
        .image()
        .unwrap(),
        20,
        20,
    );
    assert_ne!(mid, WHITE);
}

#[test]
fn background_image_clip_origin_and_shorthand_work() {
    // Background image via shorthand with position, size, and no-repeat.
    let css = "div { width: 80px; height: 80px; background: url('a.png') 40px 20px / 20px 30px no-repeat }";
    let image = draw(css, "<div/>").unwrap().image().unwrap();
    assert_eq!(color(&image, 10, 10), WHITE);
    assert_ne!(color(&image, 50, 35), WHITE);
    assert_eq!(color(&image, 70, 35), WHITE);

    // `background-clip: content-box` leaves padding uncolored.
    check(
        "div { width: 20px; height: 20px; padding: 10px; background: red; background-clip: content-box }",
        "<div/>",
        &[(5, 5, WHITE), (20, 20, RED), (35, 35, WHITE)],
    );

    // `background-origin: content-box` places a gradient inside padding.
    check(
        "div { width: 20px; height: 20px; padding: 10px; background: linear-gradient(red, red) 0 0 / 20px 20px no-repeat content-box padding-box }",
        "<div/>",
        &[(5, 5, WHITE), (15, 15, RED), (35, 35, WHITE)],
    );

    // `background-clip: text` clips the background to glyph outlines.
    let img = draw(
        "body { margin: 0 } p { margin: 0; font-family: 'f'; font-size: 60px; color: transparent; background: red; background-clip: text } @font-face { font-family: 'f'; src: url('font.ttf') }",
        "<p>O</p>",
    )
    .unwrap()
    .image()
    .unwrap();
    let (pixels, (width, height)) = codec::rgb8(&img).unwrap();
    let red_count = (0..height as usize)
        .flat_map(|y| (0..width as usize).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let at = (y * width as usize + x) * 3;
            pixels[at] > 200 && pixels[at + 1] < 50 && pixels[at + 2] < 50
        })
        .count();
    assert!(red_count > 100 && red_count < 4000, "red_count={red_count}");
}

#[test]
fn box_shadow_text_shadow_and_text_stroke_draw() {
    // Hard box shadow shifts right and down.
    check(
        "div { width: 20px; height: 20px; background: blue; box-shadow: 10px 10px 0 0 red }",
        "<div/>",
        &[(5, 5, BLUE), (25, 25, RED), (5, 25, WHITE)],
    );
    // Inset box shadow draws inside the box.
    check(
        "div { width: 30px; height: 30px; background: blue; box-shadow: inset 10px 0 0 0 red }",
        "<div/>",
        &[(5, 15, RED), (20, 15, BLUE)],
    );
    // Text shadow draws shifted red copy behind black glyph.
    let img = draw(
        "body { margin: 0 } p { margin: 0; font-family: 'f'; font-size: 60px; color: black; text-shadow: 15px 0 0 red } @font-face { font-family: 'f'; src: url('font.ttf') }",
        "<p>I</p>",
    )
    .unwrap()
    .image()
    .unwrap();
    let (pixels, (width, height)) = codec::rgb8(&img).unwrap();
    let has_red = (0..height as usize).any(|y| {
        (0..width as usize).any(|x| {
            let at = (y * width as usize + x) * 3;
            pixels[at] > 200 && pixels[at + 1] < 50 && pixels[at + 2] < 50
        })
    });
    assert!(has_red, "text-shadow did not draw red");

    // `-webkit-text-stroke` and `-webkit-text-fill-color` draw red stroke.
    let img = draw(
        "body { margin: 0 } p { margin: 0; font-family: 'f'; font-size: 60px; -webkit-text-stroke: 4px red; -webkit-text-fill-color: blue } @font-face { font-family: 'f'; src: url('font.ttf') }",
        "<p>O</p>",
    )
    .unwrap()
    .image()
    .unwrap();
    let (pixels, (width, height)) = codec::rgb8(&img).unwrap();
    let has_red = (0..height as usize).any(|y| {
        (0..width as usize).any(|x| {
            let at = (y * width as usize + x) * 3;
            pixels[at] > 200 && pixels[at + 1] < 50 && pixels[at + 2] < 50
        })
    });
    let has_blue = (0..height as usize).any(|y| {
        (0..width as usize).any(|x| {
            let at = (y * width as usize + x) * 3;
            pixels[at + 2] > 200 && pixels[at] < 50 && pixels[at + 1] < 50
        })
    });
    assert!(
        has_red && has_blue,
        "stroke/fill missing: red={has_red} blue={has_blue}"
    );
}

#[test]
fn rtl_and_bidi_layout_works() {
    let face = "@font-face { font-family: A; src: url(font.ttf) } body { margin: 0; font-family: A; font-size: 10px }";
    fn find<'a>(page: &'a Page, text: &str) -> &'a nmanga_ebook_paint::Word {
        page.words
            .iter()
            .find(|w| w.text == text)
            .unwrap_or_else(|| panic!("missing word `{text}` in {:?}", page.words))
    }

    // 1. RTL paragraph right-aligns content while keeping strong-LTR Latin words in LTR order.
    let p = draw(
        &format!("{face} p {{ margin: 0; width: 100px }}"),
        "<p dir='rtl'>abc def</p>",
    )
    .unwrap();
    let abc = find(&p, "abc");
    let def = find(&p, "def");
    assert!(abc.x < def.x, "strong LTR stays LTR: {abc:?} {def:?}");
    assert!(
        (def.x + def.width - 100.0).abs() < 0.5,
        "expected right-aligned: {def:?}"
    );

    // 2. `<bdo dir="rtl">` reverses characters visually while keeping logical word text.
    let p = draw(face, "<p><bdo dir='rtl'>abc def</bdo></p>").unwrap();
    assert!(
        find(&p, "def").x < find(&p, "abc").x,
        "expected bidi-override to place def left of abc: {:?}",
        p.words
    );

    // 3. `<br/>` preserves `<bdo>` override across lines.
    let p = draw(
        &format!("{face} p {{ margin: 0 }}"),
        "<p><bdo dir='rtl'>abc<br/>def</bdo></p>",
    )
    .unwrap();
    assert!(find(&p, "def").y > find(&p, "abc").y);

    // 4. Logical `margin-inline-start` and `padding-inline-start` flip to the right in RTL.
    let p = draw(
        &format!("{face} div {{ direction: rtl; width: 100px; padding-inline-start: 20px; box-sizing: border-box }}"),
        "<div>abc</div>",
    )
    .unwrap();
    let abc = find(&p, "abc");
    assert!(
        (abc.x + abc.width - 80.0).abs() < 0.5,
        "expected padding-inline-start on right: {abc:?}"
    );

    // 5. `text-indent` indents from the right edge in RTL.
    let p = draw(
        &format!("{face} p {{ margin: 0; width: 100px; direction: rtl; text-indent: 20px }}"),
        "<p>abc</p>",
    )
    .unwrap();
    let abc = find(&p, "abc");
    assert!(
        (abc.x + abc.width - 80.0).abs() < 0.5,
        "expected right indent: {abc:?}"
    );

    // 6. RTL table reverses column order.
    let p = draw(
        &format!("{face} table {{ direction: rtl; width: 100px }}"),
        "<table><tr><td>1</td><td>2</td></tr></table>",
    )
    .unwrap();
    assert!(find(&p, "1").x > find(&p, "2").x);

    // 7. RTL flex and grid reverse item order.
    let p = draw(
        &format!(
            "{face} section {{ display: flex; direction: rtl; width: 100px }} div {{ width: 20px }}"
        ),
        "<section><div>1</div><div>2</div></section>",
    )
    .unwrap();
    assert!(find(&p, "1").x > find(&p, "2").x);
    let p = draw(
        &format!("{face} section {{ display: grid; grid-template-columns: 1fr 1fr; direction: rtl; width: 100px }}"),
        "<section><div>1</div><div>2</div></section>",
    )
    .unwrap();
    assert!(find(&p, "1").x > find(&p, "2").x);

    // 8. `::first-line` background aligns with RTL text on the right.
    let img = draw(
        &format!("{face} p {{ margin: 0; width: 100px }} p::first-line {{ background: #ff0 }}"),
        "<p dir='rtl'>abc</p>",
    )
    .unwrap()
    .image()
    .unwrap();
    let (pixels, (width, height)) = codec::rgb8(&img).unwrap();
    let yellow = |x: usize, y: usize| {
        let at = (y * width as usize + x) * 3;
        pixels[at] > 200 && pixels[at + 1] > 200 && pixels[at + 2] < 50
    };
    assert!(
        !(0..height as usize).any(|y| yellow(2, y)),
        "RTL ::first-line background leaked to left edge"
    );
    assert!(
        (0..height as usize).any(|y| yellow(width as usize - 10, y)),
        "RTL ::first-line background missing on right"
    );

    // 9. Wrapped inline `border-inline-start` stays on the right edge of line 1 in RTL.
    let img = draw(
        &format!("{face} p {{ margin: 0; width: 50px; line-height: 20px }} span {{ border-inline-start: 4px solid red }}"),
        "<p dir='rtl'><span>aaaa bbbb cccc</span></p>",
    )
    .unwrap()
    .image()
    .unwrap();
    let (pixels, (width, height)) = codec::rgb8(&img).unwrap();
    let red = |x: usize, y: usize| {
        let at = (y * width as usize + x) * 3;
        pixels[at] > 200 && pixels[at + 1] < 50 && pixels[at + 2] < 50
    };
    let line1_mid = (height as usize).min(20);
    assert!(
        (0..line1_mid).any(|y| (44..52).any(|x| red(x, y))),
        "expected red border-inline-start on right of line 1 (x=44..52)"
    );
    assert!(
        !(0..line1_mid).any(|y| (0..6).any(|x| red(x, y))),
        "unexpected red border on left of line 1"
    );

    // 10. `float: inline-start` floats right in RTL.
    let p = draw(
        &format!("{face} p {{ margin: 0; width: 100px }} b {{ float: inline-start; width: 20px }}"),
        "<p dir='rtl'><b>ab</b>cd</p>",
    )
    .unwrap();
    assert!(
        find(&p, "ab").x > find(&p, "cd").x,
        "expected inline-start float on right in RTL: {:?}",
        p.words
    );

    // 11. `box-decoration-break: clone` keeps RTL lines within the right edge.
    let p = draw(
        &format!("{face} p {{ margin: 0; width: 50px; line-height: 20px }} span {{ padding: 0 5px; border: 2px solid red; box-decoration-break: clone }}"),
        "<p dir='rtl'>a <span>bb cc dd</span></p>",
    )
    .unwrap();
    let a = find(&p, "a");
    assert!(
        a.x + a.width <= 50.5,
        "expected cloned RTL span to stay within width 50: {a:?}"
    );

    // 12. `white-space: pre-wrap` hanging spaces do not push RTL text past the right edge.
    let p = draw(
        &format!("{face} pre {{ margin: 0; width: 45px; white-space: pre-wrap; direction: rtl }}"),
        "<pre>aaaa   bbbb   cccc</pre>",
    )
    .unwrap();
    let aaaa = find(&p, "aaaa");
    assert!(
        aaaa.x + aaaa.width <= 45.5,
        "expected pre-wrap RTL line to stay within width 45: {aaaa:?}"
    );
}

#[test]
fn individual_transforms_gradients_lists_and_effects_work() {
    // Individual `translate`, `rotate`, `scale` properties render without error and move pixels.
    let img = draw(
        "body { margin: 0 } div { width: 20px; height: 20px; background: red; translate: 30px 10px; rotate: 15deg; scale: 1.5 }",
        "<div/>",
    )
    .unwrap()
    .image()
    .unwrap();
    let (pixels, (w, _h)) = codec::rgb8(&img).unwrap();
    let is_red = |x: usize, y: usize| {
        let at = (y * w as usize + x) * 3;
        pixels[at] > 200 && pixels[at + 1] < 50 && pixels[at + 2] < 50
    };
    assert!(
        is_red(40, 20) && !is_red(2, 2),
        "individual transforms moved box"
    );

    // Radial, repeating-linear, repeating-radial, conic, and vertical gradients all draw.
    for (css, body) in [
        (
            "div { width: 40px; height: 40px; background: radial-gradient(red, blue) }",
            "<div/>",
        ),
        (
            "div { width: 40px; height: 40px; background: repeating-linear-gradient(45deg, red 0, red 5px, blue 5px, blue 10px) }",
            "<div/>",
        ),
        (
            "div { width: 40px; height: 40px; background: repeating-radial-gradient(circle, red 0, red 5px, blue 5px, blue 10px) }",
            "<div/>",
        ),
        (
            "div { width: 40px; height: 40px; background: conic-gradient(red, yellow, lime, blue, red) }",
            "<div/>",
        ),
        (
            "body { writing-mode: vertical-rl } div { width: 40px; height: 40px; background: linear-gradient(90deg, red, blue) }",
            "<div/>",
        ),
    ] {
        assert!(draw(css, body).unwrap().image().is_ok(), "{css}");
    }

    // String markers and CJK/disclosure counter styles draw; unsupported filters refuse.
    assert!(draw("ul { list-style-type: '-> ' }", "<ul><li>x</li></ul>").is_ok());
    assert!(
        draw(
            "ol { list-style-type: cjk-ideographic }",
            "<ol><li>x</li></ol>"
        )
        .is_ok()
    );
    assert!(
        draw(
            "ul { list-style-type: disclosure-closed }",
            "<ul><li>x</li></ul>"
        )
        .is_ok()
    );
    assert!(
        draw(
            "ul { list-style-type: disclosure-open }",
            "<ul><li>x</li></ul>"
        )
        .is_ok()
    );

    // `clip-path`, `mix-blend-mode`, and supported `filter` operations draw; unsupported filters refuse.
    let img = draw(
        "body { margin: 0 } div { width: 40px; height: 40px; background: red; clip-path: circle(15px at 20px 20px) }",
        "<div/>",
    )
    .unwrap()
    .image()
    .unwrap();
    let (pixels, (w, _h)) = codec::rgb8(&img).unwrap();
    let is_red = |x: usize, y: usize| {
        let at = (y * w as usize + x) * 3;
        pixels[at] > 200 && pixels[at + 1] < 50 && pixels[at + 2] < 50
    };
    assert!(
        is_red(20, 20) && !is_red(1, 1),
        "clip-path circle clips corner"
    );

    assert!(
        draw(
            "div { width: 30px; height: 30px; background: red; mix-blend-mode: multiply }",
            "<div/>"
        )
        .is_ok()
    );
    assert!(draw("div { width: 30px; height: 30px; background: red; filter: blur(2px) drop-shadow(3px 3px 2px blue) opacity(80%) }", "<div/>").is_ok());
    assert!(draw("div { filter: grayscale(1) }", "<div/>").is_err());
}

#[test]
fn boxes_can_be_turned_in_all_directions() {
    let square = "div { width: 40px; height: 40px; background: red; transform-origin: 0 0;";
    // From the side, only half of it is seen.
    for how in [
        "transform: rotateY(60deg)",
        "transform: rotate3d(0, 2, 0, 60deg)",
        "rotate: y 60deg",
        "rotate: 60deg 0 1 0",
        "rotate: y calc(30deg * 2)",
        "scale: calc(1 - 0.5) 1",
        "scale: 50% 1 7",
        "transform: scale3d(0.5, 1, 9)",
        "transform: matrix3d(.5,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1)",
        "transform: scaleX(cos(60deg)) translateZ(9px)",
    ] {
        let css = format!("{square} {how} }}");
        check(&css, "<div/>", &[(18, 38, RED), (22, 38, WHITE)]);
    }
    let moved = [
        (9, 25, WHITE),
        (11, 25, RED),
        (11, 19, WHITE),
        (49, 59, RED),
    ];
    check(
        &format!("{square} transform: translate3d(10px, 20px, 30px) }}"),
        "<div/>",
        &moved,
    );
    // What is behind the page gets in front of it when it is turned.
    check(
        &format!("{square} transform: rotateY(90deg) translateZ(20px) rotateY(-90deg) }}"),
        "<div/>",
        &[(18, 9, WHITE), (22, 9, RED), (58, 9, RED)],
    );
    for how in [
        "transform: perspective(99px) rotateY(9deg)",
        "transform: matrix3d(1,0,0,.1, 0,1,0,0, 0,0,1,0, 0,0,0,1)",
        "transform-origin: 0 0 9px",
    ] {
        let found = draw(&format!("div {{ {how} }}"), "<div>x</div>");
        assert!(
            matches!(found, Err(PaintError::Unsupported { .. })),
            "{how}"
        );
    }
    check(
        "div { background: red; height: 9px; width: calc(100px * sin(30deg) + 1px * pow(2, 3) + 1px * sqrt(4)) }",
        "<div/>",
        &[(59, 4, RED), (61, 4, WHITE)],
    );
}

#[test]
fn a_box_can_be_cut_to_a_shape() {
    let square = "div { width: 40px; height: 40px; background: red; clip-path:";
    let hole = [(2, 2, RED), (20, 20, WHITE), (38, 38, RED)];
    let middle = [(4, 4, WHITE), (20, 20, RED), (36, 36, WHITE)];
    for (shape, places) in [
        (
            "polygon(evenodd, 0 0, 40px 0, 40px 40px, 0 40px, 0 0, 10px 10px, 30px 10px, 30px 30px, 10px 30px, 10px 10px)",
            hole,
        ),
        ("path(evenodd, 'M0 0H40V40H0Z M10 10H30V30H10Z')", hole),
        ("path('M10 10H30V30H10Z')", middle),
        ("rect(10px 30px 75% 25%)", middle),
        ("xywh(10px 10px 20px 50%)", middle),
        ("inset(calc(5px * 2))", middle),
        ("inset(0 round 50%)", middle),
        (
            "circle(farthest-side at 60px 20px)",
            [(1, 1, WHITE), (20, 20, RED), (1, 20, RED)],
        ),
        // Two points have nothing between them.
        (
            "polygon(0 0, 40px 40px)",
            [(4, 4, WHITE), (20, 19, WHITE), (36, 36, WHITE)],
        ),
    ] {
        check(&format!("{square} {shape} }}"), "<div/>", &places);
    }
    check(
        &format!("{square} padding-box; border: 10px solid blue }}"),
        "<div/>",
        &[(5, 30, WHITE), (12, 30, RED), (55, 30, WHITE)],
    );
    // Its shadow is cut too, and a shape can be larger than the box.
    check(
        &format!("{square} inset(0 -9px 0 0); box-shadow: 0 0 0 9px lime }}"),
        "<div/>",
        &[(45, 20, GREEN), (20, 45, WHITE)],
    );
    // The sides are those of the page and not of the text.
    for mode in ["vertical-rl", "vertical-lr"] {
        let css = format!("{square} inset(0 10px 20px 0); writing-mode: {mode} }}");
        check(
            &css,
            "<div/>",
            &[(28, 18, RED), (32, 18, WHITE), (28, 22, WHITE)],
        );
    }
    for shape in ["url(#a)", "shape(from 0 0, close)", "margin-box"] {
        let found = draw(&format!("{square} {shape} }}"), "<div/>");
        assert!(
            matches!(found, Err(PaintError::Unsupported { .. })),
            "{shape}"
        );
    }
}

#[test]
fn colors_are_mixed_with_what_is_in_the_same_box() {
    let css = "section { width: 40px; height: 40px; background: yellow } \
         i { display: block; width: 20px; height: 20px; background: #0ff; mix-blend-mode: multiply }";
    let body = "<section><div><i/></div></section>";
    check(css, body, &[(9, 9, GREEN)]);
    for apart in [
        "isolation: isolate",
        "position: relative; z-index: 0",
        "transform: rotate(0deg)",
        "opacity: 0.999",
        "clip-path: inset(0)",
        "mix-blend-mode: normal; will-change: auto; filter: blur(0)",
    ] {
        check(
            &format!("{css} div {{ {apart} }}"),
            body,
            &[(9, 9, [0, 255, 255])],
        );
    }
    // White paper is not a part of the page.
    let same = "div { width: 9px; height: 9px; background: red; mix-blend-mode: difference }";
    check(same, "<div/>", &[(4, 4, RED)]);
    check(
        &format!("body {{ background: white }} {same}"),
        "<div/>",
        &[(4, 4, [0, 255, 255])],
    );
}

#[test]
fn filters_come_one_after_the_other() {
    let css = "div { margin: 20px; width: 20px; height: 20px; background: red;";
    // The second shadow is also one of the first.
    check(
        &format!("{css} filter: drop-shadow(10px 0 blue) drop-shadow(0 10px lime) }}"),
        "<div/>",
        &[
            (25, 25, RED),
            (45, 25, BLUE),
            (25, 45, GREEN),
            (45, 45, GREEN),
        ],
    );
    check(
        &format!("{css} rotate: 90deg; filter: drop-shadow(10px 0 blue) }}"),
        "<div/>",
        &[(25, 45, BLUE), (45, 25, WHITE)],
    );
    check(
        &format!("{css} writing-mode: vertical-rl; filter: drop-shadow(10px 0 blue) }}"),
        "<div/>",
        &[(45, 25, BLUE), (25, 45, WHITE)],
    );
}

#[test]
fn a_box_goes_on_over_pages_with_its_look() {
    let body: String = (0..25).map(|at| format!("<p>w{at}</p>")).collect();
    let body = format!("<div>{body}</div>");
    let all: Vec<String> = (0..25).map(|at| format!("w{at}")).collect();
    // One that is higher than a page has all of its text, however it looks.
    for look in [
        "opacity: 0.5",
        "transform: translate(5px)",
        "translate: 5px",
        "filter: blur(1px)",
        "mix-blend-mode: multiply",
        "clip-path: inset(0)",
    ] {
        let pages = flow(&format!("div {{ {look} }}"), &body).unwrap();
        assert_eq!(pages.len(), 3, "{look}");
        assert_eq!(text(&pages).join(" "), all.join(" "), "{look}");
    }
    // A smaller one that is turned stays in one piece.
    let small = format!("<p>a</p><p>b</p>{body}").replace("<p>w9</p>", "</div><p>x</p><div>");
    let pages = flow("div { rotate: 1deg }", &small).unwrap();
    assert_eq!(text(&pages)[..2], ["a b", "w0 w1 w2 w3 w4 w5 w6 w7 w8 x"]);

    // What is behind it goes on from where the page before ended, over 250 pixels in all.
    let shades = "linear-gradient(red 100px, lime 100px 200px, blue 200px)";
    let look = |css: &str, places: [(usize, usize); 3]| {
        let pages = flow(css, &body).unwrap();
        let at = |(page, (x, y)): (&Page, (usize, usize))| color(&page.image().unwrap(), x, y);
        pages.iter().zip(places).map(at).collect::<Vec<_>>()
    };
    let corner = [(200, 30), (200, 30), (200, 30)];
    let end = [(200, 120), (200, 120), (200, 70)];
    let css = format!("div {{ background: {shades} }}");
    assert_eq!(look(&css, corner), [RED, GREEN, BLUE]);
    assert_eq!(look(&css, end), [RED, GREEN, BLUE]);
    let css = format!("div {{ background: {shades}; box-decoration-break: clone }}");
    assert_eq!(look(&css, corner), [RED, RED, RED]);
    // One that is there once is not on each page.
    let css = "div { background: linear-gradient(red, red) 0 100% / 100% 20px no-repeat }";
    assert_eq!(look(css, end), [WHITE, WHITE, RED]);
    let css = "div { background: linear-gradient(red, red) 0 0 / 100% 20px no-repeat }";
    assert_eq!(look(css, corner), [RED, WHITE, WHITE]);
}

#[test]
fn a_part_of_a_line_has_a_look_of_its_own() {
    // The letter is a square, and so is what is behind it.
    let css = "@font-face { font-family: A; src: url(font.ttf) } body { font: 20px/20px A } b { font-weight: normal; background: red; color: red;";
    let page = |css: &str, body: &str| {
        let page = draw(css, body).unwrap();
        (page.image().unwrap(), page.words)
    };
    let (plain, words) = page(&format!("{css} }}"), "a <b>b</b> c");
    let x = words.iter().find(|word| word.text == "b").unwrap().x as usize;
    assert_eq!(color(&plain, x + 1, 2), RED);
    for (look, over) in [
        ("opacity: 0.5", [255, 128, 128]),
        ("filter: opacity(50%)", [255, 128, 128]),
        ("clip-path: inset(0 0 10px 0)", RED),
        ("mix-blend-mode: multiply", RED),
    ] {
        let (image, moved) = page(&format!("{css} {look} }}"), "a <b>b</b> c");
        let found = color(&image, x + 1, 2);
        let off = found.iter().zip(over).map(|(a, b)| a.abs_diff(b)).max();
        assert!(off <= Some(1), "{look}: {found:?}");
        let places = |words: &[nmanga_ebook_paint::Word]| {
            let place =
                |word: &nmanga_ebook_paint::Word| (word.x.round() as i64, word.y.round() as i64);
            words.iter().map(place).collect::<Vec<_>>()
        };
        assert_eq!(places(&moved), places(&words), "{look}");
    }
    // One in another is less visible than each of them.
    let (image, _) = page(
        &format!("{css} opacity: 0.5 }} i {{ font-style: normal; opacity: 0.5 }}"),
        "a <i><b>b</b></i> c",
    );
    assert!(color(&image, x + 1, 2)[1].abs_diff(191) <= 1);
    // They do not go around a block, a float, or what has its own place.
    for body in [
        "<b><div>a</div></b>",
        "<b>a <i style=\"float: left\">b</i></b>",
        "<b>a <i style=\"position: absolute\">b</i></b>",
    ] {
        let found = draw(&format!("{css} opacity: 0.5 }}"), body);
        assert!(
            matches!(found, Err(PaintError::Unsupported { .. })),
            "{body}"
        );
    }
}

#[test]
fn words_are_in_the_order_of_the_text() {
    let body = "<p>one</p><p class=\"x\">two</p><p>three <b class=\"y\">four</b> five</p>";
    for css in [
        ".x { opacity: 0.5 }",
        ".x { position: relative; z-index: 3 } .y { opacity: 0.5 }",
        ".x { transform: rotate(3deg) } .y { filter: blur(1px) }",
        ".x { position: relative; z-index: -1 }",
        ".y { position: relative; left: 3px }",
        ".y { display: inline-block }",
    ] {
        assert_eq!(
            text(&flow(css, body).unwrap()),
            ["one two three four five"],
            "{css}"
        );
    }
}

#[test]
fn a_line_without_room_can_end_in_dots() {
    let font =
        "@font-face { font-family: A; src: url(font.ttf) } body { margin: 0; font: 20px/20px A }";
    let shown = |css: &str, body: &str| {
        let css = format!("{font} div {{ width: 50px; white-space: nowrap; {css} }}");
        let page = draw(&css, body).unwrap();
        let words = page.words.iter().map(|word| word.text.clone());
        (words.collect::<Vec<_>>().join(" "), page.image().unwrap())
    };
    let dots = "overflow: hidden; text-overflow: ellipsis";
    let (words, image) = shown(dots, "<div>ab cd ef gh ij kl</div>");
    assert!(
        "ab cd ef gh".starts_with(words.trim()) && words.len() < 9,
        "{words}"
    );
    let is_white = |x: usize| (0..20).all(|y| color(&image, x, y) == WHITE);
    assert!(!(0..50).all(is_white) && (50..100).all(is_white));
    // It needs something that cuts it, and is not there if all has room.
    for (css, body) in [
        ("text-overflow: ellipsis", "<div>ab cd ef gh ij kl</div>"),
        ("overflow: hidden", "<div>ab cd ef gh ij kl</div>"),
        (dots, "<div>ab</div>"),
    ] {
        let (words, _) = shown(css, body);
        assert!(body.contains(&format!(">{words}<")), "{css}: {words}");
    }
    // The first letter is always there.
    assert_eq!(
        shown(&format!("{dots}; width: 3px"), "<div>abc</div>").0,
        "a"
    );
    // What is too wide goes to the left in text from right to left.
    let css = "div { width: 20px; margin-left: 50px; white-space: nowrap; direction: rtl } \
         i { display: inline-block; width: 30px; height: 10px; background: red }";
    check(
        css,
        "<div><i/></div>",
        &[(41, 5, RED), (69, 5, RED), (71, 5, WHITE)],
    );
    for value in ["'x'", "clip ellipsis", "fade"] {
        let found = draw(&format!("div {{ text-overflow: {value} }}"), "<div/>");
        assert!(
            matches!(found, Err(PaintError::Unsupported { .. })),
            "{value}"
        );
    }
}

#[test]
fn a_fieldset_has_its_legend_on_its_border() {
    let css = "fieldset { margin: 0; border: 4px solid blue; padding: 6px; background: red } \
         legend { width: 20px; height: 24px; padding: 0 } p { height: 10px; margin: 0; background: lime }";
    let body = "<fieldset><p/><legend/></fieldset>";
    // The legend is on the border and 24 pixels high, so that starts 10 pixels lower.
    check(
        css,
        body,
        &[
            (50, 5, WHITE),
            (50, 12, BLUE),
            (20, 12, RED),
            (20, 5, WHITE),
            (50, 20, RED),
            (50, 35, GREEN),
            (50, 42, RED),
            (50, 48, BLUE),
            (50, 51, WHITE),
        ],
    );
    for (place, x) in [("center", 50), ("right", 85)] {
        let body = format!("<fieldset><legend align=\"{place}\"/><p/></fieldset>");
        check(css, &body, &[(20, 12, BLUE), (x, 12, RED)]);
    }
    // One that is not high does not move the border.
    let low = format!("{css} legend {{ height: 2px }}");
    check(&low, body, &[(50, 1, BLUE), (50, 15, GREEN)]);
    let cut = format!("{css} fieldset {{ overflow: hidden }}");
    assert!(matches!(
        draw(&cut, body),
        Err(PaintError::Unsupported { .. })
    ));

    // One that is on two pages has it only on the first.
    let lines: String = (0..15).map(|at| format!("<p>w{at}</p>")).collect();
    let css = "fieldset { margin: 0; border: 4px solid blue; padding: 6px }";
    let body = format!("<fieldset><legend>a</legend>{lines}</fieldset>");
    let pages = flow(css, &body).unwrap();
    assert_eq!(
        text(&pages)[0].split(' ').take(2).collect::<Vec<_>>(),
        ["a", "w0"]
    );
    assert_eq!(pages.len(), 2);
    assert_eq!(text(&pages).join(" ").split(' ').count(), 16);
}

#[test]
fn a_dialog_is_only_there_if_it_is_open() {
    let css = "dialog { padding: 0; border: 0; background: red; width: 20px; height: 20px }";
    check(css, "<dialog/>", &[(50, 10, WHITE)]);
    check(
        css,
        "<dialog open=\"\"/>",
        &[(50, 10, RED), (35, 10, WHITE)],
    );
}

#[test]
fn an_outline_can_look_carved() {
    let css = "div { margin: 20px; width: 20px; height: 20px; outline: 8px inset #808080 }";
    let page = draw(css, "<div/>").unwrap().image().unwrap();
    let (above, below) = (color(&page, 30, 15), color(&page, 30, 45));
    assert!(above[0] < below[0], "{above:?} {below:?}");
    assert_eq!(color(&page, 30, 30), WHITE);
}

#[test]
fn a_box_can_have_an_image_for_its_borders() {
    // Red on the left half and blue on the right one, over 60x40 pixels.
    let halves = "linear-gradient(90deg, red 50%, blue 50%)";
    let css = |more: &str| {
        format!(
            "div {{ box-sizing: border-box; width: 60px; height: 40px; border: 10px solid lime; {more} }}"
        )
    };
    let around = [
        (2, 20, RED),
        (25, 5, RED),
        (35, 5, BLUE),
        (55, 35, BLUE),
        (30, 20, WHITE),
    ];
    check(
        &css(&format!("border-image: {halves} 10")),
        "<div/>",
        &around,
    );
    // The middle is only there if it is asked for, or with the prefix.
    let whole = [(2, 20, RED), (25, 20, RED), (35, 20, BLUE), (55, 35, BLUE)];
    check(
        &css(&format!("border-image: {halves} 10 fill")),
        "<div/>",
        &whole,
    );
    check(
        &css(&format!("-webkit-border-image: {halves} 10")),
        "<div/>",
        &whole,
    );
    for (more, places) in [
        // Half as wide, and 4 pixels out of the box.
        (
            "10 / 0.5",
            vec![(2, 20, RED), (7, 20, WHITE), (57, 20, BLUE)],
        ),
        (
            "10 / 4px / 4px",
            vec![(61, 20, BLUE), (57, 20, WHITE), (30, 42, BLUE)],
        ),
        // Its left part again and again.
        (
            "0 50% 10 10 repeat",
            vec![(25, 35, RED), (5, 5, WHITE), (55, 20, BLUE)],
        ),
        (
            "10 / 0 10px",
            vec![(5, 20, RED), (30, 2, WHITE), (55, 20, BLUE)],
        ),
    ] {
        let css = css(&format!("border-image: {halves} {more}"));
        check(&css, "<div/>", &places);
    }
    // It goes without a border that has a style, and is away with a new one.
    let bare = format!("border: 0; border-image: {halves} 10 / 10px");
    check(&css(&bare), "<div/>", &around);
    let new = format!("border-image: {halves} 10; border: 10px solid lime");
    check(&css(&new), "<div/>", &[(2, 20, GREEN), (55, 35, GREEN)]);
    let none = "border-image: none 10 / 1 / 1 round";
    check(&css(none), "<div/>", &[(2, 20, GREEN)]);
    // The sides are those of the page, and not of the text.
    let turned = format!(
        "{} html {{ writing-mode: vertical-rl }}",
        css(&format!("border-image: {halves} 10"))
    );
    check(
        &turned,
        "<div/>",
        &[(42, 20, RED), (98, 20, BLUE), (65, 5, RED)],
    );

    // One that is on three pages has a part of it on each.
    let body: String = (0..25).map(|at| format!("<p>w{at}</p>")).collect();
    let shades = "linear-gradient(red 100px, lime 100px 200px, blue 200px)";
    let css = format!(
        "div {{ border: solid; border-width: 0 0 0 10px; border-image: {shades} 0 0 0 10 }}"
    );
    let pages = flow(&css, &format!("<div>{body}</div>")).unwrap();
    let found = pages
        .iter()
        .map(|page| color(&page.image().unwrap(), 28, 30));
    assert_eq!(found.collect::<Vec<_>>(), [RED, GREEN, BLUE]);

    // Its upper border is on the first page, and the lower one on the last.
    let css = "div { border: 10px solid; border-image: linear-gradient(red, red) 1 }";
    let pages = flow(css, &format!("<div>{body}</div>")).unwrap();
    let upper = pages
        .iter()
        .map(|page| color(&page.image().unwrap(), 120, 28));
    assert_eq!(upper.collect::<Vec<_>>(), [RED, WHITE, WHITE]);
}

#[test]
fn an_svg_behind_a_box_is_as_large_as_it_says() {
    let svg = "url(\"data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' width='20' height='20'%3E\
         %3Crect width='20' height='20' fill='red'/%3E%3C/svg%3E\")";
    let css = format!("div {{ width: 90px; height: 90px; background: {svg} no-repeat }}");
    check(
        &css,
        "<div/>",
        &[(1, 1, RED), (18, 18, RED), (21, 5, WHITE), (5, 21, WHITE)],
    );
}

#[test]
fn borders_on_each_page_have_room() {
    let body: String = (0..25).map(|at| format!("<p>w{at}</p>")).collect();
    let clone = "-webkit-box-decoration-break: clone; box-decoration-break: clone";
    let all: Vec<String> = (0..25).map(|at| format!("w{at}")).collect();
    // The text on each page, and where the first and the last word of it are in the 100 pixels of the page.
    let look = |css: &str, body: &str| {
        let pages = flow(css, body).unwrap();
        assert_eq!(text(&pages).join(" "), all.join(" "), "{css}");
        let place = |page: &Page| {
            let (first, last) = (page.words.first().unwrap(), page.words.last().unwrap());
            let place = |y: f64| (y - 25.0).round() as i64;
            (
                page.words.len(),
                place(first.y),
                place(last.y + last.height),
            )
        };
        (pages.iter().map(place).collect::<Vec<_>>(), pages)
    };
    let one = format!("div {{ border: 10px solid red; padding: 5px 0; {clone} }}");
    let (places, pages) = look(&one, &format!("<div>{body}</div>"));
    assert_eq!(
        places.iter().map(|one| one.0).collect::<Vec<_>>(),
        [7, 7, 7, 4]
    );
    for (count, top, bottom) in &places {
        assert!(
            (13..=17).contains(top) && *bottom <= 87,
            "{count} {top} {bottom}"
        );
    }
    for page in &pages[..3] {
        let image = page.image().unwrap();
        // In the middle of the page: the border, the padding on both sides of the text, and nothing below.
        for (y, expected) in [
            (30, RED),
            (37, WHITE),
            (112, WHITE),
            (118, RED),
            (126, WHITE),
        ] {
            assert_eq!(color(&image, 120, y), expected, "{y}");
        }
    }
    // One in another, with a box between them that is cut without borders.
    let two = format!(
        "{one} section {{ border: solid blue; border-width: 4px 0; {clone} }} main {{ border: solid lime; border-width: 3px 0 }}"
    );
    let (places, pages) = look(
        &two,
        &format!("<div><main><section>{body}</section></main></div>"),
    );
    assert!(
        places.iter().all(|one| one.1 >= 17 && one.2 <= 83),
        "{places:?}"
    );
    let middle = pages[1].image().unwrap();
    assert_eq!(
        [30, 37, 41].map(|y| color(&middle, 120, y)),
        [RED, WHITE, BLUE]
    );
    // What comes after such a box does not get its borders.
    let (before, after) = body.split_at(body.find("<p>w9").unwrap());
    let (places, _) = look(&one, &format!("<div>{before}</div>{after}"));
    assert_eq!(
        places.iter().map(|one| one.0).collect::<Vec<_>>(),
        [7, 7, 10, 1]
    );

    // Borders that are as high as a page are an error, and not a page without text.
    let huge = format!("div {{ border: 46px solid red; {clone} }}");
    assert!(matches!(
        flow(&huge, &format!("<div>{body}</div>")),
        Err(PaintError::Size(_))
    ));
}

#[test]
fn text_goes_into_columns() {
    // Each `p` is a bar that is 10 pixels high, and the box is 100 wide.
    let css = |more: &str| {
        format!(
            "div {{ column-gap: 20px; {more} }} p {{ margin: 0; height: 10px; background: red; break-inside: avoid }} \
             .b {{ background: blue }} hr {{ margin: 0; border: 0; height: 10px; background: lime; column-span: all }} \
             section {{ height: 5px; background: lime }}"
        )
    };
    let bars = |count: usize| "<p/>".repeat(count - 1) + "<p class='b'/>";
    let after = "<section/>";
    // The second one gets less if the number is odd, and what is below starts after the higher one.
    let places = [
        (5, 25, RED),
        (45, 5, WHITE),
        (65, 5, RED),
        (65, 15, BLUE),
        (65, 25, WHITE),
        (5, 32, GREEN),
    ];
    for more in [
        "columns: 2",
        "column-count: 2",
        "-webkit-columns: 2",
        "columns: 40px",
        "columns: 30px 2",
    ] {
        check(
            &css(more),
            &format!("<div>{}</div>{after}", bars(5)),
            &places,
        );
    }
    // A third one does not fit, and with more than there is room for they are narrower.
    check(
        &css("columns: 5px 3"),
        &format!("<div>{}</div>", bars(3)),
        &[(5, 5, RED), (45, 5, RED), (85, 5, BLUE), (45, 12, WHITE)],
    );
    // Without `balance`, the first one is full before the next one starts, and more are on the side.
    let full = "columns: 60px 2; column-gap: 0; width: 60px; height: 20px; column-fill: auto";
    check(
        &css(full),
        &format!("<div>{}</div>{after}", bars(3)),
        &[
            (25, 5, RED),
            (25, 15, RED),
            (65, 5, BLUE),
            (65, 12, WHITE),
            (25, 22, GREEN),
        ],
    );
    // Something over all of them, and a line between them.
    let body = format!("<div>{}<hr/>{}</div>{after}", bars(2), bars(4));
    let places = [
        (5, 5, RED),
        (65, 5, BLUE),
        (50, 5, BLUE),
        (45, 5, WHITE),
        (50, 15, GREEN),
        (5, 35, RED),
        (65, 35, BLUE),
        (50, 35, BLUE),
        (5, 42, GREEN),
    ];
    check(
        &css("columns: 2; column-rule: 4px solid blue"),
        &body,
        &places,
    );
    // What a book says about where they end.
    let body = "<div><p/><p style='break-before: column'/><p/><p class='b'/></div>";
    check(
        &css("columns: 2"),
        body,
        &[(5, 5, RED), (5, 15, WHITE), (65, 15, RED), (65, 25, BLUE)],
    );
    let body = "<div><p/><p style='break-after: avoid'/><p/><p class='b'/></div>";
    check(
        &css("columns: 2"),
        body,
        &[(5, 5, RED), (5, 25, RED), (65, 5, BLUE), (65, 15, WHITE)],
    );
    // A box without text is cut anywhere.
    let body = "<div><p style='height: 60px; break-inside: auto'/></div>";
    check(
        &css("columns: 2"),
        body,
        &[(5, 28, RED), (65, 28, RED), (5, 32, WHITE), (65, 32, WHITE)],
    );
    // From the right to the left, and from the top to the bottom.
    check(
        &css("columns: 2; direction: rtl"),
        &format!("<div>{}</div>", bars(3)),
        &[(65, 15, RED), (5, 5, BLUE), (5, 15, WHITE)],
    );
    let turned = "html { writing-mode: vertical-rl } div { columns: 2; column-gap: 20px; height: 100px } \
                  p { margin: 0; width: 10px; background: red; break-inside: avoid } .b { background: blue }";
    check(
        turned,
        &format!("<div>{}</div>", bars(3)),
        &[
            (95, 5, RED),
            (85, 5, RED),
            (95, 65, BLUE),
            (85, 65, WHITE),
            (95, 50, WHITE),
        ],
    );
    // An absolute position without a place is where the text is.
    let body = "<div><p/><p/><b style='position: absolute; width: 5px; height: 5px; background: blue'/><p/></div>";
    check(
        &css("columns: 2"),
        body,
        &[(5, 15, RED), (62, 2, BLUE), (67, 2, RED)],
    );
}

#[test]
fn columns_go_on_over_pages() {
    let words = |from: usize, to: usize| {
        (from..to)
            .map(|at| format!("<p>w{at}</p>"))
            .collect::<String>()
    };
    let all: Vec<String> = (0..60).map(|at| format!("w{at}")).collect();
    let look = |css: &str, body: &str| {
        let pages = flow(css, body).unwrap();
        // The words are in their order, and each of them is there once.
        assert_eq!(text(&pages).join(" "), all.join(" "), "{css}");
        pages
            .iter()
            .map(|page| page.words.len())
            .collect::<Vec<_>>()
    };
    let css = "div { columns: 2 }";
    // 10 lines fit on a page. The last page has as much in one column as in the other.
    assert_eq!(
        look(css, &format!("<div>{}</div>", words(0, 60))),
        [20, 20, 20]
    );
    let body = format!(
        "{}<div>{}</div>{}",
        words(0, 5),
        words(5, 50),
        words(50, 60)
    );
    // 5 lines and two columns of 5, then two of 10, then 15 words in 8 lines and 2 below them.
    assert_eq!(look(css, &body), [15, 20, 17, 8]);
    // They fill the room that is left also if they would fit on a page of their own.
    let body = format!(
        "{}<div>{}</div>{}",
        words(0, 8),
        words(8, 24),
        words(24, 60)
    );
    assert_eq!(look(css, &body)[0], 12);
    // Unless the book wants them to be on one.
    let whole = "div { columns: 2; break-inside: avoid }";
    assert_eq!(look(whole, &body)[0], 8);
    // More than one box with them, where each one starts after the one before.
    let body: String = (0..6)
        .map(|at| format!("<div>{}</div>", words(at * 10, at * 10 + 10)))
        .collect();
    assert_eq!(look(css, &body), [20, 20, 20]);
    let body: String = (0..4)
        .map(|at| format!("<div>{}</div>", words(at * 15, at * 15 + 15)))
        .collect();
    assert_eq!(look(css, &body).iter().sum::<usize>(), 60);

    let paged = "div { columns: 2 } p { page-break-before: always }";
    let error = flow(paged, "<div><p>a</p></div>")
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("a new page in columns"), "{error}");
}

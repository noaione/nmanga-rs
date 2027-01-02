//! The `epub` commands, on small books made here.

mod common;

use std::fs;
use std::path::Path;

use common::{CONTAINER, Run, epub_file, names, on, package, png, xhtml};
use nmanga_image::codec;
use tempfile::TempDir;

fn utf16(text: &str) -> Vec<u8> {
    let text = format!("\u{feff}{text}");
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn white(size: u32) -> Vec<u8> {
    codec::white_png((size, size)).unwrap()
}

#[test]
fn extract() {
    let home = TempDir::new().unwrap();
    let epub = home.path().join("本.epub");
    let jpg = b"not really a jpeg".to_vec();
    let pages = [
        "Text/blank.xhtml",
        "Text/%E8%A1%A8%E7%B4%99.xhtml",
        "Text/svg.xhtml",
        "Text/words.xhtml",
        "Text/gone.xhtml",
        "Text/placeholder.xhtml",
        "Text/lost.xhtml",
        "Text/utf16.xhtml",
    ];
    epub_file(
        &epub,
        &[
            ("META-INF/container.xml", CONTAINER.into()),
            ("OEBPS/content.opf", package(&pages, &[], "now")),
            (
                "OEBPS/Text/blank.xhtml",
                xhtml("<p>&nbsp;&#160; </p>\r\n<!-- <img src=\"no.png\"/> -->"),
            ),
            (
                "OEBPS/Text/表紙.xhtml",
                xhtml("<p>Cover</p><img src=\"../Images/%E8%A1%A8%E7%B4%99.png\"/>"),
            ),
            (
                "OEBPS/Text/svg.xhtml",
                xhtml(
                    "<svg xmlns=\"http://www.w3.org/2000/svg\">\
                     <image href=\"./../Images/a&amp;b.JPG\"/></svg>",
                ),
            ),
            ("OEBPS/Text/words.xhtml", xhtml("<p>Only words</p>")),
            (
                "OEBPS/Text/placeholder.xhtml",
                xhtml("<svg data-placeholder-src=\"x.png\"><image href=\"x.png\"/></svg>"),
            ),
            (
                "OEBPS/Text/lost.xhtml",
                xhtml("<img src=\"../Images/lost.png\"/><img src=\"../../../out.png\"/>"),
            ),
            (
                "OEBPS/Text/utf16.xhtml",
                utf16("<html><body><img src='/OEBPS/Images/表紙.png'/></body></html>"),
            ),
            ("OEBPS/Images/表紙.png", png()),
            ("OEBPS/Images/a&b.JPG", jpg.clone()),
        ],
    );
    let out = home.path().join("out");
    let run = |options: &str| {
        let options = format!("-o out {options}");
        on(&home, "epub", &[Path::new("extract"), &epub], &options)
    };

    let first = run("");
    assert_eq!(first.code, Some(1), "{}", first.err);
    // Page 5 and both images of page 7 are not there, and their numbers stay free.
    let expected = [
        "i_0000.png",
        "i_0001.png",
        "i_0002.jpg",
        "i_0004.png",
        "i_0007.png",
    ];
    assert_eq!(names(&out), expected, "{}", first.err);
    assert!(
        first.err.contains("left out 1 page with text and no image"),
        "{}",
        first.err
    );
    assert!(
        first.err.contains("could not read 3 files"),
        "{}",
        first.err
    );
    assert_eq!(fs::read(out.join("i_0001.png")).unwrap(), png());
    assert_eq!(fs::read(out.join("i_0002.jpg")).unwrap(), jpg);
    assert_eq!(fs::read(out.join("i_0007.png")).unwrap(), png());
    // The first one takes the size of the next image, as none came before.
    assert_eq!(fs::read(out.join("i_0000.png")).unwrap(), white(2));
    assert_eq!(fs::read(out.join("i_0004.png")).unwrap(), white(2));

    fs::write(out.join("i_0001.png"), "mine").unwrap();
    let again = run("");
    assert!(
        again.err.contains("Skipped 5 images that exist"),
        "{}",
        again.err
    );
    assert_eq!(fs::read(out.join("i_0001.png")).unwrap(), b"mine");
    run("-f");
    assert_eq!(fs::read(out.join("i_0001.png")).unwrap(), png());
}

fn unpacked(root: &Path, files: &[(&str, Vec<u8>)]) {
    for (name, data) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
}

fn merge(home: &TempDir, options: &str) -> Run {
    let paths = [
        Path::new("merge-images"),
        Path::new("book"),
        Path::new("new"),
    ];
    on(home, "epub", &paths, options)
}

#[test]
fn merge_images() {
    let home = TempDir::new().unwrap();
    let root = home.path().join("book");
    let page = xhtml(
        "\r\n<!-- <img src=\"../Images/表紙.png\"/> -->\r\n\
         <![CDATA[<img src=\"../Images/表紙.png\"/>]]>\r\n\
         <p>src=\"../Images/表紙.png\" url(../Images/a&amp;b.png)</p>\r\n\
         <img  src = '../Images/%E8%A1%A8%E7%B4%99.png#x' srcset=\"../Images/a&amp;b.png 2x, c.png\"/>\r\n\
         <a href=\"../Images/./表紙.png?v=1\">a</a>\r\n\
         <div style=\"background:url(&quot;../Images/a&amp;b.png&quot;)\"/>\r\n\
         <style>/* url(../Images/表紙.png) */ p { x: url( ../Images/表紙.png ) }</style>",
    );
    let css = "/* url(../Images/big.PNG) */\n.a { content: \"url(../Images/big.PNG)\"; \
               b: URL('../Images/big.PNG') }\n";
    let images = [
        ("Images/%E8%A1%A8%E7%B4%99.png", "image/png"),
        ("Images/a&amp;b.png", "image/png"),
        ("Images/big.PNG", "image/png"),
    ];
    let opf = package(&["Text/p.xhtml"], &images, "now");
    unpacked(
        &root,
        &[
            ("META-INF/container.xml", CONTAINER.into()),
            ("OEBPS/content.opf", opf.clone()),
            ("OEBPS/Text/p.xhtml", page.clone()),
            (
                "OEBPS/Text/q.xhtml",
                utf16("<img src=\"../Images/表紙.png\"/>"),
            ),
            ("OEBPS/Styles/s.css", css.into()),
            ("OEBPS/Images/表紙.png", png()),
            ("OEBPS/Images/a&b.png", png()),
            ("OEBPS/Images/big.PNG", png()),
        ],
    );
    unpacked(
        &home.path().join("new"),
        &[
            ("表紙.jpg", b"one".to_vec()),
            ("deep/A&B.WEBP", b"two".to_vec()),
            ("big.png", b"three".to_vec()),
        ],
    );

    let run = merge(&home, "--remove-originals");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.err.contains("Merged 3 replacement images"),
        "{}",
        run.err
    );
    let images = root.join("OEBPS/Images");
    assert_eq!(names(&images), ["a&b.webp", "big.png", "表紙.jpg"]);
    assert_eq!(fs::read(images.join("big.png")).unwrap(), b"three");

    let read = |name: &str| fs::read(root.join(name)).unwrap();
    let expected = String::from_utf8(page)
        .unwrap()
        .replace("%E7%B4%99.png#x", "%E7%B4%99.jpg#x")
        .replace("a&amp;b.png 2x", "a&amp;b.webp 2x")
        .replace("./表紙.png?v=1", "./表紙.jpg?v=1")
        .replace("b.png&quot;", "b.webp&quot;")
        .replace("url( ../Images/表紙.png )", "url( ../Images/表紙.jpg )");
    assert_eq!(
        String::from_utf8(read("OEBPS/Text/p.xhtml")).unwrap(),
        expected
    );
    assert_eq!(
        read("OEBPS/Text/q.xhtml"),
        utf16("<img src=\"../Images/表紙.jpg\"/>")
    );
    assert_eq!(
        String::from_utf8(read("OEBPS/Styles/s.css")).unwrap(),
        css.replace("'../Images/big.PNG'", "'../Images/big.png'")
    );
    let expected = String::from_utf8(opf)
        .unwrap()
        .replace(
            "%E7%B4%99.png\" media-type=\"image/png",
            "%E7%B4%99.jpg\" media-type=\"image/jpeg",
        )
        .replace(
            "b.png\" media-type=\"image/png",
            "b.webp\" media-type=\"image/webp",
        )
        .replace("big.PNG", "big.png");
    assert_eq!(
        String::from_utf8(read("OEBPS/content.opf")).unwrap(),
        expected
    );
}

#[test]
fn merge_images_changes_nothing_when_it_refuses() {
    let home = TempDir::new().unwrap();
    let root = home.path().join("book");
    let images = [("Images/a.png", "image/png")];
    let opf = package(&["p.xhtml"], &images, "now");
    let page = xhtml("<img src=\"Images/a.png\"/>");
    unpacked(
        &root,
        &[
            ("META-INF/container.xml", CONTAINER.into()),
            ("OEBPS/content.opf", opf.clone()),
            ("OEBPS/p.xhtml", page.clone()),
            ("OEBPS/Images/a.png", png()),
        ],
    );
    let new = home.path().join("new");
    let refused = |message: &str| {
        let run = merge(&home, "--remove-originals");
        assert_eq!(run.code, Some(1), "{}", run.err);
        assert!(run.err.contains(message), "{}", run.err);
        assert!(run.err.contains("Nothing was changed."), "{}", run.err);
        assert_eq!(fs::read(root.join("OEBPS/content.opf")).unwrap(), opf);
        assert_eq!(fs::read(root.join("OEBPS/p.xhtml")).unwrap(), page);
        assert_eq!(fs::read(root.join("OEBPS/Images/a.png")).unwrap(), png());
    };

    unpacked(&new, &[("other.jpg", png())]);
    refused("no image in");
    unpacked(&new, &[("a.jpg", png())]);
    fs::write(root.join("OEBPS/Images/A.JPG"), "taken").unwrap();
    refused("is there already");
    fs::remove_file(root.join("OEBPS/Images/A.JPG")).unwrap();
    unpacked(&new, &[("x/a.webp", png())]);
    refused("more than one image could replace");
}

/// A book with one page for each of `pages`, a name and the image it shows.
fn comic(path: &Path, pages: &[(&str, Vec<u8>)], modified: &str) {
    let spine: Vec<String> = pages
        .iter()
        .map(|(name, _)| format!("{name}.xhtml"))
        .collect();
    let spine: Vec<&str> = spine.iter().map(String::as_str).collect();
    let mut files = vec![
        ("META-INF/container.xml".to_owned(), CONTAINER.into()),
        (
            "OEBPS/content.opf".to_owned(),
            package(&spine, &[], modified),
        ),
    ];
    for (name, image) in pages {
        let body = format!("<img src=\"{name}.png\"/>");
        files.push((format!("OEBPS/{name}.xhtml"), xhtml(&body)));
        if !image.is_empty() {
            files.push((format!("OEBPS/{name}.png"), image.clone()));
        }
    }
    let files: Vec<(&str, Vec<u8>)> = files
        .iter()
        .map(|(name, data)| (name.as_str(), data.clone()))
        .collect();
    epub_file(path, &files);
}

#[test]
fn diff() {
    let home = TempDir::new().unwrap();
    let (old, new) = (home.path().join("old.epub"), home.path().join("new.epub"));
    let run = |options: &str| on(&home, "epub", &[Path::new("diff"), &old, &new], options);
    let mut longer = png();
    longer.extend(b"more bytes, same pixels");
    let pages = [("一", white(3)), ("二", png()), ("三", white(5))];

    comic(&old, &pages, "monday");
    comic(&new, &pages, "friday");
    let same = run("");
    assert_eq!(same.code, Some(0), "{}{}", same.out, same.err);
    assert!(
        same.out.contains("3 pages and 2 other files are identical"),
        "{}",
        same.out
    );
    let strict = run("--strict-metadata -C 0");
    assert_eq!(strict.code, Some(1), "{}", strict.err);
    assert!(
        strict.out.contains("-    <dc:date>monday</dc:date>"),
        "{}",
        strict.out
    );
    // It is an answer, not an error.
    assert!(!strict.err.contains("error"), "{}", strict.err);
    assert!(!strict.err.contains(".rs:"), "{}", strict.err);

    // A page in the middle does not move the others.
    let mut inserted = pages.to_vec();
    inserted.insert(1, ("新", white(7)));
    comic(&new, &inserted, "friday");
    let added = run("");
    assert_eq!(added.code, Some(1), "{}", added.err);
    // The page and the package document, which lists it.
    for expected in ["   2  added", "3 pages and 1 other file", "Found 2 changes"] {
        assert!(added.out.contains(expected), "{}", added.out);
    }

    // Books whose pages are all named and written alike, except for their numbers. One page is
    // new, and another one is changed.
    let numbered = |path: &Path, sizes: &[u32]| {
        let names: Vec<String> = (1..=sizes.len()).map(|n| format!("p{n:03}")).collect();
        let names = names.iter().map(String::as_str);
        let pages: Vec<_> = names.zip(sizes.iter().map(|&size| white(size))).collect();
        comic(path, &pages, "monday");
    };
    numbered(&old, &[1, 2, 3, 4, 5, 6, 7, 8]);
    numbered(&new, &[1, 2, 20, 3, 4, 5, 6, 30, 8]);
    let moved = run("");
    for expected in ["   3  added", "   8  modified", "5 pages only moved"] {
        assert!(moved.out.contains(expected), "{}", moved.out);
    }
    assert!(moved.out.contains("Found 3 changes"), "{}", moved.out);

    comic(&old, &pages, "monday");
    let changed = [("一", white(4)), ("二", longer), ("三", white(6))];
    comic(&new, &changed, "friday");
    let changed = run("");
    for expected in [
        "image-modified",
        "(resized)",
        "re-encoded",
        "% of the pixels",
    ] {
        assert!(changed.out.contains(expected), "{}", changed.out);
    }

    // What neither has is said, and is no difference.
    let lost = [("一", white(3)), ("二", Vec::new())];
    comic(&old, &lost, "monday");
    comic(&new, &lost, "monday");
    let lost = run("");
    assert_eq!(lost.code, Some(0), "{}", lost.err);
    assert!(
        lost.out.contains("image is missing in both books"),
        "{}",
        lost.out
    );

    fs::write(&new, "not a zip").unwrap();
    let broken = run("");
    assert_eq!(broken.code, Some(1), "{}", broken.err);
    assert!(broken.err.contains("cannot open"), "{}", broken.err);
}

/// Image-only pages keep their bytes, and the number of their place in the spine.
#[test]
fn render_copies_image_only_pages() {
    let home = TempDir::new().unwrap();
    let pages = ["a.xhtml", "gone.xhtml", "b.xhtml"];
    let jpg = b"not really a jpeg".to_vec();
    unpacked(
        &home.path().join("book"),
        &[
            ("META-INF/container.xml", CONTAINER.into()),
            ("OEBPS/content.opf", package(&pages, &[], "now")),
            ("OEBPS/a.xhtml", xhtml("<div><img src=\"A.JPG\"/></div>")),
            ("OEBPS/b.xhtml", xhtml("<img src=\"b.webp\"/>")),
            ("OEBPS/A.JPG", jpg.clone()),
            ("OEBPS/b.webp", jpg.clone()),
        ],
    );
    let run = |options: &str| {
        let paths = [Path::new("render"), Path::new("book")];
        on(&home, "epub", &paths, options)
    };
    let options = "-o out --default-w 10 --default-h 10";
    let out = home.path().join("out");

    let first = run(options);
    assert_eq!(first.code, Some(1), "{}", first.err);
    assert!(first.err.contains("2 copied"), "{}", first.err);
    assert!(first.err.contains("OEBPS/gone.xhtml"), "{}", first.err);
    assert_eq!(names(&out), ["i_0000.jpg", "i_0002.webp"]);
    assert_eq!(fs::read(out.join("i_0000.jpg")).unwrap(), jpg);

    fs::write(out.join("i_0000.jpg"), "mine").unwrap();
    let again = run(options);
    assert!(again.err.contains("Skipped 2 pages"), "{}", again.err);
    assert_eq!(fs::read(out.join("i_0000.jpg")).unwrap(), b"mine");
    run(&format!("{options} -f"));
    assert_eq!(fs::read(out.join("i_0000.jpg")).unwrap(), jpg);
}

#[test]
fn render_needs_only_the_books() {
    let home = TempDir::new().unwrap();
    let jpg = b"not really a jpeg".to_vec();
    let book = |name: &str, pages: &[&str]| {
        let path = home.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let page = xhtml("<img src=\"a.jpg\"/>");
        let files = [
            ("META-INF/container.xml", CONTAINER.into()),
            ("OEBPS/content.opf", package(pages, &[], "now")),
            ("OEBPS/a.xhtml", page.clone()),
            ("OEBPS/b.xhtml", page),
            ("OEBPS/a.jpg", jpg.clone()),
        ];
        epub_file(&path, &files);
    };
    book("in/one v1.5.epub", &["a.xhtml", "b.xhtml"]);
    book("in/two.epub", &["a.xhtml", "gone.xhtml"]);
    book("other/two.epub", &["a.xhtml"]);
    let run = |books: &[&str], options: &str| {
        let books = ["render"].iter().chain(books);
        let paths: Vec<&Path> = books.map(Path::new).collect();
        on(&home, "epub", &paths, options)
    };
    let has = |folder: &str| names(&home.path().join(folder));

    let done = run(&["in/one v1.5.epub"], "");
    assert_eq!(done.code, Some(0), "{}", done.err);
    assert_eq!(has("one v1.5"), ["i_0000.jpg", "i_0001.jpg"]);

    // One that fails does not stop the others.
    let books = ["in/two.epub", "in/one v1.5.epub"];
    let done = run(&books, "-o all -p 2-3");
    assert_eq!(done.code, Some(1), "{}", done.err);
    assert!(done.err.contains("1 of 2 books"), "{}", done.err);
    assert!(done.err.contains("only 2 pages"), "{}", done.err);
    assert_eq!(has("all/one v1.5"), ["i_0001.jpg"]);

    for (books, options, problem) in [
        (
            &["in/two.epub", "other/two.epub"][..],
            "",
            "two of the books",
        ),
        (&["in/two.epub"], "-p 9", "none of the pages"),
        (&["in/two.epub"], "--size 5x", "such as 1400x2000"),
        (&["in/two.epub"], "--margin 50%", "from 0 to 40"),
        (&["in/two.epub"], "--font a.ttf", "no file a.ttf"),
        (&["in/two.epub"], "--font serif=", "sans-serif=Inter.ttf"),
        (
            &["other/two.epub"],
            "-o fonts --font NoneOfThese",
            "not installed",
        ),
        (&["in/two.epub"], "--dpi 300 --size 5x5", "--size"),
        (&["in"], "", "need another folder"),
    ] {
        let done = run(books, options);
        assert_ne!(done.code, Some(0), "{options}");
        assert!(done.err.contains(problem), "{options}: {}", done.err);
    }
}

#[test]
fn diff_accepts_unpacked_folders() {
    let home = TempDir::new().unwrap();
    let opf = package(&["Text/p1.xhtml"], &[], "now");
    let page = xhtml("<img src=\"../Images/p1.png\"/>");
    let files = [
        ("META-INF/container.xml", CONTAINER.into()),
        ("OEBPS/content.opf", opf),
        ("OEBPS/Text/p1.xhtml", page),
        ("OEBPS/Images/p1.png", png()),
    ];
    let epub = home.path().join("book.epub");
    epub_file(&epub, &files);
    let folder = home.path().join("unpacked");
    unpacked(&folder, &files);

    // An EPUB file and its unpacked folder compare identical.
    let run = on(&home, "epub", &[Path::new("diff"), &epub, &folder], "");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("No differences"), "{}", run.err);

    // Two unpacked folders report changes normally.
    let other = home.path().join("other");
    unpacked(&other, &files);
    fs::write(other.join("OEBPS/Images/p1.png"), white(2)).unwrap();
    let run = on(&home, "epub", &[Path::new("diff"), &folder, &other], "");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.out.contains("Found 1 change"), "{}", run.out);
}

#[test]
fn merge_images_accepts_archive() {
    let home = TempDir::new().unwrap();
    let root = home.path().join("book");
    let opf = package(&["p.xhtml"], &[("Images/a.png", "image/png")], "now");
    unpacked(
        &root,
        &[
            ("META-INF/container.xml", CONTAINER.into()),
            ("OEBPS/content.opf", opf),
            ("OEBPS/p.xhtml", xhtml("<img src=\"Images/a.png\"/>")),
            ("OEBPS/Images/a.png", png()),
        ],
    );
    let cbz = home.path().join("new.cbz");
    {
        use std::io::Write;
        let file = fs::File::create(&cbz).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("sub/a.jpg", zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"replacement").unwrap();
        zip.finish().unwrap();
    }
    let run = on(
        &home,
        "epub",
        &[Path::new("merge-images"), &root, &cbz],
        "--remove-originals",
    );
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.err.contains("Merged 1 replacement image"),
        "{}",
        run.err
    );
    assert_eq!(names(&root.join("OEBPS/Images")), ["a.jpg"]);
    assert_eq!(
        fs::read(root.join("OEBPS/Images/a.jpg")).unwrap(),
        b"replacement"
    );
}

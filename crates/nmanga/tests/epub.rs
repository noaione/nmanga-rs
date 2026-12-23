//! The `epub` commands, on small books made here.

mod common;

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use common::{names, on, png};
use nmanga_image::codec;
use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

fn book(path: &Path, files: &[(&str, Vec<u8>)]) {
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    for (name, data) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

const CONTAINER: &str = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="other.pdf" media-type="application/pdf"/>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

/// A package document with a spine of `pages`, named from `OEBPS`.
fn package(pages: &[&str], images: &[(&str, &str)], modified: &str) -> Vec<u8> {
    let mut manifest = String::new();
    let mut spine = String::new();
    for (at, page) in pages.iter().enumerate() {
        manifest += &format!(
            "    <item id=\"p{at}\" href=\"{page}\" media-type=\"application/xhtml+xml\"/>\n"
        );
        spine += &format!("    <itemref idref=\"p{at}\"/>\n");
    }
    for (at, (image, kind)) in images.iter().enumerate() {
        manifest += &format!("    <item id=\"i{at}\" href=\"{image}\" media-type=\"{kind}\"/>\n");
    }
    format!(
        "<?xml version=\"1.0\"?>\n<package xmlns=\"http://www.idpf.org/2007/opf\">\n  \
         <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n    <dc:title>本</dc:title>\n    \
         <meta property=\"dcterms:modified\">{modified}</meta>\n    \
         <dc:date>{modified}</dc:date>\n  </metadata>\n  <manifest>\n{manifest}  </manifest>\n  \
         <spine>\n{spine}  </spine>\n</package>\n"
    )
    .into_bytes()
}

fn xhtml(body: &str) -> Vec<u8> {
    format!(
        "\u{feff}<?xml version=\"1.0\"?>\r\n<!DOCTYPE html>\r\n\
         <html xmlns=\"http://www.w3.org/1999/xhtml\">\r\n<head><title>Title</title></head>\r\n\
         <body>{body}</body>\r\n</html>\r\n"
    )
    .into_bytes()
}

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
    book(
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

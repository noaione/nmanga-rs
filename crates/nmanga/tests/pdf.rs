//! `pdf expand` and `pdf wide`, on small PDFs made here.

mod common;

use std::fs;
use std::path::Path;

use common::{Run, on};
use flpdf::{EncryptParams, PageDocumentHelper, Pdf, PdfWriter};
use tempfile::TempDir;

/// The data of an image, which is not read. It has to stay as it is.
const IMAGE: &str = "not really a JPEG";

/// A PDF of `objects`, which are numbered from 1. The first one is the catalog.
fn file(objects: &[String]) -> Vec<u8> {
    let mut data = "%PDF-1.5\n".to_owned();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (at, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", data.len());
        data += &format!("{} 0 obj\n{object}\nendobj\n", at + 1);
    }
    let start = data.len();
    let id = "<30313233343536373839616263646566>";
    data += &format!(
        "{table}trailer\n<</Size {} /Root 1 0 R /ID [{id} {id}]>>\nstartxref\n{start}\n%%EOF\n",
        objects.len() + 1
    );
    data.into_bytes()
}

/// A page tree with `tree` in its root, and the given pages. The first page is object 3, and
/// `others` come after the last page.
fn document(tree: &str, pages: &[&str], others: &[&str]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len())
        .map(|at| format!("{} 0 R", at + 3))
        .collect();
    let mut objects = vec![
        "<</Type /Catalog /Pages 2 0 R>>".to_owned(),
        format!(
            "<</Type /Pages /Count {} /Kids [{}] {tree}>>",
            kids.len(),
            kids.join(" ")
        ),
    ];
    let page = |page: &&str| format!("<</Type /Page /Parent 2 0 R {page}>>");
    objects.extend(pages.iter().map(page));
    objects.extend(others.iter().map(|&object| object.to_owned()));
    file(&objects)
}

fn save(dir: &TempDir, document: Vec<u8>) {
    fs::write(dir.path().join("in.pdf"), document).unwrap();
}

fn pdf(dir: &TempDir, command: &str, options: &str) -> Run {
    on(
        dir,
        "pdf",
        &[Path::new(command), Path::new("in.pdf")],
        options,
    )
}

/// The `key` box that each page has itself.
fn boxes(path: &Path, key: &str) -> Vec<Option<Vec<f64>>> {
    let mut pdf = Pdf::open_mem_owned(fs::read(path).unwrap()).unwrap();
    let pages = PageDocumentHelper::new(&mut pdf).get_all_pages().unwrap();
    pages
        .into_iter()
        .map(|page| {
            let found = page.try_get_key(key.as_bytes()).unwrap();
            let numbers = found.as_array()?;
            let number = |n: &flpdf::ObjectHandle| n.try_get_numeric_value().unwrap();
            Some(numbers.iter().map(number).collect())
        })
        .collect()
}

#[test]
fn expand_adds_to_the_sides_the_reader_sees() {
    let dir = TempDir::new().unwrap();
    let image = format!(
        "<</Type /XObject /Subtype /Image /Width 1 /Height 1 /Filter /DCTDecode /Length {}>>\n\
         stream\n{IMAGE}\nendstream",
        IMAGE.len()
    );
    let document = document(
        "/MediaBox [0 0 600 800]",
        &[
            // The corners in any order, and the box and one of its numbers as references.
            "/CropBox 7 0 R /Resources <</XObject <</I 9 0 R>>>>",
            "/CropBox [100 100 500 700] /Rotate 90",
            // Pages that do not start at 0, and a box wider than its page.
            "/MediaBox [-300 -300 300 500] /CropBox [-200 -200 200 400]",
            // The whole page, so there is nothing to add.
            "",
        ],
        &["[500 8 0 R 100 100]", "700", &image],
    );
    save(&dir, document);

    let run = pdf(&dir, "expand", "-e 1/2/3/4 -o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("Expanded 3 pages"), "{}", run.err);
    assert!(
        run.err.contains("nothing to expand on 1 page"),
        "{}",
        run.err
    );
    let out = dir.path().join("out.pdf");
    assert_eq!(
        boxes(&out, "/CropBox"),
        [
            Some(vec![96.0, 97.0, 502.0, 701.0]),
            // Turned a quarter clockwise, the top of the reader is the left of the page.
            Some(vec![99.0, 96.0, 503.0, 702.0]),
            Some(vec![-204.0, -203.0, 202.0, 401.0]),
            None,
        ]
    );
    // The image has the same data, and only the second ID is new.
    let after = fs::read(&out).unwrap();
    let image = format!("stream\n{IMAGE}");
    assert!(after.windows(image.len()).any(|w| w == image.as_bytes()));
    let mut document = Pdf::open_mem_owned(after).unwrap();
    let id = document.trailer().try_get_key(b"/ID").unwrap();
    let id = |at| id.try_get_array_item(at).unwrap().as_string().unwrap();
    assert_eq!(id(0), b"0123456789abcdef");
    assert_ne!(id(1), b"0123456789abcdef");
}

#[test]
fn expand_follows_what_is_inherited() {
    let dir = TempDir::new().unwrap();
    let tree = "/MediaBox [0 0 600 800] /CropBox [100 100 500 700]";
    save(&dir, document(tree, &[""], &[]));
    // A missing bleed box is the CropBox, and none of them leaves the MediaBox.
    let run = pdf(&dir, "expand", "-e 150 -b bleed -o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let out = dir.path().join("out.pdf");
    assert_eq!(
        boxes(&out, "/BleedBox"),
        [Some(vec![0.0, 0.0, 600.0, 800.0])]
    );
    assert_eq!(boxes(&out, "/CropBox"), [None]);
}

#[test]
fn expand_picks_pages_and_keeps_old_files() {
    let dir = TempDir::new().unwrap();
    let page = "/CropBox [100 100 500 700]";
    save(&dir, document("/MediaBox [0 0 600 800]", &[page; 4], &[]));

    let run = pdf(&dir, "expand", "-e 10 -p odd,4,9 -o in.pdf");
    assert_eq!(run.code, Some(2), "{}", run.err);
    assert!(run.err.contains("already exists"), "{}", run.err);

    let run = pdf(&dir, "expand", "-e 10 -p odd,4,9 -o in.pdf -f");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("left out: 009"), "{}", run.err);
    let changed: Vec<bool> = boxes(&dir.path().join("in.pdf"), "/CropBox")
        .into_iter()
        .map(|found| found.unwrap()[0] == 90.0)
        .collect();
    assert_eq!(changed, [true, false, true, true]);

    let before = fs::read(dir.path().join("in.pdf")).unwrap();
    for options in ["-e 10 -p 9 -o in.pdf -f", "-e -300 -o in.pdf -f"] {
        let run = pdf(&dir, "expand", options);
        assert_eq!(run.code, Some(1), "{}", run.err);
    }
    assert_eq!(fs::read(dir.path().join("in.pdf")).unwrap(), before);
    assert_eq!(common::names(dir.path()), ["in.pdf"]);
}

#[test]
fn encryption_is_kept_or_the_file_refused() {
    for password in ["", "secret"] {
        let dir = TempDir::new().unwrap();
        let page = "/CropBox [100 100 500 700]";
        let document = document("/MediaBox [0 0 600 800]", &[page], &[]);
        let mut document = Pdf::open_mem_owned(document).unwrap();
        let mut writer = PdfWriter::new(&mut document);
        writer.set_encryption_parameters(EncryptParams::v4_aes128(password, "owner"));
        writer.set_output_file(dir.path().join("in.pdf")).unwrap();
        writer.write().unwrap();
        let run = pdf(&dir, "expand", "-e 10 -o out.pdf");
        if password.is_empty() {
            assert_eq!(run.code, Some(0), "{}", run.err);
            let out = dir.path().join("out.pdf");
            let saved = Pdf::open_mem_owned(fs::read(&out).unwrap()).unwrap();
            assert!(saved.is_encrypted());
            assert_eq!(
                boxes(&out, "/CropBox"),
                [Some(vec![90.0, 90.0, 510.0, 710.0])]
            );
        } else {
            assert_eq!(run.code, Some(1), "{}", run.err);
            assert!(run.err.contains("it needs a password"), "{}", run.err);
            assert_eq!(common::names(dir.path()), ["in.pdf"]);
        }
    }
}

#[test]
fn a_broken_page_tree_is_refused() {
    // A page tree that goes in a circle.
    let dir = TempDir::new().unwrap();
    let objects = [
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Count 1 /Kids [2 0 R]>>",
    ];
    save(&dir, file(&objects.map(str::to_owned)));
    let run = pdf(&dir, "expand", "-e 10 -o out.pdf");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("page tree is broken"), "{}", run.err);
}

#[test]
fn a_damaged_file_is_repaired_with_a_warning() {
    let dir = TempDir::new().unwrap();
    let page = "/CropBox [100 100 500 700]";
    let mut document = document("/MediaBox [0 0 600 800]", &[page, page], &[]);
    // Every place in the table is wrong.
    document.splice(9..9, *b"% moved\n");
    save(&dir, document);
    let run = pdf(&dir, "expand", "-e 10 -o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("this PDF is damaged"), "{}", run.err);
    // Only in our own words.
    assert!(!run.err.contains("qpdf"), "{}", run.err);
    assert_eq!(
        boxes(&dir.path().join("out.pdf"), "/CropBox"),
        [90.0, 90.0].map(|low| Some(vec![low, low, 510.0, 710.0]))
    );
    let run = {
        save(&dir, b"%PDF-1.5\nnothing".to_vec());
        pdf(&dir, "expand", "-e 10 -o no.pdf")
    };
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert_eq!(common::names(dir.path()), ["in.pdf", "out.pdf"]);
}

#[test]
fn a_signature_is_told_of() {
    let dir = TempDir::new().unwrap();
    let objects = [
        "<</Type /Catalog /Pages 2 0 R /AcroForm <</Fields [4 0 R] /SigFlags 3>>>>",
        "<</Type /Pages /Count 1 /Kids [3 0 R] /MediaBox [0 0 600 800]>>",
        "<</Type /Page /Parent 2 0 R /CropBox [100 100 500 700]>>",
        "<</FT /Sig /T (S) /V 5 0 R>>",
        "<</Type /Sig /Filter /Adobe.PPKLite /ByteRange [0 1 2 3] /Contents <00>>>",
    ];
    save(&dir, file(&objects.map(str::to_owned)));
    let run = pdf(&dir, "expand", "-e 10 -o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("signature is not valid"), "{}", run.err);
}

#[test]
fn wide_shows_the_other_half() {
    let dir = TempDir::new().unwrap();
    let pages = [
        // The left half, exactly, then with margins.
        "/CropBox [0 0 300 800]",
        "/CropBox [10 20 290 780]",
        // The right half has no room on the right.
        "/CropBox [310 0 590 800]",
        // Not wide.
        "/CropBox [0 0 400 800]",
        // Turned, so the height is what the reader sees as the width.
        "/CropBox [0 0 600 400] /Rotate 90",
    ];
    save(&dir, document("/MediaBox [0 0 600 800]", &pages, &[]));

    let run = pdf(&dir, "wide", "-o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.err.contains("Widened 3 pages (001-002, 005)"),
        "{}",
        run.err
    );
    assert!(run.err.contains("on the right of 1 page"), "{}", run.err);
    let found: Vec<Vec<f64>> = boxes(&dir.path().join("out.pdf"), "/CropBox")
        .into_iter()
        .map(Option::unwrap)
        .collect();
    assert_eq!(
        found,
        [
            [0.0, 0.0, 600.0, 800.0],
            [10.0, 20.0, 590.0, 780.0],
            [310.0, 0.0, 590.0, 800.0],
            [0.0, 0.0, 400.0, 800.0],
            [0.0, 0.0, 600.0, 800.0],
        ]
    );

    let run = pdf(&dir, "wide", "--side left -fc 2.5 -o same.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("found no wide pages"), "{}", run.err);
    assert_eq!(
        fs::read(dir.path().join("same.pdf")).unwrap(),
        fs::read(dir.path().join("in.pdf")).unwrap()
    );
}

//! The `pdf` commands, on small PDFs made here.

mod common;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use common::{Run, color_model, document, on, pdf_file, stream};
use flpdf::{EncryptParams, PageDocumentHelper, Pdf, PdfWriter};
use nmanga_image::codec::{self, Image};
use tempfile::TempDir;

/// The data of an image, which is not read. It has to stay as it is.
const IMAGE: &str = "not really a JPEG";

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
    save(&dir, pdf_file(&objects.map(str::to_owned)));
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
    save(&dir, pdf_file(&objects.map(str::to_owned)));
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

#[test]
fn recrop_can_be_undone() {
    let dir = TempDir::new().unwrap();
    let pages = [
        "/CropBox [0 0 590 790] /TrimBox [20 20 580 780] /ArtBox [50 10 700 700]",
        // A box larger than the page, which is inherited, as is no CropBox.
        "/TrimBox [-10 30 580 780]",
        // Nothing to use, nothing in common, and already right.
        "",
        "/CropBox [0 0 100 100] /TrimBox [200 200 300 300]",
        "/CropBox [20 20 580 780] /TrimBox [20 20 580 780]",
    ];
    save(&dir, document("/MediaBox [0 0 600 800]", &pages, &[]));
    let crops = |name: &str| -> Vec<Option<Vec<f64>>> { boxes(&dir.path().join(name), "/CropBox") };
    let before = crops("in.pdf");

    let run = pdf(&dir, "recrop", "--to trim -o trim.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("Cropped 3 pages"), "{}", run.err);
    assert!(run.err.contains("no usable TrimBox: 003"), "{}", run.err);
    let trim = [
        Some(vec![20.0, 20.0, 580.0, 780.0]),
        Some(vec![0.0, 30.0, 580.0, 780.0]),
        None,
        Some(vec![200.0, 200.0, 300.0, 300.0]),
        Some(vec![20.0, 20.0, 580.0, 780.0]),
    ];
    assert_eq!(crops("trim.pdf"), trim);

    let run = pdf(&dir, "recrop", "--to smallest -o small.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("nothing in common: 004"), "{}", run.err);
    let small = crops("small.pdf");
    assert_eq!(small[0], Some(vec![50.0, 20.0, 580.0, 700.0]));
    assert_eq!(
        small[1..],
        [trim[1].clone(), None, before[3].clone(), trim[4].clone()]
    );

    // Cropping again does not lose the first one.
    fs::rename(dir.path().join("trim.pdf"), dir.path().join("in.pdf")).unwrap();
    let run = pdf(&dir, "recrop", "--to media -p 1 -o in.pdf -f");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let run = pdf(&dir, "recrop", "--to original -o back.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.err.contains("not cropped by `recrop`: 003, 005"),
        "{}",
        run.err
    );
    let mut whole = before;
    whole[1] = Some(vec![0.0, 0.0, 600.0, 800.0]);
    assert_eq!(crops("back.pdf"), whole);
    assert!(
        boxes(&dir.path().join("back.pdf"), "/OriginalCropBox")
            .iter()
            .all(Option::is_none)
    );

    let run = pdf(&dir, "recrop", "--to trim -p 5 -o no.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(!dir.path().join("no.pdf").exists());
}

/// Three pages with a scan of their own and the same two images on top. One is drawn by a form
/// that all pages share, the other is in the file once for each page.
fn watermarked() -> Vec<u8> {
    let resources = |scan: u32, copy: u32| {
        format!("/Contents 6 0 R /Resources <</XObject <</S {scan} 0 R /F 7 0 R /C {copy} 0 R>>>>")
    };
    let pages = [resources(9, 12), resources(10, 13), resources(11, 14)];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let image = "/Type /XObject /Subtype /Image /BitsPerComponent 8 /Filter /DCTDecode";
    let scan = |name: &str| {
        let about = format!("{image} /Width 1200 /Height 1600 /ColorSpace /DeviceGray");
        stream(&about, name)
    };
    let copy = format!("{image} /Width 50 /Height 50 /ColorSpace /DeviceRGB");
    let logo = format!("{image} /Width 60 /Height 60 /ColorSpace [/ICCBased 15 0 R] /SMask 9 0 R");
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Matrix [2 0 0 1 0 0] \
                /Resources <</XObject <</L 8 0 R>>>>";
    let others = [
        stream(
            "",
            "q 600 0 0 800 0 0 cm /S Do Q Q q 0 60 -60 0 60 0 cm /F Do Q \
             q 25 0 0 25 0 0 cm /C Do Q \
             BI /W 1 /H 1 /BPC 8 /CS /G ID x EI",
        ),
        stream(form, "/L Do"),
        stream(&logo, "the logo"),
        scan("scan 1"),
        scan("scan 2"),
        scan("scan 3"),
        stream(&copy, "the copy"),
        stream(&copy, "the copy"),
        stream(&copy, "the copy"),
        stream("/N 3", "a profile"),
    ];
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    document("/MediaBox [0 0 600 800]", &pages, &others)
}

#[test]
fn inspect_measures_what_is_drawn() {
    let dir = TempDir::new().unwrap();
    save(&dir, watermarked());
    let run = pdf(&dir, "inspect", "");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let words = |line: &str| line.split_whitespace().collect::<Vec<_>>().join(" ");
    let lines: Vec<String> = run.out.lines().map(words).collect();
    for line in [
        "001-003 600x800 at 0,0",
        "001-003 1200x1600 gray 8 jpeg 144 100%",
        // Turned and twice as wide in the form: 60 pixels on 120 and 60 points.
        "60x60 rgb icc +mask 8 jpeg 36x72 2%",
        "50x50 rgb 8 jpeg 144 <1%",
        "1x1 gray 8 raw 72 <1%",
    ] {
        assert!(
            lines.iter().any(|found| found == line),
            "{line}\n{}",
            run.out
        );
    }
    let run = pdf(&dir, "inspect", "-p 7");
    assert_eq!(run.code, Some(1), "{}", run.err);
}

#[test]
fn unwatermark_removes_every_copy() {
    let dir = TempDir::new().unwrap();
    save(&dir, watermarked());
    // It cannot ask here, but it still shows what there is.
    let run = pdf(&dir, "unwatermark", "-o out.pdf");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("--remove"), "{}", run.err);
    assert!(
        run.out.contains("60x60") && run.out.contains("50x50"),
        "{}",
        run.out
    );
    assert!(!run.out.contains("1200x1600"), "{}", run.out);
    // A scan is only on one page.
    let run = pdf(&dir, "unwatermark", "--remove 8,9 -o out.pdf");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("the number 9"), "{}", run.err);
    assert_eq!(common::names(dir.path()), ["in.pdf"]);

    // Any copy stands for all of them.
    let run = pdf(&dir, "unwatermark", "--remove 8,13 -o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.err.contains("Removed 2 images from 3 pages"),
        "{}",
        run.err
    );
    let after = fs::read(dir.path().join("out.pdf")).unwrap();
    let has = |text: &str| after.windows(text.len()).any(|w| w == text.as_bytes());
    assert!(has("scan 1") && has("scan 2") && has("scan 3"));
    assert!(!has("the logo") && !has("the copy"));
    // What took their place is a form to other programs too, with nothing in it.
    let mut document = Pdf::open_mem_owned(after.clone()).unwrap();
    let objects = document.get_all_objects().unwrap();
    let is_empty_form = |object: &&flpdf::ObjectHandle| {
        object.is_form_xobject().unwrap() && object.get_raw_stream_data().unwrap().is_empty()
    };
    assert_eq!(objects.iter().filter(is_empty_form).count(), 4);

    fs::rename(dir.path().join("out.pdf"), dir.path().join("in.pdf")).unwrap();
    let run = pdf(&dir, "inspect", "");
    assert!(run.out.contains("1200x1600"), "{}", run.out);
    assert!(
        !run.out.contains("60x60") && !run.out.contains("50x50"),
        "{}",
        run.out
    );
    let run = pdf(&dir, "unwatermark", "-o out.pdf");
    assert!(
        run.err.contains("no image is on more than one page"),
        "{}",
        run.err
    );
}

#[test]
fn a_form_that_draws_itself_ends() {
    let dir = TempDir::new().unwrap();
    let pages = [
        "/Contents 5 0 R /Resources <</XObject <</F 6 0 R>>>>",
        "/Contents 7 0 R",
    ];
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources <</XObject <</F 6 0 R>>>>";
    let others = [
        stream("", "/F Do"),
        stream(form, "/F Do /F Do"),
        stream("", "0 0 0 1 k 0 0 9 9 re f"),
    ];
    let others = [others[0].as_str(), others[1].as_str(), others[2].as_str()];
    save(&dir, document("/MediaBox [0 0 600 800]", &pages, &others));
    let run = pdf(&dir, "inspect", "");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.err.contains("the content of page 1 cannot be read"),
        "{}",
        run.err
    );

    // The other pages are still drawn.
    let run = pdf(&dir, "render", "-o out");
    assert!(
        run.err.contains("could not be read on 1 page"),
        "{}",
        run.err
    );
    assert!(common::names(&dir.path().join("out")).contains(&"i_0002.png".to_owned()));
}

/// Black ink that became (35, 31, 32), as InDesign writes it, on a page, in a form, and in the
/// palettes of two images.
fn pressed() -> Vec<u8> {
    let page = "/Contents [4 0 R 5 0 R] /Resources <</ColorSpace <</K 6 0 R /R [/ICCBased 8 0 R]>> \
                /XObject <</F 9 0 R /Mine 10 0 R /Other 11 0 R>>>>";
    let image = |palette: &str| {
        let space = format!("[/Indexed /DeviceRGB 2 <{palette}>]");
        let about = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8";
        stream(&format!("{about} /ColorSpace {space}"), "x")
    };
    let form = "/Type /XObject /Subtype /Form /BBox [0 0 9 9] /Resources <</ColorSpace \
                <</N [/DeviceN [/Black] /DeviceRGB 7 0 R <</Subtype /NChannel>>]>>>>";
    let others = [
        stream(
            "",
            "/K cs 1 scn 0 0 5 5 re f 0.137 0.122 0.125 rg (0.137 0.122 0.125 rg) Tj /R cs q",
        ),
        stream(
            "",
            "0.569 0.561 0.563 scn 1 1 1 1 re f 0.9 0.1 0.1 scn Q 0.2 0.3 0.9 RG 1 1 1 rg \
             /F Do /Mine Do /Other Do",
        ),
        "[/Separation /Black /DeviceRGB 7 0 R]".to_owned(),
        // White without ink, (35, 31, 32) with all of it, and straight between.
        stream(
            "/FunctionType 0 /Domain [0 1] /Range [0 1 0 1 0 1] /Size [2] /BitsPerSample 8 \
             /Filter /ASCIIHexDecode",
            "FFFFFF231F20>",
        ),
        stream("/N 3", "a profile"),
        stream(form, "/N cs 1 scn 0.137 0.122 0.125 RG 0 0 5 5 re B"),
        image("FFFFFF918F90231F20"),
        // This gray is not from the ink, even if some of it could be.
        image("FFFFFF918F90101010"),
    ];
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    document("/MediaBox [0 0 600 800]", &[page], &others)
}

#[test]
fn fix_black_goes_back_to_the_ink() {
    let dir = TempDir::new().unwrap();
    save(&dir, pressed());
    let run = pdf(&dir, "fix-black", "--dry-run");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.out.contains("full black was (35, 31, 32)"),
        "{}",
        run.out
    );
    assert_eq!(common::names(dir.path()), ["in.pdf"]);
    let run = pdf(&dir, "inspect", "");
    assert!(run.err.contains("stored as a dark RGB"), "{}", run.err);
    let run = pdf(&dir, "fix-black", "");
    assert_eq!(run.code, Some(2), "{}", run.err);

    let run = pdf(&dir, "fix-black", "-o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let mut document = Pdf::open_mem_owned(fs::read(dir.path().join("out.pdf")).unwrap()).unwrap();
    let page = PageDocumentHelper::new(&mut document)
        .get_all_pages()
        .unwrap();
    let get = |object: &flpdf::ObjectHandle, keys: &[&str]| {
        keys.iter().fold(object.clone(), |object, key| {
            let about = object.try_get_stream_dict().unwrap_or(object);
            about.try_get_key(key.as_bytes()).unwrap()
        })
    };
    let content = |stream: &flpdf::ObjectHandle| {
        let data = stream.get_stream_data(flpdf::DecodeLevel::Generalized);
        let text = String::from_utf8(data.unwrap().to_vec()).unwrap();
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    assert_eq!(
        content(&get(&page[0], &["/Contents"])),
        // The color space is set again for the red, and text that looks like a color stays.
        "/K cs 1 scn 0 0 5 5 re f 0 g (0.137 0.122 0.125 rg) Tj /R cs q \
         0.5 g 1 1 1 1 re f /R cs 0.9 0.1 0.1 scn Q 0.2 0.3 0.9 RG 1 1 1 rg \
         /F Do /Mine Do /Other Do"
    );
    let ink = get(&page[0], &["/Resources", "/ColorSpace", "/K"]);
    let ink = String::from_utf8(ink.unparse_resolved().unwrap()).unwrap();
    assert!(ink.contains("/Black /DeviceGray"), "{ink}");
    let form = get(&page[0], &["/Resources", "/XObject", "/F"]);
    assert_eq!(content(&form), "/N cs 1 scn 0 G 0 0 5 5 re B");
    let inks = get(&form, &["/Resources", "/ColorSpace", "/N"])
        .as_array()
        .unwrap();
    assert_eq!(inks.len(), 4);
    let palette = |name: &str| {
        let space = get(&page[0], &["/Resources", "/XObject", name, "/ColorSpace"]);
        space.as_array().unwrap()[3].as_string().unwrap()
    };
    assert_eq!(palette("/Mine"), [255, 255, 255, 128, 128, 128, 0, 0, 0]);
    assert_eq!(palette("/Other")[3], 0x91);

    // There is nothing left to do.
    fs::rename(dir.path().join("out.pdf"), dir.path().join("in.pdf")).unwrap();
    let run = pdf(&dir, "fix-black", "-o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("nothing to fix"), "{}", run.err);
    assert_eq!(common::names(dir.path()), ["in.pdf"]);
}

#[test]
fn fix_black_makes_stencil_pages_black() {
    let dir = TempDir::new().unwrap();
    let page = |image: u32| format!("/Contents 5 0 R /Resources <</XObject <</I {image} 0 R>>>>");
    let image = "/Type /XObject /Subtype /Image /Width 8 /Height 1";
    let others = [
        stream("", "0.072 0.073 0.036 rg /I Do 0.6 0.6 0.6 rg 0.2 0 0 rg"),
        stream(&format!("{image} /ImageMask true"), "x"),
        stream(
            &format!("{image} /BitsPerComponent 1 /ColorSpace /DeviceGray"),
            "x",
        ),
    ];
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    // The second page has the same content with a normal image, so it stays.
    save(
        &dir,
        document("/MediaBox [0 0 600 800]", &[&page(6), &page(7)], &others),
    );
    let run = pdf(&dir, "fix-black", "-o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.out.contains("on 001"), "{}", run.out);
    let mut document = Pdf::open_mem_owned(fs::read(dir.path().join("out.pdf")).unwrap()).unwrap();
    let pages = PageDocumentHelper::new(&mut document)
        .get_all_pages()
        .unwrap();
    let contents: Vec<String> = pages
        .iter()
        .map(|page| {
            let content = page.try_get_key(b"/Contents").unwrap();
            let data = content
                .get_stream_data(flpdf::DecodeLevel::Generalized)
                .unwrap();
            String::from_utf8(data.to_vec()).unwrap()
        })
        .collect();
    assert_eq!(contents[0].trim(), "0 g /I Do 0.6 0.6 0.6 rg 0.2 0 0 rg");
    assert!(
        contents[1].starts_with("0.072 0.073 0.036 rg"),
        "{}",
        contents[1]
    );
}

/// A JPEG of 40x60 in color, and the same as text for a PDF.
fn scan() -> (Vec<u8>, String) {
    let pixels = (0..60u8).flat_map(|y| (0..40u8).flat_map(move |x| [x * 6, y * 4, 90]));
    let image = codec::from_pixels(pixels.collect(), (40, 60)).unwrap();
    let data = codec::encode_jpeg(&image, 95, false).unwrap();
    let text = data.iter().map(|&byte| char::from(byte)).collect();
    (data, text)
}

fn pixels(image: &Image) -> (Vec<[u8; 3]>, usize) {
    let (pixels, (width, _)) = codec::rgb8(image).unwrap();
    (pixels.as_chunks::<3>().0.to_vec(), width as usize)
}

const COLOR: &str = "/Type /XObject /Subtype /Image /Width 40 /Height 60 /BitsPerComponent 8 \
                     /ColorSpace /DeviceRGB /Filter /DCTDecode";

#[test]
fn render_copies_a_jpeg_and_draws_the_rest() {
    let dir = TempDir::new().unwrap();
    let (jpeg, text) = scan();
    let resources = "/Resources <</XObject <</I 11 0 R>>>>";
    let page = |at: usize, more: &str| format!("/Contents {at} 0 R {resources} {more}");
    let pages = [
        page(12, ""),
        page(13, ""),
        page(12, "/Rotate 90"),
        // Only some of the image, from the middle of a pixel.
        page(12, "/CropBox [10.5 20 30 50]"),
        page(14, ""),
        page(15, ""),
        page(16, ""),
        page(17, ""),
    ];
    let whole = "q 40 0 0 60 0 0 cm /I Do Q";
    let others = [
        stream(COLOR, &text),
        // Text that is only there to be searched.
        stream("", &format!("{whole} BT 3 Tr (words) Tj ET")),
        stream("", &format!("{whole} 0 0 0 1 k 0 0 20 30 re f")),
        // Without an image, in black ink.
        stream("", "0 0 0 1 k 0 0 20 60 re f"),
        // What is below the image cannot be seen.
        stream("", &format!("0 0 9 9 re f 0 0 40 60 re W n {whole}")),
        stream("", &format!("0 0 20 60 re W n {whole}")),
        // Upside down.
        stream("", "40 0 0 -60 0 60 cm /I Do"),
    ];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 40 60]", &pages, &others));

    let run = pdf(&dir, "render", "-o out");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.err.contains("Saved 8 pages") && run.err.contains("6 rendered, 2 copied"),
        "{}",
        run.err
    );
    let out = dir.path().join("out");
    let names = common::names(&out);
    let copied: Vec<&String> = names.iter().filter(|name| name.ends_with("jpg")).collect();
    assert_eq!(copied, ["i_0001.jpg", "i_0006.jpg"]);
    for name in copied {
        assert_eq!(fs::read(out.join(name)).unwrap(), jpeg);
    }

    let open = |page: u32| codec::open(&out.join(format!("i_{page:04}.png"))).unwrap();
    let (stored, _) = pixels(&codec::open_bytes(jpeg).unwrap());
    // Every pixel is one of the image, that `from` gives the place of.
    let same = |page: u32, size: (u32, u32), from: &dyn Fn(usize, usize) -> (usize, usize)| {
        let image = open(page);
        assert_eq!(image.size(), size, "page {page}");
        let (drawn, width) = pixels(&image);
        for (at, color) in drawn.iter().enumerate() {
            let (x, y) = from(at % width, at / width);
            let other = stored[y * 40 + x];
            let is_same = color.iter().zip(other).all(|(a, b)| a.abs_diff(b) <= 3);
            assert!(is_same, "page {page} at {x}, {y}: {color:?} and {other:?}");
        }
    };
    same(3, (60, 40), &|x, y| (y, 59 - x));
    same(4, (19, 30), &|x, y| (x + 11, y + 10));
    same(8, (40, 60), &|x, y| (x, 59 - y));
    let clipped = pixels(&open(7)).0;
    assert_eq!(clipped[39], [255; 3]);

    // Enough pixels for sharp lines, and black ink is black.
    let lines = open(2);
    assert_eq!(lines.size(), (200, 300));
    let (drawn, width) = pixels(&lines);
    assert_eq!(drawn[299 * width], [0; 3]);
    let ink = open(5);
    assert_eq!((ink.mode(), ink.size()), ("L", (333, 500)));
    assert_eq!(pixels(&ink).0[0], [0; 3]);

    let run = pdf(&dir, "render", "-o paper -p 5 --no-fix-black");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let paper = codec::open(&dir.path().join("paper/i_0005.png")).unwrap();
    assert!(pixels(&paper).0[0][0] > 20);
}

/// PDF files say things about a JPEG that it does not say itself, and the other way around.
#[test]
fn a_jpeg_is_only_copied_if_it_looks_like_the_page() {
    let dir = TempDir::new().unwrap();
    let (jpeg, text) = scan();
    let rest = text.strip_prefix("\u{ff}\u{d8}").unwrap();
    // An empty list of tags is enough, as all of them are left out.
    let tags = "\u{ff}\u{e1}\0\u{10}Exif\0\0MM\0*\0\0\0\u{8}";
    let about = "/Type /XObject /Subtype /Image /Width 40 /Height 60 /BitsPerComponent 8 \
                 /Filter /DCTDecode";
    let calibrated =
        |more: &str| format!("{about} /ColorSpace [/CalRGB <</WhitePoint [0.95 1 1.09] {more}>>]");
    let srgb = "/Gamma [2.2 2.2 2.2] /Matrix [0.4124 0.2126 0.0193 0.3576 0.7152 0.1192 0.1805 \
                0.0722 0.9505]";
    let mask = "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 \
                /ColorSpace /DeviceGray /Filter /ASCIIHexDecode";
    let whole = "q 40 0 0 60 0 0 cm /I Do Q";
    // What is said of the image, what is in it, what is on the page, and whether that is a copy.
    let cases = [
        (COLOR, text.clone(), "", true),
        (COLOR, format!("\u{ff}\u{d8}{tags}{rest}"), "", true),
        (COLOR, format!("\r\n{text}"), "", true),
        (about, text.clone(), "", true),
        (
            &format!("{COLOR} /Decode [0 1 0 1 0 1]"),
            text.clone(),
            "",
            true,
        ),
        (
            &format!("{COLOR} /Decode [1 0 1 0 1 0]"),
            text.clone(),
            "",
            false,
        ),
        (
            &format!("{COLOR} /DecodeParms <</ColorTransform 0>>"),
            text.clone(),
            "",
            false,
        ),
        (&calibrated(srgb), text.clone(), "", true),
        (&calibrated("/Gamma [1 1 1]"), text.clone(), "", false),
        // The last two objects.
        (&format!("{COLOR} /SMask 42 0 R"), text.clone(), "", true),
        (&format!("{COLOR} /SMask 43 0 R"), text.clone(), "", false),
        // Next to the page, and on it.
        (COLOR, text.clone(), "0 g 50 0 9 9 re f", true),
        (COLOR, text.clone(), "0 g 5 0 9 9 re f", false),
    ];
    let count = cases.len();
    let mut others: Vec<String> = Vec::new();
    for (about, data, _, _) in &cases {
        others.push(stream(about, data));
    }
    for (.., more, _) in &cases {
        others.push(stream("", &format!("{whole} {more}")));
    }
    let first = 3 + count;
    others.push(stream(mask, "ff>"));
    others.push(stream(mask, "80>"));
    let pages: Vec<String> = (first..first + count)
        .map(|image| {
            let content = image + count;
            format!("/Contents {content} 0 R /Resources <</XObject <</I {image} 0 R>>>>")
        })
        .collect();
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 40 60]", &pages, &others));

    let run = pdf(&dir, "render", "-o out");
    assert_eq!(run.code, Some(0), "{}", run.err);
    for (page, (about, _, more, is_copy)) in (1..).zip(&cases) {
        let copy = dir.path().join(format!("out/i_{page:04}.jpg"));
        assert_eq!(copy.is_file(), *is_copy, "page {page}: {about} {more}");
        if *is_copy {
            assert_eq!(fs::read(copy).unwrap(), jpeg, "page {page}");
        }
    }

    // One without its end is still the best there is.
    let half: String = text.chars().take(jpeg.len() - 100).collect();
    let cut = stream(COLOR, &half);
    let page = "/Contents 5 0 R /Resources <</XObject <</I 4 0 R>>>>";
    save(
        &dir,
        document(
            "/MediaBox [0 0 40 60]",
            &[page],
            &[&cut, &stream("", whole)],
        ),
    );
    let run = pdf(&dir, "render", "-o cut");
    assert!(
        run.err.contains("could not be read on 1 page"),
        "{}",
        run.err
    );
    assert!(dir.path().join("cut/i_0001.jpg").is_file());
}

/// Images for print often have all four inks, and use only black.
#[test]
fn an_image_in_black_ink_is_gray_and_black() {
    let dir = TempDir::new().unwrap();
    let about = "/Type /XObject /Subtype /Image /Width 40 /Height 60 /BitsPerComponent 8 \
                 /ColorSpace /DeviceCMYK /Filter /ASCIIHexDecode";
    let row: String = (0..40)
        .map(|x| format!("000000{:02x}", x * 255 / 39))
        .collect();
    let page = "/Contents 5 0 R /Resources <</XObject <</I 4 0 R>>>>";
    let others = [
        stream(about, &(row.repeat(60) + ">")),
        stream("", "40 0 0 60 0 0 cm /I Do"),
    ];
    let others = [&others[0], &others[1]].map(String::as_str);
    save(&dir, document("/MediaBox [0 0 40 60]", &[page], &others));

    for (options, dark) in [("-o out", 0), ("-o paper --no-fix-black", 32)] {
        let run = pdf(&dir, "render", options);
        assert_eq!(run.code, Some(0), "{}", run.err);
        let folder = options.split(' ').nth(1).unwrap();
        let image = codec::open(&dir.path().join(folder).join("i_0001.png")).unwrap();
        assert_eq!(image.mode(), "L", "{options}");
        let row = pixels(&image).0[..40].to_vec();
        assert_eq!((row[0], row[39]), ([255; 3], [dark; 3]), "{options}");
        if dark == 0 {
            let mut inks = (0..40).map(|x| 255 - (x * 255 / 39) as u8).zip(&row);
            assert!(
                inks.all(|(ink, color)| ink.abs_diff(color[0]) <= 1),
                "{row:?}"
            );
        }
    }
}

/// JPEG adds some color to a gray page that is stored in color.
#[test]
fn pages_with_hardly_any_color_are_saved_in_gray() {
    let dir = TempDir::new().unwrap();
    let image = |tint: u8| {
        let row = (0..40u8).flat_map(|x| [x * 6 + tint, x * 6, x * 6]);
        let row: Vec<u8> = row.collect();
        codec::from_pixels(row.repeat(60), (40, 60)).unwrap()
    };
    let whole = "q 40 0 0 60 0 0 cm /I Do Q";
    let others = [4, 20].map(|tint| {
        let jpeg = codec::encode_jpeg(&image(tint), 100, false).unwrap();
        let text: String = jpeg.iter().map(|&byte| char::from(byte)).collect();
        stream(COLOR, &text)
    });
    let page = |image: u32, more: &str| {
        format!("/Contents 9 0 R /Resources <</XObject <</I {image} 0 R>>>> {more}")
    };
    let pages = [
        page(7, ""),
        page(8, ""),
        page(7, "/Rotate 90"),
        page(8, "/Rotate 90"),
    ];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let whole = stream("", whole);
    let others = [&others[0], &others[1], &whole].map(String::as_str);
    save(&dir, document("/MediaBox [0 0 40 60]", &pages, &others));

    let run = pdf(&dir, "render", "-o out");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let open = |name: &str| codec::open(&dir.path().join("out").join(name)).unwrap();
    let modes = ["i_0001.jpg", "i_0002.jpg", "i_0003.png", "i_0004.png"].map(|name| {
        let image = open(name);
        image.mode().to_owned()
    });
    assert_eq!(modes, ["L", "RGB", "L", "RGB"]);
}

/// Only what can be seen gives a page its resolution.
#[test]
fn hidden_images_do_not_make_pages_larger() {
    let dir = TempDir::new().unwrap();
    let (_, text) = scan();
    let whole = "q 40 0 0 60 0 0 cm /I Do Q";
    // Twice as sharp, on a quarter of the page.
    let sharp = "20 0 0 30 0 0 cm /I Do Q";
    let others = [
        stream(COLOR, &text),
        stream("", &format!("q {sharp} {whole}")),
        stream("", &format!("{whole} q 0 0 5 5 re W n {sharp}")),
        stream("", &format!("{whole} q {sharp}")),
        stream("", "0 0 9 9 re f"),
    ];
    let page = |content: u32, more: &str| {
        format!("/Contents {content} 0 R /Resources <</XObject <</I 7 0 R>>>> {more}")
    };
    let pages = [
        page(8, ""),
        page(9, ""),
        page(10, ""),
        // One point for each pixel is not a page of 60x90 cm. It gets the pixels of A5 with 600 DPI.
        page(11, "/MediaBox [0 0 1700 2550]"),
    ];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 40 60]", &pages, &others));

    let run = pdf(&dir, "render", "-o out --no-copy");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let sizes = (1..=4).map(|page| {
        let path = dir.path().join(format!("out/i_{page:04}.png"));
        codec::open(&path).unwrap().size()
    });
    let sizes: Vec<(u32, u32)> = sizes.collect();
    assert_eq!(sizes, [(40, 60), (40, 60), (80, 120), (3305, 4958)]);
}

/// Files for a printer have marks around the page, drawn after its image.
#[test]
fn marks_that_cannot_be_seen_do_not_make_pages_larger() {
    let dir = TempDir::new().unwrap();
    let (jpeg, text) = scan();
    let whole = "q 40 0 0 60 20 20 cm /I Do Q";
    let hidden = [
        // All in one path, so that the box around them is around the page.
        "0 20 m 15 20 l 20 0 m 20 15 l 65 80 m 80 80 l 60 85 m 60 100 l S",
        "BT /F 8 Tf 20 5 Td (book_p001.indd) Tj ET",
        "BT 7 Tr /F 8 Tf 30 50 Td (words) Tj ET",
        "q 0 0 10 10 re W n 30 30 20 20 re f BT /F 8 Tf 30 50 Td (words) Tj ET Q",
        // Drawn by a form, which is cut at its box.
        "/M Do",
    ];
    let seen = [
        "BT /F 8 Tf 30 50 Td (words) Tj ET",
        // It starts outside.
        "BT /F 8 Tf 2 50 Td (words) Tj ET",
        // The middle of the line is outside, but not half of it.
        "10 w 16 0 m 16 100 l S",
        "q 30 30 10 10 re W n 0 0 80 100 re f Q",
        "0 20 m 15 20 l S 30 30 m 50 50 l S",
    ];
    let count = hidden.len() + seen.len();
    let first = count + 3;
    let mut others = vec![
        stream(COLOR, &text),
        "<</Type /Font /Subtype /Type1 /BaseFont /Helvetica>>".to_owned(),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10]",
            "0 0 80 100 re f",
        ),
    ];
    let contents = hidden.iter().chain(&seen);
    others.extend(contents.map(|marks| stream("", &format!("{whole} {marks}"))));
    let pages: Vec<String> = (0..count)
        .map(|at| {
            format!(
                "/Contents {} 0 R /Resources <</XObject <</I {first} 0 R /M {} 0 R>> \
                 /Font <</F {} 0 R>>>>",
                first + 3 + at,
                first + 2,
                first + 1,
            )
        })
        .collect();
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    let page = "20 20 60 80";
    // The box can also be one that only `render` is told of.
    for (boxes, options) in [
        (format!("/CropBox [{page}]"), "-o crop"),
        (format!("/TrimBox [{page}]"), "-o trim -bx trim"),
    ] {
        // Only the CropBox is inherited.
        let pages: Vec<String> = pages.iter().map(|page| format!("{page} {boxes}")).collect();
        let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
        save(&dir, document("/MediaBox [0 0 80 100]", &pages, &others));
        let run = pdf(&dir, "render", options);
        assert_eq!(run.code, Some(0), "{}", run.err);
        let out = dir.path().join(options.split(' ').nth(1).unwrap());
        for (at, marks) in hidden.iter().enumerate() {
            let copy = fs::read(out.join(format!("i_{:04}.jpg", at + 1)));
            assert!(copy.is_ok_and(|copy| copy == jpeg), "{options}: {marks}");
        }
        for (at, marks) in (hidden.len()..).zip(&seen) {
            let page = codec::open(&out.join(format!("i_{:04}.png", at + 1))).unwrap();
            assert_eq!(page.size(), (200, 300), "{options}: {marks}");
        }
    }
}

/// A profile can say that gray is lighter or darker than usual, and that black is not black.
#[test]
fn gray_with_a_profile_keeps_its_shades() {
    let dir = TempDir::new().unwrap();
    let profile = |light: &dyn Fn(f64) -> f64| {
        let short = |value: f64| (value * 65535.0).round() as u16;
        let curve = (0..256).flat_map(|at| short(light(f64::from(at) / 255.0)).to_be_bytes());
        let curve: Vec<u8> = curve.collect();
        let mut data = vec![0; 128];
        data[..4].copy_from_slice(&(176 + curve.len() as u32).to_be_bytes());
        data[8] = 2;
        data[12..24].copy_from_slice(b"prtrGRAYXYZ ");
        data[36..40].copy_from_slice(b"acsp");
        // The white of all profiles.
        let white: Vec<u8> = [0xF6D6u32, 0x10000, 0xD32D]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        data[68..80].copy_from_slice(&white);
        data.extend(2u32.to_be_bytes());
        for (name, start, length) in [(b"wtpt", 156, 20), (b"kTRC", 176, 12 + curve.len() as u32)] {
            data.extend(name);
            data.extend([start, length].into_iter().flat_map(u32::to_be_bytes));
        }
        data.extend(b"XYZ \0\0\0\0");
        data.extend(white);
        data.extend(b"curv\0\0\0\0");
        data.extend(256u32.to_be_bytes());
        data.extend(curve);
        let text: String = data.into_iter().map(char::from).collect();
        stream("/N 1", &text)
    };
    let about = "/Type /XObject /Subtype /Image /Width 5 /Height 5 /BitsPerComponent 8 \
                 /Filter /ASCIIHexDecode /ColorSpace [/ICCBased";
    let image = |profile: u32| {
        stream(
            &format!("{about} {profile} 0 R]"),
            &("004080C0FF".repeat(5) + ">"),
        )
    };
    let others = [
        stream("", "5 0 0 5 0 0 cm /I Do"),
        profile(&|value| value.powf(1.8)),
        profile(&|value| 0.02 + 0.98 * value.powf(2.8)),
        profile(&|value| value.powf(2.2)),
        image(7),
        image(8),
        image(9),
    ];
    let pages = [10, 11, 12]
        .map(|image| format!("/Contents 6 0 R /Resources <</XObject <</I {image} 0 R>>>>"));
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 5 5]", &pages, &others));

    for (options, shades) in [
        (
            "-o out",
            [
                [0, 81, 146, 203, 255],
                [0, 39, 106, 179, 255],
                [0, 64, 128, 192, 255],
            ],
        ),
        (
            "-o paper --no-fix-black",
            [
                [0, 81, 146, 203, 255],
                [39, 57, 112, 181, 255],
                [0, 62, 129, 193, 255],
            ],
        ),
    ] {
        let run = pdf(&dir, "render", options);
        assert_eq!(run.code, Some(0), "{}", run.err);
        for (page, shades) in (1..).zip(shades) {
            let folder = dir.path().join(options.split(' ').nth(1).unwrap());
            let image = codec::open(&folder.join(format!("i_{page:04}.png"))).unwrap();
            let row = pixels(&image).0[..5].to_vec();
            let is_same = row
                .iter()
                .zip(shades)
                .all(|(color, shade)| color[0].abs_diff(shade) <= 1);
            assert!(is_same, "{options}, page {page}: {row:?} and {shades:?}");
        }
    }
}

/// So many pages are looked at by several threads.
#[test]
fn many_pages_stay_in_order() {
    let dir = TempDir::new().unwrap();
    let (_, text) = scan();
    let is_scan = |page: u32| page % 3 == 1;
    let pages: Vec<String> = (1..=20)
        .map(|page| match page {
            page if is_scan(page) => {
                "/Contents 24 0 R /Resources <</XObject <</I 23 0 R>>>>".into()
            }
            20 => "/Contents 27 0 R /Resources <</XObject <</I 26 0 R>>>>".into(),
            _ => "/Contents 25 0 R".to_owned(),
        })
        .collect();
    let mask = "/Type /XObject /Subtype /Image /Width 8 /Height 1 /ImageMask true";
    let others = [
        stream(COLOR, &text),
        stream("", "q 40 0 0 60 0 0 cm /I Do Q"),
        stream("", "0 0 0 1 k 0 0 20 60 re f"),
        stream(mask, "x"),
        // The only page with a stencil.
        stream("", "0.072 0.073 0.036 rg 40 0 0 60 0 0 cm /I Do"),
    ];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 40 60]", &pages, &others));

    let run = pdf(&dir, "render", "-o out");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let expected: Vec<String> = (1..=20)
        .map(|page| format!("i_{page:04}.{}", if is_scan(page) { "jpg" } else { "png" }))
        .collect();
    assert_eq!(common::names(&dir.path().join("out")), expected);

    let run = pdf(&dir, "fix-black", "-o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.out.contains("on 020"), "{}", run.out);
}

#[test]
fn a_page_is_the_same_alone_and_with_the_others() {
    let dir = TempDir::new().unwrap();
    // 300x600 pixels on a page that shows 280x580 of them, so 10 are cut off at each side.
    let row = |y: usize| (0..300).map(move |x| char::from((x * 7 + y * 3) as u8 % 100 + 20));
    let shades: String = (0..600).flat_map(row).collect();
    let about = "/Type /XObject /Subtype /Image /Width 300 /Height 600 /BitsPerComponent 8 \
                 /ColorSpace /DeviceGray";
    let objects = [
        stream(about, &shades),
        stream("", "30 0 0 60 -1 -1 cm /I Do"),
        // Without an image, so it is as large as the others.
        stream("", "0 0 14 58 re f"),
        // In color, but only below the first rows that are drawn.
        stream("", "0 0 14 58 re f 1 0 0 rg 14 0 14 5 re f"),
    ];
    let image = "/Contents 7 0 R /Resources <</XObject <</I 6 0 R>>>>";
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    let pages = [image, "/Contents 8 0 R", "/Contents 9 0 R"];
    save(&dir, document("/MediaBox [0 0 28 58]", &pages, &objects));

    let render = |options: &str| {
        let run = pdf(&dir, "render", options);
        assert_eq!(run.code, Some(0), "{}", run.err);
    };
    let read = |file: String| fs::read(dir.path().join(file)).unwrap();
    render("-o all -md native");
    for page in 1..=3 {
        render(&format!("-o one -md native -p {page}"));
        let file = format!("i_000{page}.png");
        assert!(read(format!("all/{file}")) == read(format!("one/{file}")));
    }

    let open = |page: u32| codec::open(&dir.path().join(format!("all/i_000{page}.png"))).unwrap();
    let cut: Vec<u8> = shades.bytes().collect();
    let cut = cut.chunks(300).skip(10).take(580);
    let cut: Vec<u8> = cut.flat_map(|row| row[10..290].to_vec()).collect();
    assert_eq!(open(1).size(), (280, 580));
    assert!(open(1).tobytes().unwrap() == cut);
    assert_eq!((open(2).size(), open(2).mode()), ((280, 580), "L"));
    let (colors, width) = pixels(&open(3));
    let at = |x: usize, y: usize| colors[y * width + x];
    assert_eq!([at(10, 10), at(200, 10)], [[0; 3], [255; 3]]);
    assert_eq!([at(10, 570), at(200, 570)], [[0; 3], [255, 0, 0]]);
}

#[test]
fn a_page_with_too_many_pixels_needs_a_limit() {
    let dir = TempDir::new().unwrap();
    // 1000 pixels for each point, which are 2400 million on the page.
    let about = "/Type /XObject /Subtype /Image /Width 10 /Height 10 /BitsPerComponent 8 \
                 /ColorSpace /DeviceGray";
    let objects = [
        stream(about, &"0".repeat(100)),
        stream("", "q .01 0 0 .01 0 0 cm /I Do Q 0 0 20 60 re f"),
    ];
    let page = "/Contents 5 0 R /Resources <</XObject <</I 4 0 R>>>>";
    let objects: Vec<&str> = objects.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 40 60]", &[page], &objects));

    let run = pdf(&dir, "render", "-o native -md native --min-coverage 0");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("40000x60000"), "{}", run.err);
    assert!(run.err.contains("Use a lower --max-dpi"), "{}", run.err);
    let run = pdf(&dir, "render", "-o small -md 600 --min-coverage 0");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let small = codec::open(&dir.path().join("small/i_0001.png")).unwrap();
    assert_eq!(small.size(), (333, 500));
    let (colors, width) = pixels(&small);
    let middle = &colors[250 * width..][..width];
    assert_eq!([middle[10], middle[width - 10]], [[0; 3], [255; 3]]);
}

#[test]
fn render_replaces_pages_only_when_told() {
    let dir = TempDir::new().unwrap();
    let whole = stream("", "40 0 0 60 0 0 cm /I Do");
    let page = "/Contents 6 0 R /Resources <</XObject <</I 5 0 R>>>>";
    // The second one has no JPEG in it.
    let broken = "/Contents 6 0 R /Resources <</XObject <</I 7 0 R>>>>";
    let objects = [stream(COLOR, &scan().1), whole, stream(COLOR, IMAGE)];
    let others: Vec<&str> = objects.iter().map(String::as_str).collect();
    save(
        &dir,
        document("/MediaBox [0 0 40 60]", &[page, broken], &others),
    );

    let run = pdf(&dir, "render", "-o out");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.err.contains("could not be read on 1 page: 002"),
        "{}",
        run.err
    );
    let out = dir.path().join("out");
    assert_eq!(common::names(&out), ["i_0001.jpg", "i_0002.png"]);

    let run = pdf(&dir, "render", "-o out --max-dpi 36");
    assert!(run.err.contains("Skipped 2 pages"), "{}", run.err);
    let run = pdf(&dir, "render", "-o out --max-dpi 36 -p 1 -f");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(common::names(&out), ["i_0001.png", "i_0002.png"]);
    let small = codec::open(&out.join("i_0001.png")).unwrap();
    assert_eq!(small.size(), (20, 30));

    let run = pdf(&dir, "render", "-o out -p 9");
    assert_eq!(run.code, Some(1), "{}", run.err);
}

#[test]
fn render_tells_which_fonts_are_missing() {
    let dir = TempDir::new().unwrap();
    let font = |name: &str| format!("<</Type /Font /Subtype /Type1 /BaseFont /{name}>>");
    let inner = "/Type /Font /BaseFont /NobodyHasThis-Bold /CIDSystemInfo <</Registry (Adobe) \
                 /Ordering (Japan1) /Supplement 2>> /FontDescriptor <</Type /FontDescriptor \
                 /FontName /NobodyHasThis-Bold /Flags 4>>";
    let japanese = format!(
        "<</Type /Font /Subtype /Type0 /BaseFont /NobodyHasThis-Bold /Encoding /UniJIS-UTF16-H \
         /DescendantFonts [<<{inner} /Subtype /CIDFontType0>>]>>"
    );
    let resources = "/Resources <</Font <</A 6 0 R /B 7 0 R /C 8 0 R>>>>";
    let page = |at: u32| format!("/Contents {at} 0 R {resources}");
    let others = [
        font("Helvetica"),
        font("ABCDEF+AlsoNobodyHasThis"),
        japanese,
        stream("", "BT /A 20 Tf 5 5 Td (fine) Tj ET"),
        stream(
            "",
            "BT /B 20 Tf 5 5 Td (other) Tj 0 30 Td /C 20 Tf <72AC> Tj ET",
        ),
        // Nobody sees this one.
        stream("", "BT /B 20 Tf 3 Tr (hidden) Tj ET"),
    ];
    let pages = [page(9), page(10), page(11)];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 100 100]", &pages, &others));
    let run = pdf(&dir, "render", "-o out");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let line = |name: &str| run.err.lines().find(|line| line.trim().starts_with(name));
    let latin = line("AlsoNobodyHasThis: drawn with a built-in font");
    assert!(
        latin.is_some_and(|line| line.ends_with("on 002")),
        "{}",
        run.err
    );
    // Which one it is depends on the system, and some have none.
    let japanese = line("NobodyHasThis-Bold: ");
    assert!(
        japanese.is_some_and(|line| line.ends_with("on 002")),
        "{}",
        run.err
    );
    assert!(!run.err.contains("Helvetica"), "{}", run.err);
    let page = codec::open(&dir.path().join("out/i_0002.png")).unwrap();
    assert!(pixels(&page).0.contains(&[0; 3]));
}

/// Four pages with an image of `size` that says it is RGB, `dots` for each point.
fn scans(dir: &TempDir, dots: u32) {
    let (width, height) = (40 * dots, 60 * dots);
    let image = |color: &dyn Fn(u32, u32) -> [u8; 3]| {
        let mut data = String::new();
        for y in 0..height {
            for x in 0..width {
                for value in color(x, y) {
                    data += &format!("{value:02x}");
                }
            }
        }
        let about = format!(
            "/Type /XObject /Subtype /Image /Width {width} /Height {height} /BitsPerComponent 8 \
             /ColorSpace /DeviceRGB /Filter /ASCIIHexDecode"
        );
        stream(&about, &(data + ">"))
    };
    let whole = "q 40 0 0 60 0 0 cm /I Do Q";
    let others = [
        image(&|x, _| [if x.is_multiple_of(2) { 0 } else { 255 }; 3]),
        image(&|x, y| [((x + y) % 256) as u8; 3]),
        image(&|x, _| [(x % 256) as u8, 90, 200]),
        stream("", whole),
        stream("", &format!("{whole} 0 g 0 0 5 5 re f")),
    ];
    let page = |image: u32, content: u32| {
        format!("/Contents {content} 0 R /Resources <</XObject <</I {image} 0 R>>>>")
    };
    let pages = [page(7, 10), page(7, 11), page(8, 11), page(9, 11)];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(dir, document("/MediaBox [0 0 40 60]", &pages, &others));
}

#[test]
fn render_keeps_pages_small() {
    let dir = TempDir::new().unwrap();
    // 1440 DPI.
    scans(&dir, 20);
    let render = |options: &str| {
        let run = pdf(&dir, "render", options);
        assert_eq!(run.code, Some(0), "{}", run.err);
        run
    };
    let open = |file: &str| codec::open(&dir.path().join(file)).unwrap();
    let scan = (800, 1200);
    let small = (333, 500);

    render("-o out");
    // Only a scan keeps its pixels.
    assert_eq!(open("out/i_0001.png").size(), scan);
    for page in 2..=4 {
        assert_eq!(open(&format!("out/i_000{page}.png")).size(), small);
    }
    render("-o native -md native");
    assert_eq!(open("native/i_0002.png").size(), scan);
    render("-o limit -md 600 -cdpi 300");
    for (page, size) in [(1, small), (3, small), (4, (166, 250))] {
        assert_eq!(open(&format!("limit/i_000{page}.png")).size(), size);
    }

    // Two shades only need a bit, others lose theirs only when told.
    let bits = |file: &str| {
        let data = fs::read(dir.path().join(file)).unwrap();
        // Of the header, which comes first.
        data[24]
    };
    let shades = |file: &str| {
        let pixels = pixels(&open(file)).0;
        pixels.into_iter().collect::<BTreeSet<_>>().len()
    };
    assert_eq!(bits("native/i_0001.png"), 1);
    assert_eq!(shades("native/i_0003.png"), 256);
    render("-o few -md native -b 2");
    assert_eq!(shades("few/i_0003.png"), 4);
    assert!(shades("few/i_0004.png") > 4, "colors are left alone");
    render("-o auto -md native -b auto");
    assert!((16..=64).contains(&shades("auto/i_0003.png")));
    render("-o large -md native --no-optimize");
    assert_eq!(bits("large/i_0001.png"), 8);
}

#[test]
fn render_gives_other_files() {
    let dir = TempDir::new().unwrap();
    let whole = stream("", "40 0 0 60 0 0 cm /I Do");
    let lines = stream("", "40 0 0 60 0 0 cm /I Do 0 0 1 1 re f");
    let page = |at: u32, more: &str| {
        format!("/Contents {at} 0 R /Resources <</XObject <</I 5 0 R>>>> {more}")
    };
    let pages = [page(6, ""), page(7, "/TrimBox [10 10 30 40]")];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let image = stream(COLOR, &scan().1);
    let document = document("/MediaBox [0 0 40 60]", &pages, &[&image, &whole, &lines]);
    save(&dir, document);
    let out = dir.path().join("out");
    let render = |options: &str, files: [&str; 2]| {
        let run = pdf(&dir, "render", options);
        assert_eq!(run.code, Some(0), "{}", run.err);
        assert_eq!(common::names(&out), files, "{options}");
        run
    };

    let run = pdf(&dir, "render", "--dry-run");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("Nothing was saved, 2 pages would be"));
    assert!(run.out.contains("40x60") && run.out.contains("copied"));
    assert!(!out.exists());

    // The files of before do not stay next to the new ones.
    render("-o out", ["i_0001.jpg", "i_0002.png"]);
    render("-o out -f --reverse", ["i_0001.png", "i_0002.jpg"]);
    render("-o out -f --no-copy", ["i_0001.png", "i_0002.png"]);

    // Only one of the pages has a TrimBox.
    let run = render("-o out -f --box trim", ["i_0001.jpg", "i_0002.png"]);
    assert!(run.err.contains("1 page without that box"), "{}", run.err);
    // Text and lines have 300 DPI at least, so a pixel of the image becomes 5.
    let trimmed = codec::open(&out.join("i_0002.png")).unwrap();
    assert_eq!(trimmed.size(), (100, 150));

    for (options, why) in [
        ("-o out -md 9000", "native"),
        ("-o out -b 9", "auto"),
        ("", "--output"),
    ] {
        let run = pdf(&dir, "render", options);
        assert_eq!(run.code, Some(2), "{options}: {}", run.err);
        assert!(run.err.contains(why), "{options}: {}", run.err);
    }
}

/// Text on top of a scan is painted on its pixels, which is not how other pages are drawn. A shape without
/// a size below the scan makes a page one of those. They mix the shades of a turned scan, which makes it
/// darker than mixing its light, and one with only black and white keeps those.
#[test]
fn scans_below_text_look_as_if_all_was_drawn() {
    let dir = TempDir::new().unwrap();
    let (width, height) = (240, 360);
    let data = |value: &dyn Fn(usize, usize) -> u8, columns: usize| -> String {
        let bytes = (0..height).flat_map(|y| (0..columns).map(move |x| value(x, y)));
        bytes.map(|byte| format!("{byte:02x}")).collect::<String>() + ">"
    };
    let about = format!(
        "/Type /XObject /Subtype /Image /Width {width} /Height {height} /Filter /ASCIIHexDecode"
    );
    let stencil = data(&|x, y| (x * 37 + y / 5 * 91) as u8, width / 8);
    let gray = data(&|x, y| (x + y / 2) as u8, width);
    let images = [
        stream(&format!("{about} /ImageMask true"), &stencil),
        stream(
            &format!("{about} /BitsPerComponent 8 /ColorSpace /DeviceGray"),
            &gray,
        ),
    ];
    let straight = "q 40 0 0 60 0 0 cm /I Do Q";
    let turned = "q 41 0.3 -0.45 62 -0.4 -1.1 cm /I Do Q";
    let top = "0.5 g 5 5 10 7.3 re f 1 g 12 9 m 30 20 l 8 40 l f";
    let cases = [
        (0, format!("{straight} {top}")),
        (0, format!("{turned} {top}")),
        (0, format!("0.4 g {turned} {top}")),
        (0, format!("1 0 0 rg {turned} {top}")),
        (0, format!("{turned} 1 0 0 rg 10 10 5 5 re f")),
        (0, format!("q 5 5 20 20 re W n {straight} Q {top}")),
        (0, format!("{straight} /M gs 0.5 g 5 5 20 30 re f")),
        (0, format!("/H gs {straight} {top}")),
        (0, format!("q /H gs {turned} Q {top}")),
        (0, format!("{straight} {turned} {top}")),
        (1, format!("{straight} {top}")),
        (1, format!("{turned} {top}")),
    ];
    let first = 3 + 2 * cases.len();
    let mut pages = Vec::new();
    let mut others = Vec::new();
    for (image, content) in &cases {
        for below in ["", "0 0 0 0 re f "] {
            pages.push(format!(
                "/Contents {} 0 R /Resources <</XObject <</I {} 0 R>> \
                 /ExtGState <</M <</BM /Multiply>> /H <</ca 0.5>>>>>>",
                first + others.len(),
                first + 2 * cases.len() + image
            ));
            others.push(stream("", &format!("{below}{content}")));
        }
    }
    others.extend(images);
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 40 60]", &pages, &others));

    let run = pdf(&dir, "render", "-o out");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let open = |page: usize| {
        let file = format!("out/i_{page:04}.png");
        pixels(&codec::open(&dir.path().join(file)).unwrap())
    };
    for (at, (image, content)) in cases.iter().enumerate() {
        let (fast, usual) = (open(2 * at + 1), open(2 * at + 2));
        assert_eq!(fast.1, usual.1);
        let shades: BTreeSet<_> = usual.0.iter().collect();
        assert!(shades.len() > 2, "{content} is empty");
        let both = fast.0.iter().zip(&usual.0);
        let is_turned = content.contains(turned);
        let (darkest, lightest) = (**shades.first().unwrap(), **shades.last().unwrap());
        let is_other = |(a, b): &(&[u8; 3], &[u8; 3])| {
            (0..3).any(|at| {
                let (a, b) = (a[at], b[at]);
                let is_mixed = darkest[at] < b && b < lightest[at];
                let can_differ = is_turned && is_mixed && (*image == 0 || a > b);
                a.abs_diff(b) > 3 && !can_differ
            })
        };
        let others = both.filter(is_other).count();
        // Where the side of a turned image just touches a pixel, it can be there or not.
        let most = if content.contains(turned) { 5 } else { 0 };
        assert!(others <= most, "{content}: {others} pixels differ");
    }
}

#[test]
fn render_makes_screentones_smaller_without_new_shades() {
    let dir = TempDir::new().unwrap();
    // 144 DPI, with every other dot black, and one row and column more than fit in blocks of 2x2.
    let row = |y: u32| if y.is_multiple_of(2) { "aa" } else { "55" }.repeat(11);
    let rows: String = (0..121).map(row).collect();
    let image = "/Type /XObject /Subtype /Image /Width 81 /Height 121 /BitsPerComponent 1 \
                 /ColorSpace /DeviceGray /Filter /ASCIIHexDecode";
    let page = "/Contents 5 0 R /Resources <</XObject <</I 4 0 R>>>>";
    let others = [
        stream(image, &(rows + ">")),
        stream("", "40.5 0 0 60.5 0 0 cm /I Do"),
    ];
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(
        &dir,
        document("/MediaBox [0 0 40.5 60.5]", &[page], &others),
    );
    let render = |options: &str| {
        let run = pdf(&dir, "render", &format!("-o out -f -md 72 {options}"));
        assert_eq!(run.code, Some(0), "{}", run.err);
        let file = dir.path().join("out/i_0001.png");
        let small = codec::open(&file).unwrap();
        assert_eq!(small.size(), (40, 60));
        (pixels(&small).0, fs::read(file).unwrap()[24])
    };
    let (small, bits) = render("");
    // Fewer bits are enough for the same pixels.
    let (all, all_bits) = render("-b 8");
    assert_eq!(small, all);
    assert!(bits < all_bits && all_bits == 8);
    let shades: BTreeSet<_> = small.into_iter().collect();
    assert_eq!(shades.len(), 1, "{shades:?}");
    // Half of the light.
    assert!((180..=195).contains(&shades.first().unwrap()[0]));
}

/// Two out of three pixels are left, so they do not fit in blocks. The edge is still between two of them.
#[test]
fn render_keeps_edges_sharp_at_any_size() {
    let dir = TempDir::new().unwrap();
    let image = "/Type /XObject /Subtype /Image /Width 12 /Height 12 /BitsPerComponent 1 \
                 /ColorSpace /DeviceGray /Filter /ASCIIHexDecode";
    let page = "/Contents 5 0 R /Resources <</XObject <</I 4 0 R>>>>";
    let others = [
        stream(image, &("fc00".repeat(12) + ">")),
        stream("", "6 0 0 6 0 0 cm /I Do"),
    ];
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 6 6]", &[page], &others));
    let run = pdf(&dir, "render", "-o out -md 96");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let small = codec::open(&dir.path().join("out/i_0001.png")).unwrap();
    assert_eq!(small.size(), (8, 8));
    let row: Vec<u8> = pixels(&small).0[..8].iter().map(|color| color[0]).collect();
    assert_eq!(row, [255, 255, 255, 255, 0, 0, 0, 0]);
}

/// The same dots as a scan with 1 bit, and as one that is stored in gray.
#[test]
fn render_needs_few_shades_for_black_and_white() {
    let dir = TempDir::new().unwrap();
    let (width, height) = (240, 360);
    let dots = |x: usize, y: usize| (x % 9).pow(2) + (y % 9).pow(2) < 30;
    let bits = (0..height).flat_map(|y| {
        (0..width / 8)
            .map(move |x| (0..8).fold(0, |bits, at| bits << 1 | u8::from(!dots(x * 8 + at, y))))
    });
    let gray = (0..height).flat_map(|y| (0..width).map(move |x| if dots(x, y) { 0 } else { 255 }));
    let hex = |bytes: Vec<u8>| {
        bytes
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
            + ">"
    };
    let image = |bits: u8, data: String| {
        let about = format!(
            "/Type /XObject /Subtype /Image /Width {width} /Height {height} /BitsPerComponent {bits} \
             /ColorSpace /DeviceGray /Filter /ASCIIHexDecode"
        );
        stream(&about, &data)
    };
    let page = |image: u8| format!("/Contents 5 0 R /Resources <</XObject <</I {image} 0 R>>>>");
    let pages = [page(6), page(7)];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    // 1050 DPI.
    let whole = stream("", "16.45714 0 0 24.68571 0 0 cm /I Do");
    let (bits, gray) = (image(1, hex(bits.collect())), image(8, hex(gray.collect())));
    let document = document(
        "/MediaBox [0 0 16.45714 24.68571]",
        &pages,
        &[&whole, &bits, &gray],
    );
    save(&dir, document);
    let render = |options: &str| {
        let run = pdf(&dir, "render", &format!("-o out -f -md 600 {options}"));
        assert_eq!(run.code, Some(0), "{}", run.err);
        let [first, second] = [1, 2].map(|page| {
            let file = dir.path().join(format!("out/i_000{page}.png"));
            let shades: BTreeSet<u8> = pixels(&codec::open(&file).unwrap())
                .0
                .iter()
                .map(|color| color[0])
                .collect();
            // Of the header: the bits, and what a pixel is. That is 0 for gray, and 3 for a palette.
            (shades, fs::read(file).unwrap()[24..26].to_vec())
        });
        assert_eq!(first, second);
        first
    };
    for (options, most) in [("", 5), ("-b 2", 4)] {
        let (shades, _) = render(options);
        assert_eq!(shades.len(), most, "{shades:?}");
        assert!(shades.is_superset(&BTreeSet::from([0, 255])));
    }
    for all in ["-b 8", "--no-optimize"] {
        let (shades, header) = render(all);
        assert!(shades.len() > 16, "{shades:?}");
        assert_eq!(header, [8, 0]);
    }
}

/// `hayro` would mix the shades of these.
#[test]
fn turned_parts_of_a_scan_stay_black_and_white() {
    let dir = TempDir::new().unwrap();
    let image = "/Type /XObject /Subtype /Image /Width 240 /Height 360 /ImageMask true /Filter /ASCIIHexDecode";
    let data: String = (0..360 * 30)
        .map(|at| format!("{:02x}", (at * 37 + at / 150 * 91) % 256))
        .collect();
    let parts = "q 0 0 40 25 re W n 41 0.3 -0.45 62 -0.4 -1.1 cm /I Do Q \
                 q 0 25 40 35 re W n 41 0.3 -0.45 62 -0.4 -1.1 cm /I Do Q";
    let whole = "41 0.3 -0.45 62 -0.4 -1.1 cm /I Do";
    let gray: String = (0..360 * 240)
        .map(|at| {
            if (at % 240 / 7 + at / 240 / 5) % 3 == 0 {
                "00"
            } else {
                "ff"
            }
        })
        .collect();
    let gray_image = "/Type /XObject /Subtype /Image /Width 240 /Height 360 /BitsPerComponent 8 \
                      /ColorSpace /DeviceGray /Filter /ASCIIHexDecode";
    let contents = [
        stream("", whole),
        stream("", parts),
        stream("", &format!("0.4 g {parts}")),
        stream("", &format!("{parts} 0.5 g 5 5 10 7 re f")),
        stream(image, &(data + ">")),
        stream(gray_image, &(gray + ">")),
    ];
    let page = |at: u8, image: u8| {
        format!("/Contents {at} 0 R /Resources <</XObject <</I {image} 0 R>>>>")
    };
    let pages = [page(8, 11), page(9, 11), page(10, 11), page(7, 12)];
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = contents.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 40 60]", &pages, &others));
    // Gray ink stays as it is, also when the page gets smaller. This one has 432 DPI.
    let run = pdf(&dir, "render", "-o small -md 300");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let small = codec::open(&dir.path().join("small/i_0002.png")).unwrap();
    let small: BTreeSet<_> = pixels(&small).0.iter().map(|color| color[0]).collect();
    assert!(
        small.len() <= 5 && small.first() == Some(&102) && small.last() == Some(&255),
        "{small:?}"
    );
    let run = pdf(&dir, "render", "-o out");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let shades = |page: u8| {
        let page = codec::open(&dir.path().join(format!("out/i_000{page}.png"))).unwrap();
        let shades: BTreeSet<_> = pixels(&page).0.iter().map(|color| color[0]).collect();
        shades
    };
    assert_eq!(shades(1), BTreeSet::from([0, 255]));
    assert_eq!(shades(2), BTreeSet::from([102, 255]));
    // One that is stored in gray too.
    assert_eq!(shades(4), BTreeSet::from([0, 255]));
    // Only the shape on top adds others, at its sides.
    let page = codec::open(&dir.path().join("out/i_0003.png")).unwrap();
    let colors = pixels(&page).0;
    let others = colors
        .iter()
        .filter(|color| !matches!(color[0], 0 | 128 | 255));
    assert!(others.count() < 250);
}

#[test]
fn render_asks_the_model_about_colors() {
    let dir = TempDir::new().unwrap();
    scans(&dir, 1);
    let pack = dir.path().join("model.mclrpack");
    for color in [true, false] {
        color_model(&pack, color);
        let run = pdf(&dir, "render", "-o out -f -p 4 -clm model.mclrpack");
        assert_eq!(run.code, Some(0), "{}", run.err);
        let page = codec::open(&dir.path().join("out/i_0004.png")).unwrap();
        assert_eq!(page.mode() == "L", !color);
    }
}

#[test]
fn spot_inks_mix_with_what_is_below() {
    let dir = TempDir::new().unwrap();
    // Full ink is red.
    let ink = |name: &str| {
        format!(
            "[/Separation /{name} /DeviceRGB <</FunctionType 2 /Domain [0 1] /C0 [1 1 1] \
             /C1 [1 0 0] /N 1>>]"
        )
    };
    let resources = format!(
        "<</ColorSpace <</Red {} /Black {}>> /XObject <</F 17 0 R /I 18 0 R>> /ExtGState \
         <</On <</OP true /op true>> /Off <</OP false>> /Old <</OP true>> \
         /Screen <</OP true /BM /Screen>>>>>>",
        ink("PANTONE#20185#20C"),
        ink("Black"),
    );
    // Lines in black on the left half, and then ink on all of it.
    let page = |more: &str| stream("", &format!("0 g 0 0 5 10 re f {more}"));
    let others = [
        page("/On gs /Red cs 1 scn 0 0 10 10 re f"),
        page("/Red cs 1 scn 0 0 10 10 re f"),
        page("q /On gs Q /Red cs 1 scn 0 0 10 10 re f"),
        page("/On gs /Black cs 1 scn 0 0 10 10 re f"),
        page("/Old gs /Red cs 1 scn /F Do"),
        // Two settings that each change something back.
        page("/On gs /Off gs /Red cs 1 scn 0 0 10 10 re f"),
        page("/On gs q 10 0 0 10 0 0 cm /I Do Q 1 1 1 rg 0 0 10 5 re f"),
        stream(
            "/Type /XObject /Subtype /Form /BBox [0 0 10 10]",
            "0 0 10 10 re f",
        ),
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 \
                 /Filter /ASCIIHexDecode /ColorSpace {}",
                ink("Red")
            ),
            "FF>",
        ),
    ];
    let pages: Vec<String> = (0..7)
        .map(|at| format!("/Contents {} 0 R /Resources {resources}", 10 + at))
        .collect();
    let pages: Vec<&str> = pages.iter().map(String::as_str).collect();
    let others: Vec<&str> = others.iter().map(String::as_str).collect();
    save(&dir, document("/MediaBox [0 0 10 10]", &pages, &others));

    let (black, red, white) = ([0; 3], [255, 0, 0], [255; 3]);
    // The left and the right at the top of each page, and then at the bottom.
    let colors = |folder: &str, page: u32| {
        let path = dir.path().join(format!("{folder}/i_000{page}.png"));
        let (pixels, width) = pixels(&codec::open(&path).unwrap());
        let row = |y: usize| [pixels[y * width + 1], pixels[(y + 1) * width - 2]];
        [row(1), row(pixels.len() / width - 2)]
    };
    let run = pdf(&dir, "render", "-o out");
    assert_eq!(run.code, Some(0), "{}", run.err);
    for page in [1, 5] {
        assert_eq!(colors("out", page), [[black, red]; 2], "page {page}");
    }
    for page in [2, 3, 6] {
        assert_eq!(colors("out", page), [[red; 2]; 2], "page {page}");
    }
    // Only the ink is mixed. White after it hides it, as other colors do.
    assert_eq!(colors("out", 7), [[black, red], [white; 2]]);

    let run = pdf(&dir, "render", "-o plain --no-overprint");
    assert_eq!(run.code, Some(0), "{}", run.err);
    for page in [1, 5] {
        assert_eq!(colors("plain", page), [[red; 2]; 2], "page {page}");
    }

    let run = pdf(&dir, "inspect", "");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let line = |ink: &str| {
        let line = run.out.lines().find(|line| line.trim().starts_with(ink));
        line.unwrap_or_else(|| panic!("{}", run.out)).to_owned()
    };
    assert!(line("PANTONE 185 C").contains("001-003, 005-006"));
    assert!(line("PANTONE 185 C").trim_end().ends_with("001, 005"));
    assert!(line("Red ").trim_end().ends_with("007"));
}

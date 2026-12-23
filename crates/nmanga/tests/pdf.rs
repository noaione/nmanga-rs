//! `pdf expand` and `pdf wide`, on small PDFs made here.

mod common;

use std::fs;
use std::path::Path;

use common::{Run, on};
use lopdf::{
    Dictionary, Document, EncryptionState, EncryptionVersion, Object, ObjectId, Permissions,
    StringFormat, dictionary,
};
use tempfile::TempDir;

fn rect(corners: [i64; 4]) -> Object {
    corners.map(Object::Integer).to_vec().into()
}

/// A PDF whose page tree has `tree` in its root, with the given pages.
fn document(mut tree: Dictionary, pages: Vec<Dictionary>) -> Document {
    let mut document = Document::with_version("1.5");
    let root = document.new_object_id();
    let kids: Vec<Object> = pages
        .into_iter()
        .map(|mut page| {
            page.set("Type", "Page");
            page.set("Parent", root);
            document.add_object(page).into()
        })
        .collect();
    tree.set("Type", "Pages");
    tree.set("Count", kids.len() as i64);
    tree.set("Kids", kids);
    document.objects.insert(root, tree.into());
    let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => root });
    document.trailer.set("Root", catalog);
    let id = Object::String(b"0123456789abcdef".to_vec(), StringFormat::Hexadecimal);
    document.trailer.set("ID", vec![id.clone(), id]);
    document
}

fn save(dir: &TempDir, mut document: Document) {
    document.save(dir.path().join("in.pdf")).unwrap();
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
fn boxes(path: &Path, key: &[u8]) -> Vec<Option<Vec<f32>>> {
    let document = Document::load(path).unwrap();
    let pages: Vec<ObjectId> = document.page_iter().collect();
    pages
        .into_iter()
        .map(|page| {
            let found = document.get_dictionary(page).unwrap().get(key).ok()?;
            let found = document.dereference(found).unwrap().1.as_array().unwrap();
            Some(
                found
                    .iter()
                    .map(|n| document.dereference(n).unwrap().1.as_float().unwrap())
                    .collect(),
            )
        })
        .collect()
}

#[test]
fn expand_adds_to_the_sides_the_reader_sees() {
    let dir = TempDir::new().unwrap();
    let mut document = document(
        dictionary! { "MediaBox" => rect([0, 0, 600, 800]) },
        vec![
            dictionary! { "CropBox" => rect([100, 100, 500, 700]) },
            dictionary! { "CropBox" => rect([100, 100, 500, 700]), "Rotate" => 90 },
            // Pages that do not start at 0, and a box wider than its page.
            dictionary! {
                "MediaBox" => rect([-300, -300, 300, 500]),
                "CropBox" => rect([-200, -200, 200, 400]),
            },
            // The whole page, so there is nothing to add.
            dictionary! {},
        ],
    );
    // The corners in any order, and the box and one of its numbers as references.
    let top = document.add_object(Object::Integer(700));
    let swapped = document.add_object(Object::Array(vec![
        500.into(),
        top.into(),
        100.into(),
        100.into(),
    ]));
    let first = document.page_iter().next().unwrap();
    let first = document.get_object_mut(first).unwrap();
    first.as_dict_mut().unwrap().set("CropBox", swapped);
    save(&dir, document);

    let run = pdf(&dir, "expand", "-e 1/2/3/4 -o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("Expanded 3 pages"), "{}", run.err);
    assert!(
        run.err.contains("nothing to expand on 1 page"),
        "{}",
        run.err
    );
    assert_eq!(
        boxes(&dir.path().join("out.pdf"), b"CropBox"),
        [
            Some(vec![96.0, 97.0, 502.0, 701.0]),
            // Turned a quarter clockwise, the top of the reader is the left of the page.
            Some(vec![99.0, 96.0, 503.0, 702.0]),
            Some(vec![-204.0, -203.0, 202.0, 401.0]),
            None,
        ]
    );
    // The change comes after the file as it was, with a new second ID.
    let (before, after) = (
        fs::read(dir.path().join("in.pdf")).unwrap(),
        fs::read(dir.path().join("out.pdf")).unwrap(),
    );
    assert!(after.starts_with(&before));
    let document = Document::load(dir.path().join("out.pdf")).unwrap();
    let id = document.trailer.get(b"ID").unwrap().as_array().unwrap();
    assert_eq!(id[0].as_str().unwrap(), b"0123456789abcdef");
    assert_ne!(id[1].as_str().unwrap(), b"0123456789abcdef");
}

#[test]
fn expand_follows_what_is_inherited() {
    let dir = TempDir::new().unwrap();
    let tree = dictionary! {
        "MediaBox" => rect([0, 0, 600, 800]),
        "CropBox" => rect([100, 100, 500, 700]),
    };
    save(&dir, document(tree, vec![dictionary! {}]));
    // A missing bleed box is the CropBox, and none of them leaves the MediaBox.
    let run = pdf(&dir, "expand", "-e 150 -b bleed -o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let out = dir.path().join("out.pdf");
    assert_eq!(
        boxes(&out, b"BleedBox"),
        [Some(vec![0.0, 0.0, 600.0, 800.0])]
    );
    assert_eq!(boxes(&out, b"CropBox"), [None]);
}

#[test]
fn expand_picks_pages_and_keeps_old_files() {
    let dir = TempDir::new().unwrap();
    let page = || dictionary! { "CropBox" => rect([100, 100, 500, 700]) };
    let tree = dictionary! { "MediaBox" => rect([0, 0, 600, 800]) };
    save(&dir, document(tree, vec![page(), page(), page(), page()]));

    let run = pdf(&dir, "expand", "-e 10 -p odd,4,9 -o in.pdf");
    assert_eq!(run.code, Some(2), "{}", run.err);
    assert!(run.err.contains("already exists"), "{}", run.err);

    let run = pdf(&dir, "expand", "-e 10 -p odd,4,9 -o in.pdf -f");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("left out: 009"), "{}", run.err);
    let changed: Vec<bool> = boxes(&dir.path().join("in.pdf"), b"CropBox")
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
        let tree = dictionary! { "MediaBox" => rect([0, 0, 600, 800]) };
        let page = dictionary! { "CropBox" => rect([100, 100, 500, 700]) };
        let mut document = document(tree, vec![page]);
        let state = EncryptionState::try_from(EncryptionVersion::V2 {
            document: &document,
            owner_password: "owner",
            user_password: password,
            key_length: 128,
            permissions: Permissions::all(),
        })
        .unwrap();
        document.encrypt(&state).unwrap();
        save(&dir, document);
        let run = pdf(&dir, "expand", "-e 10 -o out.pdf");
        if password.is_empty() {
            assert_eq!(run.code, Some(0), "{}", run.err);
            let out = dir.path().join("out.pdf");
            assert!(Document::load(&out).unwrap().was_encrypted());
            assert_eq!(
                boxes(&out, b"CropBox"),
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
    let mut document = document(dictionary! {}, vec![]);
    let catalog = document.catalog().unwrap();
    let root = catalog.get(b"Pages").unwrap().as_reference().unwrap();
    let tree = document.get_object_mut(root).unwrap();
    tree.as_dict_mut()
        .unwrap()
        .set("Kids", vec![Object::Reference(root)]);
    save(&dir, document);
    let run = pdf(&dir, "expand", "-e 10 -o out.pdf");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("page tree is broken"), "{}", run.err);
}

#[test]
fn wide_shows_the_other_half() {
    let dir = TempDir::new().unwrap();
    let tree = dictionary! { "MediaBox" => rect([0, 0, 600, 800]) };
    let pages = vec![
        // The left half, exactly, then with margins.
        dictionary! { "CropBox" => rect([0, 0, 300, 800]) },
        dictionary! { "CropBox" => rect([10, 20, 290, 780]) },
        // The right half has no room on the right.
        dictionary! { "CropBox" => rect([310, 0, 590, 800]) },
        // Not wide.
        dictionary! { "CropBox" => rect([0, 0, 400, 800]) },
        // Turned, so the height is what the reader sees as the width.
        dictionary! { "CropBox" => rect([0, 0, 600, 400]), "Rotate" => 90 },
    ];
    save(&dir, document(tree, pages));

    let run = pdf(&dir, "wide", "-o out.pdf");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.err.contains("Widened 3 pages (001-002, 005)"),
        "{}",
        run.err
    );
    assert!(run.err.contains("on the right of 1 page"), "{}", run.err);
    let found: Vec<Vec<f32>> = boxes(&dir.path().join("out.pdf"), b"CropBox")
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

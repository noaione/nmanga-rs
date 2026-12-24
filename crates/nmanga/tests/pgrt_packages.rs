//! `pgrt peek`, with the tests of `tests/test_ml_pgrt.py` about it.
#![cfg(feature = "pgrt")]

mod common;

use std::fs;
use std::path::Path;

use common::{MODEL, Run, on};
use tempfile::TempDir;

fn work(files: &[(&str, &[u8])]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (name, data) in files {
        fs::write(dir.path().join(name), data).unwrap();
    }
    dir
}

fn peek(path: &Path) -> Run {
    let home = TempDir::new().unwrap();
    on(&home, "pgrt", &[Path::new("peek"), path], "")
}

#[test]
fn a_folder_of_packages_is_peeked() {
    // In natural order, and a suffix in capitals is one too.
    let dir = work(&[
        ("b10.UMMODEL", MODEL),
        ("b2.ummodel", MODEL),
        ("notes.txt", b"not a package"),
    ]);
    let run = peek(dir.path());
    assert_eq!(run.code, Some(0), "{}", run.err);
    for said in ["esrgan", "RRDB blocks", "3 -> 3", "206,552 bytes"] {
        assert!(run.out.contains(said), "{said}: {}", run.out);
    }
    let (first, second) = (run.out.find("b2.ummodel"), run.out.find("b10.UMMODEL"));
    assert!(first.is_some() && first < second, "{}", run.out);
    assert!(!run.out.contains("notes.txt"), "{}", run.out);
}

#[test]
fn a_folder_without_packages_is_refused() {
    let dir = work(&[("model.cbz", b"")]);
    let run = peek(dir.path());
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("there are no"), "{}", run.err);
}

#[test]
fn peek_shows_the_others_and_then_fails() {
    let newer = pemulih_gambar_common::write_package(99, 1, &[(1, b"arch")]).unwrap();
    let dir = work(&[("1.ummodel", b"junk"), ("2.ummodel", &newer)]);

    let run = peek(dir.path());
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("cannot read"), "{}", run.err);
    assert!(run.err.contains("cannot use 2 of 2"), "{}", run.err);
    for said in ["unknown, number 99", "unsupported", "problem"] {
        assert!(run.out.contains(said), "{said}: {}", run.out);
    }
}

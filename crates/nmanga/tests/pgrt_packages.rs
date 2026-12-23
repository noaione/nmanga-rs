//! `pgrt peek`, with the tests of `tests/test_ml_pgrt.py` about it.
#![cfg(feature = "pgrt")]

mod common;

use std::fs;
use std::path::Path;

use common::{Run, on};
use tempfile::TempDir;

fn work(files: &[(&str, &[u8])]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (name, data) in files {
        fs::write(dir.path().join(name), data).unwrap();
    }
    dir
}

fn pgrt(command: &str, paths: &[&Path], options: &str) -> Run {
    let home = TempDir::new().unwrap();
    let mut all = vec![Path::new(command)];
    all.extend(paths);
    on(&home, "pgrt", &all, options)
}

#[test]
fn an_empty_folder_has_no_packages() {
    let dir = work(&[("model.pth", b"")]);

    let run = pgrt("peek", &[dir.path()], "");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("there are no"), "{}", run.err);
}

#[test]
fn peek_shows_the_others_and_then_fails() {
    let newer = pemulih_gambar_common::write_package(99, 1, &[(1, b"arch")]).unwrap();
    let dir = work(&[("1.ummodel", b"junk"), ("2.ummodel", &newer)]);

    let run = pgrt("peek", &[dir.path()], "");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("cannot read"), "{}", run.err);
    assert!(run.err.contains("cannot use 2 of 2"), "{}", run.err);
    for said in ["unknown, number 99", "unsupported", "problem"] {
        assert!(run.out.contains(said), "{said}: {}", run.out);
    }
}

//! `pgrt peek` and `pgrt to-ummodel`, with the tests of `tests/test_ml_pgrt.py` about them.
#![cfg(feature = "pgrt")]

mod common;

use std::fs;
use std::path::Path;

use common::{Run, names, on};
use nmanga_infer::package;
use tempfile::TempDir;

/// A SafeTensors checkpoint of the smallest ESRGAN: one block and no upscaling, all zeros.
fn checkpoint() -> Vec<u8> {
    let mut convs = vec![("model.0".to_string(), 3, 16)];
    for rdb in 1..=3 {
        for conv in 1..=5 {
            let name = format!("model.1.sub.0.RDB{rdb}.conv{conv}.0");
            let out = if conv == 5 { 16 } else { 8 };
            convs.push((name, 16 + (conv - 1) * 8, out));
        }
    }
    for (name, out) in [("model.1.sub.1", 16), ("model.2", 16), ("model.4", 3)] {
        convs.push((name.into(), 16, out));
    }

    let mut header = serde_json::Map::new();
    let mut end = 0;
    for (name, input, output) in convs {
        for (part, shape) in [
            ("weight", vec![output, input, 3, 3]),
            ("bias", vec![output]),
        ] {
            let start = end;
            end += shape.iter().product::<usize>() * 4;
            header.insert(
                format!("{name}.{part}"),
                serde_json::json!({"dtype": "F32", "shape": shape, "data_offsets": [start, end]}),
            );
        }
    }
    let header = serde_json::to_vec(&header).unwrap();
    let mut file = (header.len() as u64).to_le_bytes().to_vec();
    file.extend(header);
    file.resize(file.len() + end, 0);
    file
}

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
fn a_folder_of_checkpoints_is_packed_and_peeked() {
    let model = checkpoint();
    // One that fails does not stop the others.
    let dir = work(&[
        ("b10.SafeTensors", &model),
        ("b2.safetensors", &model),
        ("a.pth", b"junk"),
        ("notes.txt", b"not a checkpoint"),
    ]);
    let out = dir.path().join("out");
    let output = format!("-o {}", out.display());

    let run = pgrt("to-ummodel", &[dir.path()], &output);
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("cannot pack a.pth"), "{}", run.err);
    assert!(run.err.contains("could not pack 1 of 3"), "{}", run.err);
    assert_eq!(names(&out), ["b10.ummodel", "b2.ummodel"]);
    for said in ["esrgan", "RRDB blocks", "3 -> 3", "206,552 bytes"] {
        assert!(run.out.contains(said), "{said}: {}", run.out);
    }

    // In natural order, and a suffix in capitals is one too.
    fs::rename(out.join("b10.ummodel"), out.join("b10.UMMODEL")).unwrap();
    let run = pgrt("peek", &[&out], "");
    assert_eq!(run.code, Some(0), "{}", run.err);
    let (first, second) = (run.out.find("b2.ummodel"), run.out.find("b10.UMMODEL"));
    assert!(first.is_some() && first < second, "{}", run.out);
}

#[test]
fn what_is_there_is_not_replaced() {
    let dir = work(&[("a.safetensors", &checkpoint()), ("a.ummodel", b"mine")]);
    let existing = dir.path().join("a.ummodel");

    let run = pgrt("to-ummodel", &[dir.path()], "");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("a.ummodel already exists"), "{}", run.err);
    assert_eq!(fs::read(&existing).unwrap(), b"mine");

    // Nor what appears after the command has looked.
    let from = dir.path().join("a.safetensors");
    assert!(package::export(&from, &existing, None).is_err());
    assert_eq!(fs::read(&existing).unwrap(), b"mine");
    assert_eq!(names(dir.path()), ["a.safetensors", "a.ummodel"]);
}

#[test]
fn another_family_than_expected_leaves_nothing() {
    let dir = work(&[("a.safetensors", &checkpoint())]);
    let model = dir.path().join("a.safetensors");

    let run = pgrt("to-ummodel", &[&model], "-k span");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("detected \"esrgan\""), "{}", run.err);
    assert_eq!(names(dir.path()), ["a.safetensors"]);

    let run = pgrt("to-ummodel", &[&model], "-k esrgan");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(names(dir.path()), ["a.safetensors", "a.ummodel"]);
}

#[test]
fn two_checkpoints_for_one_package_are_refused() {
    let dir = work(&[
        ("0.safetensors", &checkpoint()),
        ("a.pth", b"junk"),
        ("A.safetensors", &checkpoint()),
    ]);

    let run = pgrt("to-ummodel", &[dir.path()], "");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("would both be packed"), "{}", run.err);
    assert_eq!(names(dir.path()).len(), 3);
}

#[test]
fn only_checkpoints_are_taken() {
    let dir = work(&[("model.cbz", b"")]);

    let run = pgrt("to-ummodel", &[&dir.path().join("model.cbz")], "");
    assert_eq!(run.code, Some(2), "{}", run.err);
    assert!(run.err.contains("is not one of"), "{}", run.err);

    let run = pgrt("to-ummodel", &[dir.path()], "");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("there are no"), "{}", run.err);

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

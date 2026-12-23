//! `lookup colorama`.

mod common;

use std::fs;
use std::path::Path;

use common::{Run, bytes, names, on};
use tempfile::TempDir;

/// 8x8 PNG images of one color each: gray stored as RGB, barely tinted, and red.
const SAME: &str = concat!(
    "89504e470d0a1a0a0000000d49484452000000080000000808020000004b6d29dc0000000f494441",
    "5478da6348c10118869604004e7b4b0159e751b40000000049454e44ae426082",
);
const TINT: &str = concat!(
    "89504e470d0a1a0a0000000d49484452000000080000000808020000004b6d29dc00000011494441",
    "5478da63484d49c68a18869604004efb4b016ee17dd30000000049454e44ae426082",
);
const RED: &str = concat!(
    "89504e470d0a1a0a0000000d49484452000000080000000808020000004b6d29dc00000011494441",
    "5478da6338c1c58515310c2d0900ad833701cb7e983b0000000049454e44ae426082",
);

/// A folder `in` with these files, and where `-o` goes.
fn folder(files: &[(&str, &str)]) -> (TempDir, std::path::PathBuf, std::path::PathBuf) {
    let work = TempDir::new().unwrap();
    for (name, hex) in files {
        let path = work.path().join("in").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes(hex)).unwrap();
    }
    let (input, output) = (work.path().join("in"), work.path().join("out"));
    (work, input, output)
}

fn colorama(input: &Path, output: &Path, options: &str) -> Run {
    let home = TempDir::new().unwrap();
    on(
        &home,
        "lookup",
        &[Path::new("colorama"), input, Path::new("-o"), output],
        options,
    )
}

fn holds(path: &Path, hex: &str) -> bool {
    fs::read(path).unwrap() == bytes(hex)
}

/// Whether the PNG at `path` says it is gray.
fn is_gray(path: &Path) -> bool {
    let data = fs::read(path).unwrap();
    data.starts_with(b"\x89PNG") && data[25] == 0
}

#[test]
fn splits_off_what_is_in_color() {
    let (_work, input, output) = folder(&[("red.png", RED), ("gray.png", SAME)]);
    fs::write(input.join("broken.png"), "no image").unwrap();
    let run = colorama(&input, &output, "");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("could not read 1 image: broken.png"));
    assert_eq!(names(&output), ["red.png"]);
    assert_eq!(names(&input), ["broken.png", "gray.png", "red.png"]);

    fs::remove_file(input.join("broken.png")).unwrap();
    fs::write(output.join("red.png"), "mine").unwrap();
    let run = colorama(&input, &output, "");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("Skipped 1 image"), "{}", run.err);
    assert_eq!(fs::read(output.join("red.png")).unwrap(), b"mine");

    let run = colorama(&input, &output, "-f");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(names(&input), ["gray.png"]);
    assert!(holds(&output.join("red.png"), RED));

    // Also when it only turns out to be the input once it is made.
    fs::write(input.join("red.png"), bytes(RED)).unwrap();
    for output in [input.clone(), input.join("new/..")] {
        let run = colorama(&input, &output, "-gr -f");
        assert_eq!(run.code, Some(2), "{}", run.err);
        assert!(holds(&input.join("red.png"), RED) && holds(&input.join("gray.png"), SAME));
    }
}

#[test]
fn force_gray_keeps_the_originals() {
    // The names are what counts here, the content says what a file is.
    let (_work, input, output) = folder(&[
        ("p1.PNG", SAME),
        ("p2.bmp", SAME),
        ("p3.bmp", SAME),
        ("p3.png", RED),
    ]);
    let run = colorama(&input, &output, "-gr");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("p3.png exists already"), "{}", run.err);
    assert_eq!(
        names(&input),
        ["backup", "p1.PNG", "p2.png", "p3.bmp", "p3.png"]
    );
    assert!(holds(&input.join("p3.bmp"), SAME) && holds(&input.join("p3.png"), RED));
    assert!(is_gray(&input.join("p1.PNG")) && is_gray(&input.join("p2.png")));
    assert_eq!(names(&input.join("backup")), ["p1.PNG", "p2.bmp"]);
    assert!(holds(&input.join("backup/p1.PNG"), SAME));
    assert!(holds(&input.join("backup/p2.bmp"), SAME));

    // An original in `backup` is not replaced, and the new one is not left behind.
    fs::write(input.join("p1.PNG"), bytes(SAME)).unwrap();
    fs::write(input.join("p2.bmp"), bytes(SAME)).unwrap();
    fs::remove_file(input.join("p2.png")).unwrap();
    fs::remove_file(input.join("p3.bmp")).unwrap();
    fs::write(input.join("backup/p1.PNG"), "older").unwrap();
    fs::write(input.join("backup/p2.bmp"), "older").unwrap();
    let run = colorama(&input, &output, "-gr");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert_eq!(names(&input), ["backup", "p1.PNG", "p2.bmp", "p3.png"]);
    assert!(holds(&input.join("p1.PNG"), SAME) && holds(&input.join("p2.bmp"), SAME));
    for name in ["backup/p1.PNG", "backup/p2.bmp"] {
        assert_eq!(fs::read(input.join(name)).unwrap(), b"older");
    }
}

#[test]
fn force_gray_with_force_keeps_no_originals() {
    let (_work, input, output) = folder(&[
        ("p1.png", SAME),
        ("p2.bmp", SAME),
        ("p3.png", RED),
        ("p4.jpg", SAME),
    ]);
    let run = colorama(&input, &output, "-gr -f");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("Turned 2 images gray"), "{}", run.err);
    assert_eq!(names(&input), ["p1.png", "p2.png", "p4.jpg"]);
    assert!(holds(&input.join("p4.jpg"), SAME));
    assert!(is_gray(&input.join("p1.png")) && is_gray(&input.join("p2.png")));
    assert!(holds(&output.join("p3.png"), RED));
}

#[test]
fn the_originals_of_an_earlier_run_are_not_converted() {
    let (_work, input, output) = folder(&[("v01/p1.png", SAME), ("backup/p1.png", SAME)]);
    let run = colorama(&input, &output, "-r -gr -f");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(is_gray(&input.join("v01/p1.png")));
    assert!(holds(&input.join("backup/p1.png"), SAME));
}

#[cfg(unix)]
#[test]
fn a_link_in_the_output_is_not_written_through() {
    let (_work, input, output) = folder(&[("red.png", RED)]);
    fs::create_dir(&output).unwrap();
    std::os::unix::fs::symlink(input.join("red.png"), output.join("red.png")).unwrap();
    let run = colorama(&input, &output, "-f");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(holds(&input.join("red.png"), RED));
}

/// An OGSOV pack that gives every page the same answer: all weights are zero, so only the last
/// bias counts.
fn model(path: &Path, bias: f32) {
    let mut data = b"MCLR\x01\0\0\0OGSV\x01\0\0\0".to_vec();
    // No color is far enough from gray to be in the lookup.
    data.extend(256u32.to_le_bytes());
    for _ in 0..5 {
        data.resize(data.len() + 4 * (32 * 512 + 512 + 512 * 512 + 512 + 512), 0);
        data.extend(bias.to_le_bytes());
    }
    // One run of colors that are not in the lookup.
    data.extend(1u32.to_le_bytes());
    data.extend((1u32 << 24).to_le_bytes());
    fs::write(path, data).unwrap();
}

#[test]
fn a_model_decides_what_is_not_exactly_gray() {
    let (work, input, output) = folder(&[("gray.png", SAME), ("tint.png", TINT)]);
    let pack = work.path().join("model.mclrpack");
    let options = format!("-clm {}", pack.display());

    model(&pack, 10.0);
    // `-v` goes before the command.
    let line = [
        Path::new("lookup"),
        Path::new("colorama"),
        &input,
        Path::new("-o"),
        &output,
    ];
    let home = TempDir::new().unwrap();
    let run = on(&home, "-v", &line, &options);
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("tint.png: in color"), "{}", run.err);
    assert_eq!(names(&output), ["tint.png"]);

    model(&pack, -10.0);
    let run = colorama(&input, &output, &format!("-gr -f {options}"));
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(is_gray(&input.join("gray.png")) && is_gray(&input.join("tint.png")));
}

#[test]
fn refuses_what_is_not_a_model_before_anything_is_touched() {
    let (work, input, output) = folder(&[("gray.png", SAME), ("red.png", RED)]);
    let pack = work.path().join("weights.npz");
    fs::write(&pack, "weights").unwrap();
    let run = colorama(&input, &output, &format!("-gr -f -clm {}", pack.display()));
    assert_eq!(run.code, Some(2), "{}", run.err);
    assert!(run.err.contains(".mclrpack"), "{}", run.err);
    assert!(holds(&input.join("gray.png"), SAME) && holds(&input.join("red.png"), RED));
    assert!(!output.exists());

    let run = colorama(&input, &output, "--gpu");
    assert_eq!(run.code, Some(2), "{}", run.err);
}

//! `imops deblur` and `lookup unsize`.

mod common;

use std::fs;
use std::path::Path;

use common::{names, on, work};
use tempfile::TempDir;

#[test]
fn deblur_writes_png() {
    let home = TempDir::new().unwrap();
    let work = work(&["in/p001.png", "in/p002.PNG"]);
    let (input, output) = (work.path().join("in"), work.path().join("out"));
    let run = |options: &str| {
        let paths = [Path::new("deblur"), &input, Path::new("-o"), &output];
        on(&home, "imops", &paths, options)
    };
    for options in ["", "-dm EDGE -ra 1.5 -s 2 -it 0 -et 8 -ov 3 -t 1 -f"] {
        let made = run(options);
        assert_eq!(made.code, Some(0), "{}", made.err);
        assert!(made.err.contains("Deblurred 2 images\n"), "{}", made.err);
        assert_eq!(names(&output), ["p001.png", "p002.png"]);
    }
    let again = run("");
    assert!(again.err.contains("Skipped 2 images"), "{}", again.err);

    // The others are still done.
    fs::write(input.join("p000.png"), "broken").unwrap();
    let failed = run("-f");
    assert_eq!(failed.code, Some(1), "{}", failed.err);
    assert!(
        failed.err.contains("Deblurred 2 images\n"),
        "{}",
        failed.err
    );
    assert!(
        failed.err.contains("could not deblur 1 image: p000.png"),
        "{}",
        failed.err
    );

    for options in ["-ra 0", "-ra nan", "-s 6", "-it 65", "-et -1", "-ov 256"] {
        assert_eq!(run(options).code, Some(2), "{options}");
    }
}

#[test]
fn unsize_looks_at_every_folder() {
    let home = TempDir::new().unwrap();
    let work = work(&["v01/p001.png", "v02/p001.png"]);
    fs::write(work.path().join("v01/p002.png"), "broken").unwrap();
    let run = |options| {
        let paths = [Path::new("unsize"), work.path()];
        on(&home, "lookup", &paths, options)
    };
    let made = run("-r -m magnitude --range 8 -th 0.5 -t 2");
    assert_eq!(made.code, Some(0), "{}", made.err);
    for name in ["v01", "v02"] {
        let expected = format!("No upscaled images detected in 1 image in {name}\n");
        assert!(made.out.contains(&expected), "{}", made.out);
    }
    assert!(
        made.err.contains("could not read 1 image: p002.png"),
        "{}",
        made.err
    );
    for options in ["--range 0", "-th 1.5", "-m other"] {
        assert_eq!(run(options).code, Some(2), "{options}");
    }
}

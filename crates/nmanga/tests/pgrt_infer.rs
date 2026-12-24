//! What `pgrt infer` refuses before it touches a GPU.
#![cfg(feature = "pgrt")]

mod common;

use std::fs;
use std::path::Path;

use common::{MODEL, on, work};
use tempfile::TempDir;

#[test]
fn refused_before_the_gpu() {
    let home = TempDir::new().unwrap();
    let work = work(&["in/p001.png"]);
    let (input, output) = (work.path().join("in"), work.path().join("out"));
    let run = |model: &str, options: &str| {
        let model = work.path().join(model);
        fs::write(&model, "not a package").unwrap();
        let paths = [
            Path::new("infer"),
            &input,
            Path::new("-o"),
            &output,
            Path::new("-m"),
            &model,
        ];
        on(&home, "pgrt", &paths, options)
    };

    let other = run("model.onnx", "");
    assert_eq!(other.code, Some(2), "{}", other.err);
    assert!(other.err.contains("pemulih_gambar export"), "{}", other.err);

    for options in [
        "-to 256",
        "-t 8 -to 4",
        "-t 0",
        "-b 0",
        "-d -1",
        "-th 0",
        "-be metal",
        "-p bf16",
        "-bg red",
        "-tm diagonal",
        "--overlap-method none",
        "-ko name",
        "-ko =1",
        "-ko name=",
        "-ko name=on",
    ] {
        let refused = run("model.ummodel", options);
        assert_eq!(refused.code, Some(2), "{options}: {}", refused.err);
    }

    // The options are all right, so the package is read, which is not one.
    for options in [
        "",
        "-be AUTO -d 1 -b 2 -t 64 -to 31 -cs --tta -bg white -p fp32",
        "-cd cache --no-cache -cg --no-cuda-graph -ko a=1 -ko b=-2 -tm fewest-even -th 2 -r -f",
    ] {
        let broken = run("MODEL.UMMODEL", options);
        assert_eq!(broken.code, Some(1), "{options}: {}", broken.err);
        assert!(broken.err.contains("cannot use"), "{}", broken.err);
    }
    assert!(!output.exists());
}

#[test]
fn a_finished_folder_needs_no_gpu() {
    let home = TempDir::new().unwrap();
    let work = work(&["in/v01/p001.png", "out/v01/p001.png"]);
    let path = |name: &str| work.path().join(name);
    fs::write(path("model.ummodel"), MODEL).unwrap();

    let (input, output, model) = (path("in"), path("out"), path("model.ummodel"));
    let flags = ["infer", "-o", "-m"].map(Path::new);
    let paths = [flags[0], &input, flags[1], &output, flags[2], &model];
    let done = on(&home, "pgrt", &paths, "-r");
    assert_eq!(done.code, Some(0), "{}", done.err);
    let expected = "Skipped 1 image that exist already in v01, `-f` replaces them: p001.png";
    assert!(done.err.contains(expected), "{}", done.err);
    assert!(!done.err.contains("Opened"), "{}", done.err);
}

#[test]
fn fit_vram_is_refused_where_it_cannot_work() {
    let home = TempDir::new().unwrap();
    let work = work(&["in/p001.png"]);
    let path = |name: &str| work.path().join(name);
    fs::write(path("model.ummodel"), MODEL).unwrap();
    let (input, output, model) = (path("in"), path("out"), path("model.ummodel"));
    let flags = ["infer", "-o", "-m"].map(Path::new);
    let paths = [flags[0], &input, flags[1], &output, flags[2], &model];

    for (options, expected) in [
        ("--fit-vram --tta", "cannot be used together with"),
        ("--fit-vram -be vulkan", "Vulkan does not tell"),
    ] {
        let refused = on(&home, "pgrt", &paths, options);
        assert_eq!(refused.code, Some(2), "{options}: {}", refused.err);
        assert!(refused.err.contains(expected), "{}", refused.err);
    }
    assert!(!output.exists());

    // With `auto` the backend is only known once the model is open.
    let auto = on(&home, "pgrt", &paths, "--fit-vram --no-cache");
    if auto.err.contains("cannot open") || auto.err.contains("has no GPU backend") {
        eprintln!("skipped, no GPU: {}", auto.err);
    } else if auto.err.contains("on vulkan") {
        assert_eq!(auto.code, Some(1), "{}", auto.err);
        assert!(auto.err.contains("Vulkan does not tell"), "{}", auto.err);
        assert!(!output.exists());
    } else {
        assert_eq!(auto.code, Some(0), "{}", auto.err);
        assert!(auto.err.contains("Fitting a 2x2 page into"), "{}", auto.err);
    }
}

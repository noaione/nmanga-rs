//! What `pgrt infer` refuses before it touches a GPU.
#![cfg(feature = "pgrt")]

mod common;

use std::fs;
use std::path::Path;

use common::{on, work};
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
    assert!(
        other.err.contains("nmanga pgrt to-ummodel"),
        "{}",
        other.err
    );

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

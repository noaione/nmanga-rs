//! The `infer` node against `pgrt infer`.
#![cfg(feature = "pgrt")]

mod common;

use std::fs;
use std::path::Path;

use common::{checkpoint, names, on};
use lukisan::png::{PngFormat, PngOptions};
use serde_json::json;
use tempfile::TempDir;

#[test]
fn infer_is_pgrt_infer() {
    let home = TempDir::new().unwrap();
    let path = |name: &str| home.path().join(name);
    fs::create_dir(path("in")).unwrap();
    for (name, format) in [
        ("p1.png", PngFormat::Gray),
        ("p2.png", PngFormat::Rgb),
        ("p3.png", PngFormat::Rgba),
    ] {
        let samples: Vec<u8> = (0..40 * 56 * format.channels())
            .map(|at| (at % 251) as u8)
            .collect();
        let options = PngOptions::new(format);
        let data = lukisan::encode_png(samples.as_slice(), 40, 56, &options).unwrap();
        fs::write(path("in").join(name), data).unwrap();
    }
    fs::write(path("model.safetensors"), checkpoint()).unwrap();
    let paths = [Path::new("to-ummodel"), &path("model.safetensors")];
    assert_eq!(on(&home, "pgrt", &paths, "").code, Some(0));

    let (input, output, model) = (path("in"), path("command"), path("model.ummodel"));
    let flags = ["infer", "-o", "-m"].map(Path::new);
    let paths = [flags[0], &input, flags[1], &output, flags[2], &model];
    let command = on(&home, "pgrt", &paths, "");
    // Without a GPU there is nothing to compare.
    if command.err.contains("cannot open") || command.err.contains("has no GPU backend") {
        eprintln!("skipped, no GPU: {}", command.err);
        return;
    }
    assert_eq!(command.code, Some(0), "{}", command.err);
    let leveled = path("leveled");
    let paths = [&output, Path::new("-o"), &leveled];
    assert_eq!(on(&home, "autolevel2", &paths, "").code, Some(0));

    // Two nodes with one model share the session.
    let flow = json!({"version": 1, "nodes": {
        "load": {"type": "load_folder", "params": {"path": "in"}},
        "first": {"type": "infer", "from": "load", "params": {"model": "model.ummodel"}},
        "second": {"type": "infer", "from": "load", "params": {"model": "model.ummodel"}},
        "png": {"type": "encode_png", "from": "first"},
        "save": {"type": "save_folder", "from": "png", "params": {"path": "node"}},
        "level": {"type": "autolevel", "from": "second"},
        "after": {"type": "encode_png", "from": "level"},
        "waited": {"type": "save_folder", "from": "after", "params": {"path": "waited"}},
    }});
    fs::write(path("flow.json"), flow.to_string()).unwrap();
    let run = on(
        &home,
        "orchestra",
        &[Path::new("run"), &path("flow.json")],
        "-t 3",
    );
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(run.out.matches(": opened ").count(), 1, "{}", run.out);

    let same = |ours: &str, theirs: &Path| {
        assert_eq!(names(&path(ours)), names(theirs));
        for name in names(theirs) {
            let (ours, theirs) = (path(ours).join(&name), theirs.join(&name));
            assert!(
                fs::read(ours).unwrap() == fs::read(theirs).unwrap(),
                "{name}"
            );
        }
    };
    same("node", &output);
    // A model of zeros gives black pages, which `autolevel2` copies and the node encodes again.
    same("waited", &leveled);
}

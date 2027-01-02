//! Each kind of mistake in a workflow file is found before any page is read.

mod common;

use std::fs;

use common::detect_color;
use nmanga_orchestra::{LoadError, Setup, Workflow, load};
use serde_json::{Value, json};
use tempfile::TempDir;

/// A folder with `in`, a file `file`, and the workflow of `text`.
fn read(text: &str, sets: &[(&str, &str)]) -> (TempDir, Result<Workflow, LoadError>) {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("in")).unwrap();
    fs::write(dir.path().join("file"), "something").unwrap();
    for empty in ["empty.ummodel", "a.pdf", "a.epub"] {
        fs::write(dir.path().join(empty), "").unwrap();
    }
    let file = dir.path().join("flow.json");
    fs::write(&file, text).unwrap();
    let sets: Vec<(String, String)> = sets
        .iter()
        .map(|&(name, value)| (name.to_owned(), value.to_owned()))
        .collect();
    let workflow = load(&file, &sets, dir.path(), &Setup::default());
    (dir, workflow)
}

/// The mistakes of a file with these nodes.
fn mistakes_of(nodes: Value) -> Vec<String> {
    let file = json!({"version": 1, "nodes": nodes});
    match read(&file.to_string(), &[]).1 {
        Err(LoadError::Mistakes { mistakes, .. }) => mistakes,
        Err(other) => panic!("{other}"),
        Ok(_) => Vec::new(),
    }
}

fn load_in() -> Value {
    json!({"type": "load_folder", "params": {"path": "in"}})
}

/// `load` with more nodes.
fn with_load(mut nodes: Value) -> Vec<String> {
    nodes["load"] = load_in();
    mistakes_of(nodes)
}

#[track_caller]
fn assert_one(mistakes: &[String], parts: &[&str]) {
    assert_eq!(mistakes.len(), 1, "{mistakes:#?}");
    for part in parts {
        assert!(mistakes[0].contains(part), "{part:?} in {mistakes:#?}");
    }
}

#[test]
fn the_file_itself() {
    for text in ["", "{", "{\"version\": 1,}"] {
        assert!(matches!(read(text, &[]).1, Err(LoadError::Json { .. })));
    }
    let twice = r#"{"version": 1, "nodes": {"a": {}, "a": {}}}"#;
    let error = read(twice, &[]).1.err().unwrap().to_string();
    assert!(error.contains("`a` is there twice"), "{error}");

    let mistakes = |text: &str| match read(text, &[]).1 {
        Err(LoadError::Mistakes { mistakes, .. }) => mistakes.join("\n"),
        _ => panic!("{text}"),
    };
    assert!(mistakes("[]").contains("not an object"));
    let text = mistakes(r#"{"version": 2, "nodes": {}, "name": 3, "node": {}}"#);
    for part in [
        "`version` has to be 1",
        "`name` has to be a text",
        "the file has no `node`",
        "there are no nodes",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(mistakes(r#"{"version": 1}"#).contains("`nodes` has to be"));
    let ignored = json!({"version": 1, "layout": {"load": [1, 2]}, "nodes": {"load": load_in()}});
    assert!(read(&ignored.to_string(), &[]).1.is_ok());
}

#[test]
fn inputs_need_values() {
    let file = json!({
        "version": 1,
        "inputs": {
            "folder": {"type": "folder"},
            "model": {"type": "file"},
            "quality": {"type": "text"},
        },
        "nodes": {
            "load": {"type": "load_folder", "params": {"path": "$folder"}},
            "jpeg": {"type": "encode_jpeg", "from": "load", "params": {"quality": "$quality"}},
        },
    })
    .to_string();
    let mistakes = |sets: &[(&str, &str)]| match read(&file, sets).1 {
        Err(LoadError::Mistakes { mistakes, .. }) => mistakes,
        _ => panic!("{sets:?}"),
    };
    assert_one(
        &mistakes(&[("folder", "in")]),
        &[
            "no value for the inputs `model`, `quality`",
            "--set NAME=VALUE",
        ],
    );
    let all = [("folder", "in"), ("model", "file"), ("quality", "95")];
    assert!(read(&file, &all).1.is_ok());
    let unknown = [all[0], all[1], all[2], ("folders", "in")];
    assert_one(
        &mistakes(&unknown),
        &["`--set folders`", "`folder`, `model`"],
    );
    let high = [all[0], all[1], ("quality", "101")];
    assert_one(&mistakes(&high), &["`jpeg`", "from 1 to 100"]);
    let word = [all[0], all[1], ("quality", "high")];
    assert_one(&mistakes(&word), &["`jpeg`", "\"high\""]);

    let wrong = mistakes_of(json!({"load": {"type": "load_folder", "params": {"path": "$in"}}}));
    assert_one(&wrong, &["`load`", "there is no input `in`"]);
    let kind = json!({
        "version": 1,
        "inputs": {"model": {"type": "file"}, "bad": {"type": "number", "x": 1}},
        "nodes": {"save": {"type": "save_folder", "params": {"path": "$model"}}},
    });
    let (_dir, result) = read(&kind.to_string(), &[("model", "file"), ("bad", "1")]);
    let text = result.err().unwrap().to_string();
    for part in [
        "the input `bad` has no `x`",
        "the input `bad` needs a `type`",
        "`path` takes a folder, and the input `model` is a file",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }

    // A `path` input fits `load_folder` and `load_archive`, not folder-only `save_folder`.
    let path_kind = json!({
        "version": 1,
        "inputs": {"src": {"type": "path"}},
        "nodes": {
            "load": {"type": "load_folder", "params": {"path": "$src"}},
            "arch": {"type": "load_archive", "params": {"path": "$src"}},
            "save": {"type": "save_folder", "params": {"path": "$src"}},
        },
    });
    let (_dir, result) = read(&path_kind.to_string(), &[("src", "in")]);
    let text = result.err().unwrap().to_string();
    assert!(
        text.contains("`path` takes a folder, and the input `src` is a path"),
        "{text}"
    );
    assert!(!text.contains("`load`"), "{text}");
    assert!(!text.contains("`arch`"), "{text}");
}

#[test]
fn nodes_and_parameters() {
    for (node, parts) in [
        (json!(1), &["has to be an object"][..]),
        (json!({}), &["needs a `type`", "`save_folder`"]),
        (
            json!({"type": "sharpen"}),
            &["no type `sharpen`", "`encode_jxl`"],
        ),
        (
            json!({"type": "encode_png", "from": "load", "form": "load"}),
            &["no `form`"],
        ),
        (
            json!({"type": "encode_jpeg", "from": "load", "params": {"qualty": 2}}),
            &["no parameter `qualty`", "`quality`"],
        ),
        (
            json!({"type": "tag", "from": "load", "params": {"level": 2}}),
            &["takes no parameters"],
        ),
        (
            json!({"type": "encode_png", "from": "load", "params": []}),
            &["`params` has to be"],
        ),
        (
            json!({"type": "encode_jpeg", "from": "load", "params": {"quality": 0}}),
            &["`quality` takes a whole number from 1 to 100, not 0"],
        ),
        (
            json!({"type": "encode_jpeg", "from": "load", "params": {"quality": 90.5}}),
            &["not 90.5"],
        ),
        (
            json!({"type": "posterize", "from": "load", "params": {"bits": "all"}}),
            &["`bits` takes a whole number from 1 to 8 or `auto`"],
        ),
        (
            json!({"type": "level", "from": "load", "params": {"black": 9, "gamma": 0}}),
            &["`gamma` takes a number above 0 or `auto`"],
        ),
        (
            json!({"type": "level", "from": "load", "params": {"black": 128, "gamma": "auto"}}),
            &["no `auto` gamma for a `black` of 128"],
        ),
        (
            json!({"type": "rescale", "from": "load", "params": {"kernel": "sharp", "width": 1}}),
            &["`kernel` takes a name"],
        ),
        (
            json!({"type": "rescale", "from": "load", "params": {}}),
            &["needs the parameter `kernel`"],
        ),
        (
            json!({"type": "rescale", "from": "load", "params": {"kernel": "BOX", "width": 1}}),
            &["`mode` `fit` needs `width` and `height`"],
        ),
        (
            json!({"type": "rescale", "from": "load", "params": {"kernel": "box", "mode": "multiply", "factor": 0}}),
            &["a number above 0"],
        ),
        (
            json!({"type": "encode_jxl", "from": "load", "params": {"quality": 90, "distance": 1}}),
            &["`quality` or `distance`"],
        ),
        (
            json!({"type": "select", "from": "load", "params": {}}),
            &["one of `pages`, `format`, or size limits"],
        ),
        (
            json!({"type": "select", "from": "load", "params": {"pages": "1", "min_width": 2}}),
            &["one of `pages`"],
        ),
        (
            json!({"type": "select", "from": "load", "params": {"pages": "0"}}),
            &["`pages` takes page numbers"],
        ),
        (
            json!({"type": "select", "from": "load", "params": {"min_height": 3, "max_height": 2}}),
            &["above the most"],
        ),
        (
            json!({"type": "detect_color", "from": "load", "params": {"color_model": "file"}}),
            &["not a `.mclrpack` color model"],
        ),
        (
            json!({"type": "infer", "from": "load", "params": {"model": "file"}}),
            &["not a `.ummodel` package"],
        ),
        (
            json!({"type": "infer", "from": "load", "params": {"model": "none.ummodel"}}),
            &["is not a file"],
        ),
        (
            json!({"type": "save_folder", "from": "load", "params": {"path": "file"}}),
            &["is not a folder"],
        ),
        (
            json!({"type": "save_folder", "from": "load", "params": {"path": "in"}}),
            &["save into the folder that `load` reads"],
        ),
        (
            json!({"type": "save_folder", "from": "load", "params": {"path": ""}}),
            &["`path` takes a folder"],
        ),
    ] {
        let mistakes = with_load(json!({"node": node}));
        assert!(mistakes[0].starts_with("`node`: "), "{mistakes:#?}");
        assert_one(&mistakes, parts);
    }
    let overlap = with_load(json!({
        "node": {"type": "infer", "from": "load",
                 "params": {"model": "empty.ummodel", "tile_size": 8, "tile_overlap": 4}},
    }));
    let overlap = overlap.join("\n");
    assert!(overlap.contains("less than half"), "{overlap}");
    let fitted = with_load(json!({
        "node": {"type": "infer", "from": "load",
                 "params": {"model": "empty.ummodel", "fit_vram": true, "tta": true,
                            "backend": "vulkan"}},
    }));
    let fitted = fitted.join("\n");
    assert!(fitted.contains("cannot be used with `tta`"), "{fitted}");
    assert!(!fitted.contains("does not tell"), "{fitted}");
    let missing = mistakes_of(json!({"a.b": load_in()}));
    assert_one(&missing, &["cannot be empty or have a `.`"]);
    for (kind, params, parts) in [
        (
            "load_folder",
            json!({"path": "none"}),
            &["is not there"][..],
        ),
        ("load_pdf", json!({"path": "file"}), &["is not a .pdf file"]),
        ("load_pdf", json!({"path": "none.pdf"}), &["is not a file"]),
        (
            "load_pdf",
            json!({"path": "a.pdf", "max_dpi": "all"}),
            &["from 36 to 2400 or `native`"],
        ),
        (
            "load_epub",
            json!({"path": "a.pdf"}),
            &["is not a .epub file"],
        ),
        (
            "load_epub",
            json!({"path": "a.epub", "default_w": 5}),
            &["`default_w` is only for `mode` `render`"],
        ),
        (
            "load_epub",
            json!({"path": "a.epub", "mode": "render", "default_w": 5}),
            &["`default_w` and `default_h` have to be given together"],
        ),
        (
            "load_epub",
            json!({"path": "a.epub", "mode": "render", "fonts": "Literata; monospace=none.ttf"}),
            &["`fonts` has ", "none.ttf, which is not a file"],
        ),
        (
            "load_epub",
            json!({"path": "a.epub", "mode": "render", "fonts": "Literata;"}),
            &["`fonts` takes fonts, such as `Literata; sans-serif=Inter.ttf`"],
        ),
    ] {
        let mistakes = mistakes_of(json!({"load": {"type": kind, "params": params}}));
        assert_one(&mistakes, parts);
    }
    assert!(
        mistakes_of(json!({"load": {"type": "load_folder", "params": {"path": "file"}}}))
            .is_empty()
    );
    assert!(
        mistakes_of(json!({"load": {"type": "load_archive", "params": {"path": "in"}}})).is_empty()
    );
    let save_file = mistakes_of(json!({
        "load": load_in(),
        "save": {"type": "save_folder", "from": "load", "params": {"path": "file"}},
    }));
    assert_one(&save_file, &["is not a folder"]);
}

#[test]
fn links() {
    let png = |from: Value| json!({"type": "encode_png", "from": from});
    let detect = detect_color("load");
    for (nodes, parts) in [
        (
            json!({"a": {"type": "encode_png"}}),
            &["needs a `from`"][..],
        ),
        (
            json!({"a": png(json!("lod"))}),
            &["`lod`, which is no node"],
        ),
        (
            json!({"a": png(json!(["load", "load"]))}),
            &["only `join` takes several"],
        ),
        (
            json!({"a": {"type": "join", "from": []}}),
            &["a list of links"],
        ),
        (
            json!({"a": {"type": "load_folder", "from": "load", "params": {"path": "in"}}}),
            &["takes no `from`"],
        ),
        (
            json!({"detect": detect, "a": png(json!("detect"))}),
            &["several outputs", "`detect.color`, `detect.gray`"],
        ),
        (
            json!({"detect": detect, "a": png(json!("detect.grey"))}),
            &["`detect.color`, `detect.gray`", "`detect.grey`"],
        ),
        (
            json!({"a": png(json!("load.out"))}),
            &["write `load` instead of `load.out`"],
        ),
        (
            json!({
                "save": {"type": "save_folder", "from": "load", "params": {"path": "out"}},
                "a": png(json!("save")),
            }),
            &["gives none on"],
        ),
        (
            json!({"a": {"type": "join", "from": ["load", "c"]}, "b": {"type": "join", "from": "a"},
                   "c": {"type": "join", "from": "b"}, "d": {"type": "join", "from": "c"}}),
            &["in a circle"],
        ),
        (
            json!({"a": {"type": "autolevel", "from": "load"},
                   "b": {"type": "optimize", "from": "a"}}),
            &["`b`", "takes files and `a` gives images", "encode node"],
        ),
        (
            json!({"detect": detect,
                   "a": {"type": "autolevel", "from": "detect.gray"},
                   "b": {"type": "join", "from": ["detect.color", "a"]}}),
            &["`b`", "both have to be the same"],
        ),
    ] {
        assert_one(&with_load(nodes), parts);
    }
}

#[test]
fn a_page_cannot_surely_reach_a_join_twice() {
    let detect = detect_color("load");
    let join = |from: Value| json!({"type": "join", "from": from});
    let odd = json!({"type": "select", "from": "load", "params": {"pages": "odd"}});
    for (nodes, ways) in [
        (
            json!({"detect": detect, "join": join(json!(["load", "detect.color"]))}),
            Some("by `load > join` and by `load > detect.color > join`"),
        ),
        (
            json!({"detect": detect, "join": join(json!(["detect.gray", "detect.gray"]))}),
            Some("by `load > detect.gray > join`"),
        ),
        (
            json!({"a": {"type": "autolevel", "from": "load"},
                   "b": {"type": "autolevel", "from": "load"},
                   "join": join(json!(["a", "b"]))}),
            Some("by `load > a > join` and by `load > b > join`"),
        ),
        // Both outputs together are every page again.
        (
            json!({"detect": detect, "first": join(json!(["detect.color", "detect.gray"])),
                   "join": join(json!(["first", "load"]))}),
            Some("> join`"),
        ),
        (
            json!({"detect": detect, "join": join(json!(["detect.color", "detect.gray"]))}),
            None,
        ),
        // Whether these overlap only shows while running.
        (
            json!({"odd": odd, "detect": detect,
                   "join": join(json!(["odd.match", "detect.color"]))}),
            None,
        ),
    ] {
        let mistakes = with_load(nodes);
        match ways {
            Some(ways) => assert_one(&mistakes, &["`join`: pages reach it twice", ways]),
            None => assert!(mistakes.is_empty(), "{mistakes:#?}"),
        }
    }
    // Splitting and joining many times does not take forever.
    let mut nodes = json!({});
    let mut last = "load".to_owned();
    for at in 0..40 {
        nodes[format!("s{at}")] =
            json!({"type": "select", "from": last, "params": {"pages": "odd"}});
        last = format!("j{at}");
        nodes[&last] = join(json!([format!("s{at}.match"), format!("s{at}.rest")]));
    }
    assert!(with_load(nodes).is_empty());
}

#[test]
fn all_mistakes_are_listed_together() {
    let mistakes = mistakes_of(json!({
        "load": {"type": "load_folder", "params": {"path": "none"}},
        "a": {"type": "encode_jpeg", "from": "load", "params": {"quality": 0, "search": true}},
        "b": {"type": "sharpen", "from": "a"},
        "c": {"type": "optimize", "from": "nothing"},
        "d": {"type": "save_folder", "from": "b"},
    }));
    let text = mistakes.join("\n");
    assert_eq!(mistakes.len(), 6, "{text}");
    for part in [
        "`load`: ",
        "`a`: `quality`",
        "`a`: `encode_jpeg`",
        "`b`: ",
        "`c`: ",
        "`d`: ",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
}

#[test]
fn a_good_file_is_put_in_the_order_it_runs() {
    let file = json!({"version": 1, "name": "test", "nodes": {
        "save": {"type": "save_folder", "from": "png", "params": {"path": "new/out"}},
        "png": {"type": "encode_png", "from": "detect.gray"},
        "detect": detect_color("load"),
        "load": load_in(),
    }});
    let workflow = read(&file.to_string(), &[]).1.ok().unwrap();
    let names: Vec<&str> = workflow
        .steps
        .iter()
        .map(|step| step.name.as_str())
        .collect();
    assert_eq!(names, ["load", "detect", "png", "save"]);
    assert_eq!(workflow.link_name(workflow.steps[2].from[0]), "detect.gray");
    assert_eq!(
        workflow.warnings,
        ["nothing reads `detect.color`, so its pages are not saved"]
    );
}

/// A disk without case, such as on macOS and Windows, finds `in` as `IN` too.
#[test]
fn another_spelling_of_the_input_is_still_the_input() {
    let file = json!({"version": 1, "nodes": {
        "load": load_in(),
        "save": {"type": "save_folder", "from": "load", "params": {"path": "$out"}},
    }, "inputs": {"out": {"type": "folder"}}});
    let (dir, result) = read(&file.to_string(), &[("out", "IN")]);
    let ignores_case = dir.path().join("IN").is_dir();
    assert_eq!(result.is_err(), ignores_case);
}

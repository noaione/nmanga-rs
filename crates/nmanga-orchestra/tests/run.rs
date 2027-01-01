//! Running workflows. What the nodes make of a page is compared with the commands in the tests of
//! `nmanga`.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::detect_color;
use lukisan::png::{PngFormat, PngOptions};
use nmanga_core::cancel::CancelToken;
use nmanga_orchestra::{Observer, Options, Previewer, RunError, Saved, Setup, load, run};
use serde_json::{Value, json};
use tempfile::TempDir;

const SIZE: usize = 48;

fn png(options: &PngOptions, sample: impl Fn(usize, usize, usize) -> u8) -> Vec<u8> {
    let channels = options.format.channels();
    let data: Vec<u8> = (0..SIZE * SIZE * channels)
        .map(|at| {
            let (pixel, channel) = (at / channels, at % channels);
            sample(pixel % SIZE, pixel / SIZE, channel)
        })
        .collect();
    lukisan::encode_png(data.as_slice(), SIZE, SIZE, options).unwrap()
}

/// Ink of the shade `black`, paper and a gray between.
fn gray(black: u8) -> Vec<u8> {
    png(&PngOptions::new(PngFormat::Gray), |x, y, _| match (x, y) {
        (_, ..16) => black,
        (..8, _) => 128,
        _ => 240,
    })
}

fn color() -> Vec<u8> {
    png(&PngOptions::new(PngFormat::Rgb), |x, y, channel| {
        ((x * 4 + y + channel * 90) % 256) as u8
    })
}

/// A folder with `in` holding these pages.
fn work(pages: &[(&str, Vec<u8>)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("in")).unwrap();
    for (name, data) in pages {
        fs::write(dir.path().join("in").join(name), data).unwrap();
    }
    dir
}

fn book() -> TempDir {
    work(&[
        ("p1.png", color()),
        ("p2.png", gray(14)),
        ("p3.png", gray(14)),
        ("p4.png", color()),
        ("p10.png", gray(16)),
    ])
}

fn run_with(
    dir: &TempDir,
    nodes: Value,
    threads: u32,
    force: bool,
    observer: &dyn Observer,
) -> Result<Vec<Saved>, RunError> {
    run_until(
        dir,
        nodes,
        (threads, force),
        observer,
        CancelToken::default(),
    )
}

fn run_until(
    dir: &TempDir,
    nodes: Value,
    (threads, force): (u32, bool),
    observer: &dyn Observer,
    cancel: CancelToken,
) -> Result<Vec<Saved>, RunError> {
    let file = dir.path().join("flow.json");
    fs::write(&file, json!({"version": 1, "nodes": nodes}).to_string()).unwrap();
    let workflow =
        load(&file, &[], dir.path(), &Setup::default()).unwrap_or_else(|error| panic!("{error}"));
    let options = Options {
        threads,
        force,
        cache_dir: None,
        cancel,
    };
    run(&workflow, &options, observer)
}

fn run_in(dir: &TempDir, nodes: Value) -> Result<Vec<Saved>, RunError> {
    run_with(dir, nodes, 4, false, &())
}

/// The files of a folder, with their contents.
fn files(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files: Vec<(String, Vec<u8>)> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .map(|path| {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let data = if path.is_dir() {
                Vec::new()
            } else {
                fs::read(&path).unwrap()
            };
            (name, data)
        })
        .collect();
    files.sort();
    files
}

fn names(folder: &Path) -> Vec<String> {
    files(folder).into_iter().map(|(name, _)| name).collect()
}

fn pixels(path: &Path) -> (&'static str, Vec<u8>) {
    let image = nmanga_image::codec::open(path).unwrap();
    (image.mode(), image.tobytes().unwrap())
}

fn load_in() -> Value {
    json!({"type": "load_folder", "params": {"path": "in"}})
}

fn save(from: &str, path: &str) -> Value {
    json!({"type": "save_folder", "from": from, "params": {"path": path}})
}

/// The example of the design without `infer`.
fn clean() -> Value {
    json!({
        "load": load_in(),
        "detect": detect_color("load"),
        "jpeg": {"type": "encode_jpeg", "from": "detect.color", "params": {"quality": 95}},
        "level": {"type": "autolevel", "from": "detect.gray"},
        "png": {"type": "encode_png", "from": "level"},
        "join": {"type": "join", "from": ["png", "jpeg"]},
        "optimize": {"type": "optimize", "from": "join"},
        "save": save("optimize", "out"),
    })
}

/// Only the input, the workflow and the targets are left, without temporary folders.
#[track_caller]
fn assert_nothing_new(dir: &TempDir) {
    assert_eq!(names(dir.path()), ["flow.json", "in"]);
}

#[derive(Default)]
struct Counting {
    pages: Mutex<BTreeMap<(usize, usize), usize>>,
    /// How often each node has started, and ended.
    worked: Mutex<BTreeMap<usize, (usize, usize)>>,
    pixels: Mutex<BTreeMap<usize, u64>>,
    notes: Mutex<Vec<String>>,
    /// The nodes in the order they started.
    order: Mutex<Vec<usize>>,
}

impl Observer for Counting {
    fn node_started(&self, step: usize) {
        self.order.lock().unwrap().push(step);
        self.worked.lock().unwrap().entry(step).or_default().0 += 1;
    }

    fn node_stopped(&self, step: usize, _: Duration) {
        self.worked.lock().unwrap().entry(step).or_default().1 += 1;
    }

    fn pixels_done(&self, step: usize, pixels: u64, gpu: Option<Duration>) {
        assert!(gpu.is_none());
        *self.pixels.lock().unwrap().entry(step).or_default() += pixels;
    }

    fn page_passed(&self, step: usize, output: usize) {
        let mut pages = self.pages.lock().unwrap();
        *pages.entry((step, output)).or_default() += 1;
    }

    fn note(&self, node: &str, text: &str) {
        self.notes.lock().unwrap().push(format!("{node}: {text}"));
    }
}

#[test]
fn branches_are_joined_and_the_result_does_not_depend_on_the_threads() {
    let dir = book();
    let observer = Counting::default();
    let saved = run_with(&dir, clean(), 1, false, &observer).unwrap();
    assert_eq!((saved.len(), saved[0].pages), (1, 5));
    let one = files(&dir.path().join("out"));
    let kept: Vec<&str> = one.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(kept, ["p1.jpg", "p10.png", "p2.png", "p3.png", "p4.jpg"]);
    // Leveled, so the ink is black.
    assert_eq!(pixels(&dir.path().join("out/p2.png")).1[0], 0);
    let pages: Vec<usize> = observer.pages.into_inner().unwrap().into_values().collect();
    // `detect` has two outputs.
    assert_eq!(pages, [5, 2, 3, 2, 3, 3, 5, 5, 5]);
    // Everything but `load` works on each page. `level` does twice, and once on all of them.
    let worked = observer.worked.into_inner().unwrap();
    let expected = [(1, 5), (2, 2), (3, 7), (4, 3), (5, 5), (6, 5), (7, 5)];
    assert_eq!(worked, expected.map(|(at, n)| (at, (n, n))).into());
    // `level` counts them once, and not when it looks for the black.
    let page = u64::try_from(SIZE * SIZE).unwrap();
    let pixels = observer.pixels.into_inner().unwrap();
    let expected = [(1, 5), (2, 2), (3, 3), (4, 3), (6, 5)];
    assert_eq!(pixels, expected.map(|(at, n)| (at, n * page)).into());
    let notes = observer.notes.into_inner().unwrap().join("\n");
    assert!(
        notes.contains("level: most pages have a black of 14"),
        "{notes}"
    );

    fs::remove_dir_all(dir.path().join("out")).unwrap();
    run_with(&dir, clean(), 8, false, &()).unwrap();
    assert!(files(&dir.path().join("out")) == one);
}

#[test]
fn shiftname_numbers_the_pages_that_reach_it() {
    let dir = work(&[
        ("p10.png", gray(10)),
        ("p2.png", gray(2)),
        ("a.b.PNG", gray(1)),
    ]);
    run_in(
        &dir,
        json!({
            "load": load_in(),
            "all": {"type": "shiftname", "from": "load"},
            "rest": {"type": "select", "from": "all", "params": {"pages": "2-3"}},
            "named": {
                "type": "shiftname",
                "from": "rest.match",
                "params": {"start": 999, "title": "A/B - v01"},
            },
            "all_out": save("all", "all"),
            "named_out": save("named", "named"),
        }),
    )
    .unwrap();
    let all = files(&dir.path().join("all"));
    let expected = [("p000.PNG", 1), ("p001.png", 2), ("p002.png", 10)];
    assert_eq!(all, expected.map(|(name, page)| (name.into(), gray(page))));
    let named = names(&dir.path().join("named"));
    assert_eq!(named.len(), 2);
    assert!(named[0].ends_with(" - v01 - p0999.png"), "{named:?}");
    assert!(named[1].ends_with(" - v01 - p1000.png"), "{named:?}");
}

#[test]
fn shiftname_gives_a_spread_all_of_its_numbers() {
    let dir = work(&[
        ("a1.png", gray(1)),
        ("a2.png", gray(2)),
        ("a3.png", gray(3)),
        ("a4.png", gray(4)),
    ]);
    // Upright pages, and then the second one is a spread.
    run_in(
        &dir,
        json!({
            "load": load_in(),
            "big": {"type": "rescale", "from": "load", "params": {
                "kernel": "box", "mode": "exact", "width": 40, "height": 60,
            }},
            "png": {"type": "encode_png", "from": "big"},
            "save": save("png", "pages"),
        }),
    )
    .unwrap();
    let pages = dir.path().join("pages");
    let wide = pages.join("a2.png");
    let image = nmanga_image::codec::open(&wide).unwrap();
    let joined = nmanga_image::spreads::join(&[image.clone(), image], 0).unwrap();
    fs::write(&wide, nmanga_image::codec::encode_png(&joined).unwrap()).unwrap();
    fs::remove_file(pages.join("a3.png")).unwrap();

    let load = json!({"type": "load_folder", "params": {"path": "pages"}});
    for (aware, expected) in [
        (true, ["p000.png", "p001-002.png", "p003.png"]),
        (false, ["p000.png", "p001.png", "p002.png"]),
    ] {
        let out = format!("out-{aware}");
        // Once as files, and once as pixels.
        for node in ["posterize", "optimize"] {
            let out = format!("{out}-{node}");
            let params = json!({"spreads_aware": aware});
            let nodes = json!({
                "load": load,
                "before": {"type": node, "from": "load"},
                "number": {"type": "shiftname", "from": "before", "params": params},
                "png": {"type": "encode_png", "from": "number"},
                "save": save("png", &out),
            });
            run_in(&dir, nodes).unwrap();
            assert_eq!(names(&dir.path().join(&out)), expected, "{out}");
        }
    }
}

#[test]
fn autolevel_only_waits_for_the_black_of_the_book() {
    let dir = work(&[("p1.png", gray(10)), ("p2.png", gray(20))]);
    // Both are measured, then leveled, with the book looked at between that.
    for (alone, times) in [(false, 5), (true, 2)] {
        let nodes = json!({
            "load": load_in(),
            "level": {
                "type": "autolevel",
                "from": "load",
                "params": {"no_book_peak_fallback": alone},
            },
            "png": {"type": "encode_png", "from": "level"},
            "save": save("png", &format!("out-{alone}")),
        });
        let observer = Counting::default();
        run_with(&dir, nodes, 1, false, &observer).unwrap();
        let worked = observer.worked.into_inner().unwrap();
        assert_eq!(worked[&1], (times, times));
    }
}

#[test]
fn level_finds_the_gamma_for_its_black() {
    let dir = work(&[("p1.png", gray(100))]);
    let mut nodes = json!({"load": load_in()});
    for (name, gamma) in [
        ("usual", None),
        ("auto", Some(json!("Auto"))),
        ("same", Some(json!(1.53))),
        ("none", Some(json!(1))),
    ] {
        let mut params = json!({"black": 60});
        if let Some(gamma) = gamma {
            params["gamma"] = gamma;
        }
        let png = format!("{name}-png");
        nodes[name] = json!({"type": "level", "from": "load", "params": params});
        nodes[&png] = json!({"type": "encode_png", "from": name});
        nodes[format!("{name}-save")] = save(&png, name);
    }
    run_with(&dir, nodes, 1, false, &Counting::default()).unwrap();
    let [usual, auto, same, none] =
        ["usual", "auto", "same", "none"].map(|out| pixels(&dir.path().join(out).join("p1.png")));
    assert_eq!(usual, auto);
    assert_eq!(usual, same);
    assert_ne!(usual, none);
}

#[test]
fn posterize_finds_the_bits_of_each_page() {
    let shades = |many: usize| {
        png(&PngOptions::new(PngFormat::Gray), move |x, _, _| {
            u8::try_from(x % many * 5).unwrap()
        })
    };
    let dir = work(&[
        ("p1.png", shades(2)),
        ("p2.png", shades(4)),
        ("p3.png", shades(16)),
        ("p4.png", shades(17)),
    ]);
    let nodes = |bits: Value, out: &str| {
        json!({
            "load": load_in(),
            "small": {"type": "posterize", "from": "load", "params": {"bits": bits}},
            "png": {"type": "encode_png", "from": "small"},
            "save": save("png", out),
        })
    };
    let observer = Counting::default();
    run_with(&dir, nodes(json!("Auto"), "auto"), 2, false, &observer).unwrap();
    let notes = observer.notes.into_inner().unwrap();
    assert_eq!(
        notes,
        ["small: kept 1 page with too many shades for 4 bits"]
    );
    for (name, bits) in [("p1.png", 1), ("p2.png", 2), ("p3.png", 4)] {
        let out = format!("fixed{bits}");
        run_in(&dir, nodes(json!(bits), &out)).unwrap();
        let [auto, fixed] = ["auto", &out].map(|out| pixels(&dir.path().join(out).join(name)));
        assert!(auto == fixed, "{name}");
    }
    let [kept, source] = ["auto", "in"].map(|out| pixels(&dir.path().join(out).join("p4.png")));
    assert!(kept == source);
}

#[test]
fn posterize_banding_check_skips_gradients_and_keeps_flat_pages() {
    let gradient = lukisan::encode_png(
        (0..256 * 256)
            .map(|i| (i % 256) as u8)
            .collect::<Vec<_>>()
            .as_slice(),
        256,
        256,
        &PngOptions::new(PngFormat::Gray),
    )
    .unwrap();
    let flat = png(&PngOptions::new(PngFormat::Gray), |x, _, _| {
        [0, 80, 170, 255][x % 4]
    });
    let dir = work(&[("p1.png", flat), ("p2.png", gradient)]);
    let observer = Counting::default();
    run_with(
        &dir,
        json!({
            "load": load_in(),
            "small": {
                "type": "posterize",
                "from": "load",
                "params": {"bits": "auto", "check_banding": true},
            },
            "png": {"type": "encode_png", "from": "small"},
            "save": save("png", "out"),
        }),
        2,
        false,
        &observer,
    )
    .unwrap();
    let notes = observer.notes.into_inner().unwrap();
    assert_eq!(
        notes,
        ["small: kept 1 page that would band or look too different"]
    );
    let [kept, source] = ["out", "in"].map(|out| pixels(&dir.path().join(out).join("p2.png")));
    assert_eq!(kept, source);
}

#[test]
fn pages_keep_their_name_and_come_in_natural_order() {
    let dir = work(&[
        ("p10.png", gray(10)),
        ("p2.png", gray(2)),
        ("a.b.PNG", gray(1)),
    ]);
    // The second page is `p2` and not `p10`.
    run_in(
        &dir,
        json!({
            "load": load_in(),
            "second": {"type": "select", "from": "load", "params": {"pages": "2,7"}},
            "match": save("second.match", "match"),
            "rest": save("second.rest", "rest"),
        }),
    )
    .unwrap();
    assert_eq!(names(&dir.path().join("match")), ["p2.png"]);
    assert_eq!(names(&dir.path().join("rest")), ["a.b.PNG", "p10.png"]);
    // A page that was not changed is its file.
    assert_eq!(fs::read(dir.path().join("match/p2.png")).unwrap(), gray(2));
    let modified = |path: &str| {
        fs::metadata(dir.path().join(path))
            .unwrap()
            .modified()
            .unwrap()
    };
    assert_eq!(modified("match/p2.png"), modified("in/p2.png"));

    run_in(
        &dir,
        json!({
            "load": load_in(),
            "jpeg": {"type": "encode_jpeg", "from": "load"},
            "save": save("jpeg", "jpeg"),
        }),
    )
    .unwrap();
    assert_eq!(
        names(&dir.path().join("jpeg")),
        ["a.b.jpg", "p10.jpg", "p2.jpg"]
    );
}

#[test]
fn select_by_format_and_size() {
    let small = {
        let options = PngOptions::new(PngFormat::Gray);
        lukisan::encode_png([0u8; 6].as_slice(), 3, 2, &options).unwrap()
    };
    let dir = work(&[("p1.png", gray(0)), ("p2.png", small)]);
    for (params, matched) in [
        (json!({"min_width": 4}), &["p1.png"][..]),
        (json!({"max_width": 3, "min_height": 2}), &["p2.png"]),
        (json!({"max_height": 1}), &[]),
        (json!({"format": "PNG"}), &["p1.png", "p2.png"]),
        (json!({"format": "jpeg"}), &[]),
    ] {
        run_with(
            &dir,
            json!({
                "load": load_in(),
                "select": {"type": "select", "from": "load", "params": params},
                "save": save("select.match", "out"),
            }),
            2,
            true,
            &(),
        )
        .unwrap();
        // Nothing matched makes no folder.
        let out = dir.path().join("out");
        let found = if out.exists() {
            names(&out)
        } else {
            Vec::new()
        };
        assert_eq!(found, matched, "{params}");
        let _ = fs::remove_dir_all(out);
    }
}

#[test]
fn pages_wait_without_loss() {
    let deep = PngOptions::new(PngFormat::Gray).with_bit_depth(16);
    let samples: Vec<u16> = (0..SIZE * SIZE)
        .map(|at| if at < SIZE * SIZE / 3 { 15 } else { 240 } * 257)
        .collect();
    let mut palette = PngOptions::new(PngFormat::Indexed).with_bit_depth(1);
    palette.palette = Some(vec![15, 15, 15, 240, 240, 240]);
    let indices: Vec<u8> = (0..SIZE * SIZE).map(|at| u8::from(at % 3 != 0)).collect();
    let mut tagged = PngOptions::new(PngFormat::Rgb);
    tagged.icc_profile = Some(b"a profile that goes along".to_vec());
    let two_shades = |x: usize, _, _| if x < 20 { 15 } else { 240 };
    let dir = work(&[
        (
            "deep.png",
            lukisan::encode_png(samples.as_slice(), SIZE, SIZE, &deep).unwrap(),
        ),
        (
            "palette.png",
            lukisan::encode_png(indices.as_slice(), SIZE, SIZE, &palette).unwrap(),
        ),
        ("tagged.png", png(&tagged, two_shades)),
    ]);
    let level =
        |from| json!({"type": "autolevel", "from": from, "params": {"keep_colorspace": true}});
    // The first one levels the pages. The others find nothing to level, and only make them wait.
    run_in(
        &dir,
        json!({
            "load": load_in(),
            "level": level("load"),
            "png": {"type": "encode_png", "from": "level"},
            "direct": save("png", "direct"),
            "second": level("level"),
            "third": level("second"),
            "after": {"type": "encode_png", "from": "third"},
            "waited": save("after", "waited"),
        }),
    )
    .unwrap();
    let direct = files(&dir.path().join("direct"));
    assert!(files(&dir.path().join("waited")) == direct);
    let kept = |name: &str| fs::read(dir.path().join("waited").join(name)).unwrap();
    // The depth and the color type in the header.
    assert_eq!(kept("deep.png")[24..26], [16, 0]);
    assert_eq!(kept("palette.png")[25], 3);
    assert!(kept("tagged.png").windows(4).any(|chunk| chunk == b"iCCP"));
}

#[test]
fn what_others_wait_for_comes_before_slow_branches() {
    let dir = book();
    let nodes = json!({
        "load": load_in(),
        "detect": detect_color("load"),
        // All color pages have to be here before one goes on.
        "names": {"type": "shiftname", "from": "detect.color"},
        "jpeg": {"type": "encode_jpeg", "from": "names"},
        "colors": save("jpeg", "colors"),
        "bits": {"type": "posterize", "from": "detect.gray", "params": {"bits": 4}},
        "png": {"type": "encode_png", "from": "bits"},
        "grays": save("png", "grays"),
    });
    let mut one = None;
    for threads in [1, 4] {
        let observer = Counting::default();
        run_with(&dir, nodes.clone(), threads, true, &observer).unwrap();
        let file = dir.path().join("flow.json");
        let workflow = load(&file, &[], dir.path(), &Setup::default()).unwrap();
        let order = observer.order.into_inner().unwrap();
        let order: Vec<&str> = order
            .iter()
            .map(|&at| workflow.steps[at].name.as_str())
            .collect();
        let first = |name| order.iter().position(|&other| other == name).unwrap();
        let last = |name| order.iter().rposition(|&other| other == name).unwrap();
        if threads == 1 {
            // Not only after the gray pages that came before the last color one.
            assert!(last("detect") < first("bits"), "{order:?}");
            assert!(first("jpeg") < first("bits"), "{order:?}");
        }
        let saved = ["colors", "grays"].map(|name| files(&dir.path().join(name)));
        assert_eq!(saved.each_ref().map(Vec::len), [2, 3]);
        assert!(*one.get_or_insert_with(|| saved.clone()) == saved);
    }
}

#[test]
fn a_page_that_reaches_a_join_twice_stops_the_run() {
    let dir = book();
    let error = run_in(
        &dir,
        json!({
            "load": load_in(),
            "low": {"type": "select", "from": "load", "params": {"pages": "1-3"}},
            "high": {"type": "select", "from": "load", "params": {"pages": "3-5"}},
            "join": {"type": "join", "from": ["low.match", "high.match"]},
            "save": save("join", "out"),
        }),
    )
    .err()
    .unwrap()
    .to_string();
    for part in [
        "`join`",
        "p3.png reaches it twice",
        "`load > low.match > join`",
        "`load > high.match > join`",
    ] {
        assert!(error.contains(part), "{error}");
    }
    assert_nothing_new(&dir);
}

#[test]
fn two_pages_with_one_name_stop_the_run() {
    // The names differ in case, and in an extension that the encoder takes away.
    let dir = work(&[("A.png", gray(0)), ("a.PNG.png", gray(0))]);
    fs::rename(dir.path().join("in/a.PNG.png"), dir.path().join("in/a.jpg")).unwrap();
    let error = run_in(
        &dir,
        json!({
            "load": load_in(),
            "png": {"type": "encode_png", "from": "load"},
            "save": save("png", "out"),
        }),
    )
    .err()
    .unwrap()
    .to_string();
    for part in ["two pages would both be saved as", "A.png", "a.jpg"] {
        assert!(error.contains(part), "{error}");
    }
    assert_nothing_new(&dir);

    // Also from two nodes that save into one folder.
    let error = run_in(
        &dir,
        json!({"load": load_in(), "one": save("load", "out"), "two": save("load", "out")}),
    );
    assert!(matches!(error, Err(RunError::SameName { .. })));
    assert_nothing_new(&dir);
}

#[test]
fn a_failed_run_leaves_targets_as_they_were() {
    let dir = book();
    fs::write(dir.path().join("in/p3.png"), "no image").unwrap();
    let mut nodes = clean();
    nodes["other"] = save("jpeg", "new/deeper");
    let run = |force| run_with(&dir, nodes.clone(), 4, force, &());
    let error = run(false).err().unwrap().to_string();
    assert!(
        error.contains("`detect`: cannot process") && error.contains("p3.png"),
        "{error}"
    );
    assert_nothing_new(&dir);

    fs::create_dir(dir.path().join("out")).unwrap();
    fs::write(dir.path().join("out/p1.jpg"), "old").unwrap();
    fs::write(dir.path().join("out/mine.txt"), "mine").unwrap();
    let before = files(&dir.path().join("out"));
    // Refused before any page is read, so the broken one does not show.
    let full = run(false).err().unwrap();
    assert!(matches!(full, RunError::NotEmpty(_)), "{full}");
    assert!(full.to_string().contains("`save`"), "{full}");
    assert!(run(true).is_err());
    assert_eq!(names(dir.path()), ["flow.json", "in", "out"]);
    assert_eq!(files(&dir.path().join("out")), before);

    // With `force` the files that the run makes are replaced, and the others stay.
    fs::write(dir.path().join("in/p3.png"), gray(14)).unwrap();
    run(true).unwrap();
    assert_eq!(
        names(&dir.path().join("out")),
        [
            "mine.txt", "p1.jpg", "p10.png", "p2.png", "p3.png", "p4.jpg"
        ]
    );
    assert_ne!(fs::read(dir.path().join("out/p1.jpg")).unwrap(), b"old");
    assert_eq!(names(&dir.path().join("new/deeper")), ["p1.jpg", "p4.jpg"]);
}

/// Runs these nodes for each folder in `in`.
fn run_recursive(dir: &TempDir, nodes: Value, force: bool) -> Result<Vec<Saved>, String> {
    let file = dir.path().join("flow.json");
    fs::write(&file, json!({"version": 1, "nodes": nodes}).to_string()).unwrap();
    let setup = Setup {
        recursive: true,
        ..Setup::default()
    };
    let workflow = load(&file, &[], dir.path(), &setup).map_err(|error| error.to_string())?;
    let options = Options {
        threads: 4,
        force,
        cache_dir: None,
        cancel: CancelToken::default(),
    };
    run(&workflow, &options, &()).map_err(|error| error.to_string())
}

#[test]
fn recursive_runs_for_each_folder() {
    // The image next to the folders is in none of them.
    let dir = work(&[("loose.png", gray(1))]);
    let input = dir.path().join("in");
    // The last one is what a stopped run can leave.
    for (folder, page) in [
        ("v1", "p1.png"),
        ("v2", "p1.png"),
        ("v10", "p2.png"),
        (".nmanga-waiting-a1B2c3.tmp", "0.png"),
    ] {
        fs::create_dir(input.join(folder)).unwrap();
        fs::write(input.join(folder).join(page), gray(14)).unwrap();
    }
    let nodes = json!({
        "load": load_in(),
        "level": {"type": "autolevel", "from": "load"},
        "png": {"type": "encode_png", "from": "level"},
        // It is in the input, but not one of the folders to run for.
        "save": save("png", "in/out"),
        "pack": {"type": "save_archive", "from": "png", "params": {"path": "packed", "name": "book"}},
    });
    for force in [false, true] {
        let saved = run_recursive(&dir, nodes.clone(), force).unwrap();
        assert_eq!(saved.len(), 6);
        let out = input.join("out");
        assert_eq!(names(&out), ["v1", "v10", "v2"]);
        assert_eq!(names(&out.join("v1")), ["p1.png"]);
        assert_eq!(names(&out.join("v10")), ["p2.png"]);
        assert_eq!(names(&dir.path().join("packed/v2")), ["book.cbz"]);
    }
    // Only the one that is not there yet.
    let page = input.join("out/v1/p1.png");
    fs::write(&page, "mine").unwrap();
    for folder in [input.join("out/v10"), dir.path().join("packed/v10")] {
        fs::remove_dir_all(folder).unwrap();
    }
    let saved = run_recursive(&dir, nodes.clone(), false).unwrap();
    assert_eq!(saved.len(), 2);
    assert_eq!(names(&input.join("out")), ["v1", "v10", "v2"]);
    assert_eq!(fs::read(&page).unwrap(), b"mine");
    assert!(
        run_recursive(&dir, nodes.clone(), false)
            .unwrap()
            .is_empty()
    );

    // Without its archive it cannot be told whether that one is done.
    fs::remove_file(dir.path().join("packed/v2/book.cbz")).unwrap();
    let error = run_recursive(&dir, nodes, false).unwrap_err();
    assert!(error.contains("already has files"), "{error}");
}

#[test]
fn recursive_needs_one_folder_with_folders() {
    let dir = work(&[("p1.png", gray(1))]);
    let nodes = json!({"load": load_in(), "save": save("load", "out")});
    let error = run_recursive(&dir, nodes.clone(), false).unwrap_err();
    assert!(
        error.contains("there are no folders with images"),
        "{error}"
    );

    fs::create_dir(dir.path().join("in/v1")).unwrap();
    let error = run_recursive(&dir, nodes.clone(), false).unwrap_err();
    assert!(
        error.contains("there are no folders with images"),
        "{error}"
    );

    fs::write(dir.path().join("in/v1/p1.png"), gray(14)).unwrap();
    let mut two = nodes.clone();
    two["other"] = load_in();
    let error = run_recursive(&dir, two, false).unwrap_err();
    assert!(error.contains("needs one `load_folder`"), "{error}");

    let mut same = nodes;
    same["save"] = save("load", "in");
    let error = run_recursive(&dir, same, true).unwrap_err();
    assert!(
        error.contains("into the folder that `load` reads"),
        "{error}"
    );
}

#[test]
fn recursive_runs_for_each_archive() {
    let dir = book();
    // An archive to load, with 5 pages.
    let pack = json!({
        "load": load_in(),
        "save": {"type": "save_archive", "from": "load", "params": {"path": "made", "name": "a"}},
    });
    let archive = run_in(&dir, pack).unwrap().remove(0).path;
    let input = dir.path().join("many");
    fs::create_dir_all(input.join("v1")).unwrap();
    fs::create_dir(input.join("empty")).unwrap();
    fs::write(input.join("v1/p7.png"), gray(14)).unwrap();
    for name in ["v2.cbz", "v3.zip", "v4.epub", "v5.pdf"] {
        fs::copy(&archive, input.join(name)).unwrap();
    }
    let nodes = json!({
        "load": {"type": "load_folder", "params": {"path": "many"}},
        "save": save("load", "out"),
    });
    let file = dir.path().join("flow.json");
    fs::write(&file, json!({"version": 1, "nodes": nodes}).to_string()).unwrap();
    let setup = Setup {
        recursive: true,
        ..Setup::default()
    };
    let workflow = load(&file, &[], dir.path(), &setup).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(workflow.volumes(), ["v1", "v2.cbz"]);
    let options = Options {
        threads: 1,
        force: false,
        cache_dir: None,
        cancel: CancelToken::default(),
    };
    let mut previewer = Previewer::default();
    let pages = [0, 1].map(|volume| {
        let preview = previewer.show(&workflow, volume, 0, &options, &());
        preview.unwrap_or_else(|error| panic!("{error}")).pages
    });
    assert_eq!(pages, [1, 5]);

    let saved = run_recursive(&dir, nodes.clone(), false).unwrap();
    assert_eq!(saved.len(), 2);
    let out = dir.path().join("out");
    assert_eq!(names(&out), ["v1", "v2"]);
    assert_eq!(names(&out.join("v1")), ["p7.png"]);
    assert_eq!(names(&out.join("v2")).len(), 5);

    // Both would be saved to the same folder.
    fs::copy(&archive, input.join("v1.cbz")).unwrap();
    let error = run_recursive(&dir, nodes, true).unwrap_err();
    assert!(
        error.contains("v1 and v1.cbz would both save to"),
        "{error}"
    );
}

/// Looks at what is next to the target when a page has left `level`, so all of them have waited.
struct Beside<'a>(&'a TempDir, Mutex<Vec<String>>);

impl Observer for Beside<'_> {
    fn page_passed(&self, step: usize, _: usize) {
        if step == 1 {
            *self.1.lock().unwrap() = names(self.0.path());
        }
    }
}

#[test]
fn pages_wait_next_to_the_target() {
    let dir = book();
    let beside = Beside(&dir, Mutex::default());
    let nodes = json!({
        "load": load_in(),
        "level": {"type": "autolevel", "from": "load"},
        "png": {"type": "encode_png", "from": "level"},
        "save": save("png", "out"),
    });
    run_with(&dir, nodes, 1, false, &beside).unwrap();
    let seen = beside.1.into_inner().unwrap();
    let waiting = |name: &&String| name.starts_with(".nmanga-waiting-");
    assert_eq!(seen.iter().filter(waiting).count(), 1, "{seen:?}");
    assert_eq!(names(dir.path()), ["flow.json", "in", "out"]);
}

/// Cancels after some pages, counted over all nodes.
struct Cancel {
    after: usize,
    pages: AtomicUsize,
    cancel: CancelToken,
}

impl Observer for Cancel {
    fn page_passed(&self, _: usize, _: usize) {
        if self.pages.fetch_add(1, Ordering::SeqCst) + 1 == self.after {
            self.cancel.cancel();
        }
    }
}

#[test]
fn a_cancelled_run_saves_nothing() {
    let dir = book();
    // 5 pages are loaded before anything else, and `save` takes the last one just before the pages are
    // moved.
    for after in [5, 6, 20, 33] {
        let observer = Cancel {
            after,
            pages: AtomicUsize::new(0),
            cancel: CancelToken::default(),
        };
        let result = run_until(
            &dir,
            clean(),
            (1, false),
            &observer,
            observer.cancel.clone(),
        );
        assert!(matches!(result, Err(RunError::Cancelled(_))), "{after}");
        assert_eq!(observer.pages.into_inner(), after);
        assert_nothing_new(&dir);
    }
}

/// Something that goes wrong in a worker.
struct Broken;

impl Observer for Broken {
    fn page_passed(&self, step: usize, _: usize) {
        assert!(step == 0, "the page is upside down");
    }
}

#[test]
fn a_crash_of_a_worker_keeps_what_it_says() {
    let dir = book();
    let run = || run_with(&dir, clean(), 4, false, &Broken);
    let panic = catch_unwind(AssertUnwindSafe(run)).err().unwrap();
    let said = panic.downcast_ref::<&str>();
    assert_eq!(said, Some(&"the page is upside down"));
    assert_nothing_new(&dir);
}

#[test]
fn a_build_without_a_gpu_says_so_before_reading() {
    if cfg!(feature = "pgrt") {
        return;
    }
    let dir = work(&[("p1.png", b"no image".to_vec())]);
    fs::write(dir.path().join("model.ummodel"), "no package").unwrap();
    let error = run_in(
        &dir,
        json!({
            "load": load_in(),
            "denoise": {"type": "infer", "from": "load", "params": {"model": "model.ummodel"}},
        }),
    );
    assert!(matches!(error, Err(RunError::NoInference { .. })));
}

/// A page is changed as in a run, and only looked at.
#[test]
fn a_preview_is_what_a_run_makes() {
    let dir = book();
    let file = dir.path().join("flow.json");
    fs::write(&file, json!({"version": 1, "nodes": clean()}).to_string()).unwrap();
    let workflow = load(&file, &[], dir.path(), &Setup::default());
    let workflow = workflow.unwrap_or_else(|error| panic!("{error}"));
    let options = Options {
        threads: 4,
        force: false,
        cache_dir: None,
        cancel: CancelToken::default(),
    };
    let mut previewer = Previewer::default();
    let mut made = Vec::new();
    // The one after the last page is the last one.
    for place in [0, 1, 4, 9] {
        let preview = previewer.show(&workflow, 0, place, &options, &());
        let preview = preview.unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(preview.pages, 5);
        let steps = preview.shown.iter().map(|shown| &shown.step);
        let steps: Vec<&str> = steps.map(|at| workflow.steps[*at].name.as_str()).collect();
        let output = preview.shown[1].output.unwrap();
        match output {
            "color" => assert_eq!(
                steps,
                ["load", "detect", "jpeg", "join", "optimize", "save"]
            ),
            _ => assert_eq!(
                steps,
                ["load", "detect", "level", "png", "join", "optimize", "save"]
            ),
        }
        let last = preview.shown.last().unwrap();
        made.push((
            last.name.clone(),
            last.after.file_size().unwrap(),
            last.after.image().unwrap(),
        ));
        assert_eq!(names(dir.path()), ["flow.json", "in"]);
    }
    assert_eq!(made[2].0, made[3].0);
    run(&workflow, &options, &()).unwrap_or_else(|error| panic!("{error}"));
    for (name, size, image) in made {
        let saved = dir.path().join("out").join(name);
        assert_eq!(fs::metadata(&saved).unwrap().len(), size);
        assert_eq!(pixels(&saved), (image.mode(), image.tobytes().unwrap()));
    }
}

/// An archive is opened once, and again when it has changed.
#[test]
fn a_preview_follows_an_archive() {
    let dir = book();
    let nodes = json!({
        "load": load_in(),
        "save": {"type": "save_archive", "from": "load", "params": {"path": "made", "name": "a"}},
    });
    let saved = run_in(&dir, nodes).unwrap();
    let archive = &saved[0].path;
    let nodes = json!({
        "load": {"type": "load_archive", "params": {"path": archive}},
        "small": {"type": "rescale", "from": "load", "params": {"kernel": "area", "mode": "width", "width": 24}},
        "png": {"type": "encode_png", "from": "small"},
        "save": save("png", "out"),
    });
    let file = dir.path().join("flow.json");
    fs::write(&file, json!({"version": 1, "nodes": nodes}).to_string()).unwrap();
    let workflow = load(&file, &[], dir.path(), &Setup::default());
    let workflow = workflow.unwrap_or_else(|error| panic!("{error}"));
    let options = Options {
        threads: 1,
        force: false,
        cache_dir: None,
        cancel: CancelToken::default(),
    };
    let mut previewer = Previewer::default();
    let preview = previewer.show(&workflow, 0, 2, &options, &()).unwrap();
    let small = &preview.shown[1];
    assert_eq!(small.before.image().unwrap().size(), (48, 48));
    assert_eq!(small.after.image().unwrap().size(), (24, 24));
    assert_eq!(small.after.file_size(), None);

    fs::remove_file(archive).unwrap();
    assert!(previewer.show(&workflow, 0, 2, &options, &()).is_err());
}

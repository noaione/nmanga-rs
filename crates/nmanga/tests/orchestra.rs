//! `orchestra`: each node makes what its command makes, and the command line around them.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::{Run, names, on};
use lukisan::png::{PngFormat, PngOptions};
use nmanga_image::codec;
use serde_json::{Value, json};
use tempfile::TempDir;

const WIDTH: usize = 64;
const HEIGHT: usize = 96;

fn png(options: &PngOptions, sample: impl Fn(usize, usize, usize) -> u8) -> Vec<u8> {
    let channels = options.format.channels();
    let data: Vec<u8> = (0..WIDTH * HEIGHT * channels)
        .map(|at| {
            let (pixel, channel) = (at / channels, at % channels);
            sample(pixel % WIDTH, pixel / WIDTH, channel)
        })
        .collect();
    lukisan::encode_png(data.as_slice(), WIDTH, HEIGHT, options).unwrap()
}

/// Ink, paper and some shades between.
fn inked(black: u8) -> impl Fn(usize, usize, usize) -> u8 {
    move |x, y, _| match y {
        ..32 => black,
        32..48 => (x * 3 + 40) as u8,
        _ => 240,
    }
}

/// Pages of every kind that the nodes treat in their own way.
fn pages(input: &Path) {
    fs::create_dir_all(input).unwrap();
    let save = |name: &str, data: Vec<u8>| fs::write(input.join(name), data).unwrap();
    let gray = PngOptions::new(PngFormat::Gray);
    save("p1.png", png(&gray, inked(14)));
    save("p2.png", png(&gray, inked(17)));
    // Nothing to level.
    save("p3.png", png(&gray, |x, _, _| if x < 20 { 0 } else { 255 }));
    let tint = |x: usize, y: usize, channel: usize| (x * 3 + y + channel * 80) as u8;
    save("p4.png", png(&PngOptions::new(PngFormat::Rgb), tint));
    // Gray, though stored in color.
    save("p5.png", png(&PngOptions::new(PngFormat::Rgba), inked(15)));
    let mut palette = PngOptions::new(PngFormat::Indexed).with_bit_depth(2);
    palette.palette = Some(vec![15, 15, 15, 128, 128, 128, 240, 240, 240]);
    save("p6.png", png(&palette, |_, y, _| (y / 32) as u8));
    let deep = PngOptions::new(PngFormat::Gray).with_bit_depth(16);
    let samples: Vec<u16> = (0..WIDTH * HEIGHT)
        .map(|at| u16::from(inked(16)(at % WIDTH, at / WIDTH, 0)) * 257)
        .collect();
    let data = lukisan::encode_png(samples.as_slice(), WIDTH, HEIGHT, &deep).unwrap();
    save("p7.png", data);
    let mut tagged = PngOptions::new(PngFormat::Rgb);
    tagged.icc_profile = Some(b"a profile that goes along".to_vec());
    save("p8.png", png(&tagged, inked(20)));
    let image = codec::open(&input.join("p1.png")).unwrap();
    save("p9.jpg", codec::encode_jpeg(&image, 90, false).unwrap());
    let image = codec::open(&input.join("p4.png")).unwrap();
    save("p10.jpg", codec::encode_jpeg(&image, 90, false).unwrap());
}

struct Work {
    home: TempDir,
    input: PathBuf,
}

impl Work {
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        let input = home.path().join("in");
        pages(&input);
        Self { home, input }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.home.path().join(name)
    }

    #[track_caller]
    fn command(&self, command: &str, paths: &[&Path], options: &str) -> Run {
        let run = on(&self.home, command, paths, options);
        assert_eq!(run.code, Some(0), "{command} {options}: {}", run.err);
        run
    }

    /// Runs a workflow that loads `in` and saves what comes out of `last` into `out`.
    #[track_caller]
    fn workflow(&self, mut nodes: Value, last: &str, out: &str, options: &str) -> PathBuf {
        nodes["load"] = json!({"type": "load_folder", "params": {"path": "in"}});
        nodes["save"] = json!({"type": "save_folder", "from": last, "params": {"path": out}});
        let file = self.path("flow.json");
        fs::write(&file, json!({"version": 1, "nodes": nodes}).to_string()).unwrap();
        self.command("orchestra", &[Path::new("run"), &file], options);
        self.path(out)
    }
}

fn pixels(path: &Path) -> (&'static str, (u32, u32), Vec<u8>) {
    let image = codec::open(path).unwrap();
    (image.mode(), image.size(), image.tobytes().unwrap())
}

/// The files have the same names and bytes, except for those in `unchanged`. The command copied
/// these, and the workflow encoded them again.
#[track_caller]
fn assert_same(command: &Path, node: &Path, unchanged: &[&str]) {
    let stems = |folder: &Path| {
        let mut files: Vec<PathBuf> = names(folder)
            .into_iter()
            .map(|name| folder.join(name))
            .collect();
        files.sort_by_key(|path| path.file_stem().unwrap().to_owned());
        files
    };
    let (ours, theirs) = (stems(node), stems(command));
    assert_eq!(ours.len(), theirs.len(), "{ours:?} {theirs:?}");
    let mut copied = Vec::new();
    for (ours, theirs) in ours.iter().zip(&theirs) {
        assert_eq!(ours.file_stem(), theirs.file_stem());
        let name = ours.file_stem().unwrap().to_str().unwrap();
        if unchanged.contains(&name) {
            assert!(pixels(ours) == pixels(theirs), "{name}");
            copied.push(name.to_owned());
        } else {
            assert_eq!(ours.file_name(), theirs.file_name());
            assert!(
                fs::read(ours).unwrap() == fs::read(theirs).unwrap(),
                "{name}"
            );
        }
    }
    assert_eq!(copied.len(), unchanged.len(), "{copied:?}");
}

/// A node with `params` between `load` and `encode_png`.
fn one(kind: &str, params: Value) -> Value {
    json!({
        "node": {"type": kind, "from": "load", "params": params},
        "png": {"type": "encode_png", "from": "node"},
    })
}

#[test]
fn autolevel_is_autolevel2() {
    let work = Work::new();
    for (at, (options, params, unchanged)) in [
        ("", json!({}), &["p3", "p4", "p10"][..]),
        (
            "-nbp",
            json!({"no_book_peak_fallback": true}),
            &["p3", "p4", "p10"],
        ),
        (
            "-kc",
            json!({"keep_colorspace": true}),
            &["p3", "p4", "p10"],
        ),
        ("--force-gray", json!({"force_gray": true}), &[]),
        (
            "--no-white -po 4 -bpt 2 -ul 40 -pmp 0.5 -ppm 0.1",
            json!({"no_white": true, "peak_offset": 4, "book_peak_tolerance": 2,
                   "upper_limit": 40, "peak_min_pct": 0.5, "peak_prominence_pct": 0.1}),
            &["p3", "p4", "p10"],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let command = work.path(&format!("command{at}"));
        let paths = [&work.input, Path::new("-o"), &command];
        work.command("autolevel2", &paths, options);
        let node = work.workflow(one("autolevel", params), "png", &format!("node{at}"), "");
        assert_same(&command, &node, unchanged);
    }
}

#[test]
fn posterize_and_rescale_are_the_commands() {
    let work = Work::new();
    for (at, (command, options, kind, params, unchanged)) in [
        ("posterize", "", "posterize", json!({}), &[][..]),
        (
            "posterize",
            "-b 2 -m even",
            "posterize",
            json!({"bits": 2, "method": "even"}),
            &[],
        ),
        (
            "rescale",
            "-k lanczos3 --mode width -w 30",
            "rescale",
            json!({"kernel": "lanczos3", "mode": "width", "width": 30}),
            &[],
        ),
        (
            "rescale",
            "-k area --mode multiply --factor 0.5",
            "rescale",
            json!({"kernel": "area", "mode": "multiply", "factor": 0.5}),
            &[],
        ),
        (
            "rescale",
            "-k bicubic -w 100 --ht 100",
            "rescale",
            json!({"kernel": "bicubic", "width": 100, "height": 100}),
            &[],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let theirs = work.path(&format!("command{at}"));
        let paths = [&work.input, Path::new("-o"), &theirs];
        work.command(command, &paths, options);
        let ours = work.workflow(one(kind, params), "png", &format!("node{at}"), "");
        assert_same(&theirs, &ours, unchanged);
    }

    // Pages that would look too different stay as they are.
    let theirs = work.path("ssim");
    let paths = [&work.input, Path::new("-o"), &theirs];
    let command = work.command("posterize", &paths, "-b 1 -ssim -smin 70");
    let mut nodes = one(
        "posterize",
        json!({"bits": 1, "use_ssimulacra2": true, "ssim_min": 70}),
    );
    nodes["load"] = json!({"type": "load_folder", "params": {"path": "in"}});
    nodes["save"] = json!({"type": "save_folder", "from": "png", "params": {"path": "node-ssim"}});
    let file = work.path("flow.json");
    fs::write(&file, json!({"version": 1, "nodes": nodes}).to_string()).unwrap();
    let node = work.command("orchestra", &[Path::new("run"), &file], "");

    let copied = |text: &str, before: &str| {
        let start = text.find(before).unwrap() + before.len();
        let count = text[start..].split(' ').next().unwrap();
        count.parse::<usize>().unwrap()
    };
    let theirs_copied = copied(&command.err, "Copied ");
    assert!((1..10).contains(&theirs_copied), "{}", command.err);
    assert_eq!(
        copied(&node.out, "`node`: kept "),
        theirs_copied,
        "{}",
        node.out
    );
    for name in names(&theirs) {
        let stem = name.split('.').next().unwrap();
        let ours = work.path("node-ssim").join(format!("{stem}.png"));
        let theirs = theirs.join(&name);
        let same = fs::read(&ours).unwrap() == fs::read(&theirs).unwrap();
        // A copy was encoded again by the workflow.
        let copy =
            fs::read(&theirs).unwrap() == fs::read(work.input.join(&name)).unwrap_or_default();
        assert!(same || (copy && pixels(&ours) == pixels(&theirs)), "{name}");
    }
}

#[test]
fn a_chain_is_the_commands_one_after_another() {
    let work = Work::new();
    let (first, second) = (work.path("first"), work.path("second"));
    work.command(
        "rescale",
        &[&work.input, Path::new("-o"), &first],
        "-k lanczos3 --mode multiply --factor 1.5",
    );
    work.command("autolevel2", &[&first, Path::new("-o"), &second], "-kc");
    let nodes = json!({
        "rescale": {"type": "rescale", "from": "load",
                    "params": {"kernel": "lanczos3", "mode": "multiply", "factor": 1.5}},
        "level": {"type": "autolevel", "from": "rescale", "params": {"keep_colorspace": true}},
        "png": {"type": "encode_png", "from": "level"},
    });
    let ours = work.workflow(nodes, "png", "node", "-t 3");
    // Those that `autolevel2` copied are the files of `rescale`.
    assert_same(&second, &ours, &[]);
}

#[test]
fn optimize_is_optimize() {
    for (options, params) in [
        ("", json!({})),
        ("-ax -l 4", json!({"aggressive": true, "level": 4})),
    ] {
        let work = Work::new();
        let theirs = work.path("command");
        pages(&theirs);
        work.command("optimize", &[&theirs], options);
        let nodes = json!({"optimize": {"type": "optimize", "from": "load", "params": params}});
        let ours = work.workflow(nodes, "optimize", "node", "");
        assert_same(&theirs, &ours, &[]);
    }
}

#[test]
fn the_encoders_are_the_commands() {
    let work = Work::new();
    for (at, (command, options, kind, params)) in [
        ("jpegify", "", "encode_jpeg", json!({})),
        (
            "jpegify",
            "-q 80 -ps",
            "encode_jpeg",
            json!({"quality": 80, "progressive_search": true}),
        ),
        // One page at once, as effort 9 varies otherwise, see the known issues.
        ("jxlify", "-e 4 -t 1", "encode_jxl", json!({"effort": 4})),
        (
            "jxlify",
            "-q 80 -e 3 -t 1",
            "encode_jxl",
            json!({"quality": 80, "effort": 3}),
        ),
        (
            "jxlify",
            "-d 0 -e 2 -t 1",
            "encode_jxl",
            json!({"distance": 0, "effort": 2}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let theirs = work.path(&format!("command{at}"));
        let paths = [&work.input, Path::new("-o"), &theirs];
        work.command(command, &paths, options);
        let nodes = json!({"encode": {"type": kind, "from": "load", "params": params}});
        let threads = if command == "jxlify" { "-t 1" } else { "" };
        let ours = work.workflow(nodes, "encode", &format!("node{at}"), threads);
        assert_same(&theirs, &ours, &[]);
    }

    let png = work.workflow(
        json!({"png": {"type": "encode_png", "from": "load"}}),
        "png",
        "png",
        "",
    );
    for name in names(&work.input) {
        let stem = name.split('.').next().unwrap();
        let ours = pixels(&png.join(format!("{stem}.png")));
        assert!(ours == pixels(&work.input.join(&name)), "{name}");
    }
}

/// An OGSOV pack that says every page that is not exactly gray is not in color.
fn model(path: &Path) {
    let mut data = b"MCLR\x01\0\0\0OGSV\x01\0\0\0".to_vec();
    data.extend(256u32.to_le_bytes());
    for _ in 0..5 {
        data.resize(data.len() + 4 * (32 * 512 + 512 + 512 * 512 + 512 + 512), 0);
        data.extend((-10f32).to_le_bytes());
    }
    data.extend(1u32.to_le_bytes());
    data.extend((1u32 << 24).to_le_bytes());
    fs::write(path, data).unwrap();
}

#[test]
fn detect_color_is_lookup_colorama() {
    let work = Work::new();
    let pack = work.path("model.mclrpack");
    model(&pack);
    for (at, (options, params)) in [
        (String::new(), json!({})),
        (
            format!("-clm {}", pack.display()),
            json!({"color_model": "model.mclrpack"}),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let theirs = work.path(&format!("command{at}"));
        let paths = [Path::new("colorama"), &work.input, Path::new("-o"), &theirs];
        work.command("lookup", &paths, &options);
        let nodes = json!({"detect": {"type": "detect_color", "from": "load", "params": params}});
        let ours = work.workflow(nodes, "detect.color", &format!("node{at}"), "");
        let found = if ours.exists() {
            names(&ours)
        } else {
            Vec::new()
        };
        let expected = if theirs.exists() {
            names(&theirs)
        } else {
            Vec::new()
        };
        assert_eq!(found, expected, "{options}");
    }
}

#[test]
fn the_command_line() {
    let work = Work::new();
    let file = work.path("flow.json");
    let flow = json!({
        "version": 1,
        "name": "small",
        "inputs": {"folder": {"type": "folder"}, "output": {"type": "folder"}},
        "nodes": {
            "load": {"type": "load_folder", "params": {"path": "$folder"}},
            "detect": {"type": "detect_color", "from": "load"},
            "save": {"type": "save_folder", "from": "detect.gray", "params": {"path": "$output"}},
        },
    });
    fs::write(&file, flow.to_string()).unwrap();
    let orchestra =
        |verb: &str, options: &str| on(&work.home, "orchestra", &[Path::new(verb), &file], options);
    let set = "--set folder=in --set output=out";

    let valid = orchestra("validate", set);
    assert_eq!(valid.code, Some(0), "{}", valid.err);
    for part in [
        "small is fine, 3 nodes in the order they run:",
        "detect  detect_color  load         files: color, gray",
        "save    save_folder   detect.gray",
    ] {
        assert!(valid.out.contains(part), "{part}: {}", valid.out);
    }
    assert!(
        valid.err.contains("warning: nothing reads `detect.color`"),
        "{}",
        valid.err
    );
    assert!(!work.path("out").exists());

    let missing = orchestra("validate", "");
    assert_eq!(missing.code, Some(1), "{}", missing.err);
    assert!(
        missing.err.contains("`folder`, `output`"),
        "{}",
        missing.err
    );
    assert_eq!(orchestra("run", "--set folder").code, Some(2));
    assert_eq!(orchestra("run", &format!("{set} -t 0")).code, Some(2));

    let made = orchestra("run", set);
    assert_eq!(made.code, Some(0), "{}", made.err);
    assert!(
        made.err.contains("Running small: load, detect, save")
            || made.out.contains("Running small: load, detect, save"),
        "{}{}",
        made.out,
        made.err
    );
    assert!(made.out.contains("2 color, 8 gray"), "{}", made.out);
    assert!(made.err.contains("Saved 8 pages to "), "{}", made.err);
    assert_eq!(names(&work.path("out")).len(), 8);

    let again = orchestra("run", set);
    assert_eq!(again.code, Some(1), "{}", again.err);
    for part in ["`save`", "already has files", "`-f`", "Nothing was saved."] {
        assert!(again.err.contains(part), "{part}: {}", again.err);
    }
    let forced = orchestra("run", &format!("{set} -f"));
    assert_eq!(forced.code, Some(0), "{}", forced.err);
}

#[test]
fn the_examples_of_the_guide_are_valid() {
    let guide = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/orchestra.md");
    let guide = fs::read_to_string(guide).unwrap().replace("\r\n", "\n");
    let examples: Vec<&str> = guide
        .split("```json\n")
        .skip(1)
        .map(|rest| rest.split("```").next().unwrap())
        .collect();
    assert_eq!(examples.len(), 3);

    let work = Work::new();
    // The package has to be a real one where `infer` is built in.
    let model = work.path("model.ummodel");
    if cfg!(feature = "pgrt") {
        fs::write(work.path("model.safetensors"), common::checkpoint()).unwrap();
        let paths = [Path::new("to-ummodel"), &work.path("model.safetensors")];
        work.command("pgrt", &paths, "");
    } else {
        fs::write(&model, "a package").unwrap();
    }
    for (at, example) in examples.into_iter().enumerate() {
        let file = work.path(&format!("example{at}.json"));
        fs::write(&file, example).unwrap();
        let parsed: Value = serde_json::from_str(example).unwrap();
        let sets: Vec<String> = parsed["inputs"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, input)| {
                let value = match (input["type"].as_str().unwrap(), name.as_str()) {
                    ("folder", "folder") => "in",
                    ("file", _) => "model.ummodel",
                    ("text", _) => "1",
                    _ => name,
                };
                format!("--set {name}={value}")
            })
            .collect();
        let valid = work.command(
            "orchestra",
            &[Path::new("validate"), &file],
            &sets.join(" "),
        );
        assert!(valid.out.contains("is fine"), "{}", valid.out);
        assert!(!valid.err.contains("warning"), "{}", valid.err);
    }
}

//! `orchestra`: each node makes what its command makes, and the command line around them.

mod common;

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use common::{Run, color_model, in_child, names, on};
use lukisan::png::{PngFormat, PngOptions};
use nmanga::commands::releases::{Finish, release_volume};
use nmanga_core::archive::Source;
use nmanga_core::cancel::CancelToken;
use nmanga_core::naming::{BracketType, MANGA_PUBLICATION_TYPES};
use nmanga_core::number::ChapterRange;
use nmanga_core::release::{Quality, QualityMapping, Release, VolumeRelease};
use nmanga_core::times::set_file_times;
use nmanga_image::codec;
use nmanga_orchestra::{Options, Previewer, Setup, load};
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
        let mut nodes = one(kind, params);
        if kind == "posterize" {
            nodes["png"]["params"] = json!({"pack_gray": true});
        }
        let ours = work.workflow(nodes, "png", &format!("node{at}"), "");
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
    nodes["png"]["params"] = json!({"pack_gray": true});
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

#[test]
fn detect_color_is_lookup_colorama() {
    let work = Work::new();
    let pack = work.path("model.mclrpack");
    let options = format!("-clm {}", pack.display());
    for (at, color) in [true, false].into_iter().enumerate() {
        color_model(&pack, color);
        let theirs = work.path(&format!("command{at}"));
        let paths = [Path::new("colorama"), &work.input, Path::new("-o"), &theirs];
        work.command("lookup", &paths, &options);
        let nodes = json!({"detect": {
            "type": "detect_color", "from": "load", "params": {"color_model": "model.mclrpack"},
        }});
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
        assert_eq!(found, expected);
        assert_eq!(found.is_empty(), !color);
    }
}

#[test]
fn the_command_line() {
    let work = Work::new();
    let file = work.path("flow.json");
    color_model(&work.path("model.mclrpack"), true);
    let flow = json!({
        "version": 1,
        "name": "small",
        "inputs": {"folder": {"type": "folder"}, "output": {"type": "folder"}},
        "nodes": {
            "load": {"type": "load_folder", "params": {"path": "$folder"}},
            "detect": {
                "type": "detect_color", "from": "load", "params": {"color_model": "model.mclrpack"},
            },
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
    assert!(made.out.contains("Running small, "), "{}", made.out);
    assert!(
        made.out.contains("✓ detect  2 color · 8 gray"),
        "{}",
        made.out
    );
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

/// The text and Exif chunks of a PNG, without the dates.
fn tags(data: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut at = 8;
    let mut tags = Vec::new();
    while at < data.len() {
        let length = u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
        let kind = String::from_utf8_lossy(&data[at + 4..at + 8]).into_owned();
        let body = &data[at + 8..at + 8 + length];
        let keyword = body.split(|&byte| byte == 0).next().unwrap_or_default();
        // Such as `create-date`, which differs from one run to the next.
        let keyword = String::from_utf8_lossy(keyword).to_ascii_lowercase();
        let dated = keyword.contains("date") || keyword.contains("time");
        if ["tEXt", "iTXt", "zTXt", "eXIf"].contains(&kind.as_str()) && !dated {
            tags.push((kind, body.to_vec()));
        }
        at += length + 12;
    }
    tags.sort();
    tags
}

/// The comment of an archive, and the name, pixels and tags of each page.
type Packed = (
    Option<String>,
    Vec<(String, (u32, u32), Vec<u8>, Vec<(String, Vec<u8>)>)>,
);

fn packed(path: &Path) -> Packed {
    let mut source = Source::open(path).unwrap();
    let comment = source.comment().unwrap();
    let images = source.images();
    let pages = images
        .iter()
        .map(|image| {
            let data = source.read(image).unwrap();
            let pixels = codec::open_bytes(data.clone()).unwrap();
            let samples = pixels.tobytes().unwrap();
            (image.name.clone(), pixels.size(), samples, tags(&data))
        })
        .collect();
    (comment, pages)
}

#[test]
fn a_release_is_the_commands() {
    // `releases` asks its chapters in a terminal, so what it does with the answers is called here.
    if in_child("a_release_is_the_commands").is_some() {
        return;
    }
    let home = TempDir::new().unwrap();
    let (source, commands) = (home.path().join("src"), home.path().join("cmd"));
    for folder in [&source, &commands] {
        fs::create_dir(folder).unwrap();
        for page in 0..6u8 {
            let data = png(&PngOptions::new(PngFormat::Gray), inked(10 + page));
            fs::write(folder.join(format!("T - v01 - p{page:03}.png")), data).unwrap();
        }
    }
    let run = |command: &str, paths: &[&Path], options: &str| {
        let run = on(&home, command, paths, options);
        assert_eq!(run.code, Some(0), "{command} {options}: {}", run.err);
    };

    run("spreads", &[Path::new("join"), &commands], "-s 2-3 -r -g 1");
    let chapter = |number: &str, name: &str, pages: std::ops::Range<u32>| ChapterRange {
        number: number.parse().unwrap(),
        name: Some(name.to_owned()),
        pages: pages.collect(),
        is_single: false,
        volume: None,
    };
    let release = Release {
        title: "T",
        publisher: "P",
        year: 2024,
        publication: &MANGA_PUBLICATION_TYPES[0],
        ripper_credit: "nao",
        bracket_type: BracketType::Round,
        revision: Some(1),
        extra_metadata: None,
        quality: Quality::Auto,
        quality_mapping: QualityMapping::default(),
        chapter_c_prefix: false,
        chapter_separator: "x",
    };
    let chapters = [chapter("1", "One", 0..4), chapter("2", "Two", 4..6)];
    let special = HashMap::from([(0, "Cover".to_owned())]);
    let options = VolumeRelease {
        chapters: &chapters,
        special_names: &special,
        oneshot: false,
        omnibus: false,
    };
    let finish = Finish {
        optimize: false,
        tag: false,
        pack: false,
        email: "",
        threads: 2,
    };
    release_volume(&commands, &release, &options, finish).unwrap();
    run("tag", &[&commands], "-t T -y 2024 -vol 1");
    run("pack", &[&commands], "-t T -y 2024 -vol 1");

    let book = json!({"title": "T", "publisher": "P", "volumes": [{
        "number": 1, "folder": "src", "year": 2024, "spreads": [[2, 3]],
        "chapters": [
            {"number": 1, "title": "One", "start": 0},
            {"number": 2, "title": "Two", "start": 4},
        ],
        "page_names": {"Cover": [0]},
    }]});
    fs::write(home.path().join("book.json"), book.to_string()).unwrap();
    let flow = json!({"version": 1, "nodes": {
        "load": {"type": "load_folder"},
        "spreads": {"type": "join_spreads", "from": "load",
                    "params": {"reverse": true, "gap": 1}},
        "png": {"type": "encode_png", "from": "spreads"},
        "rename": {"type": "rename", "from": "png"},
        "tag": {"type": "tag", "from": "rename"},
        "pack": {"type": "save_archive", "from": "tag", "params": {"path": "out"}},
    }});
    fs::write(home.path().join("flow.json"), flow.to_string()).unwrap();
    run(
        "orchestra",
        &[Path::new("run"), &home.path().join("flow.json")],
        "--book book.json",
    );

    let title = "T v01 (2024) (Digital) (nao).cbz";
    assert_eq!(names(&home.path().join("out")), [title]);
    let (ours, theirs) = (
        packed(&home.path().join("out").join(title)),
        packed(&home.path().join(title)),
    );
    assert_eq!(ours.0, theirs.0);
    let of = |pages: &Packed| -> Vec<String> { pages.1.iter().map(|p| p.0.clone()).collect() };
    assert_eq!(of(&ours), of(&theirs));
    assert!(of(&ours)[2].contains("p002-003"), "{:?}", of(&ours));
    assert!(ours.1.iter().all(|page| !page.3.is_empty()));
    for (ours, theirs) in ours.1.iter().zip(&theirs.1) {
        assert_eq!(ours.1, theirs.1, "{}", ours.0);
        assert!(ours.2 == theirs.2, "pixels of {}", ours.0);
        assert_eq!(ours.3, theirs.3, "{}", ours.0);
    }
}

#[test]
fn volumes_and_questions_on_the_command_line() {
    let work = Work::new();
    for folder in ["v01", "v02"] {
        fs::create_dir(work.path(folder)).unwrap();
        fs::copy(
            work.input.join("p1.png"),
            work.path(folder).join("p000.png"),
        )
        .unwrap();
    }
    let book = json!({"title": "T", "publisher": "P", "volumes": [
        {"number": 1, "folder": "v01"}, {"number": 2, "folder": "v02"},
    ]});
    fs::write(work.path("book.json"), book.to_string()).unwrap();
    let flow = |nodes: Value| {
        let file = work.path("flow.json");
        fs::write(&file, json!({"version": 1, "nodes": nodes}).to_string()).unwrap();
        file
    };
    let file = flow(json!({
        "load": {"type": "load_folder"},
        "save": {"type": "save_folder", "from": "load", "params": {"path": "out"}},
    }));
    let orchestra =
        |verb: &str, options: &str| on(&work.home, "orchestra", &[Path::new(verb), &file], options);

    let valid = orchestra("validate", "--book book.json");
    assert!(
        valid.out.contains("is fine for 2 volumes"),
        "{}{}",
        valid.out,
        valid.err
    );
    assert_eq!(orchestra("run", "-vol 2").code, Some(2));
    let unknown = orchestra("run", "--book book.json -vol 9");
    assert_eq!(unknown.code, Some(1), "{}", unknown.err);
    assert!(
        unknown.err.contains("the book has no volume 9"),
        "{}",
        unknown.err
    );
    let one = orchestra("run", "--book book.json -vol 2");
    assert_eq!(one.code, Some(0), "{}", one.err);
    assert_eq!(names(&work.path("out")), ["v02"]);

    flow(json!({
        "load": {"type": "load_folder"},
        "ask": {"type": "confirm", "from": "load"},
        "save": {"type": "save_folder", "from": "ask", "params": {"path": "asked"}},
    }));
    let asked = orchestra("run", "--book book.json");
    assert_ne!(asked.code, Some(0));
    let told = format!("{}{}", asked.out, asked.err);
    for part in [
        "only asked in a terminal",
        "Nothing of volume 1 was saved.",
        "Not started: volume 2.",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert!(!work.path("asked").exists());
}

#[test]
fn the_examples_of_the_guide_are_valid() {
    let guide = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/orchestra.md");
    let guide = fs::read_to_string(guide).unwrap().replace("\r\n", "\n");
    let (books, examples): (Vec<&str>, Vec<&str>) = guide
        .split("```json\n")
        .skip(1)
        .map(|rest| rest.split("```").next().unwrap())
        .partition(|block| block.contains("\"volumes\""));
    assert_eq!((books.len(), examples.len()), (1, 6));

    let work = Work::new();
    // The book with the folders that it names.
    let book = work.path("book.json");
    fs::write(&book, books[0]).unwrap();
    for (folder, count) in [("v01", 7), ("v02-03", 2)] {
        fs::create_dir(work.path(folder)).unwrap();
        for page in 0..count {
            let page = work.path(folder).join(format!("p{page:03}.png"));
            fs::copy(work.input.join("p1.png"), page).unwrap();
        }
    }
    fs::write(work.path("in.pdf"), "").unwrap();
    // The package has to be a real one where `infer` is built in.
    fs::write(work.path("model.ummodel"), common::MODEL).unwrap();
    color_model(&work.path("model.mclrpack"), true);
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
                    ("file", "color_model") => "model.mclrpack",
                    ("file", "pdf") => "in.pdf",
                    ("file", _) => "model.ummodel",
                    ("text", _) => "1",
                    _ => name,
                };
                format!("--set {name}={value}")
            })
            .collect();
        let inputs = &parsed["inputs"];
        let needs_book = inputs.get("folder").is_none() && inputs.get("pdf").is_none();
        let mut paths = vec![Path::new("validate"), &file];
        if needs_book {
            paths.extend([Path::new("--book"), &book]);
        }
        let valid = work.command("orchestra", &paths, &sets.join(" "));
        assert!(valid.out.contains("is fine"), "{}", valid.out);
        let warned = |line: &str| line.contains("warning") && !line.contains("first time setup");
        assert!(!valid.err.lines().any(warned), "{}", valid.err);

        if needs_book {
            paths[0] = Path::new("run");
            work.command("orchestra", &paths, &sets.join(" "));
            let made = names(&work.path("output"));
            assert_eq!(made.len(), 2, "{made:?}");
            let archive = made.iter().find(|name| name.starts_with("Some Manga v01"));
            let images = Source::open(work.path("output").join(archive.unwrap()))
                .unwrap()
                .images();
            // Pages 4 and 5 are one now.
            assert_eq!(images.len(), 6);
            assert!(
                images.iter().any(|image| image.name.contains("p004-005")),
                "{images:?}"
            );
        }
    }
}

/// Looking through a large PDF takes a while, so only one that changed is opened again.
#[test]
fn a_preview_keeps_a_pdf_open() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("in.pdf");
    let write = |widths: &[u32], time| {
        let boxes: Vec<_> = widths
            .iter()
            .map(|w| format!("/MediaBox [0 0 {w} 60]"))
            .collect();
        let pages: Vec<_> = boxes.iter().map(String::as_str).collect();
        fs::write(&path, common::document("", &pages, &[])).unwrap();
        set_file_times(&path, time).unwrap();
    };
    let options = Options {
        threads: 1,
        force: false,
        cache_dir: None,
        cancel: CancelToken::default(),
    };
    let mut previewer = Previewer::default();
    // The window reads the workflow again for each page.
    let mut look = |place, params: Value| {
        let mut params = params;
        params["path"] = json!("in.pdf");
        params["max_dpi"] = json!(72);
        let nodes = json!({
            "load": {"type": "load_pdf", "params": params},
            "save": {"type": "save_folder", "from": "load", "params": {"path": "out"}},
        });
        let file = dir.path().join("flow.json");
        fs::write(&file, json!({"version": 1, "nodes": nodes}).to_string()).unwrap();
        let workflow = load(&file, &[], dir.path(), &Setup::default());
        let workflow = workflow.unwrap_or_else(|error| panic!("{error}"));
        let preview = previewer.show(&workflow, 0, place, &options, &()).unwrap();
        (
            preview.pages,
            preview.shown[0].after.image().unwrap().size().0,
        )
    };
    let first = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    write(&[40, 50], first);
    assert_eq!(look(0, json!({})), (2, 40));
    // Nothing tells that this is another file, so what is shown is still the open one.
    write(&[70, 80, 90], first);
    assert_eq!(look(1, json!({})), (2, 50));
    // Other settings open it again, and so does another time.
    assert_eq!(look(1, json!({"reverse": true})), (3, 80));
    write(&[30], first + Duration::from_secs(2));
    assert_eq!(look(1, json!({"reverse": true})), (1, 30));
}

/// The pages of a chapter come all at once, and each has to be counted.
#[cfg(feature = "epub-render")]
#[test]
fn a_novel_is_drawn_without_a_size() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    struct Count([AtomicUsize; 2]);
    impl nmanga_orchestra::Observer for Count {
        fn pages_due(&self, step: usize, pages: usize) {
            if step == 0 {
                self.0[0].fetch_add(pages, Ordering::Relaxed);
            }
        }
        fn page_passed(&self, step: usize, _: usize) {
            if step == 0 {
                self.0[1].fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    let home = TempDir::new().unwrap();
    let font = Path::new(env!("CARGO_MANIFEST_DIR")).join("../nmanga-gui/fonts/Inter.ttf");
    let style =
        "<style>@font-face { font-family: A; src: url(a.ttf) } p { font-family: A }</style>";
    let words = "<p>Some words of a novel that are long enough for a few lines.</p>".repeat(60);
    common::epub_file(
        &home.path().join("in.epub"),
        &[
            ("META-INF/container.xml", common::CONTAINER.into()),
            (
                "OEBPS/content.opf",
                common::package(&["a.xhtml"], &[], "now"),
            ),
            ("OEBPS/a.xhtml", common::xhtml(&format!("{style}{words}"))),
            ("OEBPS/a.ttf", fs::read(font).unwrap()),
        ],
    );
    let nodes = json!({
        "load": {"type": "load_epub", "params": {"path": "in.epub", "mode": "render"}},
        "save": {"type": "save_folder", "from": "load", "params": {"path": "out"}},
    });
    let file = home.path().join("flow.json");
    fs::write(&file, json!({"version": 1, "nodes": nodes}).to_string()).unwrap();
    let workflow = load(&file, &[], home.path(), &Setup::default()).unwrap();
    let options = Options {
        threads: 2,
        force: false,
        cache_dir: None,
        cancel: CancelToken::default(),
    };
    let count = Count::default();
    nmanga_orchestra::run(&workflow, &options, &count).unwrap();
    let pages = names(&home.path().join("out")).len();
    assert!(pages > 1);
    assert_eq!(count.0.map(AtomicUsize::into_inner), [pages; 2]);
}

#[test]
fn a_pdf_and_an_epub_are_what_their_commands_give() {
    let home = TempDir::new().unwrap();
    let path = |name: &str| home.path().join(name);
    let image = |red: u8| {
        let pixels = (0..60u8).flat_map(|y| (0..40u8).flat_map(move |x| [red, x * 6, y * 4]));
        let image = codec::from_pixels(pixels.collect(), (40, 60)).unwrap();
        codec::encode_jpeg(&image, 90, false).unwrap()
    };
    let text: String = image(9).iter().map(|&byte| char::from(byte)).collect();
    let about = "/Type /XObject /Subtype /Image /Width 40 /Height 60 /BitsPerComponent 8 \
                 /ColorSpace /DeviceRGB /Filter /DCTDecode";
    let resources = "/Resources <</XObject <</I 6 0 R>>>>";
    let whole = "q 40 0 0 60 0 0 cm /I Do Q";
    let pdf = common::document(
        "/MediaBox [0 0 40 60]",
        &[
            &format!("/Contents 7 0 R {resources}"),
            &format!("/Contents 8 0 R {resources}"),
            &format!("/Contents 8 0 R {resources} /TrimBox [10 10 30 50]"),
        ],
        &[
            &common::stream(about, &text),
            &common::stream("", whole),
            &common::stream("", &format!("{whole} 0 0 0 1 k 0 0 20 30 re f")),
        ],
    );
    fs::write(path("in.pdf"), &pdf).unwrap();
    let epub = |name: &str, pages: &[&str], extra: Vec<(&'static str, Vec<u8>)>| {
        let mut files = vec![
            ("META-INF/container.xml", common::CONTAINER.into()),
            ("OEBPS/content.opf", common::package(pages, &[], "now")),
            ("OEBPS/a.xhtml", common::xhtml("<img src=\"a.jpg\"/>")),
            ("OEBPS/b.xhtml", common::xhtml("<img src=\"b.jpg\"/>")),
            ("OEBPS/a.jpg", image(1)),
            ("OEBPS/b.jpg", image(2)),
        ];
        files.extend(extra);
        common::epub_file(&path(name), &files);
    };
    epub("in.epub", &["a.xhtml", "b.xhtml"], vec![]);
    epub("gone.epub", &["a.xhtml", "gone.xhtml"], vec![]);
    let tga = (
        "OEBPS/c.xhtml",
        common::xhtml("<img src=\"c.tga\"/><img src=\"a.jpg\"/>"),
    );
    epub(
        "odd.epub",
        &["a.xhtml", "c.xhtml"],
        vec![tga, ("OEBPS/c.tga", b"<svg/>".to_vec())],
    );

    let flow = |load: Value, out: &str, options: &str| {
        let nodes = json!({
            "load": load,
            "save": {"type": "save_folder", "from": "load", "params": {"path": out}},
        });
        fs::write(
            path("flow.json"),
            json!({"version": 1, "nodes": nodes}).to_string(),
        )
        .unwrap();
        let paths = [Path::new("run"), Path::new("flow.json")];
        on(&home, "orchestra", &paths, options)
    };
    let node = |kind: &str, params: Value| json!({"type": kind, "params": params});

    let mut cases = vec![
        (
            "pdf render in.pdf --no-optimize",
            node("load_pdf", json!({"path": "in.pdf"})),
        ),
        (
            "pdf render in.pdf --no-optimize -p 2-3 --max-dpi 100 --box trim --reverse --no-copy \
             --no-fix-black",
            node(
                "load_pdf",
                json!({"path": "in.pdf", "pages": "2-3", "max_dpi": 100, "box": "trim",
                       "reverse": true, "no_copy": true, "no_fix_black": true}),
            ),
        ),
        (
            "epub extract in.epub",
            node("load_epub", json!({"path": "in.epub"})),
        ),
    ];
    if cfg!(feature = "epub-render") {
        // Pages with only an image need no browser.
        zip::ZipArchive::new(fs::File::open(path("in.epub")).unwrap())
            .unwrap()
            .extract(path("book"))
            .unwrap();
        for command in [
            "epub render in.epub --default-w 40 --default-h 60",
            "epub render book --default-w 40 --default-h 60",
        ] {
            let params =
                json!({"path": "in.epub", "mode": "render", "default_w": 40, "default_h": 60});
            cases.push((command, node("load_epub", params)));
        }
    }
    for (at, (command, load)) in cases.into_iter().enumerate() {
        let (theirs, ours) = (format!("command{at}"), format!("node{at}"));
        let mut words = command.split(' ');
        let first = words.next().unwrap();
        let rest: Vec<&str> = words.collect();
        let done = on(
            &home,
            first,
            &[],
            &format!("{} -o {theirs}", rest.join(" ")),
        );
        assert_eq!(done.code, Some(0), "{command}: {}", done.err);
        let run = flow(load, &ours, "");
        assert_eq!(run.code, Some(0), "{command}: {}", run.err);
        assert!(names(&path(&ours)).len() > 1, "{command}");
        assert_same(&path(&theirs), &path(&ours), &[]);
    }

    // What is no image for nmanga is told, and what is missing stops the run.
    let odd = flow(node("load_epub", json!({"path": "odd.epub"})), "odd", "");
    assert_eq!(odd.code, Some(0), "{}", odd.err);
    assert!(odd.err.contains("i_0001.tga"), "{}", odd.err);
    assert_eq!(names(&path("odd")), ["i_0000.jpg", "i_0002.jpg"]);
    let gone = flow(node("load_epub", json!({"path": "gone.epub"})), "gone", "");
    assert_eq!(gone.code, Some(1), "{}", gone.err);
    assert!(gone.err.contains("could be read"), "{}", gone.err);
    assert!(!path("gone").exists());

    // A volume of a book can be a PDF.
    fs::write(path("broken.pdf"), "nothing").unwrap();
    let book = json!({"title": "T", "publisher": "P", "volumes": [
        {"number": 1, "folder": "in.pdf"}, {"number": 2, "folder": "broken.pdf"},
    ]});
    fs::write(path("book.json"), book.to_string()).unwrap();
    let run = flow(node("load_pdf", json!({})), "books", "--book book.json");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("Saved already: volume 1"), "{}", run.err);
    assert!(run.err.contains("broken.pdf"), "{}", run.err);
    assert_eq!(names(&path("books")), ["in"]);
}

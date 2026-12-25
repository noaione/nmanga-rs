//! Workflows that run for the volumes of a book, and the nodes for a release.

mod common;

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use common::detect_color;
use lukisan::png::{PngFormat, PngOptions};
use nmanga_core::archive::Source;
use nmanga_core::cancel::CancelToken;
use nmanga_core::config::Defaults;
use nmanga_core::naming::release_filename;
use nmanga_orchestra::{LoadError, Observer, Options, RunError, Saved, Setup, load, run};
use serde_json::{Value, json};
use tempfile::TempDir;

const WIDTH: usize = 16;
const HEIGHT: usize = 24;
const EMAIL: &str = "me@example.com";

/// A gray page with ink of the shade `ink` on its upper half.
fn gray(ink: u8) -> Vec<u8> {
    let data: Vec<u8> = (0..WIDTH * HEIGHT)
        .map(|at| if at / WIDTH < 12 { ink } else { 240 })
        .collect();
    let options = PngOptions::new(PngFormat::Gray);
    lukisan::encode_png(data.as_slice(), WIDTH, HEIGHT, &options).unwrap()
}

/// A folder for each volume, with these pages. The ink of each page differs.
fn work(volumes: &[(&str, &[&str])]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (folder, pages) in volumes {
        fs::create_dir_all(dir.path().join(folder)).unwrap();
        for (at, page) in pages.iter().enumerate() {
            let data = gray(10 + u8::try_from(at).unwrap());
            fs::write(dir.path().join(folder).join(page), data).unwrap();
        }
    }
    dir
}

/// What a run is made of.
struct Flow<'a> {
    dir: &'a TempDir,
    book: Option<String>,
    nodes: Value,
    volumes: &'a [&'a str],
    threads: u32,
    force: bool,
}

impl<'a> Flow<'a> {
    fn new(dir: &'a TempDir, book: Value, nodes: Value) -> Self {
        Self {
            dir,
            book: (!book.is_null()).then(|| book.to_string()),
            nodes,
            volumes: &[],
            threads: 4,
            force: false,
        }
    }

    fn load(&self) -> Result<nmanga_orchestra::Workflow, LoadError> {
        let file = self.dir.path().join("flow.json");
        let flow = json!({"version": 1, "nodes": self.nodes});
        fs::write(&file, flow.to_string()).unwrap();
        let book = self.book.as_ref().map(|book| {
            let path = self.dir.path().join("book.json");
            fs::write(&path, book).unwrap();
            path
        });
        let volumes: Vec<_> = self
            .volumes
            .iter()
            .map(|volume| volume.parse().unwrap())
            .collect();
        let setup = Setup {
            book: book.as_deref(),
            volumes: &volumes,
            recursive: false,
            defaults: Defaults {
                ripper_email: EMAIL.into(),
                ..Defaults::default()
            },
            year: 2031,
        };
        load(&file, &[], self.dir.path(), &setup)
    }

    #[track_caller]
    fn mistakes(&self) -> Vec<String> {
        match self.load() {
            Err(LoadError::Mistakes { mistakes, .. }) => mistakes,
            Err(other) => panic!("{other}"),
            Ok(_) => Vec::new(),
        }
    }

    #[track_caller]
    fn run_with(
        &self,
        observer: &dyn Observer,
        cancel: &CancelToken,
    ) -> Result<Vec<Saved>, RunError> {
        let workflow = self.load().unwrap_or_else(|error| panic!("{error}"));
        let options = Options {
            threads: self.threads,
            force: self.force,
            cache_dir: None,
            cancel: cancel.clone(),
        };
        run(&workflow, &options, observer)
    }

    #[track_caller]
    fn run(&self) -> Result<Vec<Saved>, RunError> {
        self.run_with(&(), &CancelToken::default())
    }
}

/// Keeps what it is told, answers `confirm`, and can cancel in one volume.
#[derive(Default)]
struct Watch {
    told: Mutex<Vec<String>>,
    answers: Mutex<Vec<bool>>,
    cancel_in: usize,
    cancel: CancelToken,
    volume: Mutex<usize>,
}

impl Watch {
    fn tell(&self, text: String) {
        self.told.lock().unwrap().push(text);
    }

    fn told(&self) -> String {
        self.told.lock().unwrap().join("\n")
    }
}

impl Observer for Watch {
    fn volume_started(&self, volume: &str, at: usize, _: usize) {
        *self.volume.lock().unwrap() = at;
        self.tell(format!("start {volume}"));
    }

    fn page_passed(&self, _: usize, _: usize) {
        if self.cancel_in != 0 && *self.volume.lock().unwrap() == self.cancel_in {
            self.cancel.cancel();
        }
    }

    fn confirm(&self, node: &str, text: &str) -> Result<bool, String> {
        self.tell(format!("{node} asks {text}"));
        Ok(self.answers.lock().unwrap().remove(0))
    }

    fn note(&self, node: &str, text: &str) {
        self.tell(format!("{node}: {text}"));
    }

    fn warning(&self, text: &str) {
        self.tell(text.to_owned());
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The comment of an archive, and its files with their contents.
fn archive(path: &Path) -> (Option<String>, Vec<(String, Vec<u8>)>) {
    let mut source = Source::open(path).unwrap();
    let comment = source.comment().unwrap();
    let images = source.images();
    let pages = images
        .iter()
        .map(|image| (image.name.clone(), source.read(image).unwrap()))
        .collect();
    (comment, pages)
}

fn load_volume() -> Value {
    json!({"type": "load_folder"})
}

fn save(from: &str, path: &str) -> Value {
    json!({"type": "save_folder", "from": from, "params": {"path": path}})
}

fn release() -> Value {
    json!({
        "load": load_volume(),
        "rename": {"type": "rename", "from": "load"},
        "save": save("rename", "out"),
    })
}

/// Three volumes of one chapter each, with two pages.
fn three() -> (TempDir, Value) {
    let pages: &[&str] = &["p000.png", "p001.png"];
    let dir = work(&[("v01", pages), ("v02", pages), ("v03", pages)]);
    let volumes: Vec<Value> = (1..=3)
        .map(|number| {
            json!({"number": number, "folder": format!("v0{number}"),
                   "chapters": [{"number": number, "start": 0}]})
        })
        .collect();
    let book = json!({"title": "T", "publisher": "P", "volumes": volumes});
    (dir, book)
}

#[test]
fn every_mistake_of_a_book_is_listed_with_its_place() {
    let dir = work(&[("v01", &[]), ("v03", &[])]);
    let book = json!({
        "title": "",
        "bracket": "angle",
        "volume": [],
        "volumes": [
            {
                "number": 1,
                "folder": "v01",
                "year": "2020",
                "publication": "paper",
                "quality": "medium",
                "revision": 0,
                "oneshot": "no",
                "colour_pages": [1],
                "chapters": [
                    {"number": 1, "start": 5},
                    {"number": 2, "start": 5, "name": "x"},
                    {"number": "1", "start": 9},
                    {"number": "one", "start": -1},
                    {"number": 3},
                ],
                "spreads": [[1, 2], [2, 3], [5, 7]],
                "page_names": {"A": [0], "B": [0]},
                "color_pages": "1",
            },
            {"number": 1, "folder": "v01"},
            {"number": [2, 1], "folder": "v03"},
            {},
            {"number": 5, "folder": "gone"},
        ],
    });
    let nodes = json!({"load": load_volume(), "x": {"type": "nope"}});
    let mistakes = Flow::new(&dir, book, nodes).mistakes();
    let expected = [
        "the book has no `volume`",
        "the book: it needs `publisher`",
        "the book: `title` takes a text, not \"\"",
        "the book: `bracket` takes `square`, `round` or `curly`, not \"angle\"",
        "volume 1 has no `colour_pages`",
        "volume 1: `oneshot` takes `true` or `false`, not \"no\"",
        "volume 1, chapter 2 has no `name`",
        "volume 1, chapter 2: it starts on page 5, which is not after page 5 of chapter 1",
        "volume 1, chapter 3: there is a chapter 1 already",
        "volume 1, chapter 4: `number` takes",
        "volume 1, chapter 4: `start` takes a page number",
        "volume 1, chapter 5: it needs `start`",
        "volume 1: page 2 is in `spreads` twice",
        "volume 1: a spread has two or more pages that follow each other, not [5, 7]",
        "volume 1: `color_pages` takes a list of page numbers, not \"1\"",
        "volume 1: page 0 has two names in `page_names`, `A` and `B`",
        "volume 1: `publication` takes a publication type",
        "volume 1: `quality` takes `auto`, `LQ` or `HQ`, not \"medium\"",
        "volume 1: `revision` takes a whole number from 1, not 0",
        "volume 1: `year` takes a year, not \"2020\"",
        "volume 2: it has the same `folder` as volume 1",
        "volume 2: it has the same `number` as volume 1",
        "volume 3: `number` takes a number such as",
        "volume 4: it needs `folder`",
        "volume 4: it needs `number`",
        "`x`",
        "gone is not a folder",
    ];
    for part in expected {
        assert!(
            mistakes.iter().any(|mistake| mistake.contains(part)),
            "{part:?} is missing: {mistakes:#?}"
        );
    }

    // Volumes with the same number would save to the same place, which is not told a second time.
    let book = json!({"title": "T", "publisher": "P", "volumes": [
        {"number": 1, "folder": "v01"},
        {"number": 1, "folder": "v03"},
    ]});
    let pack = json!({"type": "save_archive", "from": "load", "params": {"path": "out"}});
    let nodes = json!({"load": load_volume(), "pack": pack});
    assert_eq!(
        Flow::new(&dir, book, nodes).mistakes(),
        ["volume 2: it has the same `number` as volume 1"]
    );

    let error = Flow::new(&dir, book_of("v01"), release());
    let error = Flow {
        volumes: &["7"],
        ..error
    };
    let mistakes = error.mistakes();
    assert!(
        mistakes[0].contains("the book has no volume 7, it has `1`"),
        "{mistakes:#?}"
    );
    let broken = Flow {
        book: Some("{\"title\": 1, \"title\": 2}".into()),
        ..Flow::new(&dir, Value::Null, release())
    };
    let mistakes = broken.mistakes().join("\n");
    assert!(mistakes.contains("`title` is there twice"), "{mistakes}");
}

fn book_of(folder: &str) -> Value {
    json!({"title": "T", "publisher": "P", "volumes": [
        {"number": 1, "folder": folder, "chapters": [{"number": 1, "start": 0}]},
    ]})
}

#[test]
fn a_node_that_needs_the_book_is_a_mistake_without_one() {
    let dir = work(&[("in", &["p000.png"])]);
    let nodes = json!({
        "load": load_volume(),
        "all": {"type": "load_archive"},
        "rename": {"type": "rename", "from": "load"},
        "tag": {"type": "tag", "from": "load"},
        "spreads": {"type": "join_spreads", "from": "load"},
        "pack": {"type": "save_archive", "from": "load", "params": {"path": "out"}},
    });
    let mistakes = Flow::new(&dir, Value::Null, nodes).mistakes();
    assert_eq!(mistakes.len(), 6, "{mistakes:#?}");
    for mistake in &mistakes {
        assert!(mistake.contains("--book"), "{mistake}");
    }

    let nodes = json!({
        "load": {"type": "load_folder", "params": {"path": "in"}},
        "save": save("load", "out"),
    });
    let unused = Flow::new(&dir, book_of("in"), nodes).load().unwrap();
    assert!(
        unused.warnings[0].contains("no node reads anything from the book"),
        "{:?}",
        unused.warnings
    );

    // `rename` needs the chapters, and nothing else does.
    let book = json!({"title": "T", "publisher": "P",
                      "volumes": [{"number": 1, "folder": "in"}]});
    let mistakes = Flow::new(&dir, book, release()).mistakes();
    assert_eq!(mistakes, ["volume 1: `rename` needs `chapters`"]);
}

#[test]
fn names_follow_the_book() {
    let dir = work(&[
        ("v01", &["p000.png", "p001.png", "p002.png"]),
        ("v02", &["x - p000.png", "p001.png"]),
        ("os", &["p000.png"]),
    ]);
    // Written out, as `1.10` is not `1.1` here.
    let book = r#"{
        "title": "よつばと！", "publisher": "P", "volumes": [
            {"number": 1, "folder": "v01", "chapters": [
                {"number": 1.1, "title": "はじまり", "start": 0},
                {"number": 1.10, "title": "a/b", "start": 2}
            ], "page_names": {"Cover": [0]}},
            {"number": [2, 3], "folder": "v02", "quality": "HQ", "revision": 2,
             "chapters": [{"number": "3", "start": 1}]},
            {"oneshot": true, "folder": "os", "title": "Re:Zero / 0",
             "publication": "scan", "chapters": [{"number": 1, "start": 0}]}
        ]
    }"#;
    let watch = Watch::default();
    let flow = Flow {
        book: Some(book.into()),
        ..Flow::new(&dir, Value::Null, release())
    };
    flow.run_with(&watch, &watch.cancel).unwrap();
    let out = dir.path().join("out");
    let expect = |folder: &str, expected: &[&str]| {
        let mut expected: Vec<String> =
            expected.iter().map(|name| release_filename(name)).collect();
        expected.sort();
        assert_eq!(names(&out.join(folder)), expected);
    };
    expect(
        "v01",
        &[
            "よつばと！ - c001x1 (c001.1) (v01) - p000 [Cover] [dig] [はじまり] [P] [nao] {LQ}.png",
            "よつばと！ - c001x1 (c001.1) (v01) - p001 [dig] [はじまり] [P] [nao] {LQ}.png",
            "よつばと！ - c001x2 (c001.10) (v01) - p002 [dig] [a/b] [P] [nao] {LQ}.png",
        ],
    );
    expect(
        "v02",
        &[
            "よつばと！ - c003 (v02) - p001 [dig] [P] [nao] {HQ} {r2}.png",
            "x - p000.png",
        ],
    );
    expect(
        "os",
        &["Re:Zero / 0 - c001 (OShot) - p000 [c2c] [P] [nao] {LQ}.png"],
    );
    let told = watch.told();
    assert!(told.contains("1 page not in any chapter"), "{told}");
    assert!(told.contains("start volume 2-3"), "{told}");
}

#[test]
fn spreads_are_joined_and_then_named_and_sorted_by_color() {
    let dir = work(&[("v01", &["p000.png", "p001.png", "p002.png", "p003.png"])]);
    let book = |spreads: Value| {
        json!({"title": "T", "publisher": "P", "volumes": [{
            "number": 1, "folder": "v01", "chapters": [{"number": 1, "start": 0}],
            "spreads": spreads, "color_pages": [2],
        }]})
    };
    let nodes = json!({
        "load": load_volume(),
        "spreads": {"type": "join_spreads", "from": "load", "params": {"gap": 1}},
        "detect": detect_color("spreads"),
        "color": {"type": "encode_jpeg", "from": "detect.color"},
        "gray": {"type": "encode_png", "from": "detect.gray"},
        "rc": {"type": "rename", "from": "color"},
        "rg": {"type": "rename", "from": "gray"},
        "sc": save("rc", "color"),
        "sg": save("rg", "gray"),
    });
    let watch = Watch::default();
    Flow::new(&dir, book(json!([[2, 1]])), nodes.clone())
        .run_with(&watch, &watch.cancel)
        .unwrap();
    let color = dir.path().join("color/v01");
    let joined = "T - c001 (v01) - p001-002 [dig] [P] [nao] {LQ}.jpg";
    assert_eq!(names(&color), [joined]);
    assert_eq!(
        names(&dir.path().join("gray/v01")),
        [
            "T - c001 (v01) - p000 [dig] [P] [nao] {LQ}.png",
            "T - c001 (v01) - p003 [dig] [P] [nao] {LQ}.png",
        ]
    );
    let image = nmanga_image::codec::open(&color.join(joined)).unwrap();
    // Each of the two pages, and the gap on each side of the seam.
    let width = u32::try_from(2 * WIDTH + 2).unwrap();
    assert_eq!(image.size(), (width, u32::try_from(HEIGHT).unwrap()));
    assert!(watch.told().contains("took the color pages from the book"));

    let flow = Flow {
        force: true,
        ..Flow::new(&dir, book(json!([[3, 4]])), nodes)
    };
    let error = flow.run().unwrap_err().to_string();
    assert!(error.contains("there is no page 4"), "{error}");
}

#[test]
fn pages_have_numbers_whatever_they_are_called() {
    // The names of a PDF and an EPUB, plain numbers, and none at all, which are counted.
    for (pages, spread, saved) in [
        (
            ["i_0001.png", "i_0002.png", "i_0003.png"],
            [2, 3],
            "i_0002-0003.png",
        ),
        (
            ["i_0000.png", "i_0001.png", "i_0002.png"],
            [1, 2],
            "i_0001-0002.png",
        ),
        (["000.png", "001.png", "002.png"], [1, 2], "001-002.png"),
        (["a.png", "b.png", "c.png"], [2, 3], "b-003.png"),
    ] {
        let dir = work(&[("v01", &pages)]);
        let book = json!({"title": "T", "publisher": "P", "volumes": [{
            "number": 1, "folder": "v01", "chapters": [{"number": 1, "start": 0}],
            "spreads": [spread], "color_pages": [spread[1]],
        }]});
        let nodes = json!({
            "load": load_volume(),
            "spreads": {"type": "join_spreads", "from": "load"},
            "detect": detect_color("spreads"),
            "color": {"type": "encode_png", "from": "detect.color"},
            "gray": {"type": "encode_png", "from": "detect.gray"},
            "save": save("color", "color"),
            "names": {"type": "rename", "from": "color"},
            "named": save("names", "named"),
            "rest": save("gray", "gray"),
        });
        let watch = Watch::default();
        Flow::new(&dir, book, nodes)
            .run_with(&watch, &watch.cancel)
            .unwrap();
        assert_eq!(names(&dir.path().join("color/v01")), [saved]);
        assert_eq!(names(&dir.path().join("gray/v01")), [pages[0]]);
        let [first, last] = spread;
        let named = format!("T - c001 (v01) - p{first:03}-{last:03} [dig] [P] [nao] {{LQ}}.png");
        assert_eq!(names(&dir.path().join("named/v01")), [named]);
        let is_counted = watch.told().contains("no page numbers in the names");
        assert_eq!(is_counted, pages[0] == "a.png", "{}", watch.told());
    }
}

#[test]
fn a_joined_page_counts_as_both_of_its_pages() {
    let dir = work(&[("v01", &["p000.png", "p001.png"])]);
    let book = json!({"title": "T", "publisher": "P", "volumes": [
        {"number": 1, "folder": "v01", "spreads": [[0, 1]]},
    ]});
    // The second page goes both ways, which only shows while running.
    let nodes = json!({
        "load": load_volume(),
        "all": {"type": "select", "from": "load", "params": {"pages": "1-2"}},
        "last": {"type": "select", "from": "load", "params": {"pages": "2"}},
        "spreads": {"type": "join_spreads", "from": "all.match"},
        "png": {"type": "encode_png", "from": "spreads"},
        "both": {"type": "join", "from": ["png", "last.match"]},
        "save": save("both", "out"),
    });
    let text = Flow::new(&dir, book, nodes).run().unwrap_err().to_string();
    assert!(text.contains("reaches it twice"), "{text}");
    assert!(!dir.path().join("out").exists());
}

#[test]
fn a_volume_that_fails_leaves_those_before_it() {
    let (dir, book) = three();
    fs::write(dir.path().join("v02/p001.png"), "no image").unwrap();
    let nodes = json!({
        "load": load_volume(),
        "level": {"type": "level", "from": "load", "params": {"black": 20}},
        "png": {"type": "encode_png", "from": "level"},
        "save": save("png", "out"),
    });
    let error = Flow::new(&dir, book.clone(), nodes.clone())
        .run()
        .unwrap_err();
    let text = error.to_string();
    for part in [
        "volume 2 failed: `level`",
        "p001.png",
        "Saved already: volume 1. Not started: volume 3.",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!(names(&dir.path().join("out")), ["v01"]);
    assert_eq!(
        names(dir.path()),
        ["book.json", "flow.json", "out", "v01", "v02", "v03"]
    );
    // The ink of both pages is below the black.
    let image = nmanga_image::codec::open(&dir.path().join("out/v01/p001.png")).unwrap();
    assert_eq!(image.tobytes().unwrap()[0], 0);

    let flow = Flow {
        volumes: &["3"],
        ..Flow::new(&dir, book, nodes)
    };
    let saved = flow.run().unwrap();
    assert_eq!((saved.len(), saved[0].pages), (1, 2));
    assert_eq!(names(&dir.path().join("out")), ["v01", "v03"]);
}

#[test]
fn targets_of_all_volumes_are_looked_at_first() {
    let (dir, book) = three();
    let mut nodes = release();
    nodes["pack"] = json!({"type": "save_archive", "from": "rename", "params": {"path": "out"}});
    let flow = Flow::new(&dir, book, nodes);
    let saved = flow.run().unwrap();
    let packed = saved.iter().map(|saved| &saved.path);
    let packed: Vec<_> = packed.filter(|path| path.is_file()).collect();
    assert_eq!(packed.len(), 3);
    // Whether the third volume is done cannot be told now. The second one is not, and still does not start.
    fs::remove_dir_all(dir.path().join("out/v03")).unwrap();
    fs::remove_dir_all(dir.path().join("out/v02")).unwrap();
    fs::remove_file(packed[1]).unwrap();
    let error = flow.run().unwrap_err();
    assert!(matches!(error, RunError::NotEmpty(_)), "{error}");
    let error = error.to_string();
    assert!(
        error.contains("`pack`") && error.contains("exists already") && !error.contains("v01"),
        "{error}"
    );
    assert!(!dir.path().join("out/v02").exists());

    let flow = Flow {
        force: true,
        ..flow
    };
    flow.run().unwrap();
    // A folder and an archive of each.
    assert_eq!(names(&dir.path().join("out")).len(), 6);
}

#[test]
fn cancelling_in_a_volume_keeps_those_before_it() {
    let (dir, book) = three();
    let watch = Watch {
        cancel_in: 2,
        ..Watch::default()
    };
    let flow = Flow::new(&dir, book, release());
    let error = flow.run_with(&watch, &watch.cancel).unwrap_err();
    let RunError::Volume {
        saved, left, error, ..
    } = error
    else {
        panic!("{error}");
    };
    assert!(matches!(*error, RunError::Cancelled(_)), "{error}");
    assert_eq!(
        (saved, left),
        (vec!["volume 1".into()], vec!["volume 3".into()])
    );
    assert_eq!(names(&dir.path().join("out")), ["v01"]);
    assert_eq!(
        names(dir.path()),
        ["book.json", "flow.json", "out", "v01", "v02", "v03"]
    );

    // It goes on where it was, and leaves the first one as it is.
    fs::write(dir.path().join("out/v01/mine.txt"), "mine").unwrap();
    let watch = Watch::default();
    let saved = flow.run_with(&watch, &watch.cancel).unwrap();
    assert_eq!(saved.len(), 2);
    let told = watch.told();
    assert!(
        told.starts_with("Saved already, so not done again: volume 1. Use `-f`"),
        "{told}"
    );
    assert!(!told.contains("start volume 1"), "{told}");
    assert_eq!(names(&dir.path().join("out")), ["v01", "v02", "v03"]);
    assert!(dir.path().join("out/v01/mine.txt").is_file());
}

#[test]
fn confirm_waits_for_an_answer_for_each_volume() {
    let (dir, book) = three();
    let nodes = json!({
        "load": load_volume(),
        "ask": {"type": "confirm", "from": "load", "params": {"text": "Go?"}},
        "save": save("ask", "out"),
    });
    let watch = Watch {
        answers: Mutex::new(vec![true, false]),
        ..Watch::default()
    };
    let flow = Flow::new(&dir, book, nodes);
    let text = flow
        .run_with(&watch, &watch.cancel)
        .unwrap_err()
        .to_string();
    assert!(text.contains("`ask`: stopped, the answer was no"), "{text}");
    assert_eq!(names(&dir.path().join("out")), ["v01"]);
    assert_eq!(names(&dir.path().join("out/v01")), ["p000.png", "p001.png"]);
    assert_eq!(watch.told().matches("ask asks Go?").count(), 2);

    let flow = Flow {
        force: true,
        ..flow
    };
    let text = flow.run().unwrap_err().to_string();
    assert!(text.contains("there is nobody to ask"), "{text}");
}

#[test]
fn archives_are_saved_and_loaded() {
    let dir = work(&[("v01", &["p10.png", "p2.png", "p1.png"])]);
    let book = json!({"title": "T: 1/2", "publisher": "P", "volumes": [
        {"number": 1, "folder": "v01", "year": 2024, "extra": "Omnibus"},
    ]});
    let nodes = json!({
        "load": load_volume(),
        "tag": {"type": "tag", "from": "load"},
        "pack": {"type": "save_archive", "from": "tag", "params": {"path": "out"}},
    });
    let flow = Flow {
        threads: 1,
        ..Flow::new(&dir, book, nodes)
    };
    let saved = flow.run().unwrap();
    let title = "T: 1/2 v01 (2024) (Omnibus) (Digital) (nao)";
    let path = dir
        .path()
        .join("out")
        .join(release_filename(title) + ".cbz");
    assert_eq!(saved[0].path.file_name(), path.file_name());
    assert_eq!(saved[0].pages, 3);
    let (comment, pages) = archive(&path);
    assert_eq!(comment.as_deref(), Some(EMAIL));
    let order: Vec<&str> = pages.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(order, ["p1.png", "p2.png", "p10.png"]);
    let tagged = String::from_utf8_lossy(&pages[0].1);
    assert!(tagged.contains(title) && tagged.contains(EMAIL));
    // The sources are as they were.
    assert!(
        !String::from_utf8_lossy(&fs::read(dir.path().join("v01/p1.png")).unwrap()).contains(EMAIL)
    );

    let written = fs::metadata(&path).unwrap().modified().unwrap();
    assert!(flow.run().unwrap().is_empty());
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), written);
    let flow = Flow {
        force: true,
        threads: 8,
        ..flow
    };
    flow.run().unwrap();
    assert!(archive(&path) == (comment, pages.clone()));
    assert_eq!(names(&dir.path().join("out")).len(), 1);

    // The archive as the source of a volume, packed into the other formats.
    let inside = dir.path().join("vol.cbz");
    fs::copy(&path, &inside).unwrap();
    let book = json!({"title": "T", "publisher": "P", "volumes": [
        {"number": 1, "folder": "vol.cbz"},
    ]});
    let pack = |format: &str| {
        json!({"type": "save_archive", "from": "load",
               "params": {"path": "again", "format": format, "name": "n"}})
    };
    let nodes = json!({
        "load": {"type": "load_archive"},
        "cb7": pack("cb7"),
        "epub": pack("epub"),
        "folder": {"type": "save_folder", "from": "load", "params": {"path": "again"}},
    });
    let flow = Flow::new(&dir, book, nodes);
    let warnings = flow.load().unwrap().warnings;
    assert!(
        warnings.iter().any(|text| text.contains("cb7")),
        "{warnings:?}"
    );
    flow.run().unwrap();
    assert!(archive(&dir.path().join("again/n.cb7")).1 == pages);
    // Not a folder with the extension of an archive.
    assert_eq!(names(&dir.path().join("again/vol")).len(), 3);
    let epub = dir.path().join("again/n.epub");
    assert!(fs::read(epub).unwrap().starts_with(b"PK"));
}

#[test]
fn saves_that_would_overwrite_each_other_are_refused() {
    let (dir, book) = three();
    let pack = |path: &str, name: &str| json!({"type": "save_archive", "from": "load", "params": {"path": path, "name": name}});
    let nodes = json!({"load": load_volume(), "pack": pack("out", "same")});
    let mistakes = Flow::new(&dir, book.clone(), nodes).mistakes().join("\n");
    assert!(
        mistakes.contains("volume 1 and volume 2 would both save to"),
        "{mistakes}"
    );
    let nodes = json!({"load": load_volume(), "a": pack("out", "same"), "b": pack("out", "Same")});
    let flow = Flow {
        volumes: &["1"],
        ..Flow::new(&dir, book, nodes)
    };
    let mistakes = flow.mistakes().join("\n");
    assert!(
        mistakes.contains("`a` and `b` would both write"),
        "{mistakes}"
    );
}

#[test]
fn spreads_are_detected() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("in")).unwrap();
    // One drawing of slanted bands over two pages, with some grain so that it fits less than perfectly, and
    // a page that has white edges.
    let band = |x: usize, y: usize| {
        let grain = (x * 7919 + y * 104_729) % 41;
        let shade = if ((x + y * 2) / 24).is_multiple_of(2) {
            20
        } else {
            200
        };
        (shade + grain) as u8
    };
    let page = |sample: &dyn Fn(usize, usize) -> u8| {
        let data: Vec<u8> = (0..200 * 300)
            .map(|at| sample(at % 200, at / 200))
            .collect();
        let options = PngOptions::new(PngFormat::Gray);
        lukisan::encode_png(data.as_slice(), 200, 300, &options).unwrap()
    };
    let put = |name: &str, data: Vec<u8>| fs::write(dir.path().join("in").join(name), data);
    put("p1.png", page(&|x, y| band(x, y))).unwrap();
    put("p2.png", page(&|x, y| band(x + 200, y))).unwrap();
    put("p3.png", page(&|_, _| 255)).unwrap();
    let nodes = |params: Value| {
        json!({
            "load": {"type": "load_folder", "params": {"path": "in"}},
            "spreads": {"type": "join_spreads", "from": "load", "params": params},
            "png": {"type": "encode_png", "from": "spreads"},
            "save": save("png", "out"),
        })
    };
    let joined = ["p001-002.png", "p3.png"].as_slice();
    let alone = ["p1.png", "p2.png", "p3.png"].as_slice();
    let given = ["p1.png", "p002-003.png"].as_slice();
    let detected = "detected the spreads 1-2";
    for (params, note, files) in [
        (json!({"detect": true}), detected, joined),
        (
            json!({"detect": true}),
            "their scores: 1-2 seam ratio",
            joined,
        ),
        (
            json!({"detect": true, "skip": "2"}),
            "detected no spreads",
            alone,
        ),
        (json!({"detect": true, "skip": "3"}), detected, joined),
        // Without those that are given, the others are still looked at.
        (
            json!({"detect": true, "spreads": "2-3"}),
            "detected no spreads",
            given,
        ),
        (json!({"spreads": " 3-2 "}), "", given),
        (json!({"spreads": "1-2-3"}), "", &["p001-003.png"]),
        // Each of them is used.
        (
            json!({"detect": true, "max_seam_ratio": 0.1}),
            "detected no spreads",
            alone,
        ),
        (
            json!({"detect": true, "min_coverage": 100}),
            "detected no spreads",
            alone,
        ),
        (
            json!({"detect": true, "min_variation": 128}),
            "detected no spreads",
            alone,
        ),
    ] {
        let watch = Watch::default();
        let flow = Flow {
            force: true,
            ..Flow::new(&dir, Value::Null, nodes(params.clone()))
        };
        flow.run_with(&watch, &watch.cancel).unwrap();
        let told = watch.told();
        assert!(told.contains(note), "{params}: {told}");
        let mut found = names(&dir.path().join("out"));
        found.sort();
        let mut files = files.to_vec();
        files.sort();
        assert_eq!(found, files, "{params}: {told}");
        fs::remove_dir_all(dir.path().join("out")).unwrap();
    }

    // The same drawing again, with its right half first.
    put("p4.png", page(&|x, y| band(x + 200, y))).unwrap();
    put("p5.png", page(&|x, y| band(x, y))).unwrap();
    let both = "detected the spreads 1-2, 4-5";
    let told_order = "4-5 right to left, seam ratio";
    for (params, note) in [
        (json!({"detect": true}), detected),
        (
            json!({"detect": true, "reverse": true}),
            "detected the spreads 4-5",
        ),
        (json!({"detect": true, "both_orders": true}), both),
        (
            json!({"detect": true, "both_orders": true, "reverse": true}),
            told_order,
        ),
    ] {
        let watch = Watch::default();
        let flow = Flow {
            force: true,
            ..Flow::new(&dir, Value::Null, nodes(params.clone()))
        };
        flow.run_with(&watch, &watch.cancel).unwrap();
        let told = watch.told();
        assert!(told.contains(note), "{params}: {told}");
        let out = dir.path().join("out");
        if params["both_orders"] == true {
            let [one, other] =
                ["p001-002.png", "p004-005.png"].map(|name| fs::read(out.join(name)));
            assert!(one.unwrap() == other.unwrap(), "{params}");
        }
        fs::remove_dir_all(out).unwrap();
    }

    for (params, mistake) in [
        (json!({}), "`detect` or `spreads`"),
        (
            json!({"spreads": "1-3"}),
            "`spreads` has \"1-3\": the pages have to follow",
        ),
        (
            json!({"spreads": "1-2,"}),
            "`spreads` has \"\": not page numbers",
        ),
        (
            json!({"spreads": "1-2,2-3"}),
            "page 2 is in `spreads` twice",
        ),
        (json!({"detect": true, "min_segments": 13}), "from 0 to 12"),
    ] {
        let mistakes = Flow::new(&dir, Value::Null, nodes(params))
            .mistakes()
            .join("\n");
        assert!(mistakes.contains(mistake), "{mistakes}");
    }
    let flow = Flow::new(&dir, Value::Null, nodes(json!({"spreads": "5-6"})));
    let error = flow.run().unwrap_err().to_string();
    assert!(error.contains("there is no page 6"), "{error}");
}

//! `spreads`, with the tests of `tests/test_spreads.py` that are about the commands.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use common::{Run, names, on};
use nmanga_image::codec;
use tempfile::TempDir;

/// A gray page as PGM, which needs no encoder.
fn gray(width: usize, height: usize, pixel: impl Fn(usize, usize) -> u8) -> Vec<u8> {
    let mut data = format!("P5\n{width} {height}\n255\n").into_bytes();
    data.extend(
        (0..height)
            .flat_map(|y| (0..width).map(move |x| (x, y)))
            .map(|(x, y)| pixel(x, y)),
    );
    data
}

/// Pages of 3x2 pixels, each of one shade of its own.
fn work(files: &[&str]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (file, shade) in files.iter().zip((10..).step_by(10)) {
        let page = gray(3, 2, |_, _| shade);
        let name = file.to_lowercase();
        let data = if name.ends_with(".jpg") || name.ends_with(".jpeg") {
            codec::encode_jpeg(&codec::open_bytes(page).unwrap(), 100, false).unwrap()
        } else {
            page
        };
        fs::write(dir.path().join(file), data).unwrap();
    }
    dir
}

/// Every file below `dir` and what is in it.
fn snapshot(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if path.is_dir() {
            files.insert(format!("{name}/"), Vec::new());
            for (inner, data) in snapshot(&path) {
                files.insert(format!("{name}/{inner}"), data);
            }
        } else {
            files.insert(name, fs::read(&path).unwrap());
        }
    }
    files
}

fn spreads(dir: &Path, command: &str, options: &str) -> Run {
    let home = TempDir::new().unwrap();
    on(&home, "spreads", &[Path::new(command), dir], options)
}

/// The first row of an image.
fn row(path: &Path) -> Vec<u8> {
    let image = codec::open(path).unwrap();
    let width = image.width() as usize * image.channels();
    image.tobytes().unwrap()[..width].to_vec()
}

#[test]
fn join_and_split() {
    let pages = ["v - p001.png", "v - p002.png", "v - p003.png"];
    let dir = work(&pages);
    let path = |name: &str| dir.path().join(name);
    let originals = snapshot(dir.path());

    let run = spreads(dir.path(), "join", "-s 2-1 -r");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("Joined 1 spread"), "{}", run.err);
    assert_eq!(names(dir.path()), ["backup", "v - p001-002.png", pages[2]]);
    assert_eq!(row(&path("v - p001-002.png")), [20, 20, 20, 10, 10, 10]);
    for page in &pages[..2] {
        assert_eq!(
            fs::read(path("backup").join(page)).unwrap(),
            originals[*page]
        );
    }

    let run = spreads(dir.path(), "split", "-r -t 2");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(names(dir.path()), ["backup", pages[0], pages[1], pages[2]]);
    assert_eq!(row(&path(pages[0])), [10, 10, 10]);
    assert_eq!(row(&path(pages[1])), [20, 20, 20]);
    assert!(path("backup/v - p001-002.png").is_file());
}

#[test]
fn jpeg_only_when_all_pages_are() {
    let dir = work(&[
        "p1000.JPG",
        "p1001.jpeg",
        "p1002.jpg",
        "p001.jpg",
        "p002.png",
    ]);
    let run = spreads(dir.path(), "join", "-s 1000-1001-1002 -s 1-2 -g 1 -q 90");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(
        names(dir.path()),
        ["backup", "p001-002.png", "p1000-1002.jpg"]
    );
    let image = codec::open(&dir.path().join("p1000-1002.jpg")).unwrap();
    // Three pages of 3 pixels, with 2 between them.
    assert_eq!(image.size(), (13, 2));
}

#[test]
fn format_and_gap_of_split() {
    let dir = work(&[]);
    fs::write(
        dir.path().join("p009-010 x.png"),
        gray(9, 2, |x, _| x as u8),
    )
    .unwrap();
    let run = spreads(dir.path(), "split", "-g 1 -f jpg");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(names(dir.path()), ["backup", "p009 x.jpg", "p010 x.jpg"]);
    for (name, width) in [("p009 x.jpg", 3), ("p010 x.jpg", 4)] {
        assert_eq!(
            codec::open(&dir.path().join(name)).unwrap().size(),
            (width, 2)
        );
    }
}

#[test]
fn split_leaves_what_is_not_two_pages() {
    let pages = ["p001.png", "p003-005.png", "p007-008-009.png", "cover.png"];
    let dir = work(&pages);
    let before = snapshot(dir.path());
    let run = spreads(dir.path(), "split", "");
    assert_eq!(run.code, Some(0), "{}", run.err);
    for said in [
        "No spreads found",
        "p003-005.png, p007-008-009.png",
        "cover.png",
    ] {
        assert!(
            (run.out.clone() + &run.err).contains(said),
            "{said}: {}",
            run.err
        );
    }
    assert_eq!(snapshot(dir.path()), before);
}

/// The files, a file in `backup/`, the command, its options and what it says.
type Refusal = (
    &'static [&'static str],
    Option<&'static str>,
    &'static str,
    &'static str,
    &'static str,
);

#[test]
fn refusals_change_nothing() {
    let cases: [Refusal; 11] = [
        (&["p001.png"], None, "join", "-s 1-2", "there is no page 2"),
        (
            &["p001.png", "p002.png", "p003.png"],
            None,
            "join",
            "-s 1-2 -s 2-3",
            "page 2 was given more than once",
        ),
        (
            &["p001.png", "v2 p001.png", "p002.png"],
            None,
            "join",
            "-s 1-2",
            "page 1 has more than one image",
        ),
        (
            &["p001.png", "p002.png", "p001-002.png"],
            None,
            "join",
            "-s 1-2",
            "p001-002.png exists already",
        ),
        (
            &["p001.png", "p002.png"],
            Some("p002.png"),
            "join",
            "-s 1-2",
            "there is a p002.png in backup already",
        ),
        // One bad spread stops the good one too.
        (
            &["p001.png", "p002.png", "p003.png"],
            None,
            "join",
            "-s 1-2 -s 3-4",
            "there is no page 4",
        ),
        (
            &["p001-002.png", "p002.png"],
            None,
            "split",
            "",
            "p002.png exists already",
        ),
        (
            &["p001-002.png", "p002-003.png"],
            None,
            "split",
            "",
            "two files would both become p002.png",
        ),
        (
            &["p001-002.png", "p001-002.pgm"],
            None,
            "split",
            "",
            "two files would both become p001.png",
        ),
        (
            &["p001-002.png"],
            Some("p001-002.png"),
            "split",
            "",
            "there is a p001-002.png in backup already",
        ),
        (
            &["p001-002.png"],
            None,
            "split",
            "-g 2",
            "a gap of 2 leaves nothing",
        ),
    ];
    for (files, backup, command, options, message) in cases {
        let dir = work(files);
        if let Some(name) = backup {
            fs::create_dir(dir.path().join("backup")).unwrap();
            fs::write(dir.path().join("backup").join(name), "kept").unwrap();
        }
        let before = snapshot(dir.path());
        let run = spreads(dir.path(), command, options);
        assert_eq!(run.code, Some(1), "{message}: {}", run.err);
        assert!(run.err.contains(message), "{message}: {}", run.err);
        assert_eq!(snapshot(dir.path()), before, "{message}");
    }

    let dir = work(&["p001.png", "p002.png", "backup"]);
    let before = snapshot(dir.path());
    let run = spreads(dir.path(), "join", "-s 1-2");
    assert!(run.err.contains("is not a folder"), "{}", run.err);
    for options in [
        "-s 1-2abc",
        "-s 1-1",
        "-s 1-3",
        "-s 1",
        "-s 1-2 -q 0",
        "-s 1-2 -q 9.5",
        "",
    ] {
        let run = spreads(dir.path(), "join", options);
        assert_eq!(run.code, Some(2), "{options}: {}", run.err);
    }
    assert_eq!(snapshot(dir.path()), before);
}

#[test]
fn an_unreadable_page_does_not_stop_the_others() {
    let dir = work(&["p001.png", "p002.png", "p003.png", "p004.png"]);
    fs::write(dir.path().join("p002.png"), "not an image").unwrap();
    let run = spreads(dir.path(), "join", "-s 1-2 -s 3-4");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("could not join 1 of 2"), "{}", run.err);
    assert_eq!(
        names(dir.path()),
        ["backup", "p001.png", "p002.png", "p003-004.png"]
    );
}

#[cfg(unix)]
#[test]
fn a_move_that_fails_is_undone() {
    use std::os::unix::fs::PermissionsExt;

    let dir = work(&["p001.png", "p002.png"]);
    let backup = dir.path().join("backup");
    fs::create_dir(&backup).unwrap();
    let before = snapshot(dir.path());
    let mode = |mode| fs::set_permissions(&backup, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o500);
    // Root may write anyway.
    let locked = fs::write(backup.join("probe"), "").is_err();
    if locked {
        let run = spreads(dir.path(), "join", "-s 1-2");
        assert_eq!(run.code, Some(1), "{}", run.err);
        assert!(run.err.contains("to backup"), "{}", run.err);
        assert_eq!(snapshot(dir.path()), before);
    }
    mode(0o700);
}

#[test]
fn detect() {
    // Slanted stripes and blobs, which only continue across the seam of their own page.
    let drawing = |x: usize, y: usize| {
        let stripe = ((x * 3 + y) / 23).is_multiple_of(2);
        let blob = ((x / 17) * 31 + (y / 29) * 7).is_multiple_of(5);
        if stripe ^ blob { 30 } else { 230 }
    };
    let dir = TempDir::new().unwrap();
    let path = |name: &str| dir.path().join(name);
    let json = |options: &str| {
        let run = spreads(dir.path(), "detect", &format!("--json {options}"));
        (run.code, run.out, run.err)
    };

    fs::write(path("p001.pgm"), gray(400, 600, drawing)).unwrap();
    let (code, out, err) = json("");
    assert_eq!((code, out.as_str()), (Some(0), "[]\n"), "{err}");

    fs::write(path("p002.pgm"), gray(400, 600, |x, y| drawing(x + 400, y))).unwrap();
    let before = snapshot(dir.path());
    assert_eq!(json("").1, "[[1, 2]]\n");

    let run = spreads(dir.path(), "detect", "-t 1");
    assert!(
        run.out
            .contains("● Detected 1 spread:\n  pages      reason")
            && run.out.contains("\n  p001-p002  "),
        "{}",
        run.out
    );
    assert!(
        run.out.contains("nmanga spreads join -s 1-2\n"),
        "{}",
        run.out
    );
    assert_eq!(snapshot(dir.path()), before);

    // Right to left, the second page is on the left.
    fs::write(path("p001.pgm"), gray(400, 600, |x, y| drawing(x + 400, y))).unwrap();
    fs::write(path("p002.pgm"), gray(400, 600, drawing)).unwrap();
    assert_eq!(json("-r").1, "[[2, 1]]\n");
    let run = spreads(dir.path(), "detect", "-r");
    assert!(run.out.contains("join -s 2-1 -r\n"), "{}", run.out);

    fs::write(path("p003.pgm"), "not an image").unwrap();
    let (code, out, err) = json("-r");
    assert_eq!((code, out.as_str()), (Some(1), "[[2, 1]]\n"), "{err}");
    assert!(err.contains("p003.pgm"), "{err}");

    fs::write(path("p002.png"), "another").unwrap();
    let (code, out, err) = json("-r");
    assert_eq!(out, "[]\n", "{code:?} {err}");
    assert!(
        err.contains("p002.pgm, p002.png") || err.contains("p002.png, p002.pgm"),
        "{err}"
    );
}

#[test]
fn detect_reads_archive_directly() {
    let drawing = |x: usize, y: usize| {
        let stripe = ((x * 3 + y) / 23).is_multiple_of(2);
        let blob = ((x / 17) * 31 + (y / 29) * 7).is_multiple_of(5);
        if stripe ^ blob { 30 } else { 230 }
    };
    let dir = TempDir::new().unwrap();
    let cbz = dir.path().join("vol.cbz");
    {
        let file = fs::File::create(&cbz).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default();
        use std::io::Write;
        for (name, shift) in [("p001.pgm", 0), ("p002.pgm", 400)] {
            zip.start_file(name, opts).unwrap();
            zip.write_all(&gray(400, 600, |x, y| drawing(x + shift, y)))
                .unwrap();
        }
        zip.finish().unwrap();
    }
    let run = spreads(&cbz, "detect", "--json");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(run.out, "[[1, 2]]\n");
}

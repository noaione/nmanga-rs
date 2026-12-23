//! `autosplit`, `manualsplit` and `merge`.

mod common;

use std::fs;
use std::path::Path;

use common::{entries, in_child, names, on, png, work};
use nmanga::commands::manualsplit::split;
use nmanga_core::chapters::PageRules;
use nmanga_core::export::{ExportFormat, Exporter};
use nmanga_core::number::ChapterRange;
use tempfile::TempDir;

fn cbz(path: &Path, pages: &[&str]) {
    let mut exporter = Exporter::new(path, ExportFormat::Cbz, 0, "").unwrap();
    for page in pages {
        exporter.add_bytes(page, &png()).unwrap();
    }
    exporter.finish().unwrap();
}

#[test]
fn autosplit_splits_every_volume() {
    let home = TempDir::new().unwrap();
    let series = TempDir::new().unwrap();
    let dir = series.path();
    cbz(
        &dir.join("T v01.cbz"),
        &["T - c001 (v01) - p000.png", "T - c002 (v01) - p001.png"],
    );
    cbz(&dir.join("T v02.cbz"), &["T - c003 (v02) - p000.png"]);

    let run = on(&home, "autosplit", &[dir], "-t T");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(names(&dir.join("v01")), ["01.001.cbz", "01.002.cbz"]);
    assert_eq!(names(&dir.join("v02")), ["02.003.cbz"]);
    for message in [
        "● Processing ",
        "● Created 01.001.cbz\n",
        "● Created 2 chapter archives in ",
        "● Created 1 chapter archive in ",
    ] {
        assert!(
            run.err.contains(message) || run.out.contains(message),
            "{message}"
        );
    }

    let again = on(&home, "autosplit", &[dir], "-t T");
    assert_eq!(again.code, Some(0), "{}", again.err);
    assert!(
        again
            .err
            .contains("● warning: skipped 2 chapters that already exist: 01.001, 01.002\n"),
        "{}",
        again.err
    );
    assert!(!again.err.contains("Created"), "{}", again.err);
}

#[test]
fn autosplit_checks_every_volume_first() {
    let home = TempDir::new().unwrap();
    let series = TempDir::new().unwrap();
    let dir = series.path();
    cbz(&dir.join("T v01.cbz"), &["T - c001 (v01) - p000.png"]);
    cbz(&dir.join("T v02.cbz"), &["cover.png"]);
    let before = names(dir);

    let run = on(&home, "autosplit", &[dir], "-t T");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("cover.png"), "{}", run.err);
    assert!(run.err.contains("Nothing was written"), "{}", run.err);
    assert_eq!(names(dir), before);

    for (path, options, message) in [
        (dir.join("T v01.cbz"), "", "--title"),
        (
            work(&["a.png"]).path().join("a.png"),
            "-t T",
            "not a folder or an archive",
        ),
    ] {
        let run = on(&home, "autosplit", &[&path], options);
        assert_eq!(run.code, Some(2), "{options}: {}", run.err);
        assert!(run.err.contains(message), "{}", run.err);
    }
}

#[test]
fn autosplit_without_a_volume_in_the_name() {
    let home = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();
    let book = work.path().join("Book.cbz");
    cbz(&book, &["T - c001 (OShot) - p000.png"]);
    let run = on(&home, "autosplit", &[&book], "-t Other -it T");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(
        run.err
            .contains("● warning: cannot read the volume from the name of "),
        "{}",
        run.err
    );
    assert_eq!(names(&work.path().join("v00")), ["00.001.cbz"]);
}

fn chapter(number: &str, pages: &[u32], is_single: bool) -> ChapterRange {
    ChapterRange {
        number: number.parse().unwrap(),
        name: None,
        pages: pages.to_vec(),
        is_single,
        volume: None,
    }
}

#[test]
fn manualsplit_with_its_answers() {
    if let Some(messages) = in_child("manualsplit_with_its_answers") {
        for message in [
            "● warning: 1 page in no chapter and left out: 000\n",
            "● warning: 1 page in more than one chapter, going to the first one listed: 003\n",
            "● warning: 1 page in a chapter but not in the source: 009\n",
            "● Nothing was written\n",
            "● Created 03.001.cbz\n",
            "● Created 2 chapter archives in ",
            "● warning: skipped 2 chapters that already exist: 03.001, 03.002\n",
        ] {
            assert!(messages.contains(message), "{messages}");
        }
        return;
    }
    let work = work(&["b/p000.png", "b/p001.png", "b/p002.png", "b/p003.png"]);
    let (book, out) = (work.path().join("b"), work.path().join("v03"));
    let chapters = [chapter("1", &[1, 3, 9], false), chapter("2", &[2], true)];
    let volume = Some("3".parse().unwrap());
    let rules = PageRules::default();
    let run = |go_on| {
        split(&book, &out, &chapters, volume, &rules, false, move || {
            Ok(go_on)
        })
    };

    run(false).unwrap();
    assert!(!out.exists());
    run(true).unwrap();
    assert_eq!(entries(&out.join("03.001.cbz")), ["p001.png", "p003.png"]);
    assert_eq!(entries(&out.join("03.002.cbz")), ["p002.png"]);
    run(true).unwrap();

    // Ranges that fit are not asked about.
    let fits = [chapter("1", &[0], true)];
    let other = work.path().join("fits");
    split(&book, &other, &fits, None, &rules, false, || {
        panic!("asked")
    })
    .unwrap();
    assert_eq!(entries(&other.join("001.cbz")).len(), 4);
}

#[test]
fn manualsplit_checks_before_it_asks() {
    let home = TempDir::new().unwrap();
    let work = work(&["book/p000.png", "empty/notes.txt"]);
    for (folder, options, code, message) in [
        ("book", "", 1, "in a terminal"),
        ("empty", "", 1, "there are no images in"),
        ("empty/notes.txt", "", 1, "nothing was written"),
        ("book", "-vol x", 2, "Invalid value for"),
        ("gone", "", 2, "Invalid value for"),
    ] {
        let run = on(&home, "manualsplit", &[&work.path().join(folder)], options);
        assert_eq!(run.code, Some(code), "{folder}: {}", run.err);
        assert!(run.err.contains(message), "{folder}: {}", run.err);
    }
    assert_eq!(names(work.path()), ["book", "empty"]);
}

#[test]
fn merge_merges_and_deletes() {
    let home = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();
    let dir = work.path();
    let (first, second) = (dir.join("a.cbz"), dir.join("b.cbz"));
    cbz(&first, &["p001.png"]);
    cbz(&second, &["p002.png"]);
    let run = on(&home, "merge", &[&first, &second], "");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(names(dir), ["a.cbz"]);
    assert_eq!(entries(&first), ["p001.png", "p002.png"]);
    assert!(run.out.contains("● Merging b.cbz\n"), "{}", run.out);
    assert!(run.err.contains("● Merged 2 archives into "), "{}", run.err);
    assert!(!run.err.contains("warning"), "{}", run.err);

    cbz(&second, &["p001.png"]);
    let out = dir.join("all");
    let run = on(
        &home,
        "merge",
        &[&first, &second],
        &format!("-o {}", out.display()),
    );
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(names(dir), ["all.cbz"]);
    assert_eq!(
        entries(&dir.join("all.cbz")),
        ["01-p001.png", "01-p002.png", "02-p001.png"]
    );
    assert!(run.err.contains("the page names clash"), "{}", run.err);
}

#[test]
fn merge_refuses_and_keeps_every_archive() {
    let home = TempDir::new().unwrap();
    let work = work(&["notes.txt", "taken.cbz"]);
    let dir = work.path();
    let (first, second) = (dir.join("a.cbz"), dir.join("b.cbz"));
    cbz(&first, &["p001.png"]);
    cbz(&second, &["p002.png"]);
    let before = (fs::read(&first).unwrap(), fs::read(&second).unwrap());
    let taken = format!("-o {}", dir.join("taken.cbz").display());
    for (paths, options, code, message) in [
        (vec![&first], "", 2, "at least two archives"),
        (vec![], "", 2, "ARCHIVE_FILES"),
        (vec![&first, &second], taken.as_str(), 1, "already exists"),
        (vec![&first, &first], "", 1, "more than once"),
        (
            vec![&first, &dir.join("notes.txt")],
            "",
            1,
            "Nothing was written",
        ),
    ] {
        let paths: Vec<&Path> = paths.into_iter().map(AsRef::as_ref).collect();
        let run = on(&home, "merge", &paths, options);
        assert_eq!(run.code, Some(code), "{options}: {}", run.err);
        assert!(run.err.contains(message), "{message}: {}", run.err);
    }
    assert_eq!(names(dir), ["a.cbz", "b.cbz", "notes.txt", "taken.cbz"]);
    assert_eq!(
        (fs::read(&first).unwrap(), fs::read(&second).unwrap()),
        before
    );
}

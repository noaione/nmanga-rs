//! `releases`, `releasesch` and `shiftname`.

mod common;

use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::Path;

use common::{entries, in_child, names, on, png, work};
use nmanga::commands::releases::{Finish, release_volume};
use nmanga_core::naming::{BracketType, MANGA_PUBLICATION_TYPES};
use nmanga_core::number::ChapterRange;
use nmanga_core::release::{Quality, QualityMapping, Release, VolumeRelease};
use tempfile::TempDir;

/// A PNG up to its pixels, so it has a size. It cannot be tagged.
fn header(height: u32) -> Vec<u8> {
    let mut data = png()[..16].to_vec();
    data.extend(100_u32.to_be_bytes());
    data.extend(height.to_be_bytes());
    data.extend(b"\x08\0\0\0\0\0\0\0\0\0\0\0\0IDAT");
    data
}

const UNTOUCHED: Finish<'_> = Finish {
    optimize: false,
    tag: false,
    pack: false,
    email: "",
    threads: 1,
};

fn holds(path: &Path, text: &str) -> bool {
    let data = fs::read(path).unwrap();
    data.windows(text.len()).any(|part| part == text.as_bytes())
}

fn year() -> i16 {
    let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(-8));
    jiff::Timestamp::now().to_zoned_datetime(zone).year()
}

#[test]
fn releasesch_renames_and_tags() {
    let home = TempDir::new().unwrap();
    let work = work(&["p000.png", "x p001-002.png"]);
    let run = on(
        &home,
        "releasesch",
        &[work.path()],
        "-t T -pub P -ch 5.5 -vol 2 -cht Hi -r 2",
    );
    assert_eq!(run.code, Some(0), "{}", run.err);
    let expected = [
        "T - c005x1 (v02) - p000 [dig] [Hi] [P] [nao] {LQ} {r2}.png",
        "T - c005x1 (v02) - p001-002 [dig] [Hi] [P] [nao] {LQ} {r2}.png",
    ];
    assert_eq!(names(work.path()), expected);
    let title = format!("T v02 ({}) (Digital) (nao) (v2)", year());
    for name in expected {
        assert!(holds(&work.path().join(name), &title), "{name}");
    }
    for message in [
        "first time setup not complete",
        "● Renamed 2 images\n",
        "● Tagged 2 images\n",
        "● Done in ",
    ] {
        assert!(run.err.contains(message), "{}", run.err);
    }
}

#[test]
fn releasesch_packs_what_pack_would() {
    let home = TempDir::new().unwrap();
    let work = work(&["c5/p000.png", "c5/p001.png"]);
    let folder = work.path().join("c5");
    let run = on(
        &home,
        "releasesch",
        &[&folder],
        "-t T -pub P -ch 5 -y 2000 -r 2 -e a@b.c --pack",
    );
    assert_eq!(run.code, Some(0), "{}", run.err);
    let archive = work.path().join("T 005 (2000) (Digital) (nao) (v2).cbz");
    let first = fs::read(&archive).unwrap();
    // The pages in it have their new names and tags.
    let mut zip = zip::ZipArchive::new(fs::File::open(&archive).unwrap()).unwrap();
    assert_eq!(zip.comment(), b"a@b.c");
    assert_eq!(entries(&archive), names(&folder));
    for name in names(&folder) {
        let mut page = Vec::new();
        zip.by_name(&name).unwrap().read_to_end(&mut page).unwrap();
        assert_eq!(page, fs::read(folder.join(name)).unwrap());
    }

    fs::remove_file(&archive).unwrap();
    let run = on(
        &home,
        "pack",
        &[&folder],
        "-t T -ch 5 -y 2000 -r 2 -e a@b.c",
    );
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(fs::read(&archive).unwrap().len(), first.len());
}

#[test]
fn releasesch_reads_the_config() {
    let home = TempDir::new().unwrap();
    let folder = if cfg!(windows) { "" } else { ".config" };
    let folder = home.path().join(folder).join("nmanga");
    fs::create_dir_all(&folder).unwrap();
    let config = r#"{"defaults": {"chapter_add_c_prefix": true, "lq_threshold": 0,
        "hq_threshold": 2, "ripper_credit": "me"}}"#;
    fs::write(folder.join("config.json"), config).unwrap();

    let work = work(&["p000.png"]);
    let run = on(
        &home,
        "releasesch",
        &[work.path()],
        "-t T -pub P -ch 5 -y 2000",
    );
    assert_eq!(run.code, Some(0), "{}", run.err);
    let name = "T - c005 (NA) - p000 [dig] [P] [me] {HQ}.png";
    assert_eq!(names(work.path()), [name]);
    assert!(holds(
        &work.path().join(name),
        "T c005 (2000) (Digital) (me)"
    ));
    assert!(!run.err.contains("first time"), "{}", run.err);
}

#[test]
fn releasesch_quality_and_tag_options() {
    let home = TempDir::new().unwrap();
    for (options, mark, deprecated) in [
        ("--no-tag", " {HQ}", false),
        ("--tag --no-tag -mq LQ", " {LQ}", false),
        ("--no-tag -hq", " {HQ}", true),
        ("--no-tag -mq LQ -hq", " {HQ}", true),
        // The last one wins.
        ("--no-tag -hq -mq LQ", " {LQ}", false),
        ("--no-tag --optimize --no-optimize", " {HQ}", false),
    ] {
        let work = TempDir::new().unwrap();
        fs::write(work.path().join("p000.png"), header(2000)).unwrap();
        let options = format!("-t T -pub P -ch 5 {options}");
        let run = on(&home, "releasesch", &[work.path()], &options);
        assert_eq!(run.code, Some(0), "{options}: {}", run.err);
        let name = format!("T - c005 (NA) - p000 [dig] [P] [nao]{mark}.png");
        assert_eq!(names(work.path()), [name.as_str()], "{options}");
        assert_eq!(fs::read(work.path().join(name)).unwrap(), header(2000));
        assert_eq!(
            run.err.contains("`-hq` is deprecated, use `-mq HQ`"),
            deprecated,
            "{options}: {}",
            run.err
        );
        assert!(!run.err.contains("Tag"), "{}", run.err);
    }
}

#[test]
fn a_page_that_cannot_be_tagged_is_still_renamed() {
    let home = TempDir::new().unwrap();
    let work = work(&["p000.png"]);
    fs::write(
        work.path().join("p001.gif"),
        b"GIF89a\x02\0\x02\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x02\0\x02\0\0\x02\x02\x84Q\0;",
    )
    .unwrap();
    fs::write(work.path().join("p002.png"), header(2)).unwrap();
    let run = on(&home, "releasesch", &[work.path()], "-t T -pub P -ch 5");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert_eq!(names(work.path()).len(), 3);
    assert!(run.err.contains("● Tagged 1 image\n"), "{}", run.err);
    assert!(
        run.err.contains(
            "● warning: could not tag 2 images: T - c005 (NA) - p001 [dig] [P] [nao] {LQ}.gif, "
        ),
        "{}",
        run.err
    );
    assert!(
        run.err
            .contains("The first one: cannot change the tags of "),
        "{}",
        run.err
    );
}

#[test]
fn releasesch_refuses_and_changes_nothing() {
    let home = TempDir::new().unwrap();
    let pages = ["p001.png", "x p001.png"];
    let work = work(&pages);
    for (options, code, message) in [
        ("-t T -pub P", 2, "--chapter"),
        (
            "-t T -pub P -ch 1 -vol 1-2",
            2,
            "does not take an omnibus volume",
        ),
        (
            "-t T -pub P -ch 1 -mq hq",
            2,
            "'hq' is not one of 'LQ', 'HQ', 'auto'",
        ),
        ("-t T -ch 1", 2, "--publisher"),
        // Both would get one name.
        ("-t T -pub P -ch 1", 1, "nothing was changed"),
    ] {
        let run = on(&home, "releasesch", &[work.path()], options);
        assert_eq!(run.code, Some(code), "{options}: {}", run.err);
        assert!(run.err.contains(message), "{options}: {}", run.err);
    }
    fs::write(work.path().join("cover.png"), png()).unwrap();
    let run = on(&home, "releasesch", &[work.path()], "-t T -pub P -ch 1");
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("cover.png"), "{}", run.err);
    assert_eq!(names(work.path()), ["cover.png", "p001.png", "x p001.png"]);
    for name in pages {
        assert_eq!(fs::read(work.path().join(name)).unwrap(), png());
    }
}

#[test]
fn releases_checks_before_it_asks() {
    let home = TempDir::new().unwrap();
    let good = work(&["T - v01 - p000.png"]);
    let bad = work(&["T - v01 - p000.png", "cover.png"]);
    for (folder, options, code, message) in [
        (&good, "-t T -pub P", 1, "in a terminal"),
        (&good, "-pub P", 2, "--title"),
        (&bad, "-t T -pub P", 1, "cover.png"),
    ] {
        let run = on(&home, "releases", &[folder.path()], options);
        assert_eq!(run.code, Some(code), "{options}: {}", run.err);
        assert!(run.err.contains(message), "{options}: {}", run.err);
    }
    assert_eq!(names(good.path()), ["T - v01 - p000.png"]);
    assert_eq!(names(bad.path()), ["T - v01 - p000.png", "cover.png"]);
}

fn chapter(number: &str, first: u32, last: u32) -> ChapterRange {
    ChapterRange {
        number: number.parse().unwrap(),
        name: None,
        pages: (first..=last).collect(),
        is_single: false,
        volume: None,
    }
}

fn release() -> Release<'static> {
    Release {
        title: "T",
        publisher: "P",
        year: 2000,
        publication: &MANGA_PUBLICATION_TYPES[0],
        ripper_credit: "me",
        bracket_type: BracketType::Round,
        revision: Some(1),
        extra_metadata: None,
        quality: Quality::Auto,
        quality_mapping: QualityMapping::default(),
        chapter_c_prefix: false,
        chapter_separator: "x",
    }
}

#[test]
fn releases_with_its_answers() {
    if let Some(messages) = in_child("releases_with_its_answers") {
        for message in [
            "● Preparing a release of 2 chapters\n",
            "● Renamed 3 images\n",
            "● warning: 1 page not in any chapter range, so not renamed: T - v02 - p009.png\n",
            "● warning: some page names have no volume",
            "● warning: --omni was given but fewer than 2 volumes",
            "● Tagged 4 images\n",
            "● Packed 4 pages into ",
        ] {
            assert!(messages.contains(message), "{messages}");
        }
        return;
    }
    let work = work(&[
        "v02/T - v02 - p000.png",
        "v02/T - p001.png",
        "v02/T - v02 - p002.png",
        "v02/T - v02 - p009.png",
    ]);
    let chapters = [chapter("2", 2, 3), chapter("1", 0, 1)];
    let special = HashMap::from([(0, "Cover".to_owned())]);
    let options = VolumeRelease {
        chapters: &chapters,
        special_names: &special,
        oneshot: false,
        omnibus: true,
    };
    let finish = Finish {
        optimize: false,
        tag: true,
        pack: true,
        email: "a@b.c",
        threads: 3,
    };
    let folder = work.path().join("v02");
    release_volume(&folder, &release(), &options, finish).unwrap();
    assert_eq!(
        names(&folder),
        [
            "T - c001 (OShot) - p001 [dig] [P] [me] {LQ}.png",
            "T - c001 (v02) - p000 [Cover] [dig] [P] [me] {LQ}.png",
            "T - c002 (v02) - p002 [dig] [P] [me] {LQ}.png",
            "T - v02 - p009.png",
        ]
    );
    assert!(work.path().join("T (2000) (Digital) (me).cbz").is_file());
    let left = folder.join("T - v02 - p009.png");
    // The title is that of the first page, which has no volume.
    assert!(holds(&left, "T (2000) (Digital) (me)"));
}

#[test]
fn releases_that_fails_changes_nothing() {
    if let Some(messages) = in_child("releases_that_fails_changes_nothing") {
        // What was said before the failed rename, and nothing about any rename.
        assert_eq!(messages.matches('●').count(), 2, "{messages}");
        assert!(messages.contains("marked as oneshot"), "{messages}");
        return;
    }
    let pages = ["T - v01 - p000.png", "T - v02 - p000.png"];
    let work = work(&pages);
    let chapters = [chapter("1", 0, 1)];
    let special = HashMap::new();
    let mut options = VolumeRelease {
        chapters: &chapters,
        special_names: &special,
        oneshot: true,
        omnibus: false,
    };
    // Without their volumes both pages would get one name.
    let error = release_volume(work.path(), &release(), &options, UNTOUCHED).unwrap_err();
    assert!(
        error.to_string().ends_with("nothing was changed"),
        "{error}"
    );
    let outside = [chapter("1", 5, 6)];
    options.chapters = &outside;
    let error = release_volume(work.path(), &release(), &options, UNTOUCHED).unwrap_err();
    assert!(
        format!("{error:#}").contains("no page is in any"),
        "{error:#}"
    );
    assert_eq!(names(work.path()), pages);
}

#[test]
fn shiftname_renames_or_shows() {
    let home = TempDir::new().unwrap();
    let pages = ["1.png", "10.png", "2.png"];
    let work = work(&pages);
    let dry = on(&home, "shiftname", &[work.path()], "-s 5 -t T -vol 1 -r -n");
    assert_eq!(dry.code, Some(0), "{}", dry.err);
    // A canonical path starts with `\\?\` on Windows, which is not shown.
    let shown = if cfg!(windows) {
        std::path::absolute(work.path())
    } else {
        work.path().canonicalize()
    }
    .unwrap();
    assert_eq!(
        dry.out,
        "● Renaming the images in ".to_owned()
            + &shown.display().to_string()
            + ", starting at 5\n● Would rename 3 images, in this order:\n  \
               old name  new name\n  10.png    T - v01 - p005.png\n  \
               2.png     T - v01 - p006.png\n  1.png     T - v01 - p007.png\n"
    );
    assert_eq!(names(work.path()), pages);

    let run = on(&home, "shiftname", &[work.path()], "");
    assert_eq!(run.code, Some(0), "{}", run.err);
    assert!(run.err.contains("● Renamed 3 images\n"), "{}", run.err);
    assert_eq!(names(work.path()), ["p000.png", "p001.png", "p002.png"]);

    let again = on(&home, "shiftname", &[work.path()], "");
    assert!(again.err.contains("● Renamed 0 images\n"), "{}", again.err);
}

#[test]
fn shiftname_refuses_and_changes_nothing() {
    let home = TempDir::new().unwrap();
    let empty = work(&["notes.txt"]);
    let run = on(&home, "shiftname", &[empty.path()], "");
    assert_eq!(run.code, Some(0));
    assert!(run.err.contains("● warning: no images in "), "{}", run.err);

    // A folder holds the name the second page would get.
    let work = work(&["a.png", "b.png", "p001.png/keep"]);
    let run = on(&home, "shiftname", &[work.path()], "");
    assert_eq!(run.code, Some(1), "{}", run.err);
    for part in ["nothing was changed", "p001.png", "at crates"] {
        assert!(run.err.contains(part), "{}", run.err);
    }
    assert_eq!(names(work.path()), ["a.png", "b.png", "p001.png"]);
    for options in ["-s -1", "-s one", "-vol 2-1"] {
        let run = on(&home, "shiftname", &[work.path()], options);
        assert_eq!(run.code, Some(2), "{options}: {}", run.err);
    }
}

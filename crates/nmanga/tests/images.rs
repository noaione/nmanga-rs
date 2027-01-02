//! The commands that change images.

mod common;

use std::fs;
use std::path::Path;

use common::{Run, bytes, names, on, png, work};
use tempfile::TempDir;

#[test]
fn tag_rawtag_and_strip() {
    let home = TempDir::new().unwrap();
    let work = work(&["p001.png", "p002.png"]);
    let page = work.path().join("p001.png");
    let holds = |text: &str| {
        let data = fs::read(&page).unwrap();
        data.windows(text.len()).any(|part| part == text.as_bytes())
    };
    let run = |command: &str, options: &str| {
        let run = on(&home, command, &[work.path()], options);
        assert_eq!(run.code, Some(0), "{command}: {}", run.err);
        run.err
    };

    let said = run("tag", "-t T -vol 1 -y 2024 -c me -e a@b.c -br square -th 2");
    assert!(said.contains("● Tagged 2 images\n"), "{said}");
    assert!(holds("T v01 (2024) (Digital) [me]") && holds("a@b.c"));

    run("rawtag", "-t Anything -e d@e.f");
    assert!(holds("Anything") && holds("d@e.f") && !holds("a@b.c"));

    let said = run("strip", "");
    assert!(
        said.contains("● Stripped the metadata of 2 images\n"),
        "{said}"
    );
    assert!(!holds("Anything"));
    run("strip", "-k");

    // What cannot be changed is only warned about.
    fs::write(work.path().join("p003.gif"), "GIF89a").unwrap();
    let said = run("strip", "");
    assert!(
        said.contains("could not strip the metadata of 1 image: p003.gif"),
        "{said}"
    );
    assert_eq!(fs::read(work.path().join("p003.gif")).unwrap(), b"GIF89a");
}

#[test]
fn tag_refuses() {
    let home = TempDir::new().unwrap();
    let work = work(&["p001.png"]);
    for (command, options, message) in [
        ("tag", "-t T", "-vol or a chapter"),
        ("tag", "-vol 1", "--title"),
        ("rawtag", "", "--title"),
    ] {
        let run = on(&home, command, &[work.path()], options);
        assert_eq!(run.code, Some(2), "{command}: {}", run.err);
        assert!(run.err.contains(message), "{}", run.err);
    }
    assert_eq!(fs::read(work.path().join("p001.png")).unwrap(), png());
}

fn ok(run: &Run) {
    assert_eq!(run.code, Some(0), "{}", run.err);
}

/// A 2x2 PNG in color.
const COLOR: &str = concat!(
    "89504e470d0a1a0a0000000d4948445200000002000000020802000000fdd49a7300000013494441",
    "5478da63f8cfc0c000c20cff05140c001a94035e6863170c0000000049454e44ae426082",
);

fn is_png(path: &Path) -> bool {
    fs::read(path).unwrap().starts_with(b"\x89PNG")
}

#[test]
fn converting_skips_what_exists() {
    let home = TempDir::new().unwrap();
    let work = work(&["in/p001.png", "in/p002.PNG"]);
    let (input, output) = (work.path().join("in"), work.path().join("out/new"));
    for (command, options, extension) in [
        ("jpegify", "-q 90 -ps -t 2", "jpg"),
        ("jxlify", "-d 0 -e 1", "jxl"),
        ("jxlify", "-q 80 -e 1 -f", "jxl"),
        ("rescale", "-k lanczos3 -w 1 -ht 1 -th 2", "png"),
        ("rescale2", "-ck box -gk area -m Multiply -fr 2 -f", "png"),
    ] {
        let run = on(&home, command, &[&input, Path::new("-o"), &output], options);
        ok(&run);
        assert!(run.err.contains("2 images\n"), "{}", run.err);
        for name in ["p001", "p002"] {
            assert!(output.join(format!("{name}.{extension}")).is_file());
        }
    }
    fs::write(output.join("p001.jpg"), "mine").unwrap();
    fs::remove_file(output.join("p002.jpg")).unwrap();
    let run = on(&home, "jpegify", &[&input, Path::new("-o"), &output], "");
    ok(&run);
    let expected = "Skipped 1 image that exist already, `-f` replaces them: p001.jpg";
    assert!(run.err.contains(expected), "{}", run.err);
    assert_eq!(fs::read(output.join("p001.jpg")).unwrap(), b"mine");
    assert!(output.join("p002.jpg").is_file());
}

#[test]
fn converting_folders_in_a_folder() {
    let home = TempDir::new().unwrap();
    let work = work(&["v01/p001.png", "v02/p001.png", "loose.png"]);
    fs::write(work.path().join("v01/p002.png"), "broken").unwrap();
    // Inside of the input, so the second run has to leave it out.
    let output = work.path().join("out");
    for _ in 0..2 {
        let paths = [work.path(), Path::new("-o"), output.as_path()];
        let run = on(&home, "jpegify", &paths, "-r -f");
        assert_eq!(run.code, Some(1), "{}", run.err);
        for text in [
            "could not convert 1 image: p002.png\n  The first one: cannot read the image",
            "could not convert 1 of 2 images",
        ] {
            assert!(run.err.contains(text), "{}", run.err);
        }
        assert!(run.out.contains("● Processing v02\n"), "{}", run.out);
        assert_eq!(names(&output), ["v01", "v02"]);
        assert_eq!(names(&output.join("v01")), ["p001.jpg"]);
        assert_eq!(names(&output.join("v02")), ["p001.jpg"]);
    }
}

#[test]
fn recursive_takes_archives() {
    let home = TempDir::new().unwrap();
    let work = work(&["in/v01/p001.png", "in/v02/p001.png", "in/v02/p002.png"]);
    let (input, output) = (work.path().join("in"), work.path().join("out"));
    // As `v02.cbz`, next to what is not taken.
    ok(&on(&home, "pack", &[&input.join("v02")], "-t T -vol 2"));
    let packed = names(&input)
        .into_iter()
        .find(|name| name.ends_with(".cbz"));
    fs::rename(input.join(packed.unwrap()), input.join("v02.cbz")).unwrap();
    fs::remove_dir_all(input.join("v02")).unwrap();
    fs::create_dir(input.join("empty")).unwrap();
    fs::copy(input.join("v02.cbz"), input.join("v03.zip")).unwrap();
    let before = fs::read(input.join("v02.cbz")).unwrap();

    let to = |folder: &str| output.join(folder);
    let run = on(&home, "jpegify", &[&input, Path::new("-o"), &to("a")], "-r");
    ok(&run);
    assert!(run.out.contains("● Processing v02.cbz\n"), "{}", run.out);
    assert_eq!(names(&to("a")), ["v01", "v02"]);
    assert_eq!(names(&to("a/v02")), ["p001.jpg", "p002.jpg"]);
    // What is there already is known without unpacking.
    let run = on(&home, "jpegify", &[&input, Path::new("-o"), &to("a")], "-r");
    ok(&run);
    assert!(run.err.contains("Skipped 2 images"), "{}", run.err);
    assert!(!run.out.contains("Processing"), "{}", run.out);

    ok(&on(
        &home,
        "autoposterize",
        &[&input, Path::new("-o"), &to("b")],
        "-r",
    ));
    assert_eq!(names(&to("b")), ["v01", "v02"]);
    assert_eq!(names(&to("b/v02")).len(), 2);

    let run = on(&home, "lookup", &[Path::new("broken-images"), &input], "-r");
    ok(&run);
    for name in ["v01", "v02.cbz"] {
        let text = format!("No broken images in {name}\n");
        assert!(run.err.contains(&text), "{}", run.err);
    }

    // Nothing is written into an archive, or moved out of it.
    let out = to("c");
    let nongray = [Path::new("nongray"), &input, Path::new("-o"), &out];
    for run in [
        on(&home, "optimize", &[&input], "-r"),
        on(&home, "lookup", &nongray, "-r -f"),
    ] {
        ok(&run);
        assert!(run.err.contains("left out 1 archive"), "{}", run.err);
        assert!(run.err.contains(": v02.cbz"), "{}", run.err);
    }
    assert_eq!(fs::read(input.join("v02.cbz")).unwrap(), before);

    // One that is damaged does not keep the others from being done.
    fs::write(input.join("v00.cbz"), &before[..before.len() / 2]).unwrap();
    let run = on(
        &home,
        "autoposterize",
        &[&input, Path::new("-o"), &to("d")],
        "-r",
    );
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(run.err.contains("cannot unpack v00.cbz: "), "{}", run.err);
    assert_eq!(names(&to("d")), ["v01", "v02"]);

    fs::create_dir(input.join("V02")).unwrap();
    fs::write(input.join("V02/p1.png"), png()).unwrap();
    let run = on(&home, "jpegify", &[&input, Path::new("-o"), &to("e")], "-r");
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("would both go to"), "{}", run.err);
    assert!(!to("e").exists());
}

#[test]
fn converting_refuses() {
    let home = TempDir::new().unwrap();
    let work = work(&["p001.png", "P001.png.d/x.png", "p002.png"]);
    fs::write(work.path().join("p002.jpg"), png()).unwrap();
    for (command, options, code, message) in [
        ("jpegify", "", 2, "--output"),
        ("jpegify", "-o OUT -q 0", 2, "--quality"),
        (
            "jpegify",
            "-o OUT",
            1,
            "p002.png would both become p002.jpg",
        ),
        ("jxlify", "-o OUT -q 90 -d 1", 2, "--distance"),
        ("jxlify", "-o OUT -d 26", 2, "not a number from 0 to 25"),
        ("jxlify", "-o OUT -e 11", 2, "--effort"),
        ("rescale", "-o OUT -k nothing", 2, "nothing"),
        ("rescale", "-o OUT -k box -w 5", 2, "`--mode width`"),
        ("rescale", "-o OUT -k box -m multiply -fr 0", 2, "above 0"),
        ("rescale2", "-o OUT -ck box -w 5 -ht 5", 2, "--gray-kernel"),
    ] {
        let output = work.path().join("out");
        let options = options.replace("OUT", output.to_str().unwrap());
        let run = on(&home, command, &[work.path()], &options);
        assert_eq!(run.code, Some(code), "{command} {options}: {}", run.err);
        assert!(
            run.err.contains(message),
            "{command} {options}: {}",
            run.err
        );
        assert!(!output.exists());
    }
}

#[test]
fn imops_chop() {
    let home = TempDir::new().unwrap();
    let work = work(&["in/p001.png"]);
    let (input, output) = (work.path().join("in"), work.path().join("out"));
    let paths = [Path::new("chop"), &input, Path::new("-o"), &output];
    let run = on(&home, "imops", &paths, "");
    ok(&run);
    assert!(run.err.contains("nothing to chop") && !output.exists());
    ok(&on(&home, "imops", &paths, "-tp 1 -rt 1"));
    let data = fs::read(output.join("p001.png")).unwrap();
    // The width and height in the header.
    assert_eq!(data[16..24], [0, 0, 0, 1, 0, 0, 0, 1]);
    let run = on(&home, "imops", &paths, "-bm 2 -f");
    assert_eq!(run.code, Some(1));
    assert!(run.err.contains("nothing is left of 2x2"), "{}", run.err);
}

#[test]
fn forcegray_keeps_the_originals() {
    let home = TempDir::new().unwrap();
    let work = work(&["gray.png"]);
    let jxl = work.path().join("page.jxl");
    let other = TempDir::new().unwrap();
    ok(&on(
        &home,
        "jxlify",
        &[work.path(), Path::new("-o"), other.path()],
        "-d 0 -e 1",
    ));
    fs::copy(other.path().join("gray.jxl"), &jxl).unwrap();

    // To another folder nothing here changes.
    let paths = [work.path(), Path::new("-o"), other.path()];
    ok(&on(&home, "forcegray", &paths, ""));
    assert_eq!(names(work.path()), ["gray.png", "page.jxl"]);
    assert_eq!(names(other.path()), ["gray.jxl", "gray.png", "page.png"]);

    let run = on(&home, "forcegray", &[work.path()], "-t 1");
    ok(&run);
    assert_eq!(names(work.path()), ["backup", "gray.png", "page.png"]);
    assert_eq!(names(&work.path().join("backup")), ["page.jxl"]);
    assert!(is_png(&work.path().join("page.png")));

    let run = on(&home, "forcegray", &[work.path()], "");
    ok(&run);
    assert!(run.err.contains("gray already"), "{}", run.err);
    // An original that is in the way is not replaced.
    fs::rename(work.path().join("backup/page.jxl"), &jxl).unwrap();
    fs::remove_file(work.path().join("page.png")).unwrap();
    fs::write(work.path().join("backup/page.jxl"), "older").unwrap();
    let run = on(&home, "forcegray", &[work.path()], "");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(jxl.is_file());
    assert_eq!(
        fs::read(work.path().join("backup/page.jxl")).unwrap(),
        b"older"
    );
}

#[test]
fn mixmatch_takes_the_smaller_one() {
    let home = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();
    let write = |name: &str, size: usize| {
        let path = work.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![0; size]).unwrap();
    };
    for (name, size) in [
        ("a/p1.png", 5),
        ("a/p2.png", 9),
        ("a/p3.png", 4),
        ("a/p4.png", 4),
        ("b/p1.jpg", 6),
        ("b/p2.jpg", 8),
        // `p3` is missing here, which must not shift the others.
        ("b/p4.jpg", 4),
        ("b/p5.jpg", 1),
    ] {
        write(name, size);
    }
    let output = work.path().join("out");
    let (a, b) = (work.path().join("a"), work.path().join("b"));
    let run = on(&home, "mixmatch", &[&a, &b, Path::new("-o"), &output], "");
    ok(&run);
    assert_eq!(names(&output), ["p1.png", "p2.jpg", "p4.png"]);
    assert!(run.err.contains("2 images left out"), "{}", run.err);
    assert!(run.err.contains("p3.png, p5.jpg"), "{}", run.err);
    let time = |path: &Path| fs::metadata(path).unwrap().modified().unwrap();
    assert_eq!(time(&output.join("p2.jpg")), time(&b.join("p2.jpg")));

    // Mixmatch also accepts archives directly without unpacking.
    let a_cbz = work.path().join("a.cbz");
    let b_cbz = work.path().join("b.cbz");
    ok(&on(&home, "pack", &[&a], "-t A -vol 1"));
    let first_packed = names(work.path())
        .into_iter()
        .find(|name| name.ends_with(".cbz"))
        .unwrap();
    fs::rename(work.path().join(first_packed), &a_cbz).unwrap();
    ok(&on(&home, "pack", &[&b], "-t B -vol 1"));
    let second_packed = names(work.path())
        .into_iter()
        .find(|name| name.ends_with(".cbz") && name != "a.cbz")
        .unwrap();
    fs::rename(work.path().join(second_packed), &b_cbz).unwrap();
    let mixed = work.path().join("mixed");
    ok(&on(
        &home,
        "mixmatch",
        &[&a_cbz, &b_cbz, Path::new("-o"), &mixed],
        "",
    ));
    assert_eq!(names(&mixed), ["p1.png", "p2.jpg", "p4.png"]);
    assert_eq!(fs::metadata(mixed.join("p1.png")).unwrap().len(), 5);
    assert_eq!(fs::metadata(mixed.join("p2.jpg")).unwrap().len(), 8);
}

#[test]
fn optimize_and_releases_with_it() {
    let home = TempDir::new().unwrap();
    let work = work(&["p000.png"]);
    let page = work.path().join("p000.png");
    ok(&on(&home, "rawtag", &[work.path()], "-t Something"));
    let tagged = fs::read(&page).unwrap();
    fs::write(work.path().join("p001.webp"), "RIFF").unwrap();
    let run = on(&home, "optimize", &[work.path()], "-l 1 -t 1");
    ok(&run);
    assert!(
        run.err.contains("Optimized 1 of 1 image, saved "),
        "{}",
        run.err
    );
    assert!(
        run.err.contains("skipped 1 that are not PNG or JPEG"),
        "{}",
        run.err
    );
    assert!(fs::read(&page).unwrap().len() < tagged.len());

    fs::write(work.path().join("p002.png"), "broken").unwrap();
    let run = on(&home, "optimize", &[work.path()], "-ax");
    assert_eq!(run.code, Some(1), "{}", run.err);
    assert!(
        run.err.contains("could not optimize 1 image: p002.png"),
        "{}",
        run.err
    );
    assert_eq!(fs::read(work.path().join("p002.png")).unwrap(), b"broken");
    fs::remove_file(work.path().join("p002.png")).unwrap();
    fs::remove_file(work.path().join("p001.webp")).unwrap();

    let options = "-t T -pub P -ch 5 --optimize";
    let run = on(&home, "releasesch", &[work.path()], options);
    ok(&run);
    // The tags come after it, or they would be gone.
    let optimized = run.err.find("● Optimized ").unwrap();
    assert!(optimized < run.err.find("● Tagged 1 image").unwrap());
    let page = work.path().join(&names(work.path())[0]);
    let data = fs::read(page).unwrap();
    assert!(data.windows(15).any(|part| part == b"(Digital) (nao)"));
}

#[test]
fn lookups() {
    let home = TempDir::new().unwrap();
    let work = work(&["v01/p001.png", "v01/p002.png", "v02/p001.png"]);
    let first = work.path().join("v01");
    let lookup = |name: &str, path: &Path, options: &str| {
        on(&home, "lookup", &[Path::new(name), path], options)
    };
    let run = lookup("imagesize", &first, "");
    ok(&run);
    assert!(run.out.contains("Image sizes in v01:\n"), "{}", run.out);
    let table = "size  images\n  2x2        2\n";
    assert!(run.out.contains(table), "{}", run.out);
    ok(&on(&home, "pack", &[&first], "-t T -vol 1"));
    let run = lookup("imagesize", work.path(), "-r");
    ok(&run);
    assert_eq!(run.out.matches(table).count(), 2, "{}", run.out);
    let archive = fs::read_dir(work.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_file())
        .unwrap();
    assert_eq!(lookup("imagesize", &archive, "-r").code, Some(2));

    let run = lookup("broken-images", &first, "");
    ok(&run);
    assert!(run.err.contains("No broken images in v01"), "{}", run.err);
    fs::write(first.join("p003.jpg"), "broken").unwrap();
    let run = lookup("broken-images", &first, "-t 1");
    ok(&run);
    assert!(run.err.contains("1 broken image in v01:\n"), "{}", run.err);
    let run = lookup("jpeg-quality", &first, "");
    ok(&run);
    let expected = "could not read the quality of 1 image: p003.jpg";
    assert!(run.err.contains(expected), "{}", run.err);
    let run = lookup("avif-quality", &first, "-e maroontree --tune ssim");
    ok(&run);
    assert!(run.err.contains("no AVIF images in v01"), "{}", run.err);
    fs::remove_file(first.join("p003.jpg")).unwrap();

    let jpegs = work.path().join("jpegs");
    ok(&on(
        &home,
        "jpegify",
        &[&first, Path::new("-o"), &jpegs],
        "-q 90",
    ));
    let run = lookup("jpeg-quality", &jpegs, "");
    let expected = "2 JPEG images in jpegs:\n  \
                    image     quality  table   distance\n  \
                    p001.jpg       90  jpegli      1.00\n";
    assert!(run.out.contains(expected), "{}", run.out);
}

#[test]
fn nongray_splits_off_what_is_in_color() {
    let home = TempDir::new().unwrap();
    let work = work(&["in/gray.png"]);
    let (input, output) = (work.path().join("in"), work.path().join("out"));
    let color = input.join("color.png");
    fs::write(&color, bytes(COLOR)).unwrap();
    let paths = [Path::new("nongray"), &input, Path::new("-o"), &output];

    let run = on(&home, "lookup", &paths, "");
    ok(&run);
    assert!(
        run.err.contains("● Copied 1 image in color to "),
        "{}",
        run.err
    );
    assert_eq!(names(&output), ["color.png"]);
    assert!(color.is_file());

    fs::write(output.join("color.png"), "older").unwrap();
    let run = on(&home, "lookup", &paths, "");
    ok(&run);
    assert!(run.err.contains("Skipped 1 image"), "{}", run.err);
    assert_eq!(fs::read(output.join("color.png")).unwrap(), b"older");

    // Moving to where it is would delete it.
    for same in [input.clone(), input.join("new/..")] {
        let same = [Path::new("nongray"), &input, Path::new("-o"), &same];
        assert_eq!(on(&home, "lookup", &same, "-f").code, Some(2));
        assert!(color.is_file());
    }

    ok(&on(&home, "lookup", &paths, "-f"));
    // Windows resolves `new/..` without making `new`, so the folders are not compared.
    assert!(input.join("gray.png").is_file() && !color.exists());
    assert_eq!(fs::read(output.join("color.png")).unwrap(), bytes(COLOR));
}

/// Two pages with a third of ink at `15` and paper at `240`, in gray and in color.
fn inked(folder: &Path) {
    use nmanga_image::codec;
    fs::create_dir_all(folder).unwrap();
    let mut pgm = b"P5 20 30 255\n".to_vec();
    pgm.extend((0..600).map(|at| if at < 200 { 15 } else { 240 }));
    let page = codec::encode_png(&codec::open_bytes(pgm).unwrap()).unwrap();
    fs::write(folder.join("p2.png"), page).unwrap();
    let mut ppm = b"P6 20 30 255\n".to_vec();
    ppm.extend((0..1800).map(|at| if at < 600 { 15 } else { 240 }));
    let page = codec::encode_png(&codec::open_bytes(ppm).unwrap()).unwrap();
    fs::write(folder.join("p10.png"), page).unwrap();
}

#[test]
fn autolevel2_levels_and_copies() {
    let home = TempDir::new().unwrap();
    // White only, so there is nothing to level.
    let work = TempDir::new().unwrap();
    let (input, output) = (work.path().join("in"), work.path().join("out"));
    inked(&input);
    let blank = nmanga_image::codec::open_bytes(b"P5 1 1 255\n\xff".to_vec()).unwrap();
    let blank = nmanga_image::codec::encode_png(&blank).unwrap();
    fs::write(input.join("blank.png"), &blank).unwrap();

    let paths = [input.as_path(), Path::new("-o"), output.as_path()];
    let run = on(&home, "autolevel2", &paths, "-nbp -t 2");
    ok(&run);
    for text in [
        "● Leveled 2 images\n",
        "● Copied 1 image without leveling\n",
    ] {
        assert!(run.err.contains(text), "{}", run.err);
    }
    assert_eq!(fs::read(output.join("blank.png")).unwrap(), blank);
    for name in ["p2.png", "p10.png"] {
        let page = nmanga_image::codec::open(&output.join(name)).unwrap();
        let shades = page.tobytes().unwrap();
        assert_eq!((page.mode(), shades[0], shades[599]), ("L", 0, 255));
    }

    // What exists stays, also with `-gr`, which would have made it anew.
    fs::write(output.join("blank.png"), "mine").unwrap();
    let run = on(&home, "autolevel2", &paths, "-gr -kc");
    ok(&run);
    assert!(
        run.out.contains("Most pages have a black of 15"),
        "{}",
        run.out
    );
    assert!(run.err.contains("Skipped 3 images"), "{}", run.err);
    assert_eq!(fs::read(output.join("blank.png")).unwrap(), b"mine");

    let other = work.path().join("jpg");
    let paths = [input.as_path(), Path::new("-o"), other.as_path()];
    ok(&on(&home, "autolevel2", &paths, "-gr -f jpg"));
    assert_eq!(names(&other), ["blank.jpg", "p10.jpg", "p2.jpg"]);

    let paths = [input.as_path(), Path::new("-o"), input.as_path()];
    let run = on(&home, "autolevel2", &paths, "");
    assert_eq!(run.code, Some(2), "{}", run.err);
}

#[test]
fn lookup_peaks_writes_json_in_the_current_folder() {
    let home = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();
    let input = work.path().join("v01");
    inked(&input);
    let run = on(&home, "lookup", &[Path::new("peaks"), &input], "-po 3");
    ok(&run);
    assert!(
        run.err.contains("● Wrote the peaks of 2 images to "),
        "{}",
        run.err
    );
    let json = fs::read_to_string(home.path().join("v01_autolevel.json")).unwrap();
    // In natural order, and with the gamma of the black without the offset.
    let expected = concat!(
        "p2.png\",\n        \"black\": 18,\n        \"white\": 240,\n",
        "        \"gamma\": 1.09,\n        \"force_gray\": false\n    },\n    {",
    );
    assert!(json.contains(expected), "{json}");
    assert!(json.contains("\"force_gray\": true\n    }\n]"), "{json}");
}

/// A gray page of 32x32 pixels that repeats `shades`.
fn shaded(path: &Path, shades: &[u8]) {
    use nmanga_image::codec;
    let mut pgm = b"P5 32 32 255\n".to_vec();
    pgm.extend((0..1024).map(|at| shades[at % 32 % shades.len()]));
    let image = codec::open_bytes(pgm).unwrap();
    let data = if path.extension().is_some_and(|extension| extension == "jpg") {
        codec::encode_jpeg(&image, 90, false)
    } else {
        codec::encode_png(&image)
    };
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data.unwrap()).unwrap();
}

#[test]
fn posterizing_copies_what_it_cannot_improve() {
    let home = TempDir::new().unwrap();
    let work = TempDir::new().unwrap();
    let input = work.path().join("in");
    let ramp: Vec<u8> = (0..32).map(|x| x * 8).collect();
    shaded(&input.join("p1.png"), &[0, 90, 255]);
    shaded(&input.join("p2.jpg"), &ramp);
    fs::write(input.join("p3.png"), bytes(COLOR)).unwrap();
    let mode = |path: &Path| nmanga_image::codec::open(path).unwrap().mode();

    let output = work.path().join("auto");
    let paths = [input.as_path(), Path::new("-o"), output.as_path()];
    for (options, first) in [("", "P"), ("-pm", "L")] {
        ok(&on(&home, "autoposterize", &paths, options));
        // The JPEG keeps its name, and the page in color its color.
        assert_eq!(names(&output), ["p1.png", "p2.jpg", "p3.png"]);
        assert_eq!(mode(&output.join("p1.png")), first);
        for name in ["p2.jpg", "p3.png"] {
            let [before, after] = [&input, &output].map(|dir| fs::read(dir.join(name)).unwrap());
            assert_eq!(before, after);
        }
        fs::remove_file(output.join("p1.png")).unwrap();
    }
    fs::write(output.join("p1.png"), "mine").unwrap();
    let run = on(&home, "autoposterize", &paths, "");
    ok(&run);
    assert!(run.err.contains("Skipped 3 images"), "{}", run.err);
    assert_eq!(fs::read(output.join("p1.png")).unwrap(), b"mine");
    // Nothing is common enough, which is no reason to make the page black and white.
    let output = work.path().join("high");
    let paths = [&input.join("p1.png"), Path::new("-o"), output.as_path()];
    assert_eq!(on(&home, "autoposterize", &paths, "").code, Some(2));
    let paths = [input.as_path(), Path::new("-o"), output.as_path()];
    let run = on(&home, "autoposterize", &paths, "-pm -th 60");
    ok(&run);
    assert!(run.err.contains("● Copied 3 images"), "{}", run.err);
    assert_eq!(on(&home, "autoposterize", &paths, "-th 0").code, Some(2));

    fs::remove_file(input.join("p3.png")).unwrap();
    let output = work.path().join("bits");
    let paths = [input.as_path(), Path::new("-o"), output.as_path()];
    let run = on(&home, "posterize", &paths, "-b 2 -ssim -smin 95");
    ok(&run);
    for text in ["● Posterized 1 image\n", "● Copied 1 image without"] {
        assert!(run.err.contains(text), "{}", run.err);
    }
    assert_eq!(names(&output), ["p1.png", "p2.jpg"]);

    let run = on(&home, "lookup", &[Path::new("shades"), &input], "");
    ok(&run);
    let expected = "2 images in in:\n  image   shades  bits\n  p1.png       3     2\n  p2.jpg  ";
    assert!(run.out.contains(expected), "{}", run.out);

    // Spatial banding check copies smooth gradients and keeps flat pages.
    let grad_in = work.path().join("grad-in");
    fs::create_dir(&grad_in).unwrap();
    shaded(&grad_in.join("p1.png"), &[0, 90, 255]);
    let grad_pixels: Vec<u8> = (0..256 * 256).map(|i| (i % 256) as u8).collect();
    let grad_png = lukisan::encode_png(
        grad_pixels.as_slice(),
        256,
        256,
        &lukisan::png::PngOptions::new(lukisan::png::PngFormat::Gray),
    )
    .unwrap();
    fs::write(grad_in.join("p2.png"), &grad_png).unwrap();
    for (cmd, opts, out_name) in [
        ("posterize", "-b 4 --check-banding", "band-fixed"),
        ("autoposterize", "--check-banding", "band-auto"),
    ] {
        let out = work.path().join(out_name);
        let paths = [grad_in.as_path(), Path::new("-o"), out.as_path()];
        let run = on(&home, cmd, &paths, opts);
        ok(&run);
        for text in ["● Posterized 1 image\n", "● Copied 1 image without"] {
            assert!(run.err.contains(text), "{cmd}: {}", run.err);
        }
        assert_eq!(fs::read(out.join("p2.png")).unwrap(), grad_png);
    }
}

#[test]
fn single_archive_inputs() {
    let home = TempDir::new().unwrap();
    let work = work(&["src/p001.png", "src/p002.png"]);
    let src = work.path().join("src");
    ok(&on(&home, "pack", &[&src], "-t T -vol 1"));
    let cbz = work.path().join("ch01.cbz");
    let packed = names(work.path())
        .into_iter()
        .find(|name| name.ends_with(".cbz"))
        .unwrap();
    fs::rename(work.path().join(packed), &cbz).unwrap();

    // Conversion, filtering and lookup accept a single archive directly.
    let jpg_out = work.path().join("jpg");
    ok(&on(
        &home,
        "jpegify",
        &[&cbz, Path::new("-o"), &jpg_out],
        "",
    ));
    assert_eq!(names(&jpg_out), ["p001.jpg", "p002.jpg"]);

    let gray_out = work.path().join("gray");
    ok(&on(
        &home,
        "forcegray",
        &[&cbz, Path::new("-o"), &gray_out],
        "",
    ));
    assert_eq!(names(&gray_out), ["p001.png", "p002.png"]);

    let level_out = work.path().join("level");
    ok(&on(
        &home,
        "autolevel2",
        &[&cbz, Path::new("-o"), &level_out],
        "",
    ));
    assert_eq!(names(&level_out), ["p001.png", "p002.png"]);

    let post_out = work.path().join("post");
    ok(&on(
        &home,
        "autoposterize",
        &[&cbz, Path::new("-o"), &post_out],
        "",
    ));
    assert_eq!(names(&post_out), ["p001.png", "p002.png"]);

    let run = on(&home, "lookup", &[Path::new("broken-images"), &cbz], "");
    ok(&run);
    assert!(
        run.err.contains("No broken images in ch01.cbz\n"),
        "{}",
        run.err
    );

    let run = on(&home, "lookup", &[Path::new("shades"), &cbz], "");
    ok(&run);
    assert!(run.out.contains("in ch01.cbz:"), "{}", run.out);

    let run = on(&home, "lookup", &[Path::new("unsize"), &cbz], "");
    ok(&run);
    assert!(run.out.contains("in ch01.cbz"), "{}", run.out);

    let run = on(&home, "lookup", &[Path::new("peaks"), &cbz], "");
    ok(&run);
    assert!(home.path().join("ch01.cbz_autolevel.json").exists());

    // Archive with a JPEG and a color PNG tests quality_bytes and split_off_bytes.
    let color_src = work.path().join("color-src");
    fs::create_dir(&color_src).unwrap();
    fs::write(color_src.join("gray.png"), png()).unwrap();
    let red = lukisan::encode_png(
        [255u8, 0, 0].as_slice(),
        1,
        1,
        &lukisan::png::PngOptions::new(lukisan::png::PngFormat::Rgb),
    )
    .unwrap();
    fs::write(color_src.join("red.png"), &red).unwrap();
    let jpg_src = work.path().join("jpg-src");
    ok(&on(
        &home,
        "jpegify",
        &[&color_src, Path::new("-o"), &jpg_src],
        "-q 85",
    ));
    fs::copy(jpg_src.join("red.jpg"), color_src.join("photo.jpg")).unwrap();
    let color_cbz = work.path().join("color.cbz");
    ok(&on(&home, "pack", &[&color_src], "-t C -vol 1"));
    let packed = names(work.path())
        .into_iter()
        .find(|name| name.ends_with(".cbz") && name != "ch01.cbz")
        .unwrap();
    fs::rename(work.path().join(packed), &color_cbz).unwrap();

    let run = on(
        &home,
        "lookup",
        &[Path::new("jpeg-quality"), &color_cbz],
        "",
    );
    ok(&run);
    assert!(
        run.out.contains("photo.jpg") && run.out.contains("85"),
        "{}",
        run.out
    );

    // Copy-only split commands work on archives; mutating forms are refused.
    let split_out = work.path().join("split");
    ok(&on(
        &home,
        "lookup",
        &[
            Path::new("nongray"),
            &color_cbz,
            Path::new("-o"),
            &split_out,
        ],
        "",
    ));
    assert_eq!(names(&split_out), ["photo.jpg", "red.png"]);
    let colorama_out = work.path().join("colorama-split");
    ok(&on(
        &home,
        "lookup",
        &[
            Path::new("colorama"),
            &color_cbz,
            Path::new("-o"),
            &colorama_out,
        ],
        "",
    ));
    assert_eq!(names(&colorama_out), ["photo.jpg", "red.png"]);
    let page = src.join("p001.png");
    for (cmd, paths, opts, expected) in [
        (
            "jpegify",
            vec![cbz.as_path(), Path::new("-o"), &jpg_out],
            "-r",
            "--recursive",
        ),
        ("forcegray", vec![cbz.as_path()], "", "give `-o`"),
        (
            "lookup",
            vec![Path::new("nongray"), &cbz, Path::new("-o"), &split_out],
            "-f",
            "only the images of a folder",
        ),
        (
            "lookup",
            vec![Path::new("colorama"), &cbz, Path::new("-o"), &split_out],
            "-gr",
            "only the images of a folder",
        ),
        (
            "lookup",
            vec![Path::new("broken-images"), page.as_path()],
            "",
            "not a folder",
        ),
    ] {
        let run = on(&home, cmd, &paths, opts);
        assert_eq!(run.code, Some(2), "{cmd} {opts}: {}", run.err);
        assert!(run.err.contains(expected), "{cmd} {opts}: {}", run.err);
    }
}

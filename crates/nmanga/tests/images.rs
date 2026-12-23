//! The commands that change images.

mod common;

use std::fs;

use common::{on, png, work};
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

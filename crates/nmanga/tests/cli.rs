//! Runs the binary. Every run gets an empty environment with a temporary home, so that the real
//! config and shell files are never touched.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

fn command(home: &TempDir, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_nmanga"));
    command.args(args).env_clear().stdin(Stdio::null());
    for variable in ["HOME", "APPDATA", "USERPROFILE"] {
        command.env(variable, home.path());
    }
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    command
}

struct Run {
    code: Option<i32>,
    out: String,
    err: String,
}

fn finish(mut command: Command) -> Run {
    let Output {
        status,
        stdout,
        stderr,
    } = command.output().unwrap();
    let text = |bytes| {
        let text = String::from_utf8(bytes).unwrap();
        // Nothing is coloured in a pipe, and nothing from an argument gets through.
        assert!(
            !text.chars().any(|c| c.is_control() && c != '\n'),
            "{text:?}"
        );
        text
    };
    Run {
        code: status.code(),
        out: text(stdout),
        err: text(stderr),
    }
}

fn run(home: &TempDir, args: &[&str]) -> Run {
    finish(command(home, args))
}

fn config_path(home: &Path) -> PathBuf {
    let folder = if cfg!(windows) { "" } else { ".config" };
    home.join(folder).join("nmanga").join("config.json")
}

fn write_config(home: &TempDir, text: &str) -> PathBuf {
    let path = config_path(home.path());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

#[test]
fn help_and_version() {
    let home = TempDir::new().unwrap();
    for args in [
        &["--help"][..],
        &["-h"],
        &["calc", "-h"],
        &["calc", "size", "--help"],
    ] {
        let run = run(&home, args);
        assert_eq!(run.code, Some(0), "{args:?}");
        assert!(run.out.contains("Usage: nmanga"), "{args:?}");
        assert!(run.out.contains("-h,--help"), "{args:?}");
        assert_eq!(run.err, "");
    }
    for flag in ["--version", "-V"] {
        let run = run(&home, &[flag]);
        assert_eq!(run.code, Some(0));
        assert_eq!(
            run.out,
            concat!(
                "nmanga v",
                env!("CARGO_PKG_VERSION"),
                " - Created by noaione\n"
            )
        );
    }
    // Reading never creates the config.
    assert!(!config_path(home.path()).exists());
}

#[test]
fn wrong_usage_exits_with_2() {
    let home = TempDir::new().unwrap();
    for args in [
        &[][..],
        &["calc"],
        &["nope"],
        &["calc", "dpi"],
        &["calc", "dpi", "-vol", "1"],
        &["calc", "size", "300", "5x8ft"],
        &["calc", "dpi", "\x1b]0;title\x07\u{9b}", "1x1in"],
    ] {
        let run = run(&home, args);
        assert_eq!(run.code, Some(2), "{args:?}");
        assert_eq!(run.out, "", "{args:?}");
        assert!(!run.err.is_empty(), "{args:?}");
    }
    let run = run(&home, &["calc", "size", "300", "5x8ft"]);
    assert!(
        run.err
            .contains("\n● error: Invalid value for 'PAGE_SIZE': '5x8ft', use physical width"),
        "{}",
        run.err
    );
}

#[test]
fn calc_prints_to_stdout() {
    let home = TempDir::new().unwrap();
    let dpi = run(&home, &["calc", "dpi", "2400x3300", "5.83x8.27in"]);
    assert_eq!(dpi.code, Some(0));
    assert_eq!(
        dpi.out,
        "● Horizontal DPI: 411.66\n  Vertical DPI:   399.03\n"
    );
    assert_eq!(dpi.err, "");

    let size = run(&home, &["calc", "size", "300", "5.83x8.27in"]);
    assert_eq!(size.out, "● Image size: 1749x2481 px\n");

    let verbose = run(&home, &["-v", "calc", "size", "1", "1x1in"]);
    assert_eq!(verbose.out, "● Image size: 1x1 px\n");
    assert!(verbose.err.contains("config.json"), "{}", verbose.err);
}

#[test]
fn version_command() {
    let home = TempDir::new().unwrap();
    let run = run(&home, &["version"]);
    assert_eq!(run.code, Some(0));
    assert!(run.out.starts_with("● nmanga version: "), "{}", run.out);
    assert!(run.out.contains("\n  Platform: "));
}

#[test]
fn questions_need_a_terminal() {
    let home = TempDir::new().unwrap();
    let run = run(&home, &["config"]);
    assert_eq!(run.code, Some(1));
    assert_eq!(run.out, "");
    assert!(run.err.contains("in a terminal"), "{}", run.err);
    assert!(!config_path(home.path()).exists());
}

#[test]
fn a_broken_config() {
    let home = TempDir::new().unwrap();
    let broken = r#"{"defaults": {"ripper_credit": 1}}"#;
    let path = write_config(&home, broken);
    for args in [&["--help"][..], &["--version"], &["calc", "dpi", "-h"]] {
        assert_eq!(run(&home, args).code, Some(0), "{args:?}");
    }
    let calc = run(&home, &["calc", "size", "1", "1x1in"]);
    assert_eq!(calc.code, Some(1));
    assert!(
        calc.err.contains("`defaults.ripper_credit`"),
        "{}",
        calc.err
    );
    // Gets as far as the first question.
    let config = run(&home, &["config"]);
    assert!(config.err.contains("● warning: "), "{}", config.err);
    assert!(config.err.contains("in a terminal"), "{}", config.err);
    assert_eq!(fs::read_to_string(path).unwrap(), broken);
}

#[test]
fn errors_say_why_and_where() {
    let home = TempDir::new().unwrap();
    // A folder where a file should be.
    fs::create_dir(home.path().join(".zshrc")).unwrap();
    let install = |backtrace| {
        let mut command = command(&home, &["install-completion"]);
        command
            .env("SHELL", "/bin/zsh")
            .env("RUST_BACKTRACE", backtrace);
        finish(command)
    };

    let short = install("0");
    assert_eq!(short.code, Some(1));
    let lines: Vec<&str> = short.err.lines().collect();
    assert_eq!(lines.len(), 3, "{}", short.err);
    assert!(lines[0].starts_with("● error: cannot change "));
    assert!(lines[1].starts_with("  caused by: "));
    assert!(lines[2].starts_with("  at ") && lines[2].contains("completion.rs:"));

    let full = install("1");
    assert_eq!(full.code, Some(1));
    assert!(full.err.contains("BACKTRACE"), "{}", full.err);
}

#[test]
fn completion_is_installed_once() {
    let home = TempDir::new().unwrap();
    let install = || {
        let mut command = command(&home, &["install-completion"]);
        command.env("SHELL", "/bin/zsh");
        finish(command)
    };
    let rc = home.path().join(".zshrc");
    fs::write(&rc, "alias a=b").unwrap();
    for _ in 0..2 {
        assert_eq!(install().code, Some(0));
    }
    assert_eq!(
        fs::read_to_string(&rc).unwrap(),
        "alias a=b\neval \"$(_NMANGA_COMPLETE=zsh_source nmanga)\"\n"
    );

    // Where zsh looks when this is set.
    let elsewhere = TempDir::new().unwrap();
    let mut zsh = command(&home, &["install-completion"]);
    zsh.env("SHELL", "/bin/zsh")
        .env("ZDOTDIR", elsewhere.path());
    assert_eq!(finish(zsh).code, Some(0));
    assert!(elsewhere.path().join(".zshrc").exists());

    let mut fish = command(&home, &["install-completion"]);
    fish.env("SHELL", "/usr/bin/fish");
    assert_eq!(finish(fish).code, Some(0));
    let file = home.path().join(".config/fish/completions/nmanga.fish");
    assert_eq!(
        fs::read_to_string(file).unwrap(),
        "_NMANGA_COMPLETE=fish_source nmanga | source\n"
    );

    let unknown = run(&home, &["install-completion"]);
    assert_eq!(unknown.code, Some(1));
    assert!(unknown.err.contains("Nothing was changed"));
}

#[test]
fn the_startup_line_gets_a_script() {
    let home = TempDir::new().unwrap();
    for (shell, expected) in [
        ("bash", "complete -F _nmanga"),
        ("zsh", "#compdef nmanga"),
        ("fish", "complete -c nmanga"),
        ("pwsh", "Register-ArgumentCompleter"),
    ] {
        let mut command = command(&home, &[]);
        command.env("_NMANGA_COMPLETE", format!("{shell}_source"));
        let output = command.output().unwrap();
        assert!(output.status.success(), "{shell}");
        let script = String::from_utf8(output.stdout).unwrap();
        assert!(script.contains(expected), "{shell}");
        assert!(script.contains("install-completion"), "{shell}");
        assert!(!script.contains("simulate-progress"), "{shell}");
        let volume = if shell == "fish" { "-o vol" } else { "-vol" };
        assert!(script.contains(volume), "{shell}");
        assert!(!script.contains("short-flag"), "{shell}");
    }
}

#[cfg(not(feature = "self-update"))]
#[test]
fn a_build_that_cannot_update_says_so() {
    let home = TempDir::new().unwrap();
    let update = run(&home, &["update"]);
    assert_eq!(update.code, Some(1));
    assert!(update.err.contains("this build cannot install updates"));
}

/// The header of a PNG, which is all that packing needs.
const PNG: &[u8] =
    b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x14\0\0\0\x1e\x08\0\0\0\0\0\0\0\0\0\0\0\0IDAT";

/// A temporary folder with `files` in it.
fn work(files: &[&str]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for file in files {
        let path = dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, PNG).unwrap();
    }
    dir
}

/// The names in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn zip(path: &Path) -> zip::ZipArchive<fs::File> {
    zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap()
}

/// The entries in the order they were written.
fn entries(path: &Path) -> Vec<String> {
    let mut zip = zip(path);
    (0..zip.len())
        .map(|index| zip.by_index(index).unwrap().name().unwrap().into_owned())
        .collect()
}

fn comment(path: &Path) -> Option<String> {
    nmanga_core::archive::Source::open(path)
        .unwrap()
        .comment()
        .unwrap()
}

/// Runs `command` on `path`, with `options` split at spaces.
fn on(home: &TempDir, command: &str, path: &Path, options: &str) -> Run {
    let mut args = vec![command, path.to_str().unwrap()];
    args.extend(options.split_whitespace());
    run(home, &args)
}

#[test]
fn pack_names() {
    let home = TempDir::new().unwrap();
    let work = work(&["book/p1.png"]);
    let folder = work.path().join("book");
    for (options, name) in [
        ("-t T -vol 1", "T v01 (2024) (Digital) (nao).cbz"),
        ("-t T -vol 1-2", "T v01-02 (2024) (Digital) (nao).cbz"),
        ("-t T -ch 3", "T 003 (2024) (Digital) (nao).cbz"),
        ("-t T -ch 3.5", "T 003x1 (2024) (Digital) (nao).cbz"),
        ("-t T -vol 2 -ch 3", "T v02 (2024) (Digital) (nao).cbz"),
        (
            "-t T -vol 1 -r 2 -ex Omnibus -br square -pt scan -c me",
            "T v01 (2024) (Omnibus) (c2c) [me] (v2).cbz",
        ),
        (
            "-t A/B: -vol 1",
            if cfg!(windows) {
                "A／B： v01 (2024) (Digital) (nao).cbz"
            } else {
                "A／B: v01 (2024) (Digital) (nao).cbz"
            },
        ),
    ] {
        let run = on(&home, "pack", &folder, &format!("{options} -y 2024"));
        assert_eq!(run.code, Some(0), "{options}: {}", run.err);
        assert!(run.err.contains("Packed 1 page into "), "{}", run.err);
        assert!(!run.err.contains("replacing"), "{}", run.err);
        assert!(work.path().join(name).is_file(), "{options}");
    }
    assert_eq!(names(work.path()).len(), 8);

    let zone = jiff::tz::TimeZone::fixed(jiff::tz::offset(-8));
    let year = jiff::Timestamp::now().to_zoned_datetime(zone).year();
    assert_eq!(on(&home, "pack", &folder, "-t Now -vol 1").code, Some(0));
    let name = format!("Now v01 ({year}) (Digital) (nao).cbz");
    assert!(work.path().join(name).is_file());
}

#[test]
fn pack_modes() {
    let home = TempDir::new().unwrap();
    let work = work(&["book/p10.png", "book/p2.png", "book/p1.png"]);
    let folder = work.path().join("book");
    let pack = |mode: &str| {
        let options = format!("-t A/B -vol 1 -y 2024 -e a@b.c -m {mode}");
        let run = on(&home, "pack", &folder, &options);
        assert_eq!(run.code, Some(0), "{mode}: {}", run.err);
        run.err
    };
    let output = |mode: &str| {
        work.path()
            .join(format!("A／B v01 (2024) (Digital) (nao).{mode}"))
    };

    pack("cbz");
    assert_eq!(entries(&output("cbz")), ["p1.png", "p2.png", "p10.png"]);
    assert_eq!(comment(&output("cbz")).as_deref(), Some("a@b.c"));
    fs::write(output("cbz"), "old").unwrap();
    assert!(pack("cbz").contains("replacing the old file"));
    assert_eq!(entries(&output("cbz")).len(), 3);

    let cb7 = pack("cb7");
    assert_eq!(cb7.matches("cannot hold a comment").count(), 1, "{cb7}");
    let source = nmanga_core::archive::Source::open(output("cb7")).unwrap();
    assert_eq!(source.images().len(), 3);

    pack("epub");
    assert_eq!(comment(&output("epub")).as_deref(), Some("a@b.c"));
    let mut package = String::new();
    let mut epub = zip(&output("epub"));
    let mut entry = epub.by_name("OEBPS/content.opf").unwrap();
    std::io::Read::read_to_string(&mut entry, &mut package).unwrap();
    assert!(package.contains(">A/B</dc:title>"), "{package}");
}

#[test]
fn pack_refuses() {
    let home = TempDir::new().unwrap();
    let work = work(&["book/p1.png", "empty/notes.txt"]);
    let book = work.path().join("book");
    for (path, options, code, message) in [
        (
            &book,
            "-t T -vol 1 -m raw",
            2,
            "is not one of 'cbz', 'cb7', 'epub'",
        ),
        (&book, "-t T", 2, "-vol or a chapter"),
        (&book, "-vol 1", 2, "--title"),
        (&book.join("p1.png"), "-t T -vol 1", 2, "not a folder"),
        (&work.path().join("empty"), "-t T -vol 1", 1, "no images in"),
    ] {
        let run = on(&home, "pack", path, options);
        assert_eq!(run.code, Some(code), "{options}: {}", run.err);
        assert!(run.err.contains(message), "{}", run.err);
    }
    assert_eq!(names(work.path()), ["book", "empty"]);
}

#[test]
fn packepub_writes_an_epub() {
    let home = TempDir::new().unwrap();
    let work = work(&[
        "book/OEBPS/Images/p2.png",
        "book/OEBPS/Images/.DS_Store",
        "book/OEBPS/Images/Thumbs.db",
        "book/__MACOSX/p2.png",
        "book/META-INF/container.xml",
        "book/mimetype",
    ]);
    let folder = work.path().join("book");
    // The middle of 2001, so that the year is the same in every time zone.
    let old = nmanga_core::times::unix_time(993_000_000).unwrap();
    nmanga_core::times::set_file_times(&folder.join("OEBPS/Images/p2.png"), old).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        symlink(folder.join("OEBPS/Images/p2.png"), folder.join("link.png")).unwrap();
        symlink(folder.join("OEBPS"), folder.join("linked")).unwrap();
    }

    let pack = || on(&home, "packepub", &folder, "-t A/B -s Src -vol 1-2");
    let first = pack();
    assert_eq!(first.code, Some(0), "{}", first.err);
    let epub = work.path().join("A／B v01-02 [Src] [nao].epub");
    let bytes = fs::read(&epub).unwrap();
    assert!(bytes.starts_with(b"PK\x03\x04"));
    // Stored, without an extra field.
    assert_eq!(bytes[8..10], [0, 0]);
    assert_eq!(bytes[28..30], [0, 0]);
    assert_eq!(&bytes[30..58], b"mimetypeapplication/epub+zip");

    let mut expected = vec!["mimetype", "META-INF/container.xml", "OEBPS/Images/p2.png"];
    if cfg!(unix) {
        expected.push("link.png");
        assert!(
            first.err.contains("left out 1 linked folder"),
            "{}",
            first.err
        );
    }
    assert_eq!(entries(&epub), expected);
    let year = zip(&epub)
        .by_name("OEBPS/Images/p2.png")
        .unwrap()
        .last_modified()
        .unwrap()
        .year();
    assert_eq!(year, 2001);

    assert!(pack().err.contains("replacing the old file"));
}

#[test]
fn packepub_refuses() {
    let home = TempDir::new().unwrap();
    let work = work(&["book/OEBPS/p1.png"]);
    let folder = work.path().join("book");
    let invalid = on(&home, "packepub", &folder, "-t T -s S -vol 1");
    assert_eq!(invalid.code, Some(1));
    assert!(
        invalid.err.contains("nothing was written"),
        "{}",
        invalid.err
    );
    assert!(
        invalid.err.contains("META-INF/container.xml"),
        "{}",
        invalid.err
    );
    for options in ["-t T -s S", "-t T -vol 1"] {
        let run = on(&home, "packepub", &folder, options);
        assert_eq!(run.code, Some(2), "{options}: {}", run.err);
    }
    assert_eq!(names(work.path()), ["book"]);
}

#[test]
fn packcomment_saves_the_comment() {
    let home = TempDir::new().unwrap();
    let work = work(&["book/p1.png"]);
    let folder = work.path().join("book");
    for mode in ["cbz", "cb7"] {
        let options = format!("-t T -vol 1 -y 2024 -m {mode}");
        assert_eq!(on(&home, "pack", &folder, &options).code, Some(0));
    }
    let cbz = work.path().join("T v01 (2024) (Digital) (nao).cbz");

    let add = on(&home, "packcomment", &cbz, "-c hello");
    assert_eq!(add.code, Some(0), "{}", add.err);
    assert_eq!(comment(&cbz).as_deref(), Some("hello"));
    for options in ["", "-c other --remove"] {
        let run = on(&home, "packcomment", &cbz, options);
        assert_eq!(run.code, Some(2), "{options}: {}", run.err);
    }
    assert_eq!(comment(&cbz).as_deref(), Some("hello"));
    assert_eq!(on(&home, "packcomment", &cbz, "--remove").code, Some(0));
    assert_eq!(comment(&cbz), None);

    let cb7 = cbz.with_extension("cb7");
    let before = fs::read(&cb7).unwrap();
    let refused = on(&home, "packcomment", &cb7, "-c x");
    assert_eq!(refused.code, Some(1));
    assert!(refused.err.contains("only a zip"), "{}", refused.err);
    assert_eq!(fs::read(&cb7).unwrap(), before);
    assert_eq!(on(&home, "packcomment", &folder, "-c x").code, Some(2));
}

#[test]
fn timewizard_sets_the_times() {
    let home = TempDir::new().unwrap();
    let work = work(&["book/p1.png", "book/p2.png", "book/notes.txt"]);
    let folder = work.path().join("book");
    let times = |path: &Path| {
        let metadata = fs::metadata(path).unwrap();
        (metadata.modified().unwrap(), metadata.accessed().unwrap())
    };
    let at = |seconds| {
        let time = nmanga_core::times::unix_time(seconds).unwrap();
        (time, time)
    };
    let untouched = times(&folder.join("notes.txt")).0;

    for (options, seconds) in [("-t 1000000000", 1_000_000_000), ("-t -100", -100)] {
        let run = on(&home, "timewizard", &folder, options);
        assert_eq!(run.code, Some(0), "{}", run.err);
        assert!(run.err.contains("of 2 files"), "{}", run.err);
        assert_eq!(times(&folder.join("p1.png")), at(seconds));
        assert_eq!(times(&folder.join("p2.png")), at(seconds));
        assert_eq!(times(&folder.join("notes.txt")).0, untouched);
    }

    assert_eq!(on(&home, "pack", &folder, "-t T -vol 1 -y 1").code, Some(0));
    let cbz = work.path().join("T v01 (1) (Digital) (nao).cbz");
    assert_eq!(on(&home, "timewizard", &cbz, "-t 5").code, Some(0));
    assert_eq!(times(&cbz), at(5));
}

#[test]
fn timewizard_refuses() {
    let home = TempDir::new().unwrap();
    let work = work(&["empty/notes.txt"]);
    let notes = work.path().join("empty/notes.txt");
    let before = fs::metadata(&notes).unwrap().modified().unwrap();
    for (path, options, code, message) in [
        (&notes, "-t 1", 1, "nothing was changed"),
        (&work.path().join("empty"), "-t 1", 1, "no images in"),
        (&notes, "", 2, "--timestamp"),
        (&notes, "-t soon", 2, "soon"),
    ] {
        let run = on(&home, "timewizard", path, options);
        assert_eq!(run.code, Some(code), "{options}: {}", run.err);
        assert!(run.err.contains(message), "{}", run.err);
    }
    assert_eq!(fs::metadata(&notes).unwrap().modified().unwrap(), before);
}

#[cfg(unix)]
#[test]
fn an_unreadable_page() {
    use std::os::unix::fs::PermissionsExt;

    let home = TempDir::new().unwrap();
    let work = work(&["book/p1.png", "book/p2.png", "book/p3.png"]);
    let folder = work.path().join("book");
    let page = folder.join("p2.png");
    fs::set_permissions(&page, fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads it anyway.
    if fs::File::open(&page).is_ok() {
        return;
    }

    let pack = on(&home, "pack", &folder, "-t T -vol 1");
    assert_eq!(pack.code, Some(1));
    for part in ["nothing was written", "p2.png", "Permission denied", "at "] {
        assert!(pack.err.contains(part), "{}", pack.err);
    }
    assert_eq!(names(work.path()), ["book"]);

    // The other pages are still done.
    let wizard = on(&home, "timewizard", &folder, "-t 5");
    assert_eq!(wizard.code, Some(1));
    assert!(wizard.err.contains("2 of 3 files"), "{}", wizard.err);
    let third = fs::metadata(folder.join("p3.png")).unwrap();
    assert_eq!(
        Some(third.modified().unwrap()),
        nmanga_core::times::unix_time(5)
    );
}

/// Runs `args` in `dir`, and presses Ctrl+C once the names in it are not the ones from before.
#[cfg(unix)]
fn interrupt(home: &TempDir, dir: &Path, args: &[&str]) -> Run {
    use std::time::{Duration, Instant};

    let before = names(dir);
    let mut command = command(home, args);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let start = Instant::now();
    while names(dir) == before {
        assert!(child.try_wait().unwrap().is_none(), "it ended at once");
        assert!(start.elapsed() < Duration::from_secs(30), "nothing started");
        std::thread::sleep(Duration::from_millis(5));
    }
    let id = child.id().to_string();
    let sent = Command::new("/bin/kill").args(["-INT", &id]).status();
    assert!(sent.unwrap().success());
    let Output {
        status,
        stdout,
        stderr,
    } = child.wait_with_output().unwrap();
    Run {
        code: status.code(),
        out: String::from_utf8(stdout).unwrap(),
        err: String::from_utf8(stderr).unwrap(),
    }
}

#[cfg(unix)]
#[test]
fn ctrl_c_leaves_nothing_behind() {
    let home = TempDir::new().unwrap();
    let dir = home.path().join("work");
    // One file under many names, so that it takes long and needs little space.
    let page = home.path().join("page");
    fs::write(&page, vec![0; 4 << 20]).unwrap();
    let pages = |folder: &str, count: usize, name: &dyn Fn(usize) -> String| {
        fs::create_dir_all(dir.join(folder)).unwrap();
        for at in 1..=count {
            fs::hard_link(&page, dir.join(folder).join(name(at))).unwrap();
        }
    };
    pages("many", 900, &|at| format!("p{at:04}.png"));
    pages("few", 60, &|at| format!("S - c001 (v01) - p{at:03}.png"));
    pages("book", 900, &|at| format!("p{at:04}.png"));
    fs::create_dir(dir.join("book/META-INF")).unwrap();
    fs::write(dir.join("book/META-INF/container.xml"), "x").unwrap();
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let pack = |folder: &str, title: &'static str| {
        let args = ["pack", folder, "-t", title, "-vol", "1", "-y", "2026"];
        args.map(str::to_owned).to_vec()
    };

    // An archive from before gets its name back.
    let packed = run(
        &home,
        &pack(&path("few"), "S")
            .iter()
            .map(|a| &**a)
            .collect::<Vec<_>>(),
    );
    assert_eq!(packed.code, Some(0), "{}", packed.err);
    let archives: Vec<_> = names(&dir)
        .into_iter()
        .filter(|n| n.ends_with(".cbz"))
        .collect();
    let [first] = &archives[..] else {
        panic!("{archives:?}");
    };
    let second = "S v02 (2026).cbz";
    fs::copy(dir.join(first), dir.join(second)).unwrap();
    let old = fs::read(dir.join(first)).unwrap();
    let before = names(&dir);

    let epub = ["packepub", &path("book"), "-t", "S", "-s", "X", "-vol", "1"];
    for (args, message) in [
        (pack(&path("many"), "S"), "Stopped, nothing was written"),
        (
            epub.map(str::to_owned).to_vec(),
            "Stopped, nothing was written",
        ),
        (
            vec!["merge".to_owned(), path(first), path(second)],
            "Stopped, nothing was merged",
        ),
    ] {
        let args: Vec<&str> = args.iter().map(|arg| &**arg).collect();
        let run = interrupt(&home, &dir, &args);
        assert_eq!(run.code, Some(130), "{args:?}: {}", run.err);
        assert!(run.err.contains(message), "{args:?}: {}", run.err);
        assert_eq!(names(&dir), before, "{args:?}");
    }
    assert!(fs::read(dir.join(first)).unwrap() == old);

    let split = interrupt(&home, &dir, &["autosplit", &path(first), "-t", "S"]);
    assert_eq!(split.code, Some(130), "{}", split.err);
    assert!(
        split.err.contains("no chapter was written"),
        "{}",
        split.err
    );
    assert_eq!(names(&dir.join("v01")), Vec::<String>::new());
}

#[cfg(unix)]
#[test]
fn ctrl_c_finishes_the_pages_that_were_started() {
    let home = TempDir::new().unwrap();
    let dir = home.path().join("work");
    let pages = dir.join("pages");
    fs::create_dir_all(&pages).unwrap();
    let page = nmanga_image::codec::white_png((1500, 2000)).unwrap();
    for at in 0..400 {
        fs::write(pages.join(format!("p{at:03}.png")), &page).unwrap();
    }
    // Made before, as a new folder only says that it is about to start.
    let out = dir.join("out");
    fs::create_dir(&out).unwrap();
    let args = [
        "jpegify",
        pages.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
    ];
    let run = interrupt(&home, &out, &args);
    assert_eq!(run.code, Some(130), "{}", run.err);
    assert!(run.err.contains(" of 400 were done"), "{}", run.err);
    // No temporary file, and no half page.
    let done = names(&out);
    assert!(done.len() < 400);
    assert!(done.iter().all(|name| name.ends_with(".jpg")), "{done:?}");
    assert!(run.err.contains(&format!("Stopped, {} of", done.len())));
}

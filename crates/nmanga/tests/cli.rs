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
        assert!(run.out.contains("-h, --help"), "{args:?}");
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
            .starts_with("● error: `5x8ft` does not work for `<PAGE_SIZE>`\n  use physical"),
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
    }
}

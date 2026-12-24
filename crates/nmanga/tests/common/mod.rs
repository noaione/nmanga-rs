//! Runs the binary with an empty environment and a temporary home, as `cli.rs` does.

// Each test file uses its own part of this.
#![allow(dead_code)]

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use tempfile::TempDir;

/// A 2x2 gray PNG, which can also be tagged.
pub const PNG: &str = concat!(
    "89504e470d0a1a0a0000000d494844520000000200000002080000000057dd52f80000000e494441",
    "5478da6310486058f001000406020102aadecf0000000049454e44ae426082",
);

pub fn png() -> Vec<u8> {
    bytes(PNG)
}

/// What a string of hex digits stands for.
pub fn bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
        .collect()
}

/// A temporary folder holding `files`, each a tagged-able PNG.
pub fn work(files: &[&str]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for file in files {
        let path = dir.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, png()).unwrap();
    }
    dir
}

/// A `.ummodel` package of the smallest ESRGAN: one block and no upscaling, all zeros.
pub const MODEL: &[u8] = include_bytes!("../data/esrgan.ummodel");

/// An OGSOV pack that says about every page that is not exactly gray that it is in color, or not.
pub fn color_model(path: &Path, color: bool) {
    let bias = if color { 10f32 } else { -10.0 };
    let mut data = b"MCLR\x01\0\0\0OGSV\x01\0\0\0".to_vec();
    data.extend(256u32.to_le_bytes());
    for _ in 0..5 {
        data.resize(data.len() + 4 * (32 * 512 + 512 + 512 * 512 + 512 + 512), 0);
        data.extend(bias.to_le_bytes());
    }
    data.extend(1u32.to_le_bytes());
    data.extend((1u32 << 24).to_le_bytes());
    fs::write(path, data).unwrap();
}

/// The names in `dir`, sorted.
pub fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// The entries of a zip in the order they were written.
pub fn entries(path: &Path) -> Vec<String> {
    let mut zip = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    (0..zip.len())
        .map(|index| zip.by_index(index).unwrap().name().unwrap().into_owned())
        .collect()
}

pub struct Run {
    pub code: Option<i32>,
    pub out: String,
    pub err: String,
}

fn isolated(program: &Path, home: &TempDir) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .current_dir(home.path())
        .stdin(Stdio::null());
    for variable in ["HOME", "APPDATA", "USERPROFILE"] {
        command.env(variable, home.path());
    }
    if let Some(root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", root);
    }
    command
}

fn finish(mut command: Command) -> Run {
    let output = command.output().unwrap();
    Run {
        code: output.status.code(),
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

/// Runs `command` on `paths`, with `options` split at spaces.
pub fn on(home: &TempDir, command: &str, paths: &[&Path], options: &str) -> Run {
    let mut run = isolated(Path::new(env!("CARGO_BIN_EXE_nmanga")), home);
    run.arg(command)
        .args(paths)
        .args(options.split_whitespace());
    finish(run)
}

/// For calling what a command does once its questions are answered. In the test this gives
/// `None` after running the test `name` again in a child, and then everything it printed.
pub fn in_child(name: &str) -> Option<String> {
    const CHILD: &str = "NMANGA_TEST_CHILD";
    if std::env::var_os(CHILD).is_some() {
        return None;
    }
    let home = TempDir::new().unwrap();
    let mut command = isolated(&std::env::current_exe().unwrap(), &home);
    command
        .args([name, "--exact", "--nocapture"])
        .env(CHILD, "1");
    let run = finish(command);
    assert_eq!(run.code, Some(0), "{}\n{}", run.out, run.err);
    assert!(run.out.contains("1 passed"), "{}", run.out);
    Some(run.out + &run.err)
}

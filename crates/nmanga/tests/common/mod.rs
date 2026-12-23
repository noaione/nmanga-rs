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

/// A SafeTensors checkpoint of the smallest ESRGAN: one block and no upscaling, all zeros.
pub fn checkpoint() -> Vec<u8> {
    let mut convs = vec![("model.0".to_string(), 3, 16)];
    for rdb in 1..=3 {
        for conv in 1..=5 {
            let name = format!("model.1.sub.0.RDB{rdb}.conv{conv}.0");
            let out = if conv == 5 { 16 } else { 8 };
            convs.push((name, 16 + (conv - 1) * 8, out));
        }
    }
    for (name, out) in [("model.1.sub.1", 16), ("model.2", 16), ("model.4", 3)] {
        convs.push((name.into(), 16, out));
    }

    let mut header = serde_json::Map::new();
    let mut end = 0;
    for (name, input, output) in convs {
        for (part, shape) in [
            ("weight", vec![output, input, 3, 3]),
            ("bias", vec![output]),
        ] {
            let start = end;
            end += shape.iter().product::<usize>() * 4;
            header.insert(
                format!("{name}.{part}"),
                serde_json::json!({"dtype": "F32", "shape": shape, "data_offsets": [start, end]}),
            );
        }
    }
    let header = serde_json::to_vec(&header).unwrap();
    let mut file = (header.len() as u64).to_le_bytes().to_vec();
    file.extend(header);
    file.resize(file.len() + end, 0);
    file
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

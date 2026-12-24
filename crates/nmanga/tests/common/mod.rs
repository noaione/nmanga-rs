//! Runs the binary with an empty environment and a temporary home, as `cli.rs` does.

// Each test file uses its own part of this.
#![allow(dead_code)]

use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use tempfile::TempDir;
use zip::ZipWriter;
use zip::write::SimpleFileOptions;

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

/// A PDF of `objects`, which are numbered from 1. The first one is the catalog. Each character is
/// one byte, also those above 127.
pub fn pdf_file(objects: &[String]) -> Vec<u8> {
    let mut data = "%PDF-1.5\n".to_owned();
    let mut table = format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
    for (at, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", data.chars().count());
        data += &format!("{} 0 obj\n{object}\nendobj\n", at + 1);
    }
    let start = data.chars().count();
    let id = "<30313233343536373839616263646566>";
    data += &format!(
        "{table}trailer\n<</Size {} /Root 1 0 R /ID [{id} {id}]>>\nstartxref\n{start}\n%%EOF\n",
        objects.len() + 1
    );
    data.chars().map(|byte| byte as u8).collect()
}

/// A page tree with `tree` in its root, and the given pages. The first page is object 3, and
/// `others` come after the last page.
pub fn document(tree: &str, pages: &[&str], others: &[&str]) -> Vec<u8> {
    let kids: Vec<String> = (0..pages.len())
        .map(|at| format!("{} 0 R", at + 3))
        .collect();
    let mut objects = vec![
        "<</Type /Catalog /Pages 2 0 R>>".to_owned(),
        format!(
            "<</Type /Pages /Count {} /Kids [{}] {tree}>>",
            kids.len(),
            kids.join(" ")
        ),
    ];
    let page = |page: &&str| format!("<</Type /Page /Parent 2 0 R {page}>>");
    objects.extend(pages.iter().map(page));
    objects.extend(others.iter().map(|&object| object.to_owned()));
    pdf_file(&objects)
}

/// A stream with the given entries in its dictionary.
pub fn stream(about: &str, data: &str) -> String {
    let length = data.chars().count();
    format!("<<{about} /Length {length}>>\nstream\n{data}\nendstream")
}

/// Zips `files` into an EPUB.
pub fn epub_file(path: &Path, files: &[(&str, Vec<u8>)]) {
    let mut zip = ZipWriter::new(File::create(path).unwrap());
    for (name, data) in files {
        zip.start_file(*name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap();
}

pub const CONTAINER: &str = r#"<?xml version="1.0"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="other.pdf" media-type="application/pdf"/>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;

/// A package document with a spine of `pages`, named from `OEBPS`.
pub fn package(pages: &[&str], images: &[(&str, &str)], modified: &str) -> Vec<u8> {
    let mut manifest = String::new();
    let mut spine = String::new();
    for (at, page) in pages.iter().enumerate() {
        manifest += &format!(
            "    <item id=\"p{at}\" href=\"{page}\" media-type=\"application/xhtml+xml\"/>\n"
        );
        spine += &format!("    <itemref idref=\"p{at}\"/>\n");
    }
    for (at, (image, kind)) in images.iter().enumerate() {
        manifest += &format!("    <item id=\"i{at}\" href=\"{image}\" media-type=\"{kind}\"/>\n");
    }
    format!(
        "<?xml version=\"1.0\"?>\n<package xmlns=\"http://www.idpf.org/2007/opf\">\n  \
         <metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n    <dc:title>本</dc:title>\n    \
         <meta property=\"dcterms:modified\">{modified}</meta>\n    \
         <dc:date>{modified}</dc:date>\n  </metadata>\n  <manifest>\n{manifest}  </manifest>\n  \
         <spine>\n{spine}  </spine>\n</package>\n"
    )
    .into_bytes()
}

pub fn xhtml(body: &str) -> Vec<u8> {
    format!(
        "\u{feff}<?xml version=\"1.0\"?>\r\n<!DOCTYPE html>\r\n\
         <html xmlns=\"http://www.w3.org/1999/xhtml\">\r\n<head><title>Title</title></head>\r\n\
         <body>{body}</body>\r\n</html>\r\n"
    )
    .into_bytes()
}

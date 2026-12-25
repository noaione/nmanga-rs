use std::io::Read;

use sevenz_rust2::{ArchiveReader, Password};
use tempfile::TempDir;
use zip::ZipArchive;

use super::*;

/// A PNG up to its pixels, which is all that reading a size needs.
fn png(width: u32, height: u32) -> Vec<u8> {
    let mut data = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
    data.extend(width.to_be_bytes());
    data.extend(height.to_be_bytes());
    data.extend(b"\x08\0\0\0\0\0\0\0\0\0\0\0\0IDAT");
    data
}

fn exporter(dir: &TempDir, name: &str, format: ExportFormat) -> Exporter {
    Exporter::new(dir.path().join(name), format, 5, "Title").unwrap()
}

fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Every entry of the output in the order it was written, folders sorted by name.
fn read_back(path: &Path, format: ExportFormat) -> Vec<(String, Vec<u8>)> {
    match format {
        ExportFormat::Folder => listing(path)
            .into_iter()
            .map(|name| (name.clone(), fs::read(path.join(name)).unwrap()))
            .collect(),
        ExportFormat::Cb7 => {
            let mut reader = ArchiveReader::open(path, Password::empty()).unwrap();
            let names: Vec<String> = reader
                .archive()
                .files
                .iter()
                .map(|entry| entry.name.clone())
                .collect();
            names
                .into_iter()
                .map(|name| (name.clone(), reader.read_file(&name).unwrap()))
                .collect()
        }
        ExportFormat::Cbz | ExportFormat::Epub => {
            let mut zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
            (0..zip.len())
                .map(|index| {
                    let mut entry = zip.by_index(index).unwrap();
                    let mut data = Vec::new();
                    entry.read_to_end(&mut data).unwrap();
                    (entry.name().unwrap().into_owned(), data)
                })
                .collect()
        }
    }
}

#[test]
fn formats_are_read_and_shown_as_words() {
    for word in ["folder", "cbz", "cb7", "epub"] {
        assert_eq!(word.parse::<ExportFormat>().unwrap().to_string(), word);
    }
    assert_eq!("CBZ".parse::<ExportFormat>().unwrap(), ExportFormat::Cbz);
    assert!("rar".parse::<ExportFormat>().is_err());
}

#[test]
fn every_format_holds_the_images() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("source.png");
    fs::write(&source, png(20, 30)).unwrap();

    for format in ExportFormat::ALL {
        for level in [0, 9] {
            let path = dir.path().join(format!("v1.0 {format} {level}.{format}"));
            let mut out = Exporter::new(&path, format, level, "Title").unwrap();
            out.add_bytes("some/where\\p001.png", &png(10, 30)).unwrap();
            out.add_file("p002.png", &source).unwrap();
            assert_eq!(out.finish().unwrap().path, path);

            let entries = read_back(&path, format);
            let prefix = if format == ExportFormat::Epub {
                "OEBPS/Images/"
            } else {
                ""
            };
            for (name, data) in [("p001.png", png(10, 30)), ("p002.png", png(20, 30))] {
                let entry = (format!("{prefix}{name}"), data);
                assert!(entries.contains(&entry), "{format}: {name}");
            }
            if format != ExportFormat::Epub {
                assert_eq!(entries.len(), 2, "{format}");
            } else if level == 0 {
                // The images are stored, and the text is not.
                let mut zip = ZipArchive::new(File::open(&path).unwrap()).unwrap();
                for (name, method) in [
                    ("OEBPS/Images/p001.png", CompressionMethod::Stored),
                    ("OEBPS/Text/page_00001.xhtml", CompressionMethod::Deflated),
                ] {
                    assert_eq!(zip.by_name(name).unwrap().compression(), method, "{name}");
                }
            }
        }
    }
    // No temporary files are left.
    assert!(
        !listing(dir.path())
            .iter()
            .any(|name| name.ends_with(".tmp"))
    );
}

#[test]
fn a_copy_is_the_same_file_with_its_date() {
    let dir = TempDir::new().unwrap();
    let path = |name: &str| dir.path().join(name);
    fs::write(path("a"), "new").unwrap();
    fs::write(path("b"), "old and longer").unwrap();
    let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    set_file_times(&path("a"), time).unwrap();
    for to in ["b", "c"] {
        copy_file(&path("a"), &path(to)).unwrap();
        assert_eq!(fs::read(path(to)).unwrap(), b"new", "{to}");
        let metadata = fs::metadata(path(to)).unwrap();
        assert_eq!(metadata.modified().unwrap(), time, "{to}");
    }
    assert!(copy_file(&path("none"), &path("b")).is_err());
    assert_eq!(listing(dir.path()), ["a", "b", "c"]);
}

#[test]
fn archives_keep_the_dates_of_files() {
    let dir = TempDir::new().unwrap();
    let source = dir.path().join("source.png");
    fs::write(&source, png(20, 30)).unwrap();
    // Even seconds, because that is all a zip can hold.
    let date = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    let ancient = SystemTime::UNIX_EPOCH;

    for (time, year) in [(date, 2020), (ancient, 1980)] {
        let file = File::options().write(true).open(&source).unwrap();
        file.set_modified(time).unwrap();
        let mut out = exporter(&dir, "out.cbz", ExportFormat::Cbz);
        out.add_file("p001.png", &source).unwrap();
        out.add_bytes("p002.png", &png(1, 1)).unwrap();
        let mut zip = ZipArchive::new(File::open(out.finish().unwrap().path).unwrap()).unwrap();
        let modified = zip.by_index(0).unwrap().last_modified().unwrap();
        assert_eq!(modified.year(), year);
        if year == 2020 {
            assert_eq!(modified, zip_date(date));
        }
        assert!(zip.by_index(1).unwrap().last_modified().unwrap().year() > 2020);

        let mut out = exporter(&dir, "out.cb7", ExportFormat::Cb7);
        out.add_file("p001.png", &source).unwrap();
        let reader = ArchiveReader::open(out.finish().unwrap().path, Password::empty()).unwrap();
        let entry = &reader.archive().files[0];
        assert!(entry.has_last_modified_date);
        assert_eq!(SystemTime::from(entry.last_modified_date), time);
    }
}

#[test]
fn comments_go_in_zip_archives() {
    let dir = TempDir::new().unwrap();
    for format in ExportFormat::ALL {
        let mut out = exporter(&dir, &format!("out.{format}"), format);
        out.set_comment("mail@example.com").unwrap();
        out.add_bytes("p001.png", &png(10, 30)).unwrap();
        let path = out.finish().unwrap().path;

        if matches!(format, ExportFormat::Cbz | ExportFormat::Epub) {
            let zip = ZipArchive::new(File::open(path).unwrap()).unwrap();
            assert_eq!(zip.comment(), b"mail@example.com");
        } else {
            assert_eq!(read_back(&path, format).len(), 1);
        }
    }
}

#[test]
fn a_name_used_twice_is_an_error() {
    let dir = TempDir::new().unwrap();
    for format in ExportFormat::ALL {
        let mut out = exporter(&dir, &format!("out.{format}"), format);
        out.add_bytes("a/P001.png", &png(10, 30)).unwrap();
        let error = out.add_bytes("b/p001.PNG", &png(11, 30)).unwrap_err();
        assert!(matches!(error, ExportError::DuplicateName { .. }));
        assert!(error.to_string().contains("p001.PNG"), "{error}");
        let path = out.finish().unwrap().path;

        let entries = read_back(&path, format);
        let pages = entries.iter().filter(|(_, data)| data.starts_with(b"\x89"));
        assert_eq!(pages.count(), 1, "{format}");
    }
}

#[test]
fn dropping_leaves_nothing_and_keeps_an_existing_file() {
    let dir = TempDir::new().unwrap();
    for format in [ExportFormat::Cbz, ExportFormat::Cb7, ExportFormat::Epub] {
        let name = format!("out.{format}");
        let mut out = exporter(&dir, &name, format);
        out.add_bytes("p001.png", &png(10, 30)).unwrap();
        assert!(!dir.path().join(&name).exists());
        drop(out);
        assert!(listing(dir.path()).is_empty(), "{format}");

        fs::write(dir.path().join(&name), b"old").unwrap();
        let mut out = exporter(&dir, &name, format);
        out.add_bytes("p001.png", &png(10, 30)).unwrap();
        drop(out);
        assert_eq!(fs::read(dir.path().join(&name)).unwrap(), b"old");
        assert_eq!(listing(dir.path()), std::slice::from_ref(&name));

        let mut out = exporter(&dir, &name, format);
        out.add_bytes("p001.png", &png(10, 30)).unwrap();
        let path = out.finish().unwrap().path;
        assert!(!read_back(&path, format).is_empty());
        assert_eq!(listing(dir.path()), [name]);
        fs::remove_file(path).unwrap();
    }
}

#[test]
fn in_place_keeps_the_old_file_until_the_end() {
    let dir = TempDir::new().unwrap();
    for format in [ExportFormat::Cbz, ExportFormat::Cb7, ExportFormat::Epub] {
        let name = format!("out.{format}");
        let path = dir.path().join(&name);
        let start = || {
            let mut out = Exporter::in_place(&path, format, 5, "Title").unwrap();
            out.add_bytes("p001.png", &png(10, 30)).unwrap();
            out
        };

        // Without an old file, nothing is left after a failure.
        let out = start();
        assert_eq!(listing(dir.path()), std::slice::from_ref(&name));
        drop(out);
        assert!(listing(dir.path()).is_empty(), "{format}");

        fs::write(&path, b"old").unwrap();
        let out = start();
        let [new, old] = &listing(dir.path())[..] else {
            panic!("{format}");
        };
        assert_eq!(*new, name);
        assert!(old.starts_with(&format!("{name}.old-")), "{old}");
        assert_eq!(fs::read(dir.path().join(old)).unwrap(), b"old");
        drop(out);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(listing(dir.path()), std::slice::from_ref(&name));

        let written = start().finish().unwrap();
        assert!(written.not_deleted.is_none());
        assert!(!read_back(&path, format).is_empty());
        assert_eq!(listing(dir.path()), [name]);
        fs::remove_file(path).unwrap();
    }

    let taken = dir.path().join("folder.cbz");
    fs::create_dir(&taken).unwrap();
    assert!(Exporter::in_place(&taken, ExportFormat::Cbz, 5, "").is_err());
    assert_eq!(listing(dir.path()), ["folder.cbz"]);

    // A file that cannot be deleted is reported. A folder stands in for one here.
    let old = OldFile {
        path: dir.path().join("out.cbz"),
        aside: Some(taken.clone()),
    };
    assert_eq!(old.delete().unwrap().0, taken);
}

#[test]
fn a_folder_is_only_added_to() {
    let dir = TempDir::new().unwrap();
    let folder = dir.path().join("out/v01");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("keep.txt"), b"keep").unwrap();
    fs::write(folder.join("p001.png"), b"old").unwrap();

    let mut out = Exporter::new(&folder, ExportFormat::Folder, 5, "").unwrap();
    out.add_bytes("p001.png", &png(10, 30)).unwrap();
    drop(out);

    assert_eq!(listing(&folder), ["keep.txt", "p001.png"]);
    assert_eq!(fs::read(folder.join("p001.png")).unwrap(), png(10, 30));
}

#[cfg(unix)]
#[test]
fn files_have_the_usual_permissions() {
    use std::os::unix::fs::PermissionsExt;

    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let dir = TempDir::new().unwrap();
    // Whatever the umask is, a file made the ordinary way shows it.
    let plain = dir.path().join("plain");
    fs::write(&plain, b"").unwrap();

    for format in ExportFormat::ALL {
        let mut out = exporter(&dir, &format!("out.{format}"), format);
        out.add_bytes("p001.png", &png(10, 30)).unwrap();
        let mut path = out.finish().unwrap().path;
        if format == ExportFormat::Folder {
            path.push("p001.png");
        }
        assert_eq!(mode(&path), mode(&plain), "{format}");
    }
}

#[test]
fn bad_input_is_refused() {
    let dir = TempDir::new().unwrap();
    let mut out = exporter(&dir, "out.cbz", ExportFormat::Cbz);
    for name in ["", ".", "..", "a/", "a/..", "a\\.", "a\0b"] {
        let error = out.add_bytes(name, b"x").unwrap_err();
        assert!(matches!(error, ExportError::BadName(_)), "{name:?}");
    }
    let missing = dir.path().join("missing.png");
    let error = out.add_file("p001.png", &missing).unwrap_err();
    assert!(error.to_string().contains("missing.png"), "{error}");
    // None of those stop the rest.
    out.add_bytes("p001.png", b"x").unwrap();
    out.finish().unwrap();

    let path = dir.path().join("x.epub");
    assert!(matches!(
        Exporter::new(&path, ExportFormat::Epub, 10, "Title"),
        Err(ExportError::Level(10))
    ));
    assert!(matches!(
        Exporter::new(&path, ExportFormat::Epub, 5, " "),
        Err(ExportError::MissingTitle(_))
    ));
    let mut out = exporter(&dir, "x.epub", ExportFormat::Epub);
    let error = out.add_bytes("broken.png", b"not an image").unwrap_err();
    assert!(matches!(error, ExportError::ImageSize(_)));
    assert!(error.to_string().contains("broken.png"), "{error}");
    assert!(matches!(out.finish(), Err(ExportError::NoPages(_))));
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn a_page_cut_short_is_never_published() {
    let dir = TempDir::new().unwrap();
    for format in [ExportFormat::Cbz, ExportFormat::Cb7] {
        let mut out = exporter(&dir, &format!("out.{format}"), format);
        // A folder opens like a file and then fails to read.
        let error = out.add_file("p001.png", dir.path()).unwrap_err();
        assert!(matches!(error, ExportError::Add { .. }), "{error}");
        assert!(matches!(out.finish(), Err(ExportError::Broken(_))));
        assert!(listing(dir.path()).is_empty(), "{format}");
    }
}

fn parse(data: &[u8]) -> roxmltree::Document<'_> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    roxmltree::Document::parse_with_options(std::str::from_utf8(data).unwrap(), options).unwrap()
}

fn elements<'a>(
    document: &'a roxmltree::Document<'a>,
    tag: &'a str,
) -> impl Iterator<Item = roxmltree::Node<'a, 'a>> {
    document
        .descendants()
        .filter(move |node| node.tag_name().name() == tag)
}

fn decode(link: &str) -> String {
    let mut parts = link.split('%');
    let mut bytes = parts.next().unwrap().as_bytes().to_vec();
    for part in parts {
        bytes.push(u8::from_str_radix(&part[..2], 16).unwrap());
        bytes.extend(&part.as_bytes()[2..]);
    }
    String::from_utf8(bytes).unwrap()
}

/// The names all end in `.png`, because the content decides.
#[test]
fn an_epub_declares_what_a_page_is() {
    let pages = [
        (
            "image/gif",
            concat!(
                "47494638396104000400910000ff000000ff000000ffffff002c000000000400040000020d044371",
                "0cc5111447301cc15005003b",
            ),
        ),
        (
            "image/webp",
            concat!(
                "524946463e000000574542505650382032000000d001009d012a1000100000c01225a00274ba01f8",
                "0003b000fef1dc8ffd8cdfa337e8cdfd803ffd5db7d6c1fd5db7fd594000",
            ),
        ),
        (
            "image/jxl",
            "ff0a0840b0120800100064004b188b1542816d6bfc026200909999b7db00062febf3eb4102",
        ),
        (
            "image/avif",
            concat!(
                "00000020667479706176696600000000617669666d6966316d6961664d413141000000eb6d657461",
                "000000000000002168646c7200000000000000007069637400000000000000000000000000000000",
                "0e7069746d0000000000010000001e696c6f63000000004400000100010000000100000113000000",
                "1b0000002869696e660000000000010000001a696e6665020000000001000061763031436f6c6f72",
                "000000006a697072700000004b6970636f0000001469737065000000000000000400000003000000",
                "107069786900000000030808080000000c617631438120000000000013636f6c726e636c78000100",
                "0d0006800000001769706d61000000000000000100010401028304000000236d64617412000a0838",
                "04798404341a40320d1000008bd641f1aed46b17bfe4",
            ),
        ),
    ];
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("x.epub");
    let mut out = exporter(&dir, "x.epub", ExportFormat::Epub);
    for (at, (_, hex)) in pages.iter().enumerate() {
        let data: Vec<u8> = (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect();
        out.add_bytes(&format!("p{at}.png"), &data).unwrap();
    }
    // A farbfeld image, which gambaran reads but no book can show.
    let error = out
        .add_bytes("p9.png", b"farbfeld\0\0\0\x01\0\0\0\x01\0\0\0\0\0\0\0\0")
        .unwrap_err();
    assert!(matches!(error, ExportError::ImageSize(_)));
    out.finish().unwrap();

    let entries = read_back(&path, ExportFormat::Epub);
    let (_, package) = entries
        .iter()
        .find(|(name, _)| name == "OEBPS/content.opf")
        .unwrap();
    let package = String::from_utf8_lossy(package);
    for (at, (media_type, _)) in pages.iter().enumerate() {
        let item = package
            .lines()
            .find(|line| line.contains(&format!("p{at}.png")))
            .unwrap();
        assert!(item.contains(media_type), "{item}");
    }
}

#[test]
fn an_epub_is_put_together_correctly() {
    let title = r#"Tom & "Jerry" <vol. 1.5>'s"#;
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("Mr. Title v1.5.epub");
    let mut out = Exporter::new(&path, ExportFormat::Epub, 5, title).unwrap();
    out.add_bytes("cover & <a> 'b' #1 100%.png", &png(1000, 1500))
        .unwrap();
    for (name, width) in [
        ("p2 \u{e9}?.png", 1000),
        ("p3.png", 1000),
        ("p4.png", 2000),
        ("p5.png", 1000),
        ("p6.png", 1920),
        ("p7.png", 1921),
    ] {
        out.add_bytes(name, &png(width, 1500)).unwrap();
    }
    out.finish().unwrap();

    // The first entry has to be readable at a fixed offset: stored, with no extra field.
    let raw = fs::read(&path).unwrap();
    assert_eq!(&raw[8..10], [0, 0]);
    assert_eq!(&raw[28..30], [0, 0]);
    assert_eq!(&raw[30..58], b"mimetypeapplication/epub+zip");

    let entries = read_back(&path, ExportFormat::Epub);
    let file = |name: &str| {
        let found = entries.iter().find(|(entry, _)| entry == name);
        &found
            .unwrap_or_else(|| panic!("{name} is not in the zip"))
            .1
    };
    for (name, data) in &entries {
        if name.ends_with(".xml") || name.ends_with(".xhtml") || name.ends_with(".opf") {
            parse(data);
        }
    }

    let package = parse(file("OEBPS/content.opf"));
    let text = |tag| elements(&package, tag).next().unwrap().text().unwrap();
    assert_eq!(text("title"), title);
    assert_eq!(text("date").len(), "2026-01-31".len());
    let modified = elements(&package, "meta")
        .find(|meta| meta.attribute("property") == Some("dcterms:modified"))
        .and_then(|meta| meta.text())
        .unwrap();
    assert!(modified.parse::<jiff::Timestamp>().is_ok(), "{modified}");
    assert_eq!(modified.len(), "2026-01-31T12:00:00Z".len());

    let mut ids = HashSet::new();
    for item in elements(&package, "item") {
        assert!(ids.insert(item.attribute("id").unwrap()));
        let href = decode(item.attribute("href").unwrap());
        file(&format!("OEBPS/{href}"));
    }
    let with = |property| {
        elements(&package, "item")
            .filter(|item| item.attribute("properties") == Some(property))
            .map(|item| item.attribute("id").unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(with("cover-image"), ["image-cover"]);
    assert_eq!(with("nav"), ["nav"]);
    assert_eq!(with("svg").len(), 7);

    let spine = elements(&package, "spine").next().unwrap();
    assert_eq!(spine.attribute("toc"), None);
    assert_eq!(spine.attribute("page-progression-direction"), Some("rtl"));
    let sides: Vec<&str> = elements(&package, "itemref")
        .map(|itemref| {
            assert!(ids.contains(itemref.attribute("idref").unwrap()));
            itemref.attribute("properties").unwrap()
        })
        .collect();
    assert_eq!(
        sides,
        [
            "rendition:page-spread-center",
            "page-spread-right",
            "page-spread-left",
            "rendition:page-spread-center",
            "page-spread-right",
            "page-spread-left",
            "rendition:page-spread-center",
        ]
    );

    let page = parse(file("OEBPS/Text/page_00002.xhtml"));
    let image = elements(&page, "image").next().unwrap();
    let link = image
        .attribute(("http://www.w3.org/1999/xlink", "href"))
        .unwrap();
    // `?` is not allowed in an EPUB file name.
    assert_eq!(decode(link), "../Images/p2 \u{e9}_.png");
    let heading = elements(&page, "title").next().unwrap().text().unwrap();
    assert_eq!(heading, format!("{title} - Page #2"));
}

#[test]
fn page_names_stay_in_order_past_999() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("long.epub");
    let mut out = Exporter::new(&path, ExportFormat::Epub, 0, "Long").unwrap();
    for number in 1..=1001 {
        out.add_bytes(&format!("{number}.png"), &png(10, 30))
            .unwrap();
    }
    out.finish().unwrap();

    let pages: Vec<String> = read_back(&path, ExportFormat::Epub)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name.starts_with("OEBPS/Text/"))
        .collect();
    assert_eq!(pages.len(), 1001);
    assert!(pages.is_sorted_by(|a, b| a < b));
}

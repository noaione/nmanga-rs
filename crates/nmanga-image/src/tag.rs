//! Release tags, written through `prasasti-gambar`.

use std::fs;
use std::io::{self, Cursor};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use jiff::Timestamp;
use prasasti_gambar::{Edit, EditPlan, Group, TagSelector, WriteOptions, rewrite, rewrite_path};

/// The extensions of the formats whose metadata can be rewritten.
const TAG_EXTENSIONS: [&str; 8] = ["jpg", "jpeg", "png", "webp", "tif", "tiff", "avif", "jxl"];

/// The PNG textual chunks that carry a date.
const PNG_DATE_TAGS: [&str; 3] = ["CreationTime", "CreateDate", "ModDate"];

/// Why the tags of an image were not changed. It is as it was.
#[derive(Debug, thiserror::Error)]
pub enum TagError {
    #[error(
        "cannot change the tags of {}, only those of {} files",
        .0.display(),
        TAG_EXTENSIONS.join(", ")
    )]
    Unsupported(PathBuf),
    #[error("cannot change the tags of {}: {error}", path.display())]
    Failed {
        path: PathBuf,
        #[source]
        // Boxed, because it is large.
        error: Box<prasasti_gambar::Error>,
    },
}

/// Whether [`tag_image`] and [`strip_image`] take this file, going by its extension.
pub fn can_tag(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        TAG_EXTENSIONS
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

/// Write the release title and address into an image in place, and tell whether it changed.
///
/// The pixels and the file times stay. The new file is written next to the old one and renamed
/// over it. A bare JPEG XL codestream is wrapped in a container, which metadata needs.
pub fn tag_image(path: &Path, title: &str, email: &str) -> Result<bool, TagError> {
    let modified = fs::metadata(path).and_then(|metadata| metadata.modified());
    let plan =
        release_plan(path, title, email, modified).map_err(|error| failed(path, error.into()))?;
    change(path, &plan)
}

/// [`tag_image`] for the contents of a file named `name`, which was last written at `modified`.
pub fn tag_bytes(
    name: &Path,
    data: &[u8],
    title: &str,
    email: &str,
    modified: SystemTime,
) -> Result<Vec<u8>, TagError> {
    if !can_tag(name) {
        return Err(TagError::Unsupported(name.to_path_buf()));
    }
    let plan = release_plan(name, title, email, Ok(modified))
        .map_err(|error| failed(name, error.into()))?;
    let mut tagged = Vec::new();
    rewrite(&mut Cursor::new(data), &mut tagged, &plan, &write_options())
        .map_err(|error| failed(name, error))?;
    Ok(tagged)
}

fn release_plan(
    name: &Path,
    title: &str,
    email: &str,
    modified: io::Result<SystemTime>,
) -> io::Result<EditPlan> {
    // The `XP` tags are what Windows Explorer shows, the others are read everywhere else.
    let mut edits = vec![
        (Group::Ifd0, "Artist", email),
        (Group::Ifd0, "XPAuthor", email),
        (Group::Ifd0, "XPComment", email),
        (Group::Xmp, "Creator", email),
        (Group::Ifd0, "ImageDescription", title),
        (Group::Ifd0, "XPTitle", title),
        (Group::Xmp, "Title", title),
        (Group::Xmp, "Description", title),
    ];
    let date;
    if name
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
    {
        date = utc_date(modified?)?;
        edits.extend(PNG_DATE_TAGS.map(|name| (Group::Png, name, date.as_str())));
    }
    let mut plan = EditPlan::default();
    for (group, name, value) in edits {
        plan.push(Edit::set(TagSelector::qualified(group, name), value));
    }
    Ok(plan)
}

/// Remove all metadata from an image in place, and tell whether it changed.
///
/// `keep_color_space` keeps the ICC profile and the Exif tags about the colour space. Without them
/// the colours may look different. The pixels and the file times stay.
pub fn strip_image(path: &Path, keep_color_space: bool) -> Result<bool, TagError> {
    let edit = if keep_color_space {
        Edit::ClearExcept(vec![
            TagSelector::named("ICC_Profile"),
            TagSelector::qualified(Group::ExifIfd, "ColorSpace"),
            TagSelector::qualified(Group::ExifIfd, "Gamma"),
            TagSelector::qualified(Group::InteropIfd, "InteropIndex"),
        ])
    } else {
        Edit::ClearAll
    };
    let mut plan = EditPlan::default();
    plan.push(edit);
    change(path, &plan)
}

fn failed(path: &Path, error: prasasti_gambar::Error) -> TagError {
    TagError::Failed {
        path: path.to_path_buf(),
        error: Box::new(error),
    }
}

fn change(path: &Path, plan: &EditPlan) -> Result<bool, TagError> {
    if !can_tag(path) {
        return Err(TagError::Unsupported(path.to_path_buf()));
    }
    let report = rewrite_path(path, path, plan, &write_options(), true)
        .map_err(|error| failed(path, error))?;
    Ok(report.changed())
}

fn write_options() -> WriteOptions {
    let mut options = WriteOptions::default();
    options.wrap_jxl_codestream = true;
    options
}

/// A time in UTC. Taking that of the file over the clock gives the same bytes on a second run, on
/// any machine.
fn utc_date(time: SystemTime) -> io::Result<String> {
    let time = Timestamp::try_from(time).map_err(io::Error::other)?;
    Ok(time.strftime("%Y-%m-%dT%H:%M:%SZ").to_string())
}

#[cfg(test)]
mod tests {
    use std::fs::{File, FileTimes};
    use std::time::{Duration, UNIX_EPOCH};

    use prasasti_gambar::{Metadata, ReadOptions, read_path};
    use tempfile::TempDir;

    use super::*;

    /// 2x2 images, encoded once by the Python version's libraries. The JPEG XL is a bare
    /// codestream, and the TIFF is deflated.
    const PNG: &str = concat!(
        "89504e470d0a1a0a0000000d494844520000000200000002080000000057dd52f80000000e494441",
        "5478da6310486058f001000406020102aadecf0000000049454e44ae426082",
    );
    const JPEG: &str = concat!(
        "ffd8ffe000104a46494600010100000100010000ffdb004300020303050405050505050605050506",
        "06060606060607060606060607070707070707070707070808080707070809090807080a090a080a",
        "09090a0b090b090908ffc2000b080002000201011100ffc400320001000000000000000000000000",
        "00000009100000020b000000000000000000000000000203040607132432435171f1ffda00080101",
        "00000000543fffda0008010100010200669de7ffda0008010100033f0256848e5d0d05b65c687fff",
        "da0008010100033f21e59e3fffda0008010100033f100cb5ffd9",
    );
    const JXL: &str = concat!(
        "ff0a08000280a4b811e01b120801007c01005800680070d4a3e4258ccdf66227b15000cf00249c25",
        "d0324bc12066ae13290000335b335b335b00603024008066da66da66da665a0024005c005a000000",
        "5a005c0000000000800180842272f32dc48bdda6bd153a39ba1d483e907dc001",
    );
    const WEBP: &str = concat!(
        "52494646300000005745425056503820240000009001009d012a0200020002003425a40002e745ac",
        "0000fef29277ba7e63f9776745600000",
    );
    const AVIF: &str = concat!(
        "0000001c667479706176696600000000617669666d6966316d696166000000ed6d65746100000000",
        "0000002168646c72000000000000000070696374000000000000000000000000000000000e706974",
        "6d0000000000010000001e696c6f6300000000440000010001000000010000011100000024000000",
        "2369696e6600000000000100000015696e6665020000000001000061763031000000007169707270",
        "000000526970636f00000014697370650000000000000002000000020000000e7069786900000000",
        "0108000000156176314381001c000a071800369808683500000013636f6c726e636c780001000d00",
        "06800000001769706d610000000000000001000104010283040000002c6d64617412000a07180036",
        "9808683532171786218492655400f66e91bd40feed4f3a595dced92ea8",
    );
    const TIFF: &str = concat!(
        "49492a002400000001000000010000000100000001000000789c13085810000002c401510e000001",
        "04000100000002000000010104000100000002000000020103000100000008000000030103000100",
        "00000800000006010300010000000100000011010400010000001800000015010300010000000100",
        "0000160104000100000020a1070017010400010000000c0000001a01050001000000080000001b01",
        "050001000000100000002801030001000000010000003d0103000100000002000000530103000100",
        "00000100000000000000",
    );

    fn bytes(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap())
            .collect()
    }

    fn page(dir: &TempDir, name: &str, hex: &str) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, bytes(hex)).unwrap();
        path
    }

    fn metadata(path: &Path) -> Metadata {
        read_path(path, &ReadOptions::default()).unwrap()
    }

    fn text(metadata: &Metadata, group: Group, name: &str) -> Option<String> {
        let tag = metadata.get(&TagSelector::qualified(group, name))?;
        Some(tag.display_value())
    }

    /// Where `marker` starts.
    fn find(data: &[u8], marker: &[u8]) -> usize {
        data.windows(marker.len())
            .position(|part| part == marker)
            .unwrap()
    }

    /// The part of an untagged sample that holds the pixels.
    fn pixels<'a>(name: &str, data: &'a [u8]) -> &'a [u8] {
        match name.rsplit_once('.').unwrap().1 {
            // The `IDAT` chunk with its length and checksum.
            "png" => &data[find(data, b"IDAT") - 4..find(data, b"IEND") - 4],
            // Every scan.
            "jpg" => &data[find(data, b"\xff\xda")..],
            "webp" => &data[find(data, b"VP8 ")..],
            "avif" => &data[find(data, b"mdat") + 4..],
            // The one strip.
            "tif" => &data[24..36],
            _ => data,
        }
    }

    /// Where a tagged file says its pixels are, for the formats that point at them.
    fn pointed_at(name: &str, path: &Path, length: usize) -> Option<Vec<u8>> {
        let data = fs::read(path).unwrap();
        let start = match name.rsplit_once('.').unwrap().1 {
            "tif" => text(&metadata(path), Group::Ifd0, "StripOffsets")?
                .parse()
                .unwrap(),
            // The offset of the only extent in the item location box.
            "avif" => {
                let at = find(&data, b"iloc") + 18;
                u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize
            }
            _ => return None,
        };
        Some(data[start..start + length].to_vec())
    }

    #[test]
    fn every_format_is_tagged_and_keeps_its_pixels() {
        let dir = TempDir::new().unwrap();
        for (name, hex) in [
            ("a.png", PNG),
            ("a.jpg", JPEG),
            ("a.jxl", JXL),
            ("a.webp", WEBP),
            ("a.avif", AVIF),
            ("a.tif", TIFF),
        ] {
            let path = page(&dir, name, hex);
            let before = bytes(hex);
            let pixels = pixels(name, &before);
            // Unicode goes through the UCS-2 of the `XP` tags.
            let title = "漫画 v01 — Café / 1";
            assert!(tag_image(&path, title, "me@example.com").unwrap(), "{name}");

            let tagged = fs::read(&path).unwrap();
            find(&tagged, pixels);
            if let Some(found) = pointed_at(name, &path, pixels.len()) {
                assert_eq!(found, pixels, "{name}");
            }
            let tags = metadata(&path);
            let tag =
                |group, tag| text(&tags, group, tag).unwrap_or_else(|| panic!("{name} {tag}"));
            assert_eq!(tag(Group::Xmp, "Title"), title);
            assert_eq!(tag(Group::Xmp, "Description"), title);
            assert_eq!(tag(Group::Xmp, "Creator"), "me@example.com");
            assert_eq!(tag(Group::Ifd0, "ImageDescription"), title);
            assert_eq!(tag(Group::Ifd0, "Artist"), "me@example.com");
            assert_eq!(tag(Group::Ifd0, "XPTitle"), title);
            assert_eq!(tag(Group::Ifd0, "XPAuthor"), "me@example.com");
            assert_eq!(tag(Group::Ifd0, "XPComment"), "me@example.com");
            let has_dates = text(&tags, Group::Png, "CreationTime").is_some();
            assert_eq!(has_dates, name == "a.png", "{name}");

            // A second run gives the same bytes.
            tag_image(&path, title, "me@example.com").unwrap();
            assert_eq!(fs::read(&path).unwrap(), tagged, "{name}");
        }
        // Nothing is left over from writing.
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 6);
    }

    #[test]
    fn bytes_are_tagged_as_the_file_is() {
        let dir = TempDir::new().unwrap();
        for (name, hex) in [
            ("a.png", PNG),
            ("a.jpg", JPEG),
            ("a.jxl", JXL),
            ("a.webp", WEBP),
            ("a.avif", AVIF),
            ("a.tif", TIFF),
        ] {
            let path = page(&dir, name, hex);
            let modified = fs::metadata(&path).unwrap().modified().unwrap();
            let tagged = tag_bytes(&path, &bytes(hex), "漫画 v01", "me@example.com", modified);
            tag_image(&path, "漫画 v01", "me@example.com").unwrap();
            assert_eq!(tagged.unwrap(), fs::read(&path).unwrap(), "{name}");
        }
        let gif = tag_bytes(Path::new("a.gif"), b"GIF89a", "T", "e", UNIX_EPOCH);
        assert!(matches!(gif, Err(TagError::Unsupported(_))));
    }

    #[test]
    fn stripping_removes_what_tagging_wrote() {
        let dir = TempDir::new().unwrap();
        for (name, hex) in [
            ("a.png", PNG),
            ("a.jpg", JPEG),
            ("a.jxl", JXL),
            ("a.webp", WEBP),
            ("a.avif", AVIF),
        ] {
            let path = page(&dir, name, hex);
            let before = bytes(hex);
            tag_image(&path, "Series v01", "me@example.com").unwrap();
            assert!(strip_image(&path, false).unwrap(), "{name}");
            let tags = metadata(&path);
            for (group, tag) in [
                (Group::Xmp, "Title"),
                (Group::Ifd0, "Artist"),
                (Group::Png, "CreationTime"),
            ] {
                assert_eq!(text(&tags, group, tag), None, "{name} {tag}");
            }
            find(&fs::read(&path).unwrap(), pixels(name, &before));
        }
    }

    #[test]
    fn stripping_can_keep_the_color_space() {
        let dir = TempDir::new().unwrap();
        let path = page(&dir, "a.jpg", JPEG);
        let mut plan = EditPlan::default();
        let color = TagSelector::qualified(Group::ExifIfd, "ColorSpace");
        plan.push(Edit::set(color, 1_u32));
        change(&path, &plan).unwrap();
        tag_image(&path, "Series v01", "me@example.com").unwrap();

        strip_image(&path, true).unwrap();
        let tags = metadata(&path);
        assert!(text(&tags, Group::ExifIfd, "ColorSpace").is_some());
        assert_eq!(text(&tags, Group::Ifd0, "Artist"), None);
        assert_eq!(text(&tags, Group::Xmp, "Title"), None);

        strip_image(&path, false).unwrap();
        assert_eq!(text(&metadata(&path), Group::ExifIfd, "ColorSpace"), None);
    }

    #[test]
    fn bare_jpeg_xl_is_wrapped() {
        let dir = TempDir::new().unwrap();
        let path = page(&dir, "a.JXL", JXL);
        assert!(bytes(JXL).starts_with(b"\xff\x0a"));
        tag_image(&path, "Series v01", "me@example.com").unwrap();
        let tagged = fs::read(&path).unwrap();
        assert!(tagged.starts_with(b"\0\0\0\x0cJXL \r\n\x87\n"));
    }

    #[test]
    fn png_dates_and_file_times_come_from_the_file() {
        let dir = TempDir::new().unwrap();
        let path = page(&dir, "a.PNG", PNG);
        // 2026-12-01 12:00:00 UTC.
        let stamp: SystemTime = UNIX_EPOCH + Duration::from_millis(1_796_126_400_500);
        let file = File::options().write(true).open(&path).unwrap();
        file.set_times(FileTimes::new().set_modified(stamp))
            .unwrap();
        drop(file);

        tag_image(&path, "Series v01", "me@example.com").unwrap();

        assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), stamp);
        let tags = metadata(&path);
        let date = |name| text(&tags, Group::Png, name).unwrap();
        assert_eq!(date("CreationTime"), "2026-12-01T12:00:00Z");
        assert_eq!(date("CreateDate"), "2026:12:01 12:00:00Z");
        assert_eq!(date("ModDate"), "2026:12:01 12:00:00Z");
    }

    #[test]
    fn what_cannot_be_tagged_is_left_alone() {
        let dir = TempDir::new().unwrap();
        for (name, content) in [
            ("a.gif", &b"GIF89a"[..]),
            ("cover", b""),
            // Content that does not fit the name.
            ("a.jpg", b"not an image"),
            ("b.jpg", b""),
            ("c.jpg", b"\xff\xd8\xff\xe0\x00\x10JFIF"),
            ("a.png", &bytes(JPEG)),
        ] {
            let path = dir.path().join(name);
            fs::write(&path, content).unwrap();
            let error = tag_image(&path, "T", "me@example.com").unwrap_err();
            let unsupported = matches!(error, TagError::Unsupported(_));
            assert_eq!(unsupported, !can_tag(&path), "{name}: {error}");
            assert!(error.to_string().contains(name), "{error}");
            assert_eq!(fs::read(&path).unwrap(), content, "{name}");
        }
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 6);
        assert!(tag_image(&dir.path().join("gone.png"), "T", "e").is_err());
    }

    #[test]
    fn taggable_extensions() {
        for name in [
            "a.jpg", "a.JPEG", "a.png", "a.webp", "a.tiff", "a.tif", "a.avif", "a.jxl",
        ] {
            assert!(can_tag(Path::new(name)), "{name}");
        }
        for name in ["a.gif", "a.bmp", "a.heic", "a.jpg.txt", "jpg", ".jpg"] {
            assert!(!can_tag(Path::new(name)), "{name}");
        }
    }
}

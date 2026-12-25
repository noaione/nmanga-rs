//! A fixed layout, right to left EPUB 3 comic, one image per page.

use std::fmt::Write as _;
use std::io::{self, BufRead, Seek};

use gambaran_kerangka::core::identify::Format;
use gambaran_kerangka::decoder::probe_bytes;
use tempfile::NamedTempFile;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use super::{text_options, write_entry, zip_options};

const CONTAINER: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
    <rootfiles>
        <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
    </rootfiles>
</container>
"#;

const STYLES: &str = r#"@charset "UTF-8";
html, body { width: 100%; height: 100%; margin: 0; padding: 0; font-size: 0; }
svg { margin: 0; padding: 0; }
img { margin: 0; padding: 0; border: 0; }
p { display: none; }
"#;

pub(super) enum PageError {
    /// Found before anything is written.
    Size,
    Write(io::Error),
}

pub(super) struct Epub {
    pub(super) zip: ZipWriter<NamedTempFile>,
    level: u8,
    title: String,
    manifest: String,
    spine: String,
    pages: usize,
    /// Width and height of the cover, which the other pages are compared with.
    cover: (usize, usize),
    left_next: bool,
}

impl Epub {
    pub(super) fn new(file: NamedTempFile, level: u8, title: &str) -> io::Result<Self> {
        let mut zip = ZipWriter::new(file);
        write_mimetype(&mut zip)?;
        for (name, text) in [
            ("META-INF/container.xml", CONTAINER),
            ("OEBPS/Styles/styles.css", STYLES),
        ] {
            write_entry(&mut zip, name, text_options(level), &mut text.as_bytes())?;
        }
        Ok(Self {
            zip,
            level,
            title: escape(title),
            manifest: String::new(),
            spine: String::new(),
            pages: 0,
            cover: (0, 0),
            left_next: false,
        })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.pages == 0
    }

    /// `name` has been through [`safe_name`].
    pub(super) fn add(
        &mut self,
        name: &str,
        image: &mut (impl BufRead + Seek),
    ) -> Result<(), PageError> {
        let mut data = Vec::new();
        image.read_to_end(&mut data).map_err(|_| PageError::Size)?;
        let info = probe_bytes(data, None, false, false).map_err(|_| PageError::Size)?;
        let kind = info.route.and_then(media_type).ok_or(PageError::Size)?;
        let (width, height) = (info.width as usize, info.height as usize);
        if width == 0 || height == 0 {
            return Err(PageError::Size);
        }
        self.write_page(name, kind, width, height, image)
            .map_err(PageError::Write)
    }

    fn write_page(
        &mut self,
        name: &str,
        media_type: &str,
        width: usize,
        height: usize,
        image: &mut (impl BufRead + Seek),
    ) -> io::Result<()> {
        let number = self.pages + 1;
        let is_cover = number == 1;
        if is_cover {
            self.cover = (width, height);
        }
        let base = self.cover.0;
        // Nearly twice the cover is a spread. The second limit is for covers under 80 pixels.
        let limit = if base < 80 {
            base + 150
        } else {
            base.saturating_mul(2) - 80
        };

        image.rewind()?;
        write_entry(
            &mut self.zip,
            &format!("OEBPS/Images/{name}"),
            zip_options(self.level),
            image,
        )?;

        let title = &self.title;
        let heading = if is_cover {
            format!("{title} - Cover Page")
        } else {
            format!("{title} - Page #{number}")
        };
        let link = encode_link(name);
        let page = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml">
    <head>
        <title>{heading}</title>
        <meta name="viewport" content="width={width}, height={height}"/>
        <link rel="stylesheet" type="text/css" href="../Styles/styles.css"/>
    </head>
    <body>
        <svg xmlns="http://www.w3.org/2000/svg" version="1.1" xmlns:xlink="http://www.w3.org/1999/xlink" width="100%" height="100%" viewBox="0 0 {width} {height}">
            <image width="{width}" height="{height}" xlink:href="../Images/{link}"/>
        </svg>
    </body>
</html>
"#
        );
        // Padded so that the file names also sort in page order.
        let file = format!("Text/page_{number:05}.xhtml");
        write_entry(
            &mut self.zip,
            &format!("OEBPS/{file}"),
            text_options(self.level),
            &mut page.as_bytes(),
        )?;

        let (page_id, image_id, property) = if is_cover {
            (
                "page-cover".to_owned(),
                "image-cover".to_owned(),
                r#" properties="cover-image""#,
            )
        } else {
            (
                format!("page-{number:05}"),
                format!("image-{number:05}"),
                "",
            )
        };
        // Writing to a String cannot fail.
        let _ = writeln!(
            self.manifest,
            r#"        <item id="{image_id}" href="Images/{link}" media-type="{media_type}"{property}/>
        <item id="{page_id}" href="{file}" media-type="application/xhtml+xml" properties="svg"/>"#
        );

        // The cover and spreads sit in the middle, and the page after one starts on the right.
        let side = if is_cover || width > limit {
            self.left_next = false;
            "rendition:page-spread-center"
        } else {
            let left = self.left_next;
            self.left_next = !left;
            if left {
                "page-spread-left"
            } else {
                "page-spread-right"
            }
        };
        let _ = writeln!(
            self.spine,
            r#"        <itemref linear="yes" idref="{page_id}" properties="{side}"/>"#
        );
        self.pages = number;
        Ok(())
    }

    /// Write the table of contents and the package document. Needs at least one page.
    pub(super) fn finish(mut self) -> io::Result<NamedTempFile> {
        let title = &self.title;
        let nav = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops">
    <head>
        <title>{title}</title>
    </head>
    <body>
        <nav epub:type="toc">
            <ol>
                <li><a href="Text/page_00001.xhtml">{title}</a></li>
            </ol>
        </nav>
    </body>
</html>
"#
        );

        let now = jiff::Timestamp::now();
        let identifier = format!("{}-{}", title.to_lowercase(), now.as_second());
        let modified = now.strftime("%Y-%m-%dT%H:%M:%SZ");
        let date = now.strftime("%Y-%m-%d");
        let (width, height) = self.cover;
        let manifest = &self.manifest;
        let spine = &self.spine;
        let package = format!(
            r##"<?xml version="1.0" encoding="UTF-8"?>
<package version="3.0" xml:lang="en" xmlns="http://www.idpf.org/2007/opf" prefix="rendition: http://www.idpf.org/vocab/rendition/# fixed-layout-jp: http://www.digital-comic.jp ibooks: http://vocabulary.itunes.apple.com/rdf/ibooks/vocabulary-extensions-1.0/" unique-identifier="pub-id" dir="rtl">
    <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
        <dc:title id="id">{title}</dc:title>
        <dc:language>en</dc:language>
        <dc:identifier id="pub-id">{identifier}</dc:identifier>
        <meta property="dcterms:modified">{modified}</meta>
        <dc:date>{date}</dc:date>

        <meta name="cover" content="image-cover"/>
        <meta name="zero-gutter" content="true"/>
        <meta name="zero-margin" content="true"/>
        <meta name="RegionMagnification" content="false"/>
        <meta name="SpineColor" content="#FFFFFF"/>
        <meta name="fixed-layout" content="true"/>
        <meta name="orientation-lock" content="none"/>
        <meta name="book-type" content="comic"/>
        <meta name="primary-writing-mode" content="horizontal-rl"/>
        <meta property="ibooks:binding">false</meta>
        <meta property="rendition:layout">pre-paginated</meta>
        <meta property="rendition:orientation">auto</meta>
        <meta property="rendition:spread">landscape</meta>
        <meta name="original-resolution" content="{width}x{height}"/>
        <meta property="fixed-layout-jp:viewport">width={width}, height={height}</meta>
    </metadata>
    <manifest>
        <item id="styles.css" href="Styles/styles.css" media-type="text/css"/>
        <item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>
{manifest}    </manifest>
    <spine page-progression-direction="rtl">
{spine}    </spine>
</package>
"##
        );

        for (name, text) in [("OEBPS/nav.xhtml", nav), ("OEBPS/content.opf", package)] {
            let options = text_options(self.level);
            write_entry(&mut self.zip, name, options, &mut text.as_bytes())?;
        }
        Ok(self.zip.finish()?)
    }
}

/// Has to be first and uncompressed, so the file type can be read at a fixed offset.
pub(super) fn write_mimetype(zip: &mut ZipWriter<NamedTempFile>) -> io::Result<()> {
    let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    write_entry(zip, "mimetype", stored, &mut &b"application/epub+zip"[..])
}

/// Replace what EPUB does not allow in the name of a file inside it.
pub(super) fn safe_name(name: &str) -> String {
    name.replace(|c: char| c.is_control() || r#""*:<>?|"#.contains(c), "_")
}

/// Escape `text` for XML, in an element or a quoted attribute.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            // XML cannot hold these at all, not even escaped.
            '\0'..='\u{8}' | '\u{b}' | '\u{c}' | '\u{e}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {}
            _ => escaped.push(c),
        }
    }
    escaped
}

/// Percent-encode a file name for use in a link. The result needs no XML escaping.
fn encode_link(name: &str) -> String {
    let mut link = String::with_capacity(name.len());
    for byte in name.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            link.push(char::from(byte));
        } else {
            let _ = write!(link, "%{byte:02X}");
        }
    }
    link
}

/// Taken from the content, because the declared type has to match it. Nothing for a format that has no
/// place in a book.
fn media_type(format: Format) -> Option<&'static str> {
    Some(match format {
        Format::Avif => "image/avif",
        Format::Bmp => "image/bmp",
        Format::Gif => "image/gif",
        Format::Heif => "image/heif",
        Format::Jpeg => "image/jpeg",
        Format::Jxl => "image/jxl",
        Format::Png => "image/png",
        Format::Tiff => "image/tiff",
        Format::Webp => "image/webp",
        _ => return None,
    })
}

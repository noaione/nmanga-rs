use std::io::{Read, Write};

use tempfile::TempDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use super::*;

/// The pattern `manualsplit` offers by default.
const PATTERN: &str = r"p(?:([\d]{1,4})(?:-)?([\d]{1,4})?).*";

fn rules(custom: &[(&str, u32)], pattern: Option<&str>) -> PageRules {
    let custom = custom.iter().map(|&(part, page)| (part.to_owned(), page));
    PageRules::new(custom.collect(), pattern).unwrap()
}

fn span(first: u32, last: impl Into<Option<u32>>) -> PageSpan {
    PageSpan {
        first,
        last: last.into(),
    }
}

fn read_page(stem: &str) -> Result<PageSpan, PageNumberError> {
    PageRules::default().extract_page_num(stem)
}

fn chapter(number: &str, name: &str, pages: &[u32]) -> ChapterRange {
    ChapterRange {
        number: number.parse().unwrap(),
        name: Some(name.to_owned()).filter(|name| !name.is_empty()),
        pages: pages.to_vec(),
        is_single: false,
        volume: None,
    }
}

fn open_ended(number: &str, first: u32) -> ChapterRange {
    ChapterRange {
        is_single: true,
        ..chapter(number, "Extras", &[first])
    }
}

fn volume(text: &str) -> Volume {
    text.parse().unwrap()
}

/// A folder whose files hold their own names.
fn folder(dir: &TempDir, name: &str, files: &[&str]) -> PathBuf {
    let path = dir.path().join(name);
    fs::create_dir_all(&path).unwrap();
    for file in files {
        fs::write(path.join(file), file).unwrap();
    }
    path
}

/// A zip whose entries hold their own names, stored so that they are easy to damage.
fn cbz(dir: &TempDir, name: &str, files: &[&str]) -> PathBuf {
    let path = dir.path().join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut zip = ZipWriter::new(fs::File::create(&path).unwrap());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for file in files {
        zip.start_file(*file, options).unwrap();
        zip.write_all(file.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    path
}

/// Change the data of one entry, so that its checksum no longer matches.
fn damage(path: &Path, entry: &str) {
    let mut bytes = fs::read(path).unwrap();
    // The name is in the header, then again as the data right after it.
    let twice = entry.repeat(2);
    let at = bytes
        .windows(twice.len())
        .position(|part| part == twice.as_bytes())
        .unwrap();
    bytes[at + entry.len()] ^= 0xff;
    fs::write(path, bytes).unwrap();
}

/// The entries of a zip as `(name, data)`, in the order they were written.
fn entries(path: &Path) -> Vec<(String, String)> {
    let mut zip = ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    (0..zip.len())
        .map(|index| {
            let mut entry = zip.by_index(index).unwrap();
            let mut data = String::new();
            entry.read_to_string(&mut data).unwrap();
            (entry.name().unwrap().into_owned(), data)
        })
        .collect()
}

fn names(path: &Path) -> Vec<String> {
    entries(path).into_iter().map(|(name, _)| name).collect()
}

/// Everything in a folder, hidden temporary files too.
fn listing(path: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(path)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn file_names(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

#[derive(Default)]
struct Recorder {
    events: Vec<String>,
}

fn overwrite(overwrite: bool) -> SplitOptions {
    SplitOptions {
        overwrite,
        ..SplitOptions::default()
    }
}

/// Cancels once the chapter or archive of this name starts.
struct CancelAt(&'static str, CancelToken);

impl ChapterObserver for CancelAt {
    fn chapter_started(&mut self, chapter: &str) {
        self.archive_started(Path::new(chapter));
    }
    fn archive_started(&mut self, path: &Path) {
        if path.ends_with(self.0) {
            self.1.cancel();
        }
    }
}

impl ChapterObserver for Recorder {
    fn chapter_started(&mut self, chapter: &str) {
        self.events.push(format!("start {chapter}"));
    }
    fn chapter_finished(&mut self, chapter: &str, path: &Path) {
        let file = path.file_name().unwrap().to_string_lossy();
        self.events.push(format!("finish {chapter} {file}"));
    }
    fn chapter_skipped(&mut self, chapter: &str) {
        self.events.push(format!("skip {chapter}"));
    }
    fn page_unassigned(&mut self, page: u32, file_name: &str) {
        self.events.push(format!("unassigned {page} {file_name}"));
    }
}

fn with_volume(chapter: ChapterRange, text: &str) -> ChapterRange {
    ChapterRange {
        volume: Some(volume(text)),
        ..chapter
    }
}

#[test]
fn page_numbers() {
    for (stem, expected) in [
        ("001", span(1, None)),
        ("0123", span(123, None)),
        ("003-004", span(3, 4)),
        ("003~004", span(3, 4)),
        ("12-", span(12, None)),
        ("p003", span(3, None)),
        ("p000", span(0, None)),
        ("p003-004", span(3, 4)),
        ("p0001", span(1, None)),
        ("p0012", span(12, None)),
        ("p1000", span(1000, None)),
        ("p003~004", span(3, 4)),
        ("Title - c001 (v01) - p003 [dig] [nao]", span(3, None)),
        ("Title - c001 (v01) - p005-006 [dig] [nao]", span(5, 6)),
        ("Title - p003 [Group2]", span(3, None)),
    ] {
        assert_eq!(read_page(stem), Ok(expected), "{stem}");
    }
    for stem in [
        "cover",
        "p005-003",
        "005-003",
        "005~003",
        "p99999999999",
        "-4",
        "1a",
        "",
    ] {
        assert_eq!(read_page(stem), Err(PageNumberError(stem.to_owned())));
    }
}

#[test]
fn page_numbers_from_a_mapping_and_a_pattern() {
    let read = |rules: PageRules, stem| rules.extract_page_num(stem);
    assert_eq!(
        read(rules(&[("001", 99)], None), "001-002"),
        Ok(span(99, None))
    );
    assert_eq!(
        read(rules(&[("cover", 0)], None), "cover-a"),
        Ok(span(0, None))
    );
    // The first fragment wins, not the longest.
    let both = rules(&[("cov", 1), ("cover", 2)], None);
    assert_eq!(read(both, "cover"), Ok(span(1, None)));
    assert_eq!(
        read(rules(&[("p003", 99)], Some(PATTERN)), "p003"),
        Ok(span(99, None))
    );

    let pattern = rules(&[], Some(PATTERN));
    for (stem, expected) in [
        ("p003", span(3, None)),
        ("p003-004x", span(3, 4)),
        ("Title - p007 [nao]", span(7, None)),
        // Without a match the name is a bare number.
        ("012", span(12, None)),
    ] {
        assert_eq!(pattern.extract_page_num(stem), Ok(expected), "{stem}");
    }
    assert!(pattern.extract_page_num("p005-003").is_err());
    let one_group = rules(&[], Some(r"page(\d+)"));
    assert_eq!(one_group.extract_page_num("page4 v2"), Ok(span(4, None)));

    let broken = PageRules::new(Vec::new(), Some(r"(?<=p)(\d+)")).unwrap_err();
    assert!(broken.to_string().contains("look-behind"), "{broken}");
    assert!(matches!(
        PageRules::new(Vec::new(), Some(r"\d+")),
        Err(ChapterError::NoCaptureGroup(_))
    ));
}

#[test]
fn chapter_archive_names() {
    for (number, title, vol, expected) in [
        ("1", "Introduction", None, "001 - Introduction"),
        ("1", "Introduction", Some("1"), "01.001 - Introduction"),
        ("7", "Some Title", Some("3"), "03.007 - Some Title"),
        ("12", "Finale", Some("10"), "10.012 - Finale"),
        ("1.5", "Extra Story", Some("2"), "02.001.5 - Extra Story"),
        ("2.1", "Split A", Some("2"), "02.002.1 - Split A"),
        ("2.5", "Split C", Some("2"), "02.002.5 - Split C"),
        ("2.6", "Split D", Some("2"), "02.002.6 - Split D"),
        ("5", "", None, "005"),
        ("5", "Bonus", Some("1-2"), "01-02.005 - Bonus"),
        ("1", "", Some("1.5"), "01.5.001"),
        ("1", "Intro]", None, "001 - Intro"),
    ] {
        let vol = vol.map(volume);
        let range = chapter(number, title, &[1]);
        assert_eq!(build_chapter_archive_name(&range, vol), expected);
    }
    let own = with_volume(chapter("1", "Intro", &[1]), "2");
    assert_eq!(
        build_chapter_archive_name(&own, Some(volume("3"))),
        "02.001 - Intro"
    );
}

#[test]
fn chapter_of_a_page() {
    let find = |chapters: &[ChapterRange], page| {
        find_chapter_for_page(chapters, page).map(|found| found.number.to_string())
    };
    let explicit = [chapter("1", "Intro", &[1, 2, 3])];
    assert_eq!(find(&explicit, 2), Some("1".into()));
    assert_eq!(find(&explicit, 4), None);
    let single = [open_ended("3", 3)];
    for page in [3, 4, 50] {
        assert_eq!(find(&single, page), Some("3".into()));
    }
    assert_eq!(find(&single, 2), None);
    let empty = [
        chapter("1", "Empty", &[]),
        chapter("2", "Real", &[1, 2]),
        chapter("3", "Second", &[1, 2]),
    ];
    assert_eq!(find(&empty, 1), Some("2".into()));
}

fn pages(spans: &[PageSpan]) -> Vec<SourcePage> {
    let page = |(index, &page)| SourcePage {
        index,
        file_name: String::new(),
        page,
    };
    spans.iter().enumerate().map(page).collect()
}

fn coverage(unassigned: &[u32], overlapping: &[u32], out_of_bounds: &[u32]) -> RangeCoverage {
    RangeCoverage {
        unassigned_pages: unassigned.to_vec(),
        overlapping_pages: overlapping.to_vec(),
        out_of_bounds_pages: out_of_bounds.to_vec(),
    }
}

#[test]
fn coverage_of_single_pages() {
    let five = pages(&[1, 2, 3, 4, 5].map(|page| span(page, None)));
    let check = |chapters: &[ChapterRange]| validate_source_coverage(chapters, &five);

    let exact = check(&[chapter("1", "A", &[1, 2, 3]), chapter("2", "B", &[4, 5])]);
    assert!(exact.ok());
    let short = check(&[chapter("1", "A", &[1, 2])]);
    assert_eq!(short, coverage(&[3, 4, 5], &[], &[]));
    assert!(!short.ok());
    assert_eq!(
        check(&[
            chapter("1", "A", &[1, 2, 3, 4]),
            chapter("2", "B", &[3, 4, 5])
        ]),
        coverage(&[], &[3, 4], &[])
    );
    assert_eq!(
        check(&[chapter("1", "A", &[1, 2, 3, 4, 5, 6, 7])]),
        coverage(&[], &[], &[6, 7])
    );
    assert_eq!(check(&[open_ended("3", 3)]), coverage(&[1, 2], &[], &[]));
    assert_eq!(
        check(&[open_ended("3", 9)]),
        coverage(&[1, 2, 3, 4, 5], &[], &[9])
    );
    assert!(validate_source_coverage(&[], &[]).ok());
}

#[test]
fn coverage_of_spreads() {
    let three = pages(&[span(1, None), span(2, 3), span(4, None)]);
    let check = |chapters: &[ChapterRange]| validate_source_coverage(chapters, &three);

    assert!(check(&[chapter("1", "A", &[1, 2, 3, 4])]).ok());
    // Page 3 travels with the image of page 2.
    assert_eq!(
        check(&[chapter("1", "A", &[1, 2])]),
        coverage(&[4], &[], &[])
    );
    assert_eq!(check(&[open_ended("2", 2)]), coverage(&[1], &[], &[]));

    let four = pages(&[span(1, None), span(2, 3), span(4, None), span(5, None)]);
    let short = [chapter("1", "A", &[1, 2, 3])];
    assert_eq!(
        validate_source_coverage(&short, &four),
        coverage(&[4, 5], &[], &[])
    );

    let two = pages(&[span(1, None), span(2, 3)]);
    let overlap = [chapter("1", "A", &[1, 2, 3]), chapter("2", "B", &[3, 4])];
    assert_eq!(
        validate_source_coverage(&overlap, &two),
        coverage(&[], &[3], &[4])
    );
    // A huge page number must not use up the memory.
    let huge = pages(&[span(4_000_000_000, None)]);
    assert!(!validate_source_coverage(&[open_ended("1", 1)], &huge).ok());
}

/// The values the window of the Python GUI shows.
#[test]
fn coverage_of_hand_picked_pages() {
    let numbered = |count| pages(&(1..=count).map(|p| span(p, None)).collect::<Vec<_>>());
    let check = |count, range: &[u32]| {
        validate_source_coverage(&[chapter("1", "", range)], &numbered(count))
    };
    assert_eq!(
        check(10, &[1, 2, 3, 4, 5]),
        coverage(&[6, 7, 8, 9, 10], &[], &[])
    );
    assert_eq!(
        check(5, &[1, 2, 3, 4, 5, 6, 7, 8]),
        coverage(&[], &[], &[6, 7, 8])
    );
    assert_eq!(
        check(10, &[1, 5, 6, 7]),
        coverage(&[2, 3, 4, 8, 9, 10], &[], &[])
    );
}

#[test]
fn source_pages_are_listed() {
    let dir = TempDir::new().unwrap();
    let list = |path: &Path, rules: &PageRules| {
        collect_source_pages(path, rules)
            .unwrap()
            .into_iter()
            .map(|page| (page.index, page.file_name, page.page))
            .collect::<Vec<_>>()
    };
    let default = PageRules::default();

    let natural = folder(&dir, "natural", &["10.png", "1.png", "2-3.png"]);
    assert_eq!(
        list(&natural, &default),
        [
            (0, "1.png".into(), span(1, None)),
            (1, "2-3.png".into(), span(2, 3)),
            (2, "10.png".into(), span(10, None)),
        ]
    );
    let archive = cbz(&dir, "vol.cbz", &["a/p001.png", "a/p002.png"]);
    assert_eq!(
        list(&archive, &default),
        [
            (0, "p001.png".into(), span(1, None)),
            (1, "p002.png".into(), span(2, None)),
        ]
    );
    let custom = folder(&dir, "custom", &["cover.png", "p005.png"]);
    let pattern = rules(&[("cover", 0)], Some(PATTERN));
    assert_eq!(
        list(&custom, &pattern),
        [
            (0, "cover.png".into(), span(0, None)),
            (1, "p005.png".into(), span(5, None)),
        ]
    );

    let error = collect_source_pages(&custom, &default).unwrap_err();
    assert!(error.to_string().contains("\"cover\""), "{error}");
    let missing = dir.path().join("nope");
    assert!(collect_source_pages(&missing, &default).is_err());
}

fn split(
    path: &Path,
    out: &Path,
    chapters: &[ChapterRange],
    observer: &mut Recorder,
) -> Result<SplitReport, ChapterError> {
    let rules = PageRules::default();
    split_chapters(
        path,
        out,
        chapters,
        None,
        &rules,
        &overwrite(false),
        observer,
    )
}

#[test]
fn split_by_page_ranges() {
    let dir = TempDir::new().unwrap();
    let files = [
        "001.png", "002.png", "003.png", "004.png", "005.png", "006.png",
    ];
    for source in [folder(&dir, "v01", &files), cbz(&dir, "v01.cbz", &files)] {
        let out = TempDir::new().unwrap();
        let mut observer = Recorder::default();
        let chapters = [
            chapter("1", "Intro", &[1, 2, 3]),
            chapter("2", "Story", &[4, 5]),
            chapter("3", "Nothing", &[40]),
        ];
        let report = split(&source, out.path(), &chapters, &mut observer).unwrap();

        assert_eq!(
            file_names(&report.created),
            ["001 - Intro.cbz", "002 - Story.cbz"]
        );
        assert_eq!(listing(out.path()), ["001 - Intro.cbz", "002 - Story.cbz"]);
        assert_eq!((report.pages_total, report.pages_assigned), (6, 5));
        assert_eq!(report.unassigned[0].page, span(6, None));
        let intro = entries(&report.created[0]);
        assert_eq!(intro.len(), 3);
        assert_eq!(intro[0], ("001.png".into(), "001.png".into()));
        assert_eq!(names(&report.created[1]), ["004.png", "005.png"]);
        assert_eq!(
            observer.events,
            [
                "unassigned 6 006.png",
                "start 001 - Intro",
                "finish 001 - Intro 001 - Intro.cbz",
                "start 002 - Story",
                "finish 002 - Story 002 - Story.cbz",
            ]
        );
    }
}

#[test]
fn split_keeps_page_names_and_spreads() {
    let dir = TempDir::new().unwrap();
    let files = [
        "Test Title - c001 (v01) - p001 [dig] [nao].png",
        "Test Title - c001 (v01) - p002-003 [dig] [nao].png",
    ];
    let source = folder(&dir, "source", &files);
    let out = dir.path().join("out");
    // A spread goes with its first page.
    let chapters = [chapter("1", "Intro", &[1, 2])];
    let report = split(&source, &out, &chapters, &mut Recorder::default()).unwrap();
    assert_eq!(report.pages_assigned, 2);
    assert!(report.unassigned.is_empty());
    assert_eq!(names(&report.created[0]), files);
}

#[test]
fn split_names_files_by_volume() {
    let dir = TempDir::new().unwrap();
    let source = folder(&dir, "source", &["001.png", "002.png", "003.png"]);
    let out = dir.path().join("out");
    let chapters = [
        with_volume(chapter("1", "A: B?", &[1]), "1-2"),
        chapter("2", "Extra", &[2]),
        with_volume(chapter("3", "Own", &[3]), "2"),
    ];
    let report = split_chapters(
        &source,
        &out,
        &chapters,
        Some(volume("4")),
        &PageRules::default(),
        &overwrite(false),
        &mut (),
    )
    .unwrap();
    let expected = [
        format!("{}.cbz", release_filename("01-02.001 - A: B?")),
        "04.002 - Extra.cbz".into(),
        "02.003 - Own.cbz".into(),
    ];
    assert_eq!(file_names(&report.created), expected);
}

#[test]
fn split_skips_or_overwrites_existing_chapters() {
    let dir = TempDir::new().unwrap();
    let source = folder(&dir, "source", &["001.png", "002.png"]);
    let out = folder(&dir, "out", &["001 - Intro.cbz"]);
    let chapters = [chapter("1", "Intro", &[1, 2])];
    let existing = out.join("001 - Intro.cbz");

    let mut observer = Recorder::default();
    let report = split(&source, &out, &chapters, &mut observer).unwrap();
    assert_eq!(report.skipped, ["001 - Intro"]);
    assert_eq!((report.created.len(), report.pages_assigned), (0, 0));
    assert_eq!(fs::read_to_string(&existing).unwrap(), "001 - Intro.cbz");
    assert_eq!(observer.events, ["skip 001 - Intro"]);

    let rules = PageRules::default();
    let report = split_chapters(
        &source,
        &out,
        &chapters,
        None,
        &rules,
        &overwrite(true),
        &mut (),
    )
    .unwrap();
    assert!(report.skipped.is_empty());
    assert_eq!(names(&existing), ["001.png", "002.png"]);
}

#[test]
fn split_writes_nothing_when_the_plan_is_wrong() {
    let dir = TempDir::new().unwrap();
    let out = dir.path().join("out");
    let good = folder(&dir, "good", &["001.png", "002.png"]);
    let fail = |source: &Path, chapters: &[ChapterRange]| {
        let error = split(source, &out, chapters, &mut Recorder::default()).unwrap_err();
        assert!(!out.exists(), "{error}");
        error
    };
    let one = [chapter("1", "", &[1])];

    assert!(matches!(fail(&good, &[]), ChapterError::NoChapters));
    let unnumbered = folder(&dir, "unnumbered", &["001.png", "zz.png"]);
    assert!(matches!(
        fail(&unnumbered, &one),
        ChapterError::PageNumber { .. }
    ));
    let missing = dir.path().join("nope");
    assert!(matches!(fail(&missing, &one), ChapterError::Archive(_)));
    let text = folder(&dir, "text", &["note.txt"]).join("note.txt");
    assert!(matches!(fail(&text, &one), ChapterError::Archive(_)));
    // Even a range without pages may not share its file, also when only the case differs.
    let same = [chapter("1", "Intro", &[1]), chapter("1", "intro", &[40])];
    assert!(matches!(
        fail(&good, &same),
        ChapterError::SameChapterFile(_)
    ));
    let nested = cbz(&dir, "nested.cbz", &["a/001.png", "b/001.png"]);
    assert!(matches!(
        fail(&nested, &one),
        ChapterError::SamePageName { .. }
    ));
}

#[test]
fn split_never_replaces_its_source() {
    let dir = TempDir::new().unwrap();
    let source = cbz(&dir, "001.cbz", &["001.png", "002.png"]);
    let chapters = [chapter("1", "", &[1])];
    let rules = PageRules::default();
    let error = split_chapters(
        &source,
        dir.path(),
        &chapters,
        None,
        &rules,
        &overwrite(true),
        &mut (),
    )
    .unwrap_err();
    assert!(matches!(error, ChapterError::ReplacesSource(_)), "{error}");
    assert_eq!(names(&source), ["001.png", "002.png"]);
}

#[test]
fn split_keeps_finished_chapters_after_a_failure() {
    let dir = TempDir::new().unwrap();
    let source = cbz(&dir, "v01.cbz", &["001.png", "002.png", "003.png"]);
    damage(&source, "003.png");
    let out = dir.path().join("out");
    let chapters = [chapter("1", "", &[1]), chapter("2", "", &[2, 3])];

    let error = split(&source, &out, &chapters, &mut Recorder::default()).unwrap_err();
    let message = error.to_string();
    assert!(
        message.contains("003.png") && message.contains("001.cbz"),
        "{message}"
    );
    let ChapterError::Stopped { cause, written } = error else {
        panic!("{message}");
    };
    assert!(matches!(cause, Stop::Source(_)));
    assert_eq!(file_names(&written), ["001.cbz"]);
    assert_eq!(listing(&out), ["001.cbz"]);
}

#[test]
fn split_can_be_cancelled() {
    let dir = TempDir::new().unwrap();
    let source = folder(&dir, "source", &["001.png", "002.png", "003.png"]);
    let chapters = [chapter("1", "", &[1]), chapter("2", "", &[2, 3])];
    let out = dir.path().join("out");
    let cancel = CancelToken::default();
    let mut observer = CancelAt("002", cancel.clone());
    let rules = PageRules::default();
    let error = split_chapters(
        &source,
        &out,
        &chapters,
        None,
        &rules,
        &SplitOptions {
            overwrite: false,
            cancel: cancel.clone(),
        },
        &mut observer,
    )
    .unwrap_err();
    let ChapterError::Stopped { cause, written } = error else {
        panic!("{error}");
    };
    assert!(matches!(cause, Stop::Cancelled(_)));
    assert_eq!(file_names(&written), ["001.cbz"]);
    assert_eq!(listing(&out), ["001.cbz"]);
}

#[test]
fn split_by_the_names_of_pages() {
    let dir = TempDir::new().unwrap();
    let source = cbz(
        &dir,
        "v01.cbz",
        &[
            "ch1/Real - c001 (v01) - p001 [dig] [Start] [Pub] [nao].png",
            "ch1/Real - c001 (v01) - p002-003 [dig] [Start] [Pub] [nao].png",
            "ch2/Real - c001x1 (v01) - p004 [dig] [Pub] [nao].png",
        ],
    );
    let out = dir.path().join("v01");
    let report = split_by_names(
        &source,
        &out,
        "Real",
        Some("Pub"),
        &overwrite(false),
        &mut (),
    )
    .unwrap();
    assert_eq!(
        file_names(&report.created),
        ["01.001 - Start.cbz", "01.001.5 - Extra 1.cbz"]
    );
    assert_eq!((report.pages_total, report.pages_assigned), (3, 3));
    assert_eq!(names(&report.created[0]).len(), 2);

    let report = split_by_names(
        &source,
        &out,
        "Real",
        Some("Pub"),
        &overwrite(false),
        &mut (),
    )
    .unwrap();
    assert_eq!(report.skipped.len(), 2);
}

#[test]
fn split_by_names_writes_nothing_for_an_unknown_page() {
    let dir = TempDir::new().unwrap();
    let source = folder(&dir, "v01", &["Real - c001 - p001.png", "zz credits.png"]);
    let out = dir.path().join("out");
    let error =
        split_by_names(&source, &out, "Real", None, &overwrite(false), &mut ()).unwrap_err();
    assert!(error.to_string().contains("zz credits.png"), "{error}");
    assert!(!out.exists());
}

#[test]
fn volumes_of_a_series_folder() {
    let dir = TempDir::new().unwrap();
    let series = dir.path().join("series");
    cbz(&dir, "series/Real v1 (nao).cbz", &["001.png"]);
    cbz(&dir, "series/Real v01.5.cbz", &["001.png"]);
    cbz(&dir, "series/Real v02-03.cbz", &["001.png"]);
    cbz(&dir, "series/Other v04.cbz", &["001.png"]);
    folder(&dir, "series/Real v10", &["001.png"]);
    folder(&dir, "series/v00", &[]);

    let found = find_volumes(&series, "Real", None, false).unwrap();
    let dirs: Vec<_> = found.iter().map(|v| v.output_dir.clone()).collect();
    assert_eq!(file_names(&dirs), ["v01", "v01.5", "v02-03", "v10"]);
    assert!(
        found
            .iter()
            .all(|v| v.matched && v.output_dir.parent() == Some(&series))
    );

    // Every source with images is a oneshot, in natural order. The empty `v00` is not one.
    let oneshots = find_volumes(&series, "Real", None, true).unwrap();
    assert_eq!(oneshots.len(), 5);
    assert_eq!(oneshots[0].volume, volume("0"));
    assert_eq!(oneshots[4].volume, volume("4"));
    assert!(!oneshots[0].matched);

    assert!(matches!(
        find_volumes(&series, "Real", Some("danke"), false),
        Err(ChapterError::NoVolumes(_))
    ));
    cbz(&dir, "series/Real v001.cbz", &["001.png"]);
    let error = find_volumes(&series, "Real", None, false)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Real v001.cbz") && error.contains("Real v1 (nao).cbz"),
        "{error}"
    );
}

#[test]
fn volume_of_one_archive() {
    let dir = TempDir::new().unwrap();
    for (name, folder, matched) in [("Real v2.cbz", "v02", true), ("what.cbz", "v00", false)] {
        let path = cbz(&dir, name, &["001.png"]);
        let found = find_volumes(&path, "Real", None, false).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].output_dir, dir.path().join(folder));
        assert_eq!(found[0].matched, matched);
    }
}

#[test]
fn merge_replaces_the_first_archive() {
    let dir = TempDir::new().unwrap();
    let first = cbz(&dir, "c1.cbz", &["x/001.png", "x/y/002-003.png"]);
    let second = cbz(&dir, "c2.cbz", &["004.png"]);
    let report = merge_archives(
        &[first.clone(), second],
        None,
        &CancelToken::default(),
        &mut (),
    )
    .unwrap();

    assert_eq!(report.output, first);
    assert_eq!((report.pages, report.renamed), (3, false));
    assert!(report.not_deleted.is_empty());
    assert_eq!(listing(dir.path()), ["c1.cbz"]);
    assert_eq!(
        entries(&first),
        [
            ("001.png".into(), "x/001.png".into()),
            ("002-003.png".into(), "x/y/002-003.png".into()),
            ("004.png".into(), "004.png".into()),
        ]
    );
}

#[test]
fn merge_numbers_every_page_when_names_clash() {
    let dir = TempDir::new().unwrap();
    let first = cbz(&dir, "c1.cbz", &["001.png", "002.png"]);
    let second = cbz(&dir, "c2.cbz", &["001.PNG", "003.png"]);
    let report = merge_archives(
        &[first.clone(), second],
        None,
        &CancelToken::default(),
        &mut (),
    )
    .unwrap();
    assert!(report.renamed);
    assert_eq!(
        names(&first),
        ["01-001.png", "01-002.png", "02-001.PNG", "02-003.png"]
    );
}

#[test]
fn merge_numbers_every_page_when_the_order_would_change() {
    for (first, second, renamed) in [
        ("Main - p001.png", "Extra - p001.png", true),
        ("p9.png", "p10.png", false),
        ("a.png", "B.png", false),
    ] {
        let dir = TempDir::new().unwrap();
        let sources = [cbz(&dir, "1.cbz", &[first]), cbz(&dir, "2.cbz", &[second])];
        let report = merge_archives(&sources, None, &CancelToken::default(), &mut ()).unwrap();
        assert_eq!(report.renamed, renamed, "{first} {second}");
        let mut sorted = names(&report.output);
        sorted.sort_by(|a, b| natural_cmp(&a.to_lowercase(), &b.to_lowercase()));
        assert!(sorted[0].ends_with(first), "{sorted:?}");
    }
}

#[test]
fn merge_numbers_every_page_when_folders_matter() {
    for (pages, expected) in [
        // The names sort in another order, or are the same.
        (
            ["c1/z.png", "c2/a.png"],
            ["001-z.png", "002-a.png", "003-zz.png"],
        ),
        (
            ["c1/1.png", "c2/1.png"],
            ["001-1.png", "002-1.png", "003-zz.png"],
        ),
        // These are fine without their folders.
        (["c1/a.png", "c2/z.png"], ["a.png", "z.png", "zz.png"]),
        (["c/B.png", "c/a.png"], ["B.png", "a.png", "zz.png"]),
    ] {
        let dir = TempDir::new().unwrap();
        let sources = [
            cbz(&dir, "1.cbz", &pages),
            cbz(&dir, "2.cbz", &["x/zz.png"]),
        ];
        let report = merge_archives(&sources, None, &CancelToken::default(), &mut ()).unwrap();
        let merged = entries(&report.output);
        let read: Vec<_> = merged.iter().map(|(name, _)| name).collect();
        assert_eq!(read, expected);
        assert_eq!(report.renamed, expected[0].starts_with("001"));
        let data: Vec<_> = merged.iter().map(|(_, data)| data).collect();
        assert_eq!(data, [pages[0], pages[1], "x/zz.png"]);
    }
}

#[test]
fn split_keeps_the_page_order_without_folders() {
    let dir = TempDir::new().unwrap();
    let chapters = [chapter("1", "", &[1, 2]), chapter("2", "", &[3, 4])];
    let run = |pages: &[&str]| {
        let source = cbz(&dir, "T.cbz", pages);
        let rules = PageRules::default();
        let out = dir.path().join("out");
        split_chapters(
            &source,
            &out,
            &chapters,
            None,
            &rules,
            &overwrite(true),
            &mut (),
        )
    };

    let mixed = [
        "a/Main - p001.png",
        "b/Extra - p002.png",
        // By number these are in order, whatever their folders say.
        "b/p003.png",
        "a/p004.png",
    ];
    let report = run(&mixed).unwrap();
    assert_eq!(report.numbered, ["001"]);
    assert_eq!(
        entries(&report.created[0]),
        [
            ("001-Main - p001.png".into(), mixed[0].into()),
            ("002-Extra - p002.png".into(), mixed[1].into()),
        ]
    );
    assert_eq!(names(&report.created[1]), ["p003.png", "p004.png"]);

    // Every folder starts at 1, so the ranges do not say which one is meant.
    let error = run(&["a/1.png", "b/1.png", "b/2.png"]).unwrap_err();
    assert!(matches!(error, ChapterError::SamePageName { .. }));
}

#[test]
fn split_chapters_keep_their_title() {
    let dir = TempDir::new().unwrap();
    let title = "Don’t ❤ “Me” #1";
    let page = format!("T - c001 (v01) - p001 [dig] [{title}] [P] [nao].png");
    let source = cbz(&dir, "T v01.cbz", &[&page]);
    let out = dir.path().join("v01");
    let report = split_by_names(&source, &out, "T", Some("P"), &overwrite(false), &mut ()).unwrap();
    let expected = format!("{}.cbz", release_filename(&format!("01.001 - {title}")));
    assert_eq!(file_names(&report.created), [expected]);
}

#[test]
fn merge_output_can_be_elsewhere_or_a_source() {
    let dir = TempDir::new().unwrap();
    let sources = || {
        [
            cbz(&dir, "c1.cbz", &["001.png"]),
            cbz(&dir, "c2.cbz", &["002.png"]),
        ]
    };

    let out = dir.path().join("some/dir/Title v01.5");
    let report = merge_archives(&sources(), Some(&out), &CancelToken::default(), &mut ()).unwrap();
    assert_eq!(report.output, dir.path().join("some/dir/Title v01.5.cbz"));
    assert_eq!(names(&report.output), ["001.png", "002.png"]);
    assert_eq!(listing(dir.path()), ["some"]);

    let second = dir.path().join("c2.cbz");
    let report =
        merge_archives(&sources(), Some(&second), &CancelToken::default(), &mut ()).unwrap();
    assert_eq!(report.output, second);
    assert_eq!(names(&second), ["001.png", "002.png"]);
    assert_eq!(listing(dir.path()), ["c2.cbz", "some"]);

    // The same file as `c2.cbz` where the file system ignores case.
    let shouted = dir.path().join("C2.cbz");
    let report =
        merge_archives(&sources(), Some(&shouted), &CancelToken::default(), &mut ()).unwrap();
    assert_eq!(names(&report.output), ["001.png", "002.png"]);
}

#[test]
fn merge_never_replaces_another_file() {
    let dir = TempDir::new().unwrap();
    let other = cbz(&dir, "a.cbz", &["009.png"]);
    let sources = [
        cbz(&dir, "b.cbz", &["001.png"]),
        cbz(&dir, "c.cbz", &["002.png"]),
    ];
    let error =
        merge_archives(&sources, Some(&other), &CancelToken::default(), &mut ()).unwrap_err();
    assert!(matches!(error, ChapterError::OutputExists(path) if path == other));
    assert_eq!(listing(dir.path()), ["a.cbz", "b.cbz", "c.cbz"]);
    assert_eq!(names(&other), ["009.png"]);
}

#[test]
fn merge_output_is_named_like_a_zip() {
    let dir = TempDir::new().unwrap();
    // What an archive is comes from its content, so these are fine as sources.
    for (name, output) in [
        ("x v01.5.CBR", "x v01.5.cbz"),
        ("y v01.5", "y v01.5.cbz"),
        ("z.ZIP", "z.ZIP"),
    ] {
        let first = cbz(&dir, name, &["001.png"]);
        let second = cbz(&dir, "c.cbz", &["002.png"]);
        let report = merge_archives(
            &[first.clone(), second],
            None,
            &CancelToken::default(),
            &mut (),
        )
        .unwrap();
        assert_eq!(report.output, dir.path().join(output));
        assert_eq!(listing(dir.path()), [output]);
        fs::remove_file(report.output).unwrap();
    }
}

#[test]
fn merge_refuses_bad_input() {
    let dir = TempDir::new().unwrap();
    let good = cbz(&dir, "c1.cbz", &["001.png"]);
    let fail = |other: PathBuf| {
        let before = listing(dir.path());
        let error = merge_archives(
            &[good.clone(), other],
            None,
            &CancelToken::default(),
            &mut (),
        )
        .unwrap_err();
        assert_eq!(listing(dir.path()), before, "{error}");
        assert_eq!(names(&good), ["001.png"]);
        error
    };

    folder(&dir, "sub", &["002.png"]);
    assert!(matches!(
        fail(dir.path().join("sub")),
        ChapterError::NotAnArchive(_)
    ));
    assert!(matches!(
        fail(dir.path().join("sub/002.png")),
        ChapterError::Archive(_)
    ));
    assert!(matches!(
        fail(dir.path().join("sub/../c1.cbz")),
        ChapterError::SameArchive(_)
    ));
    let empty = cbz(&dir, "empty.cbz", &["ComicInfo.xml"]);
    assert!(matches!(fail(empty), ChapterError::NoImages(_)));
    let same = cbz(&dir, "same.cbz", &["a/002.png", "a/002.PNG"]);
    assert!(matches!(fail(same), ChapterError::SamePageName { .. }));

    let two = [good.clone(), cbz(&dir, "c2.cbz", &["002.png"])];
    let sub = dir.path().join("sub");
    assert!(matches!(
        merge_archives(&two, Some(&sub), &CancelToken::default(), &mut ()),
        Err(ChapterError::OutputIsFolder(_))
    ));
    assert!(matches!(
        merge_archives(&two[..1], None, &CancelToken::default(), &mut ()),
        Err(ChapterError::TooFewArchives)
    ));
}

#[test]
fn merge_keeps_every_source_after_a_failure_or_cancel() {
    let dir = TempDir::new().unwrap();
    let first = cbz(&dir, "c1.cbz", &["001.png"]);
    let second = cbz(&dir, "c2.cbz", &["002.png", "003.png"]);
    let both = [first, second.clone()];
    let out = dir.path().join("out.cbz");
    let untouched = || {
        let bytes: Vec<_> = both.iter().map(|path| fs::read(path).unwrap()).collect();
        (listing(dir.path()), bytes)
    };

    let before = untouched();
    let cancel = CancelToken::default();
    let mut observer = CancelAt("c2.cbz", cancel.clone());
    let error = merge_archives(&both, None, &cancel, &mut observer).unwrap_err();
    assert!(matches!(error, ChapterError::NotMerged(Stop::Cancelled(_))));
    assert_eq!(untouched(), before);

    damage(&second, "003.png");
    let before = untouched();
    for output in [None, Some(out.as_path())] {
        let error = merge_archives(&both, output, &CancelToken::default(), &mut ()).unwrap_err();
        assert!(error.to_string().contains("003.png"), "{error}");
        assert_eq!(untouched(), before);
    }
}

#[cfg(unix)]
#[test]
fn merge_reports_an_archive_it_cannot_delete() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let first = cbz(&dir, "c1.cbz", &["001.png"]);
    let locked = cbz(&dir, "locked/c2.cbz", &["002.png"]);
    let parent = dir.path().join("locked");
    let mode = |mode| fs::set_permissions(&parent, fs::Permissions::from_mode(mode)).unwrap();

    mode(0o500);
    let report = merge_archives(
        &[first.clone(), locked.clone()],
        None,
        &CancelToken::default(),
        &mut (),
    );
    mode(0o700);
    // Root can delete it all the same.
    if let [(path, _)] = &report.unwrap().not_deleted[..] {
        assert_eq!(*path, locked);
    }
    assert_eq!(names(&first), ["001.png", "002.png"]);
}

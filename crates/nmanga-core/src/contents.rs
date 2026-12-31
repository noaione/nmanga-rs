//! Reading a contents page from lines of text.
//!
//! The inputs are the lines that the text reader found, with where they are on the page. Nothing in
//! here needs a model or an image.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt;
use std::sync::LazyLock;

use regex::Regex;

use crate::number::Number;

type TitlePart = (f32, f32, String);
type PagePart = (f32, u32);

/// A line of text read from a page.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub text: String,
    pub confidence: f32,
    /// In pixels, on the page.
    pub center: [f32; 2],
    /// In pixels, the width and height of the box before it was turned.
    pub size: [f32; 2],
    /// In radians, the turn of the box from upright.
    pub angle: f32,
}

/// What is unsure about an [`Entry`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Note {
    /// The number was missing and the ones around it left only one choice.
    FilledNumber,
    /// The title was in capitals and was changed to title case, which loses names such as NASA.
    TitleInCaps,
    /// The printed page is not after the one before it.
    PageNotUp,
}

impl Note {
    /// What the user is told.
    pub fn message(self) -> &'static str {
        match self {
            Self::FilledNumber => "the chapter number was missing and was filled in",
            Self::TitleInCaps => "the title was in capitals, so names in capitals may be lost",
            Self::PageNotUp => "the first page does not go up from the one before it",
        }
    }
}

impl fmt::Display for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

/// One chapter found on a contents page.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub number: Option<Number>,
    pub title: Option<String>,
    /// The page printed on the contents page, before any shift.
    pub printed: Option<u32>,
    pub notes: Vec<Note>,
}

/// Everything found on a contents page.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Parsed {
    pub entries: Vec<Entry>,
    /// The headings that are not chapters, such as an afterword or credits.
    pub skipped: Vec<String>,
}

/// Read the entries of a contents page.
///
/// Lines read with less confidence than this are too unsure to make entries from.
const MIN_CONFIDENCE: f32 = 0.45;

/// Read the entries of a contents page.
///
/// The lines are turned back by the usual tilt of the page, and a few layouts for where the title
/// and the page number of an entry are are tried. The one where the most entries have a page
/// number, the numbers go up and the fewest lines are left over is kept.
pub fn parse(lines: &[Line]) -> Parsed {
    if lines.is_empty() {
        return Parsed::default();
    }
    let tilt = page_tilt(lines);
    let all_end_dots = lines.iter().any(|line| has_leader_dots(&line.text));
    let mut work: Vec<WorkLine> = lines
        .iter()
        .filter_map(|line| {
            if !line.confidence.is_finite() || line.confidence < MIN_CONFIDENCE {
                return None;
            }
            let text = clean_line(&line.text, all_end_dots);
            if text.is_empty() || is_page_heading(&text) || is_letter_noise(&text, line.confidence)
            {
                return None;
            }
            let [x, y] = unrotate(line.center, tilt);
            Some(WorkLine {
                text,
                x,
                y,
                width: line.size[0].max(1.0),
                height: line.size[1].max(1.0),
                angle: line.angle,
                hidden: false,
            })
        })
        .collect();
    if work.is_empty() {
        return Parsed::default();
    }
    work.sort_by(|a, b| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)));
    let height = median(work.iter().map(|line| line.height));
    let mut labels = find_labels(&work);
    drop_duplicate_prologues(&work, &mut labels);
    attach_stacked_labels(&mut work, &mut labels, height);
    let rows = make_rows(&work);
    let skip_words = skip_rows(&work, &rows);
    let (mut best_score, mut best_parsed) =
        parse_rows(&work, &rows, &skip_words, &labels, height, all_end_dots);
    let has_turned_label = work.iter().enumerate().any(|(at, line)| {
        labels.contains_key(&at) && line.angle.abs() > std::f32::consts::FRAC_PI_4
    });
    if has_turned_label
        && let Some((score, parsed)) = parse_columns(&work, &labels, height, all_end_dots)
        && score > best_score
    {
        best_score = score;
        best_parsed = parsed;
    }
    let _ = best_score;
    best_parsed
}

/// Reads a contents page whose chapters stand in columns under turned headings, with their page
/// numbers in a row further down.
fn parse_columns(
    work: &[WorkLine],
    labels: &BTreeMap<usize, Anchor>,
    height: f32,
    all_end_dots: bool,
) -> Option<(i64, Parsed)> {
    struct Column {
        line: usize,
        anchor: Anchor,
        lines: Vec<usize>,
    }
    let mut columns: Vec<Column> = labels
        .iter()
        .filter(|&(at, _)| work[*at].angle.abs() > std::f32::consts::FRAC_PI_4)
        .map(|(&at, anchor)| Column {
            line: at,
            anchor: anchor.clone(),
            lines: Vec::new(),
        })
        .collect();
    if columns.len() < 2 {
        return None;
    }
    columns.sort_by(|a, b| work[a.line].x.total_cmp(&work[b.line].x));
    let anchor_lines: BTreeSet<usize> = columns.iter().map(|column| column.line).collect();
    let top = columns
        .iter()
        .map(|column| work[column.line].y - work[column.line].height / 2.0)
        .fold(f32::INFINITY, f32::min);
    // The page numbers that share a row below the columns end the entries; anything further down
    // is a footer.
    let mut page_rows: Vec<(f32, usize)> = Vec::new();
    for (at, line) in work.iter().enumerate() {
        if anchor_lines.contains(&at) || line.y < top {
            continue;
        }
        let (title, page) = split_page(&line.text);
        if title.is_empty() && page.is_some() {
            if let Some(row) = page_rows
                .iter_mut()
                .find(|(y, _)| (line.y - *y).abs() <= height)
            {
                row.1 += 1;
                row.0 = (row.0 * (row.1 - 1) as f32 + line.y) / row.1 as f32;
            } else {
                page_rows.push((line.y, 1));
            }
        }
    }
    let page_row = page_rows
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .max_by_key(|(_, count)| *count)
        .map(|(y, _)| y + height * 2.0);
    let mut spacing: Vec<f32> = columns
        .windows(2)
        .map(|pair| work[pair[1].line].x - work[pair[0].line].x)
        .filter(|gap| *gap > 0.0)
        .collect();
    spacing.sort_by(f32::total_cmp);
    let reach = if let Some(median) = spacing.get(spacing.len() / 2) {
        median * 1.5
    } else {
        height * 8.0
    };
    let mut skipped = Vec::new();
    let mut leftover = 0usize;
    for (at, line) in work.iter().enumerate() {
        if anchor_lines.contains(&at) {
            continue;
        }
        let (title, _) = split_page(&line.text);
        if skip_heading(&title).is_some() {
            if !skipped.iter().any(|seen| seen == &title) {
                skipped.push(title);
            }
            continue;
        }
        if line.y < top || page_row.is_some_and(|row| line.y > row) {
            leftover += 1;
            continue;
        }
        let nearest = columns
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| {
                (line.x - work[a.line].x)
                    .abs()
                    .total_cmp(&(line.x - work[b.line].x).abs())
            })
            .map(|(index, column)| (index, (line.x - work[column.line].x).abs()));
        match nearest {
            Some((index, distance)) if distance <= reach => columns[index].lines.push(at),
            _ => leftover += 1,
        }
    }
    let mut raw = Vec::with_capacity(columns.len());
    for column in columns {
        let anchor_line = &work[column.line];
        let mut entry = RawEntry {
            y: anchor_line.y,
            kind: Some(column.anchor.kind),
            titles: Vec::new(),
            pages: Vec::new(),
            notes: Vec::new(),
            span: [f32::INFINITY, f32::NEG_INFINITY],
        };
        add_text(
            &mut entry,
            anchor_line,
            &column.anchor.remainder,
            anchor_line.x + 0.1,
        );
        let mut lines = column.lines;
        lines.sort_by(|&a, &b| {
            work[a]
                .y
                .total_cmp(&work[b].y)
                .then(work[a].x.total_cmp(&work[b].x))
        });
        for line in lines {
            add_text(&mut entry, &work[line], &work[line].text, work[line].x);
        }
        raw.push(entry);
    }
    let entries = resolve(raw, all_end_dots);
    let score = score(&entries, leftover);
    Some((score, Parsed { entries, skipped }))
}

/// A title that repeats a Prologue or Prelude word just below the label is a title, not a second
/// entry.
fn drop_duplicate_prologues(work: &[WorkLine], labels: &mut BTreeMap<usize, Anchor>) {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut remove = Vec::new();
    for (&at, anchor) in labels.iter() {
        if !matches!(anchor.kind, LabelKind::Prologue) || !anchor.remainder.trim().is_empty() {
            continue;
        }
        let word = work[at]
            .text
            .split(|ch: char| ch.is_whitespace() || matches!(ch, ':' | '-' | '.'))
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if (word == "prelude" || word == "prologue") && !seen.insert(word) {
            remove.push(at);
        }
    }
    for at in remove {
        labels.remove(&at);
    }
}

/// A label such as Shift with its number on the next line in the same box takes that number.
fn attach_stacked_labels(work: &mut [WorkLine], labels: &mut BTreeMap<usize, Anchor>, height: f32) {
    let missing: Vec<usize> = labels
        .iter()
        .filter(|(_, anchor)| matches!(anchor.kind, LabelKind::Missing))
        .map(|(&at, _)| at)
        .collect();
    for at in missing {
        let anchor = anchor_line_shape(&work[at]);
        let mut found = None;
        for (li, line) in work.iter().enumerate() {
            if li == at || line.hidden || labels.contains_key(&li) {
                continue;
            }
            let Some(number) = parse_number_token(line.text.trim()) else {
                continue;
            };
            if line.y <= anchor.1 {
                continue;
            }
            if line.y - anchor.1 > (anchor.3 + line.height) / 2.0 + height * 0.25 {
                continue;
            }
            if (line.x - anchor.0).abs() > anchor.2.max(line.width) * 0.75 {
                continue;
            }
            found = Some((li, number));
            break;
        }
        if let Some((li, number)) = found {
            if let Some(anchor) = labels.get_mut(&at) {
                anchor.kind = LabelKind::Number(number);
            }
            work[li].hidden = true;
        }
    }
}

fn anchor_line_shape(line: &WorkLine) -> (f32, f32, f32, f32) {
    (line.x, line.y, line.width, line.height)
}

fn parse_rows(
    work: &[WorkLine],
    rows: &[Row],
    skip_words: &[Option<String>],
    labels: &BTreeMap<usize, Anchor>,
    height: f32,
    all_end_dots: bool,
) -> (i64, Parsed) {
    let mut skipped = Vec::new();
    let mut anchored = Vec::new();
    let mut loose = Vec::new();
    let mut skipping = false;
    for (row_at, row) in rows.iter().enumerate() {
        if let Some(name) = &skip_words[row_at] {
            if !skipped.iter().any(|seen| seen == name) {
                skipped.push(name.clone());
            }
            skipping = true;
            continue;
        }
        let anchors: Vec<(usize, Anchor)> = row
            .lines
            .iter()
            .enumerate()
            .filter_map(|(at, &line)| labels.get(&line).cloned().map(|anchor| (at, anchor)))
            .collect();
        if anchors.is_empty() {
            if skipping {
                continue;
            }
            loose.push(LooseRow {
                y: row.y,
                lines: row.lines.clone(),
            });
            continue;
        }
        skipping = false;
        let anchor_lines: Vec<usize> = anchors.iter().map(|(at, _)| row.lines[*at]).collect();
        let mut segments: Vec<Vec<usize>> =
            anchors.iter().map(|(at, _)| vec![row.lines[*at]]).collect();
        let others: Vec<usize> = row
            .lines
            .iter()
            .copied()
            .filter(|line| !anchor_lines.contains(line))
            .collect();
        let is_page_only = |line: usize| {
            let (title, page) = split_page(&work[line].text);
            page.is_some() && title.is_empty()
        };
        let page_only: Vec<usize> = others
            .iter()
            .copied()
            .filter(|&line| is_page_only(line))
            .collect();
        let rest: Vec<usize> = others
            .iter()
            .copied()
            .filter(|&line| !is_page_only(line))
            .collect();
        let tolerance = height * 2.0;
        if anchors.len() > 1 && page_only.len() == anchors.len() {
            for (segment, line) in segments.iter_mut().zip(page_only) {
                segment.push(line);
            }
            if rest.len() == anchors.len() {
                for (segment, line) in segments.iter_mut().zip(rest) {
                    segment.push(line);
                }
            } else {
                for line in rest {
                    let x = work[line].x;
                    let nearest = anchor_lines
                        .iter()
                        .enumerate()
                        .min_by(|(_, a), (_, b)| {
                            (x - work[**a].x).abs().total_cmp(&(x - work[**b].x).abs())
                        })
                        .map_or(0, |(at, _)| at);
                    segments[nearest].push(line);
                }
            }
        } else if anchors.len() > 1 {
            for line in others {
                let x = work[line].x;
                let nearest = anchor_lines
                    .iter()
                    .enumerate()
                    .min_by(|(_, a), (_, b)| {
                        (x - work[**a].x).abs().total_cmp(&(x - work[**b].x).abs())
                    })
                    .map_or(0, |(at, _)| at);
                segments[nearest].push(line);
            }
        } else {
            for line in others {
                if work[line].x > work[anchor_lines[0]].x {
                    segments[0].push(line);
                    continue;
                }
                match nearest_near_anchor(work, &anchor_lines, line, tolerance) {
                    Some(at) => segments[at].push(line),
                    None => loose.push(LooseRow {
                        y: work[line].y,
                        lines: vec![line],
                    }),
                }
            }
        }
        for (_, anchor) in anchors {
            let segment = segments.remove(0);
            anchored.push(anchored_entry(work, &segment, anchor));
        }
    }

    // Lines far apart on one row are often from different columns, so split them, but keep a page
    // number that is far to the right with the title row it belongs to.
    let tolerance = height * 3.0;
    let mut split: Vec<LooseRow> = Vec::new();
    for row in loose {
        let clusters = split_row_lines(work, &row.lines, height);
        let mut pieces: Vec<(bool, Vec<usize>)> = clusters
            .into_iter()
            .map(|lines| {
                let span = row_span(work, &lines);
                let near = anchored
                    .iter()
                    .any(|entry| spans_within(entry.span, span, tolerance));
                (near, lines)
            })
            .collect();
        let page_only = |lines: &[usize]| {
            lines.iter().all(|&line| {
                let (title, page) = split_page(&work[line].text);
                title.is_empty() && page.is_some()
            })
        };
        let text_clusters = pieces.iter().filter(|(_, lines)| !page_only(lines)).count();
        if text_clusters == 1
            && let Some(at) = pieces.iter().position(|(_, lines)| !page_only(lines))
        {
            let mut moved = Vec::new();
            for (_, lines) in &mut pieces {
                if page_only(lines) {
                    moved.append(lines);
                }
            }
            pieces[at].1.extend(moved);
        }
        for (_, lines) in pieces {
            if !lines.is_empty() {
                split.push(LooseRow { y: row.y, lines });
            }
        }
    }
    let loose = split;

    let strategies = [Loose::Below, Loose::Above, Loose::Nearest, Loose::Ignore];
    let mut best: Option<(i64, Parsed)> = None;
    for strategy in strategies {
        let (entries, leftover) = build(&anchored, &loose, work, height, strategy, all_end_dots);
        let score = score(&entries, leftover);
        if best
            .as_ref()
            .is_none_or(|(best_score, _)| score > *best_score)
        {
            best = Some((
                score,
                Parsed {
                    entries,
                    skipped: skipped.clone(),
                },
            ));
        }
    }
    best.unwrap_or_else(|| {
        (
            0,
            Parsed {
                entries: Vec::new(),
                skipped,
            },
        )
    })
}

fn line_span(work: &WorkLine) -> [f32; 2] {
    [work.x - work.width / 2.0, work.x + work.width / 2.0]
}

fn spans_within(a: [f32; 2], b: [f32; 2], tolerance: f32) -> bool {
    a[0] - tolerance <= b[1] && b[0] <= a[1] + tolerance
}

/// The anchor line whose span is within `tolerance` of this line and closest across the line.
fn nearest_near_anchor(
    work: &[WorkLine],
    anchor_lines: &[usize],
    line: usize,
    tolerance: f32,
) -> Option<usize> {
    let span = line_span(&work[line]);
    let mut best: Option<(usize, f32)> = None;
    for (at, &anchor) in anchor_lines.iter().enumerate() {
        if !spans_within(line_span(&work[anchor]), span, tolerance) {
            continue;
        }
        let distance = (work[line].x - work[anchor].x).abs();
        if best.is_none_or(|(_, closest)| distance < closest) {
            best = Some((at, distance));
        }
    }
    best.map(|(at, _)| at)
}

/// Splits the lines of one row where there is a wide horizontal gap between them.
fn split_row_lines(work: &[WorkLine], lines: &[usize], height: f32) -> Vec<Vec<usize>> {
    let mut lines = lines.to_vec();
    lines.sort_by(|&a, &b| line_span(&work[a])[0].total_cmp(&line_span(&work[b])[0]));
    let tolerance = height * 2.0;
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut right = f32::NEG_INFINITY;
    for line in lines {
        let span = line_span(&work[line]);
        if let Some(group) = groups.last_mut()
            && span[0] <= right + tolerance
        {
            group.push(line);
            right = right.max(span[1]);
            continue;
        }
        right = span[1];
        groups.push(vec![line]);
    }
    groups
}

/// The lines turned back by `tilt`, around the origin. Translation does not matter to the layouts.
fn unrotate([x, y]: [f32; 2], tilt: f32) -> [f32; 2] {
    let (sin, cos) = tilt.sin_cos();
    [x * cos + y * sin, y * cos - x * sin]
}

/// The usual turn of the lines of a page.
fn page_tilt(lines: &[Line]) -> f32 {
    let mut angles: Vec<f32> = lines
        .iter()
        .map(|line| line.angle)
        .filter(|angle| angle.is_finite())
        .collect();
    if angles.is_empty() {
        return 0.0;
    }
    angles.sort_by(f32::total_cmp);
    angles[angles.len() / 2]
}

fn median(values: impl Iterator<Item = f32>) -> f32 {
    let mut values: Vec<f32> = values.filter(|v| v.is_finite()).collect();
    if values.is_empty() {
        return 1.0;
    }
    values.sort_by(f32::total_cmp);
    values[values.len() / 2]
}

struct WorkLine {
    text: String,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    angle: f32,
    hidden: bool,
}

struct Row {
    y: f32,
    lines: Vec<usize>,
}

struct LooseRow {
    y: f32,
    lines: Vec<usize>,
}

/// Groups lines that stand on the same line of the page.
fn make_rows(work: &[WorkLine]) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut heights: Vec<f32> = Vec::new();
    for (at, line) in work.iter().enumerate() {
        if line.hidden {
            continue;
        }
        if let Some(row) = rows.last_mut()
            && (line.y - row.y).abs()
                <= 0.5
                    * heights
                        .last()
                        .copied()
                        .unwrap_or(line.height)
                        .min(line.height)
        {
            let count = row.lines.len() as f32;
            row.y = (row.y * count + line.y) / (count + 1.0);
            row.lines.push(at);
            continue;
        }
        rows.push(Row {
            y: line.y,
            lines: vec![at],
        });
        heights.push(line.height);
    }
    for row in &mut rows {
        row.lines.sort_by(|&a, &b| {
            work[a]
                .x
                .total_cmp(&work[b].x)
                .then(work[a].y.total_cmp(&work[b].y))
        });
    }
    rows
}

#[derive(Debug, Clone)]
struct Anchor {
    kind: LabelKind,
    /// The rest of the label line, with the label removed.
    remainder: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LabelKind {
    Number(Number),
    /// An extra chapter, with its printed ordinal if it had one and the word to use as its title
    /// when nothing else is printed.
    Extra(Option<u32>, &'static str),
    Prologue,
    /// A label whose number was not printed with it.
    Missing,
}

#[derive(Debug, Clone)]
struct RawEntry {
    y: f32,
    kind: Option<LabelKind>,
    /// Title lines, with where they is.
    titles: Vec<TitlePart>,
    /// Pages found, with where they is.
    pages: Vec<PagePart>,
    notes: Vec<Note>,
    /// The left and right edge of what was read for this entry.
    span: [f32; 2],
}

/// Finds which leading words are labels, including ones that only repeat with different numbers.
fn find_labels(work: &[WorkLine]) -> BTreeMap<usize, Anchor> {
    let known: BTreeSet<&str> = [
        "chapter",
        "ch",
        "chap",
        "episode",
        "ep",
        "lesson",
        "day",
        "shift",
        "verse",
        "act",
        "part",
        "stage",
        "case",
        "file",
        "arc",
        "route",
        "round",
        "mission",
        "quest",
        "level",
        "rank",
        "phase",
        "movement",
        "track",
        "issue",
        "section",
        "trial",
        "task",
        "incident",
        "prologue",
        "prelude",
        "interlude",
        "epilogue",
        "epilog",
        "bonus",
        "extra",
        "omake",
        "special",
        "gaiden",
        "intermission",
    ]
    .into_iter()
    .collect();
    let mut seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut matches = Vec::new();
    for (at, line) in work.iter().enumerate() {
        let Some((word, number, rest)) = leading_label_parts(&line.text) else {
            continue;
        };
        let key = word.to_ascii_lowercase();
        if matches!(key.as_str(), "page" | "pages" | "pg" | "p" | "contents") {
            continue;
        }
        if let Some(number) = &number {
            seen.entry(key.clone()).or_default().insert(number.clone());
        }
        matches.push((at, key, number, rest));
    }
    let mut labels = BTreeMap::new();
    // Labels of two words, which are often side stories, go before the one-word pass so that their
    // second word is not taken for the title.
    const PHRASES: [(&str, &str); 12] = [
        ("side story", "Side Story"),
        ("short story", "Short Story"),
        ("special story", "Special Story"),
        ("bonus story", "Bonus Story"),
        ("extra story", "Extra Story"),
        ("bonus manga", "Bonus Manga"),
        ("extra manga", "Extra Manga"),
        ("bonus chapter", "Bonus"),
        ("extra chapter", "Extra"),
        ("special chapter", "Special"),
        ("special short story", "Special"),
        ("short stories", "Short Story"),
    ];
    for (at, line) in work.iter().enumerate() {
        if labels.contains_key(&at) {
            continue;
        }
        let lower = line.text.to_lowercase();
        for (phrase, title) in PHRASES {
            if !lower.starts_with(phrase) {
                continue;
            }
            let rest = &line.text[phrase.len()..];
            let rest = rest.trim_start_matches([':', '-', '–', '—', '.', '·', '・', ' ', '\t']);
            let (number, rest) = take_number(rest);
            let mut remainder = strip_label_separators(rest);
            if title == "Special" && lower.starts_with("special short story") {
                remainder.clear();
            }
            labels.insert(
                at,
                Anchor {
                    kind: LabelKind::Extra(number.as_deref().and_then(parse_digit), title),
                    remainder,
                },
            );
            break;
        }
    }
    for (at, key, number, rest) in matches {
        if labels.contains_key(&at) {
            continue;
        }
        let is_known = known.contains(key.as_str());
        let repeats = seen.get(&key).is_some_and(|numbers| numbers.len() >= 2);
        if !is_known && !repeats {
            continue;
        }
        let kind = match key.as_str() {
            "bonus" => LabelKind::Extra(number.as_deref().and_then(parse_digit), "Bonus"),
            "extra" => LabelKind::Extra(number.as_deref().and_then(parse_digit), "Extra"),
            "interlude" => LabelKind::Extra(number.as_deref().and_then(parse_digit), "Interlude"),
            "epilogue" => LabelKind::Extra(number.as_deref().and_then(parse_digit), "Epilogue"),
            "epilog" => LabelKind::Extra(number.as_deref().and_then(parse_digit), "Epilog"),
            "omake" => LabelKind::Extra(number.as_deref().and_then(parse_digit), "Omake"),
            "special" => LabelKind::Extra(number.as_deref().and_then(parse_digit), "Special"),
            "gaiden" => LabelKind::Extra(number.as_deref().and_then(parse_digit), "Gaiden"),
            "intermission" => {
                LabelKind::Extra(number.as_deref().and_then(parse_digit), "Intermission")
            }
            "prologue" | "prelude" => LabelKind::Prologue,
            _ => number
                .as_deref()
                .and_then(parse_number_token)
                .map_or(LabelKind::Missing, LabelKind::Number),
        };
        let mut remainder = strip_label_separators(&rest);
        if matches!(kind, LabelKind::Extra(_, "Special")) {
            let lower = remainder.to_ascii_lowercase();
            if lower == "short story" || lower == "short stories" {
                remainder.clear();
            }
        }
        labels.insert(at, Anchor { kind, remainder });
    }
    // The Japanese label, such as 第58話.
    static JAPANESE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^第\s*([0-9Ool]+)\s*(?:話|章|回|部|篇|巻)\s*(.*)$").expect("fixed pattern")
    });
    for (at, line) in work.iter().enumerate() {
        if labels.contains_key(&at) {
            continue;
        }
        let Some(found) = JAPANESE.captures(&line.text) else {
            continue;
        };
        let rest = found[2].trim_start().to_owned();
        if let Some(number) = parse_number_token(&found[1]) {
            labels.insert(
                at,
                Anchor {
                    kind: LabelKind::Number(number),
                    remainder: strip_label_separators(&rest),
                },
            );
        }
    }
    labels
}

/// `Chapter 12`, `Bonus 1` or `Day 3`, split into the word, the number and the rest.
fn leading_label_parts(text: &str) -> Option<(String, Option<String>, String)> {
    static LEADING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^([A-Za-z][A-Za-z'\-]*)(\.?)\s*(.*)$").expect("fixed pattern")
    });
    let found = LEADING.captures(text.trim_start())?;
    let word = format!("{}{}", &found[1], &found[2]);
    let rest = found[3].trim_start();
    let (number, rest) = take_number(rest);
    Some((word, number, rest.to_owned()))
}

/// A number at the start of `text`, and what follows it.
fn take_number(text: &str) -> (Option<String>, &str) {
    let text = text
        .trim_start_matches([':', '-', '–', '—', '.', '#'])
        .trim_start();
    let mut end = 0;
    let mut dots = 0;
    let mut has_digit = false;
    for (at, ch) in text.char_indices() {
        let numeric =
            ch.is_ascii_digit() || matches!(ch, 'O' | 'o' | 'l') || (ch == '.' && end == at);
        if !numeric {
            break;
        }
        if ch == '.' {
            dots += 1;
            if dots > 1 {
                break;
            }
        } else if ch.is_ascii_digit() {
            has_digit = true;
        }
        end = at + ch.len_utf8();
    }
    if end == 0 {
        if let Some(ch) = text.chars().next()
            && let Some(digit) = circled_digit(ch)
        {
            return (Some(digit.to_string()), &text[ch.len_utf8()..]);
        }
        return (None, text);
    }
    let token = &text[..end];
    let looks_number =
        has_digit || (token.len() <= 2 && token.chars().all(|ch| matches!(ch, 'O' | 'o' | 'l')));
    let after = &text[end..];
    if !looks_number || after.starts_with(|ch: char| ch.is_ascii_digit()) {
        return (None, text);
    }
    (Some(token.to_owned()), after)
}

fn strip_label_separators(text: &str) -> String {
    text.trim_start()
        .trim_start_matches([':', '-', '–', '—', '.', '·', '・'])
        .trim_start()
        .to_owned()
}

fn parse_digit(token: &str) -> Option<u32> {
    let token = token.replace(['O', 'o'], "0").replace('l', "1");
    if token.is_empty() || !token.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    token.parse().ok()
}

fn circled_digit(ch: char) -> Option<u32> {
    match ch {
        '\u{24EA}' => Some(0),
        '\u{2460}'..='\u{2473}' => Some(ch as u32 - '\u{2460}' as u32 + 1),
        _ => None,
    }
}

/// A chapter number such as `12`, `61.5`, `②` or `l2`.
fn parse_number_token(token: &str) -> Option<Number> {
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    let mut converted = String::new();
    let mut has_digit = false;
    for ch in token.chars() {
        if let Some(digit) = circled_digit(ch) {
            converted.push(char::from_digit(digit, 10)?);
            has_digit = true;
        } else if ch.is_ascii_digit() {
            converted.push(ch);
            has_digit = true;
        } else {
            match ch {
                '.' => converted.push('.'),
                'O' | 'o' => converted.push('0'),
                'l' => converted.push('1'),
                _ => return None,
            }
        }
    }
    if !has_digit && !token.chars().all(|ch| matches!(ch, 'O' | 'o' | 'l')) {
        return None;
    }
    converted.parse().ok()
}

/// Cleans text that was read from a page, for a field that is filled by a click.
pub fn clean_text(text: &str) -> String {
    let normalized = normalize_text(text);
    finish_text(&normalized, false)
}

/// Cleans a title read from a page.
pub fn clean_title(text: &str) -> String {
    clean_title_with(text, false).0
}

fn clean_line(text: &str, all_end_dots: bool) -> String {
    let normalized = normalize_text(text);
    finish_text(&normalized, all_end_dots)
}

fn clean_title_with(text: &str, all_end_dots: bool) -> (String, bool) {
    let normalized = normalize_text(text);
    let finished = finish_text(&normalized, all_end_dots);
    title_case(&finished)
}

/// The characters, quotes, dashes and spacing of text read from a page.
fn normalize_text(text: &str) -> String {
    let keep_wide = has_japanese_or_chinese(text);
    let mut chars: Vec<char> = Vec::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '‘' | '’' | '‚' | '‛' | '′' | '`' | '´' | 'ʼ' => chars.push('\''),
            '“' | '”' | '„' | '‟' | '″' => chars.push('"'),
            '\u{2010}'..='\u{2012}' | '\u{2212}' | '\u{FE58}' | '\u{FE63}' => chars.push('-'),
            '…' => chars.extend(['.', '.', '.']),
            '一' if chars.last().is_some_and(|last| is_katakana(*last)) => chars.push('ー'),
            '\u{3000}' | '\u{00A0}' => chars.push(' '),
            '\u{FF01}'..='\u{FF5E}' => {
                let ascii = char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch);
                if ascii.is_ascii_alphanumeric() || !keep_wide {
                    chars.push(ascii);
                } else {
                    chars.push(ch);
                }
            }
            other => chars.push(other),
        }
    }
    // Two or more dots become an ellipsis of three.
    let mut out = String::with_capacity(text.len());
    let mut dots = 0;
    let flush = |out: &mut String, dots: &mut usize| {
        match *dots {
            0 => {}
            1 => out.push('.'),
            _ => out.push_str("..."),
        }
        *dots = 0;
    };
    for ch in chars {
        if ch == '.' {
            dots += 1;
        } else {
            flush(&mut out, &mut dots);
            out.push(ch);
        }
    }
    flush(&mut out, &mut dots);
    out
}

fn is_katakana(ch: char) -> bool {
    let code = ch as u32;
    (0x30A1..=0x30FA).contains(&code) || (0x30FD..=0x30FF).contains(&code)
}

/// A page title that says the page is the contents, and is not an entry.
fn is_page_heading(text: &str) -> bool {
    let trimmed = text
        .trim_matches(|ch: char| !ch.is_alphanumeric() && !ch.is_whitespace())
        .trim()
        .to_ascii_lowercase();
    matches!(trimmed.as_str(), "contents" | "table of contents")
}

/// A single letter or a short shout that is a piece of a large heading or an ornament, not an
/// entry.
fn is_letter_noise(text: &str, confidence: f32) -> bool {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    let Some(first) = chars.next() else {
        return true;
    };
    if chars.next().is_none() {
        return !(first.is_ascii_digit() || circled_digit(first).is_some());
    }
    confidence < 0.8
        && trimmed.chars().count() <= 3
        && trimmed
            .chars()
            .all(|ch| ch.is_ascii_alphabetic() && ch.is_ascii_uppercase())
}

fn has_japanese_or_chinese(text: &str) -> bool {
    text.chars().any(|ch| {
        let code = ch as u32;
        (0x3040..=0x309F).contains(&code)
            || (0x30A0..=0x30FF).contains(&code)
            || (0x4E00..=0x9FFF).contains(&code)
            || (0x3400..=0x4DBF).contains(&code)
    })
}

/// Collapses spaces, takes spaces out before punctuation, and removes dots that lead nowhere.
fn finish_text(text: &str, all_end_dots: bool) -> String {
    let mut spaced = String::with_capacity(text.len());
    let mut last_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !last_space {
                spaced.push(' ');
            }
            last_space = true;
        } else {
            if matches!(ch, '!' | '?' | ',' | ';' | ':') && spaced.ends_with(' ') {
                spaced.pop();
            }
            spaced.push(ch);
            last_space = false;
        }
    }
    trim_trailing_dots(spaced.trim(), all_end_dots)
}

/// Removes a full stop at the end, and dot leaders. An ellipsis stays unless the page uses dots to
/// lead to its page numbers.
fn trim_trailing_dots(text: &str, all_end_dots: bool) -> String {
    let mut text = text.trim_end();
    loop {
        let before = text.trim_end_matches(['.', '·', '・', ' ', '\t']);
        let tail = &text[before.len()..];
        if tail.is_empty() {
            return before.trim_end().to_owned();
        }
        let middle = tail.chars().any(|ch| matches!(ch, '·' | '・'));
        let trimmed_tail = tail.trim();
        let spaced = trimmed_tail.starts_with('.')
            && trimmed_tail
                .chars()
                .collect::<Vec<_>>()
                .windows(3)
                .any(|pair| pair[1] == ' ');
        let dots = tail.chars().filter(|&ch| ch == '.').count();
        if middle || spaced {
            text = before;
            continue;
        }
        if dots >= 2 {
            if all_end_dots {
                text = before;
                continue;
            }
            return format!("{}...", before.trim_end());
        }
        if dots == 1 || tail.trim().is_empty() {
            text = before;
            continue;
        }
        return text.trim_end().to_owned();
    }
}

fn has_leader_dots(raw: &str) -> bool {
    if raw.chars().any(|ch| matches!(ch, '·' | '…')) {
        return true;
    }
    static LEADERS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:\.[ \t]*\.[ \t]*\.)|(?:\.[ \t]+\.)|(?:\.[.·・]{2,}\s*\d{1,4}\s*$)")
            .expect("fixed pattern")
    });
    LEADERS.is_match(raw)
}

const SMALL_WORDS: [&str; 15] = [
    "a", "an", "the", "and", "but", "or", "nor", "for", "of", "to", "in", "on", "at", "by", "as",
];

fn is_cased(ch: char) -> bool {
    ch.is_uppercase() || ch.is_lowercase()
}

/// Changes a title in capitals to title case, and lowercases small words in a title where every
/// word started with a capital. Tells whether it was in capitals.
fn title_case(text: &str) -> (String, bool) {
    let mut has_upper = false;
    let mut has_lower = false;
    for ch in text.chars() {
        if ch.is_uppercase() {
            has_upper = true;
        } else if ch.is_lowercase() {
            has_lower = true;
        }
    }
    let was_caps = has_upper && !has_lower;
    let words: Vec<&str> = text.split(' ').filter(|word| !word.is_empty()).collect();
    let every_word_capital = !words.is_empty()
        && words.iter().all(|word| {
            let Some(first) = word.chars().find(|ch| is_cased(*ch)) else {
                // A word without cased letters, such as a number.
                return true;
            };
            first.is_uppercase()
        });
    if !was_caps && !every_word_capital {
        return (text.to_owned(), false);
    }
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    for (at, word) in words.iter().enumerate() {
        let made: String = if was_caps {
            let mut seen = false;
            let mut made = String::new();
            for ch in word.chars() {
                if is_cased(ch) {
                    if seen {
                        made.extend(ch.to_lowercase());
                    } else {
                        made.extend(ch.to_uppercase());
                        seen = true;
                    }
                } else {
                    made.push(ch);
                }
            }
            made
        } else {
            (*word).to_owned()
        };
        let previous_punctuation = at > 0
            && out
                .last()
                .is_some_and(|last| last.ends_with([':', '.', '!', '?']));
        let at_edge = at == 0 || at + 1 == words.len() || previous_punctuation;
        let word = if at_edge {
            made
        } else {
            lowercase_small(&made)
        };
        out.push(word);
    }
    (out.join(" "), was_caps)
}

/// Lowercases a word that is one of the small words of a title, keeping its punctuation.
fn lowercase_small(word: &str) -> String {
    let Some(first) = word
        .char_indices()
        .find(|(_, ch)| is_cased(*ch))
        .map(|(at, _)| at)
    else {
        return word.to_owned();
    };
    let last = word
        .char_indices()
        .rev()
        .find(|(_, ch)| is_cased(*ch))
        .map_or(first, |(at, ch)| at + ch.len_utf8());
    let core = &word[first..last];
    let lower = core.to_lowercase();
    if SMALL_WORDS.contains(&lower.as_str()) {
        format!("{}{}{}", &word[..first], lower, &word[last..])
    } else {
        word.to_owned()
    }
}

fn skip_rows(work: &[WorkLine], rows: &[Row]) -> Vec<Option<String>> {
    rows.iter()
        .map(|row| {
            row.lines.iter().find_map(|&line| {
                let (title, _page) = split_page(&work[line].text);
                skip_heading(&title).map(|_| title)
            })
        })
        .collect()
}

fn skip_heading(text: &str) -> Option<()> {
    let lower = text.to_lowercase();
    let trimmed = lower.trim_matches(|ch: char| !ch.is_alphanumeric()).trim();
    const SKIPPED: [&str; 18] = [
        "afterword",
        "afterwords",
        "author's note",
        "author's notes",
        "authors note",
        "authors notes",
        "translation note",
        "translation notes",
        "translator's note",
        "translator's notes",
        "translator note",
        "translator notes",
        "credits",
        "copyright",
        "acknowledgements",
        "acknowledgments",
        "about the author",
        "about the creator",
    ];
    if SKIPPED
        .iter()
        .any(|word| trimmed == *word || trimmed.starts_with(&format!("{word} ")))
    {
        return Some(());
    }
    let first = trimmed.split([' ', ':', '.']).next().unwrap_or("");
    if matches!(
        first,
        "afterword" | "afterwords" | "credits" | "copyright" | "colophon" | "staff"
    ) {
        return Some(());
    }
    None
}

/// Splits a line into its title and the page number at its end, if there is one.
fn split_page(text: &str) -> (String, Option<u32>) {
    let text = text.trim();
    if text.is_empty() {
        return (String::new(), None);
    }
    static PAGE_PREFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:page|pg|p)\.?\s*(.*)$").expect("fixed pattern"));
    if let Some(found) = PAGE_PREFIX.captures(text)
        && found[1]
            .chars()
            .all(|ch| ch.is_ascii_digit() || ch.is_whitespace())
    {
        let digits: String = found[1].chars().filter(|ch| ch.is_ascii_digit()).collect();
        if !digits.is_empty()
            && digits.len() <= 4
            && let Ok(page) = digits.parse()
        {
            return (String::new(), Some(page));
        }
    }
    let digits_start = text
        .char_indices()
        .rev()
        .take_while(|(_, ch)| ch.is_ascii_digit())
        .last()
        .map(|(at, _)| at);
    let Some(start) = digits_start else {
        return (text.to_owned(), None);
    };
    let digits = &text[start..];
    if digits.len() > 4 {
        return (text.to_owned(), None);
    }
    let before = &text[..start];
    let boundary = before.chars().next_back();
    let allowed = match boundary {
        None => true,
        Some(ch) => ch.is_whitespace() || matches!(ch, '.' | '·' | '・' | '…' | ')' | ']'),
    };
    if !allowed {
        return (text.to_owned(), None);
    }
    let page = digits.parse().ok();
    let title = strip_leader_dots(before);
    (title, page)
}

fn strip_leader_dots(text: &str) -> String {
    text.trim_end_matches(|ch: char| ch.is_whitespace() || matches!(ch, '.' | '·' | '・'))
        .trim()
        .to_owned()
}

/// An anchor line with everything beside it on the same line.
fn anchored_entry(work: &[WorkLine], segment: &[usize], anchor: Anchor) -> RawEntry {
    let anchor_line = segment[0];
    let anchor_work = &work[anchor_line];
    let mut entry = RawEntry {
        y: anchor_work.y,
        kind: Some(anchor.kind),
        titles: Vec::new(),
        pages: Vec::new(),
        notes: Vec::new(),
        span: [f32::INFINITY, f32::NEG_INFINITY],
    };
    add_text(
        &mut entry,
        anchor_work,
        &anchor.remainder,
        anchor_work.x + 0.1,
    );
    for &line in &segment[1..] {
        let work = &work[line];
        add_text(&mut entry, work, &work.text, work.x);
    }
    entry
}

fn include_span(span: &mut [f32; 2], work: &WorkLine) {
    span[0] = span[0].min(work.x - work.width / 2.0);
    span[1] = span[1].max(work.x + work.width / 2.0);
}

fn row_span(work: &[WorkLine], lines: &[usize]) -> [f32; 2] {
    let mut span = [f32::INFINITY, f32::NEG_INFINITY];
    for &line in lines {
        include_span(&mut span, &work[line]);
    }
    span
}

fn add_text(entry: &mut RawEntry, work: &WorkLine, text: &str, x: f32) {
    include_span(&mut entry.span, work);
    let (title, page) = split_page(text);
    if !title.is_empty() {
        entry.titles.push((work.y, x, title));
    }
    if let Some(page) = page {
        entry.pages.push((x, page));
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Loose {
    Below,
    Above,
    Nearest,
    Ignore,
}

/// Parses a title and page from a row without a label.
fn loose_text(work: &[WorkLine], row: &LooseRow) -> (Vec<TitlePart>, Vec<PagePart>) {
    let mut titles = Vec::new();
    let mut pages = Vec::new();
    for &line in &row.lines {
        let work = &work[line];
        let (title, page) = split_page(&work.text);
        if !title.is_empty() {
            titles.push((work.y, work.x, title));
        }
        if let Some(page) = page {
            pages.push((work.x, page));
        }
    }
    (titles, pages)
}

fn build(
    anchored: &[RawEntry],
    loose: &[LooseRow],
    work: &[WorkLine],
    height: f32,
    strategy: Loose,
    all_end_dots: bool,
) -> (Vec<Entry>, usize) {
    let mut raw: Vec<RawEntry> = anchored
        .iter()
        .map(|entry| RawEntry {
            y: entry.y,
            kind: entry.kind,
            titles: entry.titles.clone(),
            pages: entry.pages.clone(),
            notes: entry.notes.clone(),
            span: entry.span,
        })
        .collect();
    let mut leftover = 0;
    // A loose row goes to the closest preceding or following anchor, depending on the layout.
    let horizontal = height * 3.0;
    for row in loose {
        let (titles, pages) = loose_text(work, row);
        if titles.is_empty() && pages.is_empty() {
            leftover += row.lines.len();
            continue;
        }
        let has_titles = !titles.is_empty();
        let span = row_span(work, &row.lines);
        let first_anchor_y = raw
            .iter()
            .map(|entry| entry.y)
            .fold(f32::INFINITY, f32::min);
        if !has_titles && !pages.is_empty() && row.y < first_anchor_y - height * 0.5 {
            leftover += row.lines.len();
            continue;
        }
        let y_slack = height * 0.75;
        let near = |entry: &RawEntry| spans_within(entry.span, span, horizontal);
        let score = |distance: f32, entry: &RawEntry| -> f32 {
            distance - if near(entry) { height * 2.0 } else { 0.0 }
        };
        let choose_before = || -> Option<(usize, f32)> {
            raw.iter()
                .enumerate()
                .filter(|(_, entry)| entry.y <= row.y + y_slack)
                .filter(|(_, entry)| !has_titles || near(entry))
                .min_by(|(_, a), (_, b)| {
                    let gap_a = (row.y - a.y).max(0.0);
                    let gap_b = (row.y - b.y).max(0.0);
                    score(gap_a, a)
                        .total_cmp(&score(gap_b, b))
                        .then_with(|| b.y.total_cmp(&a.y))
                })
                .map(|(at, entry)| (at, (row.y - entry.y).max(0.0)))
        };
        let choose_after = || -> Option<(usize, f32)> {
            raw.iter()
                .enumerate()
                .filter(|(_, entry)| entry.y >= row.y - y_slack)
                .filter(|(_, entry)| !has_titles || near(entry))
                .min_by(|(_, a), (_, b)| {
                    let gap_a = (a.y - row.y).max(0.0);
                    let gap_b = (b.y - row.y).max(0.0);
                    score(gap_a, a)
                        .total_cmp(&score(gap_b, b))
                        .then_with(|| a.y.total_cmp(&b.y))
                })
                .map(|(at, entry)| (at, (entry.y - row.y).max(0.0)))
        };
        let before = choose_before();
        let after = choose_after();
        let limit = height * 3.0;
        let below = before.filter(|(_, gap)| *gap <= limit);
        let above = after.filter(|(_, gap)| *gap <= limit);
        let chosen = match strategy {
            Loose::Below => below.map(|(at, gap)| (at, gap, false)),
            Loose::Above => above.map(|(at, gap)| (at, gap, true)),
            Loose::Nearest => match (below, above) {
                (Some(a), Some(b)) => Some(if a.1 <= b.1 {
                    (a.0, a.1, false)
                } else {
                    (b.0, b.1, true)
                }),
                (Some(a), None) => Some((a.0, a.1, false)),
                (None, Some(b)) => Some((b.0, b.1, true)),
                (None, None) => None,
            },
            Loose::Ignore => None,
        };
        let mut chosen = chosen;
        if let Some((at, _, from_above)) = chosen
            && has_titles
        {
            let overlap = spans_within(raw[at].span, span, horizontal);
            if !overlap || (from_above && !raw[at].titles.is_empty()) {
                chosen = None;
            }
        }
        if let Some((at, _, _)) = chosen
            && (pages.is_empty() || raw[at].pages.is_empty())
        {
            raw[at].titles.extend(titles);
            raw[at].pages.extend(pages);
            raw[at].y = row.y;
            for &line in &row.lines {
                include_span(&mut raw[at].span, &work[line]);
            }
        } else if !pages.is_empty() {
            // A line with only a page number can be an entry too.
            raw.push(RawEntry {
                y: row.y,
                kind: None,
                titles,
                pages,
                notes: Vec::new(),
                span: row_span(work, &row.lines),
            });
        } else {
            leftover += row.lines.len();
        }
    }
    (resolve(raw, all_end_dots), leftover)
}

/// The order of entries by their printed page. Entries without one stay between the ones around
/// them, and all of them keep their order when none has a page.
fn ordered(pages: &[Option<u32>]) -> Vec<usize> {
    let mut keys: Vec<(f32, usize)> = pages
        .iter()
        .enumerate()
        .map(|(at, page)| {
            if let Some(page) = page {
                return (*page as f32, at);
            }
            let next = pages[at..].iter().flatten().next().copied();
            let previous = pages[..at].iter().flatten().next_back().copied();
            let key = match (previous, next) {
                (Some(previous), Some(next)) => {
                    if next > previous && next - previous > 1 {
                        previous as f32 + 0.5
                    } else {
                        previous as f32
                    }
                }
                (Some(previous), None) => previous as f32 + 0.5,
                (None, Some(next)) => next as f32 - 0.5,
                (None, None) => at as f32,
            };
            (key, at)
        })
        .collect();
    keys.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    keys.into_iter().map(|(_, at)| at).collect()
}

fn resolve(raw: Vec<RawEntry>, all_end_dots: bool) -> Vec<Entry> {
    let count = raw.len();
    let mut pages: Vec<Option<u32>> = vec![None; count];
    let mut titles = vec![None; count];
    let mut notes = vec![Vec::new(); count];
    for (at, entry) in raw.iter().enumerate() {
        let mut parts = entry.titles.clone();
        parts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
        let mut joined = String::new();
        for (_, _, text) in parts {
            if joined.ends_with('-')
                && text
                    .chars()
                    .next()
                    .is_some_and(|first| first.is_lowercase())
            {
                joined.pop();
            } else if !joined.is_empty() {
                joined.push(' ');
            }
            joined.push_str(&text);
        }
        if !joined.trim().is_empty() {
            let (title, was_caps) = clean_title_with(&joined, all_end_dots);
            if was_caps {
                notes[at].push(Note::TitleInCaps);
            }
            if !title.is_empty() {
                titles[at] = Some(title);
            }
        }
        pages[at] = choose_page(&entry.pages);
        if let Some(LabelKind::Extra(_, label)) = entry.kind
            && titles[at].is_none()
        {
            titles[at] = Some(label.to_owned());
        }
        notes[at].extend(entry.notes.iter().copied());
    }
    // Sort by the printed page, so that columns read from right to left are in order too.
    let order = ordered(&pages);

    // Numbers first from the explicit ones, for bonuses and prologues to find their base and not
    // take a number that is printed.
    let mut numbers: Vec<Option<Number>> = vec![None; count];
    let mut used: HashSet<Number> = HashSet::new();
    for &at in &order {
        if let Some(LabelKind::Number(number)) = raw[at].kind {
            numbers[at] = Some(number);
            used.insert(number);
        }
    }
    let mut last: Option<Number> = None;
    let first_whole = order.iter().find_map(|&at| match raw[at].kind {
        Some(LabelKind::Number(number)) => Some(number.whole()),
        _ => None,
    });
    for &at in &order {
        match raw[at].kind {
            Some(LabelKind::Number(number)) => last = Some(number),
            Some(LabelKind::Prologue) => {
                let has_zero = numbers
                    .iter()
                    .any(|number| number.is_some_and(|n| n.whole() == 0 && n.decimal().is_none()));
                let starts_late = first_whole.is_some_and(|whole| whole > 1);
                let normal = !has_zero && !starts_late && last.is_none();
                let number = if normal {
                    "0".parse().expect("zero is a number")
                } else {
                    let base = last
                        .map(Number::whole)
                        .or_else(|| first_whole.map(|whole| whole.saturating_sub(1)))
                        .unwrap_or(0);
                    next_extra(base, &used)
                };
                numbers[at] = Some(number);
                used.insert(number);
                last = Some(number);
            }
            Some(LabelKind::Extra(index, _)) => {
                let base = last
                    .map(Number::whole)
                    .or_else(|| first_whole.map(|whole| whole.saturating_sub(1)))
                    .unwrap_or(0);
                let number = match index {
                    Some(index) if index > 0 => {
                        let wanted: Number = format!("{base}.{}", index + 4)
                            .parse()
                            .expect("a made number");
                        if used.contains(&wanted) {
                            next_extra(base, &used)
                        } else {
                            wanted
                        }
                    }
                    _ => next_extra(base, &used),
                };
                numbers[at] = Some(number);
                used.insert(number);
                last = Some(number);
            }
            _ => {}
        }
    }
    // Fill a missing number when its neighbours leave only one choice.
    let mut at = 0;
    while at < order.len() {
        if numbers[order[at]].is_some() {
            at += 1;
            continue;
        }
        let start = at;
        while at < order.len() && numbers[order[at]].is_none() {
            at += 1;
        }
        let end = at;
        let left = start
            .checked_sub(1)
            .and_then(|before| numbers[order[before]]);
        let right = order.get(end).and_then(|&after| numbers[after]);
        if let (Some(left), Some(right)) = (left, right)
            && left.decimal().is_none()
            && right.decimal().is_none()
            && right.whole() == left.whole() + (end - start) as u32 + 1
        {
            for step in 1..=(end - start) {
                let number: Number = format!("{}", left.whole() + step as u32)
                    .parse()
                    .expect("a made number");
                let entry = order[start + step - 1];
                numbers[entry] = Some(number);
                notes[entry].push(Note::FilledNumber);
            }
        }
    }
    // Page numbers that do not go up, in the order of the chapter numbers.
    let mut numbered: Vec<usize> = (0..count).filter(|&at| numbers[at].is_some()).collect();
    numbered.sort_by_key(|&at| (numbers[at], at));
    let mut highest: Option<u32> = None;
    for &at in &numbered {
        if let Some(page) = pages[at] {
            if let Some(previous) = highest
                && page <= previous
            {
                notes[at].push(Note::PageNotUp);
            }
            highest = Some(highest.map_or(page, |previous| previous.max(page)));
        }
    }
    let mut entries = Vec::with_capacity(count);
    for at in order {
        entries.push(Entry {
            number: numbers[at],
            title: titles[at].take(),
            printed: pages[at],
            notes: notes[at].clone(),
        });
    }
    entries
}

/// The first free extra after `base`, as `.5`, `.6` and so on.
fn next_extra(base: u32, used: &HashSet<Number>) -> Number {
    for decimal in 5.. {
        if let Ok(number) = format!("{base}.{decimal}").parse::<Number>()
            && !used.contains(&number)
        {
            return number;
        }
    }
    unreachable!("there is always a free number")
}

fn choose_page(pages: &[(f32, u32)]) -> Option<u32> {
    pages
        .iter()
        .max_by(|(ax, _), (bx, _)| ax.total_cmp(bx))
        .map(|(_, page)| *page)
}

fn score(entries: &[Entry], leftover: usize) -> i64 {
    let mut with_page = 0i64;
    let mut with_title = 0i64;
    let mut with_number = 0i64;
    let mut page_only = 0i64;
    for entry in entries {
        let anchored = entry.number.is_some();
        if anchored && entry.printed.is_some() {
            with_page += 1;
        }
        if entry.title.is_some() {
            with_title += 1;
        }
        if entry.number.is_some() {
            with_number += 1;
        }
        if !anchored && entry.title.is_none() && entry.printed.is_some() {
            page_only += 1;
        }
    }
    let ascending = entries
        .iter()
        .filter_map(|entry| entry.printed)
        .collect::<Vec<_>>()
        .windows(2)
        .filter(|pair| pair[1] > pair[0])
        .count() as i64;
    with_page * 100 + with_title * 12 + with_number * 8 + ascending * 5
        - leftover as i64 * 15
        - page_only * 25
}

#[cfg(test)]
mod tests {
    use super::*;

    fn n(text: &str) -> Number {
        text.parse().unwrap()
    }

    fn line(text: &str, x: f32, y: f32) -> Line {
        Line {
            text: text.to_owned(),
            confidence: 0.99,
            center: [x, y],
            size: [text.chars().count() as f32 * 10.0, 20.0],
            angle: 0.0,
        }
    }

    fn page(lines: &[(&str, f32, f32)]) -> Vec<Entry> {
        let lines: Vec<Line> = lines.iter().map(|(t, x, y)| line(t, *x, *y)).collect();
        parse(&lines).entries
    }

    #[test]
    fn cleans_text_from_a_page() {
        assert_eq!(clean_text("Don’t"), "Don't");
        assert_eq!(clean_text("‘Hi’ “there”"), "'Hi' \"there\"");
        assert_eq!(clean_text("a\u{2010}b\u{2212}c"), "a-b-c");
        assert_eq!(clean_text("a\u{2014}b"), "a—b");
        assert_eq!(clean_text("Senpai…?"), "Senpai...?");
        assert_eq!(clean_text("Well...."), "Well...");
        assert_eq!(clean_text("Easy Kana · · ·"), "Easy Kana");
        assert_eq!(clean_text("Easy Kana."), "Easy Kana");
        assert_eq!(clean_text("第５８話"), "第58話");
        assert_eq!(clean_text("モ一ド"), "モード");
        assert_eq!(clean_text("too   many  spaces"), "too many spaces");
        assert_eq!(clean_text("Wait ! What ? Yes :"), "Wait! What? Yes:");
    }

    #[test]
    fn keeps_what_a_title_should_keep() {
        assert_eq!(clean_title("Café"), "Café");
        assert_eq!(clean_title("「Title」"), "「Title」");
        assert_eq!(clean_title("Long — dash"), "Long — dash");
        assert_eq!(clean_title("Title ②"), "Title ②");
        assert_eq!(clean_title("第５８話"), "第58話");
        assert_eq!(clean_title("Ｗｈａｔ？"), "What?");
        assert_eq!(clean_title("何？"), "何？");
    }

    #[test]
    fn titles_in_capitals_become_title_case() {
        let (title, caps) = clean_title_with("PRELUDE TO WAR", false);
        assert_eq!(title, "Prelude to War");
        assert!(caps);
        assert_eq!(clean_title("Went To Find"), "Went to Find");
        assert_eq!(clean_title("The World to Come"), "The World to Come");
        assert_eq!(
            clean_title("A CUPID'S SOLUTION TO A LOVE TRIANGLE"),
            "A Cupid's Solution to a Love Triangle"
        );
        assert_eq!(clean_title("TO: THE END"), "To: The End");
    }

    #[test]
    fn the_first_titles_of_the_test_pages() {
        for title in [
            "Prelude to War",
            "Are You a Landmine, Chihara-san!",
            "Easy Kana",
            "Put Your Child in Me!",
            "That Time I Went to Find Porn in Another World",
            "The World to Come",
            "Uproar at the Altar!!",
            "A Cupid's Solution to a Love Triangle",
            "Whadda You Think of It, Senpai",
            "Speak Truth to Love",
            "Don't Just Stand There, Senpai!",
            "How About You and Nagatoro-Senpai...",
        ] {
            assert_eq!(clean_title(title), title);
        }
    }

    #[test]
    fn reads_entries_on_one_line() {
        let entries = page(&[
            ("Chapter 1 - Home 5", 100.0, 100.0),
            ("Chapter 2 - Away 12", 100.0, 140.0),
            ("Chapter 3 - Back 20", 100.0, 180.0),
        ]);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].number, Some(n("1")));
        assert_eq!(entries[0].title.as_deref(), Some("Home"));
        assert_eq!(entries[0].printed, Some(5));
        assert_eq!(entries[1].printed, Some(12));
        assert_eq!(entries[2].title.as_deref(), Some("Back"));
    }

    #[test]
    fn reads_a_title_below_its_label() {
        let entries = page(&[
            ("Chapter 1", 60.0, 100.0),
            ("Home", 100.0, 128.0),
            ("5", 300.0, 128.0),
            ("Chapter 2", 60.0, 180.0),
            ("Away From It All", 100.0, 208.0),
            ("12", 300.0, 208.0),
        ]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title.as_deref(), Some("Home"));
        assert_eq!(entries[0].printed, Some(5));
        assert_eq!(entries[1].title.as_deref(), Some("Away From It All"));
        assert_eq!(entries[1].printed, Some(12));
    }

    #[test]
    fn reads_a_title_above_its_label() {
        let entries = page(&[
            ("Home", 100.0, 80.0),
            ("5", 300.0, 80.0),
            ("Chapter 1", 60.0, 108.0),
            ("Away", 100.0, 160.0),
            ("12", 300.0, 160.0),
            ("Chapter 2", 60.0, 188.0),
        ]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title.as_deref(), Some("Home"));
        assert_eq!(entries[0].printed, Some(5));
        assert_eq!(entries[1].title.as_deref(), Some("Away"));
        assert_eq!(entries[1].printed, Some(12));
    }

    #[test]
    fn a_long_title_is_joined() {
        let entries = page(&[
            ("Chapter 1", 60.0, 100.0),
            ("A Very Long Title", 180.0, 128.0),
            ("That Goes On", 180.0, 156.0),
            ("7", 400.0, 128.0),
        ]);
        assert_eq!(entries.len(), 1);
        assert_eq!(
            entries[0].title.as_deref(),
            Some("A Very Long Title That Goes On")
        );
        assert_eq!(entries[0].printed, Some(7));
    }

    #[test]
    fn bonus_and_prologue_numbers() {
        let entries = page(&[
            ("Chapter 46", 60.0, 100.0),
            ("Bonus 1", 60.0, 140.0),
            ("Bonus 2", 60.0, 180.0),
            ("Bonus", 60.0, 220.0),
        ]);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0].number, Some(n("46")));
        assert_eq!(entries[1].number, Some(n("46.5")));
        assert_eq!(entries[1].title.as_deref(), Some("Bonus"));
        assert_eq!(entries[2].number, Some(n("46.6")));
        assert_eq!(entries[3].number, Some(n("46.7")));

        let entries = page(&[
            ("Prologue", 60.0, 100.0),
            ("Chapter 1", 60.0, 140.0),
            ("Chapter 2", 60.0, 180.0),
        ]);
        assert_eq!(entries[0].number, Some(n("0")));
    }

    #[test]
    fn interludes_and_epilogues_are_extras() {
        let entries = page(&[
            ("Chapter 10  Home 50", 60.0, 100.0),
            ("Interlude  Quiet Day 55", 60.0, 140.0),
            ("Chapter 11  Away 60", 60.0, 180.0),
            ("Epilogue  Later 80", 60.0, 220.0),
        ]);
        assert_eq!(entries.len(), 4);
        let interlude = entries
            .iter()
            .find(|entry| entry.title.as_deref() == Some("Quiet Day"))
            .unwrap();
        assert_eq!(interlude.number, Some(n("10.5")));
        let epilogue = entries
            .iter()
            .find(|entry| entry.title.as_deref() == Some("Later"))
            .unwrap();
        assert_eq!(epilogue.number, Some(n("11.5")));

        let entries = page(&[("Interlude", 60.0, 100.0)]);
        assert_eq!(entries[0].title.as_deref(), Some("Interlude"));
        assert_eq!(entries[0].number, Some(n("0.5")));

        let entries = page(&[("Side Story 1  Memory 70", 60.0, 100.0)]);
        assert_eq!(entries[0].number, Some(n("0.5")));
        assert_eq!(entries[0].title.as_deref(), Some("Memory"));
    }

    #[test]
    fn prologue_is_an_extra_when_zero_is_taken_or_the_volume_starts_late() {
        let entries = page(&[("Prologue", 60.0, 100.0), ("Chapter 0", 60.0, 140.0)]);
        assert_eq!(entries[0].number, Some(n("0.5")));
        let entries = page(&[("Prologue", 60.0, 100.0), ("Chapter 5", 60.0, 140.0)]);
        assert_eq!(entries[0].number, Some(n("4.5")));
    }

    #[test]
    fn japanese_labels_and_other_ways_to_write_a_number() {
        let entries = page(&[
            ("第58話  Home", 60.0, 100.0),
            ("第59話  Away 12", 60.0, 140.0),
        ]);
        assert_eq!(entries[0].number, Some(n("58")));
        assert_eq!(entries[0].title.as_deref(), Some("Home"));
        assert_eq!(entries[1].number, Some(n("59")));
        assert_eq!(entries[1].printed, Some(12));

        let entries = page(&[("Chapter l2  Home 5", 60.0, 100.0)]);
        assert_eq!(entries[0].number, Some(n("12")));
        let entries = page(&[("Chapter ②  Home 5", 60.0, 100.0)]);
        assert_eq!(entries[0].number, Some(n("2")));
    }

    #[test]
    fn repeated_labels_that_are_not_known() {
        let entries = page(&[
            ("Day 1 - Monday 5", 60.0, 100.0),
            ("Day 2 - Tuesday 12", 60.0, 140.0),
        ]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].number, Some(n("1")));
        assert_eq!(entries[0].title.as_deref(), Some("Monday"));
    }

    #[test]
    fn a_missing_number_is_filled_and_marked() {
        let entries = page(&[
            ("Chapter 1", 60.0, 100.0),
            ("Chapter", 60.0, 140.0),
            ("Chapter 3", 60.0, 180.0),
        ]);
        assert_eq!(entries[1].number, Some(n("2")));
        assert!(entries[1].notes.contains(&Note::FilledNumber));
    }

    #[test]
    fn pages_that_do_not_go_up_are_marked() {
        let entries = page(&[
            ("Chapter 1  Home 12", 60.0, 100.0),
            ("Chapter 2  Away 5", 60.0, 140.0),
            ("Chapter 3  Back 20", 60.0, 180.0),
        ]);
        let away = entries
            .iter()
            .find(|entry| entry.title.as_deref() == Some("Away"))
            .unwrap();
        assert!(away.notes.contains(&Note::PageNotUp));
    }

    #[test]
    fn skips_what_is_not_a_chapter() {
        let parsed = parse(&[
            line("Chapter 1 - Home 5", 100.0, 100.0),
            line("Chapter 2 - Away 12", 100.0, 140.0),
            line("Afterword 220", 100.0, 180.0),
            line("Credits", 100.0, 220.0),
        ]);
        assert_eq!(parsed.entries.len(), 2);
        assert_eq!(parsed.skipped, ["Afterword", "Credits"]);
    }

    #[test]
    fn a_line_with_only_a_page_number_is_an_entry() {
        let entries = page(&[("Chapter 1  Home 5", 100.0, 100.0), ("12", 300.0, 160.0)]);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[1].printed, Some(12));
        assert_eq!(entries[1].number, None);
        assert_eq!(entries[1].title, None);
    }

    #[test]
    fn columns_are_sorted_by_page() {
        let entries = page(&[
            ("Chapter 3  Third 30", 400.0, 100.0),
            ("Chapter 1  First 5", 100.0, 100.0),
            ("Chapter 4  Fourth 40", 400.0, 140.0),
            ("Chapter 2  Second 12", 100.0, 140.0),
        ]);
        let pages: Vec<Option<u32>> = entries.iter().map(|entry| entry.printed).collect();
        assert_eq!(pages, [Some(5), Some(12), Some(30), Some(40)]);
    }

    #[test]
    fn columns_pair_their_pages_in_order() {
        let entries = page(&[
            ("Chapter 15  Kanan Ecstasy", 758.0, 775.0),
            ("149", 2205.0, 775.0),
            ("Chapter 1  Easy Kana", 3250.0, 777.0),
            ("009", 4756.0, 774.0),
            ("Chapter 16  Kanan's Pool Trouble", 840.0, 952.0),
            ("159", 2203.0, 952.0),
            ("Chapter 2  Goes on a Walk", 3518.0, 955.0),
            ("019", 4755.0, 952.0),
        ]);
        assert_eq!(entries.len(), 4);
        let pages: Vec<(u32, String)> = entries
            .iter()
            .map(|entry| {
                (
                    entry.printed.unwrap(),
                    entry.title.clone().unwrap_or_default(),
                )
            })
            .collect();
        assert_eq!(
            pages,
            [
                (9, "Easy Kana".to_owned()),
                (19, "Goes on a Walk".to_owned()),
                (149, "Kanan Ecstasy".to_owned()),
                (159, "Kanan's Pool Trouble".to_owned()),
            ]
        );
    }

    #[test]
    fn stray_lines_are_not_added_to_the_title() {
        let tall = Line {
            text: "湖".to_owned(),
            confidence: 0.5,
            center: [100.0, 170.0],
            size: [200.0, 140.0],
            angle: 0.0,
        };
        let lines = [
            line("Bonus Manga", 100.0, 100.0),
            line("291", 800.0, 100.0),
            line("A", 3000.0, 140.0),
            tall,
        ];
        let entries = parse(&lines).entries;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].number, Some(n("0.5")));
        assert_eq!(entries[0].title.as_deref(), Some("Bonus Manga"));
        assert_eq!(entries[0].printed, Some(291));
    }

    #[test]
    fn page_lines_and_noise_are_not_entries() {
        assert_eq!(split_page("PAGE 005"), (String::new(), Some(5)));
        assert_eq!(split_page("PAGE 1 6 7"), (String::new(), Some(167)));
        let mut low = line("898", 1800.0, 900.0);
        low.confidence = 0.2;
        let lines = [
            line("Contents", 800.0, 50.0),
            line("Chapter 1  Home", 100.0, 100.0),
            line("PAGE 029", 400.0, 140.0),
            line("Chapter 2  Away 44", 100.0, 180.0),
            line("T", 1200.0, 210.0),
            low,
        ];
        let entries = parse(&lines).entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].number, Some(n("1")));
        assert_eq!(entries[0].title.as_deref(), Some("Home"));
        assert_eq!(entries[0].printed, Some(29));
        assert_eq!(entries[1].number, Some(n("2")));
        assert_eq!(entries[1].title.as_deref(), Some("Away"));
        assert_eq!(entries[1].printed, Some(44));
    }

    #[test]
    fn reads_two_columns_that_stand_side_by_side() {
        let entries = page(&[
            ("Chapter 2", 362.0, 303.0),
            ("Chapter 1", 1007.0, 303.0),
            ("What're You Trying to Do?", 361.0, 348.0),
            ("Are You a Landmine?", 1006.0, 348.0),
            ("027", 361.0, 379.0),
            ("007", 1007.0, 379.0),
            ("Chapter 4", 363.0, 451.0),
            ("Chapter 3", 1009.0, 451.0),
            ("Are You into That?", 361.0, 496.0),
            ("Were You Waiting?", 1003.0, 496.0),
            ("057", 360.0, 527.0),
            ("043", 1007.0, 528.0),
        ]);
        let result: Vec<_> = entries
            .iter()
            .map(|entry| {
                (
                    entry.number.unwrap().to_string(),
                    entry.title.clone().unwrap_or_default(),
                    entry.printed,
                )
            })
            .collect();
        assert_eq!(
            result,
            [
                ("1".to_owned(), "Are You a Landmine?".to_owned(), Some(7)),
                (
                    "2".to_owned(),
                    "What're You Trying to Do?".to_owned(),
                    Some(27)
                ),
                ("3".to_owned(), "Were You Waiting?".to_owned(), Some(43)),
                ("4".to_owned(), "Are You into That?".to_owned(), Some(57)),
            ]
        );
    }

    #[test]
    fn a_number_below_its_label_belongs_to_it() {
        let entries = page(&[
            ("Shift", 100.0, 100.0),
            ("57", 100.0, 118.0),
            ("Title", 200.0, 140.0),
            ("1", 1500.0, 140.0),
        ]);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].number, Some(n("57")));
        assert_eq!(entries[0].title.as_deref(), Some("Title"));
        assert_eq!(entries[0].printed, Some(1));
    }

    #[test]
    fn reads_columns_under_turned_headings() {
        let turned = |text: &str, x: f32, y: f32, angle: f32| {
            let mut line = line(text, x, y);
            line.size = [200.0, 60.0];
            line.angle = angle;
            line
        };
        let lines = [
            line("Level 2 ~", 913.0, 256.0),
            line("Contents", 927.0, 609.0),
            turned("CHAPTER 40", 626.0, 859.0, 1.567),
            turned("CHAPTER 39", 829.0, 880.0, 1.496),
            turned("CHAPTER 36", 1409.0, 888.0, 1.555),
            turned("CHAPTER 38", 1021.0, 901.0, 1.541),
            turned("CHAPTER 37", 1214.0, 903.0, 1.542),
            turned("SPECIAL SHORT STORY", 432.0, 923.0, -1.569),
            line("Suppres-", 625.0, 1155.0),
            line("The", 824.0, 1165.0),
            line("Research", 1016.0, 1176.0),
            line("The", 1409.0, 1190.0),
            line("sion", 627.0, 1200.0),
            line("Dark", 824.0, 1212.0),
            line("Those", 1215.0, 1233.0),
            line("Cost", 1410.0, 1235.0),
            line("Line", 821.0, 1257.0),
            line("Who", 1212.0, 1278.0),
            line("of", 1412.0, 1279.0),
            line("The", 429.0, 1298.0),
            line("Were", 1215.0, 1323.0),
            line("Control", 1408.0, 1326.0),
            line("Right", 433.0, 1341.0),
            line("Saved", 1212.0, 1368.0),
            line("Cat for", 431.0, 1387.0),
            line("the Job", 431.0, 1432.0),
            line("035", 1212.0, 2045.0),
            line("003", 1408.0, 2046.0),
            line("156", 433.0, 2046.0),
            line("065", 1017.0, 2046.0),
            line("095", 821.0, 2046.0),
            line("125", 627.0, 2046.0),
            line(
                "Chillin' in Another World with Level 2 Super Cheat Powers",
                934.0,
                2426.0,
            ),
        ];
        let parsed = parse(&lines);
        let entries: Vec<_> = parsed
            .entries
            .iter()
            .map(|entry| {
                (
                    entry.number.unwrap().to_string(),
                    entry.title.as_deref().unwrap_or_default().to_owned(),
                    entry.printed,
                )
            })
            .collect();
        assert_eq!(
            entries,
            [
                ("36".to_owned(), "The Cost of Control".to_owned(), Some(3)),
                ("37".to_owned(), "Those Who Were Saved".to_owned(), Some(35)),
                ("38".to_owned(), "Research".to_owned(), Some(65)),
                ("39".to_owned(), "The Dark Line".to_owned(), Some(95)),
                ("40".to_owned(), "Suppression".to_owned(), Some(125)),
                (
                    "40.5".to_owned(),
                    "The Right Cat for the Job".to_owned(),
                    Some(156),
                ),
            ]
        );
    }

    #[test]
    fn other_story_headings_are_extras() {
        let headings = [
            "Special Story",
            "Short Story",
            "Bonus Story",
            "Extra",
            "Extra Story",
            "Extra Manga",
            "Bonus Manga",
        ];
        let lines: Vec<Line> = headings
            .iter()
            .enumerate()
            .map(|(at, heading)| line(heading, 100.0, 100.0 + at as f32 * 40.0))
            .collect();
        let entries = parse(&lines).entries;
        let titles: Vec<Option<String>> = entries.iter().map(|entry| entry.title.clone()).collect();
        assert_eq!(
            titles,
            headings
                .iter()
                .map(|heading| Some((*heading).to_owned()))
                .collect::<Vec<_>>()
        );
        assert!(entries.iter().all(|entry| entry.number.is_some()));
    }

    #[test]
    fn lines_on_a_tilted_page_are_turned_back() {
        let tilt = 0.08f32;
        let (sin, cos) = tilt.sin_cos();
        let upright = [
            ("Chapter 1", 60.0, 100.0),
            ("Home", 120.0, 130.0),
            ("Chapter 2", 60.0, 200.0),
            ("Away", 120.0, 230.0),
        ];
        let lines: Vec<Line> = upright
            .iter()
            .map(|(text, x, y)| {
                let mut line = line(text, 0.0, 0.0);
                line.center = [x * cos - y * sin, x * sin + y * cos];
                line.angle = tilt;
                line
            })
            .collect();
        let entries = parse(&lines).entries;
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].title.as_deref(), Some("Home"));
        assert_eq!(entries[1].title.as_deref(), Some("Away"));
    }
}

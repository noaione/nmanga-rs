//! What rules say about `flex` and `grid`. Most of it is what `taffy` takes, and only lengths are ours until
//! they are in pixels.

use std::collections::BTreeMap;
use std::rc::Rc;

use cssparser::{ParseError, Parser, Token};
use taffy::{
    AlignContent, AlignContentKeyword, AlignItems, AlignItemsKeyword, AlignmentSafety,
    FlexDirection, FlexWrap, GridAutoFlow, GridPlacement, GridTemplateArea, GridTemplateAreas,
    RepetitionCount,
};

use crate::css::{Parsed, length, not_negative, number, size, word};
use crate::style::{Auto, Compute, Length, Set, Unit, Units, px};

/// The most lines that a grid has here. Chromium has more, but only a mistake needs them.
const MAX_LINES: i32 = 1000;

/// How large a row or column can be.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Breadth {
    Auto,
    Least,
    Most,
    Is(Length),
    /// A share of what is left.
    Share(f64),
    /// As large as what is in it, up to this.
    Fit(Length),
}

/// The smallest and largest size of a row or column.
pub type Track = [Breadth; 2];

/// The names of each line, where one can have more than one or none.
pub type Names = Vec<Vec<String>>;

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    One(Track),
    Repeat(RepetitionCount, Vec<Track>, Names),
}

/// All rows or columns that a rule says.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tracks {
    pub parts: Vec<Part>,
    pub names: Names,
}

pub type Areas = GridTemplateAreas<String>;

macro_rules! plain {
    ($($name:ty),+) => {$(impl Compute for $name {})+};
}

plain!(
    AlignContent,
    AlignItems,
    FlexDirection,
    FlexWrap,
    GridAutoFlow,
    GridPlacement<String>,
    Rc<Areas>
);

impl Compute for Rc<[Track]> {
    fn compute(&mut self, units: &Units) {
        *self = self.iter().map(|track| computed(track, units)).collect();
    }
}

impl Compute for Rc<Tracks> {
    fn compute(&mut self, units: &Units) {
        if self.parts.is_empty() {
            return;
        }
        for part in &mut Rc::make_mut(self).parts {
            match part {
                Part::One(track) => *track = computed(track, units),
                Part::Repeat(_, tracks, _) => {
                    for track in tracks {
                        *track = computed(track, units);
                    }
                }
            }
        }
    }
}

fn computed(track: &Track, units: &Units) -> Track {
    track.map(|one| match one {
        Breadth::Is(length) => Breadth::Is(length.compute(units)),
        Breadth::Fit(length) => Breadth::Fit(length.compute(units)),
        other => other,
    })
}

/// Reads one of the longer properties, and gives none for another one.
pub fn longhand(name: &str, input: &mut Parser) -> Option<Parsed<Set>> {
    Some(match name {
        "flex-direction" => word(input, direction).map(Set::FlexDirection),
        "flex-wrap" => word(input, wrap).map(Set::FlexWrap),
        "flex-grow" => share(input).map(Set::FlexGrow),
        "flex-shrink" => share(input).map(Set::FlexShrink),
        "flex-basis" => basis(input).map(Set::FlexBasis),
        "order" => input.expect_integer().map(Set::Order).map_err(Into::into),
        "align-content" => content(input, false).map(Set::AlignContent),
        "justify-content" => content(input, true).map(Set::JustifyContent),
        "align-items" => items(input, false).map(Set::AlignItems),
        "justify-items" => items(input, true).map(Set::JustifyItems),
        "align-self" => own(input, false).map(Set::AlignSelf),
        "justify-self" => own(input, true).map(Set::JustifySelf),
        "row-gap" => gap(input).map(Set::RowGap),
        "column-gap" => column_gap(input).map(Set::ColumnGap),
        "grid-template-rows" => tracks(input).map(Set::GridRows),
        "grid-template-columns" => tracks(input).map(Set::GridColumns),
        "grid-template-areas" => areas(input).map(Set::GridAreas),
        "grid-auto-rows" => sizes(input).map(Set::GridAutoRows),
        "grid-auto-columns" => sizes(input).map(Set::GridAutoColumns),
        "grid-auto-flow" => flow(input).map(Set::GridAutoFlow),
        "grid-row-start" => line(input).map(Set::GridRowStart),
        "grid-row-end" => line(input).map(Set::GridRowEnd),
        "grid-column-start" => line(input).map(Set::GridColumnStart),
        "grid-column-end" => line(input).map(Set::GridColumnEnd),
        _ => return None,
    })
}

/// What a short property is for.
pub fn longhands(name: &str) -> &'static [&'static str] {
    match name {
        "flex" => &["flex-grow", "flex-shrink", "flex-basis"],
        "flex-flow" => &["flex-direction", "flex-wrap"],
        "gap" => &["row-gap", "column-gap"],
        "place-content" => &["align-content", "justify-content"],
        "place-items" => &["align-items", "justify-items"],
        "place-self" => &["align-self", "justify-self"],
        "grid-row" => &["grid-row-start", "grid-row-end"],
        "grid-column" => &["grid-column-start", "grid-column-end"],
        "grid-area" => &[
            "grid-row-start",
            "grid-column-start",
            "grid-row-end",
            "grid-column-end",
        ],
        "grid-template" => &[
            "grid-template-rows",
            "grid-template-columns",
            "grid-template-areas",
        ],
        "grid" => &[
            "grid-template-rows",
            "grid-template-columns",
            "grid-template-areas",
            "grid-auto-rows",
            "grid-auto-columns",
            "grid-auto-flow",
        ],
        _ => &[],
    }
}

/// Reads one of the short properties, and gives none for another one.
pub fn shorthand(name: &str, input: &mut Parser) -> Option<Parsed<Vec<Set>>> {
    Some(match name {
        "flex" => flex(input),
        "flex-flow" => flex_flow(input),
        "gap" => {
            let start = input.state();
            gap(input).and_then(|row| {
                // One value is for both.
                if input.is_exhausted() {
                    input.reset(&start);
                }
                Ok(vec![Set::RowGap(row), Set::ColumnGap(column_gap(input)?)])
            })
        }
        "place-content" => both(input, content)
            .map(|(align, justify)| vec![Set::AlignContent(align), Set::JustifyContent(justify)]),
        "place-items" => both(input, items)
            .map(|(align, justify)| vec![Set::AlignItems(align), Set::JustifyItems(justify)]),
        "place-self" => both(input, own)
            .map(|(align, justify)| vec![Set::AlignSelf(align), Set::JustifySelf(justify)]),
        "grid-row" => lines::<2>(input)
            .map(|[start, end]| vec![Set::GridRowStart(start), Set::GridRowEnd(end)]),
        "grid-column" => lines::<2>(input)
            .map(|[start, end]| vec![Set::GridColumnStart(start), Set::GridColumnEnd(end)]),
        "grid-area" => lines::<4>(input).map(|[top, left, bottom, right]| {
            vec![
                Set::GridRowStart(top),
                Set::GridColumnStart(left),
                Set::GridRowEnd(bottom),
                Set::GridColumnEnd(right),
            ]
        }),
        "grid-template" => template(input),
        "grid" => grid(input),
        _ => return None,
    })
}

fn direction(word: &str) -> Option<FlexDirection> {
    Some(match word {
        "row" => FlexDirection::Row,
        "row-reverse" => FlexDirection::RowReverse,
        "column" => FlexDirection::Column,
        "column-reverse" => FlexDirection::ColumnReverse,
        _ => return None,
    })
}

fn wrap(word: &str) -> Option<FlexWrap> {
    Some(match word {
        "nowrap" => FlexWrap::NoWrap,
        "wrap" => FlexWrap::Wrap,
        "wrap-reverse" => FlexWrap::WrapReverse,
        _ => return None,
    })
}

fn share(input: &mut Parser) -> Parsed<f64> {
    let share = number(input)?;
    match share >= 0.0 {
        true => Ok(share),
        false => Err(input.new_error_for_next_token()),
    }
}

fn basis(input: &mut Parser) -> Parsed<Auto> {
    let is_content = input.try_parse(|input| input.expect_ident_matching("content"));
    match is_content {
        Ok(()) => Ok(Some(Length {
            value: 0.0,
            unit: Unit::Most,
        })),
        Err(_) => size(input, "auto"),
    }
}

fn flex(input: &mut Parser) -> Parsed<Vec<Set>> {
    let all = |grow, shrink, basis| {
        Ok(vec![
            Set::FlexGrow(grow),
            Set::FlexShrink(shrink),
            Set::FlexBasis(basis),
        ])
    };
    let is_none = input.try_parse(|input| input.expect_ident_matching("none"));
    if is_none.is_ok() {
        return all(0.0, 0.0, None);
    }
    let (mut shares, mut found) = (None, None);
    while !input.is_exhausted() {
        // A 0 without a unit is a share.
        if shares.is_none()
            && let Ok(grow) = input.try_parse(share)
        {
            shares = Some((grow, input.try_parse(share).unwrap_or(1.0)));
        } else if found.is_none() {
            found = Some(basis(input)?);
        } else {
            return Err(input.new_error_for_next_token());
        }
    }
    let (grow, shrink) = match (shares, found) {
        (None, None) => return Err(input.new_error_for_next_token()),
        (shares, _) => shares.unwrap_or((1.0, 1.0)),
    };
    let nothing = Length {
        value: 0.0,
        unit: Unit::Percent,
    };
    all(grow, shrink, found.unwrap_or(Some(nothing)))
}

fn flex_flow(input: &mut Parser) -> Parsed<Vec<Set>> {
    let (mut way, mut wraps) = (None, None);
    while way.is_none() || wraps.is_none() {
        if way.is_none()
            && let Ok(found) = input.try_parse(|input| word(input, direction))
        {
            way = Some(found);
        } else if wraps.is_none()
            && let Ok(found) = input.try_parse(|input| word(input, wrap))
        {
            wraps = Some(found);
        } else {
            break;
        }
    }
    match (way, wraps) {
        (None, None) => Err(input.new_error_for_next_token()),
        _ => Ok(vec![
            Set::FlexDirection(way.unwrap_or_default()),
            Set::FlexWrap(wraps.unwrap_or_default()),
        ]),
    }
}

/// None is `normal`, which is only something between columns of text.
fn column_gap(input: &mut Parser) -> Parsed<Auto> {
    let is_normal = input.try_parse(|input| input.expect_ident_matching("normal"));
    match is_normal {
        Ok(()) => Ok(None),
        Err(_) => not_negative(input).map(Some),
    }
}

fn gap(input: &mut Parser) -> Parsed<Length> {
    let is_normal = input.try_parse(|input| input.expect_ident_matching("normal"));
    match is_normal {
        Ok(()) => Ok(px(0.0)),
        Err(_) => not_negative(input),
    }
}

/// One value for down and maybe another one for across, which is the first one if it is not there.
fn both<T: Copy>(
    input: &mut Parser,
    read: impl Fn(&mut Parser, bool) -> Parsed<T>,
) -> Parsed<(T, T)> {
    let first = read(input, false)?;
    let second = input.try_parse(|input| read(input, true));
    Ok((first, second.unwrap_or(first)))
}

fn safety(input: &mut Parser) -> AlignmentSafety {
    let found = input.try_parse(|input| {
        word(input, |word| match word {
            "safe" => Some(AlignmentSafety::Safe),
            "unsafe" => Some(AlignmentSafety::Unsafe),
            _ => None,
        })
    });
    found.unwrap_or_default()
}

fn content(input: &mut Parser, is_across: bool) -> Parsed<AlignContent> {
    let safety = safety(input);
    let keyword = word(input, |word| {
        Some(match word {
            "center" => AlignContentKeyword::Center,
            "start" => AlignContentKeyword::Start,
            "end" => AlignContentKeyword::End,
            "flex-start" => AlignContentKeyword::FlexStart,
            "flex-end" => AlignContentKeyword::FlexEnd,
            "left" if is_across => AlignContentKeyword::Start,
            "right" if is_across => AlignContentKeyword::End,
            _ if safety != AlignmentSafety::Default => return None,
            "normal" => AlignContentKeyword::Normal,
            "stretch" => AlignContentKeyword::Stretch,
            "space-between" => AlignContentKeyword::SpaceBetween,
            "space-around" => AlignContentKeyword::SpaceAround,
            "space-evenly" => AlignContentKeyword::SpaceEvenly,
            _ => return None,
        })
    })?;
    Ok(AlignContent { keyword, safety })
}

fn items(input: &mut Parser, is_across: bool) -> Parsed<AlignItems> {
    let safety = safety(input);
    let is_first = input.try_parse(|input| input.expect_ident_matching("first"));
    if is_first.is_ok() {
        input.expect_ident_matching("baseline")?;
        return Ok(AlignItems::BASELINE);
    }
    let keyword = word(input, |word| {
        Some(match word {
            "center" => AlignItemsKeyword::Center,
            "start" => AlignItemsKeyword::Start,
            "end" => AlignItemsKeyword::End,
            "self-start" => AlignItemsKeyword::SelfStart,
            "self-end" => AlignItemsKeyword::SelfEnd,
            "flex-start" => AlignItemsKeyword::FlexStart,
            "flex-end" => AlignItemsKeyword::FlexEnd,
            "left" if is_across => AlignItemsKeyword::Start,
            "right" if is_across => AlignItemsKeyword::End,
            _ if safety != AlignmentSafety::Default => return None,
            "normal" => AlignItemsKeyword::Normal,
            // For what is in an old element for centered text.
            "legacy" if is_across => AlignItemsKeyword::Normal,
            "stretch" => AlignItemsKeyword::Stretch,
            "baseline" => AlignItemsKeyword::Baseline,
            _ => return None,
        })
    })?;
    Ok(AlignItems { keyword, safety })
}

fn own(input: &mut Parser, is_across: bool) -> Parsed<Option<AlignItems>> {
    let is_auto = input.try_parse(|input| input.expect_ident_matching("auto"));
    match is_auto {
        Ok(()) => Ok(None),
        Err(_) => items(input, is_across).map(Some),
    }
}

/// The name of a line, which can be anything that does not mean something else.
fn name(input: &mut Parser) -> Parsed<String> {
    let name = input.expect_ident_cloned()?;
    let taken = [
        "auto",
        "inherit",
        "initial",
        "revert",
        "revert-layer",
        "span",
        "unset",
    ];
    match taken.iter().any(|one| name.eq_ignore_ascii_case(one)) {
        true => Err(input.new_error_for_next_token()),
        false => Ok(name.as_ref().to_owned()),
    }
}

fn line(input: &mut Parser) -> Parsed<GridPlacement<String>> {
    let (mut spans, mut count, mut named) = (false, None, None);
    let is_auto = input.try_parse(|input| input.expect_ident_matching("auto"));
    if is_auto.is_ok() {
        return Ok(GridPlacement::Auto);
    }
    loop {
        let is_span = |input: &mut Parser| input.expect_ident_matching("span");
        if !spans && input.try_parse(is_span).is_ok() {
            spans = true;
        } else if count.is_none()
            && let Ok(number) = input.try_parse(|input| input.expect_integer())
        {
            count = Some(number.clamp(-MAX_LINES, MAX_LINES));
        } else if named.is_none()
            && let Ok(found) = input.try_parse(name)
        {
            named = Some(found);
        } else {
            break;
        }
    }
    // It fits, see `MAX_LINES`.
    let small = |count: i32| i16::try_from(count).unwrap_or(1);
    let is_valid = count != Some(0) && !(spans && count.is_some_and(|count| count < 0));
    match (spans, count, named) {
        _ if !is_valid => Err(input.new_error_for_next_token()),
        (true, count, None) if count.is_some() => Ok(GridPlacement::Span(
            small(count.unwrap_or(1)).unsigned_abs(),
        )),
        (true, count, Some(name)) => {
            let count = small(count.unwrap_or(1)).unsigned_abs();
            Ok(GridPlacement::NamedSpan(name, count))
        }
        (false, Some(count), None) => Ok(GridPlacement::Line(small(count).into())),
        // Without a number an area with this name comes first, which 0 is for.
        (false, count, Some(name)) => Ok(GridPlacement::NamedLine(name, count.map_or(0, small))),
        _ => Err(input.new_error_for_next_token()),
    }
}

/// Some lines with a slash between them. One that is not there has the name of the one on the other side.
fn lines<const N: usize>(input: &mut Parser) -> Parsed<[GridPlacement<String>; N]> {
    let mut all = vec![line(input)?];
    while all.len() < N && input.try_parse(|input| input.expect_delim('/')).is_ok() {
        all.push(line(input)?);
    }
    while all.len() < N {
        let other = &all[all.len().saturating_sub(2)];
        all.push(match other {
            GridPlacement::NamedLine(_, 0) => other.clone(),
            _ => GridPlacement::Auto,
        });
    }
    all.try_into().map_err(|_| input.new_error_for_next_token())
}

fn flow(input: &mut Parser) -> Parsed<GridAutoFlow> {
    let (mut down, mut dense) = (None, false);
    while !input.is_exhausted() {
        match word(input, |word| Some(word.to_owned()))?.as_str() {
            "row" if down.is_none() => down = Some(false),
            "column" if down.is_none() => down = Some(true),
            "dense" if !dense => dense = true,
            _ => return Err(input.new_error_for_next_token()),
        }
    }
    Ok(match (down, dense) {
        (None, false) => return Err(input.new_error_for_next_token()),
        (Some(true), false) => GridAutoFlow::Column,
        (Some(true), true) => GridAutoFlow::ColumnDense,
        (_, false) => GridAutoFlow::Row,
        (_, true) => GridAutoFlow::RowDense,
    })
}

fn breadth(input: &mut Parser) -> Parsed<Breadth> {
    let named = |word: &str| {
        Some(match word {
            "auto" => Breadth::Auto,
            "min-content" => Breadth::Least,
            "max-content" => Breadth::Most,
            _ => return None,
        })
    };
    if let Ok(found) = input.try_parse(|input| word(input, named)) {
        return Ok(found);
    }
    let share = input.try_parse(|input| match *input.next()? {
        Token::Dimension {
            value, ref unit, ..
        } if unit.eq_ignore_ascii_case("fr") && value >= 0.0 => Ok(f64::from(value)),
        _ => Err(input.new_error_for_next_token::<()>()),
    });
    match share {
        Ok(share) => Ok(Breadth::Share(share)),
        Err(_) => not_negative(input).map(Breadth::Is),
    }
}

fn track(input: &mut Parser) -> Parsed<Track> {
    let is_fit = input.try_parse(|input| input.expect_function_matching("fit-content"));
    if is_fit.is_ok() {
        let most = input.parse_nested_block(length)?;
        return Ok([Breadth::Auto, Breadth::Fit(most)]);
    }
    let is_pair = input.try_parse(|input| input.expect_function_matching("minmax"));
    if is_pair.is_ok() {
        return input.parse_nested_block(|input| {
            let least = breadth(input)?;
            input.expect_comma()?;
            match least {
                Breadth::Share(_) => Err(input.new_error_for_next_token()),
                _ => Ok([least, breadth(input)?]),
            }
        });
    }
    Ok(match breadth(input)? {
        Breadth::Share(share) => [Breadth::Auto, Breadth::Share(share)],
        same => [same; 2],
    })
}

fn sizes(input: &mut Parser) -> Parsed<Rc<[Track]>> {
    let mut all = vec![track(input)?];
    while let Ok(found) = input.try_parse(track) {
        all.push(found);
    }
    Ok(all.into())
}

/// The names in brackets before a row or column, which are added to those that are there.
fn names(input: &mut Parser, all: &mut Vec<String>) -> Parsed<()> {
    while input
        .try_parse(|input| input.expect_square_bracket_block())
        .is_ok()
    {
        input.parse_nested_block(|input| {
            while !input.is_exhausted() {
                all.push(name(input)?);
            }
            Ok::<_, ParseError<()>>(())
        })?;
    }
    Ok(())
}

fn repeat(input: &mut Parser) -> Parsed<Part> {
    let count = match input.try_parse(|input| input.expect_integer()) {
        Ok(count) if count > 0 => {
            // It fits, see `MAX_LINES`.
            RepetitionCount::Count(u16::try_from(count.min(MAX_LINES)).unwrap_or(1))
        }
        Ok(_) => return Err(input.new_error_for_next_token()),
        Err(_) => word(input, |word| RepetitionCount::try_from(word).ok())?,
    };
    input.expect_comma()?;
    let (mut all, mut lines) = (Vec::new(), vec![Vec::new()]);
    while !input.is_exhausted() {
        names(input, lines.last_mut().unwrap_or(&mut Vec::new()))?;
        if !input.is_exhausted() {
            all.push(track(input)?);
            lines.push(Vec::new());
        }
    }
    let is_fixed = |track: &Track| track.iter().any(|one| matches!(one, Breadth::Is(_)));
    let is_known = matches!(count, RepetitionCount::Count(_)) || all.iter().all(is_fixed);
    match all.is_empty() || !is_known {
        true => Err(input.new_error_for_next_token()),
        false => Ok(Part::Repeat(count, all, lines)),
    }
}

/// Rows or columns up to something else.
fn tracks(input: &mut Parser) -> Parsed<Rc<Tracks>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(Rc::default());
    }
    let mut all = Tracks {
        parts: Vec::new(),
        names: vec![Vec::new()],
    };
    let mut is_filled = false;
    loop {
        names(input, all.names.last_mut().unwrap_or(&mut Vec::new()))?;
        let is_repeat = |input: &mut Parser| input.expect_function_matching("repeat");
        let part = if input.try_parse(is_repeat).is_ok() {
            input.parse_nested_block(repeat)?
        } else if let Ok(found) = input.try_parse(track) {
            Part::One(found)
        } else {
            break;
        };
        if let Part::Repeat(RepetitionCount::AutoFill | RepetitionCount::AutoFit, ..) = part
            && std::mem::replace(&mut is_filled, true)
        {
            return Err(input.new_error_for_next_token());
        }
        all.parts.push(part);
        all.names.push(Vec::new());
    }
    let count = |part: &Part| match part {
        Part::Repeat(RepetitionCount::Count(times), tracks, _) => {
            usize::from(*times) * tracks.len()
        }
        Part::Repeat(_, tracks, _) => tracks.len(),
        Part::One(_) => 1,
    };
    let count: usize = all.parts.iter().map(count).sum();
    match count == 0 || count > MAX_LINES as usize {
        true => Err(input.new_error_for_next_token()),
        false => Ok(Rc::new(all)),
    }
}

/// Where each name is in rows of names, if that is a rectangle.
fn areas_of(rows: &[String]) -> Option<Rc<Areas>> {
    let rows: Vec<Vec<&str>> = rows
        .iter()
        .map(|row| row.split_ascii_whitespace().collect())
        .collect();
    let columns = rows.first()?.len();
    let fits = |size: usize| (1..=MAX_LINES as usize).contains(&size);
    if !fits(columns) || !fits(rows.len()) || rows.iter().any(|row| row.len() != columns) {
        return None;
    }
    // From the first to the last row and column, and how many places it has.
    let mut all: BTreeMap<&str, ([usize; 4], usize)> = BTreeMap::new();
    for (y, row) in rows.iter().enumerate() {
        for (x, name) in row.iter().enumerate() {
            if name.chars().all(|one| one == '.') {
                continue;
            }
            let (area, count) = all.entry(*name).or_insert(([y, y, x, x], 0));
            *area = [area[0], y, area[2].min(x), area[3].max(x)];
            *count += 1;
        }
    }
    let line = |at: usize| u16::try_from(at + 1).unwrap_or(u16::MAX);
    let areas = all
        .into_iter()
        .map(|(name, ([top, bottom, left, right], count))| {
            let is_whole = (bottom - top + 1) * (right - left + 1) == count;
            is_whole.then(|| GridTemplateArea {
                name: name.to_owned(),
                row_start: line(top),
                row_end: line(bottom + 1),
                column_start: line(left),
                column_end: line(right + 1),
            })
        });
    Some(Rc::new(Areas {
        areas: areas.collect::<Option<_>>()?,
        row_count: line(rows.len() - 1),
        column_count: line(columns - 1),
    }))
}

fn areas(input: &mut Parser) -> Parsed<Option<Rc<Areas>>> {
    if input
        .try_parse(|input| input.expect_ident_matching("none"))
        .is_ok()
    {
        return Ok(None);
    }
    let mut rows = Vec::new();
    while let Ok(row) = input.try_parse(|input| input.expect_string_cloned()) {
        rows.push(row.as_ref().to_owned());
    }
    let found = areas_of(&rows);
    found
        .map(Some)
        .ok_or_else(|| input.new_error_for_next_token())
}

fn template_of(rows: Rc<Tracks>, columns: Rc<Tracks>, areas: Option<Rc<Areas>>) -> Vec<Set> {
    vec![
        Set::GridRows(rows),
        Set::GridColumns(columns),
        Set::GridAreas(areas),
    ]
}

fn template(input: &mut Parser) -> Parsed<Vec<Set>> {
    let slash = |input: &mut Parser| input.expect_delim('/');
    let plain = input.try_parse(|input| {
        let rows = tracks(input)?;
        if input.is_exhausted() && rows.parts.is_empty() {
            return Ok(template_of(rows, Rc::default(), None));
        }
        slash(input)?;
        Ok::<_, ParseError<()>>(template_of(rows, tracks(input)?, None))
    });
    if plain.is_ok() {
        return plain;
    }
    // Names of areas with the size of their row after them.
    let (mut texts, mut parts, mut lines) = (Vec::new(), Vec::new(), vec![Vec::new()]);
    loop {
        names(input, lines.last_mut().unwrap_or(&mut Vec::new()))?;
        let Ok(text) = input.try_parse(|input| input.expect_string_cloned()) else {
            break;
        };
        texts.push(text.as_ref().to_owned());
        let size = input.try_parse(track).unwrap_or([Breadth::Auto; 2]);
        parts.push(Part::One(size));
        lines.push(Vec::new());
    }
    let areas = areas_of(&texts).ok_or_else(|| input.new_error_for_next_token())?;
    let rows = Rc::new(Tracks {
        parts,
        names: lines,
    });
    let columns = match input.try_parse(slash) {
        Ok(()) => tracks(input)?,
        Err(_) => Rc::default(),
    };
    Ok(template_of(rows, columns, Some(areas)))
}

fn grid(input: &mut Parser) -> Parsed<Vec<Set>> {
    let rest = |rows: Option<Rc<[Track]>>, columns: Option<Rc<[Track]>>, flow| {
        [
            Set::GridAutoRows(rows.unwrap_or_default()),
            Set::GridAutoColumns(columns.unwrap_or_default()),
            Set::GridAutoFlow(flow),
        ]
    };
    if let Ok(mut all) = input.try_parse(template)
        && input.is_exhausted()
    {
        all.extend(rest(None, None, GridAutoFlow::Row));
        return Ok(all);
    }
    // `auto-flow` is on the side that gets more rows or columns when they are needed.
    let auto = |input: &mut Parser| {
        let (mut flows, mut dense) = (false, false);
        while let Ok(found) = input.try_parse(|input| {
            word(input, |word| match word {
                "auto-flow" => Some(true),
                "dense" => Some(false),
                _ => None,
            })
        }) {
            match found {
                true => flows = true,
                false => dense = true,
            }
        }
        match flows {
            true => Ok((dense, input.try_parse(sizes).ok())),
            false => Err(input.new_error_for_next_token::<()>()),
        }
    };
    if let Ok((dense, sizes)) = input.try_parse(auto) {
        input.expect_delim('/')?;
        let flow = match dense {
            true => GridAutoFlow::RowDense,
            false => GridAutoFlow::Row,
        };
        let mut all = template_of(Rc::default(), tracks(input)?, None);
        all.extend(rest(sizes, None, flow));
        return Ok(all);
    }
    let rows = tracks(input)?;
    input.expect_delim('/')?;
    let (dense, sizes) = auto(input)?;
    let flow = match dense {
        true => GridAutoFlow::ColumnDense,
        false => GridAutoFlow::Column,
    };
    let mut all = template_of(rows, Rc::default(), None);
    all.extend(rest(None, sizes, flow));
    Ok(all)
}

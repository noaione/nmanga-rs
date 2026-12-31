//! Boxes with `flex` and `grid`. `taffy` says how large what is in them gets and where it goes, and asks here
//! how much room that needs.

use std::rc::Rc;

use taffy::{
    AlignItems, AlignItemsKeyword, AvailableSpace, AxisStaticEdge, CalcHandle, Dimension,
    GridTemplateComponent, GridTemplateRepetition, LayoutFlexboxContainer, LayoutGridContainer,
    LayoutInput, LayoutOutput, LayoutPartialTree, LengthPercentage, LengthPercentageAuto, Line,
    MaxTrackSizingFunction, MinTrackSizingFunction, NodeId, Overflow, RequestedAxis, RunMode, Size,
    SizingMode, TrackSizingFunction, TraversePartialTree,
};

use super::{
    Auto2, Baseline, Child, Content, Edges, Fragment, Free, Layout, Look, Piece, Rect, TINY,
    is_space, is_table, resolve,
};
use crate::PaintError;
use crate::boxes::{Breadth, Part, Track, Tracks};
use crate::doc::Kind;
use crate::style::{Auto, BoxSizing, Display, Length, Position, Style, Unit, px};

/// How many of these can be in each other, as each one takes a lot of the stack.
const MAX_DEEP: usize = 40;

/// What an item is, how it is placed, and what was found for it.
struct Item {
    what: What,
    style: taffy::Style,
    found: taffy::Layout,
    fits: Option<Fits>,
    /// What a part of its size is of.
    area: Size<Option<f32>>,
    /// Whether a part of its height is known, and not only comes from what is in it.
    is_known: bool,
}

/// The largest width and height of an image that has no other size, and its shape.
type Fits = (Length, Length, f64);

#[derive(Clone)]
enum What {
    Box(usize),
    /// Text next to each other, which gets a box of its own.
    Lines(Vec<usize>),
}

struct Tree<'t, 'a> {
    layout: &'t mut Layout<'a>,
    node: usize,
    style: taffy::Style,
    items: Vec<Item>,
    calcs: Vec<Length>,
    has_baselines: bool,
    /// The first one, as `taffy` does not know any.
    error: Option<PaintError>,
}

/// Sizes that `taffy` only knows by a number.
fn calc(calcs: &[Length], handle: CalcHandle, whole: f32) -> f32 {
    let at = (handle.to_bits() >> 3) as usize;
    let length = at.checked_sub(1).and_then(|at| calcs.get(at));
    length.map_or(0.0, |length| length.of(whole.into()) as f32)
}

fn handle(calcs: &mut Vec<Length>, length: Length) -> CalcHandle {
    calcs.push(length);
    // Its last three bits have to be 0, and all of it not.
    CalcHandle::from_bits((calcs.len() as u64) << 3)
}

fn length(calcs: &mut Vec<Length>, length: Length) -> LengthPercentage {
    match length.unit {
        Unit::Percent => LengthPercentage::percent(length.value as f32),
        Unit::Calc(_) => LengthPercentage::calc(handle(calcs, length)),
        _ => LengthPercentage::length(length.value as f32),
    }
}

fn auto(calcs: &mut Vec<Length>, side: Auto) -> LengthPercentageAuto {
    match side.filter(|side| !side.is_word()) {
        Some(side) => length(calcs, side).into(),
        None => LengthPercentageAuto::auto(),
    }
}

fn dimension(calcs: &mut Vec<Length>, side: Auto) -> Dimension {
    match side.map(|side| side.unit) {
        Some(Unit::Least) => Dimension::min_content(),
        Some(Unit::Most) => Dimension::max_content(),
        Some(Unit::Fit) => Dimension::fit_content(),
        Some(Unit::Fill) => Dimension::stretch(),
        _ => auto(calcs, side).into(),
    }
}

fn track(calcs: &mut Vec<Length>, [least, most]: Track) -> TrackSizingFunction {
    let min = match least {
        Breadth::Least => MinTrackSizingFunction::min_content(),
        Breadth::Most => MinTrackSizingFunction::max_content(),
        Breadth::Is(size) => length(calcs, size).into(),
        Breadth::Auto | Breadth::Share(_) | Breadth::Fit(_) => MinTrackSizingFunction::auto(),
    };
    let max = match most {
        Breadth::Auto => MaxTrackSizingFunction::auto(),
        Breadth::Least => MaxTrackSizingFunction::min_content(),
        Breadth::Most => MaxTrackSizingFunction::max_content(),
        Breadth::Is(size) => length(calcs, size).into(),
        Breadth::Share(share) => MaxTrackSizingFunction::fr(share as f32),
        Breadth::Fit(size) => match size.unit {
            Unit::Percent => MaxTrackSizingFunction::fit_content_percent(size.value as f32),
            Unit::Calc(_) => MaxTrackSizingFunction::fit_content_calc(handle(calcs, size)),
            _ => MaxTrackSizingFunction::fit_content_px(size.value as f32),
        },
    };
    TrackSizingFunction { min, max }
}

fn tracks(calcs: &mut Vec<Length>, all: &Tracks) -> Vec<GridTemplateComponent<String>> {
    let one = |part: &Part| match part {
        Part::One(one) => GridTemplateComponent::Single(track(calcs, *one)),
        Part::Repeat(count, all, names) => GridTemplateComponent::Repeat(GridTemplateRepetition {
            count: *count,
            tracks: all.iter().map(|&one| track(calcs, one)).collect(),
            line_names: names.clone(),
        }),
    };
    all.parts.iter().map(one).collect()
}

/// The look of the box around the items. Its edges are not in here, so all places are from its inside.
fn container(calcs: &mut Vec<Length>, style: &Style, edges: &Edges) -> taffy::Style {
    // shortcut: a part of the height of the box around counts as nothing, as that is not known here.
    let less = match style.box_sizing {
        BoxSizing::Content => 0.0,
        BoxSizing::Border => edges.high(),
    };
    let limit = |side: Auto| match resolve(side, None) {
        Some(side) => LengthPercentageAuto::length((side - less).max(0.0) as f32),
        None => LengthPercentageAuto::auto(),
    };
    let sides = |height| Size {
        width: LengthPercentageAuto::auto(),
        height,
    };
    taffy::Style {
        min_size: sides(limit(style.min_height)),
        max_size: sides(limit(style.max_height)),
        gap: Size {
            width: length(calcs, style.column_gap.unwrap_or(px(0.0))),
            height: length(calcs, style.row_gap),
        },
        align_content: style.align_content,
        justify_content: style.justify_content,
        align_items: style.align_items,
        justify_items: style.justify_items,
        direction: match style.is_rtl() {
            true => taffy::Direction::Rtl,
            false => taffy::Direction::Ltr,
        },
        flex_direction: style.flex_direction,
        flex_wrap: style.flex_wrap,
        grid_template_rows: tracks(calcs, &style.grid_rows),
        grid_template_columns: tracks(calcs, &style.grid_columns),
        grid_template_row_names: style.grid_rows.names.clone(),
        grid_template_column_names: style.grid_columns.names.clone(),
        grid_template_areas: style.grid_areas.as_deref().cloned(),
        grid_auto_rows: style
            .grid_auto_rows
            .iter()
            .map(|&one| track(calcs, one))
            .collect(),
        grid_auto_columns: style
            .grid_auto_columns
            .iter()
            .map(|&one| track(calcs, one))
            .collect(),
        grid_auto_flow: style.grid_auto_flow,
        ..taffy::Style::default()
    }
}

impl TraversePartialTree for Tree<'_, '_> {
    type ChildIter<'a>
        = std::iter::Map<std::ops::Range<usize>, fn(usize) -> NodeId>
    where
        Self: 'a;

    fn child_ids(&self, _: NodeId) -> Self::ChildIter<'_> {
        (0..self.items.len()).map(NodeId::from)
    }

    fn child_count(&self, _: NodeId) -> usize {
        self.items.len()
    }

    fn get_child_id(&self, _: NodeId, at: usize) -> NodeId {
        at.into()
    }
}

impl LayoutPartialTree for Tree<'_, '_> {
    type CoreContainerStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;
    type CustomIdent = String;

    fn get_core_container_style(&self, _: NodeId) -> &taffy::Style {
        &self.style
    }

    fn resolve_calc_value(&self, handle: CalcHandle, whole: f32) -> f32 {
        calc(&self.calcs, handle, whole)
    }

    fn set_unrounded_layout(&mut self, node: NodeId, found: &taffy::Layout) {
        self.items[usize::from(node)].found = *found;
    }

    fn compute_child_layout(&mut self, node: NodeId, inputs: LayoutInput) -> LayoutOutput {
        if self.error.is_some() {
            // Boxes in each other would else all look for the same error again, twice as often in each one.
            return LayoutOutput::from_outer_size(Size::ZERO);
        }
        let item = &mut self.items[usize::from(node)];
        let known = inputs.known_dimensions;
        let is_last = inputs.run_mode == RunMode::PerformLayout;
        if is_last {
            item.is_known = inputs.known_dimensions_are_definite.height;
            item.area = inputs.parent_size;
        }
        let mut output = match (is_last, known.width, known.height) {
            (true, Some(width), Some(height)) => {
                LayoutOutput::from_outer_size(Size { width, height })
            }
            _ => {
                let size = item.style.size.width;
                let is_exact = known.width.is_some() || size.into_option().is_some();
                let has_height =
                    known.height.is_some() || !is_last && inputs.axis == RequestedAxis::Horizontal;
                let (layout, error) = (&mut *self.layout, &mut self.error);
                let calcs = &self.calcs;
                taffy::compute_leaf_layout(
                    inputs,
                    &item.style,
                    |handle, whole| calc(calcs, handle, whole),
                    |_, room| {
                        let around = inputs.parent_size.width;
                        let high = room.height.into_option();
                        let high = high.filter(|_| known.height.is_some());
                        let room = (room.width, is_exact, high);
                        let found = layout.measure(self.node, &item.what, room, has_height, around);
                        found.unwrap_or_else(|found| {
                            error.get_or_insert(found);
                            Size::ZERO
                        })
                    },
                )
            }
        };
        if self.has_baselines && is_last && self.error.is_none() {
            let width = f64::from(output.size.width);
            let around = inputs.parent_size.width.map_or(0.0, f64::from);
            match self.layout.first_line(self.node, &item.what, width, around) {
                Ok(first) => output.baselines.first = first.map(|first| first.y as f32),
                Err(error) => self.error = Some(error),
            }
        }
        output
    }
}

impl LayoutFlexboxContainer for Tree<'_, '_> {
    type FlexboxContainerStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;
    type FlexboxItemStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, _: NodeId) -> &taffy::Style {
        &self.style
    }

    fn get_flexbox_child_style(&self, node: NodeId) -> &taffy::Style {
        &self.items[usize::from(node)].style
    }
}

impl LayoutGridContainer for Tree<'_, '_> {
    type GridContainerStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;
    type GridItemStyle<'a>
        = &'a taffy::Style
    where
        Self: 'a;

    fn get_grid_container_style(&self, _: NodeId) -> &taffy::Style {
        &self.style
    }

    fn get_grid_child_style(&self, node: NodeId) -> &taffy::Style {
        &self.items[usize::from(node)].style
    }
}

impl Tree<'_, '_> {
    fn run(
        &mut self,
        run_mode: RunMode,
        known: Size<Option<f32>>,
        room: AvailableSpace,
    ) -> Result<LayoutOutput, PaintError> {
        let inputs = LayoutInput {
            run_mode,
            sizing_mode: SizingMode::InherentSize,
            axis: match run_mode {
                RunMode::ComputeSize => RequestedAxis::Horizontal,
                _ => RequestedAxis::Both,
            },
            known_dimensions: known,
            known_dimensions_are_definite: Size {
                width: true,
                height: true,
            },
            parent_size: known,
            available_space: Size {
                width: known.width.map_or(room, AvailableSpace::Definite),
                height: known
                    .height
                    .map_or(AvailableSpace::MaxContent, AvailableSpace::Definite),
            },
            vertical_margins_are_collapsible: Line {
                start: false,
                end: false,
            },
        };
        let node = NodeId::new(u64::MAX);
        let output = match self.layout.style(self.node).display {
            Display::Grid | Display::InlineGrid => taffy::compute_grid_layout(self, node, inputs),
            _ => taffy::compute_flexbox_layout(self, node, inputs),
        };
        self.error.take().map_or(Ok(output), Err)
    }

    /// Makes both limits of an image as small as the other one needs it, as `taffy` would only keep its shape
    /// with one of them. They are only known after a first run. Says if there are such images.
    fn fit_images(&mut self) -> bool {
        let mut is_any = false;
        for item in &mut self.items {
            let (What::Box(node), Some((width, height, ratio))) = (&item.what, item.fits) else {
                continue;
            };
            let part = |side: Length, whole: Option<f32>| resolve(Some(side), whole.map(f64::from));
            let (Some(width), Some(height)) =
                (part(width, item.area.width), part(height, item.area.height))
            else {
                continue;
            };
            let style = self.layout.style(*node);
            let edges = Edges::of(&style, item.area.width.map_or(0.0, f64::from));
            let (wide, high) = match style.box_sizing {
                BoxSizing::Content => (0.0, 0.0),
                BoxSizing::Border => (edges.wide(), edges.high()),
            };
            let (width, height) = ((width - wide).max(0.0), (height - high).max(0.0));
            let side = |side: f64| LengthPercentageAuto::length(side as f32);
            item.style.max_size = Size {
                width: side(width.min(height * ratio) + wide),
                height: side(height.min(width / ratio) + high),
            };
            is_any = true;
        }
        is_any
    }
}

impl<'a> Layout<'a> {
    /// The narrowest and widest that the inside of a box with `flex` or `grid` gets.
    pub(super) fn box_widths(&mut self, node: usize) -> Result<(f64, f64), PaintError> {
        let edges = Edges::of(&self.style(node), 0.0);
        let mut tree = self.tree(node, (0.0, None), &edges)?;
        let mut width = |room| {
            let output = tree.run(RunMode::ComputeSize, Size::NONE, room)?;
            Ok::<_, PaintError>(f64::from(output.size.width))
        };
        Ok((
            width(AvailableSpace::MinContent)?,
            width(AvailableSpace::MaxContent)?,
        ))
    }

    /// Everything in a box with `flex` or `grid`.
    pub(super) fn boxes(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
        edges: &Edges,
    ) -> Result<Content, PaintError> {
        let style = self.style(node);
        // The box around it is only as high as its limits say after this.
        let height = height.map(|height| self.limit_height(&style, edges, (height, height), None));
        let mut tree = self.tree(node, (width, height), edges)?;
        let known = Size {
            width: Some(width as f32),
            height: height.map(|height| height as f32),
        };
        let mut output = tree.run(RunMode::PerformLayout, known, AvailableSpace::MaxContent)?;
        if tree.fit_images() {
            output = tree.run(RunMode::PerformLayout, known, AvailableSpace::MaxContent)?;
        }
        let items = tree.items;

        let (left, top) = (edges.left(), edges.top());
        let mut out = Content {
            height: output.size.height.into(),
            ..Content::default()
        };
        for one in output.oof_candidates.take().iter() {
            let What::Box(node) = items[usize::from(one.node)].what else {
                continue;
            };
            let place = |side: taffy::AxisStaticPosition| {
                let (start, end) = (f64::from(side.area.start), f64::from(side.area.end));
                match side.align.keyword {
                    AxisStaticEdge::Start => (start, 0.0),
                    AxisStaticEdge::Center => (f64::midpoint(start, end), 0.5),
                    AxisStaticEdge::End => (end, 1.0),
                }
            };
            let (x, y) = (place(one.static_position.x), place(one.static_position.y));
            out.free.push(Free {
                node,
                x: left + x.0,
                y: top + y.0,
                share: (x.1, y.1),
            });
        }
        let mut all = Vec::new();
        let mut line: Option<(bool, Baseline)> = None;
        for item in items {
            if item.style.position == taffy::Position::Absolute {
                continue;
            }
            let is_baseline = |one: AlignItems| one.keyword == AlignItemsKeyword::Baseline;
            let on_line = is_baseline(item.style.align_self.unwrap_or(style.align_items));
            let (mut fragment, first, free) = self.item(node, &item, width)?;
            fragment.rect.x += left;
            fragment.rect.y += top;
            let rect = fragment.rect;
            out.free
                .extend(free.into_iter().map(|free| free.from(rect.x, rect.y)));
            // The line that this box is in is next to that of its first item, or of the first one that has
            // to be on a line with others. One without a text has it below it.
            // shortcut: also if that is not in the first row, or `wrap-reverse` puts that one at the end.
            if line.is_none_or(|(is_it, _)| on_line && !is_it) {
                let first = first.unwrap_or(Baseline {
                    y: rect.height,
                    middle: rect.height / 2.0,
                });
                line = Some((on_line, first.down(rect.y)));
            }
            all.push(fragment);
        }
        out.first = line.map(|(_, line)| line);
        out.baseline = out.first;
        out.pieces = match self.book.flows {
            true => self.in_rows(&style, all),
            false => all.into_iter().map(Piece::Block).collect(),
        };
        Ok(out)
    }

    fn tree(
        &mut self,
        node: usize,
        around: (f64, Option<f64>),
        edges: &Edges,
    ) -> Result<Tree<'_, 'a>, PaintError> {
        let style = self.style(node);
        let parents = std::iter::successors(Some(node), |&at| self.document.nodes[at].parent);
        let deep = parents.filter(|&at| self.style(at).display.has_boxes());
        if deep.count() > MAX_DEEP {
            let what = format!("more than {MAX_DEEP} boxes with `flex` or `grid` in each other");
            return Err(self.unsupported(node, what));
        }
        let mut calcs = Vec::new();
        let container = container(&mut calcs, &style, edges);
        let mut all = self.whats(node)?;
        all.sort_by_key(|what| match what {
            What::Box(node) => self.style(*node).order,
            What::Lines(_) => 0,
        });
        let mut items = Vec::with_capacity(all.len());
        for what in all {
            let (style, fits) = match what {
                What::Box(one) => self.item_style(node, one, around, &mut calcs)?,
                What::Lines(_) => Default::default(),
            };
            items.push(Item {
                what,
                style,
                found: taffy::Layout::default(),
                fits,
                area: Size::NONE,
                is_known: true,
            });
        }
        let is_baseline = |one: AlignItems| one.keyword == AlignItemsKeyword::Baseline;
        let mut own = items.iter().filter_map(|item| item.style.align_self);
        let has_baselines = is_baseline(style.align_items) || own.any(is_baseline);
        Ok(Tree {
            layout: self,
            node,
            style: container,
            items,
            calcs,
            has_baselines,
            error: None,
        })
    }

    /// Everything that gets a place of its own in a box.
    fn whats(&self, node: usize) -> Result<Vec<What>, PaintError> {
        let is_space = |&one: &usize| match &self.document.nodes[one].kind {
            Kind::Text(text) => text.chars().all(is_space),
            Kind::Element(_) => false,
        };
        let mut all = Vec::new();
        for child in self.children(node)? {
            let nodes = match child {
                Child::Block(node) | Child::Free(node) => {
                    all.push(What::Box(node));
                    continue;
                }
                Child::Lines(nodes, _) => nodes,
            };
            let is_apart = |one: usize| {
                let style = self.style(one);
                self.document.element(one).is_some()
                    && (style.is_out() || style.display == Display::Ruby)
            };
            for run in nodes.chunk_by(|&one, &other| !is_apart(one) && !is_apart(other)) {
                match run {
                    &[one] if is_apart(one) && self.style(one).is_out() => {
                        all.push(What::Box(one));
                    }
                    run if run.iter().all(is_space) => {}
                    run => all.push(What::Lines(run.to_vec())),
                }
            }
        }
        Ok(all)
    }

    fn item_style(
        &mut self,
        container: usize,
        node: usize,
        around: (f64, Option<f64>),
        calcs: &mut Vec<Length>,
    ) -> Result<(taffy::Style, Option<Fits>), PaintError> {
        let style = self.style(node);
        let parent = self.style(container);
        let is_grid = matches!(parent.display, Display::Grid | Display::InlineGrid);
        let placed = taffy::Style {
            align_self: style.align_self,
            justify_self: style.justify_self,
            ..taffy::Style::default()
        };
        if style.is_out() {
            let auto = taffy::GridPlacement::Auto;
            let lines = [
                &style.grid_row_start,
                &style.grid_row_end,
                &style.grid_column_start,
                &style.grid_column_end,
            ];
            if is_grid && parent.is_positioned() && lines.into_iter().any(|line| *line != auto) {
                return Err(self.unsupported(node, "an absolute position in an area of a `grid`"));
            }
            let style = taffy::Style {
                position: taffy::Position::Absolute,
                ..placed
            };
            return Ok((style, None));
        }
        let is_replaced = self.is_replaced(node);
        if is_table(style.display) && self.has_caption(node) {
            return Err(self.unsupported(node, "a table with a `caption` in `flex` or `grid`"));
        }
        // Only the smallest and largest size are from this, as `taffy` has no words for them.
        let limits = self.sized(node, around, (0.0, 0.0))?;
        let ratio = match is_replaced {
            true => self.natural_along(node)?.2,
            false => style.aspect_ratio,
        };
        let mut max_height = limits.max_height;
        let edges = Edges::of(&style, 0.0);
        if is_replaced && self.book.flows {
            // Nobody could see what does not fit on a page.
            let most = self.page_height(&style, &edges);
            let own = resolve(max_height, around.1).unwrap_or(f64::INFINITY);
            max_height = Some(crate::style::px(most.min(own)));
        }
        let is_moved = style.position == Position::Relative;
        let inset = |side: Auto| side.filter(|_| is_moved);
        let [top, right, bottom, left] = style.margin();
        let sides = [
            style.padding_top,
            style.padding_right,
            style.padding_bottom,
            style.padding_left,
        ];
        // `taffy` takes a part of the width as nothing for the smallest size, which is only right in a grid.
        let [above, after, below, before] = sides.map(|side| match is_grid {
            true => length(calcs, side),
            false => length(calcs, crate::style::px(side.of(around.0))),
        });
        let line = |side: f64| LengthPercentage::length(side as f32);
        let is_free = style.width.is_none() && style.height.is_none();
        let fits = match (limits.max_width, max_height, ratio) {
            (Some(width), Some(height), Some(ratio)) if is_free => Some((width, height, ratio)),
            _ => None,
        };
        let style = taffy::Style {
            item_is_table: is_table(style.display),
            item_is_replaced: is_replaced,
            box_sizing: match style.box_sizing {
                BoxSizing::Content => taffy::BoxSizing::ContentBox,
                BoxSizing::Border => taffy::BoxSizing::BorderBox,
            },
            overflow: match style.clips() {
                true => taffy::Point {
                    x: Overflow::Hidden,
                    y: Overflow::Hidden,
                },
                false => taffy::Point::default(),
            },
            position: match is_moved {
                true => taffy::Position::Relative,
                false => taffy::Position::Static,
            },
            inset: taffy::Rect {
                left: auto(calcs, inset(style.left)),
                right: auto(calcs, inset(style.right)),
                top: auto(calcs, inset(style.top)),
                bottom: auto(calcs, inset(style.bottom)),
            },
            size: Size {
                width: dimension(calcs, style.width),
                height: dimension(calcs, style.height),
            },
            min_size: Size {
                width: auto(calcs, limits.min_width),
                height: auto(calcs, limits.min_height),
            },
            max_size: Size {
                width: auto(calcs, limits.max_width),
                height: auto(calcs, max_height),
            },
            aspect_ratio: ratio.map(|ratio| ratio as f32),
            margin: taffy::Rect {
                left: auto(calcs, left),
                right: auto(calcs, right),
                top: auto(calcs, top),
                bottom: auto(calcs, bottom),
            },
            padding: taffy::Rect {
                left: before,
                right: after,
                top: above,
                bottom: below,
            },
            border: taffy::Rect {
                left: line(edges.border[3]),
                right: line(edges.border[1]),
                top: line(edges.border[0]),
                bottom: line(edges.border[2]),
            },
            flex_basis: match style.flex_basis.map(|basis| basis.unit) {
                Some(Unit::Most) => Dimension::content(),
                _ => dimension(calcs, style.flex_basis),
            },
            flex_grow: style.flex_grow as f32,
            flex_shrink: style.flex_shrink as f32,
            grid_row: Line {
                start: style.grid_row_start.clone(),
                end: style.grid_row_end.clone(),
            },
            grid_column: Line {
                start: style.grid_column_start.clone(),
                end: style.grid_column_end.clone(),
            },
            ..placed
        };
        Ok((style, fits))
    }

    /// The most that the height of an image is a rule for, so that it fits on a page.
    fn page_height(&self, style: &Style, edges: &Edges) -> f64 {
        let less = match style.box_sizing {
            BoxSizing::Content => edges.high(),
            BoxSizing::Border => 0.0,
        };
        (self.view.1 - less).max(0.0)
    }

    /// The size of an image without its rules, which `taffy` knows, if up to one side is known.
    fn image_size(
        &mut self,
        node: usize,
        known: (Auto2, Auto2),
        around: Auto2,
    ) -> Result<(f64, f64), PaintError> {
        let (width, height, ratio) = self.natural_along(node)?;
        // The size of what has none, as browsers have it.
        let first = match self.vertical {
            true => (150.0, 300.0),
            false => (300.0, 150.0),
        };
        let (width, height) = match (known, ratio) {
            ((Some(width), _), Some(ratio)) => return Ok((width, width / ratio)),
            ((Some(width), _), None) => return Ok((width, height.unwrap_or(first.1))),
            ((None, Some(height)), Some(ratio)) => return Ok((height * ratio, height)),
            (_, Some(ratio)) => {
                let width = width.or(height.map(|height| height * ratio)).or(around);
                let width = width.unwrap_or(first.0);
                (width, width / ratio)
            }
            (_, None) => (width.unwrap_or(first.0), height.unwrap_or(first.1)),
        };
        if width <= 0.0 || height <= 0.0 {
            return Ok((width, height));
        }
        let style = self.style(node);
        let edges = Edges::of(&style, around.unwrap_or(0.0));
        let mut times = 1.0_f64;
        if ratio.is_some() && style.height.is_none() {
            // The row of a grid is only as high as the image is with this limit.
            let most = resolve(style.max_width.filter(|_| around.is_some()), around);
            let most = most.map(|most| edges.inside(&style, most) / width);
            times = times.min(most.unwrap_or(1.0));
        }
        if self.book.flows {
            // Nobody could see what does not fit on a page.
            let most = (self.view.0 - edges.wide(), self.view.1 - edges.high());
            times = times.min(most.0 / width).min(most.1 / height);
        }
        let times = times.max(0.0);
        Ok((width * times, height * times))
    }

    /// How large the inside of an item gets in this room, which is its width if that is exact.
    fn measure(
        &mut self,
        container: usize,
        what: &What,
        (room, is_exact, high): (AvailableSpace, bool, Option<f32>),
        has_height: bool,
        around: Option<f32>,
    ) -> Result<Size<f32>, PaintError> {
        let is_least = room == AvailableSpace::MinContent;
        let room = room.into_option().map(|room| f64::from(room).max(0.0));
        if let &What::Box(node) = what
            && self.is_replaced(node)
        {
            let known = (room.filter(|_| is_exact), high.map(f64::from));
            let (width, height) = self.image_size(node, known, around.map(f64::from))?;
            return Ok(Size {
                width: width as f32,
                height: height as f32,
            });
        }
        let width = match (room, is_exact) {
            (Some(room), true) => room,
            _ => {
                let (least, most) = match what {
                    What::Box(node) => self.inside_widths(*node)?,
                    What::Lines(nodes) => self.line_widths(container, nodes, &[])?,
                };
                match room {
                    Some(room) => most.min(room.max(least)),
                    None if is_least => least,
                    None => most,
                }
            }
        };
        let mut height = match has_height {
            true => 0.0,
            false => {
                self.tall(container, what, width, around.map_or(0.0, f64::from))?
                    .0
            }
        };
        if !has_height
            && let &What::Box(node) = what
            && let style = self.style(node)
            && style.height.is_none()
            && let Some(ratio) = style.aspect_ratio
            && ratio > 0.0
        {
            height = height.max(width / ratio);
        }
        Ok(Size {
            width: width as f32,
            height: height as f32,
        })
    }

    /// The first line of an item, from its top. `width` is all of it.
    fn first_line(
        &mut self,
        container: usize,
        what: &What,
        width: f64,
        around: f64,
    ) -> Result<Option<Baseline>, PaintError> {
        let edges = match what {
            &What::Box(node) if self.is_replaced(node) => return Ok(None),
            What::Box(node) => Edges::of(&self.style(*node), around).wide(),
            What::Lines(_) => 0.0,
        };
        Ok(self
            .tall(container, what, (width - edges).max(0.0), around)?
            .1)
    }

    /// How high the inside of an item is with this width, and where its first line is.
    fn tall(
        &mut self,
        container: usize,
        what: &What,
        width: f64,
        around: f64,
    ) -> Result<(f64, Option<Baseline>), PaintError> {
        let node = match what {
            What::Box(node) => *node,
            What::Lines(nodes) => nodes[0],
        };
        // Boxes in each other would else each lay out all that is in them more than once.
        let key = (node, (width as f32).to_bits());
        if let Some(&found) = self.heights_of.get(&key) {
            return Ok(found);
        }
        let content = match what {
            What::Box(node) => {
                let edges = Edges::of(&self.style(*node), around);
                self.inside(*node, width, None, &edges)?
            }
            What::Lines(nodes) => self.lines_alone(container, nodes, width)?,
        };
        let found = (content.height, content.first);
        self.heights_of.insert(key, found);
        Ok(found)
    }

    /// The inside of an item that is not an image, with the marker that it has in a list.
    fn inside(
        &mut self,
        node: usize,
        width: f64,
        height: Option<f64>,
        edges: &Edges,
    ) -> Result<Content, PaintError> {
        let mut width = width;
        let display = self.style(node).display;
        if is_table(display) {
            self.fit_table(node, false, &mut width)?;
        }
        let mut content = self.alone(node, width, height, edges)?;
        if display == Display::ListItem {
            let floats = std::mem::take(&mut self.floats);
            let flow = std::mem::take(&mut self.flow);
            let marked = self.mark(node, 0, edges, width, &mut content);
            (self.floats, self.flow) = (floats, flow);
            marked?;
        }
        Ok(content)
    }

    fn lines_alone(
        &mut self,
        container: usize,
        nodes: &[usize],
        width: f64,
    ) -> Result<Content, PaintError> {
        let floats = std::mem::take(&mut self.floats);
        let flow = std::mem::take(&mut self.flow);
        let before = Some((0.0, 0.0));
        let found = self.lines(
            container,
            nodes,
            &[],
            (width, None),
            (0.0, 0.0),
            before,
            true,
        );
        (self.floats, self.flow) = (floats, flow);
        let mut found = found?;
        found.height += found.notes.below.max(0.0);
        Ok(found)
    }

    /// Lays out an item in the place that was found for it, from the inside of the box around it.
    fn item(
        &mut self,
        container: usize,
        item: &Item,
        around: f64,
    ) -> Result<(Fragment, Option<Baseline>, Vec<Free>), PaintError> {
        let found = &item.found;
        let rect = Rect {
            x: found.location.x.into(),
            y: found.location.y.into(),
            width: found.size.width.into(),
            height: found.size.height.into(),
        };
        let node = match &item.what {
            What::Box(node) => *node,
            What::Lines(nodes) => {
                let content = self.lines_alone(container, nodes, rect.width)?;
                let mut pieces = content.floats;
                pieces.extend(content.pieces);
                let fragment = Fragment {
                    node: None,
                    style: self.plain(container),
                    rect,
                    look: Look::default(),
                    pieces,
                };
                return Ok((fragment, content.first, content.free));
            }
        };
        let style = self.style(node);
        let mut edges = Edges::of(&style, around);
        let sides = [
            style.padding_top,
            style.padding_right,
            style.padding_bottom,
            style.padding_left,
        ];
        if sides.into_iter().any(Length::has_part) {
            // In a grid they are a part of its area.
            let sides = &found.padding;
            edges.padding = [sides.top, sides.right, sides.bottom, sides.left].map(f64::from);
        }
        let mut width = (rect.width - edges.wide()).max(0.0);
        let height = (rect.height - edges.high()).max(0.0);
        let mut content = match self.is_replaced(node) {
            true => {
                if self.book.flows
                    && style.height.is_none()
                    && rect.height >= self.view.1 - TINY
                    && let Some(ratio) = self.natural_along(node)?.2
                {
                    // It was made less high to fit on a page.
                    width = width.min(height * ratio);
                }
                self.picture(node, (width, height), &edges)?
            }
            false => {
                let has_boxes = style.display.has_boxes() || is_table(style.display);
                let own: Auto2 = (item.is_known || has_boxes).then_some(height);
                self.inside(node, width, own, &edges)?
            }
        };
        let free = std::mem::take(&mut content.free);
        let mut fragment = Fragment {
            node: Some(node),
            style,
            rect,
            look: Look::default(),
            pieces: content.pieces,
        };
        let free = self.settle(&mut fragment, &edges, free)?;
        Ok((fragment, content.first, free))
    }

    /// The look of a box that no element is for.
    fn plain(&self, container: usize) -> Rc<Style> {
        Rc::new(Style {
            writing_mode: self.style(container).writing_mode,
            ..Style::default()
        })
    }

    /// Puts boxes that are next to each other in a row like that of a table, so that a page can end after it.
    fn in_rows(&self, container: &Style, all: Vec<Fragment>) -> Vec<Piece> {
        let mut rows: Vec<(f64, f64, Vec<Fragment>)> = Vec::new();
        for one in all {
            let mut row = (one.rect.y, one.rect.y + one.rect.height, Vec::new());
            // Those before it stay below it.
            for (top, bottom, others) in std::mem::take(&mut rows) {
                if top < row.1 - TINY && bottom > row.0 + TINY {
                    row = (row.0.min(top), row.1.max(bottom), row.2);
                    row.2.extend(others);
                } else {
                    rows.push((top, bottom, others));
                }
            }
            row.2.push(one);
            rows.push(row);
        }
        rows.sort_by(|one, other| one.0.total_cmp(&other.0));
        let style = Rc::new(Style {
            writing_mode: container.writing_mode,
            display: Display::Row,
            ..Style::default()
        });
        let row = |(top, bottom, mut boxes): (f64, f64, Vec<Fragment>)| {
            if boxes.len() == 1 {
                return boxes.pop().map(Piece::Block);
            }
            for one in &mut boxes {
                one.rect.y -= top;
            }
            let left = boxes.iter().map(|one| one.rect.x);
            let left = left.fold(f64::INFINITY, f64::min);
            let right = boxes.iter().map(|one| one.rect.x + one.rect.width);
            let right = right.fold(left, f64::max);
            for one in &mut boxes {
                one.rect.x -= left;
            }
            Some(Piece::Block(Fragment {
                node: None,
                style: Rc::clone(&style),
                rect: Rect {
                    x: left,
                    y: top,
                    width: right - left,
                    height: bottom - top,
                },
                look: Look::default(),
                pieces: boxes.into_iter().map(Piece::Block).collect(),
            }))
        };
        rows.into_iter().filter_map(row).collect()
    }
}

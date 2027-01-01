//! The nodes with their links.

use std::collections::HashMap;
use std::time::Duration;

use eframe::egui::emath::{GuiRounding, TSTransform};
use eframe::egui::{
    Color32, CornerRadius, Frame, Id, Label, LayerId, Margin, Order, Painter, Pos2, Rect, Response,
    RichText, ScrollArea, Sense, Shape, Stroke, StrokeKind, Style, Ui, Vec2, vec2,
};
use egui_scale::EguiScale;
use egui_snarl::ui::{
    AnyPins, BackgroundPattern, PinInfo, SnarlPin, SnarlStyle, SnarlViewer, SnarlWidget, WireStyle,
};
use egui_snarl::{InPin, InPinId, NodeId, OutPin, OutPinId};
use nmanga_orchestra::{Gives, Group, Kind, NODES, NodeType, Takes};
use serde_json::Value;

use super::document::{Graph, Node, add, connect, on_one_line};
use super::run::Status;
use super::wires::{BEND, Dot, Wires};
use crate::look::{self, Palette, palette};
use crate::parts::{Level, level_color};

/// The mistakes of each node, by its name.
pub type ByNode = HashMap<String, Vec<String>>;

/// Moves the view so that all nodes are in it.
#[derive(Clone, Copy, Default, PartialEq)]
pub enum Fit {
    #[default]
    No,
    /// After so many more frames, as a node only has its size once it was drawn.
    In(u8),
    /// This is where the nodes are.
    To(Rect),
}

const ZOOM: [f32; 2] = [0.2, 3.0];

/// How the graph is shown.
///
/// egui stretches what is drawn at another size, and text gets blurred by that. So the nodes and the
/// places between them are drawn `size` times as large, which follows the zoom once that rests.
pub struct View {
    size: f32,
    /// From the graph to the window.
    to_window: TSTransform,
    /// When that has changed.
    since: f64,
    /// `size` or the place is new, so what the graph remembers of it is wrong.
    is_new: bool,
    pub wires: Wires,
}

impl Default for View {
    fn default() -> Self {
        Self {
            size: 1.0,
            to_window: TSTransform::IDENTITY,
            since: 0.0,
            is_new: false,
            wires: Wires::default(),
        }
    }
}

/// From the corner of a node to the pointer that drops it.
const GRIP: Vec2 = vec2(40.0, 16.0);

/// How many seconds a zoom has to rest.
const REST: f64 = 0.12;

fn ids(graph: &Graph) -> Vec<NodeId> {
    graph.nodes_pos_ids().map(|(id, ..)| id).collect()
}

impl View {
    #[cfg(test)]
    pub fn zoom_to(&mut self, zoom: f32) {
        (self.to_window.scaling, self.since) = (zoom, -1.0);
    }

    /// Where a node goes that is dropped here in the window, so that the pointer is on its title.
    pub fn place_at(&self, pointer: Pos2) -> Pos2 {
        self.to_window.inverse() * pointer - GRIP
    }

    /// Belongs before the graph is drawn.
    fn sharpen(&mut self, ui: &Ui) {
        let zoom = self.to_window.scaling;
        let place = self.to_window.translation;
        // Text between two pixels is blurred too.
        let pixels = ui.pixels_per_point();
        let on_pixel = (place * pixels).round() / pixels;
        let is_sharp = (zoom / self.size - 1.0).abs() < 1e-3;
        if is_sharp && (place - on_pixel).length() < 1e-3 {
            return;
        }
        let rests = ui.input(|input| input.time) - self.since;
        if rests < REST {
            let left = Duration::from_secs_f64(REST - rests);
            return ui.ctx().request_repaint_after(left);
        }
        (self.size, self.to_window.translation) = (zoom, on_pixel);
        self.is_new = true;
        // The nodes only have their new size once they were drawn.
        ui.ctx().request_discard("another zoom");
    }

    /// Draws the graph. The nodes only have their enlarged places meanwhile.
    pub fn show(graph: &mut Graph, viewer: &mut Viewer, id: Id, ui: &mut Ui) -> Response {
        viewer.view.sharpen(ui);
        let size = viewer.view.size;
        let mut places = HashMap::new();
        for id in ids(graph) {
            if let Some(node) = graph.get_node_info_mut(id) {
                let before = node.pos;
                node.pos = (before.to_vec2() * size).to_pos2();
                places.insert(id, (before, node.pos));
            }
        }
        let layer = LayerId::new(ui.layer_id().order, id);
        let takes_off = viewer.view.wires.follow(graph, ui, viewer.canvas);
        let modifiers = ui.input(|input| input.modifiers);
        ui.input_mut(|input| input.modifiers.command |= takes_off);
        let shown = ui.scope(|ui| {
            let mut style = style(ui, viewer.palette);
            ui.style_mut().scale(size);
            // The second row of pins comes after this, and has to be on the grid of egui.
            let gap = &mut ui.spacing_mut().item_spacing;
            *gap = gap.round_ui();
            style.scale(size);
            (style.min_scale, style.max_scale) = (Some(ZOOM[0] / size), Some(ZOOM[1] / size));
            SnarlWidget::new()
                .id(id)
                .style(style)
                .show(graph, viewer, ui)
        });
        ui.input_mut(|input| input.modifiers = modifiers);
        let (canvas, palette) = (viewer.canvas, viewer.palette);
        viewer.view.wires.show(graph, ui, canvas, layer, palette);
        for id in ids(graph) {
            if let Some(node) = graph.get_node_info_mut(id) {
                node.pos = match places.get(&id) {
                    // Back to what it was exactly, or it would count as moved.
                    Some((before, enlarged)) if *enlarged == node.pos => *before,
                    _ => (node.pos.to_vec2() / size).to_pos2(),
                };
            }
        }
        *viewer.middle = (viewer.middle.to_vec2() / size).to_pos2();
        viewer.around = viewer.around / size;
        shown.inner
    }
}

/// Draws the title of a node that is dragged here.
pub fn draw_dragged(ui: &Ui, title: &str, pointer: Pos2, can_drop: bool) {
    let palette = look::palette(ui);
    let layer = LayerId::new(Order::Tooltip, Id::unique("dragged node"));
    let painter = ui.ctx().layer_painter(layer);
    let color = ui.visuals().strong_text_color();
    let text = painter.layout_no_wrap(title.to_owned(), look::bold_font(14.0), color);
    let rect = Rect::from_min_size(pointer - GRIP, text.size() + vec2(20.0, 14.0));
    let line = if can_drop {
        palette.accent
    } else {
        palette.weak
    };
    let fill = ui.visuals().widgets.inactive.bg_fill;
    let stroke = Stroke::new(LINE, line);
    painter.rect(rect, 3.0, fill, stroke, StrokeKind::Inside);
    painter.galley(rect.min + vec2(10.0, 7.0), text, color);
}

/// Of the lines in a node.
const LONGEST: usize = 26;
/// A node shows no more of its parameters.
const FEW: usize = 4;
const BAR: Vec2 = vec2(110.0, 4.0);
const LINE: f32 = 1.5;
/// Between two frames of something that moves.
const SMOOTH: Duration = Duration::from_millis(33);

fn style(ui: &Ui, palette: &Palette) -> SnarlStyle {
    let visuals = ui.visuals();
    let faint = match visuals.dark_mode {
        true => visuals.panel_fill,
        false => visuals.widgets.inactive.bg_fill,
    };
    let node = Frame::new()
        .fill(visuals.panel_fill)
        .stroke(Stroke::new(LINE, visuals.window_stroke.color))
        .corner_radius(3)
        .inner_margin(Margin::symmetric(10, 7));
    let header = Frame::new()
        .fill(visuals.widgets.inactive.bg_fill)
        .corner_radius(CornerRadius {
            nw: 3,
            ne: 3,
            ..CornerRadius::ZERO
        })
        .inner_margin(Margin::symmetric(10, 7));
    SnarlStyle {
        node_frame: Some(node),
        header_frame: Some(header),
        collapsible: Some(false),
        // "Show all" does it.
        centering: Some(false),
        bg_frame: Some(Frame::new().fill(palette.canvas)),
        bg_pattern: Some(BackgroundPattern::grid(vec2(32.0, 32.0), 0.0)),
        bg_pattern_stroke: Some(Stroke::new(1.0, faint)),
        header_drag_space: Some(Vec2::ZERO),
        pin_size: Some(11.0),
        pin_stroke: Some(Stroke::NONE),
        wire_width: Some(2.0),
        wire_style: Some(WireStyle::Bezier3),
        wire_smoothness: Some(0.05),
        wire_frame_size: Some(BEND),
        upscale_wire_frame: Some(true),
        downscale_wire_frame: Some(false),
        ..SnarlStyle::new()
    }
}

pub struct Viewer<'a> {
    pub palette: &'static Palette,
    /// The part of the window for the nodes.
    pub canvas: Rect,
    /// The layer of that part, below the one of the graph.
    pub layer: LayerId,
    /// The middle of what is shown.
    pub middle: &'a mut Pos2,
    pub selected: Option<NodeId>,
    pub mistakes: &'a ByNode,
    pub statuses: &'a HashMap<String, Status>,
    pub fit: &'a mut Fit,
    pub view: &'a mut View,
    /// In seconds.
    pub now: f64,
    /// Around the nodes that were drawn.
    pub around: Rect,
    /// The node that the pointer was just pressed on.
    pub pressed: Option<NodeId>,
}

impl Viewer<'_> {
    /// A dotted line that moves around the node while it works.
    fn mark_work(&self, ui: &Ui, node: NodeId, rect: Rect, is_working: bool) {
        // Between two pages it often has none for a moment.
        let id = Id::unique(("work", node));
        if ui.ctx().animate_bool_with_time(id, is_working, 0.4) == 0.0 {
            return;
        }
        let size = self.view.size;
        let rect = rect.expand(5.0 * size);
        let around = [
            rect.left_top(),
            rect.right_top(),
            rect.right_bottom(),
            rect.left_bottom(),
            rect.left_top(),
        ];
        let (dash, gap) = (7.0 * size, 6.0 * size);
        let moved = (self.now * 2.5).fract() as f32 * (dash + gap);
        let stroke = Stroke::new(2.5 * size, self.palette.accent);
        let line = Shape::dashed_line_with_offset(&around, stroke, &[dash], &[gap], moved);
        ui.painter().extend(line);
        ui.ctx().request_repaint_after(SMOOTH);
    }
}

fn color(palette: &Palette, kind: Option<Kind>) -> Color32 {
    match kind {
        Some(Kind::Files) => palette.warning,
        Some(Kind::Images) => palette.accent,
        None => palette.weak,
    }
}

/// What leaves a node, or `None` if nothing is connected that would tell.
fn gives(graph: &Graph, node: NodeId, hops: usize) -> Option<Kind> {
    match graph[node].kind.gives {
        Gives::Nothing => None,
        Gives::Kind(kind) => Some(kind),
        // There may be a circle.
        Gives::Same if hops == 0 => None,
        Gives::Same => {
            let pin = graph.in_pin(InPinId { node, input: 0 });
            let mut before = pin.remotes.iter();
            before.find_map(|from| gives(graph, from.node, hops - 1))
        }
    }
}

const HOPS: usize = 32;

/// `Quality: 95`, short enough for a node. Of a path only the end is shown.
fn short(name: &str, value: &Value) -> String {
    let value = match value {
        Value::String(text) => {
            let end = text.trim_end_matches(['/', '\\']);
            end.rsplit(['/', '\\']).next().unwrap_or(end).to_owned()
        }
        other => on_one_line(other),
    };
    let text = format!("{}: {value}", label(name));
    match text.char_indices().nth(LONGEST) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text,
    }
}

/// What the window calls a parameter: `Max DPI` for `max_dpi`.
pub fn label(name: &str) -> String {
    let words = name.split('_').map(|word| match word {
        "dpi" | "gpu" | "tta" | "vram" => word.to_uppercase(),
        "h" => "height".to_owned(),
        "w" => "width".to_owned(),
        "pct" => "percent".to_owned(),
        word => word.to_owned(),
    });
    let text = words.collect::<Vec<_>>().join(" ");
    let mut letters = text.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => text,
    }
}

/// `part` is from 0 to 1.
pub fn bar(ui: &mut Ui, size: Vec2, part: f32) {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let fill = ui.visuals().widgets.inactive.bg_fill;
    ui.painter().rect_filled(rect, 0.0, fill);
    let done = rect.with_max_x(rect.left() + rect.width() * part.clamp(0.0, 1.0));
    ui.painter().rect_filled(done, 0.0, palette(ui).accent);
}

/// Shows the node types that fit, below the names of their groups.
pub fn by_group(
    ui: &mut Ui,
    fits: impl Fn(&NodeType) -> bool,
    mut show: impl FnMut(&mut Ui, &'static NodeType),
) {
    for group in Group::ALL {
        let kinds = NODES.iter().filter(|kind| kind.group == group);
        let mut kinds = kinds.filter(|kind| fits(kind)).peekable();
        if kinds.peek().is_some() {
            ui.label(RichText::new(group.title()).small().weak());
        }
        kinds.for_each(|kind| show(ui, kind));
    }
}

/// The node types to choose from in a menu.
fn choose(ui: &mut Ui, fits: impl Fn(&NodeType) -> bool) -> Option<&'static NodeType> {
    let mut chosen = None;
    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        by_group(ui, fits, |ui, kind| {
            if ui.button(kind.title).on_hover_text(kind.help).clicked() {
                chosen = Some(kind);
                ui.close();
            }
        });
    });
    chosen
}

impl SnarlViewer<Node> for Viewer<'_> {
    fn title(&mut self, node: &Node) -> String {
        node.name.clone()
    }

    fn node_frame(
        &mut self,
        frame: Frame,
        node: NodeId,
        _: &[InPin],
        _: &[OutPin],
        graph: &Graph,
    ) -> Frame {
        let color = if self.selected == Some(node) || self.view.wires.target == Some(node) {
            self.palette.accent
        } else if self.mistakes.contains_key(&graph[node].name) {
            self.palette.error
        } else {
            return frame;
        };
        frame.stroke(Stroke::new(LINE, color))
    }

    fn show_header(
        &mut self,
        node: NodeId,
        _: &[InPin],
        _: &[OutPin],
        ui: &mut Ui,
        graph: &mut Graph,
    ) {
        let node = &graph[node];
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = self.view.size.round_ui();
            let title = Label::new(look::bold(node.kind.title)).extend();
            ui.add(title.sense(Sense::hover()))
                .on_hover_text(node.kind.help);
            // The messages have it, so it may only be left out if it says the same.
            if node.name != node.kind.name {
                let name = RichText::new(&node.name).small().weak();
                ui.add(Label::new(name).extend());
            }
        });
    }

    fn inputs(&mut self, node: &Node) -> usize {
        usize::from(node.kind.takes != Takes::Nothing)
    }

    fn show_input(
        &mut self,
        pin: &InPin,
        ui: &mut Ui,
        graph: &mut Graph,
    ) -> impl SnarlPin + 'static {
        let kind = match graph[pin.id.node].kind.takes {
            Takes::One(kind) => kind,
            _ => None,
        };
        ui.weak(kind.map_or("pages", Kind::name));
        let info = PinInfo::circle().with_fill(color(self.palette, kind));
        self.view.wires.pin(info, Dot::In(pin.id))
    }

    fn outputs(&mut self, node: &Node) -> usize {
        match node.kind.gives {
            Gives::Nothing => 0,
            _ => node.kind.outputs.len().max(1),
        }
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut Ui,
        graph: &mut Graph,
    ) -> impl SnarlPin + 'static {
        let kind = gives(graph, pin.id.node, HOPS);
        let name = graph[pin.id.node].kind.outputs.get(pin.id.output);
        ui.weak(name.copied().unwrap_or(kind.map_or("pages", Kind::name)));
        let info = PinInfo::circle().with_fill(color(self.palette, kind));
        self.view.wires.pin(info, Dot::Out(pin.id))
    }

    fn has_footer(&mut self, node: &Node) -> bool {
        !node.params.is_empty() || self.statuses.contains_key(&node.name)
    }

    fn show_footer(
        &mut self,
        node: NodeId,
        _: &[InPin],
        _: &[OutPin],
        ui: &mut Ui,
        graph: &mut Graph,
    ) {
        let node = &graph[node];
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = (3.0 * self.view.size).round_ui();
            for (name, value) in node.params.iter().take(FEW) {
                let text = RichText::new(short(name, value)).small().weak();
                ui.add(Label::new(text).extend());
            }
            if node.params.len() > FEW {
                let more = format!("and {} more", node.params.len() - FEW);
                ui.add(Label::new(RichText::new(more).small().weak()).extend());
            }
            let Some(status) = self.statuses.get(&node.name) else {
                return;
            };
            let color = match status.level {
                Level::Info => ui.visuals().text_color(),
                level => level_color(ui, level),
            };
            ui.add(Label::new(RichText::new(&status.text).small().color(color)).extend());
            if !status.speed.is_empty() {
                ui.add(Label::new(RichText::new(&status.speed).small().weak()).extend());
            }
            if let Some(part) = status.part {
                bar(ui, (BAR * self.view.size).round_ui(), part);
            }
        });
    }

    fn final_node_rect(&mut self, node: NodeId, rect: Rect, ui: &mut Ui, graph: &mut Graph) {
        self.around = self.around.union(rect);
        self.view.wires.place_node(node, rect);
        let status = self.statuses.get(&graph[node].name);
        self.mark_work(
            ui,
            node,
            rect,
            status.is_some_and(|status| status.is_working),
        );
        // The last one that is drawn is on top.
        let (is_pressed, at) =
            ui.input(|input| (input.pointer.any_pressed(), input.pointer.interact_pos()));
        let Some(at) = at.filter(|at| is_pressed && self.canvas.contains(*at)) else {
            return;
        };
        // egui does not know the layer of the graph when it looks for the one below the pointer, so
        // `rect_contains_pointer` is always false here.
        let is_covered = ui.layer_id_at(at).is_some_and(|layer| layer != self.layer);
        let shown = ui
            .layer_transform_to_global(ui.layer_id())
            .unwrap_or_default();
        if !is_covered && (shown * rect).contains(at) {
            self.pressed = Some(node);
        }
    }

    fn has_node_menu(&mut self, _: &Node) -> bool {
        true
    }

    fn show_node_menu(
        &mut self,
        node: NodeId,
        _: &[InPin],
        _: &[OutPin],
        ui: &mut Ui,
        graph: &mut Graph,
    ) {
        if ui.button("Remove").clicked() {
            graph.remove_node(node);
            ui.close();
        }
    }

    fn has_graph_menu(&mut self, _: Pos2, _: &mut Graph) -> bool {
        !self.view.wires.has_pointer()
    }

    fn show_graph_menu(&mut self, at: Pos2, ui: &mut Ui, graph: &mut Graph) {
        if let Some(kind) = choose(ui, |_| true) {
            self.pressed = Some(add(graph, kind, at));
        }
    }

    fn has_dropped_wire_menu(&mut self, _: AnyPins, _: &mut Graph) -> bool {
        !self.view.wires.is_taken_off()
    }

    fn show_dropped_wire_menu(&mut self, at: Pos2, ui: &mut Ui, pins: AnyPins, graph: &mut Graph) {
        let chosen = choose(ui, |kind| match pins {
            AnyPins::Out(_) => kind.takes != Takes::Nothing,
            AnyPins::In(_) => kind.gives != Gives::Nothing,
        });
        let Some(kind) = chosen else { return };
        let node = add(graph, kind, at);
        self.pressed = Some(node);
        match pins {
            AnyPins::Out(pins) => {
                for &from in pins {
                    connect(graph, from, InPinId { node, input: 0 });
                }
            }
            AnyPins::In(pins) => {
                for &to in pins {
                    connect(graph, OutPinId { node, output: 0 }, to);
                }
            }
        }
    }

    fn connect(&mut self, from: &OutPin, to: &InPin, graph: &mut Graph) {
        connect(graph, from.id, to.id);
    }

    fn draw_background(
        &mut self,
        background: Option<&BackgroundPattern>,
        viewport: &Rect,
        snarl_style: &SnarlStyle,
        style: &Style,
        painter: &Painter,
        _: &Graph,
    ) {
        *self.middle = viewport.center();
        if let Some(background) = background {
            background.draw(viewport, snarl_style, style, painter);
        }
        self.view.wires.start_drawing(painter);
    }

    fn current_transform(&mut self, to_global: &mut TSTransform, _: &mut Graph) {
        let size = self.view.size;
        if self.view.is_new {
            *to_global = self.view.to_window;
            to_global.scaling /= size;
            self.view.is_new = false;
        }
        if let Fit::To(nodes) = *self.fit {
            let around = nodes.expand(32.0);
            let scale = (self.canvas.size() / around.size()).min_elem();
            // Larger than normal helps nobody.
            let scale = scale.clamp(ZOOM[0], 1.0);
            let move_by = self.canvas.center() - around.center() * scale;
            *to_global = TSTransform::new(move_by, scale / size);
            *self.fit = Fit::No;
            // There is no need to wait here.
            self.view.since = 0.0;
        } else if (to_global.scaling * size / self.view.to_window.scaling - 1.0).abs() > 1e-4
            || (to_global.translation - self.view.to_window.translation).length() > 1e-3
        {
            self.view.since = self.now;
        }
        self.view.to_window = TSTransform::new(to_global.translation, to_global.scaling * size);
    }
}

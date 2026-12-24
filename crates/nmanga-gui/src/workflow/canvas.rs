//! The nodes with their links.

use std::collections::HashMap;

use eframe::egui::emath::TSTransform;
use eframe::egui::{
    Color32, CornerRadius, Frame, Label, LayerId, Margin, Painter, Pos2, Rect, RichText,
    ScrollArea, Sense, Stroke, Style, Ui, Vec2, vec2,
};
use egui_snarl::ui::{
    AnyPins, BackgroundPattern, PinInfo, SnarlPin, SnarlStyle, SnarlViewer, WireStyle,
};
use egui_snarl::{InPin, InPinId, NodeId, OutPin, OutPinId};
use nmanga_orchestra::{Gives, Kind, NODES, NodeType, Takes};
use serde_json::Value;

use super::document::{Graph, Node, add, connect, on_one_line};
use super::run::Status;
use crate::look::{self, Palette};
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

pub const ZOOM: [f32; 2] = [0.2, 1.5];
/// Of the lines in a node.
const LONGEST: usize = 26;
/// A node shows no more of its parameters.
const FEW: usize = 4;
const BAR: Vec2 = vec2(110.0, 4.0);
const LINE: f32 = 1.5;

pub fn style(ui: &Ui, palette: &Palette) -> SnarlStyle {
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
        min_scale: Some(ZOOM[0]),
        max_scale: Some(ZOOM[1]),
        pin_size: Some(11.0),
        pin_stroke: Some(Stroke::NONE),
        wire_width: Some(2.0),
        wire_style: Some(WireStyle::Bezier5),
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
    /// Around the nodes that were drawn.
    pub around: Rect,
    /// The node that the pointer was just pressed on.
    pub pressed: Option<NodeId>,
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

/// The node types to choose from in a menu.
fn choose(ui: &mut Ui, fits: impl Fn(&NodeType) -> bool) -> Option<&'static NodeType> {
    let mut chosen = None;
    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        for kind in NODES.iter().filter(|kind| fits(kind)) {
            if ui.button(kind.title).on_hover_text(kind.help).clicked() {
                chosen = Some(kind);
                ui.close();
            }
        }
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
        let color = if self.selected == Some(node) {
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
            ui.spacing_mut().item_spacing.y = 1.0;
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
        PinInfo::circle().with_fill(color(self.palette, kind))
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
        PinInfo::circle().with_fill(color(self.palette, kind))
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
            ui.spacing_mut().item_spacing.y = 3.0;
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
            if let Some(part) = status.part {
                let (rect, _) = ui.allocate_exact_size(BAR, Sense::hover());
                let fill = ui.visuals().widgets.inactive.bg_fill;
                ui.painter().rect_filled(rect, 0.0, fill);
                let done = rect.with_max_x(rect.left() + rect.width() * part.clamp(0.0, 1.0));
                ui.painter().rect_filled(done, 0.0, self.palette.accent);
            }
        });
    }

    fn final_node_rect(&mut self, node: NodeId, rect: Rect, ui: &mut Ui, _: &mut Graph) {
        self.around = self.around.union(rect);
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
        true
    }

    fn show_graph_menu(&mut self, at: Pos2, ui: &mut Ui, graph: &mut Graph) {
        if let Some(kind) = choose(ui, |_| true) {
            self.pressed = Some(add(graph, kind, at));
        }
    }

    fn has_dropped_wire_menu(&mut self, _: AnyPins, _: &mut Graph) -> bool {
        true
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
    }

    fn current_transform(&mut self, to_global: &mut TSTransform, _: &mut Graph) {
        if let Fit::To(nodes) = *self.fit {
            let around = nodes.expand(32.0);
            let scale = (self.canvas.size() / around.size()).min_elem();
            // Larger than normal helps nobody.
            let scale = scale.clamp(ZOOM[0], 1.0);
            let move_by = self.canvas.center() - around.center() * scale;
            *to_global = TSTransform::new(move_by, scale);
            *self.fit = Fit::No;
        }
    }
}

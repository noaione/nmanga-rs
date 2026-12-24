//! The view for the workflows of `orchestra`.
//!
//! shortcut: a stub to look at, with a graph that cannot be opened, saved or run. The parameters of
//! nodes, the checks and the runner come with the real one.

use eframe::egui::{
    Button, CentralPanel, Color32, CornerRadius, Frame, Label, Margin, Painter, Panel, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, Style, Ui, Vec2, pos2, vec2,
};
use egui_snarl::ui::{
    BackgroundPattern, PinInfo, SnarlPin, SnarlStyle, SnarlViewer, SnarlWidget, WireStyle,
};
use egui_snarl::{InPin, InPinId, NodeId, OutPin, OutPinId, Snarl};
use nmanga_orchestra::{Gives, Kind, NODES, NodeType, Takes};

use crate::look::{self, Palette, palette};

type Graph = Snarl<&'static NodeType>;

pub struct WorkflowView {
    graph: Graph,
    /// The middle of what is shown, where new nodes go.
    middle: Pos2,
}

impl Default for WorkflowView {
    fn default() -> Self {
        Self {
            graph: example(),
            middle: Pos2::ZERO,
        }
    }
}

/// `clean a folder` of `docs/orchestra.md`, without `infer` and `optimize`.
fn example() -> Graph {
    let mut graph = Graph::new();
    let mut add = |name: &str, x: f32, y: f32, from: &[(NodeId, usize)]| {
        let kind = NODES.iter().find(|kind| kind.name == name);
        let kind = kind.expect("the example has nodes that exist");
        let node = graph.insert_node(pos2(x, y), kind);
        for &(node_before, output) in from {
            let from = OutPinId {
                node: node_before,
                output,
            };
            graph.connect(from, InPinId { node, input: 0 });
        }
        node
    };
    let load = add("load_folder", 0.0, 60.0, &[]);
    let detect = add("detect_color", 145.0, 60.0, &[(load, 0)]);
    let jpeg = add("encode_jpeg", 308.0, 0.0, &[(detect, 0)]);
    let level = add("autolevel", 308.0, 130.0, &[(detect, 1)]);
    let png = add("encode_png", 490.0, 130.0, &[(level, 0)]);
    let join = add("join", 655.0, 60.0, &[(jpeg, 0), (png, 0)]);
    add("save_folder", 795.0, 60.0, &[(join, 0)]);
    graph
}

impl WorkflowView {
    pub fn show(&mut self, ui: &mut Ui) {
        let palette = palette(ui);
        let frame = Frame::new().fill(ui.visuals().panel_fill);
        Panel::top("workflow")
            .frame(frame.inner_margin(Margin::symmetric(16, 12)))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    for name in ["New", "Open workflow…", "Save"] {
                        ui.add_enabled(false, Button::new(name));
                    }
                    ui.add_space(6.0);
                    ui.label(look::bold("clean a folder"));
                    ui.weak("an example, this tab only shows how it will look");
                });
            });
        Panel::right("nodes")
            .resizable(true)
            .default_size(320.0)
            .size_range(260.0..=520.0)
            .frame(frame.inner_margin(Margin::same(16)))
            .show(ui, |ui| {
                Panel::bottom("workflow run")
                    .frame(Frame::new().inner_margin(Margin {
                        top: 14,
                        ..Margin::ZERO
                    }))
                    .show(ui, |ui| {
                        let size = vec2(ui.available_width(), 36.0);
                        look::primary(ui, false, size, "Run");
                    });
                self.list(ui);
            });
        CentralPanel::default()
            .frame(Frame::new().fill(palette.canvas))
            .show(ui, |ui| {
                let mut viewer = Viewer {
                    palette,
                    middle: &mut self.middle,
                };
                SnarlWidget::new()
                    .id_salt("workflow")
                    .style(style(ui, palette))
                    .show(&mut self.graph, &mut viewer, ui);
            });
    }

    /// Every node type. A click adds one.
    fn list(&mut self, ui: &mut Ui) {
        ui.heading("Nodes");
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for kind in NODES {
                let row = Button::new((
                    look::bold(kind.name),
                    RichText::new("+").color(palette(ui).accent),
                ));
                if ui.add(row).on_hover_text("Add this node").clicked() {
                    // Not right on top of the one before.
                    let step = (self.graph.nodes().count() % 8) as f32 * 24.0;
                    self.graph
                        .insert_node(self.middle + Vec2::splat(step), kind);
                }
                ui.add(Label::new(RichText::new(kind.help).small().weak()).wrap());
                ui.add_space(8.0);
            }
        });
    }
}

fn style(ui: &Ui, palette: &Palette) -> SnarlStyle {
    let visuals = ui.visuals();
    let line = visuals.window_stroke;
    let faint = match visuals.dark_mode {
        true => visuals.panel_fill,
        false => visuals.widgets.inactive.bg_fill,
    };
    let node = Frame::new()
        .fill(visuals.panel_fill)
        .stroke(line)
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
        bg_frame: Some(Frame::new().fill(palette.canvas)),
        bg_pattern: Some(BackgroundPattern::grid(vec2(32.0, 32.0), 0.0)),
        bg_pattern_stroke: Some(Stroke::new(1.0, faint)),
        header_drag_space: Some(Vec2::ZERO),
        pin_size: Some(11.0),
        pin_stroke: Some(Stroke::NONE),
        wire_width: Some(2.0),
        wire_style: Some(WireStyle::Bezier5),
        ..SnarlStyle::new()
    }
}

struct Viewer<'a> {
    palette: &'static Palette,
    middle: &'a mut Pos2,
}

impl Viewer<'_> {
    fn color(&self, kind: Option<Kind>) -> Color32 {
        match kind {
            Some(Kind::Files) => self.palette.warning,
            Some(Kind::Images) => self.palette.accent,
            None => self.palette.weak,
        }
    }
}

/// What leaves a node, or `None` if nothing is connected that would tell.
fn gives(graph: &Graph, node: NodeId, hops: usize) -> Option<Kind> {
    match graph[node].gives {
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

impl SnarlViewer<&'static NodeType> for Viewer<'_> {
    fn title(&mut self, node: &&'static NodeType) -> String {
        node.name.to_owned()
    }

    fn show_header(
        &mut self,
        node: NodeId,
        _: &[InPin],
        _: &[OutPin],
        ui: &mut Ui,
        graph: &mut Graph,
    ) {
        ui.add(Label::new(look::bold(graph[node].name)).sense(Sense::hover()))
            .on_hover_text(graph[node].help);
    }

    fn inputs(&mut self, node: &&'static NodeType) -> usize {
        usize::from(node.takes != Takes::Nothing)
    }

    fn show_input(
        &mut self,
        pin: &InPin,
        ui: &mut Ui,
        graph: &mut Graph,
    ) -> impl SnarlPin + 'static {
        let kind = match graph[pin.id.node].takes {
            Takes::One(kind) => kind,
            _ => None,
        };
        ui.weak(kind.map_or("pages", Kind::name));
        PinInfo::circle().with_fill(self.color(kind))
    }

    fn outputs(&mut self, node: &&'static NodeType) -> usize {
        match node.gives {
            Gives::Nothing => 0,
            _ => node.outputs.len().max(1),
        }
    }

    fn show_output(
        &mut self,
        pin: &OutPin,
        ui: &mut Ui,
        graph: &mut Graph,
    ) -> impl SnarlPin + 'static {
        let kind = gives(graph, pin.id.node, HOPS);
        let name = graph[pin.id.node].outputs.get(pin.id.output);
        ui.weak(name.copied().unwrap_or(kind.map_or("pages", Kind::name)));
        PinInfo::circle().with_fill(self.color(kind))
    }

    fn has_node_menu(&mut self, _: &&'static NodeType) -> bool {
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

    fn connect(&mut self, from: &OutPin, to: &InPin, graph: &mut Graph) {
        if graph[to.id.node].takes != Takes::Many {
            graph.drop_inputs(to.id);
        }
        graph.connect(from.id, to.id);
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
}

//! The links between the nodes, and what the pointer does with them.
//!
//! egui-snarl draws them, and connects one that is dropped right on a dot. It only finds a link under the
//! very pixel of the pointer, and does not show how to remove one, so that is done here.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use eframe::egui::emath::TSTransform;
use eframe::egui::epaint::CubicBezierShape;
use eframe::egui::layers::ShapeIdx;
use eframe::egui::{
    Area, Button, Color32, CursorIcon, Id, LayerId, Order, Painter, Popup, Pos2, Rect, Role, Shape,
    Stroke, Style, Ui, Vec2, WidgetInfo, vec2,
};
use egui_snarl::ui::{PinInfo, PinWireInfo, SnarlPin, SnarlStyle};
use egui_snarl::{InPinId, NodeId, OutPinId};
use nmanga_orchestra::{Gives, Takes};

use super::document::{Graph, connect};
use crate::look::Palette;

/// How far a link leaves a dot straight, at least.
pub const BEND: f32 = 40.0;
/// How near to a link it can be taken.
const NEAR: f32 = 9.0;
/// How much larger the place is that takes the pointer than the dot in it.
const REACH: Vec2 = vec2(2.6, 1.9);
const CROSS: f32 = 22.0;

type Link = (OutPinId, InPinId);

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dot {
    Out(OutPinId),
    In(InPinId),
}

impl Dot {
    fn node(self) -> NodeId {
        match self {
            Self::Out(pin) => pin.node,
            Self::In(pin) => pin.node,
        }
    }
}

type Dots = Rc<RefCell<HashMap<Dot, Rect>>>;

/// A dot that can be hit next to it, and that remembers its place.
pub struct Pin {
    info: PinInfo,
    dot: Dot,
    dots: Dots,
}

impl SnarlPin for Pin {
    fn pin_rect(&self, x: f32, top: f32, bottom: f32, size: f32) -> Rect {
        Rect::from_center_size(Pos2::new(x, f32::midpoint(top, bottom)), REACH * size)
    }

    fn draw(self, snarl: &SnarlStyle, style: &Style, rect: Rect, painter: &Painter) -> PinWireInfo {
        self.dots.borrow_mut().insert(self.dot, rect);
        let rect = Rect::from_center_size(rect.center(), rect.size() / REACH);
        self.info.draw(snarl, style, rect, painter)
    }
}

/// A link that is dragged.
struct Pulled {
    from: Dot,
    /// Where it was connected. egui-snarl takes it off there once it is dragged.
    off: Option<OutPinId>,
}

#[derive(Default)]
pub struct Wires {
    dots: Dots,
    /// In the order they are drawn, so the last one is on top.
    nodes: Vec<(NodeId, Rect)>,
    /// From the graph to the window, as of the last frame like the places.
    to_window: TSTransform,
    pulled: Option<Pulled>,
    /// The node that would get the link that is dragged.
    pub target: Option<NodeId>,
    hovered: Option<Link>,
    pub selected: Option<Link>,
    /// Where the button is that removes a link.
    cross: Option<Rect>,
    /// Below the links and the nodes.
    below: Option<(Painter, ShapeIdx)>,
}

/// The input of `node`, or its output, that a link from this dot can go to.
fn link(graph: &Graph, from: Dot, node: NodeId) -> Option<Link> {
    let kind = graph.get_node(node)?.kind;
    match from {
        Dot::Out(out) => {
            let fits = out.node != node && kind.takes != Takes::Nothing;
            fits.then_some((out, InPinId { node, input: 0 }))
        }
        // With several outputs nobody knows which one is meant.
        Dot::In(to) => {
            let fits = to.node != node && kind.gives != Gives::Nothing && kind.outputs.len() <= 1;
            fits.then_some((OutPinId { node, output: 0 }, to))
        }
    }
}

impl Wires {
    pub fn pin(&self, info: PinInfo, dot: Dot) -> Pin {
        let dots = self.dots.clone();
        Pin { info, dot, dots }
    }

    pub fn place_node(&mut self, node: NodeId, rect: Rect) {
        self.nodes.push((node, rect));
    }

    pub fn start_drawing(&mut self, painter: &Painter) {
        self.below = Some((painter.clone(), painter.add(Shape::Noop)));
    }

    /// Whether this is about a link, and not about the background.
    pub fn has_pointer(&self) -> bool {
        self.hovered.is_some()
    }

    /// A link that was taken off a dot is gone if it is dropped on the background.
    pub fn is_taken_off(&self) -> bool {
        self.pulled
            .as_ref()
            .is_some_and(|pulled| pulled.off.is_some())
    }

    fn curve(&self, (from, to): Link) -> Option<CubicBezierShape> {
        let dots = self.dots.borrow();
        let place = |dot| Some(self.to_window * dots.get(&dot)?.center());
        let (from, to) = (place(Dot::Out(from))?, place(Dot::In(to))?);
        // As egui-snarl does it.
        let bend = (BEND * self.to_window.scaling).max(from.distance(to) / 6.0);
        let bend = vec2(bend, 0.0);
        let points = [from, from + bend, to - bend, to];
        let stroke = Stroke::NONE;
        Some(CubicBezierShape::from_points_stroke(
            points,
            false,
            Color32::TRANSPARENT,
            stroke,
        ))
    }

    #[cfg(test)]
    pub fn outputs(&self) -> Vec<(NodeId, Pos2)> {
        let dots = self.dots.borrow();
        let outputs = dots.iter().filter(|(dot, _)| matches!(dot, Dot::Out(_)));
        let place = |(dot, rect): (&Dot, &Rect)| (dot.node(), self.to_window * rect.center());
        outputs.map(place).collect()
    }

    #[cfg(test)]
    pub fn middle(&self, graph: &Graph) -> Pos2 {
        let link = graph.wires().next().unwrap();
        self.curve(link).unwrap().sample(0.4)
    }

    fn nearest(&self, graph: &Graph, at: Pos2) -> Option<Link> {
        let distance = |link| {
            let line = self.curve(link)?.flatten(None);
            let parts = line.array_windows().map(|&[start, end]| {
                let along = end - start;
                let part = (at - start).dot(along) / along.length_sq().max(f32::EPSILON);
                at.distance(start + along * part.clamp(0.0, 1.0))
            });
            parts.min_by(f32::total_cmp)
        };
        let links = graph
            .wires()
            .filter_map(|link| Some((link, distance(link)?)));
        let near = links.filter(|(_, distance)| *distance <= NEAR);
        near.min_by(|(_, one), (_, other)| one.total_cmp(other))
            .map(|(link, _)| link)
    }

    /// Belongs before the graph is drawn. Gives whether egui-snarl has to take the link off that is dragged,
    /// which it does if Ctrl or Command is held.
    pub fn follow(&mut self, graph: &mut Graph, ui: &Ui, canvas: Rect) -> bool {
        let (pointer, is_held, is_dragged) = ui.input(|input| {
            let pointer = &input.pointer;
            (
                pointer.clone(),
                input.modifiers.any(),
                pointer.is_decidedly_dragging(),
            )
        });
        if !pointer.any_down() && !pointer.any_released() {
            self.pulled = None;
        }
        let at = pointer.latest_pos().filter(|at| canvas.contains(*at));
        let on_cross = at.is_some_and(|at| self.cross.is_some_and(|cross| cross.contains(at)));
        // egui finds the layer of the panel there, and not the one of the graph.
        let is_covered = |at: &Pos2| {
            ui.ctx()
                .layer_id_at(*at)
                .is_some_and(|top| top != ui.layer_id())
        };
        let at = at.filter(|at| !is_covered(at));
        let at = at.filter(|_| !Popup::is_any_open(ui.ctx()));
        let inside = |rect: Rect| at.is_some_and(|at| (self.to_window * rect).contains(at));
        let over = self.nodes.iter().rev().find(|(_, rect)| inside(*rect));
        let over = over.map(|(node, _)| *node);
        let on_dot = self.dots.borrow().iter().find_map(|(dot, rect)| {
            // Another node can be on top of it.
            (inside(*rect) && over.is_none_or(|over| over == dot.node())).then_some(*dot)
        });

        if pointer.primary_pressed() && !is_held {
            self.pulled = on_dot.map(|from| Pulled { from, off: None });
        }
        // Its node can be removed meanwhile.
        let is_there = |pulled: &Pulled| graph.get_node(pulled.from.node()).is_some();
        self.pulled = self.pulled.take().filter(is_there);
        self.target = None;
        let mut takes_off = false;
        if let Some(pulled) = &mut self.pulled {
            // A node that takes several can get another one there.
            if let Dot::In(to) = pulled.from
                && graph[to.node].kind.takes != Takes::Many
                && let [from] = graph.in_pin(to).remotes[..]
            {
                (pulled.off, takes_off) = (Some(from), true);
            } else if let Some(from) = pulled.off {
                pulled.from = Dot::Out(from);
            }
            if is_dragged
                && let Some((from, to)) = over.and_then(|node| link(graph, pulled.from, node))
            {
                self.target = over;
                if pointer.primary_released() {
                    connect(graph, from, to);
                }
            }
        }

        if !on_cross {
            let is_free = over.is_none() && on_dot.is_none() && !is_dragged;
            self.hovered = at
                .filter(|_| is_free)
                .and_then(|at| self.nearest(graph, at));
            if self.hovered.is_some() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if pointer.any_pressed() {
                self.selected = self.hovered;
            }
            if pointer.secondary_clicked()
                && let Some((from, to)) = self.hovered.take()
            {
                graph.disconnect(from, to);
            }
        }
        let is_there = |link: &Link| graph.wires().any(|other| other == *link);
        self.selected = self.selected.filter(is_there);
        self.hovered = self.hovered.filter(is_there);

        self.dots.borrow_mut().clear();
        self.nodes.clear();
        takes_off
    }

    /// Marks the link that is hovered or selected, with a button that removes it.
    pub fn show(
        &mut self,
        graph: &mut Graph,
        ui: &Ui,
        canvas: Rect,
        layer: LayerId,
        palette: &Palette,
    ) {
        self.to_window = ui
            .ctx()
            .layer_transform_to_global(layer)
            .unwrap_or_default();
        self.cross = None;
        let marked = self.hovered.or(self.selected);
        let Some((curve, (from, to))) = marked.and_then(|link| Some((self.curve(link)?, link)))
        else {
            return;
        };
        if let Some((painter, place)) = self.below.take() {
            let mut line = curve.clone();
            line.points = line.points.map(|point| self.to_window.inverse() * point);
            let color = match self.selected == marked {
                true => palette.accent,
                false => palette.weak,
            };
            line.stroke =
                Stroke::new(7.0 / self.to_window.scaling, color.gamma_multiply(0.5)).into();
            painter.set(place, line);
        }
        // In the middle, or where that can be seen.
        let mut places = [0.5, 0.35, 0.65, 0.2, 0.8]
            .into_iter()
            .map(|part| curve.sample(part));
        let room = canvas.shrink(CROSS / 2.0);
        let Some(at) = places.find(|at| room.contains(*at)) else {
            return;
        };
        let cross = Rect::from_center_size(at, Vec2::splat(CROSS));
        let shown = Area::new(Id::unique("remove link"))
            .order(Order::Middle)
            .fixed_pos(cross.min)
            .constrain(false)
            .show(ui.ctx(), |ui| {
                ui.spacing_mut().button_padding = Vec2::ZERO;
                ui.spacing_mut().interact_size = Vec2::ZERO;
                let button = ui.add_sized(
                    cross.size(),
                    Button::new("×").stroke(Stroke::new(1.0, palette.weak)),
                );
                button.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Remove link"));
                button.on_hover_text("Remove link").clicked()
            });
        self.cross = Some(cross.expand(2.0));
        if shown.inner {
            graph.disconnect(from, to);
            (self.selected, self.hovered, self.cross) = (None, None, None);
        }
    }
}

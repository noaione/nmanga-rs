//! One page before and after the workflow, or one of its nodes.

use std::mem::take;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Mutex, PoisonError};
use std::thread;
use std::time::Duration;

use eframe::egui::emath::GuiRounding;
use eframe::egui::{
    Align2, Button, Color32, ColorImage, ComboBox, Context, CursorIcon, DragValue, Event, Frame,
    Label, Margin, MouseWheelSource, MouseWheelUnit, Panel, Pos2, Rect, Response, RichText, Role,
    Sense, Spinner, TextureHandle, TextureOptions, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use egui_snarl::NodeId;
use nmanga_core::cancel::CancelToken;
use nmanga_image::codec;
use nmanga_image::resize::{ResizeTarget, resize};
use nmanga_orchestra::{Observer, Options, Picture, Preview, Previewer, RunError};

use super::run::{Order, cache_dir, in_window};
use crate::crash::{GONE, caught};
use crate::look::{self, palette};
use crate::parts::{Level, say_in};

/// How long a workflow stays the same before a page is made with it, in seconds.
const REST: f64 = 0.3;
/// How near to the line it can be taken.
const NEAR: f32 = 12.0;
/// What the line is taken by, as far as it can be seen.
const HANDLE: Vec2 = vec2(8.0, 44.0);
/// The most pixels of the screen for each of the page.
const CLOSEST: f32 = 8.0;
/// What the buttons zoom by.
const STEP: f32 = 1.25;
/// From here on the pixels of the page are to be seen as squares.
const SHARP: f32 = 2.0;

/// What is to be seen.
#[derive(Clone, PartialEq)]
struct Ask {
    order: Order,
    /// The place among the volumes, if there are any.
    volume: usize,
    place: usize,
    /// Only what this node does.
    node: Option<String>,
    /// The pixels to fit the page into, or `None` for all of its own.
    room: Option<[u32; 2]>,
    /// The most pixels that a side can have.
    most: u32,
    is_sharp: bool,
}

/// The page on one side of the line.
struct Side<T> {
    picture: T,
    /// Of the page itself.
    size: (u32, u32),
    file_size: Option<u64>,
}

struct Seen<T> {
    pages: usize,
    name: String,
    output: Option<&'static str>,
    sides: [Side<T>; 2],
    warnings: Vec<String>,
}

type Answer = Result<Seen<ColorImage>, String>;

struct Worker {
    asks: Sender<(Ask, CancelToken)>,
    /// Also with the names of the volumes, which are known if only one of them cannot be shown.
    answers: Receiver<(Ask, Vec<String>, Answer)>,
}

/// Keeps what is wrong with a page.
#[derive(Default)]
struct Warnings(Mutex<Vec<String>>);

impl Observer for Warnings {
    fn warning(&self, text: &str) {
        let mut warnings = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        warnings.push(in_window(text));
    }
}

/// The last page that was made. Another node of it can be looked at without making it again.
struct Made {
    order: Order,
    volume: usize,
    place: usize,
    names: Vec<String>,
    preview: Preview,
    warnings: Vec<String>,
}

/// `None` if it was cancelled.
fn make(
    previewer: &mut Previewer,
    ask: &Ask,
    cancel: &CancelToken,
    volumes: &mut Vec<String>,
) -> Option<Result<Made, String>> {
    let workflow = match ask.order.clone().without_targets().load() {
        Ok(workflow) => workflow,
        Err(mistakes) => return Some(Err(mistakes.join("\n"))),
    };
    *volumes = workflow.volumes();
    let options = Options {
        threads: 1,
        force: false,
        cache_dir: cache_dir(),
        cancel: cancel.clone(),
    };
    let warnings = Warnings::default();
    let preview = match previewer.show(&workflow, ask.volume, ask.place, &options, &warnings) {
        Ok(preview) => preview,
        Err(RunError::Cancelled(_)) => return None,
        Err(error) => return Some(Err(in_window(&error.to_string()))),
    };
    Some(Ok(Made {
        order: ask.order.clone(),
        volume: ask.volume,
        place: ask.place,
        names: workflow.steps.into_iter().map(|step| step.name).collect(),
        preview,
        warnings: warnings
            .0
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner),
    }))
}

fn side(picture: &Picture, ask: &Ask) -> Result<Side<ColorImage>, String> {
    let failed = |error: codec::ImageError| format!("This page cannot be shown: {error}");
    let mut image = picture.image().map_err(failed)?;
    let size = image.size();
    let [width, height] = ask.room.unwrap_or([ask.most; 2]);
    let target = ResizeTarget::Fit { width, height };
    if target.size(size).0 < size.0 {
        image = resize(&image, target, "area").map_err(failed)?;
    }
    let (pixels, (width, height)) = codec::rgb8(&image).map_err(failed)?;
    Ok(Side {
        picture: ColorImage::from_rgb([width as usize, height as usize], &pixels),
        size,
        file_size: picture.file_size(),
    })
}

fn look_at(made: &Made, ask: &Ask) -> Answer {
    let shown = &made.preview.shown;
    let (Some(first), Some(last)) = (shown.first(), shown.last()) else {
        return Err("There are no pages to show".to_owned());
    };
    let (first, last) = match &ask.node {
        None => (first, last),
        Some(node) => {
            let found = shown.iter().find(|shown| made.names[shown.step] == *node);
            let found = found.ok_or("This page does not come to this node")?;
            (found, found)
        }
    };
    Ok(Seen {
        pages: made.preview.pages,
        name: last.name.display().to_string(),
        output: last.output.filter(|_| ask.node.is_some()),
        sides: [side(&first.before, ask)?, side(&last.after, ask)?],
        warnings: made.warnings.clone(),
    })
}

impl Worker {
    fn start(context: &Context) -> Self {
        let (asks, asked) = channel::<(Ask, CancelToken)>();
        let (answer, answers) = channel();
        let context = context.clone();
        thread::spawn(move || {
            let mut previewer = Previewer::default();
            let mut made: Option<Made> = None;
            let mut volumes = Vec::new();
            while let Ok(mut next) = asked.recv() {
                while let Ok(newer) = asked.try_recv() {
                    next = newer;
                }
                let (ask, cancel) = next;
                let is_same = |made: &Made| {
                    (made.volume, made.place) == (ask.volume, ask.place) && made.order == ask.order
                };
                let seen = caught(|| {
                    let new = match made.take().filter(is_same) {
                        Some(same) => same,
                        None => {
                            // A crash drops what it used, as that may be half done.
                            let mut used = take(&mut previewer);
                            let new = make(&mut used, &ask, &cancel, &mut volumes);
                            previewer = used;
                            match new {
                                Some(new) => new?,
                                None => return Ok(None),
                            }
                        }
                    };
                    look_at(made.insert(new), &ask).map(Some)
                });
                let Some(seen) = seen.transpose() else {
                    continue;
                };
                if answer.send((ask, volumes.clone(), seen)).is_err() {
                    return;
                }
                context.request_repaint();
            }
        });
        Self { asks, answers }
    }
}

/// A node that can be looked at.
pub struct Choice {
    pub id: NodeId,
    pub name: String,
    pub title: &'static str,
}

pub struct PreviewPanel {
    pub is_open: bool,
    /// Those to pick from, if the workflow runs for several.
    volumes: Vec<String>,
    volume: usize,
    place: usize,
    /// The pixels of the screen for each of the page, or `None` to fit all of it.
    zoom: Option<f32>,
    /// The same as it was drawn last, and what it is for all of the page.
    drawn: (f32, f32),
    /// Where the line is, from 0 to 1. What is left of it is before.
    line: f32,
    /// What is in the middle of a page that is larger than its room, from 0 to 1.
    middle: Pos2,
    /// How far from the pointer the line was when it was taken.
    grip: f32,
    /// A mouse was scrolled last, and not a touchpad.
    has_wheel: bool,

    worker: Option<Worker>,
    asked: Option<(Ask, CancelToken)>,
    /// What to ask for, and since when.
    wanted: Option<(Ask, f64)>,
    is_waiting: bool,
    seen: Option<Result<Seen<TextureHandle>, String>>,
}

impl Default for PreviewPanel {
    fn default() -> Self {
        Self {
            is_open: false,
            volumes: Vec::new(),
            volume: 0,
            place: 0,
            zoom: None,
            drawn: (1.0, 1.0),
            line: 0.5,
            middle: pos2(0.5, 0.5),
            grip: 0.0,
            has_wheel: false,
            worker: None,
            asked: None,
            wanted: None,
            is_waiting: false,
            seen: None,
        }
    }
}

impl Drop for PreviewPanel {
    fn drop(&mut self) {
        self.rest();
    }
}

/// `640 KB`, or `1.4 MB`.
fn size_text(bytes: u64) -> String {
    match bytes as f64 / 1000.0 {
        kilo if kilo < 1000.0 => format!("{kilo:.0} KB"),
        kilo => format!("{:.1} MB", kilo / 1000.0),
    }
}

fn facts<T>(side: &Side<T>) -> String {
    let (width, height) = side.size;
    let size = side
        .file_size
        .map(|bytes| format!(", {}", size_text(bytes)));
    format!("{width} × {height}{}", size.unwrap_or_default())
}

impl PreviewPanel {
    /// Stops what is being made, and frees the memory of the models.
    pub fn rest(&mut self) {
        if let Some((_, cancel)) = self.asked.take() {
            cancel.cancel();
        }
        (self.worker, self.wanted, self.is_waiting) = (None, None, false);
    }

    /// For another workflow.
    pub fn forget(&mut self) {
        self.rest();
        (self.volume, self.place, self.seen) = (0, 0, None);
        self.volumes.clear();
    }

    fn take_answers(&mut self, context: &Context) {
        while let Some(worker) = &self.worker {
            let (ask, volumes, answer) = match worker.answers.try_recv() {
                Ok(answer) => answer,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    // What was asked stays, so that it is not tried again right away.
                    (self.worker, self.is_waiting) = (None, false);
                    self.seen = Some(Err(GONE.to_owned()));
                    return;
                }
            };
            if self.asked.as_ref().is_none_or(|(asked, _)| *asked != ask) {
                continue;
            }
            (self.is_waiting, self.volumes) = (false, volumes);
            let options = match ask.is_sharp {
                true => TextureOptions::NEAREST,
                false => TextureOptions::LINEAR,
            };
            self.seen = Some(answer.map(|seen| Seen {
                pages: seen.pages,
                name: seen.name,
                output: seen.output,
                sides: seen.sides.map(|side| Side {
                    picture: context.load_texture("preview", side.picture, options),
                    size: side.size,
                    file_size: side.file_size,
                }),
                warnings: seen.warnings,
            }));
        }
    }

    /// Asks for a page once nothing has changed for a moment.
    fn follow(&mut self, ask: Ask, ui: &Ui) {
        if self.asked.as_ref().is_some_and(|(asked, _)| *asked == ask) {
            self.wanted = None;
            return;
        }
        let (now, is_held) = ui.input(|input| (input.time, input.pointer.any_down()));
        let since = match &self.wanted {
            Some((wanted, since)) if *wanted == ask => *since,
            _ => now,
        };
        // The first one has nothing to wait for.
        if self.asked.is_some() && (is_held || now - since < REST) {
            self.wanted = Some((ask, since));
            let rest = Duration::from_secs_f64(REST);
            return ui.ctx().request_repaint_after(rest);
        }
        self.rest_for(&ask);
        let is_new = self.is_other(&ask);
        let worker = self.worker.get_or_insert_with(|| Worker::start(ui.ctx()));
        let cancel = CancelToken::default();
        // If it is gone, the next frame tells that.
        let _ = worker.asks.send((ask.clone(), cancel.clone()));
        self.is_waiting |= is_new;
        (self.asked, self.wanted) = (Some((ask, cancel)), None);
    }

    /// Another size of the same page comes unnoticed.
    fn is_other(&self, ask: &Ask) -> bool {
        self.asked.as_ref().is_none_or(|(asked, _)| {
            (asked.volume, asked.place) != (ask.volume, ask.place)
                || asked.order != ask.order
                || asked.node != ask.node
        })
    }

    /// Stops the page that is being made, unless `next` is about the same one.
    fn rest_for(&self, next: &Ask) {
        if let Some((ask, cancel)) = &self.asked
            && (ask.order != next.order || ask.place != next.place)
        {
            cancel.cancel();
        }
    }

    /// Fills what is left of the window. `selected` is the one of `nodes` that is looked at.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        order: Order,
        nodes: &[Choice],
        selected: &mut Option<NodeId>,
        is_running: bool,
    ) {
        self.take_answers(ui.ctx());
        let bar = Frame::new().inner_margin(Margin::symmetric(16, 10));
        Panel::top("preview controls")
            .frame(bar)
            .show_separator_line(false)
            .show(ui, |ui| self.controls(ui, nodes, selected));
        Panel::bottom("preview facts")
            .frame(bar)
            .show_separator_line(false)
            .show(ui, |ui| self.facts(ui));
        let node = selected.and_then(|id| nodes.iter().find(|node| node.id == id));

        let (rect, response) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
        let text = format!("preview of page {}", self.place + 1);
        response.widget_info(|| WidgetInfo::labeled(Role::Image, ui.is_enabled(), &text));
        if is_running {
            ui.put(
                rect,
                Label::new("No preview while the workflow runs").wrap(),
            );
            return;
        }
        let pixels = ui.pixels_per_point();
        let room = (rect.size() * pixels).floor().max(Vec2::splat(1.0));
        let room = [room.x as u32, room.y as u32];
        let own = match &self.seen {
            Some(Ok(seen)) => Some(seen.sides[1].size),
            _ => None,
        };
        let ask = Ask {
            order,
            volume: self.volume,
            place: self.place,
            node: node.map(|node| node.name.clone()),
            // A page that is only made smaller while it is drawn gets patterns that are not there.
            room: match (self.zoom, own) {
                (None, _) | (Some(_), None) => Some(room),
                (Some(zoom), Some(own)) if zoom < 1.0 => {
                    let part = |side: u32| (side as f32 * zoom).ceil() as u32;
                    Some([part(own.0), part(own.1)])
                }
                _ => None,
            },
            most: ui.input(|input| input.max_texture_side) as u32,
            is_sharp: self.zoom.is_some_and(|zoom| zoom >= SHARP),
        };
        self.follow(ask, ui);

        let seen = self.seen.take();
        match &seen {
            None => {}
            Some(Err(text)) => {
                let text = RichText::new(text).color(palette(ui).error);
                ui.put(rect, Label::new(text).wrap());
            }
            Some(Ok(seen)) => {
                let (width, height) = seen.sides[1].size;
                let page = self.place_page(ui, &response, vec2(width as f32, height as f32));
                let line = self.place_line(ui, &response, page);
                draw(ui, &seen.sides, page, page.intersect(rect), line);
            }
        }
        self.seen = seen;
        // Also while it still waits for the last change.
        let is_old = self.is_waiting || self.wanted.iter().any(|(ask, _)| self.is_other(ask));
        let part = ui.ctx().animate_bool(response.id.with("loading"), is_old);
        if part > 0.0 {
            let dim = palette(ui).canvas.gamma_multiply(0.75 * part);
            ui.painter().rect_filled(rect, 0.0, dim);
        }
        if is_old {
            let place = Rect::from_center_size(rect.center(), Vec2::splat(48.0));
            ui.put(place, Spinner::new().size(48.0).color(palette(ui).accent));
            let text = format!("Loading page {}", self.place + 1);
            let below =
                Rect::from_center_size(place.center_bottom() + vec2(0.0, 22.0), vec2(300.0, 24.0));
            ui.put(below.intersect(rect), Label::new(look::bold(text)));
        }
    }

    /// Moves and zooms the page, which has this size, and gives its place.
    fn place_page(&mut self, ui: &Ui, response: &Response, own: Vec2) -> Rect {
        let rect = response.rect;
        let pixels = ui.pixels_per_point();
        let fit = (rect.size() * pixels / own).min_elem();
        let size = |zoom: f32| own * zoom / pixels;
        let center = pos2(0.5, 0.5);
        // As far as its edges, or centered if all of it fits.
        let inside = |middle: Pos2, size: Vec2| {
            let most = ((size - rect.size()) / size / 2.0).max(Vec2::ZERO);
            middle.clamp(center - most, center + most)
        };
        let before = self.zoom.unwrap_or(fit);
        let mut zoom = before;
        // Until it is known to be no click, the page has not moved yet.
        let moved = match response.drag_started() {
            true => response.total_drag_delta().unwrap_or_default(),
            false => response.drag_delta(),
        };
        self.middle = inside(self.middle - moved / size(zoom), size(zoom));
        if ui.rect_contains_pointer(rect) {
            let (scrolled, pinched) = ui.input(|input| {
                for event in &input.events {
                    if let Event::MouseWheel { unit, source, .. } = event {
                        self.has_wheel = match source {
                            MouseWheelSource::Unknown => *unit != MouseWheelUnit::Point,
                            source => *source == MouseWheelSource::Wheel,
                        };
                    }
                }
                (input.smooth_scroll_delta(), input.zoom_delta())
            });
            zoom *= pinched;
            match self.has_wheel {
                true => zoom *= (scrolled.y / 200.0).exp(),
                false => self.middle -= scrolled / size(before),
            }
            if response.double_clicked() {
                zoom = match self.zoom {
                    None if fit < 1.0 => 1.0,
                    None => fit * 2.0,
                    Some(_) => fit,
                };
            }
        }
        if zoom != before {
            zoom = zoom.min(CLOSEST.max(fit));
            // What is under the pointer stays there.
            let at = ui.input(|input| input.pointer.latest_pos());
            let from_center = at.unwrap_or(rect.center()) - rect.center();
            self.middle += from_center / size(before) - from_center / size(zoom);
            self.zoom = (zoom > fit).then_some(zoom);
        }
        let zoom = self.zoom.unwrap_or(fit);
        self.drawn = (zoom, fit);
        let size = size(zoom);
        self.middle = inside(self.middle, size);
        let from = rect.center() - self.middle.to_vec2() * size;
        Rect::from_min_size(from.round_to_pixels(pixels), size)
    }

    /// Moves the line, and gives its place. It stays where it is while the page is moved.
    fn place_line(&mut self, ui: &Ui, response: &Response, page: Rect) -> f32 {
        let rect = response.rect;
        let visible = page.intersect(rect);
        let place = |line: f32| visible.left() + line * visible.width();
        let line = place(self.line);
        let near = Rect::from_x_y_ranges(line - NEAR..=line + NEAR, visible.y_range());
        // On top of the page, so that only one of them is dragged.
        let grip = ui.interact(
            near.intersect(rect),
            response.id.with("line"),
            Sense::drag(),
        );
        let pointer = ui.input(|input| input.pointer.latest_pos());
        let is_all_seen = rect.expand(1.0).contains_rect(page);
        if grip.hovered() || grip.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        } else if response.hovered() && !is_all_seen {
            ui.ctx().set_cursor_icon(match response.dragged() {
                true => CursorIcon::Grabbing,
                false => CursorIcon::Grab,
            });
        }
        if let Some(at) = pointer {
            if grip.drag_started() {
                self.grip = line - at.x;
            }
            // There is nothing else to drag if all of the page is there.
            let to = match (grip.dragged(), response.dragged() && is_all_seen) {
                (true, _) => Some(at.x + self.grip),
                (_, true) => Some(at.x),
                _ => None,
            };
            if let Some(to) = to {
                self.line = ((to - visible.left()) / visible.width()).clamp(0.0, 1.0);
            }
        }
        place(self.line)
    }

    #[cfg(test)]
    pub fn sizes(&self) -> Option<[(u32, u32); 2]> {
        let seen = self.seen.as_ref()?.as_ref().ok()?;
        Some([seen.sides[0].size, seen.sides[1].size])
    }

    #[cfg(test)]
    pub fn is_done(&self, name: &str) -> bool {
        let seen = self.seen.as_ref().and_then(|seen| seen.as_ref().ok());
        !self.is_waiting && self.wanted.is_none() && seen.is_some_and(|seen| seen.name == name)
    }

    #[cfg(test)]
    pub fn view(&self) -> (f32, Pos2, f32) {
        (self.drawn.0, self.middle, self.line)
    }

    #[cfg(test)]
    pub fn has_failed(&self) -> bool {
        matches!(self.seen, Some(Err(_)))
    }

    fn controls(&mut self, ui: &mut Ui, nodes: &[Choice], selected: &mut Option<NodeId>) {
        let pages = match &self.seen {
            Some(Ok(seen)) => seen.pages,
            // Not known, so nothing is refused.
            _ => self.place + 1,
        };
        self.place = self.place.min(pages.saturating_sub(1));
        ui.horizontal_wrapped(|ui| {
            self.pick_volume(ui);
            if ui
                .add_enabled(self.place > 0, Button::new("Previous"))
                .clicked()
            {
                self.place -= 1;
            }
            if ui
                .add_enabled(self.place + 1 < pages, Button::new("Next"))
                .clicked()
            {
                self.place += 1;
            }
            let mut page = self.place + 1;
            let label = ui.label("Page");
            ui.add(DragValue::new(&mut page).range(1..=pages.max(1)))
                .labelled_by(label.id);
            self.place = page - 1;
            ui.weak(format!("of {pages}"));
            ui.add_space(10.0);
            for (name, line) in [("Before", 1.0), ("Both", 0.5), ("After", 0.0)] {
                let is_on = match name {
                    "Both" => self.line > 0.0 && self.line < 1.0,
                    _ => self.line == line,
                };
                if ui.add(Button::new(name).selected(is_on)).clicked() && !is_on {
                    self.line = line;
                }
            }
            ui.add_space(6.0);
            let (zoom, fit) = self.drawn;
            for (name, to) in [("Fit", None), ("100%", Some(1.0))] {
                let button = Button::new(name).selected(self.zoom == to);
                if ui.add(button).clicked() {
                    self.zoom = to;
                }
            }
            let button = Button::new("−");
            let less = ui.add_enabled(self.zoom.is_some(), button);
            if less.on_hover_text("Zoom out").clicked() {
                self.zoom = Some(zoom / STEP).filter(|zoom| *zoom > fit);
            }
            let button = Button::new("+");
            let more = ui.add_enabled(zoom < CLOSEST, button);
            if more.on_hover_text("Zoom in").clicked() {
                self.zoom = Some((zoom * STEP).min(CLOSEST));
            }
            // As wide as any, so that nothing after it moves.
            let text = RichText::new(format!("{:.0}%", zoom * 100.0)).weak();
            ui.add_sized([40.0, ui.spacing().interact_size.y], Label::new(text));
            ui.add_space(10.0);
            let text = |node: &Choice| format!("{} ({})", node.title, node.name);
            let whole = "The whole workflow";
            let now = selected.and_then(|id| nodes.iter().find(|node| node.id == id));
            let combo = ComboBox::from_id_salt("compared")
                .width(230.0)
                .truncate()
                .selected_text(now.map_or_else(|| whole.to_owned(), text))
                .show_ui(ui, |ui| {
                    ui.selectable_value(selected, None, whole);
                    for node in nodes {
                        ui.selectable_value(selected, Some(node.id), text(node));
                    }
                });
            let is_enabled = ui.is_enabled();
            combo
                .response
                .widget_info(|| WidgetInfo::labeled(Role::ComboBox, is_enabled, "What to compare"));
        });
    }

    /// Which one the pages are of, if there are several.
    fn pick_volume(&mut self, ui: &mut Ui) {
        let Some(last) = self.volumes.len().checked_sub(1) else {
            return;
        };
        self.volume = self.volume.min(last);
        let before = self.volume;
        let combo = ComboBox::from_id_salt("volume")
            .width(150.0)
            .truncate()
            .selected_text(&self.volumes[before])
            .show_ui(ui, |ui| {
                for (at, name) in self.volumes.iter().enumerate() {
                    ui.selectable_value(&mut self.volume, at, name);
                }
            });
        let is_enabled = ui.is_enabled();
        combo
            .response
            .widget_info(|| WidgetInfo::labeled(Role::ComboBox, is_enabled, "Volume to show"));
        if self.volume != before {
            self.place = 0;
        }
        ui.add_space(6.0);
    }

    fn facts(&self, ui: &mut Ui) {
        let Some(Ok(seen)) = &self.seen else {
            return;
        };
        ui.spacing_mut().item_spacing.y = 3.0;
        let [before, after] = &seen.sides;
        ui.horizontal_wrapped(|ui| {
            ui.weak(format!("Before: {}", facts(before)));
            ui.add_space(6.0);
            ui.weak(format!("After: {}", facts(after)));
            ui.add_space(6.0);
            if let Some(output) = seen.output {
                ui.label(format!("Goes on as {output}"));
                ui.add_space(6.0);
            }
            ui.add(Label::new(&seen.name).truncate());
        });
        for text in &seen.warnings {
            say_in(ui, Level::Warning, text);
        }
    }
}

/// Both sides of the page, as far as it is `visible`.
fn draw(ui: &Ui, sides: &[Side<TextureHandle>; 2], page: Rect, visible: Rect, line: f32) {
    let whole = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
    let (left, right) = visible.split_left_right_at_x(line);
    let names = [("Before", Align2::LEFT_TOP), ("After", Align2::RIGHT_TOP)];
    for ((side, part), (name, corner)) in sides.iter().zip([left, right]).zip(names) {
        let painter = ui.painter().with_clip_rect(part.intersect(ui.clip_rect()));
        painter.image(side.picture.id(), page, whole, Color32::WHITE);
        let color = ui.visuals().text_color();
        let text = painter.layout_no_wrap(name.to_owned(), look::bold_font(11.0), color);
        let chip = corner.align_size_within_rect(text.size() + vec2(12.0, 6.0), part);
        if chip.width() <= part.width() {
            painter.rect_filled(chip, 0.0, ui.visuals().panel_fill);
            painter.galley(chip.min + vec2(6.0, 3.0), text, color);
        }
    }
    let accent = palette(ui).accent;
    let painter = ui
        .painter()
        .with_clip_rect(visible.intersect(ui.clip_rect()));
    let stroke = Rect::from_x_y_ranges(line - 1.0..=line + 1.0, visible.y_range());
    painter.rect_filled(stroke, 0.0, accent);
    let handle = Rect::from_center_size(pos2(line, visible.center().y), HANDLE);
    painter.rect_filled(handle, 3.0, accent);
}

//! The pages of a volume, all of them or one that is large, to pick some.

use std::path::Path;

use eframe::egui::containers::scroll_area::{DragScroll, ScrollSource};
use eframe::egui::emath::GuiRounding;
use eframe::egui::{
    Align2, Button, Color32, Context, CornerRadius, FontId, Image, Key, Label, Modifiers, Popup,
    Rect, Response, RichText, Role, ScrollArea, Sense, Spinner, Stroke, StrokeKind, Ui, Vec2,
    WidgetInfo, vec2,
};
use nmanga_core::chapters::{PageRules, SourcePage, collect_source_pages};

use crate::history::typed_into;
use crate::look::{self, chapter_color, palette};
use crate::plan::{Selection, count, page_label};
use crate::render;
use crate::thumbnails::{Thumbnail, Thumbnails};

/// Pages in the grid are at least this wide, and wider to fill the line.
const NARROWEST: f32 = 140.0;
/// Of a page. About that of most manga.
const HEIGHT_TO_WIDTH: f32 = 1.44;
/// The strip under a page, with its number.
const STRIP: f32 = 20.0;
/// Between a page and its strip.
const NEAR: f32 = 5.0;

/// The color of a chapter, next to its name.
pub const MARK: Vec2 = vec2(5.0, 20.0);

pub struct Loaded {
    pub pages: Vec<SourcePage>,
    /// How the numbers of these pages were read. A split has to do the same.
    pub rules: PageRules,
    pub thumbnails: Thumbnails,
    /// The pages that were made from a PDF or EPUB, removed when this loading ends.
    _rendered: Option<tempfile::TempDir>,
}

impl Loaded {
    /// Reads a folder or an archive, or draws the pages of a PDF or EPUB, which can take a while.
    pub fn read(path: &Path, rules: PageRules, context: &Context) -> Result<Self, String> {
        let (source, rendered) = if render::is_rendered(path) {
            let (folder, pages) = render::render_volume(path)?;
            (pages, Some(folder))
        } else {
            (path.to_path_buf(), None)
        };
        let pages = collect_source_pages(&source, &rules).map_err(|error| error.to_string())?;
        let thumbnails = Thumbnails::start(&source, context).map_err(|error| error.to_string())?;
        Ok(Self {
            pages,
            rules,
            thumbnails,
            _rendered: rendered,
        })
    }
}

/// What is known of a page.
#[derive(Clone, Default)]
pub struct Facts<'a> {
    /// The row of its chapter, and its number.
    pub chapter: Option<(usize, &'a str)>,
    /// What stands on the page itself.
    pub tags: Vec<String>,
}

/// Where the large page is on the screen, for boxes drawn over it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LargePlace {
    /// The page itself, in screen points.
    pub page: Rect,
    /// What of it is visible.
    pub viewport: Rect,
    pub zoomed: bool,
}

#[derive(Default)]
pub struct PageGrid {
    pub selection: Selection,
    /// The page that is shown instead of the grid.
    large: Option<usize>,
    /// The page that the grid scrolls to.
    reveal: Option<usize>,
    /// The pointer is held down since it was on a page.
    is_picking: bool,
    /// The large page is at its own size instead of fitting.
    zoomed: bool,
    place: Option<LargePlace>,
    page_response: Option<Response>,
}

impl PageGrid {
    /// `facts` are those of a page by its place. Takes no keys while it `is_blocked`.
    pub fn show<'a>(
        &mut self,
        ui: &mut Ui,
        loaded: &mut Loaded,
        facts: &dyn Fn(usize) -> Facts<'a>,
        is_blocked: bool,
    ) {
        self.place = None;
        self.page_response = None;
        match self.large {
            Some(at) => self.large(ui, at, loaded, facts(at), is_blocked),
            None => self.all(ui, loaded, facts),
        }
    }

    /// Where the large page was drawn, if one was.
    pub fn large_place(&self) -> Option<LargePlace> {
        self.place
    }

    pub fn large_response(&self) -> Option<&Response> {
        self.page_response.as_ref()
    }

    /// The place of the large page that is shown, if one is.
    pub fn large_page(&self) -> Option<usize> {
        self.large
    }

    fn all<'a>(&mut self, ui: &mut Ui, loaded: &Loaded, facts: &dyn Fn(usize) -> Facts<'a>) {
        let pages = &loaded.pages;
        ui.add_space(12.0);
        match self.selection.picked.len() {
            0 => ui.weak(count(pages.len(), "page")),
            picked => ui.label(look::bold(format!("{} selected", count(picked, "page")))),
        };
        let has_focus = ui.memory(|memory| memory.focused().is_some());
        if !has_focus && ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::A)) {
            self.selection.picked = (0..pages.len()).collect();
        }
        if !ui.input(|input| input.pointer.primary_down()) {
            self.is_picking = false;
        }

        let gap = vec2(10.0, 14.0);
        ui.spacing_mut().item_spacing = gap;
        let room = ui.available_width();
        let columns = ((room + gap.x) / (NARROWEST + gap.x)).max(1.0) as usize;
        let width = ((room + gap.x) / columns as f32 - gap.x).floor();
        let size = vec2(width, (width * HEIGHT_TO_WIDTH).round() + NEAR + STRIP);
        let lines = pages.len().div_ceil(columns);
        let chapter = |at: usize| facts(at).chapter;
        let mut scroll = ScrollArea::vertical();
        if let Some(at) = self.reveal.take() {
            let top = (at / columns) as f32 * (size.y + gap.y);
            let above = (ui.available_height() - size.y) / 2.0;
            scroll = scroll.vertical_scroll_offset((top - above).max(0.0));
        }
        scroll
            .auto_shrink(false)
            .show_rows(ui, size.y, lines, |ui, shown| {
                let shown = shown.start * columns..(shown.end * columns).min(pages.len());
                loaded.thumbnails.show_first(shown.clone());
                for line in shown.clone().step_by(columns) {
                    ui.horizontal(|ui| {
                        let end = (line + columns).min(shown.end);
                        for (at, page) in (line..).zip(&pages[line..end]) {
                            let Facts {
                                chapter: owner,
                                tags,
                            } = facts(at);
                            let cell = Cell {
                                page,
                                thumbnail: loaded.thumbnails.get(at),
                                chapter: owner,
                                tags,
                                is_first: at == 0 || chapter(at - 1) != owner,
                                is_last: at + 1 == pages.len() || chapter(at + 1) != owner,
                                starts_line: at == line,
                                ends_line: at + 1 == end,
                                is_picked: self.selection.picked.contains(&at),
                            };
                            let response = cell.show(ui, size);
                            let modifiers = ui.input(|input| input.modifiers);
                            // A click elsewhere right before counts as the first of three.
                            let is_double = response.double_clicked() || response.triple_clicked();
                            if is_double && modifiers.is_none() {
                                self.large = Some(at);
                            }
                            if response.drag_started() {
                                self.is_picking = true;
                                if !modifiers.shift {
                                    self.selection.only(at);
                                }
                            } else if self.is_picking && ui.rect_contains_pointer(response.rect) {
                                self.selection.extend_to(at);
                            } else if response.clicked() {
                                if modifiers.shift {
                                    self.selection.extend_to(at);
                                } else if modifiers.command {
                                    self.selection.toggle(at);
                                } else {
                                    self.selection.only(at);
                                }
                            }
                        }
                    });
                }
            });
    }

    /// One page as large as it fits, or at its real size, with the keys to go on.
    fn large(
        &mut self,
        ui: &mut Ui,
        at: usize,
        loaded: &mut Loaded,
        facts: Facts<'_>,
        is_blocked: bool,
    ) {
        let page = &loaded.pages[at];
        let last = loaded.pages.len() - 1;
        let (mut to, mut close) = (at, false);
        ui.add_space(12.0);
        ui.horizontal_wrapped(|ui| {
            close = ui.button("Back to all pages").clicked();
            if ui.add_enabled(at > 0, Button::new("Previous")).clicked() {
                to = at - 1;
            }
            if ui.add_enabled(at < last, Button::new("Next")).clicked() {
                to = at + 1;
            }
            let zoom = if self.zoomed {
                "Fit page"
            } else {
                "Actual size"
            };
            if ui.button(zoom).on_hover_text("Z").clicked() {
                self.zoomed = !self.zoomed;
            }
            ui.add_space(6.0);
            ui.label(look::bold(format!("Page {}", page_label(page))));
            match facts.chapter {
                Some((row, number)) => {
                    let (rect, _) = ui.allocate_exact_size(MARK, Sense::hover());
                    ui.painter().rect_filled(rect, 0.0, chapter_color(row));
                    ui.label(format!("Chapter {number}"));
                }
                None => drop(ui.weak("In no chapter")),
            }
            for tag in &facts.tags {
                ui.label(look::bold(tag));
            }
            let picked = self.selection.picked.len();
            if picked > 1 {
                ui.label(format!("{} selected", count(picked, "page")));
            }
            ui.add(Label::new(RichText::new(&page.file_name).weak()).truncate());
        });

        let pixels = ui.pixels_per_point();
        let room = (ui.available_size() - vec2(0.0, 12.0)).max(Vec2::ZERO);
        loaded.thumbnails.show_first(at..last.min(at + 8) + 1);
        let context = ui.ctx().clone();
        let (page_rect, viewport, response, waiting) = if self.zoomed {
            let scroll = ScrollArea::both()
                .id_salt(("large page scroll", at))
                .auto_shrink(false)
                .scroll_source(ScrollSource {
                    scroll_bar: true,
                    drag: DragScroll::Always,
                    mouse_wheel: true,
                });
            let output = scroll.show(ui, |ui| {
                let picture = [0u32, 0u32];
                loaded.thumbnails.large(at, picture, true, &context);
                let ready = loaded.thumbnails.large_ready(at, true);
                let thumbnail = loaded.thumbnails.large(at, picture, true, &context);
                match thumbnail {
                    Thumbnail::Ready(texture) if ready => {
                        let size = texture.resolution_vec2();
                        let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                        response.widget_info(|| {
                            let text = format!("large page {}", page_label(page));
                            WidgetInfo::labeled(Role::Image, ui.is_enabled(), text)
                        });
                        Image::new(texture).paint_at(ui, rect);
                        (rect, response, false)
                    }
                    _ => {
                        let (rect, response) =
                            ui.allocate_exact_size(room.max(vec2(160.0, 240.0)), Sense::click());
                        (rect, response, true)
                    }
                }
            });
            (
                output.inner.0,
                output.inner_rect,
                output.inner.1,
                output.inner.2,
            )
        } else {
            let (rect, response) = ui.allocate_exact_size(room, Sense::click_and_drag());
            response.widget_info(|| {
                let text = format!("large page {}", page_label(page));
                WidgetInfo::labeled(Role::Image, ui.is_enabled(), text)
            });
            let picture = (rect.size() * pixels).floor().max(Vec2::splat(1.0));
            let picture = [picture.x as u32, picture.y as u32];
            match loaded.thumbnails.large(at, picture, false, &context) {
                Thumbnail::Ready(texture) => {
                    let size = texture.resolution_vec2();
                    let picture = Vec2::new(picture[0] as f32, picture[1] as f32);
                    let size = size * (picture / size).min_elem() / pixels;
                    // On whole pixels, as it is blurred between them.
                    let from = (rect.center() - size / 2.0).round_to_pixels(pixels);
                    let page_rect = Rect::from_min_size(from, size);
                    Image::new(texture).paint_at(ui, page_rect);
                    (page_rect, rect, response, false)
                }
                Thumbnail::Waiting => {
                    let place = Rect::from_center_size(rect.center(), Vec2::splat(28.0));
                    ui.put(place, Spinner::new().size(28.0));
                    (rect, rect, response, true)
                }
                Thumbnail::Failed => {
                    let place = Rect::from_center_size(rect.center(), vec2(rect.width(), 28.0));
                    ui.put(place, Label::new("This page cannot be shown"));
                    (rect, rect, response, true)
                }
            }
        };
        if waiting && self.zoomed {
            ui.put(
                Rect::from_center_size(viewport.center(), Vec2::splat(28.0)),
                Spinner::new().size(28.0),
            );
        }
        self.place = Some(LargePlace {
            page: page_rect,
            viewport,
            zoomed: self.zoomed,
        });

        // A field, a menu or a question takes the same keys.
        let is_taken = typed_into(ui).is_some() || Popup::is_any_open(&context) || is_blocked;
        let mut extend = false;
        if ui.is_enabled() && !is_taken {
            let pressed = |key| ui.input_mut(|input| input.consume_key(Modifiers::NONE, key));
            extend = ui.input(|input| input.modifiers.shift);
            if pressed(Key::ArrowRight) || pressed(Key::ArrowDown) {
                to = last.min(at + 1);
            }
            if pressed(Key::ArrowLeft) || pressed(Key::ArrowUp) {
                to = at.saturating_sub(1);
            }
            if pressed(Key::Z) {
                self.zoomed = !self.zoomed;
            }
            close |= pressed(Key::Escape) || response.double_clicked();
        }
        self.page_response = Some(response);
        if to != at {
            self.large = Some(to);
            self.zoomed = false;
            match extend {
                true => self.selection.extend_to(to),
                false => self.selection.only(to),
            }
        }
        if close {
            (self.large, self.reveal) = (None, Some(to));
            self.zoomed = false;
        }
    }
}

/// A page with its number. The strips of a chapter join to one, so that its end can be seen.
struct Cell<'a> {
    page: &'a SourcePage,
    thumbnail: &'a Thumbnail,
    /// Its row, and its number.
    chapter: Option<(usize, &'a str)>,
    tags: Vec<String>,
    /// Whether it is the first or the last page in a row of the same chapter.
    is_first: bool,
    is_last: bool,
    starts_line: bool,
    ends_line: bool,
    is_picked: bool,
}

impl Cell<'_> {
    fn show(self, ui: &mut Ui, size: Vec2) -> Response {
        let (rect, response) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let label = page_label(self.page);
        response.widget_info(|| {
            let chapter = match self.chapter {
                Some((_, number)) => format!("chapter {number}"),
                None => "no chapter".to_owned(),
            };
            let mut text = format!("page {label}, {chapter}");
            for tag in &self.tags {
                text.push_str(&format!(", {}", tag.to_lowercase()));
            }
            WidgetInfo::selected(Role::ListBoxOption, ui.is_enabled(), self.is_picked, text)
        });
        if !ui.is_rect_visible(rect) {
            return response;
        }

        let palette = palette(ui);
        let painter = ui.painter();
        let picture = rect.with_max_y(rect.bottom() - STRIP - NEAR);
        // What the image covers, so that the outline is around the page itself.
        let mut covered = picture;
        match self.thumbnail {
            Thumbnail::Ready(texture) => {
                let size = texture.resolution_vec2();
                let size = size * (picture.size() / size).min_elem();
                covered = Rect::from_center_size(picture.center(), size);
                Image::new(texture).paint_at(ui, covered);
            }
            Thumbnail::Waiting => drop(painter.rect_filled(picture, 0.0, palette.field)),
            Thumbnail::Failed => {
                painter.rect_filled(picture, 0.0, palette.field);
                let font = FontId::proportional(12.0);
                let text = "cannot be shown";
                painter.text(
                    picture.center(),
                    Align2::CENTER_CENTER,
                    text,
                    font,
                    palette.weak,
                );
            }
        }
        if self.is_picked {
            painter.rect_filled(covered, 0.0, palette.accent.gamma_multiply(0.18));
            let stroke = Stroke::new(3.0, palette.accent);
            painter.rect_stroke(covered, 0.0, stroke, StrokeKind::Outside);
        } else if response.has_focus() || response.hovered() {
            let stroke = Stroke::new(2.0, palette.weak);
            painter.rect_stroke(covered, 0.0, stroke, StrokeKind::Outside);
        }

        let mut corner = covered.min;
        for tag in &self.tags {
            let font = look::bold_font(11.0);
            let text = painter.layout_no_wrap(tag.clone(), font, ui.visuals().text_color());
            let mut chip = Rect::from_min_size(corner, text.size() + vec2(12.0, 6.0));
            chip.max.x = chip.max.x.min(covered.right());
            painter.rect_filled(chip, 0.0, ui.visuals().panel_fill);
            let painter = painter.with_clip_rect(chip.intersect(ui.clip_rect()));
            painter.galley(chip.min + vec2(6.0, 3.0), text, Color32::PLACEHOLDER);
            corner.y = chip.max.y;
        }

        let mut strip = rect.with_min_y(rect.bottom() - STRIP);
        let middle = strip.center();
        let mut color = palette.weak;
        if let Some((row, number)) = self.chapter {
            color = look::ON_CHAPTER;
            let radius = |is_end: bool| if is_end { 3 } else { 0 };
            let (left, right) = (radius(self.is_first), radius(self.is_last));
            let corners = CornerRadius {
                nw: left,
                sw: left,
                ne: right,
                se: right,
            };
            if !self.is_last && !self.ends_line {
                strip.max.x += ui.spacing().item_spacing.x;
            }
            painter.rect_filled(strip, corners, chapter_color(row));
            if self.is_first || self.starts_line {
                let at = strip.left_center() + vec2(7.0, 0.0);
                let text = format!("c{number}");
                painter.text(at, Align2::LEFT_CENTER, text, look::bold_font(12.0), color);
            }
        }
        let font = FontId::proportional(12.0);
        painter.text(middle, Align2::CENTER_CENTER, label, font, color);
        response.on_hover_text(&self.page.file_name)
    }
}

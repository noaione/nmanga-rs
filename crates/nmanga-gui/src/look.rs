//! Colors, fonts and spacing.

use std::sync::Arc;

use eframe::egui::epaint::text::VariationCoords;
use eframe::egui::style::{Selection, WidgetVisuals};
use eframe::egui::{
    Atom, Button, Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId,
    Margin, Response, RichText, Shadow, Stroke, Style, TextStyle, Theme, Ui, Vec2, vec2,
};

pub struct Palette {
    /// Behind the pages.
    pub canvas: Color32,
    panel: Color32,
    /// Of buttons, and the lines around fields and between parts.
    control: Color32,
    hovered: Color32,
    pressed: Color32,
    pub field: Color32,
    text: Color32,
    pub weak: Color32,
    pub accent: Color32,
    accent_hovered: Color32,
    /// For text on the accent.
    on_accent: Color32,
    /// Behind text and buttons that are selected.
    selected: Color32,
    pub warning: Color32,
    pub error: Color32,
}

/// From `0xrrggbb`.
const fn rgb(color: u32) -> Color32 {
    let [_, red, green, blue] = color.to_be_bytes();
    Color32::from_rgb(red, green, blue)
}

/// Like gruvbox, but much darker, and its browns lean to red.
const DARK: Palette = Palette {
    canvas: rgb(0x0e0a09),
    panel: rgb(0x181110),
    control: rgb(0x33241f),
    hovered: rgb(0x443029),
    pressed: rgb(0x543b32),
    field: rgb(0x100b0a),
    text: rgb(0xeddcc3),
    weak: rgb(0xb09a88),
    accent: rgb(0xf0602a),
    accent_hovered: rgb(0xff7d4a),
    on_accent: rgb(0x1a0803),
    selected: rgb(0x3d190d),
    warning: rgb(0xf5bd3d),
    error: rgb(0xff8f96),
};

const LIGHT: Palette = Palette {
    canvas: rgb(0xddcab4),
    panel: rgb(0xf6ebdc),
    control: rgb(0xe3cdb6),
    hovered: rgb(0xd7bda3),
    pressed: rgb(0xcaad91),
    field: rgb(0xfffaf2),
    text: rgb(0x2b1814),
    weak: rgb(0x674f43),
    accent: rgb(0xa8330c),
    accent_hovered: rgb(0x8a2807),
    on_accent: rgb(0xfff6ea),
    selected: rgb(0xf3cdb4),
    warning: rgb(0x754c00),
    error: rgb(0xa3123a),
};

/// Cream text can be read on all of them. None is close to the accent, which is for the selection.
const CHAPTERS: [Color32; 8] = [
    rgb(0x0b6172),
    rgb(0x8f3f71),
    rgb(0x5d6414),
    rgb(0x4d5c94),
    rgb(0x85570c),
    rgb(0x2f6b4c),
    rgb(0x952338),
    rgb(0x6b5347),
];
pub const ON_CHAPTER: Color32 = rgb(0xfff6ea);

pub fn chapter_color(row: usize) -> Color32 {
    CHAPTERS[row % CHAPTERS.len()]
}

pub fn palette(ui: &Ui) -> &'static Palette {
    match ui.visuals().dark_mode {
        true => &DARK,
        false => &LIGHT,
    }
}

const CORNERS: CornerRadius = CornerRadius::same(3);

pub fn apply(context: &Context) {
    context.set_fonts(fonts());
    for (theme, palette) in [(Theme::Dark, &DARK), (Theme::Light, &LIGHT)] {
        context.style_mut_of(theme, |style| set_style(style, palette));
    }
}

/// The same on every system. egui looks for characters that Inter lacks in the fonts of the system.
fn fonts() -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let others = fonts.families[&FontFamily::Proportional].clone();
    for (family, name, weight) in [
        (FontFamily::Proportional, "regular", 420.0),
        (strong(), "strong", 600.0),
    ] {
        let mut font = FontData::from_static(include_bytes!("../fonts/Inter.ttf"));
        font.tweak.coords = VariationCoords::new([(b"wght", weight)]);
        fonts.font_data.insert(name.to_owned(), Arc::new(font));
        let names = [name.to_owned()].into_iter().chain(others.clone());
        fonts.families.insert(family, names.collect());
    }
    fonts
}

fn strong() -> FontFamily {
    FontFamily::Name("strong".into())
}

fn set_style(style: &mut Style, palette: &Palette) {
    style.text_styles = [
        (TextStyle::Small, FontId::proportional(11.5)),
        (TextStyle::Body, FontId::proportional(13.5)),
        (TextStyle::Button, FontId::proportional(13.5)),
        (TextStyle::Monospace, FontId::monospace(13.0)),
        (TextStyle::Heading, FontId::new(16.0, strong())),
    ]
    .into();
    style.animation_time = 0.1;
    // Text that is worth copying asks for it.
    style.interaction.selectable_labels = false;

    let spacing = &mut style.spacing;
    spacing.item_spacing = vec2(8.0, 8.0);
    spacing.button_padding = vec2(11.0, 5.0);
    spacing.interact_size.y = 28.0;
    spacing.menu_margin = Margin::same(6);
    spacing.icon_width = 17.0;
    // It would be a gradient.
    spacing.scroll.fade.strength = 0.0;

    let visuals = &mut style.visuals;
    visuals.panel_fill = palette.panel;
    visuals.window_fill = palette.panel;
    visuals.window_stroke = Stroke::new(1.0, palette.control);
    visuals.window_corner_radius = CORNERS;
    visuals.menu_corner_radius = CORNERS;
    visuals.window_shadow = Shadow::NONE;
    visuals.popup_shadow = Shadow::NONE;
    visuals.extreme_bg_color = palette.field;
    visuals.text_edit_bg_color = Some(palette.field);
    visuals.weak_text_color = Some(palette.weak);
    visuals.hyperlink_color = palette.accent;
    visuals.warn_fg_color = palette.warning;
    visuals.error_fg_color = palette.error;
    visuals.selection = Selection {
        bg_fill: palette.selected,
        stroke: Stroke::new(1.0, palette.accent),
    };
    // The line has the color of the button, so only fields and check boxes show one.
    let widget = |fill, line| WidgetVisuals {
        bg_fill: fill,
        weak_bg_fill: fill,
        bg_stroke: Stroke::new(1.0, line),
        corner_radius: CORNERS,
        fg_stroke: Stroke::new(1.0, palette.text),
        expansion: 0.0,
    };
    let widgets = &mut visuals.widgets;
    widgets.noninteractive = widget(palette.panel, palette.control);
    widgets.inactive = widget(palette.control, palette.control);
    widgets.hovered = widget(palette.hovered, palette.hovered);
    widgets.active = widget(palette.pressed, palette.accent);
    widgets.open = widget(palette.pressed, palette.pressed);
}

/// In the bold weight, not only in a brighter color.
pub fn bold(text: impl Into<String>) -> RichText {
    RichText::new(text).family(strong())
}

/// The font of [`bold`] for a painter.
pub fn bold_font(size: f32) -> FontId {
    FontId::new(size, strong())
}

/// The one button that a view is about. It looks like any other until it can be used.
pub fn primary(ui: &mut Ui, is_enabled: bool, size: Vec2, text: &str) -> Response {
    let button = Button::new((Atom::grow(), bold(text), Atom::grow())).min_size(size);
    if !is_enabled {
        return ui.add_enabled(false, button);
    }
    let palette = palette(ui);
    ui.scope(|ui| {
        let widgets = &mut ui.visuals_mut().widgets;
        for (widget, fill) in [
            (&mut widgets.inactive, palette.accent),
            (&mut widgets.hovered, palette.accent_hovered),
            (&mut widgets.active, palette.accent_hovered),
        ] {
            widget.weak_bg_fill = fill;
            widget.bg_stroke = Stroke::new(1.0, fill);
            widget.fg_stroke.color = palette.on_accent;
        }
        ui.add(button)
    })
    .inner
}

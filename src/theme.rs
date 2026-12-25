//! Colors, fonts and sizes.

use std::sync::Arc;

use eframe::egui::{
    self, Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle, Theme,
    Visuals, vec2,
};

pub const BACKGROUND: Color32 = Color32::from_rgb(0x17, 0x19, 0x1f);
pub const PANEL: Color32 = Color32::from_rgb(0x20, 0x23, 0x2c);
pub const CONTROL: Color32 = Color32::from_rgb(0x2c, 0x30, 0x3c);
const CONTROL_HOVERED: Color32 = Color32::from_rgb(0x36, 0x3b, 0x49);
pub const BORDER: Color32 = Color32::from_rgb(0x3a, 0x3f, 0x4e);
pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xea, 0xf0);
pub const DIM: Color32 = Color32::from_rgb(0xa4, 0xa9, 0xb8);
pub const ACCENT: Color32 = Color32::from_rgb(0x45, 0x62, 0xd8);
pub const ACCENT_LIGHT: Color32 = Color32::from_rgb(0x7f, 0x9c, 0xff);
pub const WARNING: Color32 = Color32::from_rgb(0xff, 0xc4, 0x6b);
pub const GOOD: Color32 = Color32::from_rgb(0x8f, 0xd9, 0xa0);

pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let regular = FontData::from_static(include_bytes!("../assets/NotoSans-Regular.ttf"));
    let heavy = FontData::from_static(include_bytes!("../assets/NotoSans-Bold.ttf"));
    fonts.font_data.insert("regular".into(), Arc::new(regular));
    fonts.font_data.insert("bold".into(), Arc::new(heavy));
    let normal = fonts.families.entry(FontFamily::Proportional).or_default();
    let mut bold_first = normal.clone();
    normal.insert(0, "regular".into());
    bold_first.insert(0, "bold".into());
    fonts.families.insert(bold(), bold_first);
    ctx.set_fonts(fonts);

    ctx.set_theme(Theme::Dark);
    ctx.set_visuals_of(Theme::Dark, visuals());
    ctx.global_style_mut(|style| {
        for (kind, size) in [
            (TextStyle::Body, 14.5),
            (TextStyle::Button, 14.5),
            (TextStyle::Small, 12.0),
        ] {
            style.text_styles.insert(kind, FontId::proportional(size));
        }
        style.spacing.button_padding = vec2(14.0, 8.0);
        style.spacing.interact_size.y = 36.0;
        style.spacing.item_spacing = vec2(12.0, 8.0);
        style.spacing.combo_height = 300.0;
        style.interaction.selectable_labels = false;
    });
}

fn visuals() -> Visuals {
    let mut v = Visuals::dark();
    v.override_text_color = None;
    v.panel_fill = BACKGROUND;
    v.window_fill = PANEL;
    v.window_stroke = Stroke::new(1.0, BORDER);
    v.text_edit_bg_color = Some(BACKGROUND);
    v.extreme_bg_color = BACKGROUND;
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.disabled_alpha = 0.45;
    let w = &mut v.widgets;
    for (state, fill, border) in [
        (&mut w.noninteractive, PANEL, BORDER),
        (&mut w.inactive, CONTROL, BORDER),
        (&mut w.hovered, CONTROL_HOVERED, BORDER),
        (&mut w.active, CONTROL_HOVERED, ACCENT_LIGHT),
        (&mut w.open, CONTROL_HOVERED, ACCENT_LIGHT),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, border);
        state.fg_stroke = Stroke::new(1.0, TEXT);
        state.corner_radius = 7.into();
        state.expansion = 0.0;
    }
    v
}

pub fn modal(ctx: &egui::Context, name: &'static str) -> egui::Modal {
    let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(20);
    egui::Modal::new(egui::Id::unique(name)).frame(frame)
}

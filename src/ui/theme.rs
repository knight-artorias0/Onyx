//! ONYX visual identity: strict monochrome palette, Inter typography, and
//! flat, minimal egui styling.
//!
//! The palette is intentionally limited to eight monochrome tones. All
//! widgets, charts and icons are drawn from these constants (or alpha blends
//! of them) so the interface stays consistent and never introduces colour.

use egui::{
    Color32, CornerRadius, CursorIcon, FontData, FontDefinitions, FontFamily, FontId, RichText,
    Shadow, Stroke, Style, TextStyle, Theme, ThemePreference, Visuals,
};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const ONYX: Color32 = Color32::from_rgb(0x08, 0x08, 0x08);
pub const OBSIDIAN: Color32 = Color32::from_rgb(0x10, 0x10, 0x10);
pub const GRAPHITE: Color32 = Color32::from_rgb(0x18, 0x18, 0x18);
pub const CHARCOAL: Color32 = Color32::from_rgb(0x22, 0x22, 0x22);
pub const DARK_GREY: Color32 = Color32::from_rgb(0x44, 0x44, 0x44);
pub const ASH: Color32 = Color32::from_rgb(0x77, 0x77, 0x77);
pub const SILVER: Color32 = Color32::from_rgb(0xB8, 0xB8, 0xB8);
pub const WHITE: Color32 = Color32::from_rgb(0xEE, 0xEE, 0xEE);

/// Subtle translucent white used for separators and the selected row tint.
pub const HAIRLINE: Color32 = Color32::from_rgba_premultiplied(0x22, 0x22, 0x22, 0xFF);

const INTER_REGULAR: &[u8] = include_bytes!("../../assets/fonts/Inter-Regular.ttf");
const INTER_MEDIUM: &[u8] = include_bytes!("../../assets/fonts/Inter-Medium.ttf");
const INTER_SEMIBOLD: &[u8] = include_bytes!("../../assets/fonts/Inter-SemiBold.ttf");

pub const MEDIUM_FAMILY: &str = "Inter Medium";
pub const SEMIBOLD_FAMILY: &str = "Inter SemiBold";

pub fn font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

pub fn font_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(MEDIUM_FAMILY.into()))
}

pub fn font_semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD_FAMILY.into()))
}

pub fn font_mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Heading text (Inter SemiBold, white).
pub fn heading(text: impl Into<String>, size: f32) -> RichText {
    RichText::new(text).font(font_semibold(size)).color(WHITE)
}

/// Primary body text (white).
pub fn body(text: impl Into<String>) -> RichText {
    RichText::new(text).font(font(15.0)).color(WHITE)
}

/// Secondary body text (silver).
pub fn secondary(text: impl Into<String>) -> RichText {
    RichText::new(text).font(font(14.0)).color(SILVER)
}

/// Tertiary / hint text (ash).
pub fn faint(text: impl Into<String>) -> RichText {
    RichText::new(text).font(font(13.0)).color(ASH)
}

/// Uppercase track-spaced label used above headings and in cards.
pub fn eyebrow(text: impl Into<String>) -> RichText {
    RichText::new(text.into().to_uppercase())
        .font(font_medium(11.0))
        .color(ASH)
        .extra_letter_spacing(1.4)
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "inter_regular".to_owned(),
        Arc::new(FontData::from_static(INTER_REGULAR)),
    );
    fonts.font_data.insert(
        "inter_medium".to_owned(),
        Arc::new(FontData::from_static(INTER_MEDIUM)),
    );
    fonts.font_data.insert(
        "inter_semibold".to_owned(),
        Arc::new(FontData::from_static(INTER_SEMIBOLD)),
    );

    // Keep the bundled fallbacks after Inter so uncommon symbols still render.
    let mut proportional = vec![
        "inter_regular".to_owned(),
        "inter_medium".to_owned(),
        "inter_semibold".to_owned(),
    ];
    if let Some(existing) = fonts.families.get(&FontFamily::Proportional) {
        for name in existing {
            if !proportional.contains(name) {
                proportional.push(name.clone());
            }
        }
    }
    fonts
        .families
        .insert(FontFamily::Proportional, proportional);

    fonts.families.insert(
        FontFamily::Name(MEDIUM_FAMILY.into()),
        vec![
            "inter_medium".to_owned(),
            "inter_regular".to_owned(),
            "inter_semibold".to_owned(),
        ],
    );
    fonts.families.insert(
        FontFamily::Name(SEMIBOLD_FAMILY.into()),
        vec![
            "inter_semibold".to_owned(),
            "inter_medium".to_owned(),
            "inter_regular".to_owned(),
        ],
    );

    let mut mono = vec!["inter_regular".to_owned()];
    if let Some(existing) = fonts.families.get(&FontFamily::Monospace) {
        for name in existing {
            if !mono.contains(name) {
                mono.push(name.clone());
            }
        }
    }
    fonts.families.insert(FontFamily::Monospace, mono);

    ctx.set_fonts(fonts);
}

/// Install fonts, the dark theme and the ONYX style on an egui context.
pub fn install(ctx: &egui::Context) {
    install_fonts(ctx);
    ctx.set_theme(ThemePreference::Dark);

    let mut visuals = Visuals::dark();
    visuals.dark_mode = true;
    visuals.override_text_color = Some(WHITE);
    visuals.weak_text_color = Some(ASH);
    visuals.panel_fill = ONYX;
    visuals.window_fill = OBSIDIAN;
    visuals.window_stroke = Stroke::new(1.0, CHARCOAL);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.menu_corner_radius = CornerRadius::same(10);
    visuals.faint_bg_color = OBSIDIAN;
    visuals.extreme_bg_color = ONYX;
    visuals.text_edit_bg_color = Some(ONYX);
    visuals.hyperlink_color = SILVER;
    visuals.warn_fg_color = WHITE;
    visuals.error_fg_color = WHITE;
    visuals.window_shadow = Shadow::NONE;
    visuals.popup_shadow = Shadow::NONE;
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(184, 184, 184, 64);
    visuals.selection.stroke = Stroke::new(1.0, WHITE);
    visuals.interact_cursor = Some(CursorIcon::PointingHand);
    visuals.disabled_alpha = 0.45;

    let widget_radius = CornerRadius::same(8);
    visuals.widgets.noninteractive.bg_fill = OBSIDIAN;
    visuals.widgets.noninteractive.weak_bg_fill = OBSIDIAN;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, CHARCOAL);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, WHITE);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(10);
    visuals.widgets.noninteractive.expansion = 0.0;

    visuals.widgets.inactive.bg_fill = GRAPHITE;
    visuals.widgets.inactive.weak_bg_fill = GRAPHITE;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, DARK_GREY);
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, WHITE);
    visuals.widgets.inactive.corner_radius = widget_radius;
    visuals.widgets.inactive.expansion = 0.0;

    visuals.widgets.hovered.bg_fill = CHARCOAL;
    visuals.widgets.hovered.weak_bg_fill = CHARCOAL;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, SILVER);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, WHITE);
    visuals.widgets.hovered.corner_radius = widget_radius;
    visuals.widgets.hovered.expansion = 0.0;

    visuals.widgets.active.bg_fill = DARK_GREY;
    visuals.widgets.active.weak_bg_fill = DARK_GREY;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0, WHITE);
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, WHITE);
    visuals.widgets.active.corner_radius = widget_radius;
    visuals.widgets.active.expansion = 0.0;

    visuals.widgets.open.bg_fill = CHARCOAL;
    visuals.widgets.open.weak_bg_fill = CHARCOAL;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, SILVER);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, WHITE);
    visuals.widgets.open.corner_radius = widget_radius;
    visuals.widgets.open.expansion = 0.0;

    let mut style = Style {
        visuals,
        ..Style::default()
    };
    style.spacing.item_spacing = egui::vec2(12.0, 10.0);
    style.spacing.button_padding = egui::vec2(16.0, 10.0);
    style.spacing.window_margin = egui::Margin::same(20);
    style.spacing.interact_size = egui::vec2(40.0, 36.0);
    style.spacing.icon_width = 18.0;
    style.spacing.text_edit_width = 320.0;
    style.spacing.scroll = egui::style::ScrollStyle::solid();
    style.spacing.scroll.bar_width = 6.0;
    style.spacing.scroll.floating = false;
    style.animation_time = 0.06;

    let mut text_styles: BTreeMap<TextStyle, FontId> = BTreeMap::new();
    text_styles.insert(TextStyle::Small, font(12.0));
    text_styles.insert(TextStyle::Body, font(15.0));
    text_styles.insert(TextStyle::Monospace, font_mono(13.0));
    text_styles.insert(TextStyle::Button, font_medium(14.0));
    text_styles.insert(TextStyle::Heading, font_semibold(26.0));
    style.text_styles = text_styles;

    ctx.set_style_of(Theme::Dark, style);
    // The light theme is never used, but keep it aligned with the same palette
    // so system theme events cannot introduce unexpected colours.
    ctx.set_style_of(Theme::Light, ctx.style_of(Theme::Dark));
}

/// Standard flat card frame (Obsidian fill, Charcoal hairline, 12 px radius).
pub fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(OBSIDIAN)
        .stroke(Stroke::new(1.0, CHARCOAL))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(24))
}

/// Smaller inset frame for grouped settings or callouts.
pub fn inset_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(ONYX)
        .stroke(Stroke::new(1.0, CHARCOAL))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(18))
}

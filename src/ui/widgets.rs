//! Shared ONYX widgets: buttons, chips, icons, rings and layout helpers.

use crate::ui::theme::*;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, FontId, Galley, Painter, Pos2, Rect, Response,
    RichText, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use std::sync::Arc;

/// Horizontal centering helper: lays out a single column of at most
/// `max_width`, centered in the available width.
pub fn centered_column<R>(ui: &mut Ui, max_width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let avail = ui.available_width();
    let width = avail.min(max_width).max(0.0);
    let pad = ((avail - width) * 0.5).max(0.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(pad);
        ui.vertical(|ui| {
            ui.set_width(width);
            ui.set_max_width(width);
            let out = add(ui);
            out
        })
        .inner
    })
    .inner
}

pub fn tracked_galley(
    ctx: &egui::Context,
    text: &str,
    font_id: FontId,
    color: Color32,
    tracking: f32,
) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::default();
    let format = egui::TextFormat {
        font_id,
        color,
        extra_letter_spacing: tracking,
        ..Default::default()
    };
    job.append(text, 0.0, format);
    ctx.fonts_mut(|f| f.layout_job(job))
}

// ---------------------------------------------------------------------------
// Icons
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Settings,
    Check,
    Warning,
    Close,
    Image,
    Drive,
    ArrowLeft,
    ArrowRight,
    Download,
    Info,
    Refresh,
}

/// Draw a thin-line vector icon inside `rect`.
pub fn paint_icon(painter: &Painter, icon: Icon, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.5;
    let stroke = Stroke::new(1.6, color);
    let arrow_stroke = Stroke::new(1.8, color);
    match icon {
        Icon::Settings => {
            painter.circle_stroke(c, r * 0.34, stroke);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                let dir = vec2(a.cos(), a.sin());
                painter.line_segment([c + dir * r * 0.56, c + dir * r * 0.9], stroke);
            }
            painter.circle_filled(c, r * 0.1, color);
        }
        Icon::Check => {
            painter.add(Shape::line(
                vec![
                    pos2(c.x - r * 0.58, c.y + r * 0.02),
                    pos2(c.x - r * 0.14, c.y + r * 0.46),
                    pos2(c.x + r * 0.62, c.y - r * 0.42),
                ],
                arrow_stroke,
            ));
        }
        Icon::Warning => {
            let pts = vec![
                pos2(c.x, c.y - r * 0.84),
                pos2(c.x + r * 0.92, c.y + r * 0.72),
                pos2(c.x - r * 0.92, c.y + r * 0.72),
            ];
            painter.add(Shape::closed_line(pts, stroke));
            painter.line_segment(
                [pos2(c.x, c.y - r * 0.25), pos2(c.x, c.y + r * 0.24)],
                stroke,
            );
            painter.circle_filled(pos2(c.x, c.y + r * 0.49), r * 0.09, color);
        }
        Icon::Close => {
            painter.line_segment(
                [
                    pos2(c.x - r * 0.58, c.y - r * 0.58),
                    pos2(c.x + r * 0.58, c.y + r * 0.58),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    pos2(c.x + r * 0.58, c.y - r * 0.58),
                    pos2(c.x - r * 0.58, c.y + r * 0.58),
                ],
                stroke,
            );
        }
        Icon::Image => {
            let rr = Rect::from_center_size(c, vec2(r * 1.55, r * 1.25));
            painter.rect_stroke(rr, CornerRadius::same(2), stroke, StrokeKind::Inside);
            painter.add(Shape::line(
                vec![
                    pos2(rr.left() + r * 0.14, rr.bottom() - r * 0.18),
                    pos2(c.x - r * 0.12, rr.center().y - r * 0.02),
                    pos2(c.x + r * 0.08, rr.center().y + r * 0.18),
                    pos2(c.x + r * 0.24, rr.center().y + r * 0.04),
                    pos2(rr.right() - r * 0.14, rr.bottom() - r * 0.2),
                ],
                Stroke::new(1.4, color),
            ));
            painter.circle_filled(
                pos2(rr.right() - r * 0.32, rr.top() + r * 0.27),
                r * 0.11,
                color,
            );
        }
        Icon::Drive => {
            let body = Rect::from_center_size(pos2(c.x, c.y + r * 0.22), vec2(r * 0.95, r * 1.2));
            painter.rect_stroke(body, CornerRadius::same(2), stroke, StrokeKind::Inside);
            let conn_left = body.center().x - r * 0.27;
            let conn_right = body.center().x + r * 0.27;
            painter.add(Shape::line(
                vec![
                    pos2(conn_left, body.top()),
                    pos2(conn_left, c.y - r * 0.86),
                    pos2(conn_right, c.y - r * 0.86),
                    pos2(conn_right, body.top()),
                ],
                stroke,
            ));
            painter.circle_stroke(pos2(c.x, body.center().y + r * 0.18), r * 0.16, stroke);
            painter.line_segment(
                [
                    pos2(body.left() + r * 0.2, body.bottom() - r * 0.18),
                    pos2(body.left() + r * 0.4, body.bottom() - r * 0.18),
                ],
                Stroke::new(1.2, color),
            );
        }
        Icon::ArrowLeft => {
            painter.add(Shape::line(
                vec![pos2(c.x + r * 0.7, c.y), pos2(c.x - r * 0.6, c.y)],
                arrow_stroke,
            ));
            painter.add(Shape::line(
                vec![
                    pos2(c.x - r * 0.14, c.y - r * 0.46),
                    pos2(c.x - r * 0.6, c.y),
                    pos2(c.x - r * 0.14, c.y + r * 0.46),
                ],
                arrow_stroke,
            ));
        }
        Icon::ArrowRight => {
            painter.add(Shape::line(
                vec![pos2(c.x - r * 0.7, c.y), pos2(c.x + r * 0.6, c.y)],
                arrow_stroke,
            ));
            painter.add(Shape::line(
                vec![
                    pos2(c.x + r * 0.14, c.y - r * 0.46),
                    pos2(c.x + r * 0.6, c.y),
                    pos2(c.x + r * 0.14, c.y + r * 0.46),
                ],
                arrow_stroke,
            ));
        }
        Icon::Download => {
            painter.line_segment(
                [pos2(c.x, c.y - r * 0.8), pos2(c.x, c.y + r * 0.2)],
                arrow_stroke,
            );
            painter.add(Shape::line(
                vec![
                    pos2(c.x - r * 0.42, c.y - r * 0.18),
                    pos2(c.x, c.y + r * 0.24),
                    pos2(c.x + r * 0.42, c.y - r * 0.18),
                ],
                arrow_stroke,
            ));
            painter.add(Shape::line(
                vec![
                    pos2(c.x - r * 0.72, c.y + r * 0.12),
                    pos2(c.x - r * 0.72, c.y + r * 0.76),
                    pos2(c.x + r * 0.72, c.y + r * 0.76),
                    pos2(c.x + r * 0.72, c.y + r * 0.12),
                ],
                stroke,
            ));
        }
        Icon::Info => {
            painter.circle_stroke(c, r * 0.82, stroke);
            painter.circle_filled(pos2(c.x, c.y - r * 0.38), r * 0.1, color);
            painter.line_segment(
                [pos2(c.x, c.y - r * 0.08), pos2(c.x, c.y + r * 0.42)],
                stroke,
            );
        }
        Icon::Refresh => {
            let mut pts = Vec::new();
            let start = -std::f32::consts::FRAC_PI_2 * 0.55;
            let sweep = std::f32::consts::TAU * 0.78;
            let steps = 26;
            for i in 0..=steps {
                let a = start + sweep * i as f32 / steps as f32;
                pts.push(c + vec2(a.cos(), a.sin()) * r * 0.72);
            }
            painter.add(Shape::line(pts, arrow_stroke));
            let end_a = start + sweep;
            let tip = c + vec2(end_a.cos(), end_a.sin()) * r * 0.72;
            let tangent = vec2(-end_a.sin(), end_a.cos());
            let normal = vec2(end_a.cos(), end_a.sin());
            painter.add(Shape::line(
                vec![
                    tip - tangent * r * 0.42 - normal * r * 0.22,
                    tip,
                    tip - tangent * r * 0.42 + normal * r * 0.22,
                ],
                arrow_stroke,
            ));
        }
    }
}

/// The ONYX mark: a hexagonal gem outline with a solid rhombus core.
pub fn paint_logo(painter: &Painter, rect: Rect, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.5;
    let mut hex = Vec::with_capacity(6);
    for i in 0..6 {
        let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::TAU / 6.0;
        hex.push(pos2(c.x + r * 0.94 * a.cos(), c.y + r * 0.94 * a.sin()));
    }
    painter.add(Shape::closed_line(hex, Stroke::new(1.7, color)));
    let inner = vec![
        pos2(c.x, c.y - r * 0.42),
        pos2(c.x + r * 0.36, c.y),
        pos2(c.x, c.y + r * 0.42),
        pos2(c.x - r * 0.36, c.y),
    ];
    painter.add(Shape::convex_polygon(inner, color, Stroke::NONE));
}

// ---------------------------------------------------------------------------
// Buttons
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonKind {
    Primary,
    Secondary,
    Outline,
    Ghost,
}

/// Draw a custom button and return its click response.
pub fn button(ui: &mut Ui, label: &str, kind: ButtonKind, enabled: bool) -> Response {
    let font_id = font_semibold(14.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_id.clone(), WHITE);
    let (pad_x, height, min_width) = match kind {
        ButtonKind::Ghost => (12.0, 36.0, 0.0),
        _ => (22.0, 46.0, 104.0),
    };
    let width = (galley.size().x + pad_x * 2.0).max(min_width).ceil();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let hovered = enabled && response.hovered();
    let pressed = enabled && response.is_pointer_button_down_on();

    let (fill, text_color, stroke) = if !enabled {
        match kind {
            ButtonKind::Primary => (GRAPHITE, ASH, Stroke::NONE),
            ButtonKind::Secondary => (ONYX, ASH, Stroke::new(1.0, GRAPHITE)),
            ButtonKind::Outline => (Color32::TRANSPARENT, ASH, Stroke::new(1.0, GRAPHITE)),
            ButtonKind::Ghost => (Color32::TRANSPARENT, ASH, Stroke::NONE),
        }
    } else {
        match kind {
            ButtonKind::Primary => {
                if hovered || pressed {
                    (SILVER, ONYX, Stroke::NONE)
                } else {
                    (WHITE, ONYX, Stroke::NONE)
                }
            }
            ButtonKind::Secondary => {
                if pressed {
                    (DARK_GREY, WHITE, Stroke::new(1.0, SILVER))
                } else if hovered {
                    (CHARCOAL, WHITE, Stroke::new(1.0, SILVER))
                } else {
                    (GRAPHITE, WHITE, Stroke::new(1.0, DARK_GREY))
                }
            }
            ButtonKind::Outline => {
                if hovered || pressed {
                    (CHARCOAL, WHITE, Stroke::new(1.0, WHITE))
                } else {
                    (Color32::TRANSPARENT, WHITE, Stroke::new(1.0, DARK_GREY))
                }
            }
            ButtonKind::Ghost => {
                if hovered || pressed {
                    (CHARCOAL, WHITE, Stroke::NONE)
                } else {
                    (Color32::TRANSPARENT, SILVER, Stroke::NONE)
                }
            }
        }
    };

    let painter = ui.painter();
    let radius = CornerRadius::same(8);
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        font_id,
        text_color,
    );
    response
}

pub fn primary_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    button(ui, label, ButtonKind::Primary, enabled)
}

pub fn secondary_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    button(ui, label, ButtonKind::Secondary, enabled)
}

pub fn outline_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    button(ui, label, ButtonKind::Outline, enabled)
}

pub fn ghost_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    button(ui, label, ButtonKind::Ghost, enabled)
}

/// Small square icon-only button with hover fill.
pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(38.0, 38.0), Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), CHARCOAL);
    }
    let icon_rect = Rect::from_center_size(rect.center(), vec2(20.0, 20.0));
    paint_icon(
        ui.painter(),
        icon,
        icon_rect,
        if response.hovered() { WHITE } else { SILVER },
    );
    response.on_hover_text(tip)
}

/// Ghost "← Back" control with a drawn arrow.
pub fn back_link(ui: &mut Ui, label: &str) -> Response {
    let font_id = font_medium(13.5);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_id.clone(), SILVER);
    let width = 18.0 + 8.0 + galley.size().x + 20.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(8), CHARCOAL);
    }
    let color = if response.hovered() { WHITE } else { SILVER };
    let arrow_rect =
        Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y), vec2(16.0, 16.0));
    paint_icon(ui.painter(), Icon::ArrowLeft, arrow_rect, color);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_id, color);
    ui.painter().galley(
        pos2(rect.left() + 36.0, rect.center().y - galley.size().y * 0.5),
        galley,
        color,
    );
    response
}

// ---------------------------------------------------------------------------
// Chips / tags
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChipStyle {
    /// Transparent fill with a hairline border (technical metadata).
    Outline,
    /// Graphite fill with white text (normal tag).
    Solid,
    /// White fill with Onyx text (strong callout such as SIMULATION).
    Inverse,
    /// Graphite fill with ash text (protected / muted tags).
    Muted,
}

pub fn chip_size(painter: &Painter, text: &str) -> Vec2 {
    let galley = painter.layout_no_wrap(text.to_uppercase(), font_medium(10.5), WHITE);
    vec2((galley.size().x + 18.0).ceil(), 22.0)
}

/// Paint a chip with its top-left at `top_left` and return the bounds.
pub fn paint_chip(painter: &Painter, top_left: Pos2, text: &str, style: ChipStyle) -> Rect {
    let label = text.to_uppercase();
    let color = match style {
        ChipStyle::Outline => SILVER,
        ChipStyle::Solid => WHITE,
        ChipStyle::Inverse => ONYX,
        ChipStyle::Muted => ASH,
    };
    let font_id = match style {
        ChipStyle::Inverse => font_semibold(10.5),
        _ => font_medium(10.5),
    };
    let galley = painter.layout_no_wrap(label, font_id, color);
    let size = vec2((galley.size().x + 18.0).ceil(), 22.0);
    let rect = Rect::from_min_size(top_left, size);
    let radius = CornerRadius::same(6);
    match style {
        ChipStyle::Outline => {
            painter.rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, DARK_GREY),
                StrokeKind::Inside,
            );
        }
        ChipStyle::Solid => {
            painter.rect_filled(rect, radius, GRAPHITE);
        }
        ChipStyle::Inverse => {
            painter.rect_filled(rect, radius, WHITE);
        }
        ChipStyle::Muted => {
            painter.rect_filled(rect, radius, GRAPHITE);
        }
    }
    painter.galley(
        pos2(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        color,
    );
    rect
}

pub fn chip(ui: &mut Ui, text: &str, style: ChipStyle) -> Response {
    let size = chip_size(ui.painter(), text);
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    paint_chip(ui.painter(), rect.min, text, style);
    response
}

/// Draw a row of chips with tight spacing.
pub fn chip_row(ui: &mut Ui, labels: &[&str], style: ChipStyle) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
        for label in labels {
            chip(ui, label, style);
        }
    });
}

// ---------------------------------------------------------------------------
// Progress
// ---------------------------------------------------------------------------

/// Circular progress ring with a large percentage in the center.
pub fn progress_ring(
    ui: &mut Ui,
    size: f32,
    fraction: f32,
    center_top: &str,
    center_bottom: &str,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let painter = ui.painter();
    let center = rect.center();
    let radius = size * 0.5 - 16.0;
    let stroke_w = 9.0;
    painter.circle_stroke(center, radius, Stroke::new(stroke_w, CHARCOAL));
    let frac = fraction.clamp(0.0, 1.0);
    if frac > 0.0 {
        if frac >= 0.9995 {
            painter.circle_stroke(center, radius, Stroke::new(stroke_w, WHITE));
        } else {
            let start = -std::f32::consts::FRAC_PI_2;
            let end = start + frac * std::f32::consts::TAU;
            let segments = ((frac * 220.0).ceil() as usize).max(10);
            let mut pts = Vec::with_capacity(segments + 1);
            for i in 0..=segments {
                let t = i as f32 / segments as f32;
                let a = start + (end - start) * t;
                pts.push(pos2(
                    center.x + radius * a.cos(),
                    center.y + radius * a.sin(),
                ));
            }
            painter.add(Shape::line(pts, Stroke::new(stroke_w, WHITE)));
            let p_start = pos2(
                center.x + radius * start.cos(),
                center.y + radius * start.sin(),
            );
            let p_end = pos2(center.x + radius * end.cos(), center.y + radius * end.sin());
            painter.circle_filled(p_start, stroke_w * 0.5, WHITE);
            painter.circle_filled(p_end, stroke_w * 0.5, WHITE);
        }
    }
    painter.text(
        pos2(center.x, center.y - 9.0),
        Align2::CENTER_CENTER,
        center_top,
        font_semibold(40.0),
        WHITE,
    );
    painter.text(
        pos2(center.x, center.y + 26.0),
        Align2::CENTER_CENTER,
        center_bottom,
        font_medium(11.5),
        ASH,
    );
    response
}

/// Slim rounded linear progress bar.
pub fn progress_bar(ui: &mut Ui, fraction: f32, width: f32, height: f32) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let painter = ui.painter();
    let radius = CornerRadius::same((height * 0.5) as u8);
    painter.rect_filled(rect, radius, CHARCOAL);
    let frac = fraction.clamp(0.0, 1.0);
    if frac > 0.0 {
        let w = (width * frac).max(height.min(width * frac));
        let fill_rect = Rect::from_min_size(rect.min, vec2(w.clamp(height, width), height));
        let r = CornerRadius::same(((fill_rect.width().min(height) * 0.5) as u8).max(1));
        painter.rect_filled(fill_rect, r, WHITE);
    }
    response
}

// ---------------------------------------------------------------------------
// Misc
// ---------------------------------------------------------------------------

pub fn divider(ui: &mut Ui) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 1.0), Sense::hover());
    ui.painter().line_segment(
        [
            pos2(rect.left(), rect.center().y),
            pos2(rect.right(), rect.center().y),
        ],
        Stroke::new(1.0, CHARCOAL),
    );
}

pub fn hspace(ui: &mut Ui, amount: f32) {
    ui.add_space(amount);
}

/// Label with wrapping and muted color, used for notes and disclaimers.
pub fn note(ui: &mut Ui, text: &str) {
    ui.add(
        egui::Label::new(RichText::new(text).font(font(12.5)).color(ASH))
            .wrap()
            .selectable(true),
    );
}

/// Bullet-style line item with a small square marker.
pub fn bullet(ui: &mut Ui, text: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let (rect, _) = ui.allocate_exact_size(vec2(14.0, 18.0), Sense::hover());
        ui.painter().rect_filled(
            Rect::from_center_size(rect.center(), vec2(4.0, 4.0)),
            CornerRadius::same(1),
            ASH,
        );
        ui.add(
            egui::Label::new(RichText::new(text).font(font(13.0)).color(SILVER))
                .wrap()
                .selectable(true),
        );
    });
}

/// A narrow stat tile used on progress and completion screens.
pub fn stat_tile(ui: &mut Ui, label: &str, value: &str, sub: Option<&str>, width: f32) {
    let label_galley = tracked_galley(ui.ctx(), &label.to_uppercase(), font_medium(10.5), ASH, 1.1);
    let value_galley = ui
        .painter()
        .layout_no_wrap(value.to_string(), font_semibold(18.0), WHITE);
    let sub_galley = sub.map(|s| ui.painter().layout_no_wrap(s.to_string(), font(12.0), ASH));
    let mut height = 13.0 + label_galley.size().y + 7.0 + value_galley.size().y + 13.0;
    if let Some(g) = &sub_galley {
        height += 3.0 + g.size().y;
    }
    let (rect, _) = ui.allocate_exact_size(vec2(width, height.ceil()), Sense::hover());
    let painter = ui.painter();
    let radius = CornerRadius::same(10);
    painter.rect_filled(rect, radius, OBSIDIAN);
    painter.rect_stroke(rect, radius, Stroke::new(1.0, CHARCOAL), StrokeKind::Inside);
    let x = rect.left() + 16.0;
    let mut y = rect.top() + 13.0;
    painter.galley(pos2(x, y), label_galley.clone(), ASH);
    y += label_galley.size().y + 7.0;
    painter.galley(pos2(x, y), value_galley.clone(), WHITE);
    y += value_galley.size().y + 3.0;
    if let Some(g) = sub_galley {
        painter.galley(pos2(x, y), g, ASH);
    }
}

/// Standard color for a warning line, kept monochrome.
pub fn warning_text(text: impl Into<String>) -> RichText {
    RichText::new(text).font(font(13.0)).color(WHITE)
}

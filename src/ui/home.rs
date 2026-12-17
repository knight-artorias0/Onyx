//! Home screen: two source/target summary cards and the primary action.

use crate::app::{OnyxApp, state::Screen};
use crate::engine::progress::format_bytes;
use crate::platform::{PlatformKind, check_target};
use crate::ui::CONTENT_MAX_WIDTH;
use crate::ui::theme::*;
use crate::ui::widgets::*;
use egui::{
    CornerRadius, CursorIcon, Rect, Response, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2,
};

pub fn show(app: &mut OnyxApp, ui: &mut Ui) {
    ui.add_space(50.0);
    centered_column(ui, CONTENT_MAX_WIDTH, |ui| {
        // Hero.
        ui.label(eyebrow("Raw imaging utility"));
        ui.add_space(10.0);
        ui.label(heading("Write the image.\nVerify every byte.", 46.0));
        ui.add_space(14.0);
        ui.add(
            egui::Label::new(
                RichText::new(
                    "ONYX writes ISO, IMG and raw operating system images directly to \
                     removable storage, reads every byte back to prove the copy matches, \
                     and refuses to touch the disk running your system.",
                )
                .font(font(16.0))
                .color(SILVER),
            )
            .wrap(),
        );
        ui.add_space(38.0);

        // Snapshot what we need so the cards can be painted without holding
        // borrows into app state while buttons mutate it.
        let image = app.state.image.selected.as_ref().map(|sel| ImageCardInfo {
            name: truncate_filename(&sel.info.name, 34),
            format_short: sel.info.format.short().to_string(),
            format_label: sel.info.format.label().to_string(),
            size: sel.info.size,
            size_bytes: sel.info.size,
            has_hash: sel.sha256.is_some(),
            hashing: sel.hash.is_some(),
            hash_error: sel.hash_error.is_some(),
        });
        let device = app.state.devices.selected_cloned();
        let image_size = app.state.image.selected.as_ref().map(|s| s.info.size);
        let image_error = app.state.image.error.clone();
        let hash_before = app.state.settings.hash_before_flash;

        let gap = 20.0;
        let card_width = ((ui.available_width() - gap) * 0.5).floor().max(240.0);
        let mut image_clicked = false;
        let mut device_clicked = false;

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            let resp = image_card(ui, card_width, image.as_ref());
            if resp.clicked() {
                image_clicked = true;
            }
            let resp = device_card(ui, card_width, device.as_ref());
            if resp.clicked() {
                device_clicked = true;
            }
        });

        // Action area.
        ui.add_space(26.0);

        // Work out the state of the primary action.
        let mut hint = String::new();
        let mut blocked: Option<String> = None;
        if let (Some(img), Some(dev)) = (image.as_ref(), device.as_ref()) {
            if let Some(size) = image_size {
                match check_target(dev, size) {
                    Err(e) => blocked = Some(e.to_string()),
                    Ok(()) => {}
                }
            }
            if blocked.is_none() && hash_before {
                if img.hash_error {
                    blocked = Some("The image checksum failed. Choose another image.".to_string());
                } else if img.hashing || !img.has_hash {
                    hint = "Computing the image SHA-256 before flashing…".to_string();
                }
            }
            if blocked.is_none() && hint.is_empty() {
                if dev.platform == PlatformKind::Simulation {
                    hint = "Simulation target selected. You will still confirm before it starts."
                        .to_string();
                } else {
                    hint = "You will review and confirm the target before anything is written."
                        .to_string();
                }
            }
        } else if image.is_some() && image_error.is_none() {
            hint = "Source image ready. Choose a target device to continue.".to_string();
        }

        let mut cta_clicked = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            if image.is_none() {
                let label = if image_error.is_some() {
                    "Choose a valid image"
                } else {
                    "Choose an image"
                };
                if primary_button(ui, label, true).clicked() {
                    cta_clicked = true;
                }
            } else if device.is_none() {
                if primary_button(ui, "Choose a target", true).clicked() {
                    device_clicked = true;
                }
            } else if let Some(err) = blocked.as_ref() {
                // Disabled primary plus the reason beside it.
                let _ = primary_button(ui, "Cannot flash", false);
                let _ = err;
            } else if !hint.is_empty() && hint.starts_with("Computing") {
                let _ = primary_button(ui, "Checking image…", false);
            } else {
                let label = if device
                    .as_ref()
                    .map(|d| d.platform == PlatformKind::Simulation)
                    .unwrap_or(false)
                {
                    "Review simulation"
                } else {
                    "Flash image"
                };
                if primary_button(ui, label, true).clicked() {
                    cta_clicked = true;
                }
            }

            if let Some(err) = blocked.as_ref() {
                ui.add(egui::Label::new(RichText::new(err).font(font(13.0)).color(WHITE)).wrap());
            } else if let Some(err) = image_error.as_ref() {
                let first = err.lines().next().unwrap_or(err);
                ui.add(
                    egui::Label::new(RichText::new(first).font(font(13.0)).color(SILVER)).wrap(),
                );
            } else if !hint.is_empty() {
                ui.label(RichText::new(hint).font(font(13.0)).color(ASH));
            }
        });

        ui.add_space(54.0);
        divider(ui);
        ui.add_space(30.0);

        // Principles row.
        ui.spacing_mut().item_spacing.x = 36.0;
        ui.columns(3, |cols| {
            feature(
                &mut cols[0],
                "01",
                "Surgical writes",
                "Sequential, buffered raw I/O with configurable 4, 8 or 16 MiB buffers. \
                 Partial writes, retries and synchronization are handled explicitly.",
            );
            feature(
                &mut cols[1],
                "02",
                "Readback verification",
                "The target is read back and compared byte-for-byte or by SHA-256 digest. \
                 A mismatch is reported as a failure, never as success.",
            );
            feature(
                &mut cols[2],
                "03",
                "System-disk guard",
                "ONYX resolves the block devices backing /, /boot, /home and swap — \
                 including LVM, DM and MD — and refuses to write to them.",
            );
        });

        ui.add_space(42.0);
        let platform = PlatformKind::current();
        let ver = env!("CARGO_PKG_VERSION");
        let footer = format!(
            "ONYX {}  ·  {}  ·  Authorization via {}",
            ver,
            platform.label(),
            platform.authorization_label()
        );
        ui.label(RichText::new(footer).font(font(12.0)).color(ASH));

        // Handle clicks after rendering so no state is borrowed during paint.
        if image_clicked {
            app.go_to_image();
        } else if device_clicked {
            if app.state.image.selected.is_some() {
                app.go_to_device();
            } else {
                app.go_to_image();
                app.notice_info("Choose a source image first, then pick a target device.");
            }
        } else if cta_clicked && app.state.image.selected.is_none() {
            app.go_to_image();
        } else if cta_clicked {
            if let Some(dev) = device.clone() {
                app.request_confirmation(dev);
            } else {
                app.go_to_device();
            }
        }

        // Avoid unused warning while keeping the enum import meaningful for
        // future screen links.
        let _ = Screen::Home;
    });
}

struct ImageCardInfo {
    name: String,
    format_short: String,
    format_label: String,
    size: u64,
    size_bytes: u64,
    has_hash: bool,
    hashing: bool,
    hash_error: bool,
}

fn truncate_filename(name: &str, max_chars: usize) -> String {
    let count = name.chars().count();
    if count <= max_chars {
        return name.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let head = (keep * 2) / 3;
    let tail = keep - head;
    let start: String = name.chars().take(head).collect();
    let end: String = name
        .chars()
        .rev()
        .take(tail)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{start}…{end}")
}

fn image_card(ui: &mut Ui, width: f32, info: Option<&ImageCardInfo>) -> Response {
    let height = 196.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    let radius = CornerRadius::same(12);
    let fill = if hovered { GRAPHITE } else { OBSIDIAN };
    let stroke = if hovered {
        Stroke::new(1.0, SILVER)
    } else if info.is_some() {
        Stroke::new(1.0, DARK_GREY)
    } else {
        Stroke::new(1.0, CHARCOAL)
    };
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);

    let pad = 24.0;
    let icon_box = Rect::from_min_size(pos2(rect.left() + pad, rect.top() + pad), vec2(40.0, 40.0));
    painter.rect_filled(icon_box, CornerRadius::same(10), CHARCOAL);
    paint_icon(
        painter,
        Icon::Image,
        Rect::from_center_size(icon_box.center(), vec2(22.0, 22.0)),
        if info.is_some() { WHITE } else { SILVER },
    );

    let step = tracked_galley(ui.ctx(), "01 / SOURCE", font_medium(10.5), ASH, 1.2);
    painter.galley(
        pos2(rect.right() - pad - step.size().x, rect.top() + pad + 6.0),
        step,
        ASH,
    );

    let title = painter.layout_no_wrap("Source image".to_string(), font_semibold(18.0), WHITE);
    painter.galley(
        pos2(rect.left() + pad, rect.top() + pad + 40.0 + 16.0),
        title.clone(),
        WHITE,
    );

    let content_x = rect.left() + pad;
    let content_w = width - pad * 2.0;
    let mut y = rect.top() + pad + 40.0 + 16.0 + title.size().y + 10.0;

    if let Some(info) = info {
        let name = painter.layout(
            ellipsize(&info.name, 48),
            font_medium(14.0),
            WHITE,
            content_w,
        );
        painter.galley(pos2(content_x, y), name.clone(), WHITE);
        y += name.size().y + 8.0;
        if y + 22.0 < rect.bottom() - pad - 24.0 {
            let chip_rect = paint_chip(
                painter,
                pos2(content_x, y),
                &info.format_short,
                ChipStyle::Solid,
            );
            let meta = painter.layout_no_wrap(
                format!("{}  ·  {}", info.format_label, format_bytes(info.size)),
                font(12.5),
                SILVER,
            );
            painter.galley(
                pos2(
                    chip_rect.right() + 10.0,
                    chip_rect.center().y - meta.size().y * 0.5,
                ),
                meta,
                SILVER,
            );
            let _ = info.size_bytes;
        }
    } else {
        let placeholder = painter.layout(
            "No image selected. Choose an .iso, .img or raw disk image — or drag one onto this window."
                .to_string(),
            font(13.5),
            ASH,
            content_w,
        );
        painter.galley(pos2(content_x, y), placeholder, ASH);
    }

    // Bottom action line.
    let action = if info.is_some() {
        "Change image"
    } else {
        "Choose image"
    };
    let action_color = if hovered { WHITE } else { SILVER };
    let action_galley = painter.layout_no_wrap(action.to_string(), font_medium(13.0), action_color);
    let action_y = rect.bottom() - pad - action_galley.size().y * 0.5 - 2.0;
    painter.galley(
        pos2(content_x, action_y - action_galley.size().y * 0.5),
        action_galley.clone(),
        action_color,
    );
    let arrow_rect = Rect::from_center_size(
        pos2(content_x + action_galley.size().x + 14.0, action_y),
        vec2(14.0, 14.0),
    );
    paint_icon(painter, Icon::ArrowRight, arrow_rect, action_color);

    // Small checksum status at bottom right when relevant.
    if let Some(info) = info {
        let status = if info.hash_error {
            Some("Checksum failed")
        } else if info.hashing {
            Some("Hashing…")
        } else if info.has_hash {
            Some("SHA-256 ready")
        } else {
            None
        };
        if let Some(status) = status {
            let g = painter.layout_no_wrap(status.to_string(), font(11.5), ASH);
            painter.galley(
                pos2(rect.right() - pad - g.size().x, action_y - g.size().y * 0.5),
                g,
                ASH,
            );
        }
    }
    response
}

fn device_card(ui: &mut Ui, width: f32, device: Option<&crate::platform::Device>) -> Response {
    let height = 196.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    let hovered = response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let painter = ui.painter();
    let radius = CornerRadius::same(12);
    let fill = if hovered { GRAPHITE } else { OBSIDIAN };
    let stroke = if hovered {
        Stroke::new(1.0, SILVER)
    } else if device.is_some() {
        Stroke::new(1.0, DARK_GREY)
    } else {
        Stroke::new(1.0, CHARCOAL)
    };
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);

    let pad = 24.0;
    let icon_box = Rect::from_min_size(pos2(rect.left() + pad, rect.top() + pad), vec2(40.0, 40.0));
    painter.rect_filled(icon_box, CornerRadius::same(10), CHARCOAL);
    paint_icon(
        painter,
        Icon::Drive,
        Rect::from_center_size(icon_box.center(), vec2(22.0, 22.0)),
        if device.is_some() { WHITE } else { SILVER },
    );

    let step = tracked_galley(ui.ctx(), "02 / TARGET", font_medium(10.5), ASH, 1.2);
    painter.galley(
        pos2(rect.right() - pad - step.size().x, rect.top() + pad + 6.0),
        step,
        ASH,
    );

    let title = painter.layout_no_wrap("Target device".to_string(), font_semibold(18.0), WHITE);
    painter.galley(
        pos2(rect.left() + pad, rect.top() + pad + 40.0 + 16.0),
        title.clone(),
        WHITE,
    );

    let content_x = rect.left() + pad;
    let content_w = width - pad * 2.0;
    let mut y = rect.top() + pad + 40.0 + 16.0 + title.size().y + 10.0;

    if let Some(dev) = device {
        let name = painter.layout(
            ellipsize(&dev.name, 44),
            font_medium(14.0),
            WHITE,
            content_w,
        );
        painter.galley(pos2(content_x, y), name.clone(), WHITE);
        y += name.size().y + 8.0;
        if y + 22.0 < rect.bottom() - pad - 24.0 {
            let chip_rect = paint_chip(
                painter,
                pos2(content_x, y),
                dev.media_kind().label(),
                if dev.platform == PlatformKind::Simulation {
                    ChipStyle::Inverse
                } else {
                    ChipStyle::Solid
                },
            );
            let meta = painter.layout_no_wrap(
                format!(
                    "{}  ·  {}  ·  {}",
                    format_bytes(dev.size_bytes),
                    dev.bus_link_label(),
                    dev.node_label()
                ),
                font(12.5),
                SILVER,
            );
            painter.galley(
                pos2(
                    chip_rect.right() + 10.0,
                    chip_rect.center().y - meta.size().y * 0.5,
                ),
                meta,
                SILVER,
            );
        }
    } else {
        let placeholder = painter.layout(
            "No target selected. ONYX only offers removable or external storage — never internal system disks."
                .to_string(),
            font(13.5),
            ASH,
            content_w,
        );
        painter.galley(pos2(content_x, y), placeholder, ASH);
    }

    let action = if device.is_some() {
        "Change target"
    } else {
        "Choose target"
    };
    let action_color = if hovered { WHITE } else { SILVER };
    let action_galley = painter.layout_no_wrap(action.to_string(), font_medium(13.0), action_color);
    let action_y = rect.bottom() - pad - action_galley.size().y * 0.5 - 2.0;
    painter.galley(
        pos2(content_x, action_y - action_galley.size().y * 0.5),
        action_galley.clone(),
        action_color,
    );
    let arrow_rect = Rect::from_center_size(
        pos2(content_x + action_galley.size().x + 14.0, action_y),
        vec2(14.0, 14.0),
    );
    paint_icon(painter, Icon::ArrowRight, arrow_rect, action_color);

    response
}

fn ellipsize(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let head = (keep * 2) / 3;
    let tail = keep - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text
        .chars()
        .rev()
        .take(tail)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    format!("{start}…{end}")
}

fn feature(ui: &mut Ui, number: &str, title: &str, body: &str) {
    ui.label(RichText::new(number).font(font_mono(11.0)).color(ASH));
    ui.add_space(4.0);
    ui.label(heading(title, 16.0));
    ui.add_space(4.0);
    ui.add(egui::Label::new(RichText::new(body).font(font(13.0)).color(ASH)).wrap());
}

//! ONYX desktop interface.
//!
//! Every screen is drawn from a small set of monochrome components. The UI
//! never writes to a device itself: it inspects, validates and then hands an
//! explicit, confirmed request to the job runner / privileged helper.

pub mod completion;
pub mod device_selector;
pub mod flashing;
pub mod home;
pub mod image_selector;
pub mod settings;
pub mod theme;
pub mod widgets;

use crate::app::{OnyxApp, state::*};
use crate::engine::verify::VerifyMode;
use crate::platform::PlatformKind;
use crate::ui::theme::*;
use crate::ui::widgets::*;
use egui::{
    Align, Align2, CornerRadius, CursorIcon, Layout, Margin, Rect, RichText, Sense, Stroke, Ui,
    pos2, vec2,
};

const CONTENT_MAX_WIDTH: f32 = 1040.0;

pub fn show(app: &mut OnyxApp, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(ONYX).inner_margin(Margin::ZERO))
        .show(ui, |ui| {
            draw_header(app, ui);
            draw_notice(app, ui);
            let remaining = ui.available_height();
            egui::ScrollArea::vertical()
                .id_salt("onyx-main-scroll")
                .max_height(remaining.max(0.0))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    match app.state.screen {
                        Screen::Home => home::show(app, ui),
                        Screen::Image => image_selector::show(app, ui),
                        Screen::Device => device_selector::show(app, ui),
                        Screen::Flashing => flashing::show_flashing(app, ui),
                        Screen::Verification => flashing::show_verification(app, ui),
                        Screen::Completion => completion::show(app, ui),
                        Screen::Settings => settings::show(app, ui),
                    }
                    ui.add_space(56.0);
                });
        });

    draw_confirm_modal(app, &ctx);
    draw_drop_overlay(app, &ctx);
}

fn draw_header(app: &mut OnyxApp, ui: &mut Ui) {
    let full_w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(full_w, 68.0), Sense::hover());
    let painter = ui.painter().clone();
    painter.line_segment(
        [
            pos2(rect.left(), rect.bottom() - 0.5),
            pos2(rect.right(), rect.bottom() - 0.5),
        ],
        Stroke::new(1.0, CHARCOAL),
    );

    let content_w = (rect.width() - 64.0).clamp(0.0, CONTENT_MAX_WIDTH);
    let content_left = rect.center().x - content_w * 0.5;
    let content_right = content_left + content_w;
    let cy = rect.center().y;
    let active = !app.state.job_active();

    let word_galley = tracked_galley(ui.ctx(), "ONYX", font_semibold(20.0), WHITE, 3.6);
    let mark_size = 26.0;
    let logo_rect = Rect::from_min_max(
        pos2(content_left - 6.0, cy - 22.0),
        pos2(
            content_left + mark_size + 10.0 + word_galley.size().x + 8.0,
            cy + 22.0,
        ),
    );
    let logo_sense = if active {
        Sense::click()
    } else {
        Sense::hover()
    };
    let logo_response = ui.interact(logo_rect, ui.scope_id().with("onyx-logo"), logo_sense);
    let logo_hovered = active && logo_response.hovered();
    if logo_hovered {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    if active && logo_response.clicked() {
        app.navigate_home();
    }

    let mark_rect = Rect::from_center_size(
        pos2(content_left + mark_size * 0.5, cy),
        vec2(mark_size, mark_size),
    );
    paint_logo(
        &painter,
        mark_rect,
        if logo_hovered || !active {
            WHITE
        } else {
            SILVER
        },
    );
    painter.galley(
        pos2(
            content_left + mark_size + 10.0,
            cy - word_galley.size().y * 0.5,
        ),
        word_galley,
        WHITE,
    );

    if app.state.job_active() {
        let simulated = app.state.job.as_ref().map(|j| j.simulated).unwrap_or(false);
        let (label, style) = if simulated {
            ("SIMULATION", ChipStyle::Inverse)
        } else {
            ("FLASHING", ChipStyle::Outline)
        };
        let size = chip_size(&painter, label);
        let top_left = pos2(content_right - size.x, cy - size.y * 0.5);
        paint_chip(&painter, top_left, label, style);
    } else {
        let version = format!("v{}", env!("CARGO_PKG_VERSION"));
        let version_galley = painter.layout_no_wrap(version, font(12.0), ASH);
        let settings_rect =
            Rect::from_center_size(pos2(content_right - 19.0, cy), vec2(38.0, 38.0));
        let settings_response = ui.interact(
            settings_rect,
            ui.scope_id().with("onyx-settings"),
            Sense::click(),
        );
        let settings_hovered = settings_response.hovered();
        if settings_hovered {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if settings_response.clicked() {
            app.open_settings();
        }
        if app.state.screen == Screen::Settings || settings_hovered {
            painter.rect_filled(settings_rect, CornerRadius::same(8), CHARCOAL);
        }
        let icon_rect = Rect::from_center_size(settings_rect.center(), vec2(20.0, 20.0));
        paint_icon(
            &painter,
            Icon::Settings,
            icon_rect,
            if settings_hovered || app.state.screen == Screen::Settings {
                WHITE
            } else {
                SILVER
            },
        );
        let vx = settings_rect.left() - 14.0;
        painter.galley(
            pos2(
                vx - version_galley.size().x,
                cy - version_galley.size().y * 0.5,
            ),
            version_galley,
            ASH,
        );
    }
}

fn draw_notice(app: &mut OnyxApp, ui: &mut Ui) {
    let Some(notice) = app.state.notice.clone() else {
        return;
    };
    ui.add_space(14.0);
    centered_column(ui, CONTENT_MAX_WIDTH, |ui| {
        let is_error = notice.kind == NoticeKind::Error;
        egui::Frame::new()
            .fill(GRAPHITE)
            .stroke(Stroke::new(1.0, if is_error { SILVER } else { DARK_GREY }))
            .corner_radius(CornerRadius::same(10))
            .inner_margin(Margin::symmetric(16, 12))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (icon_rect, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                    paint_icon(
                        ui.painter(),
                        if is_error { Icon::Warning } else { Icon::Info },
                        icon_rect,
                        if is_error { WHITE } else { SILVER },
                    );
                    ui.add(
                        egui::Label::new(RichText::new(&notice.text).font(font(13.5)).color(WHITE))
                            .wrap(),
                    );
                });
            });
    });
}

/// Centered page heading block used at the top of most screens.
pub fn page_heading(ui: &mut Ui, label: &str, title: &str, subtitle: &str) {
    ui.label(eyebrow(label));
    ui.add_space(8.0);
    ui.label(heading(title, 34.0));
    if !subtitle.is_empty() {
        ui.add_space(8.0);
        ui.add(egui::Label::new(RichText::new(subtitle).font(font(15.0)).color(SILVER)).wrap());
    }
}

/// Draw the destructive confirmation modal if one is pending.
fn draw_confirm_modal(app: &mut OnyxApp, ctx: &egui::Context) {
    let Some(mut confirm) = app.state.confirm.take() else {
        return;
    };
    let mut close = false;
    let mut start = false;
    let phrase = confirm.device.confirmation_phrase();
    let simulation = confirm.device.platform == PlatformKind::Simulation;
    let typed_ok = confirm.typed.trim() == phrase;
    let can_start = typed_ok && confirm.acknowledged;

    let response = egui::Modal::new(egui::Id::unique("onyx-confirm-modal"))
        .backdrop_color(egui::Color32::from_rgba_unmultiplied(0, 0, 0, 180))
        .frame(
            egui::Frame::new()
                .fill(OBSIDIAN)
                .stroke(Stroke::new(1.0, DARK_GREY))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(Margin::same(28)),
        )
        .show(ctx, |ui| {
            ui.set_width(540.0);
            ui.spacing_mut().item_spacing = vec2(12.0, 10.0);

            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (icon_rect, _) =
                    ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                paint_icon(ui.painter(), Icon::Warning, icon_rect, WHITE);
                ui.label(eyebrow("Destructive action"));
            });
            ui.add_space(6.0);
            ui.label(heading("Overwrite this device?", 27.0));
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "ONYX will first format {} by clearing its existing \
                         partition tables and filesystem signatures, then write \
                         the selected image raw. Existing partitions, filesystems \
                         and every byte of data on this device will be permanently \
                         destroyed.",
                        confirm.device.name
                    ))
                    .font(font(14.0))
                    .color(SILVER),
                )
                .wrap(),
            );
            ui.add_space(4.0);

            // Device summary.
            egui::Frame::new()
                .fill(ONYX)
                .stroke(Stroke::new(1.0, CHARCOAL))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(508.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(&confirm.device.name)
                                .font(font_semibold(15.0))
                                .color(WHITE),
                        );
                    });
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        chip(
                            ui,
                            &format_bytes_label(confirm.device.size_bytes),
                            ChipStyle::Solid,
                        );
                        chip(ui, &confirm.device.bus_link_label(), ChipStyle::Outline);
                        chip(
                            ui,
                            confirm.device.media_kind().label(),
                            ChipStyle::Outline,
                        );
                        chip(
                            ui,
                            &confirm.device.node_label(),
                            ChipStyle::Outline,
                        );
                    });
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(confirm.device.identifier_label())
                            .font(font_mono(12.0))
                            .color(ASH),
                    );
                    if confirm.device.slow_usb() {
                        ui.add_space(6.0);
                        let label = confirm
                            .device
                            .link_label()
                            .unwrap_or_else(|| "USB 2.0".to_string());
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!(
                                    "{label} link — write speed is limited by the drive \
                                     itself; multi-gigabyte images can take several minutes."
                                ))
                                .font(font(12.5))
                                .color(ASH),
                            )
                            .wrap(),
                        );
                    }
                    if let Some(image) = app.state.image.selected.as_ref() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(format!(
                                "Image: {}  ({} bytes)",
                                image.info.name, image.info.size
                            ))
                            .font(font(12.5))
                            .color(SILVER),
                        );
                    }
                    if simulation {
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(
                                "Simulation target: ONYX writes to a temporary file. \
                                 No physical device is modified.",
                            )
                            .font(font(12.5))
                            .color(SILVER),
                        );
                    } else {
                        let mounted = confirm.device.mounted_volumes();
                        let swaps = confirm.device.swap_volumes();
                        if !mounted.is_empty() || !swaps.is_empty() {
                            ui.add_space(8.0);
                            let mut parts = Vec::new();
                            if !mounted.is_empty() {
                                parts.push(format!(
                                    "{} mounted volume(s) will be unmounted",
                                    mounted.len()
                                ));
                            }
                            if !swaps.is_empty() {
                                parts.push(format!(
                                    "{} active swap area(s) will be disabled",
                                    swaps.len()
                                ));
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(parts.join("; ") + ".")
                                        .font(font(12.5))
                                        .color(SILVER),
                                )
                                .wrap(),
                            );
                        }
                    }
                });

            ui.add_space(4.0);
            let fallback_verify = if app.state.settings.verify_mode == VerifyMode::None {
                VerifyMode::ByteForByte
            } else {
                app.state.settings.verify_mode
            };
            let mut verify_on = confirm.verify != VerifyMode::None;
            if ui
                .checkbox(
                    &mut verify_on,
                    RichText::new("Verify the write after flashing")
                        .font(font(13.5))
                        .color(WHITE),
                )
                .changed()
            {
                confirm.verify = if verify_on {
                    fallback_verify
                } else {
                    VerifyMode::None
                };
            }
            ui.add(
                egui::Label::new(
                    RichText::new(match confirm.verify {
                        VerifyMode::None => {
                            "Fastest: write and synchronize only. Skips the full readback \
                             pass, so a write error may go unnoticed."
                        }
                        VerifyMode::Checksum => {
                            "Read the target back and compare SHA-256 checksums. Adds one \
                             full readback pass, which can take minutes on USB 2.0 drives."
                        }
                        VerifyMode::ByteForByte => {
                            "Recommended: read every byte back and compare it with the source. \
                             Adds one full readback pass, which can take minutes on USB 2.0 drives."
                        }
                    })
                    .font(font(12.5))
                    .color(ASH),
                )
                .wrap(),
            );

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(secondary("Type"));
                ui.label(
                    RichText::new(&phrase)
                        .font(font_mono(15.0))
                        .color(WHITE),
                );
                ui.label(secondary("to confirm:"));
            });
            let old_text = confirm.typed.clone();
            let edit = ui.add(
                egui::TextEdit::singleline(&mut confirm.typed)
                    .id(egui::Id::unique("onyx-confirm-input"))
                    .hint_text(RichText::new(&phrase).font(font_mono(14.0)).color(ASH))
                    .font(font_mono(15.0))
                    .margin(Margin::symmetric(12, 10))
                    .desired_width(f32::INFINITY),
            );
            if confirm.focus_pending {
                edit.request_focus();
                confirm.focus_pending = false;
            }
            if confirm.typed != old_text {
                confirm.error = None;
            }

            let check = ui.checkbox(
                &mut confirm.acknowledged,
                RichText::new(
                    "I understand that the device will be formatted first, that this action is irreversible, and that all data on this device will be lost.",
                )
                .font(font(13.0))
                .color(SILVER),
            );
            if check.changed() && confirm.acknowledged {
                // no-op; kept for symmetry / future focus handling
            }

            if let Some(err) = confirm.error.as_ref() {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (icon_rect, _) =
                        ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                    paint_icon(ui.painter(), Icon::Warning, icon_rect, WHITE);
                    ui.add(
                        egui::Label::new(
                            RichText::new(err)
                                .font(font(13.0))
                                .color(WHITE),
                        )
                        .wrap(),
                    );
                });
            }

            ui.add_space(6.0);
            divider(ui);
            ui.add_space(2.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let primary_label = if simulation {
                    "Run simulation"
                } else {
                    "Flash device"
                };
                let primary = primary_button(ui, primary_label, can_start);
                if primary.clicked() && can_start {
                    start = true;
                }
                let cancel = secondary_button(ui, "Cancel", true);
                if cancel.clicked() {
                    close = true;
                }
            });
        });

    if response.should_close() {
        close = true;
    }

    if start {
        match app.start_flash_with_verify(confirm.device.clone(), Some(confirm.verify)) {
            Ok(()) => {
                // `start_flash` already cleared the pending confirmation and
                // moved to the flashing screen.
                return;
            }
            Err(e) => {
                confirm.error = Some(e);
            }
        }
    }
    if close {
        app.state.confirm = None;
    } else {
        app.state.confirm = Some(confirm);
    }
}

fn draw_drop_overlay(app: &OnyxApp, ctx: &egui::Context) {
    if !app.state.show_drop_overlay {
        return;
    }
    egui::Area::new(egui::Id::unique("onyx-drop-overlay"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(OBSIDIAN)
                .stroke(Stroke::new(1.0, WHITE))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(28, 20))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let (icon_rect, _) =
                            ui.allocate_exact_size(vec2(22.0, 22.0), Sense::hover());
                        paint_icon(ui.painter(), Icon::Image, icon_rect, WHITE);
                        ui.label(
                            RichText::new("Drop an image file to inspect it")
                                .font(font_medium(15.0))
                                .color(WHITE),
                        );
                    });
                });
        });
}

/// Decimal byte label used in compact UI chips ("32.0 GB").
pub fn format_bytes_label(bytes: u64) -> String {
    crate::engine::progress::format_bytes(bytes)
}

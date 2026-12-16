//! Completion screen for successful, cancelled and failed operations.

use crate::app::{OnyxApp, state::JobOutcome};
use crate::engine::progress::{format_bytes, format_duration, format_speed};
use crate::engine::verify::{VerificationReport, VerifyMode};
use crate::platform::PlatformKind;
use crate::ui::theme::*;
use crate::ui::widgets::*;
use crate::ui::{CONTENT_MAX_WIDTH, page_heading};
use egui::{Align, CornerRadius, Layout, Margin, RichText, Sense, Stroke, Ui, vec2};
use std::time::Duration;

const RESULT_MAX_WIDTH: f32 = 880.0;

struct CompletionView {
    outcome: JobOutcome,
    image_name: String,
    image_size: u64,
    target_name: String,
    target_node: String,
    target_bus: String,
    target_size: u64,
    simulated: bool,
}

pub fn show(app: &mut OnyxApp, ui: &mut Ui) {
    let view = app.state.job.as_ref().and_then(|job| {
        let outcome = job.outcome.clone()?;
        Some(CompletionView {
            outcome,
            image_name: job.image_name.clone(),
            image_size: job.image_size,
            target_name: job.target.name.clone(),
            target_node: job.target.node_label(),
            target_bus: job.target.bus.label().to_string(),
            target_size: job.target.size_bytes,
            simulated: job.simulated || job.target.platform == PlatformKind::Simulation,
        })
    });

    let Some(view) = view else {
        ui.add_space(48.0);
        centered_column(ui, CONTENT_MAX_WIDTH, |ui| {
            page_heading(
                ui,
                "Result",
                "No result to show",
                "Start a new operation from the home screen.",
            );
            ui.add_space(24.0);
            if primary_button(ui, "Go to home", true).clicked() {
                app.navigate_home();
            }
        });
        return;
    };

    let mut home = false;
    let mut flash_another = false;
    let mut try_again = false;
    let mut copy_request: Option<String> = None;

    ui.add_space(40.0);
    centered_column(ui, RESULT_MAX_WIDTH, |ui| match &view.outcome {
        JobOutcome::Complete { report } => {
            status_badge(ui, Icon::Check, true);
            ui.add_space(14.0);
            ui.vertical_centered(|ui| {
                ui.label(eyebrow("Step 05 / Complete"));
                ui.add_space(8.0);
                let verified = matches!(
                    report.verification.as_ref().map(|v| v.mode),
                    Some(VerifyMode::ByteForByte) | Some(VerifyMode::Checksum)
                );
                let title = if verified {
                    "Write complete and verified"
                } else {
                    "Write complete"
                };
                ui.label(heading(title, 32.0));
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{} was written to {}.",
                            view.image_name, view.target_name
                        ))
                        .font(font(15.0))
                        .color(SILVER),
                    )
                    .wrap(),
                );
            });
            ui.add_space(22.0);

            if view.simulated {
                banner(
                    ui,
                    ChipStyle::Inverse,
                    "Simulation",
                    "This was a simulation. The temporary target file was removed and no \
                     physical device was modified.",
                );
                ui.add_space(16.0);
            }

            // Summary card.
            card_section(ui, "Write report", |ui| {
                summary_row(
                    ui,
                    "Source image",
                    &format!("{}  ·  {}", view.image_name, format_bytes(view.image_size)),
                );
                summary_row(
                    ui,
                    "Target",
                    &format!(
                        "{}  ·  {}  ·  {}  ·  {}",
                        view.target_name,
                        view.target_node,
                        view.target_bus,
                        format_bytes(view.target_size)
                    ),
                );
                summary_row(
                    ui,
                    "Bytes written",
                    &format!(
                        "{}  ({} bytes)",
                        format_bytes(report.bytes_written),
                        report.bytes_written
                    ),
                );
                summary_row(
                    ui,
                    "Elapsed",
                    &format_duration(Duration::from_secs_f64(report.elapsed_secs)),
                );
                summary_row(ui, "Average speed", &format_speed(report.average_bps));
                summary_row(
                    ui,
                    "Verification mode",
                    &match report.verification.as_ref() {
                        Some(v) => v.mode.label(),
                        None => "Off (skipped)",
                    },
                );

                ui.add_space(10.0);
                divider(ui);
                ui.add_space(12.0);

                match report.source_sha256.as_deref() {
                    Some(hash) => {
                        hash_row(ui, "Source SHA-256", hash, &mut copy_request);
                        if let Some(v) = report.verification.as_ref() {
                            if !v.source_sha256.is_empty() {
                                if v.source_sha256 != hash {
                                    hash_row(
                                        ui,
                                        "Verified source SHA-256",
                                        &v.source_sha256,
                                        &mut copy_request,
                                    );
                                }
                            }
                        }
                    }
                    None => {
                        summary_row(ui, "Source SHA-256", "Not computed");
                    }
                }
                if let Some(v) = report.verification.as_ref() {
                    if !v.target_sha256.is_empty() {
                        hash_row(ui, "Target SHA-256", &v.target_sha256, &mut copy_request);
                    }
                }
            });

            ui.add_space(16.0);

            // Verification result card.
            match report.verification.as_ref() {
                Some(v) => verification_card(ui, v),
                None => {
                    egui::Frame::new()
                        .fill(ONYX)
                        .stroke(Stroke::new(1.0, DARK_GREY))
                        .corner_radius(CornerRadius::same(12))
                        .inner_margin(Margin::same(18))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let (icon_rect, _) =
                                    ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                                paint_icon(ui.painter(), Icon::Warning, icon_rect, WHITE);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(
                                            "Readback verification was turned off. A completed \
                                             write does not prove the data reads back correctly. \
                                             Enable verification in Settings for future writes.",
                                        )
                                        .font(font(13.0))
                                        .color(SILVER),
                                    )
                                    .wrap(),
                                );
                            });
                        });
                }
            }

            ui.add_space(18.0);
            bootability_note(ui);
            ui.add_space(24.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if primary_button(ui, "Flash another", true).clicked() {
                    flash_another = true;
                }
                if secondary_button(ui, "Home", true).clicked() {
                    home = true;
                }
            });
        }
        JobOutcome::Cancelled {
            message,
            hint,
            code,
            bytes_written,
        } => {
            status_badge(ui, Icon::Close, false);
            ui.add_space(14.0);
            ui.vertical_centered(|ui| {
                ui.label(eyebrow("Result / Cancelled"));
                ui.add_space(8.0);
                ui.label(heading("Operation cancelled", 32.0));
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(RichText::new(message).font(font(15.0)).color(SILVER)).wrap(),
                );
            });
            ui.add_space(22.0);

            card_section(ui, "What happened", |ui| {
                summary_row(
                    ui,
                    "Source image",
                    &format!("{}  ·  {}", view.image_name, format_bytes(view.image_size)),
                );
                summary_row(
                    ui,
                    "Target",
                    &format!(
                        "{}  ·  {}  ·  {}",
                        view.target_name, view.target_node, view.target_bus
                    ),
                );
                summary_row(
                    ui,
                    "Bytes written before stopping",
                    &match bytes_written {
                        Some(n) => format!("{}  ({} bytes)", format_bytes(*n), n),
                        None => "Not reported".to_string(),
                    },
                );
                summary_row(ui, "Result code", code);
                ui.add_space(8.0);
                divider(ui);
                ui.add_space(10.0);
                ui.add(egui::Label::new(RichText::new(hint).font(font(13.0)).color(SILVER)).wrap());
            });

            ui.add_space(16.0);
            warning_card(
                ui,
                "A cancelled write can leave the target with a partial image. It may no \
                 longer be bootable or mountable. Running the write again with the same image \
                 overwrites it from the start.",
            );

            ui.add_space(24.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if primary_button(ui, "Try again", true).clicked() {
                    try_again = true;
                }
                if secondary_button(ui, "Home", true).clicked() {
                    home = true;
                }
            });
        }
        JobOutcome::Failed {
            message,
            hint,
            code,
            bytes_written,
        } => {
            status_badge(ui, Icon::Warning, false);
            ui.add_space(14.0);
            ui.vertical_centered(|ui| {
                ui.label(eyebrow("Result / Failed"));
                ui.add_space(8.0);
                ui.label(heading("The operation did not finish", 32.0));
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(RichText::new(message).font(font(15.0)).color(SILVER)).wrap(),
                );
            });
            ui.add_space(22.0);

            card_section(ui, "Failure details", |ui| {
                summary_row(
                    ui,
                    "Source image",
                    &format!("{}  ·  {}", view.image_name, format_bytes(view.image_size)),
                );
                summary_row(
                    ui,
                    "Target",
                    &format!(
                        "{}  ·  {}  ·  {}",
                        view.target_name, view.target_node, view.target_bus
                    ),
                );
                summary_row(
                    ui,
                    "Bytes written before failing",
                    &match bytes_written {
                        Some(n) => format!("{}  ({} bytes)", format_bytes(*n), n),
                        None => "Not reported".to_string(),
                    },
                );
                summary_row(ui, "Result code", code);
                ui.add_space(8.0);
                divider(ui);
                ui.add_space(10.0);
                ui.add(egui::Label::new(RichText::new(hint).font(font(13.0)).color(SILVER)).wrap());
            });

            ui.add_space(16.0);
            warning_card(
                ui,
                "The target may contain a partial or corrupted image and must not be treated \
                 as a valid boot device. Re-select the target and try again with the same image \
                 to overwrite it completely.",
            );

            ui.add_space(24.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                if primary_button(ui, "Try again", true).clicked() {
                    try_again = true;
                }
                if secondary_button(ui, "Home", true).clicked() {
                    home = true;
                }
            });
        }
    });

    if let Some(text) = copy_request {
        ui.ctx().copy_text(text);
        app.notice_info("SHA-256 copied to the clipboard.");
    }
    if home {
        app.navigate_home();
    } else if flash_another {
        app.flash_another();
    } else if try_again {
        app.retry_with_another_target();
    }
}

fn status_badge(ui: &mut Ui, icon: Icon, success: bool) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 78.0), Sense::hover());
    let center = egui::pos2(rect.center().x, rect.center().y);
    let painter = ui.painter();
    painter.circle_filled(center, 37.0, if success { GRAPHITE } else { OBSIDIAN });
    painter.circle_stroke(
        center,
        36.0,
        Stroke::new(1.5, if success { SILVER } else { DARK_GREY }),
    );
    paint_icon(
        painter,
        icon,
        egui::Rect::from_center_size(center, vec2(32.0, 32.0)),
        WHITE,
    );
}

fn card_section(ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(OBSIDIAN)
        .stroke(Stroke::new(1.0, CHARCOAL))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(22))
        .show(ui, |ui| {
            ui.label(eyebrow(label));
            ui.add_space(10.0);
            add(ui);
        });
}

fn summary_row(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            vec2(170.0, 20.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(egui::Label::new(RichText::new(label).font(font(12.5)).color(ASH)).wrap());
            },
        );
        ui.add(egui::Label::new(RichText::new(value).font(font_medium(13.5)).color(WHITE)).wrap());
    });
    ui.add_space(6.0);
}

fn hash_row(ui: &mut Ui, label: &str, hash: &str, copy_request: &mut Option<String>) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            vec2(170.0, 20.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(egui::Label::new(RichText::new(label).font(font(12.5)).color(ASH)).wrap());
            },
        );
        ui.add(
            egui::Label::new(RichText::new(hash).font(font_mono(12.0)).color(SILVER))
                .wrap()
                .selectable(true),
        );
    });
    ui.horizontal(|ui| {
        ui.add_space(170.0);
        if ghost_button(ui, "Copy SHA-256", true).clicked() {
            *copy_request = Some(hash.to_string());
        }
    });
    ui.add_space(4.0);
}

fn verification_card(ui: &mut Ui, v: &VerificationReport) {
    egui::Frame::new()
        .fill(OBSIDIAN)
        .stroke(Stroke::new(1.0, CHARCOAL))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(22))
        .show(ui, |ui| {
            ui.label(eyebrow("Readback verification"));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (icon_rect, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
                paint_icon(
                    ui.painter(),
                    if v.hashes_match() {
                        Icon::Check
                    } else {
                        Icon::Warning
                    },
                    icon_rect,
                    WHITE,
                );
                ui.label(
                    RichText::new(if v.hashes_match() {
                        match v.mode {
                            VerifyMode::ByteForByte => "Every byte matched the source image",
                            VerifyMode::Checksum => "SHA-256 checksums matched",
                            VerifyMode::None => "Verification was not performed",
                        }
                    } else {
                        "Readback did not match the source image"
                    })
                    .font(font_semibold(15.0))
                    .color(WHITE),
                );
            });
            ui.add_space(8.0);
            ui.add(
                egui::Label::new(
                    RichText::new(match v.mode {
                        VerifyMode::ByteForByte => {
                            "ONYX read the target back, compared every byte against the source \
                             image, and compared both SHA-256 digests."
                        }
                        VerifyMode::Checksum => {
                            "ONYX read the target back and compared its SHA-256 digest with \
                             the source image's digest."
                        }
                        VerifyMode::None => "Verification was disabled.",
                    })
                    .font(font(13.0))
                    .color(SILVER),
                )
                .wrap(),
            );
            ui.add_space(12.0);
            summary_row(ui, "Mode", v.mode.label());
            summary_row(
                ui,
                "Bytes verified",
                &format!(
                    "{}  ({} bytes)",
                    format_bytes(v.bytes_verified),
                    v.bytes_verified
                ),
            );
            summary_row(
                ui,
                "Verification time",
                &format_duration(Duration::from_secs_f64(v.elapsed_secs)),
            );
            summary_row(ui, "Average read speed", &format_speed(v.average_bps));
        });
}

fn banner(ui: &mut Ui, style: ChipStyle, tag: &str, text: &str) {
    egui::Frame::new()
        .fill(GRAPHITE)
        .stroke(Stroke::new(1.0, DARK_GREY))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(16, 12))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                chip(ui, tag, style);
                ui.add(egui::Label::new(RichText::new(text).font(font(13.0)).color(SILVER)).wrap());
            });
        });
}

fn warning_card(ui: &mut Ui, text: &str) {
    egui::Frame::new()
        .fill(ONYX)
        .stroke(Stroke::new(1.0, DARK_GREY))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(18))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (icon_rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                paint_icon(ui.painter(), Icon::Warning, icon_rect, WHITE);
                ui.add(egui::Label::new(RichText::new(text).font(font(13.0)).color(SILVER)).wrap());
            });
        });
}

fn bootability_note(ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let (icon_rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        paint_icon(ui.painter(), Icon::Info, icon_rect, ASH);
        ui.add(
            egui::Label::new(
                RichText::new(
                    "A successful write and matching checksum verify the copy; they do not \
                     guarantee that the image will boot on any particular computer. Bootability \
                     depends on firmware, Secure Boot policy and hardware. ONYX writes raw and \
                     never rebuilds partition tables.",
                )
                .font(font(12.5))
                .color(ASH),
            )
            .wrap(),
        );
    });
}

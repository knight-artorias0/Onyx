//! Flashing and verification progress screens.

use crate::app::OnyxApp;
use crate::engine::progress::{
    Phase, Progress, format_bytes, format_duration, format_eta, format_speed,
};
use crate::platform::PlatformKind;
use crate::ui::theme::*;
use crate::ui::widgets::*;
use crate::ui::{CONTENT_MAX_WIDTH, page_heading};
use egui::{Align, CornerRadius, Layout, Margin, RichText, Sense, Stroke, Ui, vec2};
use std::time::Duration;

struct JobView {
    image_name: String,
    image_size: u64,
    target_name: String,
    simulated: bool,
    privileged: bool,
    cancelling: bool,
    progress: Option<Progress>,
    messages: Vec<String>,
    elapsed_secs: f64,
}

fn snapshot(app: &OnyxApp) -> Option<JobView> {
    let job = app.state.job.as_ref()?;
    Some(JobView {
        image_name: job.image_name.clone(),
        image_size: job.image_size,
        target_name: job.target.name.clone(),
        simulated: job.simulated || job.target.platform == PlatformKind::Simulation,
        privileged: job.privileged,
        cancelling: job.cancelling,
        progress: job.progress.clone(),
        messages: job.messages.clone(),
        elapsed_secs: job.started_instant.elapsed().as_secs_f64(),
    })
}

pub fn show_flashing(app: &mut OnyxApp, ui: &mut Ui) {
    show_job(app, ui, false);
}

pub fn show_verification(app: &mut OnyxApp, ui: &mut Ui) {
    show_job(app, ui, true);
}

fn show_job(app: &mut OnyxApp, ui: &mut Ui, verification: bool) {
    let Some(view) = snapshot(app) else {
        ui.add_space(48.0);
        centered_column(ui, CONTENT_MAX_WIDTH, |ui| {
            page_heading(
                ui,
                "Operation",
                "No operation is running",
                "Return to the home screen to start a new write.",
            );
            ui.add_space(24.0);
            if primary_button(ui, "Go to home", true).clicked() {
                app.navigate_home();
            }
        });
        return;
    };

    let mut cancel_clicked = false;

    ui.add_space(34.0);
    centered_column(ui, CONTENT_MAX_WIDTH, |ui| {
        let (step, title, subtitle) = if verification {
            (
                "Step 04 / Verification",
                "Verifying the write",
                "ONYX is reading the target back and comparing it with the source image. \
                 Do not disconnect the device.",
            )
        } else {
            (
                "Step 03 / Writing",
                "Writing the image",
                "ONYX is streaming the image directly to the target with raw sequential I/O. \
                 Do not disconnect the device.",
            )
        };

        ui.label(eyebrow(step));
        ui.add_space(8.0);
        ui.label(heading(title, 34.0));
        ui.add_space(8.0);
        ui.add(egui::Label::new(RichText::new(subtitle).font(font(15.0)).color(SILVER)).wrap());
        ui.add_space(22.0);

        // Source → target breadcrumb chips.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
            if view.simulated {
                chip(ui, "Simulation", ChipStyle::Inverse);
            } else {
                chip(ui, "Raw write", ChipStyle::Solid);
            }
            chip(ui, &view.image_name, ChipStyle::Outline);
            chip(ui, "→", ChipStyle::Muted);
            chip(ui, &view.target_name, ChipStyle::Outline);
        });

        ui.add_space(18.0);
        let card_w = ui.available_width().min(CONTENT_MAX_WIDTH);
        let p = view.progress.as_ref();
        let frac = p.map(|p| p.fraction() as f32).unwrap_or(0.0);
        let percent_text = format!("{:.0}%", p.map(|p| p.percent()).unwrap_or(0.0));
        let phase_label = if verification {
            Phase::Verifying.label()
        } else {
            p.map(|p| p.phase.label()).unwrap_or("Preparing")
        };
        let phase_verb = if verification {
            Phase::Verifying.verb()
        } else {
            p.map(|p| p.phase.verb()).unwrap_or("Preparing target")
        };

        egui::Frame::new()
            .fill(OBSIDIAN)
            .stroke(Stroke::new(1.0, CHARCOAL))
            .corner_radius(CornerRadius::same(14))
            .inner_margin(Margin::same(24))
            .show(ui, |ui| {
                ui.set_width((card_w - 48.0).max(200.0));
                let inner = (card_w - 48.0).max(200.0);
                let ring_size = 208.0;
                let stats_w = (inner - ring_size - 28.0).max(240.0);
                let tile_w = ((stats_w - 12.0) * 0.5).max(110.0);

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 28.0;
                    progress_ring(
                        ui,
                        ring_size,
                        frac,
                        &percent_text,
                        &phase_label.to_uppercase(),
                    );

                    ui.vertical(|ui| {
                        ui.set_width(stats_w);
                        ui.label(eyebrow("Transfer"));
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(phase_verb)
                                .font(font_medium(15.0))
                                .color(WHITE),
                        );
                        ui.add_space(12.0);

                        let speed = p
                            .map(|p| format_speed(p.speed_bps))
                            .unwrap_or_else(|| "0 MB/s".into());
                        let avg = p
                            .map(|p| format_speed(p.average_bps))
                            .unwrap_or_else(|| "0 MB/s".into());
                        let eta = format_eta(
                            p.and_then(|p| p.eta()),
                            p.map(|p| p.total > 0 && p.bytes_done >= p.total)
                                .unwrap_or(false),
                        );
                        let elapsed = format_duration(Duration::from_secs_f64(view.elapsed_secs));

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            stat_tile(ui, "Current speed", &speed, Some("trailing 2.5 s"), tile_w);
                            stat_tile(ui, "Average speed", &avg, Some("this phase"), tile_w);
                        });
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 12.0;
                            stat_tile(ui, "Time remaining", &eta, Some(phase_label), tile_w);
                            stat_tile(ui, "Elapsed", &elapsed, Some("whole operation"), tile_w);
                        });
                        ui.add_space(14.0);

                        let (done, total) = (
                            p.map(|p| p.bytes_done).unwrap_or(0),
                            p.map(|p| p.total).unwrap_or(view.image_size),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} of {} processed",
                                format_bytes(done),
                                format_bytes(total)
                            ))
                            .font(font(12.5))
                            .color(SILVER),
                        );
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new(format!(
                                "{done} / {total} bytes  ·  {}",
                                if view.simulated {
                                    "simulation file".to_string()
                                } else if view.privileged {
                                    "authorized helper".to_string()
                                } else {
                                    "process".to_string()
                                }
                            ))
                            .font(font_mono(11.0))
                            .color(ASH),
                        );
                    });
                });

                // Latest status messages from the engine.
                if let Some(last) = view.messages.last() {
                    ui.add_space(16.0);
                    divider(ui);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let (icon_rect, _) =
                            ui.allocate_exact_size(vec2(15.0, 15.0), Sense::hover());
                        paint_icon(ui.painter(), Icon::Info, icon_rect, ASH);
                        ui.add(
                            egui::Label::new(RichText::new(last).font(font(12.0)).color(ASH))
                                .wrap(),
                        );
                    });
                }
            });

        ui.add_space(20.0);

        // Contextual safety note.
        let note_text = if view.simulated {
            "Simulation mode is active: ONYX is writing to a temporary file in a private \
             directory. No physical device is being modified."
        } else if verification {
            "Verification reads the target back. A mismatch fails the operation rather than \
             reporting success. Never disconnect the target while verification runs."
        } else {
            "Writes are sequential and are synchronized to the device before verification. \
             ONYX first clears existing partition tables and filesystem signatures (quick format) \
             and then overwrites the target with the image."
        };
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            let (icon_rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
            paint_icon(ui.painter(), Icon::Warning, icon_rect, SILVER);
            ui.add(
                egui::Label::new(RichText::new(note_text).font(font(12.5)).color(SILVER)).wrap(),
            );
        });

        ui.add_space(26.0);
        divider(ui);
        ui.add_space(16.0);

        ui.horizontal(|ui| {
            if view.cancelling {
                ui.label(
                    RichText::new(
                        "Cancellation requested — ONYX will stop after the current chunk, \
                         synchronize the target where possible, and report the result.",
                    )
                    .font(font(12.5))
                    .color(SILVER),
                );
            } else if verification {
                ui.label(
                    RichText::new(
                        "Cancelling verification stops after the current read chunk.",
                    )
                    .font(font(12.5))
                    .color(ASH),
                );
            } else {
                ui.label(
                    RichText::new(
                        "Cancelling stops after the current write chunk and synchronizes the device.",
                    )
                    .font(font(12.5))
                    .color(ASH),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = if view.cancelling {
                    "Cancelling…"
                } else {
                    "Cancel operation"
                };
                if secondary_button(ui, label, !view.cancelling).clicked() {
                    cancel_clicked = true;
                }
            });
        });
    });

    if cancel_clicked {
        app.cancel_job();
    }
}

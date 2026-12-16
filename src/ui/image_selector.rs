//! Image selection and read-only inspection screen.

use crate::app::{OnyxApp, state::Screen};
use crate::engine::progress::format_bytes;
use crate::ui::theme::*;
use crate::ui::widgets::*;
use crate::ui::{CONTENT_MAX_WIDTH, page_heading};
use egui::{Align, CornerRadius, Layout, Margin, RichText, Sense, Stroke, Ui};
use std::sync::atomic::Ordering;

pub fn show(app: &mut OnyxApp, ui: &mut Ui) {
    ui.add_space(22.0);
    let mut back = false;
    let mut pick = false;
    let mut remove = false;
    let mut cont = false;
    let mut copy_sha = false;

    centered_column(ui, CONTENT_MAX_WIDTH, |ui| {
        if back_link(ui, "Home").clicked() {
            back = true;
        }
        ui.add_space(16.0);
        page_heading(
            ui,
            "Step 01 / Source image",
            "Choose an image",
            "ONYX reads only the first megabyte of the image to identify its format and boot structures. The file is never modified.",
        );
        ui.add_space(28.0);

        if let Some(err) = app.state.image.error.clone() {
            egui::Frame::new()
                .fill(OBSIDIAN)
                .stroke(Stroke::new(1.0, SILVER))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        let (icon_rect, _) =
                            ui.allocate_exact_size(egui::vec2(22.0, 22.0), Sense::hover());
                        paint_icon(ui.painter(), Icon::Warning, icon_rect, WHITE);
                        ui.label(heading("This image cannot be used", 19.0));
                    });
                    ui.add_space(10.0);
                    let mut lines = err.lines();
                    if let Some(first) = lines.next() {
                        ui.add(
                            egui::Label::new(RichText::new(first).font(font(14.0)).color(WHITE))
                                .wrap(),
                        );
                    }
                    for line in lines {
                        ui.add(
                            egui::Label::new(RichText::new(line).font(font(13.0)).color(SILVER))
                                .wrap(),
                        );
                    }
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("Choose a regular, non-empty .iso, .img or raw image file.")
                            .font(font(12.5))
                            .color(ASH),
                    );
                });
            ui.add_space(20.0);
        }

        if let Some(sel) = app.state.image.selected.as_ref() {
            let info = sel.info.clone();
            let hash_before = app.state.settings.hash_before_flash;

            card_frame().show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let (icon_box, _) =
                        ui.allocate_exact_size(egui::vec2(46.0, 46.0), Sense::hover());
                    ui.painter()
                        .rect_filled(icon_box, CornerRadius::same(10), CHARCOAL);
                    paint_icon(
                        ui.painter(),
                        Icon::Image,
                        egui::Rect::from_center_size(icon_box.center(), egui::vec2(24.0, 24.0)),
                        WHITE,
                    );
                    ui.vertical(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(&info.name)
                                    .font(font_semibold(19.0))
                                    .color(WHITE),
                            )
                            .wrap(),
                        );
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(info.path.display().to_string())
                                    .font(font_mono(11.5))
                                    .color(ASH),
                            )
                            .wrap(),
                        );
                    });
                });

                ui.add_space(16.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);
                    chip(ui, info.format.short(), ChipStyle::Solid);
                    chip(
                        ui,
                        &format_bytes(info.size),
                        ChipStyle::Outline,
                    );
                    chip(ui, &format!("{} bytes", info.size), ChipStyle::Muted);
                });

                ui.add_space(18.0);
                divider(ui);
                ui.add_space(16.0);

                egui::Grid::new("image-info-grid")
                    .num_columns(2)
                    .spacing([28.0, 12.0])
                    .show(ui, |ui| {
                        ui.label(faint("Detected format"));
                        ui.label(body(info.format.label()));
                        ui.end_row();

                        ui.label(faint("Size"));
                        ui.label(body(format!(
                            "{}  —  {} bytes",
                            format_bytes(info.size),
                            info.size
                        )));
                        ui.end_row();

                        ui.label(faint("SHA-256"));
                        ui.vertical(|ui| match sel.sha256.as_deref() {
                            Some(hex) => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(hex)
                                            .font(font_mono(12.0))
                                            .color(SILVER),
                                    )
                                    .wrap()
                                    .selectable(true),
                                );
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(
                                            "Re-checked by the privileged helper immediately before writing.",
                                        )
                                        .font(font(12.0))
                                        .color(ASH),
                                    );
                                    if ghost_button(ui, "Copy", true).clicked() {
                                        copy_sha = true;
                                    }
                                });
                            }
                            None => {
                                if let Some(err) = sel.hash_error.as_ref() {
                                    ui.horizontal(|ui| {
                                        let (r, _) = ui.allocate_exact_size(
                                            egui::vec2(16.0, 16.0),
                                            Sense::hover(),
                                        );
                                        paint_icon(ui.painter(), Icon::Warning, r, WHITE);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(err)
                                                    .font(font(13.0))
                                                    .color(WHITE),
                                            )
                                            .wrap(),
                                        );
                                    });
                                    ui.label(
                                        RichText::new(
                                            "Turn off pre-flash checksums in Settings or choose another image.",
                                        )
                                        .font(font(12.0))
                                        .color(ASH),
                                    );
                                } else if let Some(task) = sel.hash.as_ref() {
                                    let frac = sel.hash_fraction().unwrap_or(0.0);
                                    let done = task.done.load(Ordering::Relaxed);
                                    ui.label(
                                        RichText::new(format!(
                                            "Computing checksum… {:.0}%  ({} / {})",
                                            frac * 100.0,
                                            format_bytes(done),
                                            format_bytes(task.total)
                                        ))
                                        .font(font(13.0))
                                        .color(WHITE),
                                    );
                                    ui.add_space(6.0);
                                    let w = ui.available_width().clamp(120.0, 420.0);
                                    progress_bar(ui, frac, w, 6.0);
                                } else if hash_before {
                                    ui.label(secondary("Checksum will start automatically."));
                                } else {
                                    ui.label(
                                        RichText::new("Disabled in Settings")
                                            .font(font(13.5))
                                            .color(ASH),
                                    );
                                    ui.label(
                                        RichText::new(
                                            "ONYX will still compute a digest while writing.",
                                        )
                                        .font(font(12.0))
                                        .color(ASH),
                                    );
                                }
                            }
                        });
                        ui.end_row();
                    });

                ui.add_space(22.0);
                ui.horizontal(|ui| {
                    if secondary_button(ui, "Choose another image", true).clicked() {
                        pick = true;
                    }
                    if ghost_button(ui, "Remove", true).clicked() {
                        remove = true;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if primary_button(ui, "Continue to target", true).clicked() {
                            cont = true;
                        }
                    });
                });
            });

            ui.add_space(20.0);

            // Boot structure observations.
            egui::Frame::new()
                .fill(OBSIDIAN)
                .stroke(Stroke::new(1.0, CHARCOAL))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(24))
                .show(ui, |ui| {
                    ui.label(eyebrow("Boot structure observations"));
                    ui.add_space(10.0);
                    let chips = info.boot.chips();
                    if chips.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "No MBR, GPT, ISO 9660 or UDF boot structures were found in the first megabyte.",
                                )
                                .font(font(13.5))
                                .color(SILVER),
                            )
                            .wrap(),
                        );
                    } else {
                        chip_row(ui, &chips, ChipStyle::Outline);
                    }

                    if info.gpt_entries_inspected {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new("GPT partition entries were inspected in full.")
                                .font(font(12.0))
                                .color(ASH),
                        );
                    }

                    ui.add_space(16.0);
                    if info.warnings.is_empty() {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            let (r, _) =
                                ui.allocate_exact_size(egui::vec2(15.0, 15.0), Sense::hover());
                            paint_icon(ui.painter(), Icon::Check, r, SILVER);
                            ui.label(
                                RichText::new("No structural warnings were detected.")
                                    .font(font(13.0))
                                    .color(ASH),
                            );
                        });
                    } else {
                        ui.spacing_mut().item_spacing.y = 10.0;
                        for warning in &info.warnings {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                let (r, _) = ui
                                    .allocate_exact_size(egui::vec2(18.0, 18.0), Sense::hover());
                                paint_icon(ui.painter(), Icon::Warning, r, WHITE);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(warning)
                                            .font(font(13.0))
                                            .color(SILVER),
                                    )
                                    .wrap(),
                                );
                            });
                        }
                    }

                    ui.add_space(16.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(info.bootability_note())
                                .font(font(12.5))
                                .color(ASH),
                        )
                        .wrap(),
                    );
                });
        } else {
            // Drop zone / picker.
            egui::Frame::new()
                .fill(OBSIDIAN)
                .stroke(Stroke::new(1.0, DARK_GREY))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(24, 22))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.add_space(24.0);
                        let (icon_box, _) =
                            ui.allocate_exact_size(egui::vec2(58.0, 58.0), Sense::hover());
                        ui.painter()
                            .rect_filled(icon_box, CornerRadius::same(14), GRAPHITE);
                        paint_icon(
                            ui.painter(),
                            Icon::Image,
                            egui::Rect::from_center_size(
                                icon_box.center(),
                                egui::vec2(28.0, 28.0),
                            ),
                            WHITE,
                        );
                        ui.add_space(16.0);
                        ui.label(heading("Drop an image here", 23.0));
                        ui.add_space(6.0);
                        ui.label(secondary(
                            "or choose a disk image file from your computer.",
                        ));
                        ui.add_space(22.0);
                        let picker_open = app.state.image.picker_open;
                        let label = if picker_open {
                            "Opening file chooser…"
                        } else {
                            "Choose image file"
                        };
                        if primary_button(ui, label, !picker_open).clicked() {
                            pick = true;
                        }
                        ui.add_space(18.0);
                        chip_row(ui, &["ISO", "IMG", "RAW", "IMA", "BIN"], ChipStyle::Outline);
                        ui.add_space(20.0);
                        note(
                            ui,
                            "The source image is opened read-only. ONYX never modifies it, \
                             and never flashes compressed archives — extract .xz or .gz images first.",
                        );
                        ui.add_space(18.0);
                    });
                });
        }
    });

    if back {
        app.navigate_home();
    } else if pick {
        app.begin_pick_image();
    } else if remove {
        app.clear_image();
    } else if cont {
        app.go_to_device();
    } else if copy_sha {
        let copy = app
            .state
            .image
            .selected
            .as_ref()
            .and_then(|s| s.sha256.clone());
        if let Some(hex) = copy {
            ui.ctx().copy_text(hex);
            app.notice_info("SHA-256 copied to the clipboard.");
        }
    }
    let _ = Screen::Image;
}

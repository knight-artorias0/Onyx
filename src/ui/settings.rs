//! Settings screen: verification, buffer size, benchmark, behaviour and app info.

use crate::app::OnyxApp;
use crate::config::{Settings, buffer_label};
use crate::engine::bench::BufferBenchmark;
use crate::engine::flash::BUFFER_OPTIONS;
use crate::engine::progress::{format_bytes, format_duration, format_speed};
use crate::engine::verify::VerifyMode;
use crate::platform::PlatformKind;
use crate::ui::theme::*;
use crate::ui::widgets::*;
use crate::ui::{CONTENT_MAX_WIDTH, page_heading};
use egui::{
    Align, CornerRadius, CursorIcon, Layout, Margin, Response, RichText, Sense, Stroke, StrokeKind,
    Ui, pos2, vec2,
};
use std::sync::atomic::Ordering;
use std::time::Duration;

pub fn show(app: &mut OnyxApp, ui: &mut Ui) {
    let mut draft = app.state.settings.clone();
    let bench_running = app.state.bench.running();
    let bench_started = app.state.bench.started;
    let bench_result = app.state.bench.result.clone();
    let bench_error = app.state.bench.error.clone();

    let mut back = false;
    let mut start_bench = false;
    let mut cancel_bench = false;

    ui.add_space(22.0);
    centered_column(ui, CONTENT_MAX_WIDTH, |ui| {
        if back_link(ui, "Back").clicked() {
            back = true;
        }
        ui.add_space(16.0);
        page_heading(
            ui,
            "Preferences",
            "Settings",
            "Changes are saved automatically and apply to new operations. A running job keeps \
             the options it started with.",
        );
        ui.add_space(24.0);

        // ------------------------------------------------------------------
        // Verification
        // ------------------------------------------------------------------
        settings_card(
            ui,
            "Verification",
            "What ONYX checks after writing, before it reports success.",
            |ui| {
                for mode in [
                    VerifyMode::ByteForByte,
                    VerifyMode::Checksum,
                    VerifyMode::None,
                ] {
                    let selected = draft.verify_mode == mode;
                    let title = match mode {
                        VerifyMode::ByteForByte => "Byte-for-byte + SHA-256 (recommended)",
                        VerifyMode::Checksum => "SHA-256 checksum",
                        VerifyMode::None => "No readback verification",
                    };
                    let tag = if mode == VerifyMode::ByteForByte {
                        Some("Default")
                    } else {
                        None
                    };
                    let resp = radio_row(ui, selected, title, mode.description(), tag);
                    if resp.clicked() {
                        draft.verify_mode = mode;
                    }
                    ui.add_space(8.0);
                }
            },
        );
        ui.add_space(16.0);

        // ------------------------------------------------------------------
        // Buffer size
        // ------------------------------------------------------------------
        settings_card(
            ui,
            "Write buffer",
            "Sequential chunk size used for writing and for readback verification. Larger \
             chunks reduce syscall overhead; smaller chunks can feel smoother on slow media.",
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    for opt in BUFFER_OPTIONS {
                        let selected = draft.buffer_size == opt;
                        let label = buffer_label(opt);
                        let resp = if selected {
                            button(ui, &label, ButtonKind::Primary, true)
                        } else {
                            button(ui, &label, ButtonKind::Secondary, true)
                        };
                        if resp.clicked() {
                            draft.buffer_size = opt;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "Active chunk: {}  ·  {}  ·  engine clamps to 512 B – 64 MiB and aligns to 4096 B.",
                        buffer_label(draft.buffer_size),
                        format_bytes(draft.buffer_size as u64)
                    ))
                    .font(font(12.0))
                    .color(ASH),
                );
            },
        );
        ui.add_space(16.0);

        // ------------------------------------------------------------------
        // Benchmark
        // ------------------------------------------------------------------
        settings_card(
            ui,
            "Buffer benchmark",
            "Measure sequential write + sync throughput on a 32 MiB temporary file using the \
             selected buffer size. This never touches a real storage device.",
            |ui| {
                if let Some(err) = bench_error.as_ref() {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (icon_rect, _) =
                            ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                        paint_icon(ui.painter(), Icon::Warning, icon_rect, WHITE);
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Benchmark failed: {err}"))
                                    .font(font(13.0))
                                    .color(WHITE),
                            )
                            .wrap(),
                        );
                    });
                    ui.add_space(8.0);
                }

                if let Some(result) = bench_result.as_ref() {
                    benchmark_result(ui, result);
                    ui.add_space(10.0);
                }

                if bench_running {
                    let elapsed = bench_started
                        .map(|s| s.elapsed().as_secs_f64())
                        .unwrap_or(0.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Benchmarking {} chunks… {} elapsed",
                                buffer_label(draft.buffer_size),
                                format_duration(Duration::from_secs_f64(elapsed))
                            ))
                            .font(font(13.0))
                            .color(SILVER),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if secondary_button(ui, "Cancel benchmark", true).clicked() {
                                cancel_bench = true;
                            }
                        });
                    });
                } else {
                    let label = if bench_result.is_some() {
                        "Run again"
                    } else {
                        "Run benchmark"
                    };
                    if secondary_button(ui, label, true).clicked() {
                        start_bench = true;
                    }
                }
                ui.add_space(2.0);
                ui.label(
                    RichText::new(
                        "The benchmark writes only to the system temp directory and removes its \
                         file afterwards.",
                    )
                    .font(font(11.5))
                    .color(ASH),
                );
            },
        );
        ui.add_space(16.0);

        // ------------------------------------------------------------------
        // Behaviour
        // ------------------------------------------------------------------
        settings_card(
            ui,
            "Behaviour",
            "Controls for safety prompts, device refresh and pre-flash checksums.",
            |ui| {
                let r = toggle_row(
                    ui,
                    draft.simulation_enabled,
                    "Offer the simulation target",
                    "Adds a clearly labelled sandbox target that writes to a temporary file. \
                     No hardware is touched and no administrator authorization is required.",
                );
                if r.clicked() {
                    draft.simulation_enabled = !draft.simulation_enabled;
                }
                ui.add_space(8.0);

                let r = toggle_row(
                    ui,
                    draft.auto_refresh,
                    "Auto-refresh devices",
                    "Re-scan storage devices every two seconds while the target selection \
                     screen is open, so newly connected drives appear automatically.",
                );
                if r.clicked() {
                    draft.auto_refresh = !draft.auto_refresh;
                }
                ui.add_space(8.0);

                let r = toggle_row(
                    ui,
                    draft.hash_before_flash,
                    "Verify image checksum before flashing",
                    "Compute the image SHA-256 before writing and have the privileged helper \
                     re-check it, refusing to flash if the file changed. Adds a read pass over \
                     the image.",
                );
                if r.clicked() {
                    draft.hash_before_flash = !draft.hash_before_flash;
                }
            },
        );
        ui.add_space(16.0);

        // ------------------------------------------------------------------
        // Theme (fixed)
        // ------------------------------------------------------------------
        settings_card(
            ui,
            "Theme",
            "The ONYX visual identity is fixed and monochrome by design.",
            |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    ui.label(
                        RichText::new("Onyx — monochrome")
                            .font(font_medium(14.5))
                            .color(WHITE),
                    );
                    chip(ui, "Fixed", ChipStyle::Solid);
                });
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
                    for (name, color, hex) in [
                        ("Onyx", ONYX, "#080808"),
                        ("Obsidian", OBSIDIAN, "#101010"),
                        ("Graphite", GRAPHITE, "#181818"),
                        ("Charcoal", CHARCOAL, "#222222"),
                        ("Dark grey", DARK_GREY, "#444444"),
                        ("Ash", ASH, "#777777"),
                        ("Silver", SILVER, "#B8B8B8"),
                        ("White", WHITE, "#EEEEEE"),
                    ] {
                        swatch(ui, name, color, hex);
                    }
                });
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Eight neutral tones and one typeface, with no gradients, accent \
                             colours or animations. The theme cannot be changed.",
                        )
                        .font(font(12.5))
                        .color(ASH),
                    )
                    .wrap(),
                );
            },
        );
        ui.add_space(16.0);

        // ------------------------------------------------------------------
        // About
        // ------------------------------------------------------------------
        settings_card(
            ui,
            "About ONYX",
            "Application information for this installation.",
            |ui| {
                info_row(
                    ui,
                    "Application",
                    &format!("ONYX {}", env!("CARGO_PKG_VERSION")),
                );
                info_row(ui, "Platform", PlatformKind::current().label());
                info_row(
                    ui,
                    "Authorization",
                    PlatformKind::current().authorization_label(),
                );
                let path = Settings::default_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "Unavailable".to_string());
                info_row(ui, "Settings file", &path);
                ui.add_space(6.0);
                divider(ui);
                ui.add_space(8.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "ONYX never starts a write automatically. Every real device write \
                             requires an explicit destructive confirmation and operating-system \
                             authorization. The privileged helper re-discovers and re-validates \
                             the target independently before opening it.",
                        )
                        .font(font(12.5))
                        .color(ASH),
                    )
                    .wrap(),
                );
            },
        );
    });

    // Apply first so a benchmark started in the same frame uses the new size.
    if draft != app.state.settings {
        app.apply_settings(draft);
    }
    if back {
        app.close_settings();
    }
    if start_bench {
        app.start_benchmark();
    }
    if cancel_bench {
        if let Some(cancel) = app.state.bench.cancel.as_ref() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

fn settings_card(ui: &mut Ui, title: &str, description: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(OBSIDIAN)
        .stroke(Stroke::new(1.0, CHARCOAL))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(Margin::same(22))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(eyebrow(title));
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(RichText::new(description).font(font(13.0)).color(SILVER)).wrap(),
            );
            ui.add_space(14.0);
            add(ui);
        });
}

fn radio_row(
    ui: &mut Ui,
    selected: bool,
    title: &str,
    description: &str,
    tag: Option<&str>,
) -> Response {
    let width = ui.available_width();
    let tag_w = tag
        .map(|t| chip_size(ui.painter(), t).x + 12.0)
        .unwrap_or(0.0);
    let text_x = 48.0;
    let text_w = (width - text_x - 20.0 - tag_w).max(120.0);
    let title_galley = ui
        .painter()
        .layout_no_wrap(title.to_string(), font_medium(14.0), WHITE);
    let desc_galley = ui
        .painter()
        .layout(description.to_string(), font(12.5), ASH, text_w);
    let height = 15.0 + title_galley.size().y + 5.0 + desc_galley.size().y + 15.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height.ceil()), Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let hovered = response.hovered();
    let painter = ui.painter();
    let radius = CornerRadius::same(10);
    painter.rect_filled(
        rect,
        radius,
        if selected || hovered {
            GRAPHITE
        } else {
            OBSIDIAN
        },
    );
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(
            1.0,
            if selected {
                SILVER
            } else if hovered {
                DARK_GREY
            } else {
                CHARCOAL
            },
        ),
        StrokeKind::Inside,
    );

    let title_y = rect.top() + 15.0;
    let radio_center = pos2(rect.left() + 24.0, title_y + title_galley.size().y * 0.5);
    painter.circle_stroke(
        radio_center,
        8.5,
        Stroke::new(1.4, if selected { WHITE } else { DARK_GREY }),
    );
    if selected {
        painter.circle_filled(radio_center, 4.5, WHITE);
    }
    let tx = rect.left() + text_x;
    painter.galley(pos2(tx, title_y), title_galley.clone(), WHITE);
    painter.galley(
        pos2(tx, title_y + title_galley.size().y + 5.0),
        desc_galley,
        ASH,
    );
    if let Some(tag) = tag {
        let w = chip_size(painter, tag).x;
        paint_chip(
            painter,
            pos2(rect.right() - 18.0 - w, rect.top() + 14.0),
            tag,
            ChipStyle::Outline,
        );
    }
    response
}

fn toggle_row(ui: &mut Ui, on: bool, title: &str, description: &str) -> Response {
    let width = ui.available_width();
    let switch_area = 58.0;
    let text_w = (width - 20.0 - switch_area - 16.0).max(120.0);
    let title_galley = ui
        .painter()
        .layout_no_wrap(title.to_string(), font_medium(14.0), WHITE);
    let desc_galley = ui
        .painter()
        .layout(description.to_string(), font(12.5), ASH, text_w);
    let height = 15.0 + title_galley.size().y + 5.0 + desc_galley.size().y + 15.0;
    let (rect, response) = ui.allocate_exact_size(vec2(width, height.ceil()), Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let hovered = response.hovered();
    let painter = ui.painter();
    let radius = CornerRadius::same(10);
    painter.rect_filled(rect, radius, if hovered { GRAPHITE } else { OBSIDIAN });
    painter.rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, if hovered { DARK_GREY } else { CHARCOAL }),
        StrokeKind::Inside,
    );

    let title_y = rect.top() + 15.0;
    painter.galley(
        pos2(rect.left() + 20.0, title_y),
        title_galley.clone(),
        WHITE,
    );
    painter.galley(
        pos2(rect.left() + 20.0, title_y + title_galley.size().y + 5.0),
        desc_galley,
        ASH,
    );

    // Monochrome switch.
    let track_size = vec2(40.0, 22.0);
    let track_center = pos2(
        rect.right() - 18.0 - track_size.x * 0.5,
        title_y + title_galley.size().y * 0.5,
    );
    let track = egui::Rect::from_center_size(track_center, track_size);
    painter.rect_filled(
        track,
        CornerRadius::same(11),
        if on { WHITE } else { CHARCOAL },
    );
    if !on {
        painter.rect_stroke(
            track,
            CornerRadius::same(11),
            Stroke::new(1.0, DARK_GREY),
            StrokeKind::Inside,
        );
    }
    let knob_x = if on {
        track.right() - 11.0
    } else {
        track.left() + 11.0
    };
    painter.circle_filled(
        pos2(knob_x, track.center().y),
        6.5,
        if on { ONYX } else { SILVER },
    );

    response
}

fn benchmark_result(ui: &mut Ui, result: &BufferBenchmark) {
    egui::Frame::new()
        .fill(ONYX)
        .stroke(Stroke::new(1.0, CHARCOAL))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 24.0;
                ui.vertical(|ui| {
                    ui.label(eyebrow("Throughput"));
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(format_speed(result.throughput_bps))
                            .font(font_semibold(26.0))
                            .color(WHITE),
                    );
                });
                ui.vertical(|ui| {
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!(
                            "Buffer {}  ·  {} written in {}",
                            buffer_label(result.buffer_size),
                            format_bytes(result.bytes),
                            format_duration(Duration::from_secs_f64(result.elapsed_secs))
                        ))
                        .font(font(13.0))
                        .color(SILVER),
                    );
                    ui.add_space(3.0);
                    ui.label(
                        RichText::new(format!(
                            "{} bytes in {:.3} s  ·  temp dir {}",
                            result.bytes, result.elapsed_secs, result.path
                        ))
                        .font(font_mono(11.0))
                        .color(ASH),
                    );
                });
            });
        });
}

fn swatch(ui: &mut Ui, name: &str, color: egui::Color32, hex: &str) -> Response {
    let (rect, response) = ui.allocate_exact_size(vec2(36.0, 30.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(6), color);
    painter.rect_stroke(
        rect,
        CornerRadius::same(6),
        Stroke::new(1.0, DARK_GREY),
        StrokeKind::Inside,
    );
    response.on_hover_text(format!("{name}  ·  {hex}"))
}

fn info_row(ui: &mut Ui, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            vec2(160.0, 20.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(RichText::new(label).font(font(12.5)).color(ASH));
            },
        );
        ui.add(
            egui::Label::new(RichText::new(value).font(font_medium(13.0)).color(WHITE))
                .wrap()
                .selectable(true),
        );
    });
    ui.add_space(6.0);
}

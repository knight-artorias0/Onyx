//! Device selection screen: eligible targets, simulation target, and protected
//! devices that ONYX refuses to write.

use crate::app::OnyxApp;
use crate::engine::progress::format_bytes;
use crate::platform::{Device, PlatformKind, check_target, partition_devices};
use crate::ui::theme::*;
use crate::ui::widgets::*;
use crate::ui::{CONTENT_MAX_WIDTH, page_heading};
use egui::{CornerRadius, Margin, Response, RichText, Sense, Stroke, StrokeKind, Ui, vec2};

pub fn show(app: &mut OnyxApp, ui: &mut Ui) {
    let devices = app.state.devices.discovery.devices.clone();
    let warnings = app.state.devices.discovery.warnings.clone();
    let selected_key = app.state.devices.selected_key.clone();
    let scanning = app.state.devices.scanning || app.state.devices.scan_rx.is_some();
    let last_error = app.state.devices.last_error.clone();
    let demo = app.state.devices.demo_devices;
    let auto_refresh = app.state.settings.auto_refresh;
    let image_size = app.state.image.selected.as_ref().map(|s| s.info.size);
    let last_scan_secs = app
        .state
        .devices
        .last_scan
        .map(|t| t.elapsed().as_secs_f64());

    let (eligible, protected) = partition_devices(&devices);
    let simulations: Vec<Device> = eligible
        .iter()
        .filter(|d| d.platform == PlatformKind::Simulation)
        .cloned()
        .collect();
    let physical: Vec<Device> = eligible
        .iter()
        .filter(|d| d.platform != PlatformKind::Simulation)
        .cloned()
        .collect();

    let selected_device = selected_key
        .as_deref()
        .and_then(|key| eligible.iter().find(|d| d.id.key == key))
        .cloned();

    let selected_error = match (&selected_device, image_size) {
        (Some(dev), Some(size)) => check_target(dev, size).err(),
        (Some(_), None) => None,
        _ => None,
    };
    let can_continue =
        image_size.is_some() && selected_device.is_some() && selected_error.is_none();

    let mut back = false;
    let mut refresh = false;
    let mut select_change: Option<Option<String>> = None;
    let mut continue_clicked = false;

    ui.add_space(22.0);
    centered_column(ui, CONTENT_MAX_WIDTH, |ui| {
        if back_link(ui, "Home").clicked() {
            back = true;
        }
        ui.add_space(16.0);
        page_heading(
            ui,
            "Step 02 / Target device",
            "Choose a target",
            "ONYX only offers removable or external storage as write targets. Internal \
             and system disks stay visible below but are permanently protected.",
        );
        ui.add_space(22.0);

        if demo {
            egui::Frame::new()
                .fill(GRAPHITE)
                .stroke(Stroke::new(1.0, SILVER))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "ONYX_DEMO_DEVICES is set. Mock devices are shown for interface \
                                 development and cannot be flashed: the privileged helper will \
                                 reject them.",
                            )
                            .font(font(12.5))
                            .color(SILVER),
                        )
                        .wrap(),
                    );
                });
            ui.add_space(14.0);
        }

        if let Some(err) = last_error.as_ref() {
            egui::Frame::new()
                .fill(OBSIDIAN)
                .stroke(Stroke::new(1.0, SILVER))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin::symmetric(16, 14))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 10.0;
                        let (icon_rect, _) =
                            ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
                        paint_icon(ui.painter(), Icon::Warning, icon_rect, WHITE);
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("Device scan failed: {err}"))
                                    .font(font(13.0))
                                    .color(WHITE),
                            )
                            .wrap(),
                        );
                    });
                });
            ui.add_space(14.0);
        }

        // Scan status and refresh.
        ui.horizontal(|ui| {
            let status = if scanning {
                "Scanning for storage devices…".to_string()
            } else if let Some(secs) = last_scan_secs {
                format!(
                    "Last scanned {} ago  ·  {} eligible  ·  {} protected",
                    format_ago(secs),
                    eligible.len(),
                    protected.len()
                )
            } else {
                "Starting the device scan…".to_string()
            };
            ui.label(RichText::new(status).font(font(12.5)).color(ASH));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if secondary_button(ui, "Refresh", !scanning).clicked() {
                    refresh = true;
                }
            });
        });
        ui.add_space(8.0);

        // Eligible physical targets.
        section_label(ui, "Eligible targets");
        ui.add_space(8.0);
        if physical.is_empty() {
            egui::Frame::new()
                .fill(OBSIDIAN)
                .stroke(Stroke::new(1.0, CHARCOAL))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::same(22))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(
                                "No removable or external storage is connected. Insert a USB \
                                 drive or SD card, then refresh.",
                            )
                            .font(font(13.5))
                            .color(SILVER),
                        )
                        .wrap(),
                    );
                });
        } else {
            ui.spacing_mut().item_spacing.y = 10.0;
            for device in &physical {
                let selected = selected_key.as_deref() == Some(device.id.key.as_str());
                let resp = device_card(ui, device, selected, image_size, None, true);
                if resp.clicked() {
                    select_change = Some(if selected {
                        None
                    } else {
                        Some(device.id.key.clone())
                    });
                }
            }
            ui.spacing_mut().item_spacing.y = 10.0;
        }
        ui.add_space(22.0);

        // Simulation target(s), always visually distinct.
        if !simulations.is_empty() {
            section_label(ui, "Simulation");
            ui.add_space(8.0);
            for device in &simulations {
                let selected = selected_key.as_deref() == Some(device.id.key.as_str());
                let resp = device_card(ui, device, selected, image_size, None, true);
                if resp.clicked() {
                    select_change = Some(if selected {
                        None
                    } else {
                        Some(device.id.key.clone())
                    });
                }
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Simulation writes to a temporary file inside a private job \
                             directory, then deletes it. No physical device is touched, and \
                             no administrator authorization is required.",
                        )
                        .font(font(12.5))
                        .color(ASH),
                    )
                    .wrap(),
                );
            }
            ui.add_space(22.0);
        }

        // Protected devices.
        if !protected.is_empty() {
            section_label(ui, "Protected devices");
            ui.add_space(8.0);
            ui.label(
                RichText::new("ONYX will not write to these devices.")
                    .font(font(12.5))
                    .color(ASH),
            );
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.y = 10.0;
            for device in &protected {
                let reason = device
                    .eligibility()
                    .err()
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "Protected by ONYX safety rules.".to_string());
                let label = match device.eligibility().err() {
                    Some(crate::platform::SafetyError::SystemDisk { .. }) => "System disk",
                    Some(crate::platform::SafetyError::ReadOnly) => "Read-only",
                    Some(crate::platform::SafetyError::FixedInternal) => "Fixed internal",
                    _ => "Protected",
                };
                let _ = device_card(ui, device, false, None, Some((label, &reason)), false);
            }
            ui.spacing_mut().item_spacing.y = 10.0;
        }

        if let Some(dev) = selected_device.as_ref().filter(|d| d.slow_usb()) {
            ui.add_space(16.0);
            let label = dev.link_label().unwrap_or_else(|| "USB 2.0".to_string());
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "{label} link: write throughput is limited by the drive itself, \
                         often around 4–15 MB/s on USB 2.0 flash media. A multi-gigabyte \
                         image can take several minutes."
                    ))
                    .font(font(12.5))
                    .color(ASH),
                )
                .wrap(),
            );
        }

        // Discovery warnings.
        if !warnings.is_empty() {
            ui.add_space(18.0);
            for warning in &warnings {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    let (icon_rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                    paint_icon(ui.painter(), Icon::Warning, icon_rect, SILVER);
                    ui.add(
                        egui::Label::new(RichText::new(warning).font(font(12.5)).color(ASH)).wrap(),
                    );
                });
            }
        }

        ui.add_space(28.0);
        divider(ui);
        ui.add_space(16.0);

        // Footer actions.
        ui.horizontal(|ui| {
            let mut msg: Option<(String, bool)> = None;
            if image_size.is_none() {
                msg = Some((
                    "Choose a source image first before selecting a target.".to_string(),
                    false,
                ));
            } else if let Some(err) = selected_error.as_ref() {
                msg = Some((err.to_string(), true));
            } else if selected_device.is_none() {
                msg = Some((
                    if physical.is_empty() && simulations.is_empty() {
                        "No eligible target is available on this system.".to_string()
                    } else {
                        "Select a target above to continue.".to_string()
                    },
                    false,
                ));
            } else if !auto_refresh {
                msg = Some((
                    "Automatic refresh is off. Use Refresh to re-scan before confirming."
                        .to_string(),
                    false,
                ));
            }
            if let Some((text, warn)) = msg {
                if warn {
                    let (icon_rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
                    paint_icon(ui.painter(), Icon::Warning, icon_rect, WHITE);
                }
                ui.add(
                    egui::Label::new(RichText::new(text).font(font(12.5)).color(if warn {
                        WHITE
                    } else {
                        ASH
                    }))
                    .wrap(),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if selected_device
                    .as_ref()
                    .map(|d| d.platform == PlatformKind::Simulation)
                    .unwrap_or(false)
                {
                    "Review simulation"
                } else {
                    "Review and confirm"
                };
                if primary_button(ui, label, can_continue).clicked() {
                    continue_clicked = true;
                }
            });
        });

        if auto_refresh {
            ui.add_space(6.0);
            ui.label(
                RichText::new("Devices refresh automatically while this screen is open.")
                    .font(font(11.5))
                    .color(ASH),
            );
        }
    });

    if back {
        app.navigate_home();
    } else if refresh {
        if !app.state.devices.scanning {
            app.start_scan();
        }
    } else if let Some(change) = select_change {
        app.select_device(change);
    } else if continue_clicked {
        if let Some(dev) = selected_device {
            app.request_confirmation(dev);
        }
    }
}

fn section_label(ui: &mut Ui, text: &str) {
    ui.label(eyebrow(text));
}

fn format_ago(secs: f64) -> String {
    if secs < 1.0 {
        "just now".to_string()
    } else if secs < 60.0 {
        format!("{} s", secs.floor() as u64)
    } else {
        format!("{} min", (secs / 60.0).floor() as u64)
    }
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

/// Paint a device card. `selectable=false` renders a muted protected card with
/// a reason instead of a selection indicator.
fn device_card(
    ui: &mut Ui,
    device: &Device,
    selected: bool,
    image_size: Option<u64>,
    protected: Option<(&str, &str)>,
    selectable: bool,
) -> Response {
    let width = ui.available_width();
    let height = 110.0;
    let sense = if selectable {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), sense);
    let hovered = selectable && response.hovered();
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let is_sim = device.platform == PlatformKind::Simulation;
    let painter = ui.painter();
    let radius = CornerRadius::same(12);
    let fill = if selectable && (selected || hovered) {
        GRAPHITE
    } else if is_sim {
        OBSIDIAN
    } else if protected.is_some() {
        ONYX
    } else {
        OBSIDIAN
    };
    let stroke = if !selectable {
        Stroke::new(1.0, CHARCOAL)
    } else if selected {
        Stroke::new(1.5, WHITE)
    } else if hovered {
        Stroke::new(1.0, SILVER)
    } else if is_sim {
        Stroke::new(1.0, DARK_GREY)
    } else {
        Stroke::new(1.0, CHARCOAL)
    };
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);

    let pad = 18.0;
    let icon_box = egui::Rect::from_min_size(
        egui::pos2(rect.left() + pad, rect.top() + 17.0),
        vec2(42.0, 42.0),
    );
    painter.rect_filled(
        icon_box,
        CornerRadius::same(10),
        if selected { CHARCOAL } else { GRAPHITE },
    );
    paint_icon(
        painter,
        Icon::Drive,
        egui::Rect::from_center_size(icon_box.center(), vec2(22.0, 22.0)),
        if !selectable {
            ASH
        } else if is_sim {
            WHITE
        } else if selected || hovered {
            WHITE
        } else {
            SILVER
        },
    );

    let text_x = icon_box.right() + 14.0;
    let right_reserve = if selectable { 46.0 } else { 18.0 };
    let text_right = rect.right() - pad - right_reserve;

    let name = painter.layout_no_wrap(
        ellipsize(&device.name, 58),
        font_semibold(16.0),
        if selectable { WHITE } else { SILVER },
    );
    painter.galley(
        egui::pos2(text_x, rect.top() + 15.0),
        name.clone(),
        if selectable { WHITE } else { SILVER },
    );
    let title_bottom = rect.top() + 15.0 + name.size().y;

    // Chips row.
    let mut chips: Vec<(String, ChipStyle)> = Vec::new();
    if is_sim {
        chips.push(("SIMULATION".to_string(), ChipStyle::Inverse));
    }
    chips.push((
        format_bytes(device.size_bytes),
        if selectable {
            ChipStyle::Solid
        } else {
            ChipStyle::Muted
        },
    ));
    chips.push((device.bus_link_label(), ChipStyle::Outline));
    chips.push((device.node_label(), ChipStyle::Outline));
    let media = device.media_kind().label().to_string();
    chips.push((
        media,
        if selectable {
            ChipStyle::Outline
        } else {
            ChipStyle::Muted
        },
    ));

    let chip_y = title_bottom + 6.0;
    let mut chip_x = text_x;
    for (label, style) in &chips {
        let w = chip_size(painter, label).x;
        if chip_x + w > text_right + 4.0 {
            break;
        }
        paint_chip(painter, egui::pos2(chip_x, chip_y), label, *style);
        chip_x += w + 6.0;
    }

    // Detail line.
    let detail = if let Some((_, reason)) = protected {
        ellipsize(reason, 118)
    } else {
        let mut s = device.identifier_label();
        let mounted = device.mounted_volumes().len();
        if !device.volumes.is_empty() {
            s.push_str(&format!(
                "  ·  {} volume{}, {} mounted",
                device.volumes.len(),
                if device.volumes.len() == 1 { "" } else { "s" },
                mounted
            ));
        }
        if !device.identity_strong {
            s.push_str("  ·  path identity");
        }
        s
    };
    let detail_galley =
        painter.layout_no_wrap(detail, font(12.0), if selectable { ASH } else { ASH });
    let detail_pos = egui::pos2(text_x, rect.bottom() - pad - detail_galley.size().y + 1.0);
    painter.galley(detail_pos, detail_galley, ASH);

    // Capacity warning for selectable devices.
    if selectable {
        if let Some(size) = image_size {
            if check_target(device, size).is_err() {
                let warn =
                    painter.layout_no_wrap("Image too large".to_string(), font_medium(11.5), WHITE);
                let pos = egui::pos2(
                    rect.right() - pad - right_reserve - warn.size().x,
                    rect.top() + 17.0,
                );
                painter.galley(pos, warn, WHITE);
            }
        }
    }

    // Right-hand selection indicator or protected badge.
    if selectable {
        let center = egui::pos2(rect.right() - 34.0, rect.center().y);
        if selected {
            painter.circle_filled(center, 11.0, WHITE);
            paint_icon(
                painter,
                Icon::Check,
                egui::Rect::from_center_size(center, vec2(14.0, 14.0)),
                ONYX,
            );
        } else {
            painter.circle_stroke(
                center,
                10.0,
                Stroke::new(1.2, if hovered { SILVER } else { DARK_GREY }),
            );
        }
    } else if let Some((badge, _)) = protected {
        let w = chip_size(painter, badge).x;
        paint_chip(
            painter,
            egui::pos2(rect.right() - pad - w, rect.top() + 16.0),
            badge,
            ChipStyle::Muted,
        );
    }

    response
}

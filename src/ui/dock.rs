//! Unified dock (bottom bar) for all primary controls.
//!
//! The dock provides a single horizontal strip with:
//! - Play/Pause toggle
//! - Human-readable date
//! - Speed dots (1x, 10x, 100x, 1000x)
//! - Current scenario name
//! - Reset button
//! - Scenarios drawer toggle
//! - Help button with shortcuts tooltip

use bevy::prelude::*;
use bevy_egui::{EguiContexts, egui};

use crate::asteroid::{
    Asteroid, AsteroidName, AsteroidVisual, ResetEvent, indicator_color_from_material,
};
use crate::ephemeris::Ephemeris;
use crate::render::SelectedBody;
use crate::scenarios::{CurrentScenario, get_scenario};
use crate::types::{SelectableBody, SimulationTime};

use super::ScenarioDrawerState;

/// Colors for the dock UI.
mod colors {
    use bevy_egui::egui::Color32;

    pub const DOCK_BG: Color32 = Color32::from_rgba_premultiplied(26, 26, 36, 240);
    pub const SPEED_ACTIVE: Color32 = Color32::from_rgb(85, 221, 136);
    pub const SPEED_INACTIVE: Color32 = Color32::from_rgb(120, 120, 130);
    pub const PLAY_ICON: Color32 = Color32::from_rgb(85, 221, 136);
    pub const PAUSE_ICON: Color32 = Color32::from_rgb(221, 170, 85);
    pub const TEXT: Color32 = Color32::from_rgb(220, 220, 230);
}

/// Resource for help tooltip visibility.
#[derive(Resource, Default)]
pub struct HelpTooltipState {
    /// Shown this frame (pinned, or the help button is hovered).
    pub visible: bool,
    /// Pinned open by a click on the help button.
    pub pinned: bool,
}

/// System that renders the unified dock at the bottom.
#[allow(clippy::too_many_arguments)]
pub fn dock_system(
    mut contexts: EguiContexts,
    mut sim_time: ResMut<SimulationTime>,
    mut reset_events: MessageWriter<ResetEvent>,
    current_scenario: Res<CurrentScenario>,
    mut drawer_state: ResMut<ScenarioDrawerState>,
    mut help_state: ResMut<HelpTooltipState>,
    asteroids: Query<(Entity, &AsteroidName, &AsteroidVisual), With<Asteroid>>,
    mut selected: ResMut<SelectedBody>,
    mut placement_mode: ResMut<super::AsteroidPlacementMode>,
    mut camera_focus_events: MessageWriter<crate::camera::FocusOnEntityEvent>,
    ephemeris: Res<Ephemeris>,
    mut windows: Query<&mut bevy::prelude::Window, With<bevy::window::PrimaryWindow>>,
) {
    let Some(ctx) = contexts.ctx_mut().ok() else {
        return;
    };

    let dock_height = 56.0;

    let panel = egui::Panel::bottom("dock")
        .exact_size(dock_height)
        .frame(
            egui::Frame::NONE
                .fill(colors::DOCK_BG)
                .inner_margin(egui::Margin::symmetric(20, 12)),
        )
        .show(&mut super::viewport_ui(ctx, "dock_root"), |ui| {
            // Use a single horizontal_centered layout - NO nested horizontals!
            ui.horizontal_centered(|ui| {
                use crate::ui::icons;

                // ===== Play/Pause Button =====
                let (play_icon, play_color, play_tooltip) = if sim_time.paused {
                    (icons::PLAY, colors::PLAY_ICON, "Play (Space)")
                } else {
                    (icons::PAUSE, colors::PAUSE_ICON, "Pause (Space)")
                };
                if ui
                    .add_sized(
                        [DOCK_BUTTON_SIZE, DOCK_BUTTON_SIZE],
                        egui::Button::new(icons::icon_colored(play_icon, 18.0, play_color)),
                    )
                    .on_hover_text(play_tooltip)
                    .clicked()
                {
                    sim_time.paused = !sim_time.paused;
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(12.0);

                // ===== Date Display (fixed width to prevent jumping) =====
                let date_str = format_date_human(sim_time.current);
                let is_estimated = ephemeris.is_beyond_table_coverage(sim_time.current);
                let display_str = if is_estimated {
                    format!("{} (Est.)", date_str)
                } else {
                    date_str
                };
                let date_color = if is_estimated {
                    colors::SPEED_INACTIVE // Dimmed when estimated
                } else {
                    colors::TEXT
                };
                let date_response = ui.add_sized(
                    [DATE_WIDTH, DOCK_BUTTON_SIZE],
                    egui::Label::new(
                        egui::RichText::new(display_str)
                            .size(14.0)
                            .color(date_color),
                    ),
                );
                if is_estimated {
                    date_response.on_hover_text(
                        "Beyond ephemeris table coverage (year 2200+).\n\
                        Planet positions are estimated using Keplerian orbits.",
                    );
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(12.0);

                // ===== Speed Buttons (simulated days per real second) =====
                let speeds = crate::input::TIME_SCALE_STEPS;
                let labels = ["1 d/s", "10 d/s", "100 d/s", "1000 d/s"];
                let current_speed_index = speeds
                    .iter()
                    .position(|&s| (sim_time.scale - s).abs() < 0.01);

                ui.label(
                    egui::RichText::new("Speed")
                        .size(12.0)
                        .color(colors::SPEED_INACTIVE),
                );
                for (i, (&speed, label)) in speeds.iter().zip(labels.iter()).enumerate() {
                    let is_active = current_speed_index == Some(i);
                    let color = if is_active {
                        colors::SPEED_ACTIVE
                    } else {
                        colors::SPEED_INACTIVE
                    };
                    let text = egui::RichText::new(*label).size(14.0).color(color).strong();

                    if ui
                        .add_sized(
                            [SPEED_BUTTON_WIDTH, DOCK_BUTTON_SIZE],
                            egui::Button::new(text).frame(false),
                        )
                        .on_hover_text(format!(
                            "{} simulated day{} per second (key {}; [ and ] step)",
                            speed as i32,
                            if speed == 1.0 { "" } else { "s" },
                            i + 1
                        ))
                        .clicked()
                    {
                        sim_time.scale = speed;
                    }
                }
                // A scenario may run at a speed that isn't a preset: show it.
                if current_speed_index.is_none() {
                    ui.label(
                        egui::RichText::new(format!("{} d/s", format_scale(sim_time.scale)))
                            .size(14.0)
                            .strong()
                            .color(colors::SPEED_ACTIVE),
                    );
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(12.0);

                // ===== Scenario Name =====
                let scenario_name = get_scenario(current_scenario.id)
                    .map(|s| s.name)
                    .unwrap_or("Unknown Scenario");
                if ui
                    .add_sized(
                        [SCENARIO_NAME_WIDTH, DOCK_BUTTON_SIZE],
                        egui::Button::new(
                            egui::RichText::new(scenario_name)
                                .size(14.0)
                                .color(colors::TEXT),
                        )
                        .frame(false),
                    )
                    .on_hover_text("Change scenario (M)")
                    .clicked()
                {
                    drawer_state.open = !drawer_state.open;
                }

                ui.add_space(12.0);
                ui.separator();
                ui.add_space(12.0);

                // ===== Asteroid Indicators (inline, no nested horizontal) =====
                let asteroid_list: Vec<_> = asteroids.iter().collect();
                let selected_entity = match selected.body {
                    Some(SelectableBody::Asteroid(e)) => Some(e),
                    _ => None,
                };

                if asteroid_list.is_empty() {
                    ui.add_sized(
                        [80.0, DOCK_BUTTON_SIZE],
                        egui::Label::new(
                            egui::RichText::new("No asteroids")
                                .size(12.0)
                                .color(colors::SPEED_INACTIVE),
                        ),
                    );
                } else {
                    for (entity, name, visual) in asteroid_list.iter() {
                        let is_selected = selected_entity == Some(*entity);

                        // Use asteroid's indicator color
                        let indicator = indicator_color_from_material(visual.color);
                        let rgba = indicator.to_srgba();
                        let dot_color = if is_selected {
                            // Full brightness when selected
                            egui::Color32::from_rgb(
                                (rgba.red * 255.0) as u8,
                                (rgba.green * 255.0) as u8,
                                (rgba.blue * 255.0) as u8,
                            )
                        } else {
                            // Slightly dimmed when not selected
                            egui::Color32::from_rgba_unmultiplied(
                                (rgba.red * 200.0) as u8,
                                (rgba.green * 200.0) as u8,
                                (rgba.blue * 200.0) as u8,
                                200,
                            )
                        };

                        let response = ui
                            .add_sized(
                                [DOCK_BUTTON_SIZE, DOCK_BUTTON_SIZE],
                                egui::Button::new(icons::icon_colored(
                                    icons::ASTEROID,
                                    14.0,
                                    dot_color,
                                ))
                                .frame(is_selected),
                            )
                            .on_hover_text(&name.0);

                        if response.clicked() {
                            selected.body = Some(SelectableBody::Asteroid(*entity));
                        }
                        if response.double_clicked() {
                            // Double-click centers camera on asteroid
                            camera_focus_events
                                .write(crate::camera::FocusOnEntityEvent { entity: *entity });
                        }
                    }
                }

                // Add asteroid button
                let add_color = if placement_mode.active {
                    colors::SPEED_ACTIVE
                } else {
                    colors::TEXT // Use primary text color, not disabled grey
                };
                let add_tooltip = if placement_mode.active {
                    "Click in space to place it, aimed at Earth (Esc or right-click cancels)"
                } else {
                    "Drag onto the map, or click and then click the map: \
                     adds an asteroid aimed at Earth"
                };
                let add_text = if placement_mode.dragging {
                    "Drop to place…"
                } else if placement_mode.active {
                    "Click to place…"
                } else {
                    "Asteroid"
                };
                let add_response = ui
                    .add(
                        egui::Button::new(icons::icon_text(icons::ADD, add_text, 14.0, add_color))
                            .min_size(egui::vec2(DOCK_BUTTON_SIZE, DOCK_BUTTON_SIZE))
                            .sense(egui::Sense::click_and_drag()),
                    )
                    .on_hover_text(add_tooltip);
                if add_response.drag_started() {
                    // Drag and drop: pick an asteroid up from the button
                    placement_mode.active = true;
                    placement_mode.dragging = true;
                } else if add_response.drag_stopped() && placement_mode.dragging {
                    placement_mode.dragging = false;
                    if super::pointer_over_panel(ui.ctx()) {
                        // Dropped back on the dock (or another panel): cancel
                        placement_mode.active = false;
                    } else {
                        placement_mode.drop_requested = true;
                    }
                } else if add_response.clicked() {
                    placement_mode.active = !placement_mode.active;
                }

                // ===== Right-aligned buttons =====
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Help button: hover previews, click pins
                    let help_response = ui.add_sized(
                        [DOCK_BUTTON_SIZE, DOCK_BUTTON_SIZE],
                        egui::Button::new(icons::icon(icons::HELP, 18.0))
                            .selected(help_state.pinned),
                    );
                    if help_response.clicked() {
                        help_state.pinned = !help_state.pinned;
                    }
                    help_state.visible = help_state.pinned || help_response.hovered();

                    // Fullscreen toggle
                    if let Ok(mut window) = windows.single_mut() {
                        let fullscreen = !matches!(window.mode, bevy::window::WindowMode::Windowed);
                        let (icon, tip) = if fullscreen {
                            (icons::EXIT_FULLSCREEN, "Leave fullscreen (F11)")
                        } else {
                            (icons::FULLSCREEN, "Fullscreen (F11)")
                        };
                        if ui
                            .add_sized(
                                [DOCK_BUTTON_SIZE, DOCK_BUTTON_SIZE],
                                egui::Button::new(icons::icon(icon, 18.0)),
                            )
                            .on_hover_text(tip)
                            .clicked()
                        {
                            window.mode = crate::input::toggled_window_mode(window.mode);
                        }
                    }

                    // Scenarios button
                    let scenarios_icon_str = if drawer_state.open {
                        icons::COLLAPSE
                    } else {
                        icons::MENU
                    };
                    if ui
                        .add_sized(
                            [DOCK_BUTTON_SIZE, DOCK_BUTTON_SIZE],
                            egui::Button::new(icons::icon(scenarios_icon_str, 18.0)),
                        )
                        .on_hover_text("Scenarios (M)")
                        .clicked()
                    {
                        drawer_state.open = !drawer_state.open;
                    }

                    // Reset button
                    if ui
                        .add_sized(
                            [DOCK_BUTTON_SIZE, DOCK_BUTTON_SIZE],
                            egui::Button::new(icons::icon(icons::RESET, 18.0)),
                        )
                        .on_hover_text("Reset scenario (R)")
                        .clicked()
                    {
                        reset_events.write(ResetEvent);
                    }
                });
            });
        });

    super::block_pointer(ctx, "dock", panel.response.rect);

    // Render help tooltip if visible
    if help_state.visible {
        render_help_overlay(ctx);
    }
}

/// Standard button size for dock alignment (square buttons).
const DOCK_BUTTON_SIZE: f32 = 32.0;
/// Fixed width for date display to prevent layout jumping.
/// Extended to accommodate "(Est.)" suffix when beyond table coverage.
const DATE_WIDTH: f32 = 190.0;
/// Width for speed buttons.
const SPEED_BUTTON_WIDTH: f32 = 60.0;
/// Width for scenario name.
const SCENARIO_NAME_WIDTH: f32 = 160.0;

/// Render the help overlay showing keyboard shortcuts.
fn render_help_overlay(ctx: &egui::Context) {
    egui::Window::new("Controls")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-70.0, -70.0))
        .frame(
            egui::Frame::NONE
                .fill(egui::Color32::from_rgba_premultiplied(26, 26, 36, 245))
                .inner_margin(16.0)
                .stroke(egui::Stroke::new(
                    1.0_f32,
                    egui::Color32::from_rgb(60, 60, 80),
                )),
        )
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;

            let shortcuts = [
                ("Drag arrow tip", "Change an asteroid's velocity"),
                ("Drag + Asteroid", "Drop a new asteroid on the map"),
                ("Drag asteroid", "Move it"),
                ("Right-click asteroid", "Deflection menu"),
                (
                    "I K ,   O L .",
                    "Deflect: same layout as the card's buttons",
                ),
                ("Drag empty space", "Pan (also middle-drag, arrows/WASD)"),
                ("Scroll, +/-", "Zoom at the cursor"),
                ("Double-click, F", "Follow a body (pan to stop)"),
                ("Shift+drag", "Box-select an asteroid"),
                ("Space", "Play/Pause"),
                ("1-4, [ ]", "Speed: 1/10/100/1000 days per second"),
                ("R", "Reset scenario"),
                ("M", "Scenarios"),
                ("F11", "Fullscreen"),
                ("Del", "Delete selected asteroid"),
                ("Esc", "Close menu / deselect"),
            ];

            egui::Grid::new("shortcuts_grid")
                .num_columns(2)
                .spacing([20.0, 6.0])
                .show(ui, |ui| {
                    for (key, action) in shortcuts {
                        ui.label(egui::RichText::new(key).strong().size(14.0));
                        ui.label(egui::RichText::new(action).size(14.0));
                        ui.end_row();
                    }
                });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Free software (GPLv3 license) — share and modify freely")
                    .size(11.0)
                    .color(egui::Color32::from_rgb(140, 140, 160)),
            );
        });
}

/// Format a time scale for display ("50", "0.5").
fn format_scale(scale: f64) -> String {
    if scale >= 1.0 && scale.fract().abs() < 1e-9 {
        format!("{}", scale as i64)
    } else {
        format!("{:.2}", scale)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

/// Format J2000 seconds as a human-readable date and time
/// (e.g., "15 Jan 2026 · 14:05").
pub(crate) fn format_date_human(j2000_seconds: f64) -> String {
    const J2000_UNIX: f64 = 946_728_000.0;
    let unix_secs = J2000_UNIX + j2000_seconds;
    let days_since_epoch = (unix_secs / 86400.0).floor() as i64;
    let (year, month, day) = days_to_ymd(days_since_epoch);
    let secs_of_day = unix_secs - days_since_epoch as f64 * 86400.0;
    let minutes = (secs_of_day / 60.0).floor() as i64;

    let month_names = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];

    let month_name = month_names.get((month - 1) as usize).unwrap_or(&"???");
    format!(
        "{} {} {} · {:02}:{:02}",
        day,
        month_name,
        year,
        minutes / 60,
        minutes % 60
    )
}

/// Format J2000 seconds as a short date ("16 Mar 2027").
pub(crate) fn format_date_short(j2000_seconds: f64) -> String {
    let full = format_date_human(j2000_seconds);
    full.split(" · ").next().unwrap_or(&full).to_string()
}

/// Convert days since Unix epoch to (year, month, day).
fn days_to_ymd(days: i64) -> (i32, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 {
        z / 146097
    } else {
        (z - 146096) / 146097
    };
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    (year as i32, m, d)
}

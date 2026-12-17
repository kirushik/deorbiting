//! Outcome banners - non-blocking notifications for trajectory outcomes.
//!
//! Banners slide in from the top to show collision predictions, escape
//! trajectories, and stable orbits without blocking viewport interaction.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, egui};

use crate::asteroid::{Asteroid, AsteroidName, ResetEvent};
use crate::collision::{CollisionEvent, CollisionState};
use crate::outcome::TrajectoryOutcome;
use crate::prediction::TrajectoryPath;
use crate::render::SelectedBody;
use crate::types::{AU_TO_METERS, SECONDS_PER_DAY, SelectableBody, SimulationTime};

use super::icons;

/// Resource for banner state.
#[derive(Resource, Default)]
pub struct BannerState {
    /// Current trajectory outcome being displayed.
    pub outcome: Option<TrajectoryOutcome>,
    /// Asteroid the outcome belongs to, and its name.
    pub subject: Option<(Entity, String)>,
    /// Current collision notification (from actual collision events).
    pub collision: Option<CollisionEvent>,
    /// Animation progress for collision banner (0.0 to 1.0).
    pub collision_flash: f32,
}

/// Colors for banners.
mod colors {
    use bevy_egui::egui::Color32;

    pub const COLLISION_BG: Color32 = Color32::from_rgba_premultiplied(80, 30, 30, 240);
    pub const COLLISION_BORDER: Color32 = Color32::from_rgb(224, 85, 85);
    pub const ESCAPE_BG: Color32 = Color32::from_rgba_premultiplied(30, 50, 80, 240);
    pub const ESCAPE_BORDER: Color32 = Color32::from_rgb(85, 153, 221);
    pub const STABLE_BG: Color32 = Color32::from_rgba_premultiplied(30, 60, 40, 240);
    pub const STABLE_BORDER: Color32 = Color32::from_rgb(85, 176, 85);
    pub const TEXT_SECONDARY: Color32 = Color32::from_rgb(215, 215, 225);
}

/// System to update banner state.
///
/// A predicted impact from ANY asteroid takes the banner (the soonest one),
/// whether or not it is selected; otherwise the selected asteroid's outcome
/// is shown.
pub fn update_banner_state(
    selected: Res<SelectedBody>,
    trajectories: Query<(Entity, &TrajectoryPath, &AsteroidName), With<Asteroid>>,
    mut collision_state: ResMut<CollisionState>,
    mut banner_state: ResMut<BannerState>,
    sim_time: Res<SimulationTime>,
) {
    // Handle collision notifications from actual collisions
    if sim_time.paused
        && banner_state.collision.is_none()
        && let Some(collision) = collision_state.pop_notification()
    {
        banner_state.collision = Some(collision);
        banner_state.collision_flash = 1.0;
    }

    // Clear collision notification when simulation resumes
    if !sim_time.paused {
        banner_state.collision = None;
    }

    let soonest_impact = trajectories
        .iter()
        .filter_map(|(entity, trajectory, name)| match trajectory.outcome {
            TrajectoryOutcome::Collision { impact_time, .. } => {
                Some((impact_time, entity, trajectory, name))
            }
            _ => None,
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, entity, trajectory, name)| (entity, trajectory, name));

    let selected_outcome = match selected.body {
        Some(SelectableBody::Asteroid(entity)) => trajectories
            .get(entity)
            .ok()
            .filter(|(_, t, _)| t.outcome.is_determined()),
        _ => None,
    };

    match soonest_impact.or(selected_outcome) {
        Some((entity, trajectory, name)) => {
            banner_state.outcome = Some(trajectory.outcome.clone());
            banner_state.subject = Some((entity, name.0.clone()));
        }
        None => {
            banner_state.outcome = None;
            banner_state.subject = None;
        }
    }
}

/// System to animate banner effects.
pub fn animate_banners(time: Res<Time>, mut banner_state: ResMut<BannerState>) {
    if banner_state.collision_flash > 0.0 {
        banner_state.collision_flash -= time.delta_secs() / 0.3;
        banner_state.collision_flash = banner_state.collision_flash.max(0.0);
    }
}

/// System to render outcome banners.
pub fn banner_system(
    mut contexts: EguiContexts,
    banner_state: Res<BannerState>,
    mut reset_events: MessageWriter<ResetEvent>,
    mut selected: ResMut<SelectedBody>,
    sim_time: Res<SimulationTime>,
) {
    let Some(ctx) = contexts.ctx_mut().ok() else {
        return;
    };

    // Render collision notification (actual collision, highest priority)
    if let Some(collision) = &banner_state.collision {
        render_collision_notification(
            ctx,
            collision,
            banner_state.collision_flash,
            &mut reset_events,
        );
        return; // Don't show outcome banner if collision notification is showing
    }

    let Some(outcome) = &banner_state.outcome else {
        return;
    };
    let (entity, name) = banner_state
        .subject
        .clone()
        .unwrap_or((Entity::PLACEHOLDER, "Asteroid".into()));

    match outcome {
        TrajectoryOutcome::Collision {
            body_hit,
            impact_time,
            impact_velocity,
        } => {
            let is_selected = selected.body == Some(SelectableBody::Asteroid(entity));
            let select_clicked = render_collision_prediction_banner(
                ctx,
                &name,
                *body_hit,
                (*impact_time - sim_time.current).max(0.0),
                *impact_velocity,
                is_selected,
                &mut reset_events,
            );
            if select_clicked {
                selected.body = Some(SelectableBody::Asteroid(entity));
            }
        }
        TrajectoryOutcome::Escape {
            v_infinity,
            direction,
        } => {
            render_escape_banner(ctx, &name, *v_infinity, *direction);
        }
        TrajectoryOutcome::StableOrbit {
            semi_major_axis,
            eccentricity,
            period,
            ..
        } => {
            render_stable_orbit_banner(ctx, &name, *semi_major_axis, *eccentricity, *period);
        }
        TrajectoryOutcome::InProgress => {}
    }
}

/// Render actual collision notification (pauses simulation).
fn render_collision_notification(
    ctx: &egui::Context,
    collision: &CollisionEvent,
    flash_progress: f32,
    reset_events: &mut MessageWriter<ResetEvent>,
) {
    // Flash effect
    if flash_progress > 0.0 {
        let alpha = (flash_progress * 0.4 * 255.0) as u8;
        egui::Area::new(egui::Id::new("collision_flash"))
            .fixed_pos(egui::pos2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.painter().rect_filled(
                    ui.ctx().viewport_rect(),
                    0.0,
                    egui::Color32::from_rgba_unmultiplied(255, 0, 0, alpha),
                );
            });
    }

    let panel = egui::Panel::top("collision_notification")
        .frame(
            egui::Frame::NONE
                .fill(egui::Color32::from_rgba_premultiplied(60, 20, 20, 250))
                .inner_margin(egui::Margin::symmetric(16, 12))
                .stroke(egui::Stroke::new(2.0_f32, colors::COLLISION_BORDER)),
        )
        .show(
            &mut super::viewport_ui(ctx, "collision_notification_root"),
            |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(icons::icon_colored(
                        icons::WARNING,
                        18.0,
                        colors::COLLISION_BORDER,
                    ));
                    ui.add_space(8.0);

                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} IMPACTED {}",
                                collision.asteroid_name,
                                collision.body_hit.name()
                            ))
                            .strong()
                            .size(16.0)
                            .color(egui::Color32::WHITE),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "Impact velocity: {:.1} km/s",
                                collision.impact_speed_km_s()
                            ))
                            .size(14.0),
                        );
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("Reset")
                                        .size(14.0)
                                        .color(egui::Color32::WHITE),
                                )
                                .min_size(egui::vec2(60.0, 28.0)),
                            )
                            .clicked()
                        {
                            reset_events.write(ResetEvent);
                        }
                    });
                });
            },
        );

    super::block_pointer(ctx, "collision_notification", panel.response.rect);
}

/// Render the predicted-impact banner. Returns true if "Select" was clicked.
fn render_collision_prediction_banner(
    ctx: &egui::Context,
    name: &str,
    body_hit: crate::ephemeris::CelestialBodyId,
    time_to_impact: f64,
    impact_velocity: f64,
    is_selected: bool,
    reset_events: &mut MessageWriter<ResetEvent>,
) -> bool {
    let days = time_to_impact / SECONDS_PER_DAY;
    let speed_km_s = impact_velocity / 1000.0;
    let mut select_clicked = false;

    let panel = egui::Panel::top("collision_banner")
        .frame(
            egui::Frame::NONE
                .fill(colors::COLLISION_BG)
                .inner_margin(egui::Margin::symmetric(16, 8))
                .stroke(egui::Stroke::new(1.0_f32, colors::COLLISION_BORDER)),
        )
        .show(
            &mut super::viewport_ui(ctx, "collision_banner_root"),
            |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(icons::icon_colored(
                        icons::WARNING,
                        18.0,
                        colors::COLLISION_BORDER,
                    ));
                    ui.add_space(8.0);

                    let when = if days >= 2.0 {
                        format!("{:.0} days", days)
                    } else {
                        format!("{:.0} hours", time_to_impact / 3600.0)
                    };
                    ui.label(
                        egui::RichText::new(format!(
                            "{} hits {} in {}",
                            name,
                            body_hit.name(),
                            when
                        ))
                        .strong()
                        .size(16.0)
                        .color(egui::Color32::WHITE),
                    );

                    ui.separator();

                    ui.label(
                        egui::RichText::new(format!("at {:.1} km/s", speed_km_s))
                            .size(14.0)
                            .color(colors::TEXT_SECONDARY),
                    );

                    ui.separator();

                    if is_selected {
                        ui.label(
                            egui::RichText::new("Deflect it from the panel on the right →")
                                .size(14.0)
                                .color(colors::TEXT_SECONDARY),
                        );
                    } else if ui
                        .button(egui::RichText::new(format!("Select {}", name)).size(14.0))
                        .clicked()
                    {
                        select_clicked = true;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("Reset")
                                        .size(14.0)
                                        .color(egui::Color32::WHITE),
                                )
                                .min_size(egui::vec2(60.0, 28.0)),
                            )
                            .on_hover_text("Reset scenario (R)")
                            .clicked()
                        {
                            reset_events.write(ResetEvent);
                        }
                    });
                });
            },
        );

    super::block_pointer(ctx, "collision_banner", panel.response.rect);
    select_clicked
}

/// Render escape trajectory banner.
fn render_escape_banner(
    ctx: &egui::Context,
    name: &str,
    v_infinity: f64,
    _direction: bevy::math::DVec2,
) {
    let v_km_s = v_infinity / 1000.0;

    let panel = egui::Panel::top("escape_banner")
        .frame(
            egui::Frame::NONE
                .fill(colors::ESCAPE_BG)
                .inner_margin(egui::Margin::symmetric(16, 8))
                .stroke(egui::Stroke::new(1.0_f32, colors::ESCAPE_BORDER)),
        )
        .show(&mut super::viewport_ui(ctx, "escape_banner_root"), |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(icons::icon_colored(
                    icons::ARROW_RIGHT,
                    18.0,
                    colors::ESCAPE_BORDER,
                ));
                ui.add_space(8.0);

                ui.label(
                    egui::RichText::new(format!("{} leaves the Solar System", name))
                        .strong()
                        .size(16.0)
                        .color(egui::Color32::WHITE),
                );

                ui.separator();

                ui.label(
                    egui::RichText::new(format!("{:.1} km/s once far from the Sun", v_km_s))
                        .size(14.0)
                        .color(colors::TEXT_SECONDARY),
                );
            });
        });

    super::block_pointer(ctx, "escape_banner", panel.response.rect);
}

/// Render stable orbit banner.
fn render_stable_orbit_banner(
    ctx: &egui::Context,
    name: &str,
    semi_major_axis: f64,
    eccentricity: f64,
    period: f64,
) {
    let a_au = semi_major_axis / AU_TO_METERS;
    let period_years = period / (365.25 * SECONDS_PER_DAY);

    let panel = egui::Panel::top("stable_banner")
        .frame(
            egui::Frame::NONE
                .fill(colors::STABLE_BG)
                .inner_margin(egui::Margin::symmetric(16, 8))
                .stroke(egui::Stroke::new(1.0_f32, colors::STABLE_BORDER)),
        )
        .show(&mut super::viewport_ui(ctx, "stable_banner_root"), |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(icons::icon_colored(
                    icons::SUCCESS,
                    18.0,
                    colors::STABLE_BORDER,
                ));
                ui.add_space(8.0);

                ui.label(
                    egui::RichText::new(format!("No impact predicted for {}", name))
                        .strong()
                        .size(16.0)
                        .color(egui::Color32::WHITE),
                );

                ui.separator();

                ui.label(
                    egui::RichText::new(format!(
                        "orbits the Sun every {:.2} years (a = {:.3} AU, e = {:.3})",
                        period_years, a_au, eccentricity
                    ))
                    .size(14.0)
                    .color(colors::TEXT_SECONDARY),
                );
            });
        });

    super::block_pointer(ctx, "stable_banner", panel.response.rect);
}

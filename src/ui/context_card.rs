//! Context card - floating info panel near selected objects.
//!
//! Replaces the right info panel with a card that appears near the selected
//! object. Shows key information and actions inline.

use bevy::prelude::*;
use bevy_egui::{EguiContexts, egui};

use crate::asteroid::{Asteroid, AsteroidName};
use crate::collision::CollisionState;
use crate::continuous::{
    ContinuousDeflector, ContinuousDeflectorState, LaunchContinuousDeflectorEvent,
};
use crate::ephemeris::{CelestialBodyData, CelestialBodyId, Ephemeris, get_trivia};
use crate::interceptor::{
    DeflectionPayload, Interceptor, InterceptorState, LaunchInterceptorEvent,
};
use crate::outcome::TrajectoryOutcome;
use crate::physics::IntegratorStates;
use crate::prediction::TrajectoryPath;
use crate::prediction::{PredictionState, mark_asteroid_changed};
use crate::render::{CelestialBody, SelectedBody};
use crate::types::{AU_TO_METERS, BodyState, SECONDS_PER_DAY, SelectableBody, SimulationTime};

use super::deflection_helpers::{
    ALL_METHODS, DeflectionMethod, apply_deflection, calculate_flight_time_from_earth,
};
use super::icons;

mod colors {
    use bevy_egui::egui::Color32;

    pub const CARD_BG: Color32 = Color32::from_rgba_premultiplied(26, 26, 36, 230);
    pub const CARD_BORDER: Color32 = Color32::from_rgb(60, 60, 80);
    pub const DANGER: Color32 = Color32::from_rgb(224, 85, 85);
    pub const SUCCESS: Color32 = Color32::from_rgb(85, 176, 85);
    pub const SECONDARY: Color32 = Color32::from_rgb(180, 180, 190);
    pub const HINT: Color32 = Color32::from_rgb(150, 150, 165);
    pub const INFO: Color32 = Color32::from_rgb(110, 170, 235);
}

/// Card width (logical px).
pub const CARD_WIDTH: f32 = 250.0;
/// Gap between the card and the screen's right edge / top banner.
const CARD_MARGIN: f32 = 12.0;
/// Space kept free at the top for outcome banners.
const BANNER_CLEARANCE: f32 = 56.0;
/// Assumed bulk density for the size estimate (rocky asteroid, kg/m³).
const ASTEROID_DENSITY: f64 = 2000.0;

// Physical constants for formatting
const EARTH_MASS: f64 = 5.972e24; // kg
const JUPITER_MASS: f64 = 1.898e27; // kg
const SOLAR_MASS: f64 = 1.989e30; // kg
const EARTH_RADIUS: f64 = 6.371e6; // meters

/// Format mass in appropriate units (Earth/Jupiter/Solar masses).
fn format_mass(mass_kg: f64) -> String {
    if mass_kg >= SOLAR_MASS * 0.001 {
        format!("{:.3} Solar masses", mass_kg / SOLAR_MASS)
    } else if mass_kg >= JUPITER_MASS * 0.1 {
        format!("{:.2} Jupiter masses", mass_kg / JUPITER_MASS)
    } else {
        format!("{:.3} Earth masses", mass_kg / EARTH_MASS)
    }
}

/// Format radius in appropriate units.
fn format_radius(radius_m: f64) -> String {
    if radius_m >= EARTH_RADIUS * 0.5 {
        format!("{:.2} Earth radii", radius_m / EARTH_RADIUS)
    } else {
        format!("{:.0} km", radius_m / 1000.0)
    }
}

/// Format orbital period in days or years.
fn format_period(days: f64) -> String {
    if days >= 365.25 * 2.0 {
        format!("{:.1} years", days / 365.25)
    } else {
        format!("{:.1} days", days)
    }
}

/// Format a mass in kg in scientific notation ("3.0×10¹⁰ kg").
pub fn format_mass_sci(mass_kg: f64) -> String {
    if mass_kg <= 0.0 || !mass_kg.is_finite() {
        return "0 kg".into();
    }
    let exponent = mass_kg.log10().floor() as i32;
    let mantissa = mass_kg / 10f64.powi(exponent);
    format!("{:.1}×10{} kg", mantissa, superscript(exponent))
}

/// Parse a mass typed as "3e10", "3.0×10^10", "3.0×10¹⁰" (kg).
fn parse_mass(text: &str) -> Option<f64> {
    let normal: String = text
        .trim()
        .trim_end_matches("kg")
        .trim()
        .chars()
        .map(|c| match c {
            '⁰' => '0',
            '¹' => '1',
            '²' => '2',
            '³' => '3',
            '⁴' => '4',
            '⁵' => '5',
            '⁶' => '6',
            '⁷' => '7',
            '⁸' => '8',
            '⁹' => '9',
            '⁻' => '-',
            c => c,
        })
        .collect();
    let normal = normal
        .replace("×10^", "e")
        .replace("x10^", "e")
        .replace("×10", "e");
    normal.parse::<f64>().ok().filter(|m| *m > 0.0)
}

/// Integer as Unicode superscript digits.
fn superscript(n: i32) -> String {
    n.to_string()
        .chars()
        .map(|c| match c {
            '-' => '⁻',
            '0' => '⁰',
            '1' => '¹',
            '2' => '²',
            '3' => '³',
            '4' => '⁴',
            '5' => '⁵',
            '6' => '⁶',
            '7' => '⁷',
            '8' => '⁸',
            _ => '⁹',
        })
        .collect()
}

/// Diameter (m) of a sphere of `mass_kg` at [`ASTEROID_DENSITY`].
pub fn asteroid_diameter_m(mass_kg: f64) -> f64 {
    (6.0 * mass_kg / (std::f64::consts::PI * ASTEROID_DENSITY)).cbrt()
}

/// Format a length in m/km for the size estimate.
fn format_size(m: f64) -> String {
    if m >= 1000.0 {
        format!("{:.1} km", m / 1000.0)
    } else {
        format!("{:.0} m", m)
    }
}

/// Format a distance in metres as km / million km / AU.
pub fn format_distance(m: f64) -> String {
    let km = m / 1000.0;
    if m >= 0.1 * AU_TO_METERS {
        format!("{:.2} AU", m / AU_TO_METERS)
    } else if km >= 1e6 {
        format!("{:.1} M km", km / 1e6)
    } else {
        format!("{:.0} km", km)
    }
}

/// Format a duration in seconds as days (or hours when short).
pub fn format_duration(seconds: f64) -> String {
    let days = seconds / SECONDS_PER_DAY;
    if days >= 2.0 {
        format!("{:.0} days", days)
    } else {
        format!("{:.0} hours", seconds / 3600.0)
    }
}

/// Window for the selection card, docked at the top right.
fn card_window(id: &'static str) -> egui::Window<'static> {
    egui::Window::new(id)
        .title_bar(false)
        .resizable(false)
        .collapsible(false)
        .movable(false)
        .anchor(
            egui::Align2::RIGHT_TOP,
            egui::vec2(-CARD_MARGIN, BANNER_CLEARANCE),
        )
        .frame(
            egui::Frame::NONE
                .fill(colors::CARD_BG)
                .inner_margin(12.0)
                .stroke(egui::Stroke::new(1.0_f32, colors::CARD_BORDER))
                .corner_radius(6.0),
        )
}

/// System to render the selection card (docked top right).
#[allow(clippy::too_many_arguments)]
pub fn context_card_system(
    mut commands: Commands,
    mut contexts: EguiContexts,
    mut selected: ResMut<SelectedBody>,
    collision_state: Res<CollisionState>,
    celestial_bodies: Query<(Entity, &CelestialBody)>,
    mut asteroids: Query<(Entity, &AsteroidName, &mut BodyState), With<Asteroid>>,
    (deflectors, interceptors, trajectories): (
        Query<&ContinuousDeflector>,
        Query<&Interceptor>,
        Query<&TrajectoryPath>,
    ),
    ephemeris: Res<Ephemeris>,
    sim_time: Res<SimulationTime>,
    closest: Res<super::trajectory_markers::SelectedClosestApproach>,
    mut integrator_states: ResMut<IntegratorStates>,
    mut prediction_state: ResMut<PredictionState>,
    mut launch_events: MessageWriter<LaunchInterceptorEvent>,
    mut continuous_launch_events: MessageWriter<LaunchContinuousDeflectorEvent>,
) {
    let Some(ctx) = contexts.ctx_mut().ok() else {
        return;
    };

    match selected.body {
        Some(SelectableBody::Celestial(entity)) => {
            if let Ok((_, body)) = celestial_bodies.get(entity)
                && let Some(pos) = ephemeris.get_position_by_id(body.id, sim_time.current)
                && let Some(data) = ephemeris.get_body_data_by_id(body.id)
            {
                let velocity = ephemeris
                    .get_velocity_by_id(body.id, sim_time.current)
                    .map(|v| v.length())
                    .unwrap_or(0.0);
                render_celestial_card(ctx, body, data, pos.length(), velocity);
            }
        }
        Some(SelectableBody::Asteroid(entity)) => {
            // Skip rendering if asteroid is colliding (in one-frame window before despawn)
            if collision_state.is_colliding(entity) {
                return;
            }
            let Ok((_, name, mut body_state)) = asteroids.get_mut(entity) else {
                // Despawned (impact, split, delete): drop the stale selection.
                selected.body = None;
                return;
            };

            let earth_pos = ephemeris
                .get_position_by_id(CelestialBodyId::Earth, sim_time.current)
                .unwrap_or(bevy::math::DVec2::new(AU_TO_METERS, 0.0));
            let flight_time_seconds = calculate_flight_time_from_earth(body_state.pos, earth_pos);

            let missions = collect_missions(entity, &deflectors, &interceptors, sim_time.current);
            let outcome = trajectories.get(entity).ok().map(|t| &t.outcome);

            let earth_distance = (body_state.pos - earth_pos).length();
            let result = render_asteroid_card(
                ctx,
                &name.0,
                &mut body_state,
                earth_distance,
                outcome,
                closest.value,
                sim_time.current,
                &missions,
                flight_time_seconds,
            );

            if result.mass_changed {
                mark_asteroid_changed(&mut prediction_state, entity);
            }

            if result.delete_clicked {
                commands.entity(entity).despawn();
                integrator_states.remove(entity);
                selected.body = None;
            }

            if let Some(method) = result.selected_method {
                apply_deflection(
                    entity,
                    method,
                    flight_time_seconds,
                    &mut launch_events,
                    &mut continuous_launch_events,
                );
            }
        }
        None => {}
    }
}

/// Outcome area's minimum height: two outcome lines and the closest approach.
const OUTCOME_MIN_HEIGHT: f32 = 58.0;

/// Lay out `add_contents`, then pad it to the tallest it has been (at least
/// `min`): content that grows and shrinks doesn't move what follows.
fn stable_height(ui: &mut egui::Ui, id: &str, min: f32, add_contents: impl FnOnce(&mut egui::Ui)) {
    let top = ui.cursor().top();
    add_contents(ui);
    let used = ui.cursor().top() - top;
    let key = egui::Id::new(id);
    let height = ui.data(|d| d.get_temp::<f32>(key)).unwrap_or(min).max(used);
    ui.data_mut(|d| d.insert_temp(key, height));
    if used < height {
        ui.add_space(height - used);
    }
}

/// A deflection mission aimed at the selected asteroid, for the card.
struct MissionLine {
    icon: &'static str,
    name: &'static str,
    status: String,
    color: egui::Color32,
    /// Fuel left (0–1), for operating ion beams.
    fuel: Option<f32>,
}

/// Missions (interceptors in flight, continuous deflectors) targeting `entity`.
fn collect_missions(
    entity: Entity,
    deflectors: &Query<&ContinuousDeflector>,
    interceptors: &Query<&Interceptor>,
    now: f64,
) -> Vec<MissionLine> {
    let mut lines = Vec::new();

    for interceptor in interceptors.iter() {
        if interceptor.target != entity || interceptor.state != InterceptorState::InFlight {
            continue;
        }
        let method = match interceptor.payload {
            DeflectionPayload::Kinetic { .. } => DeflectionMethod::Kinetic,
            DeflectionPayload::Nuclear { .. } => DeflectionMethod::Nuclear,
            DeflectionPayload::NuclearSplit { .. } => DeflectionMethod::NuclearSplit,
        };
        lines.push(MissionLine {
            icon: method.icon(),
            name: method.name(),
            status: format!(
                "arrives in {}",
                format_duration((interceptor.arrival_time - now).max(0.0))
            ),
            color: colors::SECONDARY,
            fuel: None,
        });
    }

    for deflector in deflectors.iter().filter(|d| d.target == entity) {
        let (icon, name) = deflector_display(&deflector.payload);
        let (status, color, fuel) = match &deflector.state {
            ContinuousDeflectorState::EnRoute { arrival_time } => (
                format!(
                    "arrives in {}",
                    format_duration((arrival_time - now).max(0.0))
                ),
                colors::SECONDARY,
                None,
            ),
            ContinuousDeflectorState::Operating {
                fuel_consumed,
                accumulated_delta_v,
                ..
            } => (
                format!("pushing · Δv {:.1} mm/s", accumulated_delta_v * 1000.0),
                colors::SUCCESS,
                deflector
                    .payload
                    .initial_fuel()
                    .map(|f| ((f - fuel_consumed).max(0.0) / f) as f32),
            ),
            ContinuousDeflectorState::FuelDepleted { total_delta_v, .. }
            | ContinuousDeflectorState::Complete { total_delta_v, .. } => (
                format!("done · Δv {:.1} mm/s", total_delta_v * 1000.0),
                colors::SECONDARY,
                None,
            ),
            ContinuousDeflectorState::Cancelled => continue,
        };
        lines.push(MissionLine {
            icon,
            name,
            status,
            color,
            fuel,
        });
    }

    lines
}

/// Result from rendering asteroid card.
struct AsteroidCardResult {
    delete_clicked: bool,
    /// The mass was edited (predictions with thrust depend on it).
    mass_changed: bool,
    /// Deflection method the user launched (None if none clicked).
    selected_method: Option<DeflectionMethod>,
}

fn render_celestial_card(
    ctx: &egui::Context,
    body: &CelestialBody,
    body_data: &CelestialBodyData,
    distance_from_sun: f64,
    current_velocity: f64,
) {
    card_window("Selected Body").show(ctx, |ui| {
        ui.set_width(CARD_WIDTH);

        // Header with icon and name
        ui.horizontal(|ui| {
            ui.label(icons::icon(celestial_icon(body.id), 16.0));
            ui.label(egui::RichText::new(&body.name).strong().size(16.0));
        });
        ui.label(
            egui::RichText::new(celestial_type_detailed(body.id))
                .color(colors::SECONDARY)
                .size(13.0),
        );

        ui.separator();

        if body.id != CelestialBodyId::Sun {
            ui.label(
                egui::RichText::new(format!(
                    "{} from the Sun · {:.1} km/s",
                    format_distance(distance_from_sun),
                    current_velocity / 1000.0
                ))
                .size(14.0),
            );

            if let Some(orbit) = &body_data.orbit {
                let period_days = std::f64::consts::TAU / orbit.mean_motion / 86400.0;
                ui.label(
                    egui::RichText::new(format!("Orbital period: {}", format_period(period_days)))
                        .size(14.0),
                );
            }
            ui.add_space(4.0);
        }

        let trivia = get_trivia(body.id);
        render_body_properties(ui, body.id, body_data, &trivia);

        ui.add_space(6.0);
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label(icons::icon_colored(icons::INFO, 13.0, colors::SECONDARY));
            ui.label(
                egui::RichText::new(trivia.fun_fact)
                    .color(colors::SECONDARY)
                    .size(13.0),
            );
        });
        ui.add_space(4.0);
        ui.label(
            egui::RichText::new("Double-click or F to follow · Esc to close")
                .color(colors::HINT)
                .size(12.0),
        );
    });
}

/// Render the outcome line for the selected asteroid's prediction.
fn render_outcome(ui: &mut egui::Ui, outcome: Option<&TrajectoryOutcome>, now: f64) {
    let (icon, text, color) = match outcome {
        Some(TrajectoryOutcome::Collision {
            body_hit,
            impact_time,
            impact_velocity,
        }) => (
            icons::WARNING,
            format!(
                "Hits {} in {} at {:.1} km/s",
                body_hit.name(),
                format_duration((impact_time - now).max(0.0)),
                impact_velocity / 1000.0
            ),
            colors::DANGER,
        ),
        Some(TrajectoryOutcome::Escape { v_infinity, .. }) => (
            icons::ARROW_RIGHT,
            format!("Leaves the Solar System ({:.1} km/s)", v_infinity / 1000.0),
            colors::INFO,
        ),
        Some(TrajectoryOutcome::StableOrbit {
            perihelion,
            aphelion,
            ..
        }) => (
            icons::SUCCESS,
            format!(
                "No impact predicted · orbit {:.2}–{:.2} AU from the Sun",
                perihelion / AU_TO_METERS,
                aphelion / AU_TO_METERS
            ),
            colors::SUCCESS,
        ),
        Some(TrajectoryOutcome::InProgress) | None => (
            icons::CLOCK,
            "Predicting trajectory…".to_string(),
            colors::SECONDARY,
        ),
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(icons::icon_colored(icon, 16.0, color));
        ui.label(egui::RichText::new(text).color(color).size(14.0).strong());
    });
}

/// Render the selection card for an asteroid.
#[allow(clippy::too_many_arguments)]
fn render_asteroid_card(
    ctx: &egui::Context,
    name: &str,
    body_state: &mut BodyState,
    earth_distance: f64,
    outcome: Option<&TrajectoryOutcome>,
    closest: Option<super::trajectory_markers::ClosestApproach>,
    now: f64,
    missions: &[MissionLine],
    flight_time_seconds: f64,
) -> AsteroidCardResult {
    let mut result = AsteroidCardResult {
        delete_clicked: false,
        mass_changed: false,
        selected_method: None,
    };

    card_window("Asteroid").show(ctx, |ui| {
        ui.set_width(CARD_WIDTH);

        // Header
        ui.horizontal(|ui| {
            ui.label(icons::icon(icons::ASTEROID, 16.0));
            ui.label(egui::RichText::new(name).strong().size(16.0));
        });
        ui.add_space(2.0);
        // The outcome changes as the forecast updates (one line or two, with
        // or without the closest approach): keep its height steady so the
        // buttons below don't move under the pointer.
        stable_height(ui, "asteroid_card_outcome", OUTCOME_MIN_HEIGHT, |ui| {
            render_outcome(ui, outcome, now);
            if let Some(TrajectoryOutcome::Collision { impact_time, .. }) = outcome {
                ui.label(
                    egui::RichText::new(format!(
                        "Impact on {}",
                        super::dock::format_date_short(*impact_time)
                    ))
                    .size(13.0)
                    .color(colors::SECONDARY),
                );
            } else if let Some(c) = closest {
                ui.label(
                    egui::RichText::new(format!(
                        "Closest to Earth: {} in {}",
                        super::trajectory_markers::format_miss_distance(c.distance),
                        format_duration((c.time - now).max(0.0))
                    ))
                    .size(13.0)
                    .color(colors::SECONDARY),
                );
            }
        });

        ui.separator();

        // Key stats
        ui.label(
            egui::RichText::new(format!(
                "{:.1} km/s · {} from the Sun",
                body_state.vel.length() / 1000.0,
                format_distance(body_state.pos.length())
            ))
            .size(14.0),
        );
        ui.label(
            egui::RichText::new(format!("{} from Earth", format_distance(earth_distance)))
                .size(14.0)
                .color(colors::SECONDARY),
        );

        // Mass: one logarithmic slider; the value can be typed ("3e10")
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("Mass").size(14.0));
            let response = ui
                .add(
                    egui::Slider::new(&mut body_state.mass, 1e6..=1e18)
                        .logarithmic(true)
                        .custom_formatter(|v, _| format_mass_sci(v))
                        .custom_parser(parse_mass)
                        .show_value(true),
                )
                .on_hover_text("Drag, or click the value and type e.g. 3e10");
            if response.changed() {
                result.mass_changed = true;
            }
        });
        ui.label(
            egui::RichText::new(format!(
                "≈ {} across if rocky",
                format_size(asteroid_diameter_m(body_state.mass))
            ))
            .size(12.0)
            .color(colors::SECONDARY),
        );

        // Deflection: labelled buttons, instant left, continuous right
        ui.add_space(4.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new("DEFLECT").strong().size(12.0));
            ui.label(
                egui::RichText::new(format!(
                    "· reaches it in ~{}",
                    format_duration(flight_time_seconds)
                ))
                .size(12.0)
                .color(colors::SECONDARY),
            );
        });
        let button_width = (CARD_WIDTH - 6.0) / 2.0;
        egui::Grid::new("deflect_grid")
            .num_columns(2)
            .spacing([6.0, 6.0])
            .show(ui, |ui| {
                let instant: Vec<_> = ALL_METHODS.iter().filter(|m| !m.is_continuous()).collect();
                let continuous: Vec<_> = ALL_METHODS.iter().filter(|m| m.is_continuous()).collect();
                for row in 0..instant.len().max(continuous.len()) {
                    for column in [&instant, &continuous] {
                        if let Some(method) = column.get(row) {
                            if deflect_button(ui, **method, button_width).clicked() {
                                result.selected_method = Some(**method);
                            }
                        } else {
                            ui.label("");
                        }
                    }
                    ui.end_row();
                }
            });
        ui.label(
            egui::RichText::new("Left: one push · Right: steady push")
                .size(12.0)
                .color(colors::HINT),
        );

        // Missions on their way or at work: below the buttons, so a new
        // one doesn't push them down
        if !missions.is_empty() {
            ui.add_space(4.0);
            ui.separator();
            ui.label(
                egui::RichText::new("MISSIONS")
                    .strong()
                    .size(12.0)
                    .color(colors::SECONDARY),
            );
            for mission in missions {
                ui.horizontal(|ui| {
                    ui.label(icons::icon_colored(mission.icon, 14.0, mission.color));
                    ui.label(egui::RichText::new(mission.name).size(13.0));
                    ui.label(
                        egui::RichText::new(&mission.status)
                            .size(13.0)
                            .color(mission.color),
                    );
                });
                if let Some(fuel) = mission.fuel {
                    ui.add(
                        egui::ProgressBar::new(fuel)
                            .desired_width(CARD_WIDTH)
                            .desired_height(4.0),
                    )
                    .on_hover_text(format!("Fuel {:.0}%", fuel * 100.0));
                }
            }
        }

        ui.add_space(6.0);
        if ui
            .add(
                egui::Button::new(icons::icon_text(
                    icons::CLOSE,
                    "Delete asteroid",
                    13.0,
                    colors::DANGER,
                ))
                .frame(false),
            )
            .on_hover_text("Delete (Del)")
            .clicked()
        {
            result.delete_clicked = true;
        }
    });

    result
}

/// One labelled deflection button.
fn deflect_button(ui: &mut egui::Ui, method: DeflectionMethod, width: f32) -> egui::Response {
    let color = method.color();
    let mut label = icons::icon_text(method.icon(), method.name(), 14.0, egui::Color32::WHITE);
    // Its keyboard shortcut, dimmed, after the name
    label.append(
        method.hotkey().1,
        8.0,
        egui::TextFormat {
            font_id: egui::FontId::monospace(15.0),
            color: egui::Color32::from_gray(215),
            valign: egui::Align::Center,
            ..Default::default()
        },
    );
    ui.add_sized(
        [width, 30.0],
        egui::Button::new(label)
            .fill(egui::Color32::from_rgba_premultiplied(
                color.r() / 3,
                color.g() / 3,
                color.b() / 3,
                220,
            ))
            .stroke(egui::Stroke::new(1.5_f32, color)),
    )
    .on_hover_text(method.description())
}

/// Get display info for a deflector payload.
fn deflector_display(
    payload: &crate::continuous::ContinuousPayload,
) -> (&'static str, &'static str) {
    use crate::continuous::ContinuousPayload;
    use crate::ui::icons;
    match payload {
        ContinuousPayload::IonBeam { .. } => (icons::ION_BEAM, "Ion Beam"),
        ContinuousPayload::LaserAblation { .. } => (icons::LASER, "Laser Ablation"),
        ContinuousPayload::SolarSail { .. } => (icons::SOLAR_SAIL, "Solar Sail"),
    }
}

/// Get icon for a celestial body.
fn celestial_icon(id: CelestialBodyId) -> &'static str {
    use crate::ui::icons;
    match id {
        CelestialBodyId::Sun => icons::SUN,
        _ if CelestialBodyId::PLANETS.contains(&id) => icons::PLANET,
        _ => icons::MOON, // Moons
    }
}

/// Get detailed type description for a celestial body.
fn celestial_type_detailed(id: CelestialBodyId) -> &'static str {
    match id {
        CelestialBodyId::Sun => "Star",
        CelestialBodyId::Mercury | CelestialBodyId::Venus => "Terrestrial Planet",
        CelestialBodyId::Earth => "Terrestrial Planet",
        CelestialBodyId::Mars => "Terrestrial Planet",
        CelestialBodyId::Jupiter | CelestialBodyId::Saturn => "Gas Giant",
        CelestialBodyId::Uranus | CelestialBodyId::Neptune => "Ice Giant",
        CelestialBodyId::Moon => "Natural Satellite",
        CelestialBodyId::Phobos | CelestialBodyId::Deimos => "Martian Moon",
        CelestialBodyId::Io
        | CelestialBodyId::Europa
        | CelestialBodyId::Ganymede
        | CelestialBodyId::Callisto => "Jovian Moon",
        CelestialBodyId::Titan | CelestialBodyId::Enceladus => "Saturnian Moon",
    }
}

/// Render body-specific properties based on type.
fn render_body_properties(
    ui: &mut egui::Ui,
    id: CelestialBodyId,
    body_data: &CelestialBodyData,
    trivia: &crate::ephemeris::data::CelestialBodyTrivia,
) {
    // Mass and radius for all bodies
    ui.label(egui::RichText::new(format!("Mass: {}", format_mass(body_data.mass))).size(13.0));
    ui.label(
        egui::RichText::new(format!("Radius: {}", format_radius(body_data.radius))).size(13.0),
    );

    // Surface gravity for all
    ui.label(
        egui::RichText::new(format!("Surface gravity: {:.2}g", trivia.surface_gravity_g))
            .size(13.0),
    );

    // Type-specific properties
    match id {
        CelestialBodyId::Sun => {
            // Sun-specific: nothing extra beyond the basics
        }
        CelestialBodyId::Mercury
        | CelestialBodyId::Venus
        | CelestialBodyId::Earth
        | CelestialBodyId::Mars => {
            // Terrestrial: day length
            if let Some(day_hours) = trivia.day_length_hours {
                let day_str = if day_hours >= 24.0 {
                    format!("{:.1} days", day_hours / 24.0)
                } else {
                    format!("{:.1}h", day_hours)
                };
                ui.label(egui::RichText::new(format!("Day length: {}", day_str)).size(13.0));
            }
        }
        CelestialBodyId::Jupiter | CelestialBodyId::Saturn => {
            // Gas giants: moons count, rings
            if let Some(moons) = trivia.known_moons {
                ui.label(egui::RichText::new(format!("Known moons: {}", moons)).size(13.0));
            }
            if trivia.has_rings {
                ui.label(egui::RichText::new("Has prominent rings").size(13.0));
            }
        }
        CelestialBodyId::Uranus | CelestialBodyId::Neptune => {
            // Ice giants: moons count, special note for Uranus tilt
            if let Some(moons) = trivia.known_moons {
                ui.label(egui::RichText::new(format!("Known moons: {}", moons)).size(13.0));
            }
            if id == CelestialBodyId::Uranus {
                ui.label(egui::RichText::new("Axial tilt: 98°").size(13.0));
            }
        }
        _ => {
            // Moons: parent body info is implicit from the type label
            // Hill sphere if significant
            if body_data.hill_sphere > 1e6 {
                let hill_km = body_data.hill_sphere / 1000.0;
                ui.label(egui::RichText::new(format!("Hill sphere: {:.0} km", hill_km)).size(13.0));
            }
        }
    }
}

/// Launch a countermeasure with its key (see [`DeflectionMethod::hotkey`]):
/// at the selected asteroid, or at the only asteroid if none is selected.
/// Easier than chasing a card button while the view moves.
#[allow(clippy::too_many_arguments)]
pub fn deflection_hotkeys(
    keys: Res<ButtonInput<KeyCode>>,
    mut contexts: EguiContexts,
    mut selected: ResMut<SelectedBody>,
    asteroids: Query<(Entity, &BodyState), With<Asteroid>>,
    ephemeris: Res<Ephemeris>,
    sim_time: Res<SimulationTime>,
    mut launch_events: MessageWriter<LaunchInterceptorEvent>,
    mut continuous_launch_events: MessageWriter<LaunchContinuousDeflectorEvent>,
) {
    let Some(method) = ALL_METHODS
        .iter()
        .copied()
        .find(|m| keys.just_pressed(m.hotkey().0))
    else {
        return;
    };
    // Typing into a text field (the mass box) isn't a command.
    if let Ok(ctx) = contexts.ctx_mut()
        && ctx.egui_wants_keyboard_input()
    {
        return;
    }

    let target = match selected.body {
        Some(SelectableBody::Asteroid(entity)) => asteroids.get(entity).ok(),
        _ => {
            let mut all = asteroids.iter();
            match (all.next(), all.next()) {
                (Some(only), None) => Some(only),
                _ => None,
            }
        }
    };
    let Some((entity, state)) = target else {
        return;
    };
    // Show what was launched at: its card lists the mission.
    selected.body = Some(SelectableBody::Asteroid(entity));

    let earth_pos = ephemeris
        .get_position_by_id(CelestialBodyId::Earth, sim_time.current)
        .unwrap_or(bevy::math::DVec2::new(AU_TO_METERS, 0.0));
    apply_deflection(
        entity,
        method,
        calculate_flight_time_from_earth(state.pos, earth_pos),
        &mut launch_events,
        &mut continuous_launch_events,
    );
}

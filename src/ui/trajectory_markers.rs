//! Markers on predicted trajectories: where an impact happens, and how close
//! a miss comes to Earth.
//!
//! The trajectory line alone doesn't say *where* the target will be: in the
//! default scenario the asteroid's path runs along Earth's orbit and meets
//! Earth far from where Earth is drawn now. These markers spell it out.

use bevy::math::DVec2;
use bevy::prelude::*;
use bevy_egui::{EguiContexts, egui};

use crate::asteroid::Asteroid;
use crate::camera::{MainCamera, RENDER_SCALE};
use crate::ephemeris::{CelestialBodyId, Ephemeris};
use crate::outcome::TrajectoryOutcome;
use crate::prediction::{TrajectoryPath, TrajectoryPoint};
use crate::render::SelectedBody;
use crate::types::{AU_TO_METERS, SECONDS_PER_DAY, SelectableBody, SimulationTime};

/// Earth–Moon distance (m), for "lunar distances" in miss labels.
pub const LUNAR_DISTANCE: f64 = 384_400_000.0;

/// The closest a predicted trajectory comes to a body.
#[derive(Clone, Copy, Debug)]
pub struct ClosestApproach {
    /// Time of closest approach (J2000 seconds).
    pub time: f64,
    /// Distance between the centres (m).
    pub distance: f64,
    /// Asteroid position then (m).
    pub asteroid_pos: DVec2,
    /// Body position then (m).
    pub body_pos: DVec2,
}

/// Closest approach of `points` to `body`, treating motion relative to the
/// body as linear between samples (so it doesn't depend on the sampling).
pub fn closest_approach(
    points: &[TrajectoryPoint],
    ephemeris: &Ephemeris,
    body: CelestialBodyId,
) -> Option<ClosestApproach> {
    let samples: Vec<(f64, DVec2, DVec2)> = points
        .iter()
        .filter_map(|p| {
            ephemeris
                .get_position_by_id(body, p.time)
                .map(|b| (p.time, p.pos, b))
        })
        .collect();

    let mut best: Option<ClosestApproach> = None;
    let mut consider = |c: ClosestApproach| {
        if best.is_none_or(|b| c.distance < b.distance) {
            best = Some(c);
        }
    };

    for (time, pos, body_pos) in samples.iter().copied() {
        consider(ClosestApproach {
            time,
            distance: (pos - body_pos).length(),
            asteroid_pos: pos,
            body_pos,
        });
    }
    for pair in samples.windows(2) {
        let (t0, p0, b0) = pair[0];
        let (t1, p1, b1) = pair[1];
        let r0 = p0 - b0;
        let dr = (p1 - b1) - r0;
        let len2 = dr.length_squared();
        if len2 <= 0.0 {
            continue;
        }
        let s = (-r0.dot(dr) / len2).clamp(0.0, 1.0);
        if s > 0.0 && s < 1.0 {
            consider(ClosestApproach {
                time: t0 + (t1 - t0) * s,
                distance: (r0 + dr * s).length(),
                asteroid_pos: p0.lerp(p1, s),
                body_pos: b0.lerp(b1, s),
            });
        }
    }
    best
}

/// Describe a miss distance: in Earth radii when very close, else lunar
/// distances or AU.
pub fn format_miss_distance(distance: f64) -> String {
    const EARTH_RADIUS: f64 = 6.371e6;
    if distance < 10.0 * EARTH_RADIUS {
        format!("{:.1} Earth radii", distance / EARTH_RADIUS)
    } else if distance < 0.05 * AU_TO_METERS {
        format!("{:.1} lunar distances", distance / LUNAR_DISTANCE)
    } else {
        format!("{:.2} AU", distance / AU_TO_METERS)
    }
}

/// Cached closest approach of the selected asteroid's trajectory to Earth.
#[derive(Resource, Default)]
pub struct SelectedClosestApproach {
    /// Trajectory the value was computed for: entity and a hash of its points.
    key: Option<(Entity, u64)>,
    /// The closest approach to Earth, if computed.
    pub value: Option<ClosestApproach>,
}

/// Recompute [`SelectedClosestApproach`] when the selected trajectory changes.
pub fn update_selected_closest_approach(
    selected: Res<SelectedBody>,
    trajectories: Query<&TrajectoryPath, With<Asteroid>>,
    ephemeris: Res<Ephemeris>,
    mut cache: ResMut<SelectedClosestApproach>,
) {
    let Some(SelectableBody::Asteroid(entity)) = selected.body else {
        cache.key = None;
        cache.value = None;
        return;
    };
    let Ok(trajectory) = trajectories.get(entity) else {
        cache.key = None;
        cache.value = None;
        return;
    };
    // Hash every point: a recomputed forecast can keep the same length and
    // end time (an edit while paused), and hashing is far cheaper than the
    // ephemeris lookups below.
    let mut hasher = std::hash::DefaultHasher::new();
    for p in &trajectory.points {
        std::hash::Hash::hash(
            &(p.time.to_bits(), p.pos.x.to_bits(), p.pos.y.to_bits()),
            &mut hasher,
        );
    }
    let key = (entity, std::hash::Hasher::finish(&hasher));
    if cache.key == Some(key) {
        return;
    }
    cache.key = Some(key);
    cache.value = closest_approach(&trajectory.points, &ephemeris, CelestialBodyId::Earth);
}

/// Draw `text` anchored at `pos` on a dark rounded backdrop, so it stays
/// readable over orbit and trajectory lines.
fn label(
    painter: &egui::Painter,
    pos: egui::Pos2,
    anchor: egui::Align2,
    text: String,
    font: egui::FontId,
    color: egui::Color32,
) {
    let galley = painter.layout_no_wrap(text, font, color);
    let rect = anchor.anchor_size(pos, galley.size());
    painter.rect_filled(
        rect.expand2(egui::vec2(5.0, 2.0)),
        4.0,
        egui::Color32::from_rgba_unmultiplied(20, 20, 28, 200),
    );
    painter.galley(rect.min, galley, color);
}

/// Colours for markers.
const IMPACT: egui::Color32 = egui::Color32::from_rgb(255, 90, 90);
const MISS: egui::Color32 = egui::Color32::from_rgb(120, 220, 150);

/// Draw impact markers for every trajectory that ends in a collision, and the
/// closest approach to Earth for the selected asteroid when it misses.
pub fn draw_trajectory_markers(
    mut contexts: EguiContexts,
    camera_query: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    trajectories: Query<(Entity, &TrajectoryPath), With<Asteroid>>,
    selected: Res<SelectedBody>,
    closest: Res<SelectedClosestApproach>,
    sim_time: Res<SimulationTime>,
) {
    let Ok(ctx) = contexts.ctx_mut() else {
        return;
    };
    let Ok((camera, camera_transform)) = camera_query.single() else {
        return;
    };
    let to_screen = |pos: DVec2| -> Option<egui::Pos2> {
        let world = Vec3::new(
            (pos.x * RENDER_SCALE) as f32,
            (pos.y * RENDER_SCALE) as f32,
            0.0,
        );
        camera
            .world_to_viewport(camera_transform, world)
            .ok()
            .map(|p| egui::pos2(p.x, p.y))
    };
    // Under windows and panels, over the world.
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Background,
        egui::Id::new("trajectory_markers"),
    ));
    let font = egui::FontId::proportional(13.0);

    let selected_entity = match selected.body {
        Some(SelectableBody::Asteroid(e)) => Some(e),
        _ => None,
    };

    for (entity, trajectory) in trajectories.iter() {
        let TrajectoryOutcome::Collision {
            body_hit,
            impact_time,
            ..
        } = trajectory.outcome
        else {
            continue;
        };
        let Some(last) = trajectory.points.last() else {
            continue;
        };
        let Some(p) = to_screen(last.pos) else {
            continue;
        };
        let alpha = if selected_entity == Some(entity) {
            255
        } else {
            150
        };
        let color =
            egui::Color32::from_rgba_unmultiplied(IMPACT.r(), IMPACT.g(), IMPACT.b(), alpha);
        let stroke = egui::Stroke::new(2.0, color);
        painter.circle_stroke(p, 9.0, stroke);
        let d = 5.0;
        painter.line_segment([p + egui::vec2(-d, -d), p + egui::vec2(d, d)], stroke);
        painter.line_segment([p + egui::vec2(-d, d), p + egui::vec2(d, -d)], stroke);
        let days = ((impact_time - sim_time.current) / SECONDS_PER_DAY).max(0.0);
        label(
            &painter,
            p + egui::vec2(0.0, 14.0),
            egui::Align2::CENTER_TOP,
            format!(
                "Impact with {} · {} ({:.0} d)",
                body_hit.name(),
                super::dock::format_date_short(impact_time),
                days
            ),
            font.clone(),
            color,
        );
    }

    // Closest approach to Earth for a selected asteroid that misses
    if let Some(entity) = selected_entity
        && let Ok((_, trajectory)) = trajectories.get(entity)
        && !matches!(trajectory.outcome, TrajectoryOutcome::Collision { .. })
        && let Some(approach) = closest.value
        && approach.distance < 0.5 * AU_TO_METERS
        && let (Some(a), Some(b)) = (
            to_screen(approach.asteroid_pos),
            to_screen(approach.body_pos),
        )
    {
        let stroke = egui::Stroke::new(1.5, MISS);
        painter.circle_stroke(a, 6.0, stroke);
        // Dashed line from the asteroid to where Earth will be then
        let dashes = egui::Shape::dashed_line(&[a, b], stroke, 6.0, 4.0);
        painter.extend(dashes);
        painter.circle_stroke(
            b,
            6.0,
            egui::Stroke::new(1.5, egui::Color32::from_rgb(90, 140, 255)),
        );
        let days = ((approach.time - sim_time.current) / SECONDS_PER_DAY).max(0.0);
        label(
            &painter,
            a + egui::vec2(0.0, 12.0),
            egui::Align2::CENTER_TOP,
            format!(
                "Misses Earth by {} · {} ({:.0} d)",
                format_miss_distance(approach.distance),
                super::dock::format_date_short(approach.time),
                days
            ),
            font,
            MISS,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn miss_distance_units() {
        assert!(format_miss_distance(3.0e7).contains("Earth radii"));
        assert!(format_miss_distance(2.0e9).contains("lunar"));
        assert!(format_miss_distance(0.3 * AU_TO_METERS).contains("AU"));
    }
}

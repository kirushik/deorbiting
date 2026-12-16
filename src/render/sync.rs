//! Position synchronization between physics and rendering.
//!
//! Updates visual Transform positions from physics state (BodyState for asteroids)
//! or Ephemeris resource (for celestial bodies).

use bevy::{math::DVec2, prelude::*};

use crate::asteroid::{Asteroid, AsteroidVisual};
use crate::camera::{CameraState, RENDER_SCALE};
use crate::ephemeris::Ephemeris;
use crate::render::bodies::CelestialBody;
use crate::render::z_layers;
use crate::types::{BodyState, SimulationTime};

/// Sync celestial body render positions from ephemeris data.
///
/// This system reads physics positions from the Ephemeris resource and
/// updates the Transform components for rendering.
pub fn sync_celestial_positions(
    mut query: Query<(Entity, &mut Transform, &CelestialBody)>,
    ephemeris: Res<Ephemeris>,
    time: Res<SimulationTime>,
) {
    for (entity, mut transform, _body) in query.iter_mut() {
        // Get physics position from ephemeris
        let pos = ephemeris
            .get_position(entity, time.current)
            .unwrap_or(DVec2::ZERO);

        // Convert f64 meters to f32 render units
        transform.translation.x = (pos.x * RENDER_SCALE) as f32;
        transform.translation.y = (pos.y * RENDER_SCALE) as f32;
        transform.translation.z = z_layers::CELESTIAL;
    }
}

/// On-screen radius (logical px) of an asteroid's disc.
pub const ASTEROID_RADIUS_PX: f32 = 5.0;

/// Sync asteroid render positions from BodyState physics data.
///
/// Unlike celestial bodies which read from ephemeris, asteroids have their
/// positions computed by the physics integrator and stored in BodyState.
/// Scales asteroids to maintain constant screen-space size.
pub fn sync_asteroid_positions(
    mut query: Query<(&mut Transform, &BodyState, &AsteroidVisual), With<Asteroid>>,
    camera: Res<CameraState>,
) {
    // Asteroids are markers: a constant on-screen radius at any zoom.
    let target_radius = camera.px(ASTEROID_RADIUS_PX);

    for (mut transform, body_state, visual) in query.iter_mut() {
        // Convert f64 meters to f32 render units
        // No distortion applied - render at true physics position
        transform.translation.x = (body_state.pos.x * RENDER_SCALE) as f32;
        transform.translation.y = (body_state.pos.y * RENDER_SCALE) as f32;
        transform.translation.z = z_layers::SPACECRAFT;

        // Scale asteroid to maintain constant screen-space size
        // This makes them work like UI markers rather than physical objects
        transform.scale = Vec3::splat(target_radius / visual.render_radius.max(f32::EPSILON));
    }
}

//! Velocity handle for interactive velocity editing.
//!
//! Provides draggable arrows representing asteroid velocity vectors.
//! Arrows are ALWAYS visible for ALL asteroids:
//! - Selected asteroid: bright green arrow
//! - Other asteroids: dim gray arrow
//!
//! Dragging any arrow auto-pauses the simulation and allows velocity editing.

use bevy::math::DVec2;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::EguiContexts;

use crate::asteroid::Asteroid;
use crate::camera::{CameraState, MainCamera};
use crate::collision::CollisionState;
use crate::physics::IntegratorStates;
use crate::prediction::PredictionState;
use crate::render::SelectedBody;
use crate::render::z_layers;
use bevy_egui::EguiPrimaryContextPass;

use crate::types::{BodyState, InputSystemSet, SelectableBody, SimulationTime};

/// Plugin for velocity handle interaction.
pub struct VelocityHandlePlugin;

impl Plugin for VelocityHandlePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<VelocityDragState>()
            // Velocity drag uses egui - run in EguiPrimaryContextPass
            .add_systems(
                EguiPrimaryContextPass,
                handle_velocity_drag.in_set(InputSystemSet::VelocityDrag),
            )
            // Drawing handles uses gizmos, not egui - run in Update
            .add_systems(Update, draw_velocity_handles);
    }
}

/// State for velocity handle dragging.
#[derive(Resource, Default)]
pub struct VelocityDragState {
    /// Currently dragging the velocity handle.
    pub dragging: bool,
    /// Entity being dragged (the asteroid).
    pub target: Option<Entity>,
    /// Initial velocity when drag started.
    pub initial_velocity: DVec2,
    /// Offset from the arrow tip to the cursor at drag start (render units).
    pub initial_cursor: Vec2,
    /// Whether we auto-paused when starting drag.
    pub auto_paused: bool,
}

/// Arrow length (logical px) at zero speed.
const ARROW_MIN_PX: f32 = 14.0;
/// Arrow length (logical px) per sqrt(km/s).
const ARROW_PX_PER_SQRT_KMS: f32 = 22.0;
/// Longest arrow (logical px); faster speeds can't be set by dragging.
const ARROW_MAX_PX: f32 = 180.0;
/// Grab radius (logical px) around the arrow tip.
const TIP_GRAB_PX: f32 = 12.0;
/// With Shift held, velocity changes this much slower than the cursor.
const FINE_FACTOR: f64 = 0.1;

/// Convert velocity magnitude (m/s) to arrow length (logical px), square-root
/// scaled: good resolution at 1–50 km/s while still showing faster bodies.
pub fn velocity_to_arrow_px(vel_magnitude: f64) -> f32 {
    if vel_magnitude < 1.0 {
        return ARROW_MIN_PX;
    }
    let vel_km_s = (vel_magnitude / 1000.0) as f32;
    (ARROW_MIN_PX + vel_km_s.sqrt() * ARROW_PX_PER_SQRT_KMS).clamp(ARROW_MIN_PX, ARROW_MAX_PX)
}

/// Inverse of [`velocity_to_arrow_px`]: arrow length (px) to speed (m/s).
pub fn arrow_px_to_velocity(length_px: f32) -> f64 {
    let capped = length_px.clamp(ARROW_MIN_PX, ARROW_MAX_PX);
    let sqrt_v_km_s = (capped - ARROW_MIN_PX) / ARROW_PX_PER_SQRT_KMS;
    (sqrt_v_km_s * sqrt_v_km_s) as f64 * 1000.0
}

/// Arrow tip of an asteroid at `base` (render units) moving at `vel` (m/s).
fn arrow_tip(base: Vec2, vel: DVec2, camera: &CameraState) -> Vec2 {
    base + arrow_direction(vel) * camera.px(velocity_to_arrow_px(vel.length()))
}

/// Unit direction of the arrow (+x for a body at rest).
fn arrow_direction(vel: DVec2) -> Vec2 {
    if vel.length() < 1.0 {
        Vec2::X
    } else {
        let d = vel.normalize();
        Vec2::new(d.x as f32, d.y as f32)
    }
}

/// Velocity for an arrow tip dragged to `tip` (render units) from `base`.
fn velocity_for_tip(base: Vec2, tip: Vec2, camera: &CameraState) -> DVec2 {
    let delta = tip - base;
    let length_px = delta.length() / camera.world_per_px.max(f32::EPSILON);
    if length_px < ARROW_MIN_PX * 0.5 {
        return DVec2::ZERO;
    }
    let dir = delta.normalize();
    DVec2::new(dir.x as f64, dir.y as f64) * arrow_px_to_velocity(length_px)
}

/// Handle mouse interaction with velocity handles.
/// Supports any asteroid's arrow, not just the selected one; auto-pauses
/// the simulation while dragging. Shift gives fine control.
#[allow(clippy::too_many_arguments)]
fn handle_velocity_drag(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    window_query: Query<&Window, With<PrimaryWindow>>,
    camera_query: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    camera_state: Res<CameraState>,
    mut asteroids: Query<(Entity, &Transform, &mut BodyState), With<Asteroid>>,
    mut selected: ResMut<SelectedBody>,
    mut sim_time: ResMut<SimulationTime>,
    mut drag_state: ResMut<VelocityDragState>,
    mut integrator_states: ResMut<IntegratorStates>,
    mut prediction_state: ResMut<PredictionState>,
    mut contexts: EguiContexts,
) {
    // Validate target entity still exists (could be despawned via collision)
    if let Some(entity) = drag_state.target
        && !asteroids.contains(entity)
    {
        drag_state.dragging = false;
        drag_state.target = None;
        drag_state.auto_paused = false;
    }

    // Only check the UI when NOT already dragging: a drag that passes over a
    // panel must still update and end.
    if !drag_state.dragging
        && let Some(ctx) = contexts.ctx_mut().ok()
        && crate::ui::pointer_over_ui(ctx)
    {
        return;
    }

    let Ok(window) = window_query.single() else {
        return;
    };

    let Ok((camera, camera_transform)) = camera_query.single() else {
        return;
    };

    let Some(cursor_pos) = window.cursor_position() else {
        return;
    };

    let Ok(world_pos) = camera.viewport_to_world_2d(camera_transform, cursor_pos) else {
        return;
    };

    // Closest arrow tip within grab range of the cursor
    let grab = camera_state.px(TIP_GRAB_PX);
    let tip_under_cursor = asteroids
        .iter()
        .map(|(entity, transform, body_state)| {
            let tip = arrow_tip(
                transform.translation.truncate(),
                body_state.vel,
                &camera_state,
            );
            (entity, tip, (world_pos - tip).length())
        })
        .filter(|(_, _, d)| *d < grab)
        .min_by(|a, b| a.2.total_cmp(&b.2));

    // Cursor feedback
    if let Ok(ctx) = contexts.ctx_mut() {
        if drag_state.dragging {
            ctx.set_cursor_icon(bevy_egui::egui::CursorIcon::Grabbing);
        } else if tip_under_cursor.is_some() {
            ctx.set_cursor_icon(bevy_egui::egui::CursorIcon::Grab);
        }
    }

    // Start drag on mouse down near ANY asteroid's arrow tip
    if mouse.just_pressed(MouseButton::Left)
        && !drag_state.dragging
        && let Some((entity, tip, _)) = tip_under_cursor
        && let Ok((_, _, body_state)) = asteroids.get(entity)
    {
        // Auto-pause if simulation is running
        drag_state.auto_paused = !sim_time.paused;
        sim_time.paused = true;

        selected.body = Some(SelectableBody::Asteroid(entity));

        drag_state.dragging = true;
        drag_state.target = Some(entity);
        drag_state.initial_velocity = body_state.vel;
        // Keep the grab point's offset from the tip, so grabbing doesn't jump.
        drag_state.initial_cursor = world_pos - tip;
    }

    // Continue drag
    if drag_state.dragging
        && mouse.pressed(MouseButton::Left)
        && let Some(target_entity) = drag_state.target
        && let Ok((_, transform, mut body_state)) = asteroids.get_mut(target_entity)
    {
        let base = transform.translation.truncate();
        let tip = world_pos - drag_state.initial_cursor;
        let mut new_vel = velocity_for_tip(base, tip, &camera_state);
        if keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) {
            new_vel =
                drag_state.initial_velocity + (new_vel - drag_state.initial_velocity) * FINE_FACTOR;
        }

        let old_vel = body_state.vel;
        body_state.vel = new_vel;

        // Real-time preview
        if (body_state.vel - old_vel).length() > 1.0 {
            crate::prediction::mark_asteroid_changed(&mut prediction_state, target_entity);
        }
    }

    // End drag on mouse release
    if !mouse.pressed(MouseButton::Left) && drag_state.dragging {
        if let Some(target_entity) = drag_state.target
            && asteroids.contains(target_entity)
        {
            integrator_states.remove(target_entity);
            crate::prediction::mark_asteroid_changed(&mut prediction_state, target_entity);

            if let Ok((_, _, body_state)) = asteroids.get(target_entity) {
                info!(
                    "Velocity updated to {:.2} km/s",
                    body_state.vel.length() / 1000.0
                );
            }
        }
        drag_state.dragging = false;
        drag_state.target = None;

        // Restore simulation state: if we auto-paused on drag start, unpause now
        if drag_state.auto_paused {
            sim_time.paused = false;
            drag_state.auto_paused = false;
        }
    }

    // Speed label at the selected asteroid's arrow tip
    let label_target = drag_state.target.or(match selected.body {
        Some(SelectableBody::Asteroid(e)) => Some(e),
        _ => None,
    });
    if let Some(entity) = label_target
        && let Ok((_, transform, body_state)) = asteroids.get(entity)
        && let Ok(ctx) = contexts.ctx_mut()
    {
        let tip = arrow_tip(
            transform.translation.truncate(),
            body_state.vel,
            &camera_state,
        );
        let dir = arrow_direction(body_state.vel);
        if let Ok(screen) = camera.world_to_viewport(camera_transform, tip.extend(0.0)) {
            // Place the label just past the tip, along the arrow.
            let pos = bevy_egui::egui::pos2(screen.x + dir.x * 14.0, screen.y - dir.y * 14.0);
            let anchor = bevy_egui::egui::Align2([
                if dir.x >= 0.0 {
                    bevy_egui::egui::Align::Min
                } else {
                    bevy_egui::egui::Align::Max
                },
                bevy_egui::egui::Align::Center,
            ]);
            let mut text = format!("{:.1} km/s", body_state.vel.length() / 1000.0);
            if drag_state.dragging {
                let dv = (body_state.vel - drag_state.initial_velocity).length() / 1000.0;
                text.push_str(&format!("  Δv {:.2}", dv));
                if !keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) {
                    text.push_str("  (Shift: fine)");
                }
            }
            let painter = ctx.layer_painter(bevy_egui::egui::LayerId::new(
                bevy_egui::egui::Order::Foreground,
                bevy_egui::egui::Id::new("velocity_label"),
            ));
            painter.text(
                pos,
                anchor,
                text,
                bevy_egui::egui::FontId::proportional(13.0),
                bevy_egui::egui::Color32::from_rgb(150, 235, 180),
            );
        }
    }
}

/// Draw velocity arrows for ALL asteroids.
/// Selected asteroid: bright green
/// Other asteroids: dim gray
fn draw_velocity_handles(
    asteroids: Query<(Entity, &Transform, &BodyState), With<Asteroid>>,
    camera_state: Res<CameraState>,
    selected: Res<SelectedBody>,
    collision_state: Res<CollisionState>,
    drag_state: Res<VelocityDragState>,
    mut gizmos: Gizmos,
) {
    let selected_entity = if let Some(SelectableBody::Asteroid(e)) = selected.body {
        Some(e)
    } else {
        None
    };

    for (entity, transform, body_state) in asteroids.iter() {
        // Skip colliding entities (in one-frame window before despawn)
        if collision_state.is_colliding(entity) {
            continue;
        }
        let vel_magnitude = body_state.vel.length();

        let base = Vec3::new(
            transform.translation.x,
            transform.translation.y,
            z_layers::UI_HANDLES,
        );

        let arrow_length = camera_state.px(velocity_to_arrow_px(vel_magnitude));
        let direction = arrow_direction(body_state.vel);

        // Choose color based on selection and drag state
        let is_selected = selected_entity == Some(entity);
        let is_dragging = drag_state.dragging && drag_state.target == Some(entity);

        let color = if is_dragging {
            Color::srgba(1.0, 1.0, 0.0, 1.0) // Bright yellow when dragging
        } else if is_selected {
            if vel_magnitude < 100.0 {
                Color::srgba(0.5, 0.5, 0.5, 0.7) // Gray for zero velocity
            } else {
                Color::srgba(0.33, 0.87, 0.53, 0.95) // Bright green for selected
            }
        } else {
            // Dim for non-selected
            Color::srgba(0.4, 0.4, 0.4, 0.4)
        };

        draw_arrow(
            &mut gizmos,
            base,
            direction,
            arrow_length,
            color,
            (is_selected || is_dragging).then(|| camera_state.px(4.0)),
            camera_state.px(9.0),
        );
    }
}

/// Draw an arrow with arrowhead.
fn draw_arrow(
    gizmos: &mut Gizmos,
    base: Vec3,
    direction: Vec2,
    length: f32,
    color: Color,
    grip_radius: Option<f32>,
    head_size: f32,
) {
    let tip = base + Vec3::new(direction.x * length, direction.y * length, 0.0);

    // Main arrow line
    gizmos.line(base, tip, color);

    // Arrowhead (two lines at ~30 degrees)
    let angle = direction.y.atan2(direction.x);

    for offset in [-0.5_f32, 0.5_f32] {
        let head_angle = angle + std::f32::consts::PI + offset;
        let head_end = tip
            + Vec3::new(
                head_angle.cos() * head_size,
                head_angle.sin() * head_size,
                0.0,
            );
        gizmos.line(tip, head_end, color);
    }

    // Draw a small circle at the tip for easier clicking (only for selected/dragging)
    if let Some(tip_radius) = grip_radius {
        let segments = 12;
        for i in 0..segments {
            let t0 = (i as f32 / segments as f32) * std::f32::consts::TAU;
            let t1 = ((i + 1) as f32 / segments as f32) * std::f32::consts::TAU;

            let p0 = tip + Vec3::new(tip_radius * t0.cos(), tip_radius * t0.sin(), 0.0);
            let p1 = tip + Vec3::new(tip_radius * t1.cos(), tip_radius * t1.sin(), 0.0);

            gizmos.line(p0, p1, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_velocity_arrow_length_minimum() {
        assert_eq!(velocity_to_arrow_px(0.0), ARROW_MIN_PX);
        assert_eq!(velocity_to_arrow_px(0.5), ARROW_MIN_PX);
    }

    #[test]
    fn test_velocity_arrow_length_increases() {
        let len_1kms = velocity_to_arrow_px(1_000.0);
        let len_10kms = velocity_to_arrow_px(10_000.0);
        let len_30kms = velocity_to_arrow_px(30_000.0);
        assert!(len_10kms > len_1kms);
        assert!(len_30kms > len_10kms);
        // A typical 30 km/s asteroid gets a comfortably grabbable arrow
        assert!(len_30kms > 100.0 && len_30kms <= ARROW_MAX_PX);
    }

    #[test]
    fn test_velocity_arrow_length_maximum() {
        assert!(velocity_to_arrow_px(1_000_000.0) <= ARROW_MAX_PX);
    }

    #[test]
    fn test_arrow_length_roundtrip() {
        for v in [1_000.0, 15_000.0, 42_000.0] {
            let recovered = arrow_px_to_velocity(velocity_to_arrow_px(v));
            assert!((recovered - v).abs() / v < 1e-4, "{v} -> {recovered}");
        }
    }

    #[test]
    fn test_tip_roundtrip_any_zoom() {
        for zoom in [0.001_f32, 0.3, 1.0, 50.0] {
            let camera = CameraState {
                zoom,
                world_per_px: crate::camera::world_per_px(zoom, 900.0),
            };
            let base = Vec2::new(100.0, -40.0);
            let vel = DVec2::new(-12_000.0, 25_000.0);
            let tip = arrow_tip(base, vel, &camera);
            let back = velocity_for_tip(base, tip, &camera);
            // f32 render coordinates: relative error, worst at the deepest zoom
            assert!(
                (back - vel).length() / vel.length() < 1e-4,
                "zoom {zoom}: {back:?}"
            );
        }
    }
}

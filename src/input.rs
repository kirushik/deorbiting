//! Input handling for keyboard shortcuts and mouse dragging.
//!
//! Provides keyboard controls for simulation time, camera zoom, and toggles.
//! Mouse drag support for moving asteroids with auto-pause.

use bevy::math::DVec2;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy::window::{MonitorSelection, WindowMode};
use bevy_egui::EguiContexts;
use bevy_egui::input::egui_wants_any_keyboard_input;

use crate::asteroid::{Asteroid, AsteroidVisual, ResetEvent};
use crate::camera::{CameraState, MAX_ZOOM, MIN_ZOOM, MainCamera, RENDER_SCALE};
use crate::physics::IntegratorStates;
use crate::prediction::{PredictionState, mark_asteroid_changed};
use crate::render::highlight::{asteroid_drawn_radius, hit_radius};
use bevy_egui::EguiPrimaryContextPass;

use crate::render::SelectedBody;
use crate::types::{BodyState, InputSystemSet, SelectableBody, SimulationTime};
use crate::ui::velocity_handle::VelocityDragState;

/// Resource tracking asteroid drag state.
#[derive(Resource, Default)]
pub struct DragState {
    /// Entity currently being dragged, if any.
    pub dragging: Option<Entity>,
    /// Offset from asteroid center to mouse position at drag start.
    pub drag_offset: DVec2,
    /// Whether we auto-paused when starting drag.
    pub auto_paused: bool,
}

/// Plugin providing keyboard input handling and mouse drag support.
pub struct InputPlugin;

impl Plugin for InputPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<DragState>()
            // Configure system ordering for EguiPrimaryContextPass: velocity drag runs before position drag
            .configure_sets(
                EguiPrimaryContextPass,
                InputSystemSet::PositionDrag.after(InputSystemSet::VelocityDrag),
            )
            // Keyboard shortcuts don't use egui - run in Update. They pause
            // while egui has keyboard focus, so typing a number into a field
            // doesn't also change the simulation speed.
            .add_systems(
                Update,
                keyboard_shortcuts.run_if(not(egui_wants_any_keyboard_input)),
            )
            // Asteroid drag uses egui - run in EguiPrimaryContextPass
            .add_systems(
                EguiPrimaryContextPass,
                handle_asteroid_drag.in_set(InputSystemSet::PositionDrag),
            );
    }
}

/// Simulation speeds the dock offers and the `[` / `]` keys step through.
pub const TIME_SCALE_STEPS: [f64; 4] = [1.0, 10.0, 100.0, 1000.0];

/// Next speed down from `scale` among [`TIME_SCALE_STEPS`] (or the slowest).
pub fn slower_time_scale(scale: f64) -> f64 {
    TIME_SCALE_STEPS
        .iter()
        .rev()
        .copied()
        .find(|&s| s < scale * 0.999)
        .unwrap_or(TIME_SCALE_STEPS[0])
}

/// Next speed up from `scale` among [`TIME_SCALE_STEPS`] (or the fastest).
pub fn faster_time_scale(scale: f64) -> f64 {
    TIME_SCALE_STEPS
        .iter()
        .copied()
        .find(|&s| s > scale * 1.001)
        .unwrap_or(TIME_SCALE_STEPS[TIME_SCALE_STEPS.len() - 1])
}

/// Fullscreen if `mode` is windowed, windowed otherwise.
///
/// Fullscreen also keeps a stray pointer from triggering the compositor's
/// hot corners: niri ignores its own while a fullscreen window is focused.
pub fn toggled_window_mode(mode: WindowMode) -> WindowMode {
    match mode {
        WindowMode::Windowed => WindowMode::BorderlessFullscreen(MonitorSelection::Current),
        _ => WindowMode::Windowed,
    }
}

/// Keyboard zoom rate: scale factor per second while +/- is held.
const KEY_ZOOM_PER_SECOND: f32 = 3.0;
/// Keyboard pan speed: screen heights per second while an arrow key is held.
const KEY_PAN_SCREENS_PER_SECOND: f32 = 0.8;

/// Handle keyboard shortcuts for simulation control and navigation.
#[allow(clippy::too_many_arguments)]
fn keyboard_shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mut sim_time: ResMut<SimulationTime>,
    mut camera_query: Query<(&mut Transform, &mut Projection), With<MainCamera>>,
    mut reset_events: MessageWriter<ResetEvent>,
    mut selected: ResMut<SelectedBody>,
    mut focus: ResMut<crate::camera::CameraFocus>,
    mut zoom: ResMut<crate::camera::ZoomState>,
    mut windows: Query<&mut Window, With<bevy::window::PrimaryWindow>>,
    mut integrator_states: ResMut<IntegratorStates>,
    mut commands: Commands,
    asteroids: Query<(), With<Asteroid>>,
) {
    // Space: toggle pause
    if keys.just_pressed(KeyCode::Space) {
        sim_time.paused = !sim_time.paused;
        info!(
            "Simulation {}",
            if sim_time.paused { "paused" } else { "running" }
        );
    }

    // Time controls: [ and ] step through the dock's speeds
    if keys.just_pressed(KeyCode::BracketLeft) {
        sim_time.scale = slower_time_scale(sim_time.scale);
        info!("Time scale: {}x", sim_time.scale);
    }
    if keys.just_pressed(KeyCode::BracketRight) {
        sim_time.scale = faster_time_scale(sim_time.scale);
        info!("Time scale: {}x", sim_time.scale);
    }

    // Quick time scale selection with number keys
    for (key, scale) in [
        KeyCode::Digit1,
        KeyCode::Digit2,
        KeyCode::Digit3,
        KeyCode::Digit4,
    ]
    .into_iter()
    .zip(TIME_SCALE_STEPS)
    {
        if keys.just_pressed(key) {
            sim_time.scale = scale;
            info!("Time scale: {}x", scale);
        }
    }

    // F11: toggle fullscreen (borderless, on the window's current monitor)
    if keys.just_pressed(KeyCode::F11)
        && let Ok(mut window) = windows.single_mut()
    {
        window.mode = toggled_window_mode(window.mode);
    }

    // R: reset scenario (time, asteroids, collision state)
    if keys.just_pressed(KeyCode::KeyR) {
        reset_events.write(ResetEvent);
    }

    // Delete / Backspace: delete the selected asteroid
    if keys.any_just_pressed([KeyCode::Delete, KeyCode::Backspace])
        && let Some(SelectableBody::Asteroid(entity)) = selected.body
        && asteroids.contains(entity)
    {
        commands.entity(entity).despawn();
        integrator_states.remove(entity);
        selected.body = None;
    }

    let Ok((mut transform, mut projection)) = camera_query.single_mut() else {
        return;
    };

    // F: follow the selected body (any pan stops following)
    if keys.just_pressed(KeyCode::KeyF)
        && let Some(body) = selected.body
    {
        focus.start_follow(body.entity(), transform.translation.truncate());
    }

    let Projection::Orthographic(ref mut ortho) = *projection else {
        return;
    };
    let dt = time.delta_secs();

    // +/-: zoom at a fixed rate per second, whatever the frame rate
    let mut zoom_dir = 0.0;
    if keys.any_pressed([KeyCode::Equal, KeyCode::NumpadAdd]) {
        zoom_dir -= 1.0;
    }
    if keys.any_pressed([KeyCode::Minus, KeyCode::NumpadSubtract]) {
        zoom_dir += 1.0;
    }
    if zoom_dir != 0.0 {
        zoom.target = None; // stop any wheel zoom glide
        ortho.scale =
            (ortho.scale * KEY_ZOOM_PER_SECOND.powf(zoom_dir * dt)).clamp(MIN_ZOOM, MAX_ZOOM);
    }

    // Arrow keys / WASD: pan
    let mut pan = Vec2::ZERO;
    if keys.any_pressed([KeyCode::ArrowLeft, KeyCode::KeyA]) {
        pan.x -= 1.0;
    }
    if keys.any_pressed([KeyCode::ArrowRight, KeyCode::KeyD]) {
        pan.x += 1.0;
    }
    if keys.any_pressed([KeyCode::ArrowUp, KeyCode::KeyW]) {
        pan.y += 1.0;
    }
    if keys.any_pressed([KeyCode::ArrowDown, KeyCode::KeyS]) {
        pan.y -= 1.0;
    }
    if pan != Vec2::ZERO {
        focus.target_position = None;
        focus.follow = None;
        let step = crate::camera::VIEWPORT_HEIGHT * ortho.scale * KEY_PAN_SCREENS_PER_SECOND * dt;
        let delta = pan.normalize() * step;
        transform.translation.x += delta.x;
        transform.translation.y += delta.y;
    }
}

/// Handle mouse dragging of asteroids (body position).
/// Auto-pauses simulation when starting to drag.
#[allow(clippy::too_many_arguments)]
fn handle_asteroid_drag(
    mouse: Res<ButtonInput<MouseButton>>,
    window_query: Query<&Window, With<PrimaryWindow>>,
    camera_query: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    mut asteroids: Query<(Entity, &Transform, &mut BodyState, &AsteroidVisual), With<Asteroid>>,
    camera_state: Res<CameraState>,
    mut selected: ResMut<SelectedBody>,
    mut sim_time: ResMut<SimulationTime>,
    mut drag_state: ResMut<DragState>,
    mut integrator_states: ResMut<IntegratorStates>,
    mut prediction_state: ResMut<PredictionState>,
    velocity_drag_state: Res<VelocityDragState>,
    mut contexts: EguiContexts,
) {
    // Don't start position drag if velocity drag is active
    if velocity_drag_state.dragging {
        return;
    }

    // Validate dragged entity still exists (could be despawned via collision)
    if let Some(entity) = drag_state.dragging
        && !asteroids.contains(entity)
    {
        drag_state.dragging = None;
        drag_state.auto_paused = false;
    }

    // IMPORTANT: Only check egui wants pointer when NOT already dragging.
    // If we're dragging and mouse passes over an egui window, we still need
    // to process drag updates and mouse release.
    if drag_state.dragging.is_none()
        && let Ok(ctx) = contexts.ctx_mut()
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

    // Convert screen position to physics position
    let physics_pos = DVec2::new(
        (world_pos.x as f64) / RENDER_SCALE,
        (world_pos.y as f64) / RENDER_SCALE,
    );

    // Start drag on mouse down on asteroid body (not arrow tip)
    if mouse.just_pressed(MouseButton::Left) && drag_state.dragging.is_none() {
        // Check if clicking on any asteroid body (same target as hover)
        for (entity, transform, body_state, visual) in asteroids.iter() {
            let asteroid_render_pos = transform.translation.truncate();
            let dist = (world_pos - asteroid_render_pos).length();
            let click_radius = hit_radius(asteroid_drawn_radius(visual, transform), &camera_state);

            if dist < click_radius {
                // Auto-pause if simulation is running
                let was_paused = sim_time.paused;
                if !was_paused {
                    sim_time.paused = true;
                    drag_state.auto_paused = true;
                } else {
                    drag_state.auto_paused = false;
                }

                // Select and start dragging this asteroid
                selected.body = Some(SelectableBody::Asteroid(entity));
                drag_state.dragging = Some(entity);
                drag_state.drag_offset = body_state.pos - physics_pos;
                break;
            }
        }
    }

    // Continue drag
    if mouse.pressed(MouseButton::Left)
        && let Some(entity) = drag_state.dragging
        && let Ok((_, _, mut body_state, _)) = asteroids.get_mut(entity)
    {
        let old_pos = body_state.pos;
        body_state.pos = physics_pos + drag_state.drag_offset;

        // Real-time preview
        if (body_state.pos - old_pos).length() > 1e6 {
            mark_asteroid_changed(&mut prediction_state, entity);
        }
    }

    // End drag on mouse release
    if mouse.just_released(MouseButton::Left)
        && let Some(entity) = drag_state.dragging
    {
        if asteroids.contains(entity) {
            integrator_states.remove(entity);
            mark_asteroid_changed(&mut prediction_state, entity);
            info!("Asteroid repositioned, velocity preserved");
        }
        drag_state.dragging = None;

        // Restore simulation state: if we auto-paused on drag start, unpause now
        if drag_state.auto_paused {
            sim_time.paused = false;
            drag_state.auto_paused = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_drag_state_default() {
        let state = DragState::default();
        assert!(state.dragging.is_none());
        assert_eq!(state.drag_offset, DVec2::ZERO);
        assert!(!state.auto_paused);
    }

    #[test]
    fn test_drag_state_preserves_offset() {
        let mut state = DragState::default();
        let offset = DVec2::new(100.0, 200.0);
        state.drag_offset = offset;
        assert_eq!(state.drag_offset.x, 100.0);
        assert_eq!(state.drag_offset.y, 200.0);
    }

    #[test]
    fn test_drag_state_tracks_entity() {
        let mut state = DragState::default();
        let entity = Entity::from_bits(42);
        state.dragging = Some(entity);
        assert_eq!(state.dragging, Some(entity));
    }

    #[test]
    fn test_time_scale_steps() {
        assert_eq!(faster_time_scale(1.0), 10.0);
        assert_eq!(faster_time_scale(1000.0), 1000.0);
        // Off-preset speeds (e.g. a scenario's 50x) step to the neighbours
        assert_eq!(faster_time_scale(50.0), 100.0);
        assert_eq!(slower_time_scale(50.0), 10.0);
        assert_eq!(slower_time_scale(1.0), 1.0);
        assert_eq!(slower_time_scale(1000.0), 100.0);
    }

    #[test]
    fn test_drag_state_auto_pause_flag() {
        // When simulation was running and we start drag, auto_paused should be set
        let mut state = DragState {
            auto_paused: true,
            ..DragState::default()
        };
        assert!(state.auto_paused);

        // After drag ends, clear auto_paused
        state.auto_paused = false;
        assert!(!state.auto_paused);
    }
}

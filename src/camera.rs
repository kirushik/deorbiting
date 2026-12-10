//! Camera system for the orbital mechanics simulator.
//!
//! Provides zoom, pan, and focus controls for viewing the solar system.

use bevy::{
    camera::ScalingMode,
    input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollPixelsPerLine},
    prelude::*,
    window::PrimaryWindow,
};

use bevy_egui::EguiPrimaryContextPass;

use crate::input::DragState;

/// Render scale: 1 render unit = 1e9 meters (1 Gigameter).
/// This maps the solar system to manageable f32 coordinates.
/// - 1 AU = ~149.6 render units
/// - Full solar system (Neptune) = ~4500 render units
pub const RENDER_SCALE: f64 = 1e-9;

/// Minimum zoom level (closest zoom, planetary close-up).
pub const MIN_ZOOM: f32 = 0.001;

/// Maximum zoom level (furthest zoom, full solar system).
pub const MAX_ZOOM: f32 = 100.0;

/// Default zoom level showing roughly the inner solar system.
pub const DEFAULT_ZOOM: f32 = 1.0;

/// Initial viewport height in render units at scale=1.0.
/// Set to show roughly Mercury-Mars distance initially (~3.3 AU visible).
pub const VIEWPORT_HEIGHT: f32 = 500.0;

/// Zoom speed multiplier for scroll wheel.
pub const ZOOM_SPEED: f32 = 0.1;

/// Pan speed multiplier.
pub const PAN_SPEED: f32 = 1.0;

/// Marker component for the main camera.
#[derive(Component)]
pub struct MainCamera;

/// Resource tracking camera state.
#[derive(Resource)]
pub struct CameraState {
    pub zoom: f32,
}

impl Default for CameraState {
    fn default() -> Self {
        Self { zoom: DEFAULT_ZOOM }
    }
}

/// Resource for smooth camera focus animation.
#[derive(Resource)]
pub struct CameraFocus {
    /// Target position to animate to (if any).
    pub target_position: Option<Vec2>,
    /// Animation progress (0.0 to 1.0).
    pub progress: f32,
    /// Starting position for animation.
    pub start_position: Vec2,
    /// Animation duration in seconds.
    pub duration: f32,
}

impl Default for CameraFocus {
    fn default() -> Self {
        Self {
            target_position: None,
            progress: 0.0,
            start_position: Vec2::ZERO,
            duration: 0.5,
        }
    }
}

/// Resource for tracking double-clicks.
#[derive(Resource)]
pub struct ClickTracker {
    /// Time of the last click (in seconds since app start).
    pub last_click_time: f64,
    /// Screen position of the last click.
    pub last_click_pos: Vec2,
}

impl Default for ClickTracker {
    fn default() -> Self {
        Self {
            last_click_time: -1.0,
            last_click_pos: Vec2::ZERO,
        }
    }
}

/// Event to focus camera on an entity.
#[derive(Message)]
pub struct FocusOnEntityEvent {
    pub entity: Entity,
}

/// Maximum time between clicks to count as double-click (seconds).
const DOUBLE_CLICK_TIME: f64 = 0.3;

/// Maximum distance between clicks to count as double-click (pixels).
const DOUBLE_CLICK_DIST: f32 = 10.0;

/// Animation smoothing factor.
const FOCUS_SMOOTH_FACTOR: f32 = 5.0;

/// Plugin providing camera functionality.
pub struct CameraPlugin;

impl Plugin for CameraPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<CameraState>()
            .init_resource::<CameraFocus>()
            .init_resource::<ClickTracker>()
            .init_resource::<Messages<FocusOnEntityEvent>>()
            .add_systems(Startup, setup_camera)
            .add_systems(First, sync_camera_state)
            // Mouse handlers ask egui whether it wants the pointer - run in EguiPrimaryContextPass
            .add_systems(
                EguiPrimaryContextPass,
                (camera_zoom, camera_pan, detect_double_click),
            )
            // These don't use egui - run in Update
            .add_systems(
                Update,
                (animate_focus, handle_focus_events),
            );
    }
}

/// Handle FocusOnEntityEvent by starting camera animation to entity position.
fn handle_focus_events(
    mut events: MessageReader<FocusOnEntityEvent>,
    mut focus: ResMut<CameraFocus>,
    camera_query: Query<&Transform, With<MainCamera>>,
    entity_transforms: Query<&Transform, Without<MainCamera>>,
) {
    for event in events.read() {
        if let Ok(entity_transform) = entity_transforms.get(event.entity) {
            let target_pos = entity_transform.translation.truncate();

            // Get current camera position
            let current_pos = camera_query
                .single()
                .map(|t| t.translation.truncate())
                .unwrap_or(Vec2::ZERO);

            // Start focus animation
            focus.target_position = Some(target_pos);
            focus.start_position = current_pos;
            focus.progress = 0.0;
        }
    }
}

/// Spawn the main camera with orthographic projection.
fn setup_camera(mut commands: Commands) {
    commands.spawn((
        Camera3d::default(),
        Projection::from(OrthographicProjection {
            scaling_mode: ScalingMode::FixedVertical {
                viewport_height: VIEWPORT_HEIGHT,
            },
            scale: DEFAULT_ZOOM,
            near: -10000.0,
            far: 10000.0,
            ..OrthographicProjection::default_3d()
        }),
        Transform::from_xyz(0.0, 0.0, 1000.0).looking_at(Vec3::ZERO, Vec3::Y),
        MainCamera,
        // The egui UI renders on this camera (auto-attachment is off in lib.rs).
        bevy_egui::PrimaryEguiContext,
    ));
}

/// Orthographic scale after scrolling `lines` (positive = scroll up = zoom in).
///
/// Exponential, so every line zooms by the same ratio and no input, however
/// large, can drive the scale to zero or below; clamped to the zoom limits.
pub fn zoomed_scale(scale: f32, lines: f32) -> f32 {
    (scale * (-lines * ZOOM_SPEED).exp()).clamp(MIN_ZOOM, MAX_ZOOM)
}

/// Handle mouse scroll wheel for zoom.
fn camera_zoom(
    mouse_scroll: Res<AccumulatedMouseScroll>,
    pixels_per_line: Res<MouseScrollPixelsPerLine>,
    mut camera_query: Query<&mut Projection, With<MainCamera>>,
    mut contexts: bevy_egui::EguiContexts,
) {
    // Skip if no scroll input
    if mouse_scroll.delta.y == 0.0 {
        return;
    }

    // Skip zoom if egui wants the pointer (e.g., hovering over UI panel)
    if let Ok(ctx) = contexts.ctx_mut()
        && ctx.egui_wants_pointer_input()
    {
        return;
    }

    let Ok(mut projection) = camera_query.single_mut() else {
        return;
    };

    let Projection::Orthographic(ref mut ortho) = *projection else {
        return;
    };

    // Wheels and touchpads report lines or pixels depending on device and
    // compositor (hi-res wheels on Wayland send pixels); normalise to lines.
    let lines = mouse_scroll.to_lines(&pixels_per_line).delta.y;
    ortho.scale = zoomed_scale(ortho.scale, lines);
}

/// Copy the camera's zoom into `CameraState` at the start of every frame.
///
/// Several systems change the projection (mouse wheel, keyboard, scenario
/// loads); reading it back in one place keeps `CameraState::zoom`, which
/// body sizing and prediction read, from going stale.
fn sync_camera_state(
    camera_query: Query<&Projection, With<MainCamera>>,
    mut camera_state: ResMut<CameraState>,
) {
    if let Ok(Projection::Orthographic(ortho)) = camera_query.single()
        && camera_state.zoom != ortho.scale
    {
        camera_state.zoom = ortho.scale;
    }
}

/// Handle mouse drag for panning (middle mouse button only).
fn camera_pan(
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    mouse_motion: Res<AccumulatedMouseMotion>,
    mut camera_query: Query<(&mut Transform, &Projection), With<MainCamera>>,
    mut contexts: bevy_egui::EguiContexts,
) {
    // Pan with middle mouse button only (left-click is for selection/drag)
    if !mouse_buttons.pressed(MouseButton::Middle) {
        return;
    }

    // Skip pan if egui wants the pointer (e.g., interacting with UI panel)
    if let Ok(ctx) = contexts.ctx_mut()
        && ctx.egui_wants_pointer_input()
    {
        return;
    }

    let Ok((mut transform, projection)) = camera_query.single_mut() else {
        return;
    };

    let Projection::Orthographic(ortho) = projection else {
        return;
    };

    // Convert screen delta to world delta
    // Screen motion is in pixels; scale by current zoom level and viewport
    let scale_factor = ortho.scale * PAN_SPEED;
    let delta = mouse_motion.delta * scale_factor;

    transform.translation.x -= delta.x;
    transform.translation.y += delta.y; // Invert Y for natural feel
}

/// Detect double-clicks on celestial bodies and initiate focus animation.
fn detect_double_click(
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    window_query: Query<&Window, With<PrimaryWindow>>,
    camera_query: Query<(&Camera, &GlobalTransform, &Transform), With<MainCamera>>,
    mut click_tracker: ResMut<ClickTracker>,
    mut focus: ResMut<CameraFocus>,
    time: Res<Time>,
    drag_state: Res<DragState>,
    mut contexts: bevy_egui::EguiContexts,
) {
    // Skip double-click detection during asteroid drag
    if drag_state.dragging.is_some() {
        return;
    }

    // Skip clicks on the UI (e.g. double-clicking a value in the context
    // card). Runs in the egui pass, like the other mouse handlers, so this
    // reflects the current frame rather than the previous one.
    if let Ok(ctx) = contexts.ctx_mut()
        && ctx.egui_wants_pointer_input()
    {
        return;
    }

    // Only trigger on left mouse button just pressed
    if !mouse_buttons.just_pressed(MouseButton::Left) {
        return;
    }

    let Ok(window) = window_query.single() else {
        return;
    };

    let Some(cursor_pos) = window.cursor_position() else {
        return;
    };

    let Ok((camera, camera_global_transform, camera_transform)) = camera_query.single() else {
        return;
    };

    let current_time = time.elapsed_secs_f64();

    // Check if this is a double-click
    let time_since_last = current_time - click_tracker.last_click_time;
    let dist_from_last = (cursor_pos - click_tracker.last_click_pos).length();

    if time_since_last < DOUBLE_CLICK_TIME && dist_from_last < DOUBLE_CLICK_DIST {
        // Double-click detected! Convert screen position to world position
        if let Ok(world_pos) = camera.viewport_to_world_2d(camera_global_transform, cursor_pos) {
            // Start focus animation
            focus.target_position = Some(world_pos);
            focus.start_position = camera_transform.translation.truncate();
            focus.progress = 0.0;

            info!("Focusing on position: {:?}", world_pos);
        }

        // Reset tracker to prevent triple-click
        click_tracker.last_click_time = -1.0;
    } else {
        // Update click tracker for next potential double-click
        click_tracker.last_click_time = current_time;
        click_tracker.last_click_pos = cursor_pos;
    }
}

/// Animate camera focus towards target position.
fn animate_focus(
    mut camera_query: Query<&mut Transform, With<MainCamera>>,
    mut focus: ResMut<CameraFocus>,
    time: Res<Time>,
) {
    let Some(target) = focus.target_position else {
        return;
    };

    let Ok(mut transform) = camera_query.single_mut() else {
        return;
    };

    // Update animation progress
    focus.progress += time.delta_secs() * FOCUS_SMOOTH_FACTOR;

    if focus.progress >= 1.0 {
        // Animation complete
        transform.translation.x = target.x;
        transform.translation.y = target.y;
        focus.target_position = None;
        focus.progress = 0.0;
    } else {
        // Smooth interpolation using ease-out quad
        let t = focus.progress;
        let eased = 1.0 - (1.0 - t) * (1.0 - t);

        let current = focus.start_position.lerp(target, eased);
        transform.translation.x = current.x;
        transform.translation.y = current.y;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_camera_state_default_zoom() {
        let state = CameraState::default();
        assert!((state.zoom - DEFAULT_ZOOM).abs() < 1e-6);
    }

    #[test]
    fn test_render_scale_is_positive() {
        const { assert!(RENDER_SCALE > 0.0) };
        // 1e-9 maps physics (meters) to render units (gigameters)
        const { assert!((RENDER_SCALE - 1e-9).abs() < 1e-15) };
    }

    #[test]
    fn test_zoom_bounds_valid() {
        const { assert!(MIN_ZOOM > 0.0) }; // MIN_ZOOM must be positive
        const { assert!(MAX_ZOOM > MIN_ZOOM) }; // MAX_ZOOM must be greater than MIN_ZOOM
        const { assert!(DEFAULT_ZOOM >= MIN_ZOOM) }; // DEFAULT_ZOOM must be >= MIN_ZOOM
        const { assert!(DEFAULT_ZOOM <= MAX_ZOOM) }; // DEFAULT_ZOOM must be <= MAX_ZOOM
    }

    #[test]
    fn test_click_tracker_default() {
        let tracker = ClickTracker::default();
        // Initial click time should be negative (no previous click)
        assert!(tracker.last_click_time < 0.0);
        assert_eq!(tracker.last_click_pos, Vec2::ZERO);
    }

    #[test]
    fn test_camera_focus_default_inactive() {
        let focus = CameraFocus::default();
        // No active target initially
        assert!(focus.target_position.is_none());
        assert_eq!(focus.progress, 0.0);
        assert_eq!(focus.start_position, Vec2::ZERO);
        // Duration should be reasonable (0.1s to 2.0s)
        assert!(focus.duration > 0.1 && focus.duration < 2.0);
    }

    #[test]
    fn test_double_click_threshold_reasonable() {
        // Double-click time should be between 0.1 and 1.0 seconds
        const { assert!(DOUBLE_CLICK_TIME >= 0.1) }; // Double-click time not too short
        const { assert!(DOUBLE_CLICK_TIME <= 1.0) }; // Double-click time not too long
    }

    #[test]
    fn test_physics_to_render_scaling() {
        // 1 AU in meters
        let pos_meters = 1.495978707e11_f64;
        let pos_render = pos_meters * RENDER_SCALE;
        // Should be approximately 149.6 render units
        assert!((pos_render - 149.6).abs() < 0.1);
    }

    #[test]
    fn test_render_to_physics_scaling() {
        let pos_render = 149.6_f64; // ~1 AU in render units
        let pos_meters = pos_render / RENDER_SCALE;
        // Should be approximately 1 AU
        let au = 1.495978707e11_f64;
        assert!((pos_meters - au).abs() / au < 0.001); // Within 0.1%
    }

    #[test]
    fn test_zoom_speed_reasonable() {
        // ZOOM_SPEED should be small enough for fine control
        const { assert!(ZOOM_SPEED > 0.0) };
        const { assert!(ZOOM_SPEED < 1.0) }; // Zoom speed less than 100% per scroll
        // Typical values are around 0.05-0.2
        const { assert!(ZOOM_SPEED <= 0.3) };
    }

    #[test]
    fn test_viewport_height_positive() {
        const { assert!(VIEWPORT_HEIGHT > 0.0) };
        // Should show a meaningful portion of the inner solar system
        // 500 render units ≈ 3.3 AU
        const { assert!(VIEWPORT_HEIGHT >= 100.0) };
    }
}

//! Camera system for the orbital mechanics simulator.
//!
//! Provides zoom, pan, and focus controls for viewing the solar system.

use bevy::{
    camera::ScalingMode,
    input::mouse::{AccumulatedMouseScroll, MouseScrollPixelsPerLine},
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

/// Mouse-driven camera systems (zoom, pan, double-click focus).
///
/// Placement and box selection run after it: a click that places an asteroid
/// must not also be read as the start of a pan.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct CameraInputSet;

/// Marker component for the main camera.
#[derive(Component)]
pub struct MainCamera;

/// Window height (logical px) assumed until the real window is known.
const DEFAULT_WINDOW_HEIGHT: f32 = 720.0;

/// Resource tracking camera state.
#[derive(Resource)]
pub struct CameraState {
    pub zoom: f32,
    /// Render units covered by one logical pixel at the current zoom.
    ///
    /// Gizmos, hit radii and handles that should keep a constant on-screen
    /// size are sized through [`CameraState::px`].
    pub world_per_px: f32,
}

impl Default for CameraState {
    fn default() -> Self {
        Self {
            zoom: DEFAULT_ZOOM,
            world_per_px: world_per_px(DEFAULT_ZOOM, DEFAULT_WINDOW_HEIGHT),
        }
    }
}

impl CameraState {
    /// Length in render units of `pixels` logical pixels on screen.
    pub fn px(&self, pixels: f32) -> f32 {
        pixels * self.world_per_px
    }
}

/// Render units per logical pixel for an orthographic `scale` and a window
/// `height` in logical pixels (the projection is `FixedVertical`).
pub fn world_per_px(scale: f32, height: f32) -> f32 {
    VIEWPORT_HEIGHT * scale / height.max(1.0)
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
    /// Entity the camera keeps centred on, until the user pans.
    pub follow: Option<Entity>,
}

impl Default for CameraFocus {
    fn default() -> Self {
        Self {
            target_position: None,
            progress: 0.0,
            start_position: Vec2::ZERO,
            duration: 0.5,
            follow: None,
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
            .init_resource::<PanState>()
            .init_resource::<ZoomState>()
            .init_resource::<Messages<FocusOnEntityEvent>>()
            .add_systems(Startup, setup_camera)
            .add_systems(First, sync_camera_state)
            // Mouse handlers ask egui whether it wants the pointer - run in EguiPrimaryContextPass
            .add_systems(
                EguiPrimaryContextPass,
                (camera_zoom, camera_pan, detect_double_click)
                    .in_set(CameraInputSet)
                    .after(crate::types::InputSystemSet::PositionDrag)
                    .after(crate::render::HoverDetectionSet),
            )
            // These don't use egui - run in Update
            .add_systems(Update, (animate_focus, handle_focus_events));
    }
}

/// Handle FocusOnEntityEvent: glide to the entity, then follow it.
fn handle_focus_events(
    mut events: MessageReader<FocusOnEntityEvent>,
    mut focus: ResMut<CameraFocus>,
    camera_query: Query<&Transform, With<MainCamera>>,
) {
    for event in events.read() {
        let current_pos = camera_query
            .single()
            .map(|t| t.translation.truncate())
            .unwrap_or(Vec2::ZERO);
        focus.start_follow(event.entity, current_pos);
    }
}

impl CameraFocus {
    /// Glide from `camera_pos` to `entity` and keep it centred afterwards.
    pub fn start_follow(&mut self, entity: Entity, camera_pos: Vec2) {
        self.follow = Some(entity);
        // The real target is read from the entity every frame.
        self.target_position = Some(camera_pos);
        self.start_position = camera_pos;
        self.progress = 0.0;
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

/// Camera position after zooming from `old_scale` to `new_scale` so that the
/// world point `anchor` stays under the cursor.
pub fn zoom_about(camera_pos: Vec2, anchor: Vec2, old_scale: f32, new_scale: f32) -> Vec2 {
    anchor + (camera_pos - anchor) * (new_scale / old_scale)
}

/// How fast an animated zoom closes on its target: the remaining zoom ratio
/// shrinks by `e` every `1 / ZOOM_EASE_RATE` seconds (~90% in 0.15 s).
const ZOOM_EASE_RATE: f32 = 15.0;

/// A wheel zoom in progress: scrolling sets a target and the scale glides
/// to it over a few frames, so wheel notches don't jump and fast scrolls
/// don't stutter.
#[derive(Resource, Default)]
pub struct ZoomState {
    /// Scale being zoomed to, if any.
    pub target: Option<f32>,
    /// Window position (logical px) the zoom is anchored at: the world point
    /// under it stays put. `None`: the window centre.
    pub anchor_px: Option<Vec2>,
}

/// Scale after easing `current` toward `target` for `dt` seconds, in log
/// space, so zooming in and out by the same ratio take the same time.
pub fn eased_scale(current: f32, target: f32, dt: f32) -> f32 {
    let remaining = (target / current).ln();
    current * (remaining * (1.0 - (-ZOOM_EASE_RATE * dt).exp())).exp()
}

/// World point under window position `px`, for a camera at `camera_pos`
/// with orthographic `scale`, in a window of logical `size`.
pub fn window_to_world(px: Vec2, camera_pos: Vec2, scale: f32, size: Vec2) -> Vec2 {
    let per_px = world_per_px(scale, size.y);
    camera_pos + Vec2::new(px.x - size.x / 2.0, size.y / 2.0 - px.y) * per_px
}

/// Handle mouse scroll wheel for zoom, keeping the point under the cursor fixed.
///
/// Computes the anchor from the camera's current `Transform` rather than
/// `Camera::viewport_to_world_2d`, whose `GlobalTransform` and projection
/// are a frame old: with several zoom steps in flight that drifted.
fn camera_zoom(
    mouse_scroll: Res<AccumulatedMouseScroll>,
    pixels_per_line: Res<MouseScrollPixelsPerLine>,
    window_query: Query<&Window, With<PrimaryWindow>>,
    mut camera_query: Query<(&mut Transform, &mut Projection), With<MainCamera>>,
    focus: Res<CameraFocus>,
    mut zoom: ResMut<ZoomState>,
    time: Res<Time>,
    mut contexts: bevy_egui::EguiContexts,
) {
    let Ok((mut transform, mut projection)) = camera_query.single_mut() else {
        return;
    };
    let Projection::Orthographic(ref mut ortho) = *projection else {
        return;
    };
    let window = window_query.single().ok();
    let cursor = window.and_then(|w| w.cursor_position());

    // Scrolling over the UI (panels, the dock) doesn't zoom.
    let over_ui = contexts
        .ctx_mut()
        .is_ok_and(|ctx| crate::ui::pointer_over_ui(ctx));
    if mouse_scroll.delta.y != 0.0 && !over_ui {
        // Wheels and touchpads report lines or pixels depending on device and
        // compositor (hi-res wheels on Wayland send pixels); normalise to lines.
        let lines = mouse_scroll.to_lines(&pixels_per_line).delta.y;
        let from = zoom.target.unwrap_or(ortho.scale);
        zoom.target = Some(zoomed_scale(from, lines));
    }

    let Some(target) = zoom.target else {
        return;
    };

    // Anchor at the cursor, unless a focus glide or follow owns the camera
    // (then zoom about the centre, which is what it keeps on the target).
    let following = focus.target_position.is_some() || focus.follow.is_some();
    if !following && cursor.is_some() {
        zoom.anchor_px = cursor;
    }

    let old_scale = ortho.scale;
    let new_scale = if (target / old_scale).ln().abs() < 1e-3 {
        zoom.target = None;
        target
    } else {
        eased_scale(old_scale, target, time.delta_secs())
    };
    ortho.scale = new_scale;

    if !following && let (Some(anchor_px), Some(window)) = (zoom.anchor_px, window) {
        let camera_pos = transform.translation.truncate();
        let anchor = window_to_world(anchor_px, camera_pos, old_scale, window.size());
        let pos = zoom_about(camera_pos, anchor, old_scale, new_scale);
        transform.translation.x = pos.x;
        transform.translation.y = pos.y;
    }
}

/// Copy the camera's zoom into `CameraState` at the start of every frame.
///
/// Several systems change the projection (mouse wheel, keyboard, scenario
/// loads); reading it back in one place keeps `CameraState::zoom`, which
/// body sizing and prediction read, from going stale.
fn sync_camera_state(
    camera_query: Query<&Projection, With<MainCamera>>,
    window_query: Query<&Window, With<PrimaryWindow>>,
    mut camera_state: ResMut<CameraState>,
) {
    let Ok(Projection::Orthographic(ortho)) = camera_query.single() else {
        return;
    };
    let height = window_query
        .single()
        .map(|w| w.height())
        .unwrap_or(DEFAULT_WINDOW_HEIGHT);
    let per_px = world_per_px(ortho.scale, height);
    if camera_state.zoom != ortho.scale || camera_state.world_per_px != per_px {
        camera_state.zoom = ortho.scale;
        camera_state.world_per_px = per_px;
    }
}

/// State of a camera pan gesture.
#[derive(Resource, Default)]
pub struct PanState {
    /// Button that started the pan, while it is held.
    pub button: Option<MouseButton>,
    /// Cursor position (logical px) at the previous frame of the pan.
    pub last_cursor: Vec2,
    /// Distance the cursor has travelled since the press (px).
    pub travelled: f32,
}

/// Cursor travel (px) beyond which a left press on empty space is a pan,
/// not a click.
pub const CLICK_SLOP_PX: f32 = 4.0;

/// Pan the camera by dragging: middle button anywhere, or left button on
/// empty space (not on a body, a handle, or the UI; Shift+drag is box select).
///
/// The world point under the cursor stays under it, like a map. A left click
/// on empty space that doesn't move clears the selection.
#[allow(clippy::too_many_arguments)]
fn camera_pan(
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    window_query: Query<&Window, With<PrimaryWindow>>,
    mut camera_query: Query<(&mut Transform, &Projection), With<MainCamera>>,
    mut pan: ResMut<PanState>,
    mut focus: ResMut<CameraFocus>,
    hovered: Res<crate::render::HoveredBody>,
    mut selected: ResMut<crate::render::SelectedBody>,
    drag_state: Res<DragState>,
    velocity_drag: Res<crate::ui::velocity_handle::VelocityDragState>,
    placement: Res<crate::ui::AsteroidPlacementMode>,
    mut contexts: bevy_egui::EguiContexts,
) {
    let Ok(window) = window_query.single() else {
        return;
    };
    let cursor = window.cursor_position();

    // Start a pan
    if pan.button.is_none()
        && let Some(cursor) = cursor
    {
        let over_ui = contexts
            .ctx_mut()
            .map(|ctx| crate::ui::pointer_over_ui(ctx))
            .unwrap_or(false);
        let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
        let button = if mouse_buttons.just_pressed(MouseButton::Middle) {
            Some(MouseButton::Middle)
        } else if mouse_buttons.just_pressed(MouseButton::Left)
            && !shift
            && hovered.body.is_none()
            && drag_state.dragging.is_none()
            && !velocity_drag.dragging
            && !placement.active
        {
            Some(MouseButton::Left)
        } else {
            None
        };
        if let Some(button) = button
            && !over_ui
        {
            pan.button = Some(button);
            pan.last_cursor = cursor;
            pan.travelled = 0.0;
        }
        return;
    }

    let Some(button) = pan.button else {
        return;
    };

    if !mouse_buttons.pressed(button) {
        // Release: a left click that never moved clears the selection.
        if button == MouseButton::Left && pan.travelled < CLICK_SLOP_PX {
            selected.body = None;
        }
        pan.button = None;
        return;
    }

    let Some(cursor) = cursor else {
        return;
    };
    let delta = cursor - pan.last_cursor;
    pan.last_cursor = cursor;
    pan.travelled += delta.length();
    if delta == Vec2::ZERO {
        return;
    }

    let Ok((mut transform, projection)) = camera_query.single_mut() else {
        return;
    };
    let Projection::Orthographic(ortho) = projection else {
        return;
    };

    // Grabbing the map cancels any focus animation or follow.
    focus.target_position = None;
    focus.follow = None;

    let per_px = world_per_px(ortho.scale, window.height());
    transform.translation.x -= delta.x * per_px;
    transform.translation.y += delta.y * per_px; // screen y points down
}

/// Detect double-clicks: on a body, glide to it and follow it; on empty
/// space, glide to that point.
#[allow(clippy::too_many_arguments)]
fn detect_double_click(
    mouse_buttons: Res<ButtonInput<MouseButton>>,
    window_query: Query<&Window, With<PrimaryWindow>>,
    camera_query: Query<(&Camera, &GlobalTransform, &Transform), With<MainCamera>>,
    mut click_tracker: ResMut<ClickTracker>,
    mut focus: ResMut<CameraFocus>,
    hovered: Res<crate::render::HoveredBody>,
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
        && crate::ui::pointer_over_ui(ctx)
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
        let camera_pos = camera_transform.translation.truncate();
        if let Some(body) = hovered.body {
            focus.start_follow(body.entity(), camera_pos);
        } else if let Ok(world_pos) =
            camera.viewport_to_world_2d(camera_global_transform, cursor_pos)
        {
            focus.follow = None;
            focus.target_position = Some(world_pos);
            focus.start_position = camera_pos;
            focus.progress = 0.0;
        }

        // Reset tracker to prevent triple-click
        click_tracker.last_click_time = -1.0;
    } else {
        // Update click tracker for next potential double-click
        click_tracker.last_click_time = current_time;
        click_tracker.last_click_pos = cursor_pos;
    }
}

/// Animate camera focus towards its target, then keep a followed entity centred.
fn animate_focus(
    mut camera_query: Query<&mut Transform, With<MainCamera>>,
    targets: Query<&Transform, Without<MainCamera>>,
    mut focus: ResMut<CameraFocus>,
    time: Res<Time>,
) {
    // A followed entity moves: its current position is the target.
    let followed = match focus.follow {
        Some(entity) => match targets.get(entity) {
            Ok(t) => Some(t.translation.truncate()),
            Err(_) => {
                // Despawned (impact, split): stop following.
                focus.follow = None;
                None
            }
        },
        None => None,
    };

    let Ok(mut transform) = camera_query.single_mut() else {
        return;
    };

    let Some(target) = followed.or(focus.target_position) else {
        return;
    };

    if focus.target_position.is_none() {
        // Glide finished: stay locked on the followed entity.
        transform.translation.x = target.x;
        transform.translation.y = target.y;
        return;
    }

    // Update animation progress
    focus.progress += time.delta_secs() * FOCUS_SMOOTH_FACTOR;

    if focus.progress >= 1.0 {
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

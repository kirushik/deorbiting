//! Hover and selection highlighting for celestial bodies and asteroids.
//!
//! Provides visual feedback when the mouse hovers over or selects interactive elements.

use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::EguiContexts;

use crate::asteroid::{Asteroid, AsteroidVisual};
use crate::camera::{CameraState, MainCamera};
use crate::input::DragState;
use crate::render::bodies::{CelestialBody, EffectiveVisualRadius};
use crate::render::z_layers;
use bevy_egui::EguiPrimaryContextPass;

use crate::types::{InputSystemSet, SelectableBody};
use crate::ui::RadialMenuState;
use crate::ui::velocity_handle::VelocityDragState;

/// Plugin providing hover and selection highlighting.
pub struct HighlightPlugin;

impl Plugin for HighlightPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<HoveredBody>()
            .init_resource::<SelectedBody>()
            // Detection systems use egui - run in EguiPrimaryContextPass
            .add_systems(
                EguiPrimaryContextPass,
                (detect_hover, detect_selection, detect_right_click_menu)
                    .chain()
                    .in_set(HoverDetectionSet)
                    .after(InputSystemSet::VelocityDrag)
                    .before(InputSystemSet::PositionDrag),
            )
            // Drawing systems use gizmos, not egui - run in Update
            .add_systems(
                Update,
                (
                    draw_persistent_asteroid_markers,
                    draw_hover_highlight,
                    draw_selection_highlight,
                ),
            );
    }
}

/// Hover, click-selection and right-click detection on bodies.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct HoverDetectionSet;

/// Minimum radius (logical px) of a body's click target.
pub const MIN_HIT_PX: f32 = 12.0;
/// Extra click margin (px) around a body's drawn disc.
const HIT_MARGIN_PX: f32 = 4.0;
/// Gap (px) between a body's drawn disc and its highlight ring.
const RING_GAP_PX: f32 = 6.0;

/// Click radius (render units) for a body drawn with `visual_radius`.
pub fn hit_radius(visual_radius: f32, camera: &CameraState) -> f32 {
    (visual_radius + camera.px(HIT_MARGIN_PX)).max(camera.px(MIN_HIT_PX))
}

/// Highlight ring radius (render units) for a body drawn with `visual_radius`.
pub fn ring_radius(visual_radius: f32, camera: &CameraState) -> f32 {
    visual_radius + camera.px(RING_GAP_PX)
}

/// Drawn radius (render units) of an asteroid: its mesh radius times its
/// screen-constant scale.
pub fn asteroid_drawn_radius(visual: &AsteroidVisual, transform: &Transform) -> f32 {
    visual.render_radius * transform.scale.x
}

/// Resource tracking the currently hovered body.
#[derive(Resource, Default)]
pub struct HoveredBody {
    /// The currently hovered body, if any.
    pub body: Option<SelectableBody>,
}

/// Resource tracking the currently selected body.
#[derive(Resource, Default)]
pub struct SelectedBody {
    /// The currently selected body, if any.
    pub body: Option<SelectableBody>,
}

/// Celestial-body query used for hit tests and highlights.
type CelestialQuery<'w, 's> = Query<
    'w,
    's,
    (Entity, &'static Transform, &'static EffectiveVisualRadius),
    With<CelestialBody>,
>;
/// Asteroid query used for hit tests and highlights.
type AsteroidQuery<'w, 's> =
    Query<'w, 's, (Entity, &'static Transform, &'static AsteroidVisual), With<Asteroid>>;

/// Find the body under the cursor, if any.
///
/// Checks both celestial bodies and asteroids, returning the closest one.
/// Hit radii follow the drawn size and never drop below [`MIN_HIT_PX`].
fn find_body_at_cursor(
    window: &Window,
    camera: &Camera,
    camera_transform: &GlobalTransform,
    camera_state: &CameraState,
    celestial_bodies: &CelestialQuery,
    asteroids: &AsteroidQuery,
) -> Option<SelectableBody> {
    let cursor_pos = window.cursor_position()?;

    // Convert cursor position to world coordinates
    let world_pos = camera
        .viewport_to_world_2d(camera_transform, cursor_pos)
        .ok()?;

    // Closest by distance to the hit edge, so a small body next to a big one
    // stays clickable.
    let mut closest: Option<(SelectableBody, f32)> = None;

    for (entity, transform, effective) in celestial_bodies.iter() {
        let dist = (world_pos - transform.translation.truncate()).length();
        let hit = hit_radius(effective.0, camera_state);
        let score = dist / hit;
        if dist < hit && closest.is_none_or(|(_, d)| score < d) {
            closest = Some((SelectableBody::Celestial(entity), score));
        }
    }

    for (entity, transform, visual) in asteroids.iter() {
        let dist = (world_pos - transform.translation.truncate()).length();
        let hit = hit_radius(asteroid_drawn_radius(visual, transform), camera_state);
        // Asteroids win ties: they are what the user manipulates.
        let score = dist / hit * 0.5;
        if dist < hit && closest.is_none_or(|(_, d)| score < d) {
            closest = Some((SelectableBody::Asteroid(entity), score));
        }
    }

    closest.map(|(body, _)| body)
}

/// Detect which body (celestial or asteroid) the mouse is hovering over.
fn detect_hover(
    window_query: Query<&Window, With<PrimaryWindow>>,
    camera_query: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    camera_state: Res<CameraState>,
    celestial_bodies: CelestialQuery,
    asteroids: AsteroidQuery,
    mut hovered: ResMut<HoveredBody>,
    mut contexts: EguiContexts,
    drag_state: Res<DragState>,
    velocity_drag_state: Res<VelocityDragState>,
) {
    // Don't detect hover while dragging an asteroid (position or velocity)
    if drag_state.dragging.is_some() || velocity_drag_state.dragging {
        return;
    }

    // Don't detect hover if egui wants the pointer
    if let Ok(ctx) = contexts.ctx_mut()
        && crate::ui::pointer_over_ui(ctx)
    {
        hovered.body = None;
        return;
    }

    let Ok(window) = window_query.single() else {
        return;
    };

    let Ok((camera, camera_transform)) = camera_query.single() else {
        return;
    };

    hovered.body = find_body_at_cursor(
        window,
        camera,
        camera_transform,
        &camera_state,
        &celestial_bodies,
        &asteroids,
    );
}

/// Detect clicks on bodies (celestial or asteroid) to select them.
fn detect_selection(
    mouse: Res<ButtonInput<MouseButton>>,
    window_query: Query<&Window, With<PrimaryWindow>>,
    camera_query: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    camera_state: Res<CameraState>,
    celestial_bodies: CelestialQuery,
    asteroids: AsteroidQuery,
    mut selected: ResMut<SelectedBody>,
    mut contexts: EguiContexts,
    drag_state: Res<DragState>,
    velocity_drag_state: Res<VelocityDragState>,
) {
    // Don't change selection while dragging an asteroid (position or velocity)
    if drag_state.dragging.is_some() || velocity_drag_state.dragging {
        return;
    }

    // Only process on left click
    if !mouse.just_pressed(MouseButton::Left) {
        return;
    }

    // Don't process click if egui wants the pointer (clicking on UI)
    if let Ok(ctx) = contexts.ctx_mut()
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

    // Select the body under the cursor. A click on empty space is handled by
    // the camera pan gesture, which deselects only if the mouse didn't move.
    if let Some(body) = find_body_at_cursor(
        window,
        camera,
        camera_transform,
        &camera_state,
        &celestial_bodies,
        &asteroids,
    ) {
        selected.body = Some(body);
    }
}

/// Detect right-clicks on asteroids to open the radial deflection menu.
fn detect_right_click_menu(
    mouse: Res<ButtonInput<MouseButton>>,
    window_query: Query<&Window, With<PrimaryWindow>>,
    camera_query: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    camera_state: Res<CameraState>,
    celestial_bodies: CelestialQuery,
    asteroids: AsteroidQuery,
    mut radial_menu_state: ResMut<RadialMenuState>,
    mut contexts: EguiContexts,
) {
    // Only process on right click
    if !mouse.just_pressed(MouseButton::Right) {
        return;
    }

    // Don't process if egui wants the pointer
    if let Ok(ctx) = contexts.ctx_mut()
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

    // Find body at cursor
    let body = find_body_at_cursor(
        window,
        camera,
        camera_transform,
        &camera_state,
        &celestial_bodies,
        &asteroids,
    );

    // Only open radial menu if right-clicking on an asteroid
    if let Some(SelectableBody::Asteroid(entity)) = body {
        // Get screen position for menu
        if let Some(cursor_pos) = window.cursor_position() {
            radial_menu_state.open = true;
            radial_menu_state.target = Some(entity);
            radial_menu_state.position = Vec2::new(cursor_pos.x, cursor_pos.y);
        }
    }
}

/// Center and drawn radius of a selectable body, if it still exists.
fn body_disc(
    body: SelectableBody,
    celestial_bodies: &CelestialQuery,
    asteroids: &AsteroidQuery,
) -> Option<(Vec2, f32)> {
    match body {
        SelectableBody::Celestial(entity) => celestial_bodies
            .get(entity)
            .ok()
            .map(|(_, t, r)| (t.translation.truncate(), r.0)),
        SelectableBody::Asteroid(entity) => asteroids
            .get(entity)
            .ok()
            .map(|(_, t, v)| (t.translation.truncate(), asteroid_drawn_radius(v, t))),
    }
}

/// Draw highlight ring around hovered body.
fn draw_hover_highlight(
    mut gizmos: Gizmos,
    hovered: Res<HoveredBody>,
    selected: Res<SelectedBody>,
    camera_state: Res<CameraState>,
    celestial_bodies: CelestialQuery,
    asteroids: AsteroidQuery,
) {
    let Some(hovered_body) = hovered.body else {
        return;
    };

    // Selection highlight takes precedence
    if selected.body == Some(hovered_body) {
        return;
    }

    if let Some((center, radius)) = body_disc(hovered_body, &celestial_bodies, &asteroids) {
        draw_ring(
            &mut gizmos,
            center,
            ring_radius(radius, &camera_state),
            Color::srgba(0.0, 1.0, 1.0, 0.8),
            z_layers::UI_HANDLES,
        );
    }
}

/// Draw highlight ring around selected body.
fn draw_selection_highlight(
    mut gizmos: Gizmos,
    selected: Res<SelectedBody>,
    camera_state: Res<CameraState>,
    celestial_bodies: CelestialQuery,
    asteroids: AsteroidQuery,
) {
    let Some(selected_body) = selected.body else {
        return;
    };

    if let Some((center, radius)) = body_disc(selected_body, &celestial_bodies, &asteroids) {
        draw_ring(
            &mut gizmos,
            center,
            ring_radius(radius, &camera_state),
            Color::srgba(1.0, 0.85, 0.0, 1.0),
            z_layers::UI_HANDLES,
        );
    }
}

/// Draw a ring of `radius` render units around `center`.
fn draw_ring(gizmos: &mut Gizmos, center: Vec2, radius: f32, color: Color, z: f32) {
    gizmos
        .circle(
            Isometry3d::from_translation(Vec3::new(center.x, center.y, z)),
            radius,
            color,
        )
        .resolution(48);
}

/// Draw persistent visibility markers for ALL asteroids.
/// These markers keep asteroids visible at any zoom level, even when not
/// selected or hovered. Uses each asteroid's unique indicator color.
fn draw_persistent_asteroid_markers(
    mut gizmos: Gizmos,
    asteroids: AsteroidQuery,
    camera_state: Res<CameraState>,
    selected: Res<SelectedBody>,
    hovered: Res<HoveredBody>,
) {
    use crate::asteroid::indicator_color_from_material;

    for (entity, transform, visual) in asteroids.iter() {
        let body = Some(SelectableBody::Asteroid(entity));
        if selected.body == body || hovered.body == body {
            continue;
        }

        let indicator = indicator_color_from_material(visual.color);
        draw_ring(
            &mut gizmos,
            transform.translation.truncate(),
            ring_radius(asteroid_drawn_radius(visual, transform), &camera_state),
            indicator.with_alpha(0.6),
            z_layers::UI_HANDLES - 0.1,
        );
    }
}

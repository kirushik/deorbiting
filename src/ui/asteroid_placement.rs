//! Asteroid placement mode for click-to-spawn functionality.
//!
//! When placement mode is active, clicking on the viewport spawns an asteroid
//! at that location with a velocity calculated to intercept Earth.

use bevy::math::DVec2;
use bevy::prelude::*;
use bevy::window::PrimaryWindow;
use bevy_egui::EguiContexts;

use crate::asteroid::{
    AsteroidCounter, calculate_velocity_for_earth_intercept, spawn_asteroid_at_position,
};
use crate::camera::{MainCamera, RENDER_SCALE};
use crate::ephemeris::Ephemeris;
use crate::types::SimulationTime;

use super::AsteroidPlacementMode;

/// System to handle clicks during asteroid placement mode.
#[allow(clippy::too_many_arguments)]
pub fn handle_asteroid_placement(
    mut commands: Commands,
    mouse: Res<ButtonInput<MouseButton>>,
    window_query: Query<&Window, With<PrimaryWindow>>,
    camera_query: Query<(&Camera, &GlobalTransform), With<MainCamera>>,
    mut placement_mode: ResMut<AsteroidPlacementMode>,
    mut counter: ResMut<AsteroidCounter>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    ephemeris: Res<Ephemeris>,
    sim_time: Res<SimulationTime>,
    mut selected: ResMut<crate::render::SelectedBody>,
    mut contexts: EguiContexts,
) {
    // Only process when placement mode is active
    if !placement_mode.active {
        return;
    }

    // Dropped after a drag from the dock's button: place it where it landed.
    let dropped = std::mem::take(&mut placement_mode.drop_requested);

    // Don't interact if egui wants the pointer (it does during that drag)
    if !dropped
        && let Ok(ctx) = contexts.ctx_mut()
        && crate::ui::pointer_over_ui(ctx)
    {
        return;
    }

    // Handle click (or drop) to place asteroid
    if dropped || (mouse.just_pressed(MouseButton::Left) && !placement_mode.dragging) {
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

        // Convert render position to physics position
        let physics_pos = DVec2::new(
            (world_pos.x as f64) / RENDER_SCALE,
            (world_pos.y as f64) / RENDER_SCALE,
        );

        // Calculate velocity for Earth intercept
        let vel = calculate_velocity_for_earth_intercept(physics_pos, &ephemeris, sim_time.current);

        info!(
            "Placing asteroid at ({:.2e}, {:.2e}) m with velocity {:.2} km/s toward Earth",
            physics_pos.x,
            physics_pos.y,
            vel.length() / 1000.0
        );

        // Spawn the asteroid with default mass (user can adjust via mass editor)
        // 3e10 kg = ~300m rocky asteroid, matches deflection parameter tuning
        let default_mass = 3e10;
        let entity = spawn_asteroid_at_position(
            &mut commands,
            &mut meshes,
            &mut materials,
            &mut counter,
            physics_pos,
            vel,
            default_mass,
        );

        // Select the new asteroid so its card and arrow appear
        selected.body = Some(crate::types::SelectableBody::Asteroid(entity));

        // Exit placement mode after placing
        placement_mode.active = false;
        placement_mode.dragging = false;
    }

    // Cancel placement mode with right-click (Esc: see scenario_drawer_keyboard)
    if mouse.just_pressed(MouseButton::Right) {
        placement_mode.active = false;
        placement_mode.dragging = false;
    }
}

/// System to update cursor appearance based on placement mode.
pub fn update_placement_cursor(
    placement_mode: Res<AsteroidPlacementMode>,
    mut contexts: EguiContexts,
) {
    // Set cursor hint through egui when placement mode is active
    if placement_mode.active
        && let Ok(ctx) = contexts.ctx_mut()
    {
        if placement_mode.dragging {
            draw_drag_ghost(ctx);
        } else {
            ctx.set_cursor_icon(bevy_egui::egui::CursorIcon::Crosshair);
        }
    }
}

/// The asteroid being dragged out of the dock, drawn under the pointer.
fn draw_drag_ghost(ctx: &bevy_egui::egui::Context) {
    use bevy_egui::egui;
    let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) else {
        return;
    };
    let over_panel = crate::ui::pointer_over_panel(ctx);
    ctx.set_cursor_icon(if over_panel {
        egui::CursorIcon::NotAllowed
    } else {
        egui::CursorIcon::Grabbing
    });
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        egui::Id::new("asteroid_drag_ghost"),
    ));
    let alpha = if over_panel { 90 } else { 220 };
    painter.circle(
        pos,
        6.0,
        egui::Color32::from_rgba_unmultiplied(170, 160, 150, alpha),
        egui::Stroke::new(
            1.5,
            egui::Color32::from_rgba_unmultiplied(255, 220, 120, alpha),
        ),
    );
    let text = if over_panel {
        "Drop on the map"
    } else {
        "Release to place"
    };
    painter.text(
        pos + egui::vec2(12.0, -12.0),
        egui::Align2::LEFT_BOTTOM,
        text,
        egui::FontId::proportional(13.0),
        egui::Color32::from_rgba_unmultiplied(230, 230, 240, alpha),
    );
}

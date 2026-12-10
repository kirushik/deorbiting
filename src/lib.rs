//! Deorbiting - Orbital Mechanics Simulator
//!
//! A library crate providing orbital mechanics simulation components
//! for testing and integration purposes.

pub mod asteroid;
pub mod camera;
pub mod collision;
pub mod continuous;
pub mod ephemeris;
pub mod input;
pub mod interceptor;
pub mod lambert;
pub mod outcome;
pub mod physics;
pub mod prediction;
pub mod render;
pub mod scenarios;
pub mod time;
pub mod types;
pub mod ui;

#[cfg(test)]
pub mod test_utils;

use bevy::prelude::*;

/// Add everything that makes up the simulator to `app`: egui, the shared
/// resources and all simulation, rendering and UI plugins.
///
/// The caller provides Bevy's own plugins (`DefaultPlugins`, or a headless
/// variant in tests), so the binary and the startup tests build the same app.
pub fn add_simulation(app: &mut App) {
    app.add_plugins(bevy_egui::EguiPlugin::default())
        // The UI lives on MainCamera, attached explicitly in `camera::setup_camera`.
        // bevy_egui's default picks the first camera spawned, which in Bevy 0.20
        // silently became a stray camera (see tests/app_startup.rs).
        .insert_resource(bevy_egui::EguiGlobalSettings {
            auto_create_primary_context: false,
            ..default()
        })
        // Insert resources before plugins that depend on them
        .insert_resource(ephemeris::Ephemeris::default())
        .insert_resource(types::SimulationTime::default())
        .insert_resource(asteroid::AsteroidCounter::default())
        // Register message channels
        .init_resource::<Messages<asteroid::ResetEvent>>()
        .add_plugins((
            camera::CameraPlugin,
            time::TimePlugin,
            render::RenderPlugin,
            input::InputPlugin,
            ui::UiPlugin,
            physics::PhysicsPlugin,
            collision::CollisionPlugin,
            prediction::PredictionPlugin,
            ui::velocity_handle::VelocityHandlePlugin,
            scenarios::ScenarioPlugin,
            interceptor::InterceptorPlugin,
            continuous::ContinuousPlugin,
        ))
        // Handle reset events
        .add_systems(Update, asteroid::handle_reset);
}

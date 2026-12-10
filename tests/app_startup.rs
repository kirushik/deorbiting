//! Startup invariants of the real app, run headless (no window, no GPU).
//!
//! Builds the same app as `main.rs` via `deorbiting::add_simulation`, with
//! Bevy's renderer backends disabled and no window, and checks what the user
//! would see broken at a glance. Each test names the regression it guards.

use bevy::audio::AudioPlugin;
use bevy::log::LogPlugin;
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::settings::WgpuSettings;
use bevy::window::ExitCondition;
use bevy::winit::WinitPlugin;
use bevy_egui::PrimaryEguiContext;

use deorbiting::asteroid::Asteroid;
use deorbiting::camera::MainCamera;
use deorbiting::scenarios::CurrentScenario;

/// Frames to run: startup, then enough updates for messages sent at startup
/// (scenario load) and deferred commands to be applied.
const FRAMES: usize = 5;

fn headless_app() -> App {
    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins
            .build()
            .set(RenderPlugin {
                render_creation: WgpuSettings {
                    backends: None,
                    ..default()
                }
                .into(),
                ..default()
            })
            .set(WindowPlugin {
                primary_window: None,
                exit_condition: ExitCondition::DontExit,
                ..default()
            })
            .disable::<WinitPlugin>()
            .disable::<AudioPlugin>()
            // Each test builds an app; only one can install the global logger.
            .disable::<LogPlugin>(),
    );
    deorbiting::add_simulation(&mut app);
    app
}

fn started_app() -> App {
    let mut app = headless_app();
    for _ in 0..FRAMES {
        app.update();
    }
    app
}

/// Smoke test: plugins build, startup runs and a few frames pass without
/// panicking (e.g. on conflicting system queries, which Bevy reports only at
/// run time).
#[test]
fn app_runs_several_frames() {
    let mut app = started_app();
    for _ in 0..FRAMES {
        app.update();
    }
}

/// Regression (Bevy 0.20): spawning `AmbientLight` alone created a second,
/// render-graph-less camera.
#[test]
fn exactly_one_camera_and_it_is_the_main_camera() {
    let mut app = started_app();
    let world = app.world_mut();

    let cameras = world
        .query_filtered::<Entity, With<Camera>>()
        .iter(world)
        .count();
    let main_cameras = world
        .query_filtered::<Entity, (With<Camera>, With<MainCamera>)>()
        .iter(world)
        .count();

    assert_eq!(cameras, 1, "expected exactly one camera, found {cameras}");
    assert_eq!(main_cameras, 1, "the only camera should be the MainCamera");
}

/// Regression (Bevy 0.20): bevy_egui attached the UI to the stray camera,
/// so no UI was drawn at all. Its default picks whichever camera spawns
/// first, so the app now attaches the context to MainCamera explicitly;
/// this checks that rule (it holds even if a stray camera appears).
#[test]
fn egui_context_is_on_the_main_camera() {
    let mut app = started_app();
    let world = app.world_mut();

    let on_main = world
        .query_filtered::<Entity, (With<PrimaryEguiContext>, With<MainCamera>)>()
        .iter(world)
        .count();
    let total = world
        .query_filtered::<Entity, With<PrimaryEguiContext>>()
        .iter(world)
        .count();

    assert_eq!(total, 1, "expected one primary egui context, found {total}");
    assert_eq!(on_main, 1, "the primary egui context must be on the MainCamera");
}

/// Regression: startup only set the scenario id, so the app opened on
/// "Earth Collision Course" with no asteroid.
#[test]
fn default_scenario_spawns_its_asteroid() {
    let mut app = started_app();
    let world = app.world_mut();

    assert_eq!(world.resource::<CurrentScenario>().id, "earth_collision");
    let asteroids = world
        .query_filtered::<Entity, With<Asteroid>>()
        .iter(world)
        .count();
    assert_eq!(asteroids, 1, "the default scenario should spawn one asteroid");
}

//! The real app, headless: no window, no GPU, deterministic time.
//!
//! Shared by integration tests that need the full plugin set
//! (`deorbiting::add_simulation`). Each frame advances real time by exactly
//! `FRAME`, so FixedUpdate (physics) and time-based systems run the same way
//! on every machine.
#![allow(dead_code)] // each test file uses a different subset

use std::time::Duration;

use bevy::audio::AudioPlugin;
use bevy::log::LogPlugin;
use bevy::prelude::*;
use bevy::render::RenderPlugin;
use bevy::render::settings::WgpuSettings;
use bevy::time::TimeUpdateStrategy;
use bevy::window::ExitCondition;
use bevy::winit::WinitPlugin;

/// Real time per `app.update()`.
pub const FRAME: Duration = Duration::from_micros(16_667);

/// Frames for startup: Startup systems, then enough updates for messages sent
/// at startup (scenario load) and deferred commands to be applied.
pub const STARTUP_FRAMES: usize = 5;

pub fn headless_app() -> App {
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
    app.insert_resource(TimeUpdateStrategy::ManualDuration(FRAME));
    deorbiting::add_simulation(&mut app);
    app
}

/// A headless app that has run its startup frames.
pub fn started_app() -> App {
    let mut app = headless_app();
    run_frames(&mut app, STARTUP_FRAMES);
    app
}

pub fn run_frames(app: &mut App, frames: usize) {
    for _ in 0..frames {
        app.update();
    }
}

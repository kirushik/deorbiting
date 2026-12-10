//! Deorbiting - Orbital Mechanics Simulator
//!
//! A desktop application for simulating asteroid deorbiting missions
//! with accurate orbital mechanics and a user-friendly interface.

use bevy::prelude::*;

fn main() {
    let mut app = App::new();

    app.add_plugins(DefaultPlugins)
        // Diagnostic plugins for performance monitoring
        .add_plugins(bevy::diagnostic::FrameTimeDiagnosticsPlugin::default())
        .add_plugins(bevy::diagnostic::EntityCountDiagnosticsPlugin::default());

    deorbiting::add_simulation(&mut app);

    // Log diagnostics to console in debug builds
    #[cfg(debug_assertions)]
    app.add_plugins(bevy::diagnostic::LogDiagnosticsPlugin::default());

    app.run();
}

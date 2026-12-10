//! Runtime behaviour of the real app, headless (see `headless/mod.rs`).
//!
//! Each test drives the full app for a number of fixed-length frames and
//! checks something a player would see go wrong. Each names its regression.

mod headless;

use bevy::math::DVec2;
use bevy::prelude::*;

use deorbiting::asteroid::Asteroid;
use deorbiting::camera::{CameraState, MainCamera};
use deorbiting::render::{ImpactEffect, ImpactEffectType, SpawnImpactEffectEvent};
use deorbiting::prediction::{PredictionSettings, PredictionState};
use deorbiting::types::{BodyState, SimulationTime};

use headless::{run_frames, started_app};

/// Make trajectory prediction cheap enough for an unoptimised test build.
fn cheap_predictions(app: &mut App) {
    let mut settings = app.world_mut().resource_mut::<PredictionSettings>();
    settings.max_steps = 2_000;
}

fn unpause(app: &mut App) {
    app.world_mut().resource_mut::<SimulationTime>().paused = false;
}

/// Regression: the prediction frame counter only advanced inside the gated
/// prediction system, so after the first refresh predictions never updated
/// again on their own (only on selection changes, drags or deflections).
#[test]
fn predictions_keep_refreshing_while_time_runs() {
    let mut app = started_app();
    cheap_predictions(&mut app);
    unpause(&mut app);

    let interval = app.world().resource::<PredictionSettings>().update_interval as usize;
    let mut refreshes = Vec::new();
    for _ in 0..(4 * interval) {
        run_frames(&mut app, 1);
        let t = app.world().resource::<PredictionState>().last_update_sim_time();
        if refreshes.last() != Some(&t) {
            refreshes.push(t);
        }
    }

    assert!(
        refreshes.len() >= 3,
        "over {} frames predictions should refresh every {interval} frames, \
         but refreshed at sim times {refreshes:?}",
        4 * interval
    );
}

fn asteroid_state(app: &mut App) -> BodyState {
    let world = app.world_mut();
    let mut q = world.query_filtered::<&BodyState, With<Asteroid>>();
    q.single(world).expect("the default scenario has one asteroid").clone()
}

/// Regression: the last integrator step of a physics tick was capped to the
/// time remaining only when more than `min_dt` (60 s) remained. With less
/// left, a full adaptive step (an hour or more) ran anyway, so the asteroid
/// moved ahead of the clock and of the planets.
#[test]
fn asteroid_moves_no_further_than_the_clock_allows() {
    let mut app = started_app();
    cheap_predictions(&mut app);
    {
        let mut time = app.world_mut().resource_mut::<SimulationTime>();
        time.paused = false;
        // About 30 simulated seconds per physics tick: below min_dt.
        time.scale = 30.0 / (Time::<Fixed>::default().timestep().as_secs_f64() * 86_400.0);
    }

    let before = asteroid_state(&mut app);
    let t0 = app.world().resource::<SimulationTime>().current;
    run_frames(&mut app, 20);
    let after = asteroid_state(&mut app);
    let clock = app.world().resource::<SimulationTime>().current - t0;

    assert!(clock > 0.0, "the clock should advance");
    // Over a few minutes the path is a straight line to within far below 1%.
    let expected = before.vel.length() * clock;
    let moved = (after.pos - before.pos).length();
    assert!(
        (moved / expected - 1.0).abs() < 0.01,
        "clock advanced {clock:.0} s, so the asteroid should move {expected:.0} m, \
         but it moved {moved:.0} m"
    );
}

fn effect_count(app: &mut App) -> usize {
    let world = app.world_mut();
    world.query::<&ImpactEffect>().iter(world).count()
}

fn spawn_nuclear_effect(app: &mut App) {
    app.world_mut().write_message(SpawnImpactEffectEvent {
        position: DVec2::ZERO,
        effect_type: ImpactEffectType::NuclearExplosion { yield_kt: 100.0 },
    });
}

fn frames_for(seconds: f64) -> usize {
    (seconds / headless::FRAME.as_secs_f64()).ceil() as usize
}

/// Regression: impact effects timed their 0.5-3 s lifetimes in simulation
/// seconds. At 1x a simulated day passes per real second, so effects vanished
/// on the next frame; while paused they never expired.
#[test]
fn impact_effects_last_their_duration_in_real_time() {
    for paused in [false, true] {
        let mut app = started_app();
        cheap_predictions(&mut app);
        app.world_mut().resource_mut::<SimulationTime>().paused = paused;

        spawn_nuclear_effect(&mut app); // lasts 2 s
        run_frames(&mut app, frames_for(0.5));
        assert_eq!(effect_count(&mut app), 1, "paused={paused}: should still show after 0.5 s");

        run_frames(&mut app, frames_for(2.0));
        assert_eq!(effect_count(&mut app), 0, "paused={paused}: should be gone after 2.5 s");
    }
}

fn camera_scale(app: &mut App) -> f32 {
    let world = app.world_mut();
    let mut q = world.query_filtered::<&Projection, With<MainCamera>>();
    match q.single(world).expect("one main camera") {
        Projection::Orthographic(ortho) => ortho.scale,
        other => panic!("main camera should be orthographic, got {other:?}"),
    }
}

/// Regression: only mouse-wheel zoom updated `CameraState::zoom`, which body
/// sizes and prediction decimation read. Keyboard zoom and scenario loads
/// changed the camera alone, leaving bodies sized for the old zoom.
#[test]
fn keyboard_zoom_updates_camera_state() {
    let mut app = started_app();
    cheap_predictions(&mut app);
    let before = camera_scale(&mut app);

    app.world_mut().resource_mut::<ButtonInput<KeyCode>>().press(KeyCode::Minus);
    run_frames(&mut app, 10);
    app.world_mut().resource_mut::<ButtonInput<KeyCode>>().release(KeyCode::Minus);
    run_frames(&mut app, 2);

    let scale = camera_scale(&mut app);
    assert!(scale > before * 1.1, "holding '-' should zoom out: {before} -> {scale}");
    let zoom = app.world().resource::<CameraState>().zoom;
    assert_eq!(zoom, scale, "CameraState::zoom should follow the camera");
}

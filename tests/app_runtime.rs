//! Runtime behaviour of the real app, headless (see `headless/mod.rs`).
//!
//! Each test drives the full app for a number of fixed-length frames and
//! checks something a player would see go wrong. Each names its regression.

mod headless;

use bevy::prelude::*;

use deorbiting::prediction::{PredictionSettings, PredictionState};
use deorbiting::types::SimulationTime;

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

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
use deorbiting::interceptor::{DeflectionPayload, Interceptor, InterceptorState};
use deorbiting::continuous::thrust::ion_fuel_consumption_rate;
use deorbiting::continuous::{ContinuousDeflector, ContinuousDeflectorState, ContinuousPayload};
use deorbiting::ephemeris::CelestialBodyId;
use deorbiting::prediction::{
    PredictionSettings, PredictionState, TrajectoryPath, mark_asteroid_changed,
};
use deorbiting::types::{AU_TO_METERS, BodyState, SimulationTime};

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

fn asteroid_entity(app: &mut App) -> Entity {
    let world = app.world_mut();
    let mut q = world.query_filtered::<Entity, With<Asteroid>>();
    q.single(world).expect("the default scenario has one asteroid")
}

fn trajectory(app: &mut App) -> TrajectoryPath {
    let world = app.world_mut();
    let mut q = world.query_filtered::<&TrajectoryPath, With<Asteroid>>();
    q.single(world).expect("the asteroid has a trajectory").clone()
}

/// Average velocity along the predicted path over its first ~day.
fn predicted_initial_velocity(path: &TrajectoryPath, from: DVec2, now: f64) -> DVec2 {
    let p = path
        .points
        .iter()
        .find(|p| p.time > now + 0.5 * 86_400.0)
        .expect("prediction should reach past half a day");
    (p.pos - from) / (p.time - now)
}

/// Regression: a kinetic impact changed the asteroid's velocity and marked
/// predictions dirty, but the trajectory cache kept extending the old,
/// pre-impact path, which still started at the asteroid. The new path only
/// showed after something else invalidated the cache.
#[test]
fn prediction_follows_the_asteroid_after_an_impact() {
    let mut app = started_app();
    cheap_predictions(&mut app);
    run_frames(&mut app, 30); // a cached prediction exists

    let target = asteroid_entity(&mut app);
    let now = app.world().resource::<SimulationTime>().current;
    let before = {
        let mut e = app.world_mut().entity_mut(target);
        let mut s = e.get_mut::<BodyState>().unwrap();
        s.mass = 1e10;
        s.clone()
    };
    // dv = beta * m * |v_rel| / M, with the spacecraft at rest: a tenth of
    // the asteroid's speed, ~3 km/s, sideways. Over a day gravity bends the
    // path by far less.
    let sideways = before.vel.perp().normalize();
    app.world_mut().spawn(Interceptor {
        id: 0,
        target,
        payload: DeflectionPayload::Kinetic { mass_kg: 1e9, beta: 1.0 },
        launch_time: now - 86_400.0,
        arrival_time: now,
        launch_position: DVec2::ZERO,
        arrival_position: before.pos,
        deflection_direction: Some(sideways),
        state: InterceptorState::InFlight,
        transfer_arc: Vec::new(),
        departure_velocity: DVec2::ZERO,
        arrival_velocity: DVec2::ZERO,
    });
    run_frames(&mut app, 30);

    let after = asteroid_state(&mut app);
    let dv = after.vel - before.vel;
    assert!(dv.length() > 1_000.0, "the impact should have applied ~3 km/s, got {dv:?}");

    let predicted = predicted_initial_velocity(&trajectory(&mut app), after.pos, now);
    let off_new = (predicted - after.vel).length();
    let off_old = (predicted - before.vel).length();
    assert!(
        off_new < 0.1 * dv.length(),
        "the prediction should start along the new velocity: it is {off_new:.0} m/s \
         from it and {off_old:.0} m/s from the pre-impact velocity"
    );
}

/// Replaces a test that could not fail (it asserted only `if crashed`) and
/// exercised a test-only integrator instead of the app's prediction.
#[test]
fn prediction_detects_a_plunge_into_the_sun() {
    let mut app = started_app();
    cheap_predictions(&mut app);
    let target = asteroid_entity(&mut app);
    {
        let mut e = app.world_mut().entity_mut(target);
        let mut s = e.get_mut::<BodyState>().unwrap();
        // 0.3 AU out, almost no sideways speed: falls into the Sun in ~11 days.
        s.pos = DVec2::new(0.3 * AU_TO_METERS, 0.0);
        s.vel = DVec2::new(0.0, 1_000.0);
    }
    mark_asteroid_changed(&mut app.world_mut().resource_mut::<PredictionState>(), target);
    run_frames(&mut app, 30);

    let path = trajectory(&mut app);
    assert!(path.ends_in_collision, "the prediction should end in a collision");
    assert_eq!(path.collision_target, Some(CelestialBodyId::Sun));
}

/// Regression: extending a cached prediction counted steps since the cache
/// was created and stopped at `max_steps`, so once that total was reached the
/// forecast never grew again and the clock overtook it. (The refresh test
/// above only checks that refreshes happen.)
#[test]
fn forecast_stays_ahead_of_the_clock() {
    let mut app = started_app();
    {
        let mut settings = app.world_mut().resource_mut::<PredictionSettings>();
        settings.max_steps = 200;
        // Extend every frame, so an unoptimised build keeps pace with the clock.
        settings.update_interval = 1;
    }
    let target = asteroid_entity(&mut app);
    {
        // A circular orbit in the asteroid belt: no collision ends the forecast.
        let r = 2.5 * AU_TO_METERS;
        let v = (deorbiting::types::GM_SUN / r).sqrt();
        let mut e = app.world_mut().entity_mut(target);
        let mut s = e.get_mut::<BodyState>().unwrap();
        s.pos = DVec2::new(r, 0.0);
        s.vel = DVec2::new(0.0, v);
    }
    mark_asteroid_changed(&mut app.world_mut().resource_mut::<PredictionState>(), target);
    run_frames(&mut app, 2);
    let first_end = trajectory(&mut app).points.last().unwrap().time;

    {
        let mut time = app.world_mut().resource_mut::<SimulationTime>();
        time.paused = false;
        // ~1.6 simulated days per physics tick: far past the 200-step first
        // forecast (~7 weeks), slow enough for an unoptimised build to keep up.
        time.scale = 100.0;
    }
    run_frames(&mut app, 120);

    let now = app.world().resource::<SimulationTime>().current;
    let path = trajectory(&mut app);
    let end = path.points.last().unwrap().time;
    let day = 86_400.0;
    assert!(
        now > first_end,
        "setup: the clock should pass the first forecast's end ({:.0} days ahead)",
        (first_end - now) / day
    );
    assert!(
        end > now,
        "the forecast should stay ahead of the clock, but ends {:.0} days behind it",
        (now - end) / day
    );
}

fn ion_beam_arriving_at(target: Entity, arrival: f64) -> ContinuousDeflector {
    ContinuousDeflector {
        target,
        payload: ContinuousPayload::ion_beam_default(),
        launch_time: arrival - 30.0 * 86_400.0,
        launch_position: DVec2::ZERO,
        arrival_position: DVec2::ZERO,
        transfer_arc: Vec::new(),
        departure_velocity: DVec2::ZERO,
        state: ContinuousDeflectorState::EnRoute { arrival_time: arrival },
    }
}

/// Regression: live physics ignored en-route deflectors, so thrust and fuel
/// use started only at the first Update after arrival, up to a physics tick
/// late, while the forecast starts them exactly at arrival.
#[test]
fn ion_beam_starts_burning_exactly_at_arrival() {
    let mut app = started_app();
    cheap_predictions(&mut app);
    let target = asteroid_entity(&mut app);
    let now = app.world().resource::<SimulationTime>().current;
    let tick = Time::<Fixed>::default().timestep().as_secs_f64() * 86_400.0; // at 1x
    // Arrive in the middle of the second physics tick.
    let arrival = now + 1.5 * tick;
    let deflector = app.world_mut().spawn(ion_beam_arriving_at(target, arrival)).id();
    {
        let mut time = app.world_mut().resource_mut::<SimulationTime>();
        time.paused = false;
        time.scale = 1.0;
    }
    run_frames(&mut app, 10);

    let now = app.world().resource::<SimulationTime>().current;
    let d = app.world().get::<ContinuousDeflector>(deflector).unwrap().clone();
    let ContinuousDeflectorState::Operating { started_at, fuel_consumed, .. } = d.state else {
        panic!("should be operating, got {:?}", d.state);
    };
    assert_eq!(started_at, arrival);
    let ContinuousPayload::IonBeam { thrust_n, specific_impulse, .. } = d.payload else {
        unreachable!()
    };
    let expected = ion_fuel_consumption_rate(thrust_n, specific_impulse) * (now - arrival);
    assert!(
        (fuel_consumed / expected - 1.0).abs() < 1e-6,
        "fuel burned {fuel_consumed:.3} kg, expected {expected:.3} kg for {:.0} s since arrival",
        now - arrival
    );
}

/// A deflector whose target vanished in transit is cancelled on arrival,
/// not left operating.
#[test]
fn deflector_with_a_missing_target_is_cancelled_on_arrival() {
    let mut app = started_app();
    let gone = app.world_mut().spawn_empty().id();
    app.world_mut().despawn(gone);
    let now = app.world().resource::<SimulationTime>().current;
    let deflector = app.world_mut().spawn(ion_beam_arriving_at(gone, now - 1.0)).id();
    run_frames(&mut app, 1);
    assert!(
        app.world().get_entity(deflector).is_err(),
        "should be despawned, is {:?}",
        app.world().get::<ContinuousDeflector>(deflector).map(|d| &d.state)
    );
}

/// Regression: an interceptor's impulse was applied in `Update` once the
/// clock had passed its arrival time: at 100 days/s, up to a frame (~1.6
/// days) of the asteroid's path was integrated without it. Physics now ends
/// its tick exactly at the arrival and waits for the impulse.
#[test]
fn interceptor_impulse_lands_at_arrival_time() {
    let mut app = started_app();
    cheap_predictions(&mut app);
    let target = asteroid_entity(&mut app);
    let now = app.world().resource::<SimulationTime>().current;
    let arrival = now + 3.3 * 86_400.0;
    let before = asteroid_state(&mut app);
    app.world_mut().spawn(Interceptor {
        id: 0,
        target,
        payload: DeflectionPayload::Kinetic { mass_kg: 1e3, beta: 1.0 },
        launch_time: now - 86_400.0,
        arrival_time: arrival,
        launch_position: DVec2::ZERO,
        arrival_position: before.pos,
        deflection_direction: None,
        state: InterceptorState::InFlight,
        transfer_arc: Vec::new(),
        departure_velocity: DVec2::ZERO,
        arrival_velocity: DVec2::ZERO,
    });
    {
        let mut time = app.world_mut().resource_mut::<SimulationTime>();
        time.paused = false;
        time.scale = 100.0;
    }

    let mut clock = Vec::new();
    for _ in 0..20 {
        run_frames(&mut app, 1);
        clock.push(app.world().resource::<SimulationTime>().current);
        let world = app.world_mut();
        if world.query::<&Interceptor>().iter(world).next().is_none() {
            break;
        }
    }
    let world = app.world_mut();
    assert_eq!(
        world.query::<&Interceptor>().iter(world).count(),
        0,
        "the interceptor should have arrived"
    );
    assert!(
        clock.contains(&arrival),
        "a frame should end exactly at arrival ({:.3} d after start); frames ended at {:?} d",
        (arrival - now) / 86_400.0,
        clock.iter().map(|t| (t - now) / 86_400.0).collect::<Vec<_>>()
    );
}

/// Countermeasure hotkeys: with nothing selected, the only asteroid is the
/// target, and I launches a kinetic impactor at it.
#[test]
fn deflection_hotkey_launches_at_the_only_asteroid() {
    let mut app = started_app();
    cheap_predictions(&mut app);
    let target = asteroid_entity(&mut app);
    // A real key event: `ButtonInput::just_pressed` set by hand is cleared
    // at the start of the frame, before any system sees it.
    app.world_mut().write_message(bevy::input::keyboard::KeyboardInput {
        key_code: KeyCode::KeyI,
        logical_key: bevy::input::keyboard::Key::Character("i".into()),
        state: bevy::input::ButtonState::Pressed,
        text: None,
        repeat: false,
        window: Entity::PLACEHOLDER,
    });
    run_frames(&mut app, 3);

    let world = app.world_mut();
    let launched: Vec<Entity> = world.query::<&Interceptor>().iter(world).map(|i| i.target).collect();
    assert_eq!(launched, vec![target], "one interceptor, at the asteroid");
}

/// Regression: when one asteroid hit something, the clock went back to the
/// impact, but the others had already been integrated to the end of the
/// tick, and stayed that far ahead of the planets and the clock.
#[test]
fn other_asteroids_stop_at_the_first_impact() {
    use bevy::ecs::system::RunSystemOnce;

    let mut app = started_app();
    cheap_predictions(&mut app);
    let plunger = asteroid_entity(&mut app);
    {
        // Falls into the Sun in ~11 days (see the plunge test above).
        let mut e = app.world_mut().entity_mut(plunger);
        let mut s = e.get_mut::<BodyState>().unwrap();
        s.pos = DVec2::new(0.3 * AU_TO_METERS, 0.0);
        s.vel = DVec2::new(0.0, 1_000.0);
    }
    // A bystander on a circular orbit in the asteroid belt.
    let r = 2.5 * AU_TO_METERS;
    let v = (deorbiting::types::GM_SUN / r).sqrt();
    let bystander = app
        .world_mut()
        .run_system_once(
            move |mut commands: Commands,
                  mut meshes: ResMut<Assets<Mesh>>,
                  mut materials: ResMut<Assets<StandardMaterial>>| {
                deorbiting::asteroid::spawn_asteroid(
                    &mut commands,
                    &mut meshes,
                    &mut materials,
                    "Bystander".into(),
                    DVec2::new(r, 0.0),
                    DVec2::new(0.0, v),
                    1e10,
                    Color::WHITE,
                )
            },
        )
        .unwrap();
    let t0 = app.world().resource::<SimulationTime>().current;
    {
        let mut time = app.world_mut().resource_mut::<SimulationTime>();
        time.paused = false;
        // Several weeks per physics tick: the impact falls inside the first.
        time.scale = 2_000.0;
    }
    for _ in 0..10 {
        run_frames(&mut app, 1);
        if app.world().get_entity(plunger).is_err() {
            break;
        }
    }
    assert!(app.world().get_entity(plunger).is_err(), "the plunger should hit the Sun");

    let clock = app.world().resource::<SimulationTime>().current;
    assert!(
        clock - t0 < 30.0 * 86_400.0,
        "the clock should stop at the impact, not {:.0} days later",
        (clock - t0) / 86_400.0
    );
    // Where a circular orbit puts it by the clock; planets perturb it by
    // well under 1e8 m over a few weeks, while a lag of even a day is 2e9 m.
    let angle = v / r * (clock - t0);
    let expected = DVec2::new(angle.cos(), angle.sin()) * r;
    let pos = app.world().get::<BodyState>(bystander).unwrap().pos;
    assert!(
        (pos - expected).length() < 1e8,
        "the bystander is {:.2e} m from where the clock puts it",
        (pos - expected).length()
    );
}

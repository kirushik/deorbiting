//! Physics simulation for asteroid orbital mechanics.
//!
//! This module provides the physics integration layer using the IAS15
//! high-order adaptive integrator. It runs in Bevy's FixedUpdate schedule
//! to maintain consistent physics timesteps.

mod gravity;
mod integrator;

#[cfg(test)]
mod proptest_physics;

use std::collections::HashMap;

use bevy::math::DVec2;
use bevy::prelude::*;

pub use gravity::{
    ClosestBodyInfo, GravityResult, compute_acceleration, compute_acceleration_from_full_sources,
    compute_acceleration_from_sources, compute_gravity_full, find_closest_body,
};
pub use integrator::{IAS15Config, IAS15State, PredictionConfig, compute_adaptive_dt};

use crate::asteroid::{Asteroid, AsteroidName};
use crate::collision::{CollisionEvent, CollisionState, handle_collision_response};
use crate::continuous::{
    ContinuousDeflector, compute_continuous_thrust, update_deflector_progress,
};
use crate::ephemeris::Ephemeris;
use crate::interceptor::{Interceptor, InterceptorState};
use crate::render::SelectedBody;
use crate::types::{BodyState, SECONDS_PER_DAY, SimulationTime};

/// System set for physics simulation, used for ordering with collision detection.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct PhysicsSet;

pub struct PhysicsPlugin;

impl Plugin for PhysicsPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(IAS15Config::default())
            .insert_resource(IntegratorStates::default())
            .add_systems(FixedUpdate, physics_step.in_set(PhysicsSet))
            // Clean up integrator states when asteroids are despawned
            .add_systems(PostUpdate, cleanup_integrator_states);
    }
}

/// Resource storing IAS15 integrator state for each asteroid entity.
///
/// Using a HashMap allows multiple asteroids to be simulated simultaneously,
/// each with their own integrator state.
#[derive(Resource, Default)]
pub struct IntegratorStates {
    states: HashMap<Entity, IAS15State>,
}

impl IntegratorStates {
    /// Get the integrator state for an entity, if it exists.
    pub fn get(&self, entity: Entity) -> Option<&IAS15State> {
        self.states.get(&entity)
    }

    /// Get mutable integrator state for an entity, if it exists.
    pub fn get_mut(&mut self, entity: Entity) -> Option<&mut IAS15State> {
        self.states.get_mut(&entity)
    }

    /// Remove integrator state for an entity (e.g., when despawned).
    pub fn remove(&mut self, entity: Entity) {
        self.states.remove(&entity);
    }
}

/// Main physics integration system.
///
/// Runs in FixedUpdate to maintain consistent physics timesteps.
/// For each asteroid with a BodyState, advances the IAS15 integrator
/// to cover the elapsed simulation time.
///
/// This system is the authoritative source of simulation time advancement.
/// It updates `sim_time.current` based on actual physics integration.
///
/// Collision detection is performed inside the integration loop at each step
/// to ensure the correct simulation time is used (asteroid and celestial body
/// positions are synchronized). The tick ends at the earliest impact: every
/// other asteroid is advanced only that far, so all stay in step with the
/// planets and the clock.
///
/// Entities marked as colliding are skipped to prevent them from moving
/// after a collision is detected but before the deferred despawn executes.
#[allow(clippy::too_many_arguments)]
fn physics_step(
    mut commands: Commands,
    mut asteroids: Query<(Entity, &AsteroidName, &mut BodyState), With<Asteroid>>,
    mut integrator_states: ResMut<IntegratorStates>,
    mut deflectors: Query<(Entity, &mut ContinuousDeflector)>,
    ephemeris: Res<Ephemeris>,
    mut sim_time: ResMut<SimulationTime>,
    config: Res<IAS15Config>,
    time: Res<Time>,
    mut collision_state: ResMut<CollisionState>,
    mut collision_events: MessageWriter<CollisionEvent>,
    mut selected: ResMut<SelectedBody>,
    interceptors: Query<&Interceptor>,
) {
    // Skip if simulation is paused
    if sim_time.paused {
        return;
    }

    // Calculate target simulation time to advance
    // FixedUpdate delta * time_scale * SECONDS_PER_DAY (since scale is sim-days per real-second)
    let target_dt = time.delta_secs_f64() * sim_time.scale * SECONDS_PER_DAY;

    // End the tick exactly at the next interceptor arrival, and wait there
    // until `update_interceptors` has applied its impulse. Otherwise, at high
    // time scales, the impulse landed up to a whole frame (days) late.
    let next_arrival = interceptors
        .iter()
        .filter(|i| i.state == InterceptorState::InFlight)
        .map(|i| i.arrival_time)
        .fold(f64::INFINITY, f64::min);
    let ends_at_arrival = next_arrival - sim_time.current <= target_dt;
    let target_dt = target_dt.min(next_arrival - sim_time.current);

    // Skip if no time to advance
    if target_dt <= 0.0 {
        return;
    }

    // Every asteroid integrates over the same interval, from this tick's start.
    let start_time = sim_time.current;

    // First pass: advance copies of every asteroid's state (integrator and
    // deflectors) over the whole tick, noting impacts. Nothing is written
    // yet, so the tick can still be cut short at the earliest impact.
    let mut runs = Vec::new();
    for (entity, _, body_state) in asteroids.iter() {
        // Skip entities that are colliding (awaiting despawn)
        if collision_state.is_colliding(entity) {
            continue;
        }
        let initial = integrator_states
            .states
            .get(&entity)
            .cloned()
            .unwrap_or_else(|| {
                let acc = compute_acceleration(body_state.pos, start_time, &ephemeris);
                IAS15State::from_body_state(body_state, acc, &config)
            });
        // Deflectors aimed at this asteroid: each targets only one, so each
        // asteroid's run owns its copies.
        let initial_deflectors: Vec<(Entity, ContinuousDeflector)> = deflectors
            .iter()
            .filter(|(_, d)| d.target == entity)
            .map(|(e, d)| (e, d.clone()))
            .collect();

        let mut run = AsteroidRun {
            entity,
            mass: body_state.mass,
            ias15: initial.clone(),
            deflectors: initial_deflectors.clone(),
            hit: None,
        };
        run.hit = advance_asteroid(&mut run, start_time, target_dt, &ephemeris, &config);
        runs.push((run, initial, initial_deflectors));
    }

    // Earliest impact this tick: the clock stops there.
    let first_impact = runs
        .iter()
        .filter_map(|(run, ..)| run.hit.map(|h| h.time))
        .fold(None, |a: Option<f64>, t| Some(a.map_or(t, |a| a.min(t))));

    // Second pass, only after an impact: rerun every asteroid that didn't
    // hit first from its saved state, up to the impact. (Its first run went
    // on to the tick end, or to a later impact that hasn't happened yet.)
    if let Some(t_impact) = first_impact {
        for (run, initial, initial_deflectors) in &mut runs {
            if run.hit.is_some_and(|h| h.time == t_impact) {
                continue;
            }
            run.ias15 = initial.clone();
            run.deflectors = initial_deflectors.clone();
            run.hit = advance_asteroid(run, start_time, t_impact - start_time, &ephemeris, &config);
        }
    }

    // Write the results back.
    for (run, ..) in runs {
        for (deflector_entity, state) in run.deflectors {
            if let Ok((_, mut deflector)) = deflectors.get_mut(deflector_entity) {
                *deflector = state;
            }
        }
        let Ok((entity, name, mut body_state)) = asteroids.get_mut(run.entity) else {
            continue;
        };
        if let Some(hit) = run.hit {
            handle_collision_response(
                &mut commands,
                &mut collision_state,
                &mut collision_events,
                &mut selected,
                &mut sim_time,
                entity,
                &name.0,
                hit.body,
                hit.pos,
                hit.relative_vel,
                hit.time,
            );
            integrator_states.remove(entity);
        } else {
            body_state.pos = run.ias15.pos;
            body_state.vel = run.ias15.vel;
            integrator_states.states.insert(entity, run.ias15);
        }
    }

    // Advance the clock by target_dt (the step cap ensures no overshoot), or
    // only to the impact. (Exactly at an arrival time, which
    // start + (arrival - start) may miss.)
    let tick_end = if ends_at_arrival {
        next_arrival
    } else {
        start_time + target_dt
    };
    sim_time.current = first_impact.unwrap_or(tick_end);
}

/// One asteroid's integration over a tick, not yet written back.
struct AsteroidRun {
    entity: Entity,
    mass: f64,
    ias15: IAS15State,
    /// Deflectors aimed at this asteroid, with their progress over the run.
    deflectors: Vec<(Entity, ContinuousDeflector)>,
    hit: Option<Impact>,
}

/// Where and when an asteroid hit a body.
#[derive(Clone, Copy)]
struct Impact {
    body: crate::ephemeris::CelestialBodyId,
    pos: DVec2,
    /// Velocity relative to the body hit.
    relative_vel: DVec2,
    time: f64,
}

/// Advance `run` by `duration` from `start_time`, stopping at an impact.
fn advance_asteroid(
    run: &mut AsteroidRun,
    start_time: f64,
    duration: f64,
    ephemeris: &Ephemeris,
    config: &IAS15Config,
) -> Option<Impact> {
    let entity = run.entity;
    let asteroid_mass = run.mass;
    let ias15 = &mut run.ias15;

    // Use elapsed time from zero to avoid float accumulation errors
    // sim_t = start_time + elapsed (single addition to large value)
    let mut elapsed = 0.0;

    // Run IAS15 steps until we've covered the duration
    // (to within a microsecond, so rounding never forces a near-zero step)
    while duration - elapsed > 1e-6 {
        let sim_t = start_time + elapsed;

        // Only apply proximity timestep cap when actually near a collision boundary.
        // This prevents unnecessary slowdown when far from planets.
        if let Some(closest) = find_closest_body(ias15.pos, sim_t, ephemeris) {
            // Only cap timestep when within 3x collision radius (approaching danger zone)
            if closest.distance < closest.collision_radius * 3.0 {
                let rel_vel = (ias15.vel - closest.body_velocity).length();

                if rel_vel > 0.0 {
                    // Distance to collision boundary (not center)
                    let dist_to_boundary = (closest.distance - closest.collision_radius).max(1e3);

                    // Cap so we move at most 50% of distance to boundary per step
                    let safety_factor = 0.5;
                    let max_dt_proximity = dist_to_boundary * safety_factor / rel_vel;

                    // Apply the cap (don't go below min_dt)
                    let capped_dt = ias15.dt.min(max_dt_proximity).max(config.min_dt);
                    if capped_dt < ias15.dt {
                        ias15.dt = capped_dt;
                    }
                }
            }
        }

        // Cap step size to remaining time to prevent overshoot, so physics
        // time exactly matches the clock. The cut-short step may be below
        // min_dt; afterwards the adaptive step size is restored, so one short
        // step doesn't slow the next tick.
        let remaining = duration - elapsed;
        let adaptive_dt = ias15.dt;
        let cut_short = adaptive_dt > remaining;
        if cut_short {
            ias15.dt = remaining;
        }

        // Deflectors acting this step. En-route ones too: thrust is gated by
        // each deflector's thrust window, so it starts exactly at arrival,
        // mid-step if need be.
        let active: Vec<(Entity, &ContinuousDeflector)> = run
            .deflectors
            .iter()
            .filter(|(_, d)| !d.is_finished())
            .map(|(e, d)| (*e, d))
            .collect();

        // Acceleration: gravity plus continuous thrust
        let current_vel = ias15.vel;
        let acc_fn = |pos: DVec2, relative_t: f64| -> DVec2 {
            let gravity_acc = compute_acceleration(pos, sim_t + relative_t, ephemeris);
            if active.is_empty() {
                gravity_acc
            } else {
                gravity_acc
                    + compute_continuous_thrust(
                        entity,
                        pos,
                        current_vel,
                        asteroid_mass,
                        sim_t + relative_t,
                        &active,
                    )
            }
        };

        // Take one IAS15 step
        ias15.step(acc_fn, config);

        // Advance elapsed time (single accumulation from zero)
        let step_taken = ias15.dt_last_done;
        elapsed += step_taken;
        if cut_short {
            ias15.dt = adaptive_dt;
        }

        // Update deflector progress (fuel consumption, accumulated delta-v)
        for (_, deflector) in run.deflectors.iter_mut().filter(|(_, d)| !d.is_finished()) {
            update_deflector_progress(deflector, asteroid_mass, ias15.pos, sim_t, step_taken);
        }

        // Check collision at the correct simulation time (after step), with
        // asteroid and body positions synchronized
        let sim_t_after_step = start_time + elapsed;
        if let Some(body) = ephemeris.check_collision(ias15.pos, sim_t_after_step) {
            let body_vel = ephemeris
                .get_velocity_by_id(body, sim_t_after_step)
                .unwrap_or(DVec2::ZERO);
            return Some(Impact {
                body,
                pos: ias15.pos,
                relative_vel: ias15.vel - body_vel,
                time: sim_t_after_step,
            });
        }

        // Safety: prevent infinite loops if step size is too small
        if step_taken < 1e-10 {
            warn!("IAS15 step size critically small, breaking integration loop");
            break;
        }
    }
    None
}

/// System to clean up integrator states when asteroids are despawned.
pub fn cleanup_integrator_states(
    mut removed: RemovedComponents<Asteroid>,
    mut integrator_states: ResMut<IntegratorStates>,
) {
    for entity in removed.read() {
        integrator_states.remove(entity);
    }
}

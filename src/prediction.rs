//! Trajectory prediction for asteroids.
//!
//! This module provides forward simulation of asteroid trajectories,
//! allowing users to see where an asteroid will go based on its current
//! position and velocity.

use bevy::math::DVec2;
use bevy::prelude::*;
use std::time::Instant;

use crate::asteroid::Asteroid;
use crate::camera::{CameraState, RENDER_SCALE};
use crate::continuous::{ContinuousDeflector, compute_continuous_thrust};
use crate::ephemeris::{CelestialBodyId, Ephemeris, GravitySourcesFull, GravitySourcesWithId};
use crate::input::DragState;
use crate::physics::{
    PredictionConfig, compute_acceleration_from_full_sources, compute_adaptive_dt,
    compute_gravity_full,
};
use crate::render::SelectedBody;
use crate::render::z_layers;
use crate::types::{
    AU_TO_METERS, BodyState, CRASH_DISTANCE, ESCAPE_DISTANCE, InputSystemSet, SelectableBody,
    SimulationTime,
};
use crate::ui::velocity_handle::VelocityDragState;

/// Plugin providing trajectory prediction functionality.
pub struct PredictionPlugin;

impl Plugin for PredictionPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<PredictionSettings>()
            .init_resource::<PredictionState>()
            .init_resource::<TrajectoryCache>()
            .init_resource::<PredictionBudget>()
            .add_systems(
                Update,
                (
                    track_selection_changes,
                    count_prediction_frames,
                    predict_trajectory.run_if(should_run_prediction),
                    draw_trajectory,
                )
                    .chain()
                    // Must run after input systems so we read updated velocity/position
                    .after(InputSystemSet::PositionDrag),
            );
    }
}

/// Configuration for trajectory prediction.
#[derive(Resource)]
pub struct PredictionSettings {
    /// Maximum integration steps per asteroid in one run (on top of the CPU
    /// budget); longer forecasts are continued over later frames.
    pub max_steps: usize,
    /// Maximum simulation time to predict (seconds).
    pub max_time: f64,
    /// How often to recalculate prediction (frames).
    pub update_interval: u32,
    /// Store a point every N steps (trajectory decimation).
    pub point_interval: usize,
}

impl Default for PredictionSettings {
    fn default() -> Self {
        Self {
            max_steps: 200_000,
            max_time: 15.0 * 365.25 * 24.0 * 3600.0, // 15 years in seconds
            update_interval: 10,
            point_interval: 20, // Store every 20th point (reduced density)
        }
    }
}

/// A single point on a predicted trajectory.
#[derive(Clone, Debug)]
pub struct TrajectoryPoint {
    /// Position in meters from barycenter (physics coordinate).
    pub pos: DVec2,
    /// Simulation time in seconds since J2000.
    pub time: f64,
    /// The celestial body whose gravity dominates at this point (None = Sun).
    /// Used for trajectory coloring.
    pub dominant_body: Option<CelestialBodyId>,
}

/// Predicted trajectory path for an asteroid.
#[derive(Component, Default, Clone)]
pub struct TrajectoryPath {
    /// Trajectory points with position, time, and gravitational dominance info.
    pub points: Vec<TrajectoryPoint>,
    /// Whether prediction ended due to collision.
    pub ends_in_collision: bool,
    /// Body that would be hit (if collision predicted).
    pub collision_target: Option<CelestialBodyId>,
    /// Speed relative to that body at impact (m/s).
    pub impact_speed: Option<f64>,
    /// Classified trajectory outcome.
    pub outcome: crate::outcome::TrajectoryOutcome,
}

/// State for prediction system.
///
/// Tracks when predictions need recalculation and allows external
/// systems (like velocity handle) to trigger updates.
#[derive(Resource, Default)]
pub struct PredictionState {
    /// Set when prediction needs recalculation.
    needs_update: bool,
    /// Asteroids whose state or forces changed outside physics: their cached
    /// trajectories can't be extended and must be recomputed.
    changed_asteroids: Vec<Entity>,
    /// Frame counter for periodic updates.
    frame_counter: u32,
    /// Last selected entity (to detect selection changes).
    last_selected: Option<Entity>,
    /// Last simulation time when prediction was calculated.
    last_sim_time: f64,
    /// Some forecast hasn't reached its horizon yet: keep running every frame.
    forecast_incomplete: bool,
}

impl PredictionState {
    /// Simulation time at which predictions were last recalculated.
    pub fn last_update_sim_time(&self) -> f64 {
        self.last_sim_time
    }
}

/// Integrator state that can be continued from where we left off.
#[derive(Clone, Debug)]
struct ContinuationState {
    /// Position at end of last prediction
    pos: DVec2,
    /// Velocity at end of last prediction
    vel: DVec2,
    /// Acceleration at end of last prediction
    acc: DVec2,
    /// Current timestep
    dt: f64,
    /// Simulation time at end of last prediction
    sim_t: f64,
    /// Number of steps taken so far
    steps: usize,
}

/// Per-entity cache entry for trajectory prediction.
#[derive(Clone, Debug, Default)]
struct EntityCacheEntry {
    /// Continuation state for extending trajectory
    continuation: Option<ContinuationState>,
    /// Whether trajectory reached a terminal state (collision or escape)
    is_terminal: bool,
    /// Hash of active deflector configuration (for invalidation)
    deflector_hash: u64,
    /// Simulation time when prediction started (for pruning old points)
    prediction_start_time: f64,
}

/// Cache for incremental trajectory extension for ALL asteroids.
///
/// Instead of recomputing the entire trajectory from scratch on each update,
/// we cache the integrator state for each asteroid and continue from where we left off.
/// This enables efficient computation of very long trajectories (12+ years)
/// while maintaining responsive updates.
#[derive(Resource, Default)]
pub struct TrajectoryCache {
    /// Per-entity cache entries
    entries: std::collections::HashMap<Entity, EntityCacheEntry>,
}

impl TrajectoryCache {
    /// Check if the cache can be used for incremental extension.
    ///
    /// Cache is valid if:
    /// - Entry exists for this entity
    /// - Has continuation state (not terminal)
    /// - Deflector configuration hasn't changed
    #[cfg(test)]
    fn can_extend(&self, entity: Entity, deflector_hash: u64) -> bool {
        if let Some(entry) = self.entries.get(&entity) {
            entry.continuation.is_some()
                && entry.deflector_hash == deflector_hash
                && !entry.is_terminal
        } else {
            false
        }
    }

    /// Invalidate the cache for a specific entity.
    fn invalidate_entity(&mut self, entity: Entity) {
        self.entries.remove(&entity);
    }

    /// Invalidate the entire cache (all entities).
    #[allow(dead_code)]
    fn invalidate(&mut self) {
        self.entries.clear();
    }

    /// Clean up entries for entities that no longer exist.
    fn cleanup_stale_entries(&mut self, valid_entities: &[Entity]) {
        self.entries
            .retain(|entity, _| valid_entities.contains(entity));
    }

    /// Store the continuation state for later extension.
    fn store_continuation(
        &mut self,
        entity: Entity,
        continuation: ContinuationState,
        deflector_hash: u64,
        start_time: f64,
    ) {
        let entry = self.entries.entry(entity).or_default();
        entry.continuation = Some(continuation);
        entry.deflector_hash = deflector_hash;
        entry.prediction_start_time = start_time;
        entry.is_terminal = false;
    }

    /// Record that an entity's forecast ended (collision or escape): it is
    /// kept as is until the asteroid or its deflectors change.
    fn store_terminal(&mut self, entity: Entity, deflector_hash: u64) {
        let entry = self.entries.entry(entity).or_default();
        entry.is_terminal = true;
        entry.continuation = None;
        entry.deflector_hash = deflector_hash;
    }
}

/// CPU budget management for prediction computation.
///
/// Automatically adapts the number of integration steps per frame based on
/// measured performance. This ensures prediction doesn't cause frame drops
/// on slower hardware while taking full advantage of faster hardware.
#[derive(Resource)]
pub struct PredictionBudget {
    /// Target time budget per prediction update (microseconds).
    /// Default: 5000μs (5ms) = 10% of 60 FPS frame budget.
    pub target_micros: f64,

    /// Exponentially weighted moving average of per-step cost (microseconds).
    /// Updated after each prediction run.
    step_cost_ewma: f64,

    /// EWMA smoothing factor (0..1). Higher = more responsive to recent measurements.
    ewma_alpha: f64,

    /// Computed step budget for next prediction.
    pub steps_budget: usize,

    /// Minimum steps per extension (to make progress even on slow hardware).
    min_steps: usize,

    /// Maximum steps per extension (to bound worst-case latency).
    max_steps: usize,
}

impl Default for PredictionBudget {
    fn default() -> Self {
        Self {
            target_micros: 5000.0, // 5ms = 10% of 60 FPS frame
            step_cost_ewma: 1.0,   // Initial estimate: 1μs per step (will be calibrated)
            ewma_alpha: 0.2,       // Moderate smoothing
            steps_budget: 5000,    // Initial budget
            min_steps: 1000,       // Always make at least this much progress
            max_steps: 20000,      // Cap to prevent long freezes
        }
    }
}

impl PredictionBudget {
    /// Update step cost estimate based on measured performance.
    pub fn update_cost(&mut self, steps_taken: usize, elapsed_micros: f64) {
        if steps_taken > 0 {
            let measured_cost = elapsed_micros / steps_taken as f64;
            self.step_cost_ewma =
                self.ewma_alpha * measured_cost + (1.0 - self.ewma_alpha) * self.step_cost_ewma;

            // Recompute budget based on updated cost estimate
            self.steps_budget = self.compute_budget();
        }
    }

    /// Compute optimal step budget based on target time and cost estimate.
    fn compute_budget(&self) -> usize {
        let optimal = (self.target_micros / self.step_cost_ewma) as usize;
        optimal.clamp(self.min_steps, self.max_steps)
    }

    /// Get the current step budget for extension.
    pub fn get_extension_budget(&self) -> usize {
        self.steps_budget
    }
}

/// Compute a simple hash of deflector configuration for cache invalidation.
fn compute_deflector_hash(deflectors: &[ContinuousDeflector]) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();

    for d in deflectors {
        // Hash relevant fields that affect trajectory
        d.target.hash(&mut hasher);
        d.launch_time.to_bits().hash(&mut hasher);
        std::mem::discriminant(&d.state).hash(&mut hasher);
        std::mem::discriminant(&d.payload).hash(&mut hasher);
    }

    hasher.finish()
}

/// Track selection and time changes to trigger prediction recalculation.
fn track_selection_changes(
    selected: Res<SelectedBody>,
    _sim_time: Res<SimulationTime>,
    mut state: ResMut<PredictionState>,
) {
    let current_entity = match selected.body {
        Some(SelectableBody::Asteroid(entity)) => Some(entity),
        _ => None,
    };

    // Check for selection change
    if current_entity != state.last_selected {
        state.needs_update = true;
        state.last_selected = current_entity;
    }

    // Note: We intentionally do NOT trigger prediction updates based on elapsed
    // simulation time. Frame-based updates (every update_interval frames) are
    // sufficient. Time-based triggers caused once-per-day stutters because the
    // prediction is expensive (up to 50k integration steps).
    //
    // The trajectory visualization doesn't need to be perfectly synchronized with
    // simulation time - the frame-based update interval handles that smoothly.
}

/// Advance the frame counter behind periodic prediction updates.
///
/// Runs every frame, before `should_run_prediction`: counting inside the
/// gated system itself meant the counter stopped once it reset, so periodic
/// updates never resumed.
fn count_prediction_frames(mut state: ResMut<PredictionState>) {
    state.frame_counter = state.frame_counter.saturating_add(1);
}

/// Run condition: should we run prediction this frame?
fn should_run_prediction(state: Res<PredictionState>, settings: Res<PredictionSettings>) -> bool {
    state.needs_update
        || state.forecast_incomplete
        || state.frame_counter >= settings.update_interval
}

/// Find the celestial body whose gravity dominates at a given position.
///
/// Compares gravitational acceleration magnitudes (GM/r²) from all bodies.
/// Returns None if the Sun dominates (the default case), or Some(body_id)
/// if a planet or moon's gravity is stronger at that point.
fn find_dominant_body(pos: DVec2, time: f64, ephemeris: &Ephemeris) -> Option<CelestialBodyId> {
    find_dominant_body_from_sources(pos, &ephemeris.get_gravity_sources_with_id(time))
}

/// Find dominant body from pre-fetched gravity sources with IDs.
///
/// More efficient when sources have already been fetched for other calculations.
#[inline]
fn find_dominant_body_from_sources(
    pos: DVec2,
    sources: &GravitySourcesWithId,
) -> Option<CelestialBodyId> {
    let mut max_acc = 0.0_f64;
    let mut dominant = CelestialBodyId::Sun;

    for &(id, body_pos, gm) in sources {
        let delta = body_pos - pos;
        let r_sq = delta.length_squared();

        // Avoid division by zero
        if r_sq < 1.0 {
            return Some(id); // Inside body = that body dominates
        }

        // Gravitational acceleration magnitude: GM/r²
        let acc_mag = gm / r_sq;

        if acc_mag > max_acc {
            max_acc = acc_mag;
            dominant = id;
        }
    }

    // Return None if Sun dominates, Some(id) otherwise
    if dominant == CelestialBodyId::Sun {
        None
    } else {
        Some(dominant)
    }
}

/// Compute trajectory prediction for ALL asteroids.
///
/// Uses Velocity Verlet with an adaptive step (see `PredictionConfig`): far
/// cheaper than the live IAS15 integration and close enough to it for the
/// forecast to tell a hit from a miss.
///
/// Each run spends a CPU budget ([`PredictionBudget`]) and keeps the
/// integrator state in [`TrajectoryCache`]; the next run continues from there
/// until the forecast reaches `max_time` ahead or ends (collision, escape).
/// Until then the outcome stays `InProgress`, and runs happen every frame.
#[allow(clippy::too_many_arguments)]
fn predict_trajectory(
    mut asteroids: Query<(Entity, &BodyState, &mut TrajectoryPath), With<Asteroid>>,
    deflectors: Query<(Entity, &ContinuousDeflector)>,
    ephemeris: Res<Ephemeris>,
    sim_time: Res<SimulationTime>,
    settings: Res<PredictionSettings>,
    mut state: ResMut<PredictionState>,
    mut cache: ResMut<TrajectoryCache>,
    mut budget: ResMut<PredictionBudget>,
    velocity_drag: Res<VelocityDragState>,
    position_drag: Res<DragState>,
    camera: Res<CameraState>,
) {
    // Only the asteroid being dragged has to be recomputed every frame.
    let drag_target = velocity_drag
        .target
        .filter(|_| velocity_drag.dragging)
        .or(position_drag.dragging);

    for entity in std::mem::take(&mut state.changed_asteroids) {
        cache.invalidate_entity(entity);
    }

    let all_entities: Vec<Entity> = asteroids.iter().map(|(e, _, _)| e).collect();
    cache.cleanup_stale_entries(&all_entities);

    state.needs_update = false;
    state.frame_counter = 0;
    state.last_sim_time = sim_time.current;
    state.forecast_incomplete = false;
    if all_entities.is_empty() {
        return;
    }

    let per_asteroid_budget = (budget.get_extension_budget() / all_entities.len())
        .max(500)
        .min(settings.max_steps);
    // Store every 2nd step (~3000 points per orbit), fewer when zoomed out.
    let point_interval = (2.0 * (camera.zoom as f64).sqrt()).clamp(2.0, 8.0) as usize;
    let end_t = sim_time.current + settings.max_time;

    for (entity, body_state, mut trajectory) in asteroids.iter_mut() {
        let is_dragging = drag_target == Some(entity);
        if is_dragging {
            cache.invalidate_entity(entity);
        }

        let deflector_snapshot: Vec<ContinuousDeflector> = deflectors
            .iter()
            .filter(|(_, d)| d.target == entity)
            .map(|(_, d)| d.clone())
            .collect();
        let deflector_hash = compute_deflector_hash(&deflector_snapshot);

        let cached = cache
            .entries
            .get(&entity)
            .filter(|e| e.deflector_hash == deflector_hash)
            .cloned();

        // A forecast that already ended (collision, escape) stays valid.
        if cached.as_ref().is_some_and(|e| e.is_terminal) {
            prune_old_points(&mut trajectory, sim_time.current);
            continue;
        }

        let mut forecast = match cached.and_then(|e| e.continuation) {
            Some(continuation) => {
                prune_old_points(&mut trajectory, sim_time.current);
                continuation
            }
            None => {
                trajectory.points.clear();
                trajectory.ends_in_collision = false;
                trajectory.collision_target = None;
                trajectory.impact_speed = None;
                trajectory.points.push(TrajectoryPoint {
                    pos: body_state.pos,
                    time: sim_time.current,
                    dominant_body: find_dominant_body(body_state.pos, sim_time.current, &ephemeris),
                });
                let thrust = thrust_fn(entity, body_state.mass, &deflector_snapshot);
                ContinuationState::start(
                    body_state.pos,
                    body_state.vel,
                    sim_time.current,
                    &ephemeris,
                    if is_dragging {
                        PredictionConfig::for_dragging().initial_dt
                    } else {
                        PredictionConfig::default().initial_dt
                    },
                    &thrust,
                )
            }
        };

        let config = if is_dragging {
            PredictionConfig::for_dragging()
        } else {
            PredictionConfig::default()
        };
        let thrust = thrust_fn(entity, body_state.mass, &deflector_snapshot);

        let steps_before = forecast.steps;
        let started = Instant::now();
        let end = integrate_forecast(
            &mut forecast,
            &ephemeris,
            &config,
            end_t,
            per_asteroid_budget,
            point_interval,
            &thrust,
            &mut trajectory.points,
        );
        budget.update_cost(
            forecast.steps - steps_before,
            started.elapsed().as_micros() as f64,
        );

        let complete = match end {
            ForecastEnd::Running => {
                if is_dragging {
                    cache.invalidate_entity(entity);
                } else {
                    cache.store_continuation(
                        entity,
                        forecast.clone(),
                        deflector_hash,
                        sim_time.current,
                    );
                }
                forecast.sim_t >= end_t
            }
            ForecastEnd::Collision {
                body,
                relative_speed,
            } => {
                trajectory.ends_in_collision = true;
                trajectory.collision_target = Some(body);
                trajectory.impact_speed = Some(relative_speed);
                if !is_dragging {
                    cache.store_terminal(entity, deflector_hash);
                }
                true
            }
            ForecastEnd::EscapeOrCrash => {
                if !is_dragging {
                    cache.store_terminal(entity, deflector_hash);
                }
                true
            }
        };
        if !complete && !is_dragging {
            state.forecast_incomplete = true;
        }

        let collision = trajectory.collision_target.and_then(|body| {
            let time = trajectory.points.last()?.time;
            Some((body, time, trajectory.impact_speed.unwrap_or(0.0)))
        });
        trajectory.outcome =
            crate::outcome::detect_outcome(body_state.pos, body_state.vel, collision, complete);
    }
}

/// Prune trajectory points that are in the past (before current simulation time).
fn prune_old_points(trajectory: &mut TrajectoryPath, current_time: f64) {
    // Keep some buffer (1 day) to avoid visual popping
    let cutoff = current_time - 86400.0;

    // Find first point that's after cutoff (none: every point is stale)
    let keep_from = trajectory
        .points
        .iter()
        .position(|p| p.time > cutoff)
        .unwrap_or(trajectory.points.len());

    if keep_from > 0 {
        trajectory.points.drain(0..keep_from);
    }
}

/// How a forecast run ended.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ForecastEnd {
    /// Hit the step or time limit; the forecast can be continued.
    Running,
    /// Hit a body, at `relative_speed` (m/s) relative to it.
    Collision {
        body: CelestialBodyId,
        relative_speed: f64,
    },
    /// Left the Solar System or fell into the Sun.
    EscapeOrCrash,
}

/// Upper bound on an asteroid's speed relative to a planet, on top of its own
/// heliocentric speed (Mercury's orbital speed is ~48 km/s).
const MAX_BODY_SPEED: f64 = 50_000.0;

/// Longest step that cannot jump over any body's collision sphere.
fn proximity_dt_cap(pos: DVec2, speed: f64, sources: &GravitySourcesFull) -> f64 {
    let closing_speed = speed + MAX_BODY_SPEED;
    sources
        .iter()
        .filter(|s| s.collision_radius > 0.0 && s.id != CelestialBodyId::Sun)
        .map(|s| ((s.pos - pos).length() - s.collision_radius).max(1e3) * 0.5 / closing_speed)
        .fold(f64::INFINITY, f64::min)
}

/// Continuous-thrust acceleration from `deflectors` on the asteroid `target`.
fn thrust_fn(
    target: Entity,
    mass: f64,
    deflectors: &[ContinuousDeflector],
) -> impl Fn(DVec2, DVec2, f64) -> DVec2 + '_ {
    move |pos, vel, t| {
        if deflectors.is_empty() {
            return DVec2::ZERO;
        }
        let refs: Vec<(Entity, &ContinuousDeflector)> = deflectors
            .iter()
            .map(|d| (Entity::PLACEHOLDER, d))
            .collect();
        compute_continuous_thrust(target, pos, vel, mass, t, &refs)
    }
}

impl ContinuationState {
    /// Integrator state at the start of a forecast.
    fn start(
        pos: DVec2,
        vel: DVec2,
        time: f64,
        ephemeris: &Ephemeris,
        initial_dt: f64,
        thrust: &dyn Fn(DVec2, DVec2, f64) -> DVec2,
    ) -> Self {
        let sources = ephemeris.get_gravity_sources_full(time);
        let acc = compute_acceleration_from_full_sources(pos, &sources) + thrust(pos, vel, time);
        let dt = initial_dt.min(proximity_dt_cap(pos, vel.length(), &sources));
        Self {
            pos,
            vel,
            acc,
            dt,
            sim_t: time,
            steps: 0,
        }
    }
}

/// Advance a forecast by at most `step_limit` Velocity Verlet steps, stopping
/// at `end_t` or a terminal event. Stores every `point_interval`-th step, and
/// the final point of a collision, in `points`.
#[allow(clippy::too_many_arguments)]
fn integrate_forecast(
    state: &mut ContinuationState,
    ephemeris: &Ephemeris,
    config: &PredictionConfig,
    end_t: f64,
    step_limit: usize,
    point_interval: usize,
    thrust: &dyn Fn(DVec2, DVec2, f64) -> DVec2,
    points: &mut Vec<TrajectoryPoint>,
) -> ForecastEnd {
    let point_interval = point_interval.max(1);
    for _ in 0..step_limit {
        if state.sim_t >= end_t {
            break;
        }
        let dt = state.dt;
        let pos = state.pos + state.vel * dt + state.acc * (0.5 * dt * dt);
        let time = state.sim_t + dt;

        let sources = ephemeris.get_gravity_sources_full(time);
        let gravity = compute_gravity_full(pos, &sources);
        let vel_approx = state.vel + state.acc * dt;
        let acc = gravity.acceleration + thrust(pos, vel_approx, time);
        let vel = state.vel + (state.acc + acc) * (0.5 * dt);

        let next_dt = compute_adaptive_dt(
            state.acc,
            acc,
            dt,
            config.min_dt,
            config.max_dt,
            config.epsilon,
        );
        state.dt = next_dt
            .min(proximity_dt_cap(pos, vel.length(), &sources))
            .max(config.min_dt);
        state.pos = pos;
        state.vel = vel;
        state.acc = acc;
        state.sim_t = time;
        state.steps += 1;

        if let Some(body) = gravity.collision {
            points.push(TrajectoryPoint {
                pos,
                time,
                dominant_body: Some(body),
            });
            let body_vel = ephemeris
                .get_velocity_by_id(body, time)
                .unwrap_or(DVec2::ZERO);
            return ForecastEnd::Collision {
                body,
                relative_speed: (vel - body_vel).length(),
            };
        }

        if state.steps.is_multiple_of(point_interval) {
            points.push(TrajectoryPoint {
                pos,
                time,
                dominant_body: gravity.dominant_body,
            });
        }

        if pos.length() > ESCAPE_DISTANCE || pos.length() < CRASH_DISTANCE {
            return ForecastEnd::EscapeOrCrash;
        }
    }
    ForecastEnd::Running
}

/// Forecast an asteroid's path with no deflectors, as the app does.
///
/// Runs to `duration` seconds after `start_time` or the first collision or
/// escape. Returns the stored points and how the forecast ended. For tests
/// and analysis tools.
pub fn forecast_path(
    pos: DVec2,
    vel: DVec2,
    start_time: f64,
    duration: f64,
    ephemeris: &Ephemeris,
) -> (Vec<TrajectoryPoint>, ForecastEnd) {
    let config = PredictionConfig::default();
    let no_thrust = |_: DVec2, _: DVec2, _: f64| DVec2::ZERO;
    let mut state = ContinuationState::start(
        pos,
        vel,
        start_time,
        ephemeris,
        config.initial_dt,
        &no_thrust,
    );
    let mut points = vec![TrajectoryPoint {
        pos,
        time: start_time,
        dominant_body: None,
    }];
    let end = integrate_forecast(
        &mut state,
        ephemeris,
        &config,
        start_time + duration,
        usize::MAX,
        1,
        &no_thrust,
        &mut points,
    );
    (points, end)
}

/// Draw trajectory using Bevy gizmos.
///
/// Renders trajectories for ALL asteroids at true physics positions.
/// Selected asteroid gets brighter, more prominent trajectory lines.
/// Non-selected asteroids get dimmer but still visible trajectories.
fn draw_trajectory(
    trajectories: Query<(Entity, &TrajectoryPath), With<Asteroid>>,
    selected: Res<SelectedBody>,
    mut gizmos: Gizmos,
) {
    // Determine which asteroid is selected (if any)
    let selected_entity = match selected.body {
        Some(SelectableBody::Asteroid(e)) => Some(e),
        _ => None,
    };

    // Draw trajectories for ALL asteroids
    for (entity, trajectory) in trajectories.iter() {
        // Need at least 2 points to draw lines
        if trajectory.points.len() < 2 {
            continue;
        }

        let is_selected = selected_entity == Some(entity);
        let total_points = trajectory.points.len();
        let mut prev_render_pos: Option<Vec3> = None;

        // For escape trajectories, calculate starting position for distance-based fade
        let is_escape = matches!(
            trajectory.outcome,
            crate::outcome::TrajectoryOutcome::Escape { .. }
        );
        let start_pos = if is_escape && !trajectory.points.is_empty() {
            Some(trajectory.points[0].pos)
        } else {
            None
        };

        // Max fade distance: 30 AU for escape trajectories
        const MAX_FADE_DISTANCE: f64 = 30.0 * AU_TO_METERS;

        for (i, point) in trajectory.points.iter().enumerate() {
            // Render at true physics position (no distortion)
            let render_pos = Vec3::new(
                (point.pos.x * RENDER_SCALE) as f32,
                (point.pos.y * RENDER_SCALE) as f32,
                z_layers::TRAJECTORY,
            );

            // Draw line segment from previous point
            if let Some(prev) = prev_render_pos {
                let t_normalized = i as f32 / total_points as f32;
                let mut color = trajectory_color(
                    t_normalized,
                    trajectory.ends_in_collision,
                    point.dominant_body,
                    is_selected,
                );

                // Apply additional distance-based fade for escape trajectories
                if let Some(start) = start_pos {
                    let distance = (point.pos - start).length();
                    let distance_fade = 1.0 - (distance / MAX_FADE_DISTANCE).min(1.0);
                    // Square the fade for more dramatic effect at large distances
                    let distance_alpha = (distance_fade * distance_fade) as f32;

                    // Multiply existing alpha by distance-based fade
                    let current_alpha = color.alpha();
                    color = color.with_alpha(current_alpha * distance_alpha.max(0.05));
                }

                gizmos.line(prev, render_pos, color);
            }

            prev_render_pos = Some(render_pos);
        }
    }
}

/// Get the characteristic color for a celestial body.
fn body_color(body_id: CelestialBodyId) -> (f32, f32, f32) {
    match body_id {
        CelestialBodyId::Sun => (0.0, 0.85, 1.0), // Cyan (default trajectory color)
        CelestialBodyId::Mercury => (0.7, 0.7, 0.7), // Gray
        CelestialBodyId::Venus => (1.0, 0.9, 0.6), // Yellow
        CelestialBodyId::Earth => (0.3, 0.5, 1.0), // Blue
        CelestialBodyId::Mars => (1.0, 0.4, 0.3), // Red
        CelestialBodyId::Jupiter => (1.0, 0.7, 0.3), // Orange
        CelestialBodyId::Saturn => (0.9, 0.8, 0.5), // Gold
        CelestialBodyId::Uranus => (0.5, 0.9, 0.8), // Cyan-green
        CelestialBodyId::Neptune => (0.3, 0.4, 1.0), // Deep blue
        // Moons inherit parent color (simplified)
        CelestialBodyId::Moon => (0.3, 0.5, 1.0), // Blue (like Earth)
        CelestialBodyId::Phobos | CelestialBodyId::Deimos => (1.0, 0.4, 0.3), // Red (like Mars)
        CelestialBodyId::Io
        | CelestialBodyId::Europa
        | CelestialBodyId::Ganymede
        | CelestialBodyId::Callisto => (1.0, 0.7, 0.3), // Orange (like Jupiter)
        CelestialBodyId::Titan | CelestialBodyId::Enceladus => (0.9, 0.8, 0.5), // Gold (like Saturn)
    }
}

/// Calculate color for trajectory segment based on position along path and dominant body.
/// Non-selected asteroids get dimmer trajectories to avoid visual clutter.
fn trajectory_color(
    t_normalized: f32,
    ends_in_collision: bool,
    dominant_body: Option<CelestialBodyId>,
    is_selected: bool,
) -> Color {
    // Base alpha fades from 1.0 to 0.2 along trajectory
    let base_alpha = 1.0 - t_normalized * 0.8;

    // Non-selected asteroids get reduced opacity (but still visible)
    let alpha = if is_selected {
        base_alpha
    } else {
        base_alpha * 0.4 // 40% opacity for non-selected
    };

    if ends_in_collision {
        // Collision trajectory: red throughout, intensifying near collision
        // Start orange-red, transition to bright red near collision
        let intensity = 0.6 + t_normalized * 0.4; // 0.6 → 1.0
        let green = 0.3 * (1.0 - t_normalized); // 0.3 → 0.0
        Color::srgba(
            intensity,
            green,
            0.1,
            alpha.max(if is_selected { 0.5 } else { 0.2 }),
        )
    } else if let Some(body_id) = dominant_body {
        // Color based on dominant body
        let (r, g, b) = body_color(body_id);
        Color::srgba(r, g, b, alpha)
    } else {
        // Sun-dominated: cyan/teal (default)
        Color::srgba(0.0, 0.85, 1.0, alpha)
    }
}

/// Refresh predictions on the next frame.
///
/// Cached trajectories are kept and extended. If an asteroid itself changed,
/// use [`mark_asteroid_changed`] instead.
pub fn mark_prediction_dirty(state: &mut PredictionState) {
    state.needs_update = true;
}

/// Recompute one asteroid's prediction from scratch on the next frame.
///
/// Call this whenever its position, velocity or mass, or the forces on it,
/// change outside the physics step: drags, impacts, deflector state changes,
/// edits. Its cached trajectory was integrated from the old state and can't
/// simply be extended.
pub fn mark_asteroid_changed(state: &mut PredictionState, entity: Entity) {
    state.needs_update = true;
    if !state.changed_asteroids.contains(&entity) {
        state.changed_asteroids.push(entity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path_with_times(times: &[f64]) -> TrajectoryPath {
        TrajectoryPath {
            points: times
                .iter()
                .map(|&time| TrajectoryPoint { pos: DVec2::ZERO, time, dominant_body: None })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn pruning_drops_points_more_than_a_day_old() {
        let day = 86_400.0;
        let mut path = path_with_times(&[0.0, 5.0 * day, 9.5 * day, 12.0 * day]);
        prune_old_points(&mut path, 10.0 * day);
        let times: Vec<f64> = path.points.iter().map(|p| p.time).collect();
        assert_eq!(times, vec![9.5 * day, 12.0 * day]);
    }

    /// Regression: when every point was stale, nothing matched the cutoff
    /// and `unwrap_or(0)` kept them all.
    #[test]
    fn pruning_drops_everything_when_all_points_are_stale() {
        let day = 86_400.0;
        let mut path = path_with_times(&[0.0, 1.0 * day, 2.0 * day]);
        prune_old_points(&mut path, 100.0 * day);
        assert!(path.points.is_empty(), "kept {} stale points", path.points.len());
    }

    #[test]
    fn test_trajectory_color_fades_with_distance() {
        // Sun-dominated (None) trajectory (selected=true for full opacity)
        let start_color = trajectory_color(0.0, false, None, true);
        let end_color = trajectory_color(1.0, false, None, true);

        // Start should be more opaque (higher alpha)
        // Both are cyan colors
        let Color::Srgba(start) = start_color else {
            panic!("Expected Srgba color");
        };
        let Color::Srgba(end) = end_color else {
            panic!("Expected Srgba color");
        };

        assert!(
            start.alpha > end.alpha,
            "Color should fade along trajectory"
        );
        assert!(start.alpha > 0.9, "Start should be nearly opaque");
        assert!(end.alpha < 0.3, "End should be mostly transparent");
    }

    #[test]
    fn test_trajectory_color_red_at_collision() {
        let near_collision = trajectory_color(0.95, true, None, true);
        let normal = trajectory_color(0.95, false, None, true);

        let Color::Srgba(collision_color) = near_collision else {
            panic!("Expected Srgba color");
        };
        let Color::Srgba(normal_color) = normal else {
            panic!("Expected Srgba color");
        };

        // Collision should be red (high R, low G/B)
        assert!(collision_color.red > 0.8, "Collision should be red");
        assert!(
            collision_color.green < 0.5,
            "Collision should have low green"
        );

        // Normal should be cyan (low R, high G/B)
        assert!(normal_color.red < 0.2, "Normal should have low red");
        assert!(normal_color.blue > 0.8, "Normal should be cyan");
    }

    #[test]
    fn test_trajectory_color_by_dominant_body() {
        // Jupiter-dominated segment should be orange
        let jupiter_color = trajectory_color(0.5, false, Some(CelestialBodyId::Jupiter), true);
        let Color::Srgba(color) = jupiter_color else {
            panic!("Expected Srgba color");
        };

        // Orange: high R, medium G, low B
        assert!(color.red > 0.8, "Jupiter should be orange (high red)");
        assert!(
            color.green > 0.5 && color.green < 0.9,
            "Jupiter should be orange (medium green)"
        );
        assert!(color.blue < 0.5, "Jupiter should be orange (low blue)");

        // Earth-dominated segment should be blue
        let earth_color = trajectory_color(0.5, false, Some(CelestialBodyId::Earth), true);
        let Color::Srgba(e_color) = earth_color else {
            panic!("Expected Srgba color");
        };

        assert!(e_color.blue > 0.8, "Earth should be blue");
        assert!(e_color.red < 0.5, "Earth should have low red");
    }

    #[test]
    fn test_prediction_settings_defaults() {
        let settings = PredictionSettings::default();

        assert_eq!(settings.max_steps, 200_000);
        // 15 years in seconds ≈ 4.73e8
        assert!((settings.max_time - 15.0 * 365.25 * 24.0 * 3600.0).abs() < 1.0);
        assert!(settings.update_interval > 0);
        assert_eq!(settings.point_interval, 20);
    }

    #[test]
    fn test_trajectory_cache_empty_cannot_extend() {
        let cache = TrajectoryCache::default();
        let entity = Entity::from_bits(1);
        // Empty cache cannot extend
        assert!(!cache.can_extend(entity, 0));
    }

    #[test]
    fn test_trajectory_cache_store_and_check() {
        let mut cache = TrajectoryCache::default();
        let entity = Entity::from_bits(1);
        let deflector_hash = 12345u64;

        // Store continuation
        let continuation = ContinuationState {
            pos: DVec2::new(1e11, 0.0),
            vel: DVec2::new(0.0, 3e4),
            acc: DVec2::new(-0.006, 0.0),
            dt: 3600.0,
            sim_t: 0.0,
            steps: 1000,
        };

        cache.store_continuation(entity, continuation.clone(), deflector_hash, 0.0);

        // Can extend with same hash
        assert!(cache.can_extend(entity, deflector_hash));

        // Cannot extend with different hash
        assert!(!cache.can_extend(entity, deflector_hash + 1));

        // Other entity cannot extend
        assert!(!cache.can_extend(Entity::from_bits(2), deflector_hash));
    }

    #[test]
    fn test_trajectory_cache_invalidate_entity() {
        let mut cache = TrajectoryCache::default();
        let entity = Entity::from_bits(1);

        let continuation = ContinuationState {
            pos: DVec2::new(1e11, 0.0),
            vel: DVec2::new(0.0, 3e4),
            acc: DVec2::ZERO,
            dt: 3600.0,
            sim_t: 0.0,
            steps: 100,
        };

        cache.store_continuation(entity, continuation, 0, 0.0);
        assert!(cache.can_extend(entity, 0));

        cache.invalidate_entity(entity);
        assert!(!cache.can_extend(entity, 0));
    }

    #[test]
    fn test_trajectory_cache_store_terminal() {
        let mut cache = TrajectoryCache::default();
        let entity = Entity::from_bits(1);

        let continuation = ContinuationState {
            pos: DVec2::new(1e11, 0.0),
            vel: DVec2::new(0.0, 3e4),
            acc: DVec2::ZERO,
            dt: 3600.0,
            sim_t: 0.0,
            steps: 100,
        };

        cache.store_continuation(entity, continuation, 0, 0.0);
        assert!(cache.can_extend(entity, 0));

        cache.store_terminal(entity, 0);
        // Terminal entries cannot be extended
        assert!(!cache.can_extend(entity, 0));
    }

    #[test]
    fn test_trajectory_cache_cleanup_stale() {
        let mut cache = TrajectoryCache::default();

        let e1 = Entity::from_bits(1);
        let e2 = Entity::from_bits(2);
        let e3 = Entity::from_bits(3);

        let cont = ContinuationState {
            pos: DVec2::ZERO,
            vel: DVec2::ZERO,
            acc: DVec2::ZERO,
            dt: 1.0,
            sim_t: 0.0,
            steps: 0,
        };

        cache.store_continuation(e1, cont.clone(), 0, 0.0);
        cache.store_continuation(e2, cont.clone(), 0, 0.0);
        cache.store_continuation(e3, cont.clone(), 0, 0.0);

        // Cleanup - only e1 and e2 are valid
        cache.cleanup_stale_entries(&[e1, e2]);

        assert!(cache.can_extend(e1, 0));
        assert!(cache.can_extend(e2, 0));
        assert!(!cache.can_extend(e3, 0)); // Was cleaned up
    }

    #[test]
    fn test_prediction_budget_defaults() {
        let budget = PredictionBudget::default();

        assert!(budget.target_micros > 0.0);
        assert!(budget.steps_budget > 0);
        assert!(budget.min_steps > 0);
        assert!(budget.max_steps > budget.min_steps);
        assert!(budget.ewma_alpha > 0.0 && budget.ewma_alpha < 1.0);
    }

    #[test]
    fn test_prediction_budget_ewma_update() {
        let mut budget = PredictionBudget::default();
        let initial_cost = budget.step_cost_ewma;

        // Simulate measured performance - 2000 steps in 4000 microseconds = 2μs/step
        budget.update_cost(2000, 4000.0);

        // EWMA should have moved towards the measured cost
        // New = alpha * measured + (1-alpha) * old
        // With alpha=0.2, measured=2.0, old=1.0:
        // New = 0.2 * 2.0 + 0.8 * 1.0 = 1.2
        let expected = budget.ewma_alpha * 2.0 + (1.0 - budget.ewma_alpha) * initial_cost;
        assert!((budget.step_cost_ewma - expected).abs() < 0.001);
    }

    #[test]
    fn test_prediction_budget_get_extension_budget() {
        let budget = PredictionBudget::default();
        let ext_budget = budget.get_extension_budget();

        // Extension budget should be within bounds
        assert!(ext_budget >= budget.min_steps);
        assert!(ext_budget <= budget.max_steps);
    }

    #[test]
    fn test_body_color_returns_rgb() {
        let bodies = [
            CelestialBodyId::Sun,
            CelestialBodyId::Earth,
            CelestialBodyId::Mars,
            CelestialBodyId::Jupiter,
        ];

        for body in bodies {
            let (r, g, b) = body_color(body);
            // All components should be in [0, 1]
            assert!((0.0..=1.0).contains(&r), "Red out of range for {:?}", body);
            assert!((0.0..=1.0).contains(&g), "Green out of range for {:?}", body);
            assert!((0.0..=1.0).contains(&b), "Blue out of range for {:?}", body);
        }
    }

    #[test]
    fn test_trajectory_color_non_selected_dimmer() {
        let selected = trajectory_color(0.5, false, None, true);
        let non_selected = trajectory_color(0.5, false, None, false);

        let Color::Srgba(sel) = selected else {
            panic!("Expected Srgba");
        };
        let Color::Srgba(non_sel) = non_selected else {
            panic!("Expected Srgba");
        };

        // Non-selected should have lower alpha
        assert!(
            non_sel.alpha < sel.alpha,
            "Non-selected trajectory should be dimmer"
        );
    }
}

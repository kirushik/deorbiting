//! Continuous deflection methods for asteroid deflection.
//!
//! Unlike instant deflection (kinetic impactor, nuclear), continuous methods
//! apply small forces over extended periods. This requires integration into
//! the physics loop rather than one-time delta-v application.
//!
//! # Methods
//!
//! - **Ion Beam Shepherd**: Direct momentum transfer from ion exhaust
//! - **Laser Ablation**: Thrust from vaporized surface material
//! - **Solar Sail**: Radiation pressure on a sail attached to the asteroid

pub mod payload;
pub mod thrust;

use bevy::math::DVec2;
use bevy::prelude::*;

pub use payload::ContinuousPayload;
pub use thrust::ThrustDirection;

use crate::asteroid::Asteroid;
use crate::ephemeris::{CelestialBodyId, Ephemeris};
use crate::interceptor::{TRANSFER_ARC_POINTS, generate_transfer_arc, predict_asteroid_at_time};
use crate::lambert::solve_lambert_auto;
use crate::physics::IntegratorStates;
use crate::prediction::{PredictionState, mark_asteroid_changed};
use crate::types::{AU_TO_METERS, BodyState, GM_SUN, SimulationTime};

use self::thrust::{
    compute_thrust_direction, ion_beam_acceleration, ion_fuel_consumption_rate,
    laser_ablation_acceleration, solar_sail_acceleration,
};

/// State of a continuous deflection mission.
#[derive(Clone, Debug, PartialEq)]
pub enum ContinuousDeflectorState {
    /// Spacecraft is traveling to the asteroid.
    EnRoute {
        /// Arrival time in J2000 seconds.
        arrival_time: f64,
    },
    /// Spacecraft is actively deflecting the asteroid.
    Operating {
        /// Time when operation started (J2000 seconds).
        started_at: f64,
        /// Fuel consumed so far (kg) - only for ion beam.
        fuel_consumed: f64,
        /// Delta-v accumulated so far (m/s).
        accumulated_delta_v: f64,
    },
    /// Mission ended due to fuel depletion.
    FuelDepleted {
        /// Time when fuel ran out.
        ended_at: f64,
        /// Total delta-v delivered.
        total_delta_v: f64,
    },
    /// Mission completed (duration-based methods).
    Complete {
        /// Time when mission ended.
        ended_at: f64,
        /// Total delta-v delivered.
        total_delta_v: f64,
    },
    /// Mission was cancelled.
    Cancelled,
}

impl Default for ContinuousDeflectorState {
    fn default() -> Self {
        ContinuousDeflectorState::EnRoute { arrival_time: 0.0 }
    }
}

/// Component for a continuous deflection spacecraft.
#[derive(Component, Clone, Debug)]
pub struct ContinuousDeflector {
    /// Target asteroid entity.
    pub target: Entity,
    /// Deflection payload configuration.
    pub payload: ContinuousPayload,
    /// Launch time (J2000 seconds).
    pub launch_time: f64,
    /// Launch position (Earth position at launch).
    pub launch_position: DVec2,
    /// Predicted arrival position (asteroid position at arrival time).
    pub arrival_position: DVec2,
    /// Transfer orbit arc points for curved trajectory visualization.
    /// If empty, falls back to linear interpolation.
    pub transfer_arc: Vec<DVec2>,
    /// Departure velocity from Lambert solution (for display).
    pub departure_velocity: DVec2,
    /// Current mission state.
    pub state: ContinuousDeflectorState,
}

impl ContinuousDeflector {
    /// Check if this deflector is currently applying thrust.
    pub fn is_operating(&self) -> bool {
        matches!(self.state, ContinuousDeflectorState::Operating { .. })
    }

    /// Whether this deflector pushes its asteroid at simulation time `t`,
    /// assuming the mission runs as planned: from arrival until its fuel or
    /// mission time runs out. Predictions integrate into the future with a
    /// snapshot of the deflector, so they can't rely on its current state.
    pub fn pushes_at(&self, t: f64) -> bool {
        self.thrust_window()
            .is_some_and(|(start, end)| t >= start && t < end)
    }

    /// The planned thrust window `[start, end)` in simulation seconds: from
    /// arrival for the payload's operating duration. `None` once finished.
    pub fn thrust_window(&self) -> Option<(f64, f64)> {
        let start = match self.state {
            ContinuousDeflectorState::EnRoute { arrival_time } => arrival_time,
            ContinuousDeflectorState::Operating { started_at, .. } => started_at,
            _ => return None,
        };
        Some((start, start + self.payload.operating_duration()))
    }

    /// Check if this deflector's mission is complete (for any reason).
    pub fn is_finished(&self) -> bool {
        matches!(
            self.state,
            ContinuousDeflectorState::FuelDepleted { .. }
                | ContinuousDeflectorState::Complete { .. }
                | ContinuousDeflectorState::Cancelled
        )
    }

    /// Get accumulated delta-v if operating or finished.
    pub fn accumulated_delta_v(&self) -> f64 {
        match &self.state {
            ContinuousDeflectorState::Operating {
                accumulated_delta_v,
                ..
            } => *accumulated_delta_v,
            ContinuousDeflectorState::FuelDepleted { total_delta_v, .. } => *total_delta_v,
            ContinuousDeflectorState::Complete { total_delta_v, .. } => *total_delta_v,
            _ => 0.0,
        }
    }

    /// Get remaining fuel fraction (0.0 - 1.0) for fuel-based methods.
    pub fn fuel_fraction(&self) -> Option<f64> {
        if let ContinuousDeflectorState::Operating { fuel_consumed, .. } = &self.state
            && let Some(initial) = self.payload.initial_fuel()
            && initial > 0.0
        {
            return Some(1.0 - (fuel_consumed / initial).min(1.0));
        }
        None
    }
}

/// Registry for tracking all continuous deflectors.
#[derive(Resource, Default)]
pub struct ContinuousDeflectorRegistry {
    /// Total number of continuous deflectors launched.
    pub total_launched: u32,
}

/// Event to launch a new continuous deflector.
#[derive(Message)]
pub struct LaunchContinuousDeflectorEvent {
    /// Target asteroid entity.
    pub target: Entity,
    /// Payload configuration.
    pub payload: ContinuousPayload,
    /// Flight time in seconds (time to reach asteroid).
    pub flight_time: f64,
}

/// Plugin for continuous deflection systems.
pub struct ContinuousPlugin;

impl Plugin for ContinuousPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ContinuousDeflectorRegistry>()
            .init_resource::<Messages<LaunchContinuousDeflectorEvent>>()
            .add_systems(Update, handle_launch_event)
            .add_systems(
                Update,
                update_continuous_deflectors.after(handle_launch_event),
            );
    }
}

/// Handle launch events to spawn new continuous deflectors.
///
/// Uses Lambert solver to compute realistic transfer orbit from Earth to
/// the predicted asteroid position at arrival time.
fn handle_launch_event(
    mut commands: Commands,
    mut events: MessageReader<LaunchContinuousDeflectorEvent>,
    mut registry: ResMut<ContinuousDeflectorRegistry>,
    sim_time: Res<SimulationTime>,
    ephemeris: Res<Ephemeris>,
    asteroids: Query<&BodyState, With<Asteroid>>,
) {
    for event in events.read() {
        // Verify target exists
        let Ok(asteroid_state) = asteroids.get(event.target) else {
            warn!("Continuous deflector launch failed: target asteroid not found");
            continue;
        };

        // Get Earth position for launch point
        let earth_pos = ephemeris
            .get_position_by_id(CelestialBodyId::Earth, sim_time.current)
            .unwrap_or(DVec2::new(AU_TO_METERS, 0.0));

        let flight_time = event.flight_time;
        let arrival_time = sim_time.current + flight_time;

        // Predict asteroid position at arrival time
        let (arrival_position, _arrival_vel) =
            predict_asteroid_at_time(asteroid_state, sim_time.current, arrival_time, &ephemeris);

        // For instant deployment (flight_time = 0), skip Lambert calculation
        let (transfer_arc, departure_velocity) = if flight_time > 0.0 {
            // Try to solve Lambert's problem for transfer orbit
            let earth_vel = ephemeris
                .get_velocity_by_id(CelestialBodyId::Earth, sim_time.current)
                .unwrap_or(DVec2::ZERO);
            match solve_lambert_auto(earth_pos, arrival_position, flight_time, GM_SUN, earth_vel) {
                Some(solution) => {
                    // Generate arc points for visualization
                    let arc = generate_transfer_arc(
                        earth_pos,
                        solution.v1,
                        flight_time,
                        TRANSFER_ARC_POINTS,
                    );
                    (arc, solution.v1)
                }
                None => {
                    // Fallback: no curved arc, just linear interpolation
                    warn!(
                        "Lambert solver did not converge for continuous deflector, using linear trajectory"
                    );
                    (Vec::new(), DVec2::ZERO)
                }
            }
        } else {
            // Instant deployment - no transit
            (Vec::new(), DVec2::ZERO)
        };

        // Spawn the deflector entity
        commands.spawn(ContinuousDeflector {
            target: event.target,
            payload: event.payload.clone(),
            launch_time: sim_time.current,
            launch_position: earth_pos,
            arrival_position,
            transfer_arc,
            departure_velocity,
            state: ContinuousDeflectorState::EnRoute { arrival_time },
        });

        registry.total_launched += 1;

        if flight_time > 0.0 {
            info!(
                "Launched {} continuous deflector, arrival in {:.1} days",
                event.payload.name(),
                flight_time / 86400.0
            );
        } else {
            info!(
                "Deployed {} (instant effect from Earth-based platform)",
                event.payload.name()
            );
        }
    }
}

/// Update continuous deflectors - state transitions and fuel consumption.
#[allow(clippy::too_many_arguments)]
fn update_continuous_deflectors(
    mut commands: Commands,
    mut deflectors: Query<(Entity, &mut ContinuousDeflector)>,
    asteroids: Query<&BodyState, With<Asteroid>>,
    mut integrator_states: ResMut<IntegratorStates>,
    mut prediction_state: ResMut<PredictionState>,
    sim_time: Res<SimulationTime>,
) {
    let current_time = sim_time.current;

    for (entity, mut deflector) in deflectors.iter_mut() {
        // A mission whose target is gone (destroyed, split, deleted) ends,
        // whether it is still in transit or already operating.
        if !deflector.is_finished() && asteroids.get(deflector.target).is_err() {
            deflector.state = ContinuousDeflectorState::Cancelled;
            commands.entity(entity).despawn();
            continue;
        }

        match &deflector.state {
            ContinuousDeflectorState::EnRoute { arrival_time } => {
                if current_time >= *arrival_time {
                    // Transition to operating. The mission clock starts at
                    // arrival, not now: predictions use the same timeline.
                    // (Physics usually makes this transition first, mid-step.)
                    let started_at = *arrival_time;
                    deflector.state = ContinuousDeflectorState::Operating {
                        started_at,
                        fuel_consumed: 0.0,
                        accumulated_delta_v: 0.0,
                    };

                    // Reset integrator for new forces
                    integrator_states.remove(deflector.target);
                    mark_asteroid_changed(&mut prediction_state, deflector.target);

                    info!(
                        "{} deflector arrived and began operating",
                        deflector.payload.name()
                    );
                }
            }
            ContinuousDeflectorState::Operating {
                started_at,
                accumulated_delta_v,
                ..
            } => {
                let started_at = *started_at;
                let accumulated_delta_v = *accumulated_delta_v;

                // The mission ends when its fuel or time runs out: for an ion
                // beam, fuel burns at a constant rate, so both are a fixed
                // time after the start (the thrust window physics and
                // predictions use).
                let ended_at = started_at + deflector.payload.operating_duration();
                let should_complete = current_time >= ended_at;

                if should_complete {
                    let new_state =
                        if matches!(deflector.payload, ContinuousPayload::IonBeam { .. }) {
                            ContinuousDeflectorState::FuelDepleted {
                                ended_at,
                                total_delta_v: accumulated_delta_v,
                            }
                        } else {
                            ContinuousDeflectorState::Complete {
                                ended_at,
                                total_delta_v: accumulated_delta_v,
                            }
                        };

                    deflector.state = new_state;

                    // Reset integrator since forces changed
                    integrator_states.remove(deflector.target);
                    mark_asteroid_changed(&mut prediction_state, deflector.target);

                    info!(
                        "{} deflector mission complete. Total Δv: {:.4} mm/s",
                        deflector.payload.name(),
                        accumulated_delta_v * 1000.0
                    );
                }
            }
            ContinuousDeflectorState::FuelDepleted { .. }
            | ContinuousDeflectorState::Complete { .. }
            | ContinuousDeflectorState::Cancelled => {
                // Finished deflectors stay around for UI display, can be cleaned up later
            }
        }
    }
}

/// Compute the total continuous thrust acceleration for an asteroid.
///
/// This function aggregates thrust from all active continuous deflectors
/// targeting the given asteroid.
///
/// # Arguments
/// * `target_entity` - The asteroid entity
/// * `asteroid_pos` - Current asteroid position (m)
/// * `asteroid_vel` - Current asteroid velocity (m/s)
/// * `asteroid_mass` - Asteroid mass (kg)
/// * `sim_time` - Current simulation time
/// * `deflectors` - Query for all continuous deflectors
///
/// # Returns
/// Acceleration vector in m/s² from all active deflectors
pub fn compute_continuous_thrust(
    target_entity: Entity,
    asteroid_pos: DVec2,
    asteroid_vel: DVec2,
    asteroid_mass: f64,
    sim_time: f64,
    deflectors: &[(Entity, &ContinuousDeflector)],
) -> DVec2 {
    let mut total_acc = DVec2::ZERO;

    for (_deflector_entity, deflector) in deflectors.iter() {
        // Only consider deflectors targeting this asteroid
        if deflector.target != target_entity {
            continue;
        }

        // Only deflectors on station, with fuel or mission time left, push
        if !deflector.pushes_at(sim_time) {
            continue;
        }

        // Compute acceleration magnitude based on payload type
        let acc_magnitude = match &deflector.payload {
            ContinuousPayload::IonBeam { thrust_n, .. } => {
                ion_beam_acceleration(*thrust_n, asteroid_mass)
            }
            ContinuousPayload::LaserAblation {
                power_kw,
                efficiency,
                ..
            } => {
                // Calculate solar distance in AU for efficiency calculation
                let solar_distance_au = asteroid_pos.length() / AU_TO_METERS;
                laser_ablation_acceleration(power_kw * efficiency, solar_distance_au, asteroid_mass)
            }
            ContinuousPayload::SolarSail {
                sail_area_m2,
                reflectivity,
                ..
            } => {
                let solar_distance_au = asteroid_pos.length() / AU_TO_METERS;
                solar_sail_acceleration(
                    sail_area_m2 * reflectivity,
                    solar_distance_au,
                    asteroid_mass,
                )
            }
        };

        // Compute thrust direction
        let direction =
            compute_thrust_direction(asteroid_vel, asteroid_pos, deflector.payload.direction());

        // Add to total acceleration
        total_acc += direction * acc_magnitude;
    }

    total_acc
}

/// Update fuel consumption and accumulated delta-v for active deflectors.
///
/// This should be called after each physics step to track mission progress.
pub fn update_deflector_progress(
    deflector: &mut ContinuousDeflector,
    asteroid_mass: f64,
    asteroid_pos: DVec2,
    step_start: f64,
    step: f64,
) {
    // Count only the part of the step inside the thrust window, so a step
    // crossing arrival or the end of the mission is accounted exactly.
    let Some((start, end)) = deflector.thrust_window() else {
        return;
    };
    let dt = (step_start + step).min(end) - step_start.max(start);
    if dt <= 0.0 {
        return;
    }
    if let ContinuousDeflectorState::EnRoute { arrival_time } = deflector.state {
        deflector.state = ContinuousDeflectorState::Operating {
            started_at: arrival_time,
            fuel_consumed: 0.0,
            accumulated_delta_v: 0.0,
        };
        info!("{} deflector arrived and began operating", deflector.payload.name());
    }
    if let ContinuousDeflectorState::Operating {
        fuel_consumed,
        accumulated_delta_v,
        ..
    } = &mut deflector.state
    {
        let acc_magnitude = match &deflector.payload {
            ContinuousPayload::IonBeam {
                thrust_n,
                specific_impulse,
                ..
            } => {
                // Update fuel consumption
                let mdot = ion_fuel_consumption_rate(*thrust_n, *specific_impulse);
                *fuel_consumed += mdot * dt;

                ion_beam_acceleration(*thrust_n, asteroid_mass)
            }
            ContinuousPayload::LaserAblation {
                power_kw,
                efficiency,
                ..
            } => {
                let solar_distance_au = asteroid_pos.length() / AU_TO_METERS;
                laser_ablation_acceleration(power_kw * efficiency, solar_distance_au, asteroid_mass)
            }
            ContinuousPayload::SolarSail {
                sail_area_m2,
                reflectivity,
                ..
            } => {
                let solar_distance_au = asteroid_pos.length() / AU_TO_METERS;
                solar_sail_acceleration(
                    sail_area_m2 * reflectivity,
                    solar_distance_au,
                    asteroid_mass,
                )
            }
        };

        // Update accumulated delta-v
        *accumulated_delta_v += acc_magnitude * dt;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: f64 = 86_400.0;

    fn deflector(payload: ContinuousPayload, state: ContinuousDeflectorState) -> ContinuousDeflector {
        ContinuousDeflector {
            target: Entity::PLACEHOLDER,
            payload,
            launch_time: 0.0,
            launch_position: DVec2::ZERO,
            arrival_position: DVec2::ZERO,
            transfer_arc: Vec::new(),
            departure_velocity: DVec2::ZERO,
            state,
        }
    }

    fn operating_since(t: f64) -> ContinuousDeflectorState {
        ContinuousDeflectorState::Operating {
            started_at: t,
            fuel_consumed: 0.0,
            accumulated_delta_v: 0.0,
        }
    }

    /// Thrust on an asteroid 1 AU out, at time `t`, as predictions see it.
    fn thrust_at(d: &ContinuousDeflector, t: f64) -> f64 {
        let pos = DVec2::new(AU_TO_METERS, 0.0);
        let vel = DVec2::new(0.0, 30_000.0);
        compute_continuous_thrust(Entity::PLACEHOLDER, pos, vel, 1e10, t, &[(Entity::PLACEHOLDER, d)])
            .length()
    }

    /// Regression: predictions applied an operating deflector's thrust for
    /// the whole prediction span, ignoring its mission duration.
    #[test]
    fn duration_missions_stop_pushing_when_they_end() {
        for payload in [
            ContinuousPayload::laser_ablation_default(),
            ContinuousPayload::solar_sail_default(),
        ] {
            let d = deflector(payload, operating_since(0.0));
            let end = d.payload.operating_duration();
            assert!(end.is_finite() && end > 0.0);
            assert!(thrust_at(&d, 0.5 * end) > 0.0, "{} should push mid-mission", d.payload.name());
            assert_eq!(thrust_at(&d, end + DAY), 0.0, "{} should stop after its mission", d.payload.name());
        }
    }

    /// Regression: as above, for an ion beam running out of fuel.
    #[test]
    fn ion_beam_stops_pushing_when_fuel_runs_out() {
        let d = deflector(ContinuousPayload::ion_beam_default(), operating_since(10.0 * DAY));
        let ContinuousPayload::IonBeam { thrust_n, fuel_mass_kg, specific_impulse, .. } = d.payload
        else {
            unreachable!()
        };
        let burn = fuel_mass_kg / ion_fuel_consumption_rate(thrust_n, specific_impulse);
        assert!(thrust_at(&d, 10.0 * DAY + 0.5 * burn) > 0.0);
        assert_eq!(thrust_at(&d, 10.0 * DAY + burn + DAY), 0.0);
    }

    /// Regression: predictions ignored deflectors still en route, so the
    /// forecast never showed the push they would give once they arrived.
    #[test]
    fn en_route_deflectors_push_from_arrival() {
        let arrival = 100.0 * DAY;
        let d = deflector(
            ContinuousPayload::laser_ablation_default(),
            ContinuousDeflectorState::EnRoute { arrival_time: arrival },
        );
        assert_eq!(thrust_at(&d, arrival - DAY), 0.0);
        assert!(thrust_at(&d, arrival + DAY) > 0.0);
        assert_eq!(thrust_at(&d, arrival + d.payload.operating_duration() + DAY), 0.0);
    }

    fn fuel_and_dv(d: &ContinuousDeflector) -> (f64, f64) {
        match d.state {
            ContinuousDeflectorState::Operating { fuel_consumed, accumulated_delta_v, .. } => {
                (fuel_consumed, accumulated_delta_v)
            }
            ref other => panic!("expected Operating, got {other:?}"),
        }
    }

    fn ion_burn_rate(d: &ContinuousDeflector) -> f64 {
        let ContinuousPayload::IonBeam { thrust_n, specific_impulse, .. } = d.payload else {
            unreachable!()
        };
        ion_fuel_consumption_rate(thrust_n, specific_impulse)
    }

    /// Regression: a physics step that crossed the end of the mission counted
    /// fuel and delivered delta-v for the whole step.
    #[test]
    fn progress_counts_only_the_part_of_a_step_inside_the_mission() {
        let mut d = deflector(ContinuousPayload::ion_beam_default(), operating_since(0.0));
        let end = d.payload.operating_duration();
        let pos = DVec2::new(AU_TO_METERS, 0.0);
        update_deflector_progress(&mut d, 1e10, pos, end - 10.0 * DAY, 20.0 * DAY);
        let (fuel, dv) = fuel_and_dv(&d);
        let expected = ion_burn_rate(&d) * 10.0 * DAY;
        assert!((fuel / expected - 1.0).abs() < 1e-9, "fuel {fuel} vs {expected}");
        let expected_dv = ion_beam_acceleration(50_000.0, 1e10) * 10.0 * DAY;
        assert!((dv / expected_dv - 1.0).abs() < 1e-9, "dv {dv} vs {expected_dv}");

        // A step wholly after the end counts nothing.
        update_deflector_progress(&mut d, 1e10, pos, end + DAY, DAY);
        assert_eq!(fuel_and_dv(&d), (fuel, dv));
    }

    /// Regression: live physics ignored a deflector until the frame after it
    /// arrived and started its mission clock then, up to a physics tick late
    /// (15 days at 1000x), while predictions start it exactly at arrival.
    #[test]
    fn mission_starts_at_arrival_inside_a_step() {
        let arrival = 100.0 * DAY;
        let mut d = deflector(
            ContinuousPayload::ion_beam_default(),
            ContinuousDeflectorState::EnRoute { arrival_time: arrival },
        );
        let pos = DVec2::new(AU_TO_METERS, 0.0);
        update_deflector_progress(&mut d, 1e10, pos, arrival - 5.0 * DAY, 15.0 * DAY);
        let ContinuousDeflectorState::Operating { started_at, fuel_consumed, .. } = d.state else {
            panic!("should be operating after a step past arrival, got {:?}", d.state);
        };
        assert_eq!(started_at, arrival);
        let expected = ion_burn_rate(&d) * 10.0 * DAY;
        assert!((fuel_consumed / expected - 1.0).abs() < 1e-9);
    }

    /// Steps outside the window count nothing, in either state.
    #[test]
    fn progress_outside_the_window_changes_nothing() {
        let mut d = deflector(ContinuousPayload::ion_beam_default(), operating_since(10.0 * DAY));
        let pos = DVec2::new(AU_TO_METERS, 0.0);
        update_deflector_progress(&mut d, 1e10, pos, 5.0 * DAY, DAY);
        assert_eq!(fuel_and_dv(&d), (0.0, 0.0));
    }

    #[test]
    fn empty_ion_beam_has_no_operating_time() {
        let mut payload = ContinuousPayload::ion_beam_default();
        if let ContinuousPayload::IonBeam { fuel_mass_kg, .. } = &mut payload {
            *fuel_mass_kg = 0.0;
        }
        assert_eq!(payload.operating_duration(), 0.0);
        if let ContinuousPayload::IonBeam { thrust_n, .. } = &mut payload {
            *thrust_n = 0.0; // zero burn rate too
        }
        assert_eq!(payload.operating_duration(), 0.0);
    }

    /// A misconfigured ion beam (no thrust, or no valid specific impulse)
    /// burns no fuel; it must not become a free, never-ending push.
    #[test]
    fn ion_beam_without_a_burn_rate_has_no_operating_time() {
        for (thrust, isp) in [(0.0, 3500.0), (50_000.0, 0.0), (50_000.0, -1.0)] {
            let mut payload = ContinuousPayload::ion_beam_default();
            if let ContinuousPayload::IonBeam { thrust_n, specific_impulse, .. } = &mut payload {
                *thrust_n = thrust;
                *specific_impulse = isp;
            }
            assert_eq!(payload.operating_duration(), 0.0, "thrust {thrust}, Isp {isp}");
        }
    }

    #[test]
    fn progress_before_arrival_changes_nothing() {
        let state = ContinuousDeflectorState::EnRoute { arrival_time: 100.0 * DAY };
        let mut d = deflector(ContinuousPayload::ion_beam_default(), state);
        update_deflector_progress(&mut d, 1e10, DVec2::new(AU_TO_METERS, 0.0), 0.0, DAY);
        assert!(matches!(d.state, ContinuousDeflectorState::EnRoute { .. }));
    }

    #[test]
    fn finished_deflectors_never_push() {
        let done = ContinuousDeflectorState::Complete { ended_at: 0.0, total_delta_v: 0.0 };
        let d = deflector(ContinuousPayload::laser_ablation_default(), done);
        assert_eq!(thrust_at(&d, DAY), 0.0);
        let d = deflector(ContinuousPayload::laser_ablation_default(), ContinuousDeflectorState::Cancelled);
        assert_eq!(thrust_at(&d, DAY), 0.0);
    }

    #[test]
    fn test_deflector_state_default() {
        let state = ContinuousDeflectorState::default();
        assert!(matches!(state, ContinuousDeflectorState::EnRoute { .. }));
    }

    #[test]
    fn test_deflector_is_operating() {
        let mut deflector = ContinuousDeflector {
            target: Entity::PLACEHOLDER,
            payload: ContinuousPayload::ion_beam_default(),
            launch_time: 0.0,
            launch_position: DVec2::ZERO,
            arrival_position: DVec2::ZERO,
            transfer_arc: Vec::new(),
            departure_velocity: DVec2::ZERO,
            state: ContinuousDeflectorState::EnRoute {
                arrival_time: 100.0,
            },
        };

        assert!(!deflector.is_operating());

        deflector.state = ContinuousDeflectorState::Operating {
            started_at: 100.0,
            fuel_consumed: 0.0,
            accumulated_delta_v: 0.0,
        };

        assert!(deflector.is_operating());
    }

    #[test]
    fn test_deflector_is_finished() {
        let mut deflector = ContinuousDeflector {
            target: Entity::PLACEHOLDER,
            payload: ContinuousPayload::ion_beam_default(),
            launch_time: 0.0,
            launch_position: DVec2::ZERO,
            arrival_position: DVec2::ZERO,
            transfer_arc: Vec::new(),
            departure_velocity: DVec2::ZERO,
            state: ContinuousDeflectorState::Operating {
                started_at: 100.0,
                fuel_consumed: 0.0,
                accumulated_delta_v: 0.0,
            },
        };

        assert!(!deflector.is_finished());

        deflector.state = ContinuousDeflectorState::FuelDepleted {
            ended_at: 200.0,
            total_delta_v: 0.001,
        };

        assert!(deflector.is_finished());
    }

    #[test]
    fn test_fuel_fraction() {
        let deflector = ContinuousDeflector {
            target: Entity::PLACEHOLDER,
            payload: ContinuousPayload::IonBeam {
                thrust_n: 0.1,
                fuel_mass_kg: 100.0,
                specific_impulse: 3000.0,
                hover_distance_m: 200.0,
                direction: ThrustDirection::Retrograde,
            },
            launch_time: 0.0,
            launch_position: DVec2::ZERO,
            arrival_position: DVec2::ZERO,
            transfer_arc: Vec::new(),
            departure_velocity: DVec2::ZERO,
            state: ContinuousDeflectorState::Operating {
                started_at: 100.0,
                fuel_consumed: 25.0, // 25% consumed
                accumulated_delta_v: 0.0,
            },
        };

        let fraction = deflector.fuel_fraction().unwrap();
        assert!((fraction - 0.75).abs() < 1e-10);
    }

    #[test]
    fn test_compute_continuous_thrust_single() {
        let deflector = ContinuousDeflector {
            target: Entity::PLACEHOLDER,
            payload: ContinuousPayload::IonBeam {
                thrust_n: 0.1, // 100 mN
                fuel_mass_kg: 100.0,
                specific_impulse: 3000.0,
                hover_distance_m: 200.0,
                direction: ThrustDirection::Retrograde,
            },
            launch_time: 0.0,
            launch_position: DVec2::ZERO,
            arrival_position: DVec2::ZERO,
            transfer_arc: Vec::new(),
            departure_velocity: DVec2::ZERO,
            state: ContinuousDeflectorState::Operating {
                started_at: 100.0,
                fuel_consumed: 0.0,
                accumulated_delta_v: 0.0,
            },
        };

        let target = Entity::PLACEHOLDER;
        let pos = DVec2::new(AU_TO_METERS, 0.0);
        let vel = DVec2::new(0.0, 30000.0); // ~30 km/s circular velocity
        let mass = 1e10; // 10 billion kg

        let deflectors: Vec<(Entity, &ContinuousDeflector)> =
            vec![(Entity::PLACEHOLDER, &deflector)];
        let acc = compute_continuous_thrust(target, pos, vel, mass, 100.0, &deflectors);

        // Acceleration should be opposite to velocity (retrograde)
        assert!(acc.x.abs() < 1e-20);
        assert!(acc.y < 0.0); // Pointing opposite to velocity

        // Check magnitude: F/m = 0.1 / 1e10 = 1e-11 m/s²
        assert!((acc.length() - 1e-11).abs() < 1e-20);
    }

    #[test]
    fn test_compute_continuous_thrust_non_operating() {
        let deflector = ContinuousDeflector {
            target: Entity::PLACEHOLDER,
            payload: ContinuousPayload::ion_beam_default(),
            launch_time: 0.0,
            launch_position: DVec2::ZERO,
            arrival_position: DVec2::ZERO,
            transfer_arc: Vec::new(),
            departure_velocity: DVec2::ZERO,
            state: ContinuousDeflectorState::EnRoute {
                arrival_time: 100.0,
            },
        };

        let target = Entity::PLACEHOLDER;
        let pos = DVec2::new(AU_TO_METERS, 0.0);
        let vel = DVec2::new(0.0, 30000.0);
        let mass = 1e10;

        let deflectors: Vec<(Entity, &ContinuousDeflector)> =
            vec![(Entity::PLACEHOLDER, &deflector)];
        let acc = compute_continuous_thrust(target, pos, vel, mass, 0.0, &deflectors);

        // Non-operating deflector should not contribute thrust
        assert_eq!(acc, DVec2::ZERO);
    }
}

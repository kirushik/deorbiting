# Physics Specification

## 1. The Integrator

> **Status:** the code uses **Velocity Verlet** (2nd order, symplectic) with an
> adaptive timestep (`src/physics/integrator.rs`). IAS15, described below, is
> the planned upgrade; the integrator types keep their `IAS15State` /
> `IAS15Config` names in anticipation. Everything in this section about
> Gauss-Radau, 15th order and machine precision describes that target, not
> the current code.

The target is **IAS15** (Integrator with Adaptive Step-size, 15th order), a Gauss-Radau quadrature-based integrator designed for gravitational dynamics.

### Why IAS15?
 - **Adaptive timestep** with automatic error control - no manual tuning needed
 - **15th-order accuracy** (vs 2nd-order Velocity Verlet or 4th-order RK4)
 - **Machine-precision energy conservation** over 10⁹ orbits
 - **Handles close encounters** and high-eccentricity orbits gracefully
 - **Battle-tested**: Used in the REBOUND N-body library for astronomy research

### Reference
Rein & Spiegel (2015) - *"IAS15: A fast, adaptive, high-order integrator for gravitational dynamics, accurate to machine precision over a billion orbits"*
arXiv:1409.4779

### Algorithm Overview
IAS15 uses a 15th-order implicit integrator based on Gauss-Radau quadrature with adaptive step-size control. The key insight is using the difference between predictor and corrector steps to estimate local truncation error.

```rust
// Conceptual structure (actual implementation is more involved)
struct IAS15State {
    pos: DVec2,
    vel: DVec2,
    acc: DVec2,
    // Gauss-Radau coefficients for 7 substeps
    g: [DVec2; 7],
    b: [DVec2; 7],
    // Adaptive timestep
    dt: f64,
    dt_last_done: f64,
}

impl IAS15State {
    fn step(&mut self, acceleration_fn: impl Fn(DVec2, f64) -> DVec2) {
        // 1. Predict positions at 7 Gauss-Radau nodes
        // 2. Compute accelerations at each node
        // 3. Update g coefficients via iteration until convergence
        // 4. Compute b coefficients from g
        // 5. Advance position and velocity
        // 6. Estimate error and adapt timestep
    }
}
```

### Implementation Strategy
Consider porting from REBOUND (C, BSD license) or implementing from the paper. Key components:
 - Gauss-Radau spacing constants (h values)
 - Coefficient matrices for predictor-corrector
 - Adaptive timestep based on error estimate

## 2. Time System

### Simulation Time
 - **Base rate:** 1 simulation-day = 1 real-second at 1x speed
 - **Time scales:** 1x, 10x, 100x, 1000x
 - At 1x: One Earth year passes in ~6 real minutes
 - At 1000x: One Earth year passes in ~0.36 real seconds

### Physics Execution
 - Physics runs in Bevy's `FixedUpdate` schedule
 - The integrator adapts its timestep (1 minute to 1 day) to the orbital dynamics
 - Several integrator steps may run per tick at high time acceleration; the last
   one is cut short to the time left, so the asteroid never runs ahead of the clock

### Time State
```rust
#[derive(Resource)]
struct SimulationTime {
    current: f64,        // Seconds since J2000 epoch
    scale: f64,          // Time multiplier (1.0, 10.0, 100.0, 1000.0)
    paused: bool,
}
```

## 3. Gravity Model

Newtonian point-mass gravity:

$$F = G \frac{m_1 m_2}{r^2}$$

### Constants
 - **G (Gravitational Constant):** 6.67430 × 10⁻¹¹ m³·kg⁻¹·s⁻²
 - Use real physical constants - camera zoom handles visual scale

### Acceleration Calculation
```rust
// Sources carry GM (m³/s²), pre-computed once, so G does not appear here.
fn compute_acceleration(
    pos: DVec2,
    time: f64,
    ephemeris: &Ephemeris
) -> DVec2 {
    let mut acc = DVec2::ZERO;

    for (body_pos, gm) in ephemeris.get_gravity_sources(time) {
        let delta = body_pos - pos;
        let r_squared = delta.length_squared();
        let r = r_squared.sqrt();

        if r > 1.0 {  // Avoid singularity at zero distance
            let magnitude = gm / r_squared;
            acc += delta.normalize() * magnitude;
        }
        // Indirect term: the frame's origin, the Sun, is itself pulled by
        // each planet, so subtract the Sun's acceleration.
        acc -= body_pos * (gm / body_pos.length().powi(3));
    }

    acc
}
```

### Heliocentric frame: the indirect term
Positions are heliocentric (the ephemeris tables are Sun-centred), and that
frame is not inertial: the Sun accelerates toward every planet. An asteroid's
acceleration in it is the direct pull of each body **minus the Sun's
acceleration**, `GM_p · r_p / |r_p|³` per planet (the Sun's own term is zero at
the origin). Jupiter's indirect term is as large as its direct pull at 1 AU;
leaving it out drifts asteroids 0.1–3 million km over 1–5 years.

The Sun's GM is `GM_SUN` (1.32712440018e20 m³/s², IAU), and `SUN_MASS` is
derived from it, so the gravity model agrees with everything that uses
`GM_SUN` directly (Lambert transfers, orbital elements, scenario set-up).

### Gravity Sources

The simulation uses **9 gravity sources**: Sun + 8 planets.

**Moons are decorative only** - they do not contribute to gravity calculations.
This simplifies physics while keeping the simulation educationally accurate
(moon gravity is negligible for solar system-scale orbital mechanics).

### Optimization Notes
 - Fixed-size array of 9 sources (no heap allocation)
 - Pre-computed GM values (computed once at startup)
 - Batched ephemeris sampling for better cache locality
 - Sun dominates (~99.86% of solar system mass)

## 4. The Prediction Loop

When the user adjusts the velocity handle, we must predict the future trajectory.

### Method
Run Velocity Verlet on a **cloned state** to compute future positions without affecting the live simulation. Prediction takes its own adaptive steps (`PredictionConfig`): the step is set so the acceleration changes by about `epsilon` (1e-3, ~6000 steps per orbit) per step, between 1 minute and 4 days, and never jumps more than half the way to any planet's collision sphere. Over 15 years it stays within ~5,000 km of a fine reference integration, as does live physics (see `tests/forecast_accuracy.rs`). Each update runs it for a per-frame step budget (and at most `max_steps`), continuing from a cached end state toward a horizon `max_time` (15 years) ahead of the clock; until it gets there, updates run every frame and the outcome stays `InProgress`, since a collision could still be found further on. A collision or escape ends it, and the ended forecast is kept until the asteroid or its deflectors change. Drags, impacts and other edits to an asteroid discard its cache; only the asteroid being dragged is recomputed while dragging, with coarser steps (`epsilon` 1e-2). The impact speed is relative to the body hit.

### Critical Requirement
Inside the prediction loop, you **cannot** use current planet positions. You must query `Ephemeris::get_position(body, t_future)` because planets move while the asteroid travels.

### Parameters
```rust
#[derive(Resource)]
pub struct PredictionSettings {
    pub max_steps: usize,       // Steps in a from-scratch prediction (default: 200,000)
    pub max_time: f64,          // Prediction horizon in seconds (default: 15 years)
    pub update_interval: u32,   // Frames between updates when not dragging (default: 10)
    pub point_interval: usize,  // Currently unused: point density follows the zoom level
}
```

### Prediction Behavior
 - **Always visible:** Prediction line shown during play, not just when paused
 - **Real-time updates:** When dragging velocity handle, update every frame
 - **Periodic updates:** When not interacting, update every N frames
 - **Horizon:** Predict until max_time reached, or collision detected, or stable orbit identified

### Algorithm
Simplified sketch of a from-scratch prediction (the real code in
`src/prediction.rs` also adapts the step, adds continuous thrust, records the
dominant body per point and caches its end state for extension):
```rust
fn predict_trajectory(
    initial_state: &BodyState,
    start_time: f64,
    ephemeris: &Ephemeris,
    settings: &PredictionSettings,
) -> TrajectoryPath {
    let mut state = IntegratorState::from_body_state(initial_state);
    let mut points = Vec::with_capacity(settings.max_steps);
    let mut t = start_time;

    for _ in 0..settings.max_steps {
        points.push((state.pos, t));

        // Check for collision
        if ephemeris.check_collision(state.pos, t) {
            break;
        }

        // Check time horizon
        if t - start_time > settings.max_time {
            break;
        }

        // Advance one Velocity Verlet step
        state.step(|pos, time| compute_acceleration(pos, time, ephemeris));
        t += state.dt_last_done;
    }

    TrajectoryPath { points }
}
```

## 5. Collision Detection & Close Approach Handling

### The Challenge

At orbital velocities (30-60 km/s), an asteroid can move 200,000+ km in a single hour.
Earth's physical radius is only 6,371 km. With naive fixed timesteps, asteroids
frequently "skip over" planets without detection.

### Solution: Multi-Layer Approach

We use three complementary techniques, informed by research on adaptive N-body
integrators ([Pham & Rein 2024](https://arxiv.org/abs/2401.02849),
[REBOUND documentation](https://rebound.readthedocs.io/en/latest/integrators/)):

#### 1. Danger Zone (Collision Multiplier)

Instead of using physical radii, we detect collision when an asteroid enters
a "danger zone" - a sphere of influence around each body:

```rust
const COLLISION_MULTIPLIER: f64 = 50.0;  // For planets
const SUN_MULTIPLIER: f64 = 2.0;         // Sun is already huge

// Earth: 6,371 km × 50 = 318,550 km danger zone
// Sun: 696,340 km × 2 = 1,392,680 km danger zone
```

**Rationale**: For a planetary defense simulator, any asteroid passing within
320,000 km of Earth would require intervention. This makes gameplay achievable
while representing realistic threat thresholds.

**Moons have no collision detection** - asteroids pass through them. Moons
are decorative only, simplifying the physics model.

#### 2. Proximity-Based Timestep Adaptation

When approaching a celestial body's danger zone, we cap the timestep to ensure
we don't skip over the collision boundary. The cap only activates within
3× the collision radius to avoid unnecessary slowdown in open space:

```rust
// Only activate proximity cap when close to danger zone
if closest.distance < closest.collision_radius * 3.0 {
    let dist_to_boundary = (closest.distance - closest.collision_radius).max(1e3);
    let safety_factor = 0.5;  // Move at most 50% of distance to boundary per step
    let max_dt_proximity = dist_to_boundary * safety_factor / relative_velocity;
    ias15.dt = ias15.dt.min(max_dt_proximity).max(config.min_dt);
}
```

This is a simplified version of the close-encounter handling in professional
codes like REBOUND's IAS15 and Mercury6's hybrid integrator.

#### 3. Visual Feedback (Danger Zone Rings)

Red rings around planets show the collision detection boundary, making it
clear to players where impacts will register.

### Implementation Notes

- **Sun**: 2× multiplier (~1.4 million km danger zone)
- **Planets**: 50× multiplier (e.g., Earth ~320,000 km)
- **Moons**: No collision detection (decorative only)
- Timestep cap only activates within 3× collision radius
- Minimum timestep prevents infinite loops in edge cases

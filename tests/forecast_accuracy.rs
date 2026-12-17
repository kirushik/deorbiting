//! The trajectory forecast (coarse Verlet, adaptive step) must agree with the
//! live integration closely enough to tell a hit from a miss, and must reach
//! its full horizon.

use bevy::math::DVec2;
use deorbiting::asteroid::calculate_earth_intercept;
use deorbiting::ephemeris::{CelestialBodyId, Ephemeris};
use deorbiting::physics::{IAS15Config, IAS15State, compute_acceleration};
use deorbiting::prediction::{ForecastEnd, forecast_path};
use deorbiting::types::{AU_TO_METERS, GM_SUN, SECONDS_PER_DAY};

const YEAR: f64 = 365.25 * SECONDS_PER_DAY;

/// Live integration from `start` to exactly `end`, or to the first collision.
fn live(
    pos: DVec2,
    vel: DVec2,
    start: f64,
    end: f64,
    eph: &Ephemeris,
) -> (DVec2, f64, Option<CelestialBodyId>) {
    let config = IAS15Config::default();
    let mut s = IAS15State::new(pos, vel, compute_acceleration(pos, start, eph), &config);
    let mut t = start;
    while end - t > 1e-6 {
        let adaptive = s.dt;
        s.dt = s.dt.min(end - t);
        let t0 = t;
        s.step(|p, rel| compute_acceleration(p, t0 + rel, eph), &config);
        t += s.dt_last_done;
        if s.dt < adaptive && end - t <= 1e-6 {
            s.dt = adaptive;
        }
        if let Some(body) = eph.check_collision(s.pos, t) {
            return (s.pos, t, Some(body));
        }
    }
    (s.pos, t, None)
}

/// An eccentric Earth-crossing orbit, perihelion 0.8 AU, aphelion 1.6 AU.
fn crossing_orbit() -> (DVec2, DVec2) {
    let (rp, ra) = (0.8 * AU_TO_METERS, 1.6 * AU_TO_METERS);
    let a = 0.5 * (rp + ra);
    let v = (GM_SUN * (2.0 / rp - 1.0 / a)).sqrt();
    // Rotated so it doesn't start right at Earth.
    let (s, c) = 2.0_f64.sin_cos();
    (DVec2::new(c, s) * rp, DVec2::new(-s, c) * v)
}

#[test]
fn forecast_reaches_its_horizon() {
    let eph = Ephemeris::default();
    let (pos, vel) = crossing_orbit();
    let (points, end) = forecast_path(pos, vel, 0.0, 15.0 * YEAR, &eph);
    let last = points.last().unwrap();
    if end == ForecastEnd::Running {
        assert!(
            last.time >= 15.0 * YEAR,
            "stopped at {:.2} y",
            last.time / YEAR
        );
    }
    // ~6000 steps per orbit: ~30 ms, spread over a few frames.
    let steps = points.len() - 1;
    assert!(steps < 150_000, "{steps} steps for 15 years");
}

#[test]
fn forecast_matches_live_integration() {
    let eph = Ephemeris::default();
    let (pos, vel) = crossing_orbit();
    for years in [1.0, 3.0] {
        let (points, end) = forecast_path(pos, vel, 0.0, years * YEAR, &eph);
        let last = points.last().unwrap();
        let (live_pos, live_t, live_hit) = live(pos, vel, 0.0, last.time, &eph);
        match end {
            ForecastEnd::Collision { body, .. } => {
                assert_eq!(live_hit, Some(body));
                assert!((live_t - last.time).abs() < SECONDS_PER_DAY);
            }
            _ => {
                assert_eq!(live_hit, None, "live run hit something the forecast missed");
                let error = (live_pos - last.pos).length();
                // Both are ~1,000 km from a fine reference after 3 years;
                // Earth's collision radius is ~320,000 km.
                assert!(
                    error < 10_000e3,
                    "{years} y: forecast off by {:.0} km",
                    error / 1e3
                );
            }
        }
    }
}

#[test]
fn forecast_finds_the_preset_impact_and_its_relative_speed() {
    let eph = Ephemeris::default();
    let (pos, vel) = calculate_earth_intercept(&eph, 0.0);
    let (points, end) = forecast_path(pos, vel, 0.0, 2.0 * YEAR, &eph);
    let ForecastEnd::Collision {
        body,
        relative_speed,
    } = end
    else {
        panic!("expected an impact, got {end:?}");
    };
    assert_eq!(body, CelestialBodyId::Earth);

    let impact_t = points.last().unwrap().time;
    let (_, live_t, live_hit) = live(pos, vel, 0.0, 2.0 * YEAR, &eph);
    assert_eq!(live_hit, Some(CelestialBodyId::Earth));
    assert!(
        (live_t - impact_t).abs() < 0.5 * SECONDS_PER_DAY,
        "forecast impact {:.2} d, live {:.2} d",
        impact_t / SECONDS_PER_DAY,
        live_t / SECONDS_PER_DAY
    );

    // Head-on along Earth's orbit: ~2 × 30 km/s relative to Earth, not the
    // ~30 km/s heliocentric speed.
    assert!(
        relative_speed > 50_000.0 && relative_speed < 70_000.0,
        "relative speed {:.1} km/s",
        relative_speed / 1e3
    );
}

/// A Sun-grazer whose perihelion is inside the Sun's collision sphere is a
/// solar impact. `proximity_dt_cap` leaves the Sun out because the adaptive
/// step already keeps each step a small fraction of the distance to it (the
/// Sun dominates the acceleration whose change the step size limits).
#[test]
fn forecast_does_not_step_over_the_sun() {
    let eph = Ephemeris::default();
    for rp in [0.5e9, 0.9e9, 1.2e9] {
        let ra = AU_TO_METERS;
        let v_aphelion = (2.0 * GM_SUN * rp / (ra * (ra + rp))).sqrt();
        let (_, end) = forecast_path(
            DVec2::new(ra, 0.0),
            DVec2::new(0.0, v_aphelion),
            0.0,
            YEAR,
            &eph,
        );
        assert!(
            matches!(
                end,
                ForecastEnd::Collision {
                    body: CelestialBodyId::Sun,
                    ..
                } | ForecastEnd::EscapeOrCrash
            ),
            "perihelion {rp:.1e} m: expected a solar impact, got {end:?}"
        );
    }
}

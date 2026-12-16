//! Forecast every preset scenario (no deflection) at several start dates and
//! report how it ends and how close it comes to Earth.
//!
//! Run with: cargo run --release --example analyze_scenario_outcomes

use deorbiting::ephemeris::{CelestialBodyId, Ephemeris};
use deorbiting::prediction::forecast_path;
use deorbiting::scenarios::{SCENARIOS, compute_scenario_asteroid_state};
use deorbiting::types::current_j2000_seconds;

const DAY: f64 = 86_400.0;
const YEAR: f64 = 365.25 * DAY;

fn main() {
    let eph = Ephemeris::default();
    let now = current_j2000_seconds();
    for scenario in SCENARIOS.iter() {
        println!("{} ({}):", scenario.name, scenario.description);
        for offset_days in [0.0, 91.0, 182.0, 273.0] {
            let start = now + offset_days * DAY;
            let (pos, vel) = compute_scenario_asteroid_state(scenario, &eph, start);
            let (points, end) = forecast_path(pos, vel, start, 15.0 * YEAR, &eph);
            let (min_d, min_t) = points
                .iter()
                .filter_map(|p| {
                    let e = eph.get_position_by_id(CelestialBodyId::Earth, p.time)?;
                    Some(((p.pos - e).length(), p.time))
                })
                .fold((f64::INFINITY, 0.0), |a, b| if b.0 < a.0 { b } else { a });
            let last = points.last().unwrap();
            println!(
                "  +{offset_days:>3} d: {end:?} after {:.1} d; closest to Earth {:.0} km ({:.1} lunar) at {:.1} d",
                (last.time - start) / DAY,
                min_d / 1e3,
                min_d / 384_400e3,
                (min_t - start) / DAY
            );
        }
    }
}

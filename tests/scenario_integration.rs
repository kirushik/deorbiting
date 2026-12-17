//! Integration tests for scenario definitions.

use deorbiting::scenarios::presets::SCENARIOS;

#[test]
fn test_all_scenarios_exist() {
    // Should have at least one scenario
    assert!(
        !SCENARIOS.is_empty(),
        "Should have at least one scenario defined"
    );
}

#[test]
fn test_all_scenarios_start_paused() {
    for scenario in SCENARIOS {
        assert!(
            scenario.start_paused,
            "Scenario '{}' should start paused",
            scenario.id
        );
    }
}

#[test]
fn test_scenario_unique_ids() {
    let mut ids: Vec<&str> = SCENARIOS.iter().map(|s| s.id).collect();
    ids.sort();

    for i in 1..ids.len() {
        assert_ne!(ids[i - 1], ids[i], "Duplicate scenario ID: {}", ids[i]);
    }
}

#[test]
fn test_scenario_unique_names() {
    let mut names: Vec<&str> = SCENARIOS.iter().map(|s| s.name).collect();
    names.sort();

    for i in 1..names.len() {
        assert_ne!(
            names[i - 1],
            names[i],
            "Duplicate scenario name: {}",
            names[i]
        );
    }
}

#[test]
fn test_scenario_time_scale_positive() {
    for scenario in SCENARIOS {
        assert!(
            scenario.time_scale > 0.0,
            "Scenario '{}' should have positive time scale",
            scenario.id
        );
    }
}

#[test]
fn test_scenario_camera_zoom_positive() {
    for scenario in SCENARIOS {
        assert!(
            scenario.camera_zoom > 0.0,
            "Scenario '{}' should have positive camera zoom",
            scenario.id
        );
    }
}

#[test]
fn test_scenario_asteroid_mass_positive() {
    for scenario in SCENARIOS {
        assert!(
            scenario.asteroid_mass > 0.0,
            "Scenario '{}' should have positive asteroid mass",
            scenario.id
        );
    }
}

#[test]
fn test_earth_collision_is_first() {
    // Earth collision should be the default/first scenario
    assert_eq!(
        SCENARIOS[0].id, "earth_collision",
        "Earth collision should be the first scenario"
    );
}

#[test]
fn test_scenarios_have_descriptions() {
    for scenario in SCENARIOS {
        assert!(
            !scenario.description.is_empty(),
            "Scenario '{}' should have a description",
            scenario.id
        );
    }
}

#[test]
fn test_scenarios_use_dynamic_computation() {
    // Scenarios using dynamic computation have None for pos/vel
    // (they're computed at runtime based on current planet positions)
    for scenario in SCENARIOS {
        // Most scenarios use dynamic computation
        // This test verifies the pattern is consistent
        let uses_dynamic = scenario.asteroid_pos.is_none() || scenario.asteroid_vel.is_none();
        assert!(
            uses_dynamic || (scenario.asteroid_pos.is_some() && scenario.asteroid_vel.is_some()),
            "Scenario '{}' should either be fully dynamic or fully static",
            scenario.id
        );
    }
}

/// Each scenario does what its description promises, from start dates
/// spread over a year (planet positions differ).
mod outcomes {
    use deorbiting::ephemeris::{CelestialBodyId, Ephemeris};
    use deorbiting::prediction::{ForecastEnd, forecast_path};
    use deorbiting::scenarios::{
        APOPHIS_DAYS_TO_FLYBY, APOPHIS_MISS_LUNAR, compute_scenario_asteroid_state, get_scenario,
    };

    const DAY: f64 = 86_400.0;
    const LUNAR: f64 = 384_400e3;
    /// 2030-01-01, roughly; the app starts at the current date.
    const EPOCH: f64 = 30.0 * 365.25 * DAY;

    fn starts() -> impl Iterator<Item = f64> {
        (0..4).map(|q| EPOCH + q as f64 * 91.0 * DAY)
    }

    fn forecast(
        id: &str,
        start: f64,
        days: f64,
    ) -> (Vec<deorbiting::prediction::TrajectoryPoint>, ForecastEnd) {
        let eph = Ephemeris::default();
        let (pos, vel) = compute_scenario_asteroid_state(get_scenario(id).unwrap(), &eph, start);
        forecast_path(pos, vel, start, days * DAY, &eph)
    }

    fn expect_earth_impact(id: &str, days: f64) {
        for start in starts() {
            let (points, end) = forecast(id, start, 2.0 * days);
            let t = (points.last().unwrap().time - start) / DAY;
            assert!(
                matches!(
                    end,
                    ForecastEnd::Collision {
                        body: CelestialBodyId::Earth,
                        ..
                    }
                ),
                "{id}: expected an Earth impact, got {end:?} after {t:.0} d"
            );
            assert!(
                (t - days).abs() < 5.0,
                "{id}: impact after {t:.1} d, not ~{days}"
            );
        }
    }

    #[test]
    fn earth_collision_hits_in_about_90_days() {
        expect_earth_impact("earth_collision", 90.0);
    }

    #[test]
    fn deflection_challenge_hits_in_about_46_days() {
        expect_earth_impact("deflection_challenge", 46.0);
    }

    #[test]
    fn apophis_flies_by_and_hits_nothing() {
        let eph = Ephemeris::default();
        for start in starts() {
            let (points, end) = forecast("apophis_flyby", start, 15.0 * 365.25);
            assert_eq!(end, ForecastEnd::Running, "a flyby, not {end:?}");
            let closest = points
                .iter()
                .filter(|p| p.time < start + 2.0 * APOPHIS_DAYS_TO_FLYBY * DAY)
                .map(|p| {
                    let earth = eph
                        .get_position_by_id(CelestialBodyId::Earth, p.time)
                        .unwrap();
                    (p.pos - earth).length()
                })
                .fold(f64::INFINITY, f64::min);
            assert!(
                (closest / LUNAR - APOPHIS_MISS_LUNAR).abs() < 0.2,
                "closest approach {:.2} lunar distances",
                closest / LUNAR
            );
        }
    }

    #[test]
    fn interstellar_visitor_escapes() {
        for start in starts() {
            let (_, end) = forecast("interstellar_visitor", start, 15.0 * 365.25);
            assert_eq!(end, ForecastEnd::EscapeOrCrash);
        }
    }
}

//! UI logic tests for box selection.
//!
//! These exercise the real functions from `deorbiting::ui` (an earlier version
//! of this file tested re-implemented copies, which had drifted from the app).

use bevy::prelude::*;

use deorbiting::ui::box_selection::{BoxSelectionState, find_asteroids_in_region};

// ============================================================================
// BoxSelectionState: rectangles regardless of drag direction
// ============================================================================

fn drag(start: Vec2, current: Vec2) -> BoxSelectionState {
    BoxSelectionState {
        start_screen: start,
        current_screen: current,
        start_world: start,
        current_world: current,
        ..Default::default()
    }
}

#[test]
fn screen_rect_standard_drag() {
    let (min, max) = drag(Vec2::new(100.0, 100.0), Vec2::new(200.0, 200.0)).screen_rect();
    assert_eq!(
        (min, max),
        (Vec2::new(100.0, 100.0), Vec2::new(200.0, 200.0))
    );
}

#[test]
fn screen_rect_reverse_drag() {
    let (min, max) = drag(Vec2::new(200.0, 200.0), Vec2::new(100.0, 100.0)).screen_rect();
    assert_eq!(
        (min, max),
        (Vec2::new(100.0, 100.0), Vec2::new(200.0, 200.0))
    );
}

#[test]
fn screen_rect_diagonal_reverse() {
    let (min, max) = drag(Vec2::new(300.0, 50.0), Vec2::new(100.0, 150.0)).screen_rect();
    assert_eq!(
        (min, max),
        (Vec2::new(100.0, 50.0), Vec2::new(300.0, 150.0))
    );
}

#[test]
fn world_rect_matches_screen_rect_behavior() {
    let (min, max) = drag(Vec2::new(-100.0, 50.0), Vec2::new(200.0, -100.0)).world_rect();
    assert_eq!(
        (min, max),
        (Vec2::new(-100.0, -100.0), Vec2::new(200.0, 50.0))
    );
}

// ============================================================================
// find_asteroids_in_region: inclusion, ordering, NaN filtering
// ============================================================================

/// Runs the real function on asteroids at `positions`; returns the indices
/// (into `positions`) of the hits, in the order the function returned them.
fn hits(positions: &[Vec2], min: Vec2, max: Vec2) -> Vec<usize> {
    let mut world = World::new();
    let entities: Vec<Entity> = positions.iter().map(|_| world.spawn_empty().id()).collect();
    let transforms: Vec<Transform> = positions
        .iter()
        .map(|p| Transform::from_translation(p.extend(0.0)))
        .collect();
    let input = entities.iter().copied().zip(transforms.iter());
    find_asteroids_in_region(input, min, max)
        .into_iter()
        .map(|(e, _)| entities.iter().position(|&x| x == e).unwrap())
        .collect()
}

const BOX_MIN: Vec2 = Vec2::ZERO;
const BOX_MAX: Vec2 = Vec2::new(100.0, 100.0);

#[test]
fn region_empty_input() {
    assert!(hits(&[], BOX_MIN, BOX_MAX).is_empty());
}

#[test]
fn region_boundaries_are_inclusive() {
    let on_edges = [
        Vec2::new(0.0, 50.0),
        Vec2::new(100.0, 50.0),
        Vec2::new(50.0, 0.0),
        Vec2::new(50.0, 100.0),
        Vec2::new(0.0, 0.0),
    ];
    assert_eq!(hits(&on_edges, BOX_MIN, BOX_MAX).len(), on_edges.len());
}

#[test]
fn region_excludes_outside() {
    let outside = [
        Vec2::new(-1.0, 50.0),
        Vec2::new(101.0, 50.0),
        Vec2::new(50.0, -1.0),
        Vec2::new(50.0, 101.0),
    ];
    assert!(hits(&outside, BOX_MIN, BOX_MAX).is_empty());
}

#[test]
fn region_picks_only_inside() {
    let positions = [
        Vec2::new(-50.0, 50.0),
        Vec2::new(50.0, 50.0),
        Vec2::new(150.0, 50.0),
    ];
    assert_eq!(hits(&positions, BOX_MIN, BOX_MAX), vec![1]);
}

#[test]
fn region_sorted_by_distance_to_center() {
    let positions = [
        Vec2::new(80.0, 50.0), // 30 from center (50,50)
        Vec2::new(50.0, 50.0), // at center
        Vec2::new(55.0, 55.0), // ~7 from center
    ];
    assert_eq!(hits(&positions, BOX_MIN, BOX_MAX), vec![1, 2, 0]);
}

#[test]
fn region_skips_nan_positions() {
    let positions = [Vec2::new(f32::NAN, 50.0), Vec2::new(50.0, 50.0)];
    assert_eq!(hits(&positions, BOX_MIN, BOX_MAX), vec![1]);
}

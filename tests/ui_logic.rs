//! UI logic tests for box selection and context-card placement.
//!
//! These exercise the real functions from `deorbiting::ui` (an earlier version
//! of this file tested re-implemented copies, which had drifted from the app).

use bevy::prelude::*;
use bevy_egui::egui;

use deorbiting::ui::box_selection::{BoxSelectionState, find_asteroids_in_region};
use deorbiting::ui::context_card::{
    CARD_HEIGHT, CARD_WIDTH, DOCK_HEIGHT, VELOCITY_ARROW_LENGTH, smart_card_position,
};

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
    assert_eq!((min, max), (Vec2::new(100.0, 100.0), Vec2::new(200.0, 200.0)));
}

#[test]
fn screen_rect_reverse_drag() {
    let (min, max) = drag(Vec2::new(200.0, 200.0), Vec2::new(100.0, 100.0)).screen_rect();
    assert_eq!((min, max), (Vec2::new(100.0, 100.0), Vec2::new(200.0, 200.0)));
}

#[test]
fn screen_rect_diagonal_reverse() {
    let (min, max) = drag(Vec2::new(300.0, 50.0), Vec2::new(100.0, 150.0)).screen_rect();
    assert_eq!((min, max), (Vec2::new(100.0, 50.0), Vec2::new(300.0, 150.0)));
}

#[test]
fn world_rect_matches_screen_rect_behavior() {
    let (min, max) = drag(Vec2::new(-100.0, 50.0), Vec2::new(200.0, -100.0)).world_rect();
    assert_eq!((min, max), (Vec2::new(-100.0, -100.0), Vec2::new(200.0, 50.0)));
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

// ============================================================================
// smart_card_position: where the context card lands
// ============================================================================

const SCREEN: egui::Rect = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1600.0, 1000.0));

fn card_rect(object: Vec2, velocity: Option<Vec2>) -> egui::Rect {
    let top_left = smart_card_position(SCREEN, object, velocity);
    egui::Rect::from_min_size(top_left, egui::vec2(CARD_WIDTH, CARD_HEIGHT))
}

fn usable_bottom() -> f32 {
    SCREEN.bottom() - DOCK_HEIGHT
}

/// The card stays on screen and clear of the dock wherever the object is,
/// including the corners and the strip right above the dock.
#[test]
fn card_always_on_screen_and_above_dock() {
    let xs = [0.0, 10.0, 300.0, 800.0, 1400.0, 1590.0, 1600.0];
    let ys = [0.0, 10.0, 300.0, 500.0, 800.0, usable_bottom() - 5.0];
    let velocities = [None, Some(Vec2::X), Some(Vec2::NEG_Y), Some(Vec2::new(-0.6, 0.8))];
    for &x in &xs {
        for &y in &ys {
            for &v in &velocities {
                let card = card_rect(Vec2::new(x, y), v);
                assert!(
                    card.left() >= SCREEN.left() && card.right() <= SCREEN.right(),
                    "card off screen horizontally for object ({x}, {y}), v {v:?}: {card:?}"
                );
                assert!(
                    card.top() >= SCREEN.top() && card.bottom() <= usable_bottom(),
                    "card off screen or over the dock for object ({x}, {y}), v {v:?}: {card:?}"
                );
            }
        }
    }
}

/// The velocity arrow's tip is its drag handle: the card must not cover it
/// when there is room elsewhere.
#[test]
fn card_does_not_cover_velocity_handle() {
    let object = Vec2::new(800.0, 450.0);
    for i in 0..16 {
        let angle = i as f32 * std::f32::consts::TAU / 16.0;
        let dir = Vec2::new(angle.cos(), angle.sin());
        let tip = object + dir * VELOCITY_ARROW_LENGTH;
        let card = card_rect(object, Some(dir));
        assert!(
            !card.contains(egui::pos2(tip.x, tip.y)),
            "card covers the velocity handle for direction {dir:?}: {card:?}"
        );
    }
}

/// With room on every side and no velocity, the card goes to the right
/// (reading direction) and does not cover the object.
#[test]
fn card_prefers_right_side() {
    let object = Vec2::new(800.0, 450.0);
    let card = card_rect(object, None);
    assert!(card.left() > object.x, "card should be right of the object: {card:?}");
}

/// Near the right edge, the card flips to the left instead of being clamped
/// over the object.
#[test]
fn card_flips_left_near_right_edge() {
    let object = Vec2::new(1550.0, 450.0);
    let card = card_rect(object, None);
    assert!(card.right() < object.x, "card should be left of the object: {card:?}");
}

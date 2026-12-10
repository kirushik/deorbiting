//! Scroll-to-zoom arithmetic (the real `deorbiting::camera::zoomed_scale`).
//!
//! Regression: zoom used `scale * (1 - delta * 0.1)`. Hi-res wheels on Wayland
//! report pixels (~100 per notch), so one notch gave a negative factor and the
//! clamp jumped straight to maximum zoom.

use deorbiting::camera::{DEFAULT_ZOOM, MAX_ZOOM, MIN_ZOOM, zoomed_scale};

#[test]
fn one_notch_zooms_in_moderately() {
    let s = zoomed_scale(DEFAULT_ZOOM, 1.0);
    assert!(s < DEFAULT_ZOOM, "scroll up should zoom in");
    assert!(s > 0.8 * DEFAULT_ZOOM, "one notch should be a small step, got {s}");
}

#[test]
fn up_then_down_returns_to_start() {
    let s = zoomed_scale(zoomed_scale(DEFAULT_ZOOM, 1.0), -1.0);
    assert!((s - DEFAULT_ZOOM).abs() < 1e-5, "got {s}");
}

#[test]
fn large_bursts_never_jump_to_a_limit() {
    // A fast flick accumulated into one frame: several lines at once.
    // The old `1 - lines * 0.1` hit the zoom limit from 10 lines on.
    for lines in [3.0, 5.0, 12.0, -3.0, -5.0, -12.0] {
        let s = zoomed_scale(DEFAULT_ZOOM, lines);
        assert!(s > MIN_ZOOM && s < MAX_ZOOM, "{lines} lines hit a limit: {s}");
    }
}

#[test]
fn any_input_stays_positive_and_within_limits() {
    for lines in [-1e6, -100.0, -12.0, 0.0, 12.0, 100.0, 1e6] {
        let s = zoomed_scale(DEFAULT_ZOOM, lines);
        assert!((MIN_ZOOM..=MAX_ZOOM).contains(&s), "{lines} lines gave {s}");
    }
}

#[test]
fn zero_scroll_is_a_no_op() {
    assert_eq!(zoomed_scale(DEFAULT_ZOOM, 0.0), DEFAULT_ZOOM);
}

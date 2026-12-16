//! Scroll-to-zoom arithmetic (the real `deorbiting::camera::zoomed_scale`).
//!
//! Regression: zoom used `scale * (1 - delta * 0.1)`. Hi-res wheels on Wayland
//! report pixels (~100 per notch), so one notch gave a negative factor and the
//! clamp jumped straight to maximum zoom.

use bevy::math::Vec2;
use bevy::window::{MonitorSelection, WindowMode};
use deorbiting::camera::{
    DEFAULT_ZOOM, MAX_ZOOM, MIN_ZOOM, eased_scale, window_to_world, zoom_about, zoomed_scale,
};
use deorbiting::input::toggled_window_mode;

#[test]
fn one_notch_zooms_in_moderately() {
    let s = zoomed_scale(DEFAULT_ZOOM, 1.0);
    assert!(s < DEFAULT_ZOOM, "scroll up should zoom in");
    assert!(
        s > 0.8 * DEFAULT_ZOOM,
        "one notch should be a small step, got {s}"
    );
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
        assert!(
            s > MIN_ZOOM && s < MAX_ZOOM,
            "{lines} lines hit a limit: {s}"
        );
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

/// Regression: zoom snapped by a whole notch per event (choppy). It now
/// glides; in and out by the same ratio must take the same time.
#[test]
fn eased_zoom_is_symmetric_and_converges() {
    let dt = 1.0 / 60.0;
    let (mut zin, mut zout) = (1.0_f32, 1.0_f32);
    for _ in 0..3 {
        zin = eased_scale(zin, 0.5, dt);
        zout = eased_scale(zout, 2.0, dt);
    }
    assert!((zin * zout - 1.0).abs() < 1e-5, "in {zin}, out {zout}");
    assert!(zin < 1.0 && zin > 0.5, "partway in: {zin}");

    let mut z = 1.0_f32;
    for _ in 0..30 {
        z = eased_scale(z, 0.5, dt);
    }
    assert!((z - 0.5).abs() < 0.005, "after half a second: {z}");
}

/// Regression: zoom anchored at the window centre, not the cursor. Over a
/// whole glide, the world point under a fixed cursor must stay put.
#[test]
fn zoom_glide_keeps_the_point_under_the_cursor() {
    let size = Vec2::new(1600.0, 1000.0);
    let cursor = Vec2::new(1300.0, 200.0); // off-centre, up and right
    let mut camera = Vec2::new(10.0, -20.0);
    let mut scale = 1.2_f32;
    let anchor = window_to_world(cursor, camera, scale, size);
    for target in [0.3, 3.0] {
        for _ in 0..40 {
            let next = eased_scale(scale, target, 1.0 / 60.0);
            let under = window_to_world(cursor, camera, scale, size);
            camera = zoom_about(camera, under, scale, next);
            scale = next;
            let now = window_to_world(cursor, camera, scale, size);
            assert!(
                (now - anchor).length() < 1e-3 * scale,
                "drifted to {now:?} from {anchor:?} at scale {scale}"
            );
        }
    }
}

#[test]
fn window_centre_maps_to_camera_and_y_points_up() {
    let size = Vec2::new(800.0, 600.0);
    let camera = Vec2::new(5.0, 7.0);
    assert_eq!(window_to_world(size / 2.0, camera, 1.0, size), camera);
    let above = window_to_world(Vec2::new(400.0, 100.0), camera, 1.0, size);
    assert!(above.y > camera.y, "screen up is world +y");
}

#[test]
fn f11_toggles_borderless_fullscreen() {
    let full = toggled_window_mode(WindowMode::Windowed);
    assert_eq!(
        full,
        WindowMode::BorderlessFullscreen(MonitorSelection::Current)
    );
    assert_eq!(toggled_window_mode(full), WindowMode::Windowed);
}

#[path = "../kernel/src/orbital.rs"]
mod orbital;

#[test]
fn approved_mask_and_reference_geometry() {
    assert!(orbital::valid_mask());
    for (w, h, boundary) in [(1280, 800, 426), (1024, 768, 341)] {
        assert_eq!(orbital::log_boundary(w), boundary);
        for t in [0, 300, 1800, 3800, 6800, 8700, 9000] {
            for y in [0, h / 2, h - 1] {
                assert_eq!(orbital::pixel(w, h, boundary - 1, y, t, false), 0);
            }
        }
    }
}

#[test]
fn phases_loop_and_skipped_frames_are_time_based() {
    for (w, h) in [(1280, 800), (1024, 768)] {
        let centre = orbital::log_boundary(w) + (w - orbital::log_boundary(w)) / 2;
        for x in orbital::log_boundary(w)..w {
            assert_eq!(orbital::pixel(w, h, x, h / 2, 0, false), 0);
            assert_eq!(orbital::pixel(w, h, x, h / 2, 8999, false), 0);
            assert_eq!(orbital::pixel(w, h, x, h / 2, 9000, false), 0);
            assert_eq!(orbital::pixel(w, h, x, h / 2, 3800, false),
                orbital::pixel(w, h, x, h / 2, 12_800, false));
        }
        assert!(orbital::pixel(w, h, centre, h / 2, 2500, false) > 0);
    }
}

#[test]
fn reduced_motion_is_still_and_faults_clip() {
    assert_eq!(orbital::pixel(1280, 800, 0, 400, 5000, true), 0);
    assert_eq!(orbital::pixel(1280, 800, 1280, 400, 5000, true), 0);
    assert_eq!(orbital::pixel(1280, 800, 853, 800, 5000, true), 0);
    for t in [0, 1000, 8000] {
        assert_eq!(orbital::pixel(1280, 800, 853, 400, t, true),
            orbital::pixel(1280, 800, 853, 400, 5000, true));
    }
}

#[test]
fn still_to_motion_has_identical_first_frame() {
    let hz = 2_400_000_000u64;
    let now = 20_000_000_000u64;
    let start = orbital::handoff_start(now, hz);
    assert_eq!(((now - start) as u128 * 1000 / hz as u128) as u64, orbital::STILL_HANDOFF_MS);
    for (w, h) in [(1280, 800), (1024, 768)] {
        for y in 0..h {
            for x in orbital::log_boundary(w)..w {
                assert_eq!(orbital::pixel(w, h, x, y, 0, true),
                    orbital::pixel(w, h, x, y, orbital::STILL_HANDOFF_MS, false),
                    "transition changed pixel ({x},{y}) at {w}x{h}");
            }
        }
    }
}

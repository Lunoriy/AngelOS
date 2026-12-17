#[path = "../kernel/src/gfx/virtio_gpu/protocol.rs"]
mod protocol;

use protocol::{Display, DISPLAY_WORDS, HEADER_WORDS, OK_DISPLAY_INFO};

#[test]
fn identifies_display_controllers_by_class_and_pci_id() {
    for (vendor, device, name) in [
        (0x8086, 0x46a6, "Intel"),
        (0x1002, 0x73bf, "AMD"),
        (0x10de, 0x2684, "NVIDIA"),
        (0x1af4, 0x1050, "virtio-gpu"),
        (0x1af4, 0x1041, "virtio"),
    ] {
        assert_eq!(protocol::display_vendor(3, vendor, device), Some(name));
        assert_eq!(protocol::display_vendor(2, vendor, device), None);
    }
}

#[test]
fn honors_enabled_scanouts_with_supported_dimensions() {
    let mut words = [0; DISPLAY_WORDS];
    words[0] = OK_DISPLAY_INFO;
    let modes = &mut words[HEADER_WORDS..];
    modes[..6].copy_from_slice(&[0, 0, 1280, 800, 0, 0]);
    modes[6..12].copy_from_slice(&[0, 0, u32::MAX, 800, 1, 0]);
    modes[12..18].copy_from_slice(&[0, 0, 4096, 4096, 1, 0]);
    modes[18..24].copy_from_slice(&[20, 0, 1280, 800, 1, 0]);
    assert_eq!(
        Display::from_response(&words),
        Some(Display {
            scanout: 3,
            width: 1280,
            height: 800
        })
    );
    assert!(Display::from_response(&words[..DISPLAY_WORDS - 1]).is_none());
    words[0] = protocol::OK;
    assert!(Display::from_response(&words).is_none());
}

#[test]
fn builds_scanout_and_damage_requests_for_a_pitched_resource() {
    let mode = Display {
        scanout: 2,
        width: 1280,
        height: 800,
    };
    assert_eq!(mode.create(), [1, 2, 1280, 800]);
    assert_eq!(
        mode.attach(0x0002_0000_0000_1234),
        [1, 1, 0x1234, 0x20000, 4_096_000, 0]
    );
    assert_eq!(mode.set_scanout(), [0, 0, 1280, 800, 2, 1]);
    let rect = [25, 11, 32, 18];
    assert_eq!(mode.transfer(rect), [25, 11, 32, 18, 56_420, 0, 1, 0]);
    assert_eq!(protocol::flush(rect), [25, 11, 32, 18, 1, 0]);
}

#[test]
fn cursor_command_uses_scanout_coordinates_and_a_zero_hotspot() {
    assert_eq!(protocol::cursor(2, 24, 38, 7), [2, 24, 38, 0, 7, 0, 0, 0]);
    assert_eq!(protocol::cursor(2, 24, 38, 0)[4], 0);
}

#[test]
fn virgl_copy_keeps_texture_coordinates_and_bounds() {
    assert_eq!(
        protocol::virgl_copy([20, 31, 900, 415]),
        [0x000d_0011, 1, 0, 20, 31, 0, 3, 0, 20, 31, 0, 900, 415, 1],
    );
    let clear = protocol::virgl_clear();
    assert_eq!(clear[0], 0x0005_0801);
    assert_eq!(clear[6..10], [0x0003_0005, 1, 0, 1]);
    assert_eq!(
        clear[10..16],
        [0x0008_0007, 4, 0x3f80_0000, 0, 0x3f80_0000, 0x3f80_0000]
    );
}

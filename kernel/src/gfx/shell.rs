//! ANGEL GFX shell face — every line the `gfx` command prints.
//!
//! The command is not registered in `kernel/src/shell.rs` yet; that file
//! belongs to another change. `docs/architecture/graphics.md` names the three
//! lines that connect it. Keeping the formatting here means the wiring is a
//! call, not a block of new print code.

use super::*;
use core::fmt;

use super::platform;

/// Sink that writes through the kernel console (`kprint!`). A caller with
/// its own sink passes that instead.
pub struct Console;

impl fmt::Write for Console {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        crate::kprint!("{}", text);
        Ok(())
    }
}

/// The one line the kernel prints at boot: geometry, back-buffer size,
/// surface count, cursor position and the measured time of the first
/// compose in microseconds.
pub fn boot_line(sink: &mut dyn fmt::Write) -> fmt::Result {
    let screen = crate::splash::info();
    let Some(compositor) = platform::compositor() else {
        return writeln!(
            sink,
            "[ gfx ] compositor  unavailable: {}",
            platform::last_error()
        );
    };
    let (cursor_x, cursor_y) = compositor.cursor();
    writeln!(
        sink,
        "[ gfx ] compositor  back buffer {}x{} | {} KiB | {} surfaces | cursor {},{} | first compose {} us | damage tracking on | present: damaged rectangles only",
        screen.width,
        screen.height,
        compositor.back_buffer_bytes() / 1024,
        compositor.surfaces().len(),
        cursor_x,
        cursor_y,
        compositor.stats().compose_us_last
    )
}

/// `gfx stat` — the frame counters and the frame budget, measured with the
/// TSC the kernel calibrated at boot.
pub fn stat(sink: &mut dyn fmt::Write) -> fmt::Result {
    let Some(compositor) = platform::compositor() else {
        return writeln!(
            sink,
            "[gfx] compositor   unavailable: {}",
            platform::last_error()
        );
    };
    let stats = compositor.stats();
    writeln!(
        sink,
        "[gfx] stat         frames {} | idle {} | damage merges {} | composed {} px | presented {} px | rects {}",
        stats.frames,
        stats.idle_frames,
        stats.damage_merges,
        stats.composed_pixels,
        stats.presented_pixels,
        stats.rects_presented
    )?;
    writeln!(
        sink,
        "[gfx] budget       compose {} us | present {} us | last frame {} us | blur {} us | tsc {} MHz",
        stats.compose_us_last,
        stats.present_us_last,
        stats.compose_us_last + stats.present_us_last,
        stats.blur_us_last,
        tsc_hz() / 1_000_000
    )?;
    if stats.frames > 0 {
        writeln!(
            sink,
            "[gfx] average      compose {} us | present {} us over {} frames",
            stats.compose_us_total / stats.frames,
            stats.present_us_total / stats.frames,
            stats.frames
        )?;
    }
    Ok(())
}

fn info(sink: &mut dyn fmt::Write) -> fmt::Result {
    let screen = crate::splash::info();
    let Some(compositor) = platform::compositor() else {
        return writeln!(
            sink,
            "[gfx] compositor   unavailable: {}",
            platform::last_error()
        );
    };
    let (cursor_x, cursor_y) = compositor.cursor();
    writeln!(
        sink,
        "[gfx] framebuffer  {}x{} stride {} format {} ({}) | back buffer {} KiB",
        screen.width,
        screen.height,
        screen.stride,
        screen.format,
        screen.format_name(),
        compositor.back_buffer_bytes() / 1024
    )?;
    writeln!(
        sink,
        "[gfx] surfaces     {} of {} | cursor {},{} | background {:#010X}",
        compositor.surfaces().len(),
        MAX_SURFACES,
        cursor_x,
        cursor_y,
        compositor.background()
    )?;
    writeln!(
        sink,
        "[gfx] blend        straight alpha, integer only, opaque pixels copied, damage presented once per frame"
    )
}

fn demo(sink: &mut dyn fmt::Write) -> fmt::Result {
    let before = platform::compositor()
        .map(|compositor| compositor.stats())
        .unwrap_or_default();
    if !platform::demo() {
        return writeln!(
            sink,
            "[gfx] compositor   unavailable: {}",
            platform::last_error()
        );
    }
    let Some(compositor) = platform::compositor() else {
        return Ok(());
    };
    let stats = compositor.stats();
    let panel = platform::PANEL_RECT;
    let screen_area = compositor.width() as i64 * compositor.height() as i64;
    writeln!(
        sink,
        "[gfx] demo         background {:#010X} | panel {:#010X} at {},{} {}x{} radius {} | cursor on top",
        compositor.background(),
        platform::SHELL_PANEL,
        panel.x,
        panel.y,
        panel.width,
        panel.height,
        platform::PANEL_RADIUS
    )?;
    writeln!(
        sink,
        "[gfx] damage       {} rect(s) | {} px of {} | compose {} us | present {} us",
        stats.rects_presented - before.rects_presented,
        stats.presented_pixels - before.presented_pixels,
        screen_area,
        stats.compose_us_last,
        stats.present_us_last
    )
}

/// `gfx` — the command handler. `args` does not contain the command name.
pub fn run(args: &[&str], sink: &mut dyn fmt::Write) -> fmt::Result {
    match args.first().copied().unwrap_or("") {
        "" | "info" => info(sink),
        "stat" => stat(sink),
        "demo" => demo(sink),
        "move" => {
            let dx = args.get(1).and_then(|value| value.parse::<i32>().ok());
            let dy = args.get(2).and_then(|value| value.parse::<i32>().ok());
            let (Some(dx), Some(dy)) = (dx, dy) else {
                return writeln!(
                    sink,
                    "[gfx] usage        gfx move <dx> <dy>  (cursor test hook)"
                );
            };
            let Some((damage, composed, presented)) = platform::move_cursor(dx, dy) else {
                return writeln!(sink, "[gfx] cursor       no cursor surface to move");
            };
            let Some(compositor) = platform::compositor() else {
                return Ok(());
            };
            let (cursor_x, cursor_y) = compositor.cursor();
            let screen_area = compositor.width() as i64 * compositor.height() as i64;
            let hundredths = if screen_area > 0 {
                damage.area() * 10_000 / screen_area
            } else {
                0
            };
            let stats = compositor.stats();
            writeln!(
                sink,
                "[gfx] cursor       ({},{}) | damage {}x{} at {},{} | {} px | {}.{:02}% of {}",
                cursor_x,
                cursor_y,
                damage.width,
                damage.height,
                damage.x,
                damage.y,
                composed,
                hundredths / 100,
                hundredths % 100,
                screen_area
            )?;
            writeln!(
                sink,
                "[gfx] budget       compose {} us | present {} us | last frame {} us | presented {} px",
                stats.compose_us_last,
                stats.present_us_last,
                stats.compose_us_last + stats.present_us_last,
                presented
            )
        }
        "pixel" => {
            let x = args.get(1).and_then(|value| value.parse::<i32>().ok());
            let y = args.get(2).and_then(|value| value.parse::<i32>().ok());
            let (Some(x), Some(y)) = (x, y) else {
                return writeln!(
                    sink,
                    "[gfx] usage        gfx pixel <x> <y>  (reads the presented frame)"
                );
            };
            match platform::pixel(x, y) {
                Some(rgb) => writeln!(
                    sink,
                    "[gfx] pixel       {},{} = #{:02X}{:02X}{:02X}",
                    x,
                    y,
                    (rgb >> 16) & 0xFF,
                    (rgb >> 8) & 0xFF,
                    rgb & 0xFF
                ),
                None => writeln!(
                    sink,
                    "[gfx] pixel       {},{} outside the presented frame",
                    x,
                    y
                ),
            }
        }
        "output" => platform::output_info(sink),
        "mode" => {
            let id = args.get(1).and_then(|value| value.parse::<u8>().ok());
            let width = args.get(2).and_then(|value| value.parse::<i32>().ok());
            let height = args.get(3).and_then(|value| value.parse::<i32>().ok());
            let (Some(id), Some(width), Some(height)) = (id, width, height) else {
                return writeln!(
                    sink,
                    "[gfx] usage        gfx mode <output> <width> <height>  (native bochs-display mode switch)"
                );
            };
            match crate::gfx::desktop::set_output_mode(id, width, height) {
                Ok((old, new, rect)) => writeln!(
                    sink,
                    "[gfx] mode         output {} {}x{} -> {}x{} at {},{} | bochs-display readback ok | active output {}",
                    id,
                    old.width,
                    old.height,
                    new.width,
                    new.height,
                    rect.x,
                    rect.y,
                    crate::gfx::desktop::active_output().unwrap_or(0)
                ),
                Err(error) => writeln!(sink, "[gfx] mode         output {} {}x{} refused: {}", id, width, height, error),
            }
        }
        "selftest" => {
            let (checks, failures) = self_test();
            writeln!(
                sink,
                "[gfx] self-test    {} checks, {} failures: {}",
                checks,
                failures,
                if failures == 0 { "PASS" } else { "FAIL" }
            )
        }
        other => writeln!(
            sink,
            "[gfx] usage        gfx [info|stat|demo|move <dx> <dy>|pixel <x> <y>|output|mode <id> <w> <h>|selftest]  (got '{}')",
            other
        ),
    }
}

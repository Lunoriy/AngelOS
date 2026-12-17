#![allow(dead_code)]
extern crate alloc;

use alloc::vec::Vec;

#[path = "../kernel/src/gfx/mod.rs"]
mod gfx;

use gfx::wm::{AppHost, AppKind, Axis, Direction, Gaps, InputEvent, MinSize, OutputUi, SplitTree,
    WindowId, WindowManager, WmError, MAX_WINDOWS, MAX_VISIBLE, WORKSPACES, MIN_FLOAT};
use gfx::Rect;

fn tile_min() -> MinSize { MinSize::new(320, 240) }
fn id(slot: u8) -> WindowId { WindowId { slot, generation: 1 } }

fn assert_partition(layout: &gfx::wm::OutputLayout) {
    if layout.tiles.is_empty() { return; }
    let mut area = 0;
    for tile in &layout.tiles {
        assert!(layout.work.contains_rect(&tile.rect));
        area += tile.rect.area();
    }
    for (index, a) in layout.tiles.iter().enumerate() {
        for b in layout.tiles.iter().skip(index + 1) {
            assert!(a.rect.intersect(&b.rect).is_empty(), "tiles overlap");
        }
    }
    assert_eq!(area, layout.work.area(), "tiles must cover every work pixel");
}

fn assert_invariants(wm: &WindowManager) {
    let mut all = wm.ids();
    assert!(all.len() <= MAX_WINDOWS);
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), wm.ids().len(), "registry contains duplicate IDs");
    let mut found = Vec::new();
    for number in 1..=WORKSPACES as u8 {
        let workspace = wm.workspace(number).unwrap();
        let mut members = workspace.tree.ids();
        members.extend(workspace.floats.iter().copied());
        assert_eq!(members.len(), workspace.mru.len());
        assert!(members.len() <= MAX_VISIBLE);
        if let Some(focused) = workspace.focused {
            assert!(members.contains(&focused));
        } else { assert!(members.is_empty()); }
        for member in &members {
            assert_eq!(wm.window(*member).unwrap().workspace, number);
            assert_eq!(workspace.mru.iter().filter(|id| *id == member).count(), 1);
        }
        found.extend(members);
        let mut selected = wm.clone();
        selected.switch_workspace(number).unwrap();
        let layout = selected.layout().unwrap();
        assert_eq!(layout.bar, Rect::new(0, 0, wm.output().width, 32));
        assert_partition(&layout);
        assert_eq!(layout.tiles.len() + layout.floats.len(), workspace.mru.len());
    }
    found.sort_unstable();
    assert_eq!(all, found, "every ID must belong to exactly one workspace");
    let layout = wm.layout().unwrap();
    assert_eq!(layout.focused, wm.focused());
    if let Some(owner) = wm.route_owner() {
        assert!(layout.rect(owner).is_some());
    }
}

#[test]
fn tree_operations_return_new_trees_and_promote_siblings() {
    let area = Rect::new(0, 32, 1280, 768);
    let empty = SplitTree::new();
    let one = SplitTree::first(id(0), tile_min(), area, Gaps::NONE).unwrap();
    let two = one.split(id(0), id(1), tile_min(), Axis::LeftRight, area, Gaps::NONE).unwrap();
    let three = two.split(id(1), id(2), tile_min(), Axis::TopBottom, area, Gaps::NONE).unwrap();
    assert!(empty.ids().is_empty());
    assert_eq!(one.ids(), vec![id(0)]);
    assert_eq!(two.ids(), vec![id(0), id(1)]);
    assert_eq!(three.ids(), vec![id(0), id(1), id(2)]);
    let promoted = three.close(id(1)).unwrap();
    assert_eq!(promoted.ids(), vec![id(0), id(2)]);
    assert_eq!(promoted.layout(area, Gaps::NONE).unwrap()[1].rect,
        Rect::new(640, 32, 640, 768));
    assert_eq!(promoted.close(id(2)).unwrap().layout(area, Gaps::NONE).unwrap()[0].rect, area);
    assert!(three.contains(id(1)), "the source tree stays unchanged");
}

#[test]
fn deterministic_layouts_at_both_resolutions() {
    for (width, height, left_width, half_height) in [
        (1280, 800, 640, 384),
        (1920, 1080, 960, 524),
    ] {
        let mut wm = WindowManager::new(width, height).unwrap();
        let work = Rect::new(0, 32, width, height - 32);
        let a = wm.open_tiled(tile_min(), None).unwrap();
        assert_eq!(wm.layout().unwrap().tiles[0].rect, work);
        let b = wm.open_tiled(tile_min(), None).unwrap();
        assert_eq!(wm.layout().unwrap().tiles.iter().map(|tile| tile.rect).collect::<Vec<_>>(),
            vec![Rect::new(0, 32, left_width, height - 32),
                Rect::new(left_width, 32, left_width, height - 32)]);
        let c = wm.open_tiled(tile_min(), None).unwrap();
        let layout = wm.layout().unwrap();
        assert_eq!(layout.tiles.iter().map(|tile| tile.rect).collect::<Vec<_>>(),
            vec![Rect::new(0, 32, left_width, height - 32),
                Rect::new(left_width, 32, left_width, half_height),
                Rect::new(left_width, 32 + half_height, left_width, half_height)]);
        assert_eq!(layout.tiles.iter().map(|tile| tile.id).collect::<Vec<_>>(), vec![a, b, c]);
        assert_partition(&layout);
        wm.resize_output(width + 80, height + 40).unwrap();
        assert_partition(&wm.layout().unwrap());
        assert_invariants(&wm);
    }
}

#[test]
fn divider_resize_respects_recursive_minima() {
    let mut wm = WindowManager::new(1280, 800).unwrap();
    let a = wm.open_tiled(MinSize::new(500, 240), None).unwrap();
    let b = wm.open_tiled(tile_min(), Some(Axis::LeftRight)).unwrap();
    wm.resize_divider(a, Axis::LeftRight, -1000).unwrap();
    assert_eq!(wm.layout().unwrap().tiles[0].rect.width, 500);
    wm.resize_divider(a, Axis::LeftRight, 1000).unwrap();
    assert_eq!(wm.layout().unwrap().tiles[0].rect.width, 960);
    let before = wm.layout().unwrap();
    assert_eq!(wm.set_minimum(b, MinSize::new(800, 240)), Err(WmError::NoSpace));
    assert_eq!(wm.layout().unwrap(), before);
    assert_partition(&before);
}

#[test]
fn divider_steps_and_swaps_keep_geometry_and_minima() {
    let mut wm = WindowManager::new(1280, 800).unwrap();
    let a = wm.open_tiled(tile_min(), None).unwrap();
    let b = wm.open_tiled(tile_min(), Some(Axis::LeftRight)).unwrap();
    wm.resize_divider(a, Axis::LeftRight, Direction::Right.resize_delta()).unwrap();
    assert_eq!(wm.layout().unwrap().rect(a), Some(Rect::new(0, 32, 672, 768)));
    assert_eq!(wm.layout().unwrap().rect(b), Some(Rect::new(672, 32, 608, 768)));
    wm.swap_tiles(a, b).unwrap();
    assert_eq!(wm.layout().unwrap().rect(b), Some(Rect::new(0, 32, 672, 768)));
    assert_eq!(wm.layout().unwrap().rect(a), Some(Rect::new(672, 32, 608, 768)));
    assert_invariants(&wm);
}

#[test]
fn floats_raise_on_focus_and_keep_geometry_when_tiles_change() {
    let mut wm = WindowManager::new(1280, 800).unwrap();
    let tile = wm.open_tiled(tile_min(), None).unwrap();
    let a = wm.open_float(Rect::new(400, 210, 480, 400), MinSize::new(240, 160)).unwrap();
    let b = wm.open_float(Rect::new(450, 240, 480, 400), MinSize::new(240, 160)).unwrap();
    assert_eq!(wm.layout().unwrap().hit(500, 300), Some(b));
    wm.focus(a).unwrap();
    assert_eq!(wm.layout().unwrap().hit(500, 300), Some(a));
    assert_eq!(wm.layout().unwrap().floats.iter().map(|f| f.id).collect::<Vec<_>>(), vec![b, a]);
    let original = wm.layout().unwrap().rect(a);
    wm.focus(tile).unwrap();
    wm.open_tiled(tile_min(), None).unwrap();
    assert_eq!(wm.layout().unwrap().rect(a), original);
    wm.resize_output(1920, 1080).unwrap();
    assert_eq!(wm.layout().unwrap().rect(a), original);
    assert_invariants(&wm);
}

#[test]
fn output_resize_clamps_floats_or_keeps_the_old_state() {
    let mut wm = WindowManager::new(1280, 800).unwrap();
    let id = wm.open_float(Rect::new(900, 600, 300, 180), MIN_FLOAT).unwrap();
    wm.resize_output(800, 600).unwrap();
    assert_eq!(wm.layout().unwrap().rect(id), Some(Rect::new(500, 420, 300, 180)));
    let before = wm.clone();
    assert_eq!(wm.resize_output(200, 180), Err(WmError::NoSpace));
    assert_eq!(wm, before);
    assert_invariants(&wm);
}

#[test]
fn focus_and_input_never_cross_hidden_workspaces() {
    let mut wm = WindowManager::new(1280, 800).unwrap();
    let one = wm.open_tiled(tile_min(), None).unwrap();
    let two = wm.open_tiled(tile_min(), None).unwrap();
    assert_eq!(wm.focused(), Some(two));
    wm.focus_direction(Direction::Left).unwrap();
    assert_eq!(wm.focused(), Some(one));
    assert_eq!(wm.route_input(InputEvent::Key).unwrap(), Some(one));
    wm.switch_workspace(2).unwrap();
    assert_eq!(wm.route_input(InputEvent::Key).unwrap(), None);
    assert_eq!(wm.route_input(InputEvent::PointerPress { x: 100, y: 100 }).unwrap(), None);
    let other = wm.open_tiled(tile_min(), None).unwrap();
    assert_eq!(wm.route_input(InputEvent::PointerMove).unwrap(), Some(other));
    wm.switch_workspace(1).unwrap();
    assert_eq!(wm.focused(), Some(one));
    assert_eq!(wm.route_input(InputEvent::PointerPress { x: 900, y: 400 }).unwrap(), Some(two));
    assert_eq!(wm.route_input(InputEvent::Key).unwrap(), Some(two));
    assert_eq!(wm.click(8 + 28 + 3, 10).unwrap(), None);
    assert_eq!(wm.active_workspace(), 2);
    assert_eq!(wm.route_input(InputEvent::Key).unwrap(), Some(other));
    assert_invariants(&wm);
}

#[test]
fn moving_and_closing_windows_preserves_generational_ids() {
    let mut wm = WindowManager::new(1280, 800).unwrap();
    let a = wm.open_tiled(tile_min(), None).unwrap();
    let b = wm.open_float(Rect::new(200, 100, 300, 200), MinSize::new(240, 160)).unwrap();
    wm.move_to_workspace(b, 3).unwrap();
    assert_eq!(wm.window(b).unwrap().workspace, 3);
    assert_eq!(wm.route_input(InputEvent::Key).unwrap(), Some(a));
    wm.switch_workspace(3).unwrap();
    assert_eq!(wm.focused(), Some(b));
    wm.close(b).unwrap();
    assert_eq!(wm.focus(b), Err(WmError::StaleId));
    let replacement = wm.open_float(Rect::new(200, 100, 300, 200), MIN_FLOAT).unwrap();
    assert_eq!(replacement.slot, b.slot);
    assert_ne!(replacement.generation, b.generation);
    assert!(wm.window(b).is_none());
    assert_invariants(&wm);
}

fn random(state: &mut u64) -> u64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    *state
}

#[test]
fn random_split_close_resize_and_minima_keep_all_ids() {
    let mut state = 0x7A5C_3D1E_9B80_F246u64;
    let mut wm = WindowManager::new(1920, 1080).unwrap();
    for _ in 0..3000 {
        let choice = random(&mut state) % 10;
        let ids = wm.ids();
        let selected = ids.get((random(&mut state) as usize) % ids.len().max(1)).copied();
        match choice {
            0 | 1 => {
                let width = 320 + (random(&mut state) % 4) as i32 * 80;
                let height = 240 + (random(&mut state) % 3) as i32 * 80;
                let axis = if random(&mut state) & 1 == 0 { Axis::LeftRight } else { Axis::TopBottom };
                let _ = wm.open_tiled(MinSize::new(width, height), Some(axis));
            }
            2 => {
                let x = 100 + (random(&mut state) % 900) as i32;
                let y = 60 + (random(&mut state) % 400) as i32;
                let _ = wm.open_float(Rect::new(x, y, 300, 200), MIN_FLOAT);
            }
            3 => if let Some(id) = selected { let _ = wm.close(id); },
            4 => if let Some(id) = selected {
                let axis = if random(&mut state) & 1 == 0 { Axis::LeftRight } else { Axis::TopBottom };
                let delta = (random(&mut state) % 401) as i32 - 200;
                let _ = wm.resize_divider(id, axis, delta);
            },
            5 => if let Some(id) = selected {
                let min = MinSize::new(320 + (random(&mut state) % 6) as i32 * 64,
                    240 + (random(&mut state) % 4) as i32 * 48);
                let _ = wm.set_minimum(id, min);
            },
            6 => if let Some(id) = selected { let _ = wm.toggle_float(id); },
            7 => { let number = (random(&mut state) % WORKSPACES as u64 + 1) as u8;
                wm.switch_workspace(number).unwrap(); },
            8 => if let Some(id) = selected {
                let number = (random(&mut state) % WORKSPACES as u64 + 1) as u8;
                let _ = wm.move_to_workspace(id, number);
            },
            _ => {
                let (width, height) = if random(&mut state) & 1 == 0 { (1280, 800) } else { (1920, 1080) };
                let _ = wm.resize_output(width, height);
            }
        }
        assert_invariants(&wm);
    }
}


#[test]
fn menus_paint_monochrome_and_route_clicks() {
    use gfx::wm::PanelAction;
    let mut compositor = gfx::Compositor::new(1280, 800, gfx::BACKGROUND).unwrap();
    let mut wm = WindowManager::new(1280, 800).unwrap();
    let mut ui = OutputUi::new(&mut compositor).unwrap();

    ui.toggle_panel();
    assert!(ui.panel_open());
    assert!(ui.paint(&wm, &mut compositor));
    compositor.compose();
    // Performance row inside the quick-settings panel.
    assert_eq!(ui.action_at(960, 40 + 86 + 10), Some(PanelAction::Profile));
    // The quick-settings pill closes its own popup instead of just dismissing it.
    assert_eq!(ui.action_at(1180, 16), Some(PanelAction::Toggle));
    assert_eq!(ui.action_at(208, 16), Some(PanelAction::ToggleStart));
    // Volume minus and plus buttons.
    assert_eq!(ui.action_at(1280 - 8 - 360 + 360 - 96 + 4, 40 + 136 + 10), Some(PanelAction::VolumeDown));
    assert_eq!(ui.action_at(1280 - 8 - 360 + 360 - 48 + 4, 40 + 136 + 10), Some(PanelAction::VolumeUp));

    ui.toggle_start();
    assert!(ui.start_open());
    assert!(!ui.panel_open());
    assert!(ui.paint(&wm, &mut compositor));
    assert_eq!(ui.action_at(100, 36 + 64 + 10), Some(PanelAction::OpenTerminal));

    ui.open_context(300, 300);
    assert!(ui.context_open());
    assert!(ui.paint(&wm, &mut compositor));
    assert_eq!(ui.action_at(320, 300 + 8 + 10), Some(PanelAction::OpenTerminal));
    compositor.compose();

    // The whole composed frame, popups included, stays monochrome.
    for y in 0..800 {
        for x in 0..1280 {
            let pixel = compositor.back_pixel(x, y).unwrap();
            assert_eq!((pixel >> 16) & 255, (pixel >> 8) & 255);
            assert_eq!((pixel >> 8) & 255, pixel & 255);
        }
    }
}

#[test]
fn output_ui_paints_bar_and_focused_tile_boundary() {
    let mut compositor = gfx::Compositor::new(1280, 800, gfx::BACKGROUND).unwrap();
    let mut wm = WindowManager::new(1280, 800).unwrap();
    wm.open_tiled(tile_min(), None).unwrap();
    wm.open_tiled(tile_min(), None).unwrap();
    wm.open_tiled(tile_min(), None).unwrap();
    let mut ui = OutputUi::new(&mut compositor).unwrap();
    assert!(ui.paint(&wm, &mut compositor));
    compositor.compose();
    assert!(ui.paint(&wm, &mut compositor));
    assert_eq!(compositor.compose(), 0);
    assert_eq!(compositor.back_pixel(8, 30), Some(gfx::tokens::FOCUS));
    assert_eq!(compositor.back_pixel(640, 416), Some(gfx::tokens::FOCUS));
    assert_eq!(compositor.back_pixel(100, 200), Some(gfx::BACKGROUND));
    wm.switch_workspace(2).unwrap();
    assert!(ui.paint(&wm, &mut compositor));
    compositor.compose();
    assert_eq!(compositor.back_pixel(36, 30), Some(gfx::tokens::FOCUS));
    assert_eq!(compositor.back_pixel(640, 416), Some(gfx::BACKGROUND));
    for y in 0..800 {
        for x in 0..1280 {
            let pixel = compositor.back_pixel(x, y).unwrap();
            assert_eq!((pixel >> 16) & 255, (pixel >> 8) & 255);
            assert_eq!((pixel >> 8) & 255, pixel & 255);
        }
    }
}

#[test]
fn app_surfaces_follow_tiles_focus_workspaces_and_float_order() {
    let mut compositor = gfx::Compositor::new(1280, 800, gfx::BACKGROUND).unwrap();
    let mut host = AppHost::new(&mut compositor).unwrap();
    let terminal = host.open_tiled(&mut compositor, AppKind::Terminal, tile_min(), None).unwrap();
    let files = host.open_tiled(&mut compositor, AppKind::Files, tile_min(), None).unwrap();
    host.draw(&mut compositor, |kind, _, rect, _, surface| {
        let ink = if kind == AppKind::Terminal { 0xFF20_2020 } else { 0xFF40_4040 };
        surface.fill_rect(Rect::new(0, 0, rect.width, rect.height), ink);
    });
    compositor.compose();
    assert_eq!(compositor.back_pixel(100, 200), Some(0xFF20_2020));
    assert_eq!(compositor.back_pixel(1000, 200), Some(0xFF40_4040));
    let terminal_surface = compositor.surface(host.app(terminal).unwrap().surface).unwrap();
    assert_eq!(terminal_surface.clip, Rect::new(0, 32, 640, 768));
    assert_eq!(host.route(&mut compositor, InputEvent::PointerPress { x: 100, y: 200 })
        .unwrap().unwrap().id, terminal);
    let float = host.open_float(&mut compositor, AppKind::Settings,
        Rect::new(400, 216, 480, 400), MIN_FLOAT).unwrap();
    host.draw(&mut compositor, |kind, _, rect, _, surface| {
        if kind == AppKind::Settings {
            surface.fill_rect(Rect::new(0, 0, rect.width, rect.height), 0xFF80_8080);
        }
    });
    compositor.compose();
    assert_eq!(compositor.back_pixel(500, 300), Some(0xFF80_8080));
    assert_eq!(host.route(&mut compositor, InputEvent::PointerPress { x: 500, y: 300 })
        .unwrap().unwrap().id, float);
    host.switch_workspace(&mut compositor, 2).unwrap();
    assert!(host.route(&mut compositor, InputEvent::Key).unwrap().is_none());
    compositor.compose();
    assert_eq!(compositor.back_pixel(500, 300), Some(gfx::BACKGROUND));
    host.switch_workspace(&mut compositor, 1).unwrap();
    assert_eq!(host.route(&mut compositor, InputEvent::Key).unwrap().unwrap().id, float);
    host.close(&mut compositor, files).unwrap();
    assert_eq!(host.wm.layout().unwrap().rect(terminal), Some(Rect::new(0, 32, 1280, 768)));
}

#[test]
fn floating_terminal_keeps_work_area_margins_and_glass_layer() {
    let mut compositor = gfx::Compositor::new(1280, 800, gfx::BACKGROUND).unwrap();
    let mut host = AppHost::new(&mut compositor).unwrap();
    let terminal = host.open_tiled(&mut compositor, AppKind::Terminal, tile_min(), None).unwrap();
    host.wm.toggle_float(terminal).unwrap();
    host.wm.move_float(terminal, Rect::new(24, 56, 1232, 720)).unwrap();
    assert!(host.sync(&mut compositor));
    let layer = compositor.surface(host.app(terminal).unwrap().surface).unwrap();
    assert_eq!(layer.bounds(), Rect::new(24, 56, 1232, 720));
    assert_eq!(layer.clip, layer.bounds());
    assert!(layer.shadow);
    assert_eq!(layer.blur_radius, 24);
    assert_eq!(host.route(&mut compositor, InputEvent::Key).unwrap().unwrap().id, terminal);
}

#[test]
fn independent_outputs_keep_workspaces_and_pointer_selects_active() {
    let mut wm = WindowManager::new(1280, 800).unwrap();
    wm.add_output(1, Rect::new(1280, 0, 1024, 768)).unwrap();
    assert_eq!(wm.add_output(1, Rect::new(0, 0, 100, 100)), Err(WmError::InvalidOutput));
    let left = wm.open_tiled(tile_min(), None).unwrap();
    wm.switch_workspace(2).unwrap();
    let left_two = wm.open_tiled(tile_min(), None).unwrap();
    assert_eq!(wm.layout().unwrap().rect(left), None);
    assert_eq!(wm.layout().unwrap().rect(left_two), Some(Rect::new(0, 32, 1280, 768)));

    // A pointer click on the second output makes it active and leaves the
    // first output's active workspace untouched.
    assert_eq!(wm.click(1500, 100).unwrap(), None);
    assert_eq!(wm.active_output(), 1);
    assert_eq!(wm.active_workspace(), 1);
    let right = wm.open_tiled(tile_min(), None).unwrap();
    assert_eq!(wm.layout().unwrap().rect(right), Some(Rect::new(1280, 32, 1024, 736)));
    assert_eq!(wm.output_layout(1).unwrap().output, 1);
    assert_eq!(wm.window_output(right), Some(1));
    assert_eq!(wm.visible_rect(right), Some(Rect::new(1280, 32, 1024, 736)));
    wm.switch_workspace(2).unwrap();
    assert_eq!(wm.focused(), None);
    assert_eq!(wm.visible_rect(right), None);
    wm.switch_workspace(1).unwrap();
    assert_eq!(wm.focused(), Some(right));
    assert_eq!(wm.cycle_output(true), None);
    assert_eq!(wm.cycle_output(false), Some(0));
    assert_eq!(wm.active_workspace(), 2);
    assert_eq!(wm.focused(), Some(left_two));
    assert_eq!(wm.click(100, 100).unwrap(), Some(left_two));
    let layout = wm.layout().unwrap();
    assert_partition(&layout);
}

#[test]
fn output_disconnect_migrates_every_workspace_clamps_floats_and_keeps_focus() {
    let mut wm = WindowManager::new(1280, 800).unwrap();
    wm.add_output(1, Rect::new(1280, 0, 1024, 768)).unwrap();
    let kept = wm.open_tiled(tile_min(), None).unwrap();
    wm.set_active_output(1).unwrap();
    let a = wm.open_tiled(tile_min(), None).unwrap();
    let b = wm.open_tiled(tile_min(), Some(Axis::LeftRight)).unwrap();
    let floating = wm.open_float(Rect::new(1700, 400, 480, 400), MIN_FLOAT).unwrap();
    wm.move_to_workspace(a, 2).unwrap();
    wm.switch_workspace(2).unwrap();
    let g = wm.open_float(Rect::new(1900, 500, 400, 300), MIN_FLOAT).unwrap();
    wm.switch_workspace(1).unwrap();
    let before_ids = wm.ids();
    assert_eq!(wm.focused(), Some(floating));

    wm.remove_output(1).unwrap();
    assert_eq!(wm.outputs().len(), 1);
    assert_eq!(wm.active_output(), 0);
    // The output that stayed keeps its own focus; the migrated windows are
    // all present, none dropped.
    assert_eq!(wm.focused(), Some(kept));
    let mut after_ids = wm.ids();
    let mut before_sorted = before_ids.clone();
    let mut after_sorted = after_ids.clone();
    before_sorted.sort();
    after_sorted.sort();
    assert_eq!(after_sorted, before_sorted);
    assert!(!after_ids.is_empty());
    after_ids.clear();

    let work = wm.work_area();
    let layout = wm.layout().unwrap();
    let order: Vec<WindowId> = layout.tiles.iter().map(|tile| tile.id).collect();
    assert_eq!(order, vec![kept, b]);
    let float_rect = layout.rect(floating).unwrap();
    assert!(work.contains_rect(&float_rect), "float must be clamped into the remaining work area");
    assert_eq!(float_rect.width, 480);
    wm.switch_workspace(2).unwrap();
    let layout_two = wm.layout().unwrap();
    assert_eq!(layout_two.tiles.iter().map(|tile| tile.id).collect::<Vec<_>>(), vec![a]);
    let g_rect = layout_two.rect(g).unwrap();
    assert!(wm.work_area().contains_rect(&g_rect));
    assert_eq!(wm.remove_output(0), Err(WmError::InvalidOutput));

    // Reconnecting an output restores it without stealing the active output.
    wm.add_output(2, Rect::new(1280, 0, 1024, 768)).unwrap();
    assert_eq!(wm.active_output(), 0);
    assert_eq!(wm.active_workspace(), 2);
    assert_eq!(wm.focused(), Some(g));
    wm.set_active_output(2).unwrap();
    assert_eq!(wm.focused(), None);
    let fresh = wm.open_tiled(tile_min(), None).unwrap();
    assert_eq!(wm.layout().unwrap().rect(fresh), Some(Rect::new(1280, 32, 1024, 736)));
    wm.remove_output(2).unwrap();
    assert_eq!(wm.focused(), Some(g));
}

#[test]
fn app_host_syncs_canvas_bars_and_surfaces_for_two_outputs() {
    let mut compositor = gfx::Compositor::new(1280, 800, gfx::BACKGROUND).unwrap();
    let mut host = AppHost::new(&mut compositor).unwrap();
    let left = host.open_tiled(&mut compositor, AppKind::Terminal, tile_min(), None).unwrap();
    host.add_output(&mut compositor, 1, Rect::new(1280, 0, 1024, 768)).unwrap();
    assert_eq!(compositor.width(), 2304);
    assert_eq!(compositor.height(), 800);
    let ui = host.ui.surface();
    assert_eq!(compositor.surface(ui).unwrap().width, 2304);
    // Both output bars are painted, and the second one starts at x=1280.
    host.draw(&mut compositor, |_, _, rect, _, surface| {
        surface.fill_rect(Rect::new(0, 0, rect.width, rect.height), 0xFF20_2020);
    });
    compositor.compose();
    assert_eq!(compositor.back_pixel(8, 30), Some(gfx::tokens::FOCUS));
    assert_eq!(compositor.back_pixel(1280 + 8, 30), Some(gfx::tokens::FOCUS));
    assert_eq!(compositor.back_pixel(1300, 200), Some(gfx::BACKGROUND));

    // Clicking the second output switches active output; the new window is
    // created there while the left window stays on the left.
    assert!(host.route(&mut compositor, InputEvent::PointerPress { x: 1500, y: 100 }).unwrap().is_none());
    assert_eq!(host.wm.active_output(), 1);
    let right = host.open_tiled(&mut compositor, AppKind::Files, tile_min(), None).unwrap();
    assert_eq!(host.wm.visible_rect(right), Some(Rect::new(1280, 32, 1024, 736)));
    assert_eq!(host.wm.visible_rect(left), Some(Rect::new(0, 32, 1280, 768)));
    host.draw(&mut compositor, |kind, _, rect, _, surface| {
        let ink = if kind == AppKind::Terminal { 0xFF20_2020 } else { 0xFF60_6060 };
        surface.fill_rect(Rect::new(0, 0, rect.width, rect.height), ink);
    });
    assert!(compositor.compose() > 0);
    assert_eq!(compositor.back_pixel(100, 200), Some(0xFF20_2020));
    assert_eq!(compositor.back_pixel(1500, 200), Some(0xFF60_6060));

    // Disconnecting the second output migrates its window and shrinks the
    // canvas back to the remaining output.
    host.remove_output(&mut compositor, 1).unwrap();
    assert_eq!(compositor.width(), 1280);
    assert_eq!(compositor.height(), 800);
    assert_eq!(host.wm.active_output(), 0);
    assert!(host.wm.visible_rect(right).is_some());
    host.draw(&mut compositor, |_, _, rect, _, surface| {
        surface.fill_rect(Rect::new(0, 0, rect.width, rect.height), 0xFF40_4040);
    });
    assert!(compositor.compose() > 0);
    assert_eq!(compositor.back_pixel(100, 200), Some(0xFF40_4040));
    for y in 0..800 {
        for x in 0..1280 {
            let pixel = compositor.back_pixel(x, y).unwrap();
            assert_eq!((pixel >> 16) & 255, (pixel >> 8) & 255);
            assert_eq!((pixel >> 8) & 255, pixel & 255);
        }
    }
}

#[test]
fn output_rect_move_and_mode_change_keep_floats_inside_their_output() {
    let mut wm = WindowManager::new(1024, 768).unwrap();
    wm.add_output(1, Rect::new(1024, 0, 1024, 768)).unwrap();
    wm.set_active_output(1).unwrap();
    let tile = wm.open_tiled(tile_min(), None).unwrap();
    let floating = wm.open_float(Rect::new(1600, 300, 400, 300), MIN_FLOAT).unwrap();
    assert_eq!(wm.visible_rect(tile), Some(Rect::new(1024, 32, 1024, 736)));
    assert_eq!(wm.visible_rect(floating), Some(Rect::new(1600, 300, 400, 300)));
    // Grow the second output to 1280x800 and move it to the origin.
    wm.set_output_rect(1, Rect::new(0, 0, 1280, 800)).unwrap();
    assert_eq!(wm.visible_rect(tile), Some(Rect::new(0, 32, 1280, 768)));
    let rect = wm.visible_rect(floating).unwrap();
    assert!(wm.work_area().contains_rect(&rect));
    // A shrink that cannot fit the float is refused without touching state.
    let before = wm.clone();
    assert_eq!(wm.set_output_rect(1, Rect::new(0, 0, 200, 180)), Err(WmError::NoSpace));
    assert_eq!(wm, before);
}

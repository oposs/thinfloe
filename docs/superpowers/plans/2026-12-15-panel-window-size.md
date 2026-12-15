# Panel window size Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Settings and FloeStore windows without the log, never wider than their page.

**Architecture:** `ui.rs` drops `panel_layout` and gives the page the whole window; it exports `PANEL_MAX_W`. `app.rs` gets a pure `panel_bounds(ppp, monitor_px)`, uses it in `first_size`/`create_win` and re-applies it in `Win::apply_scale`.

**Tech Stack:** Rust, egui 0.38, winit 0.30 (Wayland, labwc).

**Spec:** docs/superpowers/specs/2026-12-15-panel-window-size-design.md

## Global Constraints
- Largest width `PANEL_MAX_W = GROUP_W + 2.0 * GAP` points; no largest height (0 to the compositor).
- Builds and tests with at most 4 cores (`flock -o /scratch/oetiker/claude-tmp/dbrrg-build.lock make …`).
- A CHANGES.d fragment (product change).

## Review Focus
- A monitor narrower than PANEL_MAX_W: first width and smallest width never exceed the monitor.
- A kept size wider than PANEL_MAX_W (from before the upgrade in the same session cannot happen, but a scale change can): cut to the largest width.
- Scale 2 (HiDPI): the pixel bounds scale with ppp.
- The Status tab preview and every tab still fit at PANEL_MIN_W x PANEL_MIN_H (existing `settings_fits_the_smallest_panel`, `floestore_fits_the_smallest_panel`).
- No redraw loop: bounds are sent only when they change.

---

### Task 1: Page takes the whole window (ui.rs)
**Files:** Modify `src/thinfloe-menu/src/ui.rs` (`panel_layout`, `draw_settings_window`, `draw_store_window`, test `the_panel_layout_puts_the_log_at_the_foot`).
**Produces:** `pub const PANEL_MAX_W: f32` in ui.rs.
- [ ] Replace the log test by `panel_windows_draw_no_log`: draw Settings and FloeStore windows with a log line in `menu.log`; assert the line's text is absent.
- [ ] Run it, see it fail.
- [ ] Remove `panel_layout`; pass `ui.max_rect()` as the area; add `PANEL_MAX_W`.
- [ ] Run `make test-menu`; pass.

### Task 2: Window bounds (app.rs)
**Files:** Modify `src/thinfloe-menu/src/app.rs` (`first_size`, `create_win`, `Win`, `Win::apply_scale`, tests).
**Consumes:** `ui::PANEL_MAX_W`.
**Produces:** `fn panel_bounds(ppp: f32, monitor_px: Option<(u32, u32)>) -> (PhysicalSize<u32>, PhysicalSize<u32>)` (smallest, largest; largest height 0).
- [ ] Tests: `panel_bounds_cap_the_width_only` (ppp 1 and 2: max width = ceil(PANEL_MAX_W*ppp), max height 0, min = PANEL_MIN px cut to the monitor); extend `first_size_is_seventy_percent_within_bounds`: (1920,1080) at 1.0 gives (921, 756); kept (1600, 900) gives (921, 900).
- [ ] Implement; `Win` gets `bounds: Option<(PhysicalSize<u32>, PhysicalSize<u32>)>`; `apply_scale` sets min/max for panels when they differ from `bounds`, before its early return.
- [ ] `make test-menu`, `make test-unit`; then VM check that the drag stops at the largest width.
- [ ] CHANGES.d fragment; commit.

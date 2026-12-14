# Menu Panel Windows Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Settings and FloeStore open in normal labwc windows of their own above other programs; the end-of-session and Eject dialogs open in an always-on-top window; the grid stays the bottom desktop.

**Architecture:** `Menu` stops having a `screen`; it says which windows it wants (`Menu::windows_wanted`). `App` (`app.rs`) keeps one `Win` per open window, each with its own egui `Context`, softbuffer surface, canvas, damage tracker and scale, and after every event reconciles the open windows with the wanted ones. `ui.rs` gets one entry point per window kind. A wanted window that is already open is raised through the foreign-toplevel handle (`Windows::restore`).

**Tech Stack:** Rust, winit 0.30, softbuffer 0.4, egui/egui-winit 0.38, shadcn-egui (lyra), labwc 0.9.3 window rules, wayland-client (foreign toplevel).

**Spec:** `docs/superpowers/specs/2026-12-14-menu-panel-windows-design.md`. Plan 1 (`2026-12-14-settings-apply-rule.md`) lands first on the same branch.

## Global Constraints

- One process, one event loop; no wgpu, glow or eframe (CPU drawing).
- app_ids: grid `thinfloe-menu` (unchanged), `thinfloe-settings`, `thinfloe-floestore`, `thinfloe-dialog`. Titles: "Settings", "FloeStore", dialog: the dialog's heading.
- A Settings, FloeStore or dialog window maps only as the result of a click or key in a menu window (patch 0003 protects only always-on-bottom views). The add-on retry question stays in the grid window.
- First size: 70 % of width and height of the monitor the window opens on, never below the minimum (Task 3); a resize is remembered in memory for the session only. Position: labwc's placement, never set by the menu.
- No new labwc keybinding and no labwc patch. `rc.xml` gains only the dialog rule.
- UI colours from the theme, sizes from `brand.rs`; `ui_code_has_no_style_literals` passes.
- cargo with `CARGO_BUILD_JOBS=4`; builds with `flock -o /scratch/oetiker/claude-tmp/dbrrg-build.lock make VERSION=<own> …`; no `/tmp`.
- The menu still saves before it exits 0, 10 or 11; no window outlives the process.

## Review Focus

- A tile clicked while its window is minimized: it must come back, not open a second copy. (Task 1 test `a_second_click_raises_and_never_opens_twice`, Task 4 runtime case.)
- Restart clicked on the grid while Settings has a fixed address typed: Settings closes, the draft goes, the dialog shows above every window. (Task 1 test `ending_closes_the_panels_and_drops_drafts`.)
- The menu window is replaced (monitor change, `menu_move`) while Settings is open: Settings stays open and keeps its state. (Task 3 test `replacing_the_grid_keeps_the_panels`.)
- A panel dragged to a monitor of another density: it takes that monitor's scale. (Task 3: `Win::apply_scale` per window; checked by hand on two monitors, no runtime case.)
- The title bar's close on Settings with a Network change running: the window closes; the change runs on and Log out/Restart still wait for it ("Network settings are being applied"). (Task 1 test `closing_settings_while_applying_keeps_the_job`.)

---

### Task 1: Window kinds and the wanted set in `Menu`

**Files:**
- Create: `src/thinfloe-menu/src/winkind.rs` (add `pub mod winkind;` in `lib.rs`)
- Modify: `src/thinfloe-menu/src/menu.rs` (`Screen` at 244 and every use: writes 823, 1107, 1337, 1358; reads 767, 805, 1052, 1081, 1168-1169, 1295, 1328, 2211, 2242; `activate` 1362; `can_activate` 1291; `dialog` 1263; `offer_retry` 1167; `open_packages` 1327; `open_store` 1336; `show_settings` 1357; `begin_ending` 1610), `src/thinfloe-menu/src/app.rs` (`upgrade_wake`, `network_wake` read `menu.screen`)

**Interfaces:**
- Produces:
  - `pub enum WinKind { Grid, Settings, FloeStore, Dialog }` (`Clone, Copy, Debug, PartialEq, Eq, Hash`) with `pub fn app_id(self) -> &'static str` and `pub fn title(self) -> &'static str` (Grid `"thinfloe-menu"` as today; `"Settings"`; `"FloeStore"`; Dialog `""`, its title comes from `ui::dialog_title` in Task 3).
  - `pub struct Wanted { pub settings: bool, pub store: bool, pub dialog: bool }` (`Clone, Copy, Debug, PartialEq, Eq, Default`) in `winkind.rs`.
  - `Menu::windows_wanted(&self) -> Wanted`: `settings` = Settings open, `store` = FloeStore open, `dialog` = `logout.is_some() || eject.panel_open`.
  - `Menu.settings_open: bool`, `Menu.store_open: bool` replace `Menu.screen`; `Screen` is removed.
  - `Effect::Raise(WinKind)` (new variant of `menu::Effect`).
- Rules:
  - `activate` on the Settings tile: closed -> `settings_open = true`, tab Network (as `show_settings` now); open -> `Some(Effect::Raise(WinKind::Settings))`. Same for FloeStore (`open_store`, `open_packages` switch an open store to the Apps tab and raise).
  - `can_activate`: `!self.dialog() && usable && visible` (no screen test).
  - Settings Back / store Back (`SettingsEvent::Back`, `Request::Leave`): close only that window; the rest of today's Back stays (drop network draft, `offer_retry`).
  - `begin_ending`: closes Settings and FloeStore as Back does (draft dropped), then today's logic.
  - `offer_retry`: no screen condition (the grid is always shown); keep the other guards.
  - `network_wake`/`upgrade_wake` and `2211`/`2242` read `settings_open`/`store_open` instead of the screen (Task 4 adds the shown-ness of the window).

- [ ] **Step 1: Write the failing tests in `menu.rs`**

```rust
#[test]
fn a_second_click_raises_and_never_opens_twice() {
    // activate(settings tile) -> None, windows_wanted().settings
    // activate(settings tile) again -> Some(Effect::Raise(WinKind::Settings)), still one wanted
    // same for the FloeStore tile -> Raise(WinKind::FloeStore)
}
#[test]
fn tiles_work_while_a_panel_is_open() { /* settings_open; can_activate(a Run tile) == true */ }
#[test]
fn a_dialog_wants_the_dialog_window_and_blocks_tiles() { /* logout = Some(Confirm) -> wanted.dialog; can_activate false */ }
#[test]
fn ending_closes_the_panels_and_drops_drafts() {
    // settings_open, network draft (WiredMode(true)) ; activate(Restart tile)
    // -> !settings_open, !store_open, network.wired_form() == saved form, logout == Some(Confirm) or ending started
}
#[test]
fn closing_settings_while_applying_keeps_the_job() {
    // start a network change (network.applying()), SettingsEvent::Back -> !settings_open, network.applying() still true
}
#[test]
fn the_update_mark_switches_an_open_store_to_apps_and_raises() { /* store_open on ThinFloe tab; open_packages -> Raise(FloeStore), store_tab == Apps */ }
#[test]
fn the_retry_question_is_offered_while_settings_is_open() { /* settings_open; offer_retry path -> retry.is_some() */ }
```
Update existing tests that set `m.screen = Screen::…` to set `settings_open`/`store_open`.

- [ ] **Step 2: Run them and see them fail**

Run: `cd src/thinfloe-menu && CARGO_BUILD_JOBS=4 cargo test --lib menu::`
Expected: compile errors (`WinKind`, `windows_wanted`, `settings_open`).

- [ ] **Step 3: Implement** `winkind.rs` and the `Menu` changes above. `app.rs` keeps compiling with one window: draw Settings/FloeStore in the grid window when `settings_open`/`store_open` (temporary; Tasks 2 and 3 replace it) and treat `Effect::Raise` as a no-op.

- [ ] **Step 4: Run** `make test-menu`. Expected: PASS.

- [ ] **Step 5: Commit** — `git commit -m "menu: say which windows it wants instead of one screen"`

### Task 2: One ui entry point per window kind

**Files:**
- Modify: `src/thinfloe-menu/src/ui.rs` (`show` 591, `show_screen` 845, `layout` 286, `show_settings` call at 861, FloeStore at 871, `show_log` 1543, test helpers `settings_shapes` 4337, `open_settings` 4355, `open_apps` 4363, `upgrade_frame`/`upgrade_shapes` 7601, `dialog_shapes` 6539, `click_labels` 5582, `click_text` 7798), `src/thinfloe-menu/src/brand.rs` (new constants)

**Interfaces:**
- Consumes: `WinKind`, `Menu.settings_open/store_open` (Task 1).
- Produces (all `(ui: &mut Ui, menu: &Menu, icons: &[Option<Icon>], chrome: &Chrome, now: Instant) -> Option<UiEvent>`):
  - `pub fn show_grid`: today's `show_screen` grid branch (header, tiles, strip, status, log) plus, over it, the retry question (`menu.retry`) as today. No Settings/FloeStore/Logout drawing.
  - `pub fn show_settings_window`: background fill, `show_settings` in the area above the log, `show_log` at the foot, and the Screen tab's "Keep this arrangement?" (`monitors_ui::keep_dialog`) over it. No header, no status, no strip. Back button stays.
  - `pub fn show_store_window`: background fill, `floestore_ui::show`, `show_log` at the foot.
  - `pub fn show_dialog_window`: the `Logout::*` arms of `show` and `eject_ui::show`, drawn to fill the window (no dimmed backdrop, no `ui::dialog` overlay frame needed beyond the card).
  - `pub fn show_window(kind: WinKind, ui, menu, icons, chrome, now) -> Option<UiEvent>` dispatching to the four.
  - `pub fn panel_layout(rect: Rect) -> (Rect /*area*/, Rect /*log*/)` with `brand::LOG_MIN_ROWS`-based log height as `layout` uses.
  - `brand::PANEL_MIN_W`, `brand::PANEL_MIN_H` (points): the smallest size at which Settings and FloeStore draw every control (start from the 700-point narrow Settings test; set by Step 1's test), `brand::DIALOG_W` (points; the width `ui::dialog` cards use today).
  - `pub fn dialog_title(menu: &Menu) -> Option<String>`: the heading the dialog window shows (the `dialog(ui, title, …)` titles of `show`), used as the window title.
- `show` and `show_screen` are removed; `app.rs` calls `show_window` (Task 4). Until then Task 1's temporary path calls `show_grid` then `show_settings_window` etc. in one window.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn settings_fits_the_smallest_panel() {
    // every tab of open_settings() at (PANEL_MIN_W, PANEL_MIN_H): no text rect outside the window, every tab label drawn
}
#[test]
fn floestore_fits_the_smallest_panel() { /* open_apps() and the ThinFloe tab at PANEL_MIN size */ }
#[test]
fn the_grid_draws_no_settings_and_no_dialog() { /* settings_open + logout Confirm: show_grid shapes hold tiles, no "Back", no "Stay" */ }
#[test]
fn the_settings_window_has_its_log_and_no_header() { /* log row text drawn; host name of the header not drawn */ }
#[test]
fn the_dialog_window_names_its_dialog() { /* logout Confirm for Reboot -> dialog_title == Some(<today's Confirm title>) */ }
```
Port the existing helpers: `settings_shapes`, `upgrade_shapes`, `click_labels*`, `click_text` call `show_window` with the kind the menu state implies; `dialog_shapes` uses `WinKind::Dialog` at (`DIALOG_W`, 400).

- [ ] **Step 2: Run them and see them fail** — `cd src/thinfloe-menu && CARGO_BUILD_JOBS=4 cargo test --lib ui::`

- [ ] **Step 3: Implement** the split. Then lower `PANEL_MIN_W/H` until `settings_fits_the_smallest_panel` and `floestore_fits_the_smallest_panel` would fail, and keep the last passing value.

- [ ] **Step 4: Run** `make test-menu`. Expected: PASS.

- [ ] **Step 5: Commit** — `git commit -m "ui: one entry point per menu window"`

### Task 3: `App` holds a set of windows

**Files:**
- Modify: `src/thinfloe-menu/src/app.rs` (`Live` 136, `App` 167, `run` 427/432, `create_live` 1744, `replace_window` 1801, `sync_menu_output` 1836, `redraw` 1442-1655, `run_passes` 1687, `handle` 1657, `apply` 1399, `apply_scale` 1178, `needs_backdrop` 1706, `freeze_changes` 1712, `resumed` 1899, `new_events` 1946, `user_event` 1965, `windows_changed` 1879, `window_event` 2010), `src/thinfloe-menu/src/windows.rs`

**Interfaces:**
- Consumes: `WinKind`, `Wanted`, `Menu::windows_wanted`, `Effect::Raise` (Task 1); `ui::show_window`, `ui::dialog_title`, `brand::PANEL_MIN_W/H`, `brand::DIALOG_W` (Task 2).
- Produces:
  - `struct Win` = today's `Live` plus `kind: WinKind` and `ctx: egui::Context` (one context per window, `brand::apply` on each; zoom per window).
  - `App.wins: Vec<Win>` replaces `App.live` and `App.ctx`; the grid is the `Win` with `kind == Grid`.
  - `fn window_plan(wanted: Wanted, open: &[WinKind]) -> (Vec<WinKind>, Vec<WinKind>)`: (to open, to close); Grid is never in either.
  - `fn first_size(monitor_px: (u32, u32), scale: f32, kept: Option<(u32, u32)>) -> (u32, u32)` (physical px): `kept` if any, else 70 % of each side, never below `PANEL_MIN_* × scale`, never above the monitor.
  - `App.kept_sizes: HashMap<WinKind, (u32, u32)>` (session only; updated on `Resized` of Settings/FloeStore).
  - `fn reconcile(&mut self, event_loop: &ActiveEventLoop)`, called after every `apply`: opens/closes per `window_plan`.
  - `Windows::find_app_id(&self, app_id: &str) -> Option<u64>` in `windows.rs` (the first entry with that app_id; `Tracker::all` already lists every app_id but `thinfloe-menu`).
  - `Effect::Raise(kind)` in `apply`: `windows.find_app_id(kind.app_id())` then `Windows::restore(id)`; Warn in the log when either fails.
- Window attributes: Settings/FloeStore: `with_title(kind.title())`, `with_name(kind.app_id(), "")`, decorations on (labwc draws the title bar), `with_inner_size(first_size(..))`, `with_min_inner_size(PANEL_MIN × scale)`. Dialog: `with_name("thinfloe-dialog", "")`, title `dialog_title`, `with_inner_size((DIALOG_W × scale, measured))`: after the first pass, `request_inner_size` to the height of the drawn content (`Ui::min_rect`), resizable off.
- `window_event` routes by `WindowId` to its `Win`. `CloseRequested` on Settings -> `UiEvent::Settings(SettingsEvent::Back)`, on FloeStore -> `UiEvent::Store(StoreEvent::Back)`, on Dialog: ignored (the dialog's buttons decide). `refuses_input` and the wake guard (`self.wake.filter`) apply to every window. While `windows_wanted().dialog`, input events (`is_input`) to the Grid, Settings and FloeStore windows are dropped (spec: a dialog blocks the other menu windows; they keep drawing). Test: `input_is_dropped_beside_a_dialog` on a pure `fn takes_input(kind: WinKind, wanted: Wanted, refuses: bool) -> bool`.
- `replace_window` replaces only the grid `Win`.
- `needs_backdrop`, `freeze_changes`, `App.frozen` and `canvas.freeze_dimmed` use go (tests at 2168, 2181 removed).
- `covered`/`shown`: per `Win`. `self.shown` (the add-on poll) is true while any window is shown; `network_wake` and `upgrade_wake` use the Settings/FloeStore window's shown-ness; samplers and `chrome.covered` follow the grid.
- Debug lines carry the kind: `thinfloe-menu[grid]: configure …`, `…[settings]…`, `covered`/`uncovered`, `window replaced`, plus `thinfloe-menu[<kind>]: opened` / `closed`.

- [ ] **Step 1: Write the failing tests in `app.rs`**

```rust
#[test]
fn window_plan_opens_and_closes_what_is_wanted() {
    let w = Wanted { settings: true, store: false, dialog: true };
    assert_eq!(window_plan(w, &[WinKind::Grid, WinKind::FloeStore]),
               (vec![WinKind::Settings, WinKind::Dialog], vec![WinKind::FloeStore]));
    assert_eq!(window_plan(Wanted::default(), &[WinKind::Grid]), (vec![], vec![]));
}
#[test]
fn first_size_is_seventy_percent_within_bounds() {
    assert_eq!(first_size((1920, 1080), 1.0, None), (1344, 756));
    assert_eq!(first_size((1920, 1080), 1.0, Some((800, 600))), (800, 600));
    // a small monitor: never below PANEL_MIN × scale, never above the monitor
}
#[test]
fn replacing_the_grid_keeps_the_panels() { /* window_plan after a grid replace leaves Settings in "open"; pure test on the plan + kinds list */ }
```
`windows.rs`: `find_app_id_finds_a_listed_window` (with the `Tracker` test helpers at 317-380).

- [ ] **Step 2: Run them and see them fail** — `cd src/thinfloe-menu && CARGO_BUILD_JOBS=4 cargo test --lib app:: windows::`

- [ ] **Step 3: Implement** `Win`, the window set, routing, per-window scale (`apply_scale` becomes `Win::apply_scale(&mut self, …)`; the scale file and `menu_is_on` stay the grid's), `reconcile`, `Effect::Raise`, and remove Task 1's temporary one-window path.

- [ ] **Step 4: Run** `make test-menu`. Expected: PASS.

- [ ] **Step 5: Commit** — `git commit -m "menu: one window per panel, reconciled with what the menu wants"`

### Task 4: labwc rule, runtime tests, docs, changelog

**Files:**
- Modify: `overlay/etc/thinfloe/labwc/rc.xml` (`<windowRules>`), `test/runtime/test-labwc-runtime.sh` (greps of `configure`, `covered`, `window replaced` at 357-394, 588-651, 815, 911-960; new case), `test/integration/test-labwc-config-merge.sh` if it pins the rule list, `docs/notes/menu.md`, `CLAUDE.md` (Menu rules), `docs/notes/history-of-constraints.md` only if a constraint text names the single window
- Create: `CHANGES.d/changed/<name per CHANGES.d/README.md>.md`

**Interfaces:**
- Consumes: app_ids and debug lines from Task 3.
- rc.xml rule:

```xml
<windowRule identifier="thinfloe-dialog" skipTaskbar="yes" serverDecoration="no">
  <action name="ToggleAlwaysOnTop" />
</windowRule>
```

- [ ] **Step 1: Adjust the existing runtime greps** to the tagged debug lines (`thinfloe-menu[grid]: …`).

- [ ] **Step 2: Add `run_panel_case`** to `test-labwc-runtime.sh` (same `podman run … labwc -S` pattern and `wait_for`/`click` helpers):
  1. `foot sleep 60` windowed; click the Settings tile (its coordinates from the menu's `tile` debug line, as `run_wake_click_case` finds tiles).
  2. Expect `thinfloe-menu[settings]: opened` and `wlrctl toplevel find app_id:thinfloe-settings state:active`.
  3. `wlrctl toplevel focus app_id:foot` -> foot active; click the Settings tile again -> settings active again, still one `thinfloe-settings` in `thinfloe-menu --windows`.
  4. `wlrctl toplevel minimize app_id:thinfloe-settings` -> a `folded:` line names "Settings"; `thinfloe-menu --unfold` restores it.
  5. Click Restart -> `app_id:thinfloe-dialog` present; `wlrctl toplevel focus app_id:foot`; a `grim` pixel at the dialog centre still shows the dialog fill (`px.py`), and no `thinfloe-settings` window remains.
  6. Escape/Stay -> `thinfloe-menu[dialog]: closed`.
  And a fullscreen variant: `foot -F` active, then `TF_MENU_DEBUG_MOVE` replace as in `run_focus_case`: foot stays active (unchanged expectation).

- [ ] **Step 3: Run** `flock -o /scratch/oetiker/claude-tmp/dbrrg-build.lock make VERSION=panels test-runtime`. Expected: all cases pass, `run_panel_case` included.

- [ ] **Step 4: Docs.** `docs/notes/menu.md`: "Window rules and folded windows" names the four app_ids, the dialog rule, that panels map only on user input, that Settings/FloeStore show as chips when minimized, the 70 % first size and session-only size memory, labwc placement. `CLAUDE.md` Menu rules: one line: "Settings, FloeStore and the dialogs are windows of their own (`thinfloe-settings`, `thinfloe-floestore`, `thinfloe-dialog`, the last always on top); a menu window maps only in answer to input in a menu window, never on its own (patch 0003 protects only the bottom grid). Guard: `test-labwc-runtime.sh`."

- [ ] **Step 5: Changelog fragment** (`changed/`): "Settings and FloeStore open in windows of their own above other programs, with a title bar to move, resize, minimize and close them; the other windows stay visible and usable. The Restart, Power off, Log out and Eject dialogs stay above every window. A tile whose window is already open brings that window to the front."

- [ ] **Step 6: Full gates** (CLAUDE.md Workflow): `make test-unit`, `make test`, `make test-runtime`, `make qemu-smoke`. Expected: all pass (the veth tests in `src/thinfloe-share/tests/veth.rs` fail on the dev host before this branch too; report them, do not count them as this branch's).

- [ ] **Step 7: Commit** — `git commit -m "Panels as windows: labwc dialog rule, runtime case, docs"`

# FloeStore Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One tile, FloeStore, opens one screen with two tabs: ThinFloe (the old Upgrade screen) and Apps (the old Settings → Packages tab).

**Architecture:** `Screen::Upgrade` becomes `Screen::FloeStore` with a `StoreTab`. The model (`menu.rs`) owns tab choice and event gating; a new `floestore_ui.rs` draws header, tab bar and body, reusing the body of `upgrade_ui::show` and the moved `packages_tab`. Settings loses its Packages tab.

**Tech Stack:** Rust, egui with shadcn-egui (lyra), the menu crate `src/thinfloe-menu`.

**Spec:** [docs/superpowers/specs/2026-12-04-floestore-design.md](../specs/2026-12-04-floestore-design.md)

Worktree: `/scratch/oetiker/claude-worktrees/thinfloe-floestore`, branch `feat/floestore`.

## Global Constraints

- Tile file stays `overlay/etc/thinfloe/menu/50-upgrade-image.desktop` with `X-TF-Action=upgrade`; `Action::Upgrade` keeps its name.
- Tile text: `Name=FloeStore`; tab labels exactly `ThinFloe` and `Apps`; screen title `FloeStore`.
- Netboot line, exact: `This machine boots from the network; its server provides the system.`
- Icon: Lucide `circle-fading-arrow-up.svg` in `src/thinfloe-menu/icons/`, `Icon=circle-fading-arrow-up`.
- UI code: colours from the theme, sizes from `brand.rs` (`ui_code_has_no_style_literals`); nothing rounded.
- Never SIGKILL a write; the write's pgid handling and `Request::Stop` stay as they are.
- Max 4 cores for builds and tests; `flock -o /scratch/oetiker/claude-tmp/dbrrg-build.lock make VERSION=floestore …` for image targets.

## Review Focus

1. A stick write runs and the person switches to Apps: the write keeps running, Stop still works when they switch back, the log stays big (`small_log` false off the ThinFloe tab). Test in Task 2.
2. Netboot: the tile shows, opening it starts no `thinfloe-upgrade check`/drive job and no drive poll wake. Test in Task 1 and 2.
3. An Apps click (Install now, Update now, Check now) while a dialog or logout is up does nothing, as today. Test in Task 1.
4. Leaving Settings on the Network tab via Back still commits the lookup address (Settings now opens on Network). Existing test kept green in Task 1.
5. The Retry question over the grid keeps waiting while FloeStore is open on either tab (old rule: `screen == Screen::Upgrade`). Test in Task 1.

---

### Task 1: Model: FloeStore screen, tabs, events

**Files:**
- Create: `src/thinfloe-menu/src/floestore.rs` (`StoreTab`, `AppsEvent`, `StoreEvent`; register in `lib.rs`)
- Modify: `src/thinfloe-menu/src/menu.rs` (`Screen`, `activate`, `visible`, `open_packages`, `show_packages`, `settings`, `upgrade_event`, retry rule at :1050, poll at :2065, `settings_tab` default)
- Modify: `src/thinfloe-menu/src/settings.rs` (drop `SettingsTab::Packages`, `ALL` becomes 6 entries; move `CheckNow`, `InstallNow(String)`, `UpdateNow(String)` out of `SettingsEvent`)
- Modify: `src/thinfloe-menu/src/app.rs` (dispatch)
- Test: `menu.rs` tests module; existing tests that use `Screen::Upgrade`/`SettingsTab::Packages` are moved, not deleted.

**Interfaces:**
- Produces:
  - `pub enum StoreTab { ThinFloe, Apps }` with `ALL: [StoreTab; 2]`, `fn label(self) -> &'static str`
  - `pub enum AppsEvent { CheckNow, InstallNow(String), UpdateNow(String) }`
  - `pub enum StoreEvent { Back, Tab(StoreTab), Upgrade(UpgradeEvent), Apps(AppsEvent) }`
  - `Screen::FloeStore` (replaces `Screen::Upgrade`); `Menu.store_tab: StoreTab` (pub)
  - `Menu::store_event(&mut self, e: StoreEvent, now: Instant) -> Option<Effect>` (replaces `upgrade_event` as the UI entry; `UpgradeEvent::Back` from the body maps to the same as `StoreEvent::Back`)
  - `Menu::usb_boot(&self) -> bool` getter for the UI
  - `Menu::open_packages` keeps its name; opens `Screen::FloeStore` at `StoreTab::Apps`

- [ ] **Step 1: Write the failing tests** in `menu.rs`:
  - `floestore_tile_shows_on_netboot`: `set_usb_boot(false)`, the upgrade tile's `visible` is true.
  - `floestore_opens_on_thinfloe`: activate tile on USB → `screen == FloeStore`, `store_tab == ThinFloe`, effect is the `UpgradeCheck` job as before.
  - `floestore_opens_on_apps_when_only_an_app_update_waits`: an add-on in `AddonState::Pending`, no newer release → `store_tab == Apps`.
  - `floestore_opens_on_thinfloe_when_a_release_is_out`: pending add-on and newer release → `ThinFloe`.
  - `floestore_on_netboot_starts_no_upgrade_job`: `set_usb_boot(false)`, activate → returns `None`, `store_tab == Apps` is NOT required; tab is `ThinFloe` unless an app update waits.
  - `the_update_mark_opens_floestore_at_apps` (rename of `the_update_mark_opens_settings_at_packages`).
  - `settings_opens_on_network`: Settings tile → `settings_tab == SettingsTab::Network`; `SettingsTab::ALL.len() == 6`.
  - `apps_events_need_the_apps_tab`: `StoreEvent::Apps(AppsEvent::UpdateNow(id))` returns `None` when `store_tab == ThinFloe`, with `logout` set, or under a dialog; returns the update job on Apps (port of `update_now_starts_update`).
  - `a_write_survives_a_tab_switch`: start a write, `StoreEvent::Tab(Apps)`, then `Tab(ThinFloe)`, then `StoreEvent::Upgrade(UpgradeEvent::Stop…)` gives `Effect::Signal(_, Signal::Term)`.
  - `the_retry_waits_on_both_store_tabs`: retry rule at :1050 holds with `store_tab` Apps and ThinFloe.

- [ ] **Step 2: Run, expect compile failure**
  Run: `cd src/thinfloe-menu && cargo test --lib -j4 floestore` → FAIL (unknown `StoreTab` …).

- [ ] **Step 3: Implement.** Opening the tile: `store_tab = if update_available().is_none() && any addon Pending { Apps } else { ThinFloe }`; call `self.upgrade.open(now)` only when `usb_boot`. `visible` drops the `Action::Upgrade => usb_boot` arm. Apps events go through the same body as the old `SettingsEvent::{CheckNow,InstallNow,UpdateNow}` arms, gated by `screen == FloeStore && store_tab == Apps && logout.is_none() && !dialog()`. Upgrade events are gated by `store_tab == ThinFloe && usb_boot` plus the existing checks. The poll at :2065 runs only on ThinFloe with `usb_boot`. `Menu::new` sets `settings_tab: SettingsTab::Network`; the Settings tile shows Network (rename `show_packages` → `show_settings`).

- [ ] **Step 4: Run** `cargo test --lib -j4` → all pass. `cargo clippy -j4 -- -D warnings` clean.

- [ ] **Step 5: Commit** `menu: FloeStore screen with ThinFloe and Apps tabs (model)`.

### Task 2: Wakes and log size follow the tab

**Files:** Modify `app.rs` (`upgrade_wake`), `ui.rs` (`small_log`). Tests in the same files.

**Interfaces:** Consumes `Screen::FloeStore`, `Menu.store_tab`, `Menu::usb_boot()`.
- `fn upgrade_wake(screen: Screen, tab: StoreTab, usb: bool, stage: &Stage, shown: bool) -> Option<Duration>`

- [ ] **Step 1: Failing tests:** `upgrade_wake(FloeStore, ThinFloe, true, Choose, true) == Some(upgrade::POLL)`; `None` for `Apps`, for `usb == false`, for `Running`, for `shown == false`. `small_log` is false on Apps and on netboot.
- [ ] **Step 2:** `cargo test --lib -j4 wake` → FAIL.
- [ ] **Step 3:** Implement both.
- [ ] **Step 4:** `cargo test --lib -j4` → PASS.
- [ ] **Step 5: Commit** `menu: drive poll and small log only on the ThinFloe tab`.

### Task 3: Draw the FloeStore screen

**Files:**
- Create: `src/thinfloe-menu/src/floestore_ui.rs`
- Modify: `upgrade_ui.rs` (`show` loses its header; becomes `pub fn body(ui: &mut Ui, menu: &Menu, area: Rect) -> Option<UpgradeEvent>` drawing from `page_top` down; the notes dialog stays in it)
- Modify: `ui.rs` (move `packages_tab` into `floestore_ui.rs` returning `Option<AppsEvent>`; remove the Packages arm and the `SettingsTab::Packages` exemption at :1153; dispatch `Screen::FloeStore` to `floestore_ui::show`; `UiEvent::Upgrade` becomes `UiEvent::Store(StoreEvent)`)
- Test: `ui.rs` tests (move the Packages and Upgrade render tests, e.g. `the_settings_screen_draws_a_row_per_addon`, the :4461 size table entry, :5552 tab click).

**Interfaces:** Consumes Task 1 types. Produces `pub fn show(ui: &mut Ui, menu: &Menu, icons: &[Option<Icon>], area: Rect) -> Option<StoreEvent>`.

Layout: header row like Settings (title `FloeStore` in `brand::SETTINGS_TITLE_PT`, the write's `job_name()` muted after it, Back on the right), `GAP`, `Tabs::new(&mut idx, &labels).width(f32::INFINITY)` as in `show_settings`, `GAP`, then the body. ThinFloe on netboot: one muted label with the netboot line. Keep the What's new dialog modal over the whole screen including the tab bar.

- [ ] **Step 1: Failing tests:** `floestore_draws_two_tabs` (labels `ThinFloe`, `Apps` present); `the_apps_tab_draws_a_row_per_addon` (port); `the_thinfloe_tab_on_netboot_shows_the_line` (exact netboot text, no `Advanced` label); `a_tab_click_gives_store_tab_event`; `settings_has_no_packages_tab` (no `Packages` label on Settings).
- [ ] **Step 2:** `cargo test --lib -j4 floestore` → FAIL.
- [ ] **Step 3:** Implement.
- [ ] **Step 4:** `make test-menu` → fmt, clippy, tests PASS (includes `ui_code_has_no_style_literals`).
- [ ] **Step 5: Commit** `menu: draw FloeStore with ThinFloe and Apps tabs`.

### Task 4: Tile and icon

**Files:** Modify `overlay/etc/thinfloe/menu/50-upgrade-image.desktop` (`Name=FloeStore`, `Icon=circle-fading-arrow-up`); create `src/thinfloe-menu/icons/circle-fading-arrow-up.svg` (Lucide, ISC, covered by `icons/LICENSE`; same stroke attributes as `usb.svg`); keep `usb.svg` only if something else uses it (check with `rg -n usb.svg`, else remove it and the `icons.rs` test fixture name stays as a plain fixture). Test: `tiles.rs` `the_upgrade_tile_is_a_menu_action` asserts `t.name == "FloeStore"` and the icon resolves to the shipped SVG.

- [ ] **Step 1:** Change the test assertions → `cargo test --lib -j4 upgrade_tile` FAIL.
- [ ] **Step 2:** Edit the desktop file, add the SVG.
- [ ] **Step 3:** `cargo test --lib -j4` PASS; check `MENU_FILES`/`MENU_DIRS` in the `Makefile` cover `icons/` (guard `test-container-inputs.sh`).
- [ ] **Step 4: Commit** `menu: the Upgrade tile becomes FloeStore with an update icon`.

### Task 5: Docs, site text, changelog

**Files:** `docs/notes/menu.md` (section "Upgrade screen, tiles and icons" → FloeStore, the tabs, netboot line, tab choice; :106 update mark), `docs/notes/add-ons.md` (:144, :162), `CLAUDE.md` (:394 pointer; "Where code lives" gets `floestore.rs`/`floestore_ui.rs`), `site/README.md` (:36), `site/index.html` (text and alt texts that say Upgrade tile or Packages; screenshots are a follow-up for the owner), `CHANGES.d/changed/<date -u +%Y%m%d-%H%M>-<openssl rand -hex 2>-floestore.md`.

Changelog entry (draft):
```
- The Upgrade tile is now FloeStore, with an update icon, and shows on netboot too. It has two tabs: ThinFloe upgrades or writes a stick as before, Apps installs and updates ThinLinc and OxuLnk. Settings no longer has a Packages tab and opens on Network.
```

- [ ] **Step 1:** Edit the files; `rg -n "Settings → Packages|Settings, Packages|Upgrade tile" docs/notes site CLAUDE.md` shows no stale hit.
- [ ] **Step 2: Commit** `docs: FloeStore`.

### Task 6: Gates

- [ ] `make test-unit`, `make test`, `make test-runtime` (menu change), `make qemu-smoke` and `make qemu-smoke-netboot`, all with `VERSION=floestore` under the build lock. Expected: all green; record test counts.
- [ ] VM check by eye (USB and netboot): tile, icon, both tabs, a write with a tab switch.

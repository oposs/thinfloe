# Settings Apply Rule Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** On the Network tab, Add, Forget and choosing DHCP take effect at once; a fixed address and the DNS servers get an Apply in their own band; the pinned Apply bar goes.

**Architecture:** `NetTab` (`network.rs`) stops collecting one draft for one Apply. Each action builds a `netfiles::Change` for the file it concerns, from the saved state plus only its own input, and goes through one gate that asks the remote-session question and sends `NetRequest::Apply`. The UI (`network_ui.rs`) draws an Apply and an error per band.

**Tech Stack:** Rust, egui 0.38, shadcn-egui (lyra). Menu crate in `src/thinfloe-menu`.

**Spec:** `docs/superpowers/specs/2026-12-14-settings-apply-rule-design.md`

## Global Constraints

- Run cargo with at most 4 jobs: `CARGO_BUILD_JOBS=4`; never `/tmp` (use `/scratch/oetiker/claude-tmp/...`).
- UI colours from the theme, text sizes from `brand.rs`; `ui_code_has_no_style_literals` must pass. Widgets shadcn-egui, nothing rounded.
- WireGuard, FloeDrop, Time and Public IP bands keep saving at once and stay usable while a network change runs.
- Kept 4.x files ("Let the menu manage it"), netboot refusals ("A fixed address cannot be set on netboot.") keep their behaviour and text.
- "A remote session is running" / "The remote session may disconnect for a few seconds." asks before every network change while ThinLinc or OxuLnk runs.
- While one network change runs, Wired, WiFi networks and DNS are locked.
- Changelog: one fragment under `CHANGES.d/changed/` (name per `CHANGES.d/README.md`).

## Review Focus

- Remote session + Add, then Cancel: the network must not be added and the Add dialog must not reopen with stale text. (Task 1 test `remote_cancel_drops_the_pending_change`.)
- A DNS edit typed, then Wired DHCP clicked: the wired change must carry the *saved* servers, and the DNS text stays as a draft. (Task 1 test `dhcp_keeps_saved_dns_and_the_dns_draft`.)
- An Apply fails: the error shows under the band that caused it, a typed draft stays, the files are read again. (Task 1 test `a_failed_change_names_its_band_and_keeps_the_draft`.)
- A swapped WiFi adapter (`adapter_changed`) still has a way to write the new name: the WiFi band shows an Apply for it. (Task 1 test `adapter_change_has_its_own_apply`.)
- WiFi with other DNS servers than wired (`wifi_dns_out_of_step`): the DNS band's Apply is lit with no text typed. (Task 1 test `out_of_step_lights_the_dns_apply`.)

---

### Task 1: NetTab acts per band

**Files:**
- Modify: `src/thinfloe-menu/src/network.rs` (`NetEvent`, `NetTab` fields, `event`, `checked_change`/`change`/`send`, `apply_done`, `dirty`, `error`, `drop_draft`, tests)
- Modify: `src/thinfloe-menu/src/menu.rs` only where it matches `NetEvent::Apply`/`dirty()` (tests near 4199, 4014)

**Interfaces:**
- Produces:
  - `pub enum NetBand { Wired, Wifi, Dns }` (derive `Clone, Copy, Debug, PartialEq, Eq`) in `network.rs`.
  - `NetEvent::Apply(NetBand)` replaces `NetEvent::Apply`. `ConfirmApply`, `CancelApply` stay.
  - `NetEvent::Forget(String)`, `NetEvent::Add`, `NetEvent::WiredMode(false)` now return `Some(NetRequest::Apply(_))` (or open the confirm when `remote`).
  - `pub fn band_dirty(&self, b: NetBand) -> bool`: Wired: `wired_changed()` and the form is fixed; Dns: `dns_changed() || wifi_dns_out_of_step()`; Wifi: `adapter_changed()`.
  - `pub fn error(&self) -> Option<(NetBand, &str)>` (was `Option<&str>`).
  - `pub fn applying_band(&self) -> Option<NetBand>`.
  - `draft_wifi` field removed. `confirm: bool` becomes `confirm: Option<(NetBand, Change)>`.
- Changes per action (all `netfiles::Change`):
  - Add / Forget: `Change { wifi: Some(saved list with the net added/replaced or removed), wired: None }`; checked with `netfiles::check_ssid`/`check_password` as `change()` does now. Band `Wifi`.
  - WiFi adapter Apply: `Change { wifi: Some(saved list), wired: None }`. Band `Wifi`.
  - DHCP select (`WiredMode(false)` while the saved form is fixed): `Change { wifi: None, wired: Some(WiredForm{fixed:false,..}.wired(&self.saved_dns(), netboot)?) }`; `draft_wired` cleared; `draft_dns` untouched. Band `Wired`. `WiredMode(false)` while the saved form is DHCP only clears `draft_wired` (returns `None`).
  - `WiredMode(true)`: draft only, as today.
  - Wired Apply: `wired: Some(self.wired_form().wired(&self.saved_dns(), netboot)?)`, `wifi: None`.
  - DNS Apply: `wired: Some(self.saved_form().wired(&self.dns_text(), netboot)?)` when `dns_changed()`, else the saved wired (`self.wired.wired.clone()`) for out-of-step; `wifi: None`.
- On success `apply_done` clears only the draft of the band that was applied (`draft_wired` for Wired, `draft_dns` for Dns).

- [ ] **Step 1: Rewrite the tests that pin the old Apply.** In `network.rs` tests, change `apply_sends_the_change`, `dhcp_takes_dns_servers`, `wifi_dns_out_of_step_marks_the_tab_dirty`, `apply_with_remote_asks_first`, `invalid_saved_network_blocks_apply`, `hand_file_ignores_edits`, `edits_ignored_while_applying`, `apply_failure_keeps_the_draft`, `apply_failure_reloads_the_files`, `adapter_changed_marks_the_draft_dirty`, `the_*_band_works_outside_an_apply` to the new events, and add:

```rust
#[test]
fn forget_applies_at_once() {
    let mut t = tab(); // saved: Home, Lab
    assert_eq!(
        t.event(NetEvent::Forget("Home".into()), false),
        Some(NetRequest::Apply(Change { wifi: Some(vec![net("Lab", Some("secret12"))]), wired: None }))
    );
    assert_eq!(t.applying_band(), Some(NetBand::Wifi));
}
#[test]
fn add_applies_at_once_and_closes_the_dialog() { /* OpenAdd, AddText, Add -> Some(Apply{wifi: Some(saved + new), wired: None}); add_view() is None */ }
#[test]
fn dhcp_keeps_saved_dns_and_the_dns_draft() {
    // saved: fixed address, DNS "9.9.9.9"; typed DNS "1.1.1.1"; WiredMode(false)
    // -> Apply{wifi: None, wired: Some(dhcp with dns ["9.9.9.9"])}; dns_text() == "1.1.1.1"
}
#[test]
fn fixed_address_waits_for_the_wired_apply() {
    // WiredMode(true), WiredText{..} -> None both; band_dirty(Wired); Apply(Wired) -> wired only, wifi None
}
#[test]
fn remote_cancel_drops_the_pending_change() {
    // Forget("Home") with remote=true -> None, confirm_open(); CancelApply -> None; networks() still has Home
    // Add with remote=true then CancelApply: networks() unchanged, add_view() None
}
#[test]
fn a_failed_change_names_its_band_and_keeps_the_draft() {
    // DnsText + Apply(Dns), apply_done(Err) -> error() == Some((NetBand::Dns, reason)); dns_text() keeps the typed text
}
#[test]
fn adapter_change_has_its_own_apply() { /* adapter_changed -> band_dirty(Wifi); Apply(Wifi) -> wifi Some(saved list), wired None */ }
#[test]
fn out_of_step_lights_the_dns_apply() { /* no text typed; band_dirty(Dns); Apply(Dns) -> wired Some(saved wired), wifi None */ }
#[test]
fn nothing_acts_while_a_change_runs() { /* after Forget sends: Add, Forget, WiredMode, Apply(_) all -> None */ }
```

- [ ] **Step 2: Run them and see them fail to compile or fail**

Run: `cd src/thinfloe-menu && CARGO_BUILD_JOBS=4 cargo test --lib network::`
Expected: compile errors on `NetEvent::Apply(NetBand)`, `NetBand`, `applying_band`.

- [ ] **Step 3: Implement the per-band gate in `network.rs`.** One private `fn act(&mut self, band: NetBand, change: Result<Change, String>, remote: bool) -> Option<NetRequest>`: on `Err` set `error = Some((band, e))`; with `remote` store `confirm = Some((band, change))`; else `send(band, change)`. `ConfirmApply` sends the stored pair; `CancelApply` drops it. Remove `draft_wifi`, `dirty()` and `checked_change`; fix `menu.rs` callers (`Logout` uses `applying()`, keep it).

- [ ] **Step 4: Run the tests**

Run: `cd src/thinfloe-menu && CARGO_BUILD_JOBS=4 cargo test --lib network:: menu::`
Expected: PASS.

- [ ] **Step 5: Commit**

```bash
git add src/thinfloe-menu/src/network.rs src/thinfloe-menu/src/menu.rs
git commit -m "Network tab: Add, Forget and DHCP act at once; Wired and DNS apply per band"
```

### Task 2: Per-band Apply in the Network tab UI, docs and changelog

**Files:**
- Modify: `src/thinfloe-menu/src/network_ui.rs` (`network_tab` lines 49-105, `wired` 464, `dns` 612, `wifi` 693, `confirm_dialog`)
- Modify: `src/thinfloe-menu/src/ui.rs` tests that click "Apply" (around 6313-6444, 6661, 6749-6836)
- Modify: `docs/notes/menu.md` (Network tab section; "pinned Apply" sentence near line 282)
- Create: `CHANGES.d/changed/<name per README>.md`

**Interfaces:**
- Consumes: `NetBand`, `NetEvent::Apply(NetBand)`, `NetTab::band_dirty`, `NetTab::error() -> Option<(NetBand,&str)>`, `NetTab::applying_band` from Task 1.
- Produces: `fn band_footer(ui: &mut Ui, t: &Theme, net: &NetTab, band: NetBand, label: &str, event: &mut Option<NetEvent>)` in `network_ui.rs`: the Apply button (text "Applying…" while `applying_band() == Some(band)`, enabled when `band_dirty(band) && !applying()`) and that band's error under it.

- [ ] **Step 1: Write the failing UI tests in `ui.rs`**

```rust
#[test]
fn each_network_band_has_its_own_apply() {
    // fixed draft + DNS draft: two "Apply" texts, one inside the Wired band rect, one inside DNS;
    // none below the last band (no pinned footer)
}
#[test]
fn the_wifi_band_has_no_apply_unless_the_adapter_changed() { /* count "Apply" in WiFi band == 0; with adapter_changed == 1 */ }
#[test]
fn a_band_error_shows_under_its_band() { /* error (Dns, "x") -> text "x" inside the DNS band rect */ }
```
Rewrite `every_network_control_scrolls_into_reach` and the Apply-click tests to click the band's Apply.

- [ ] **Step 2: Run them and see them fail**

Run: `cd src/thinfloe-menu && CARGO_BUILD_JOBS=4 cargo test --lib ui::`
Expected: FAIL (one Apply at the foot).

- [ ] **Step 3: Implement.** Replace `ui::page_with_footer` in `network_tab` with a plain scroll area of the bands; call `band_footer` at the end of `wired` (label "Apply", only while the form is fixed), `dns` ("Apply"), and `wifi` (only while `adapter_changed()`; label "Apply"). Keep `confirm_dialog` text unchanged.

- [ ] **Step 4: Run the whole menu gate**

Run: `make test-menu`
Expected: fmt, clippy and all tests pass, `ui_code_has_no_style_literals` included.

- [ ] **Step 5: Docs and changelog.** `docs/notes/menu.md`: Add and Forget and DHCP take effect at once; fixed address and DNS have a band Apply; adapter change has an Apply in the WiFi band; remove "pinned Apply". Changelog fragment (two sentences): "Settings → Network: adding or forgetting a WiFi network and choosing DHCP take effect at once, without Apply. A fixed address and the DNS servers have their own Apply in their band; the Apply at the foot of the tab is gone."

- [ ] **Step 6: Commit**

```bash
git add src/thinfloe-menu/src/network_ui.rs src/thinfloe-menu/src/ui.rs docs/notes/menu.md CHANGES.d/changed/
git commit -m "Network tab: an Apply per band, none for one-click actions"
```

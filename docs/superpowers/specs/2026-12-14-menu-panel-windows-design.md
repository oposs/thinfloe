# Menu panels as their own windows

Date: 2026-12-14. Status: design, approved in conversation; reviewed by a builder check.

## Intent

The menu is the desktop: one window that a labwc rule keeps below every other
window (`ToggleAlwaysOnBottom` in `overlay/etc/thinfloe/labwc/rc.xml`). When the
user clicks Settings, FloeStore, Restart, Power off, Log out or Eject, the menu
swaps the content of that same bottom window, so every program window still
covers it. With a browser or a terminal open, the user must move or fold windows
to work in Settings.

The owner wants Settings, FloeStore and the dialogs to show **over** the other
windows, while the other windows stay **visible and usable** around them: for
example, copy a WireGuard configuration from a browser and paste it into
Settings.

## Goals

- Settings and FloeStore each open in a normal window of their own, with a
  labwc title bar (minimize, maximize, close), movable and resizable, above the
  windows that were there when it opened.
- The grid stays the desktop, always at the bottom, and its tiles keep working
  while a panel window is open.
- The dialogs (Restart, Power off, Log out and their waiting steps, Eject) show
  above every normal window and never get lost behind one.

## Non-goals

- Nothing has to show over a fullscreen window (ThinLinc, OxuLnk). A panel opens
  only from a click or key in a menu window, which a fullscreen window covers.
- No layer-shell surface for the menu (winit cannot make one; the OSD stays the
  only layer-shell user apart from the Deskflow strip).
- Window places and sizes are not kept across a restart.
- No control of a window's position: Wayland gives a client no say in it, and
  labwc places a window once, when it maps (see Placement).

## Anti-goals (a failure even if it works)

- A menu window takes the keyboard from a fullscreen window (the 4.x bug that
  let Tab and Enter reach Restart behind ThinLinc; `0003-fullscreen-keeps-focus.patch`).
- A dialog that blocks Restart or Power off is hidden behind another window, so
  the machine looks stuck.
- Two copies of Settings or FloeStore at once, each with its own unsaved edits.
- A panel window outlives the menu, or the menu exits 0, 10 or 11 without the
  save (standing constraint: thinfloe-menu saves before it exits).
- A new labwc keybinding (standing constraint: no keybindings unless a key
  switch is on).

## Constraints

- One process: `thinfloe-menu` owns every window; state stays in `Menu`
  (`menu.rs`), one event loop, winit + softbuffer + egui, drawn on the CPU (no
  wgpu, glow or eframe).
- labwc 0.9.3 applies window rules on first map only. Each window kind gets its
  own app_id so a rule can tell them apart.
- The menu window is replaced when its monitor changes (`menu_move.rs`); panel
  windows are not, and must survive that.
- Patch 0003 keeps the focus with a fullscreen window only for an
  always-on-bottom view. Panel and dialog windows are normal or always-on-top
  views, so labwc focuses them on map: they must map only in answer to user input
  in a menu window.
- UI colours from the theme, text sizes from `brand.rs` (`ui_code_has_no_style_literals`);
  shadcn-egui `lyra`, nothing rounded.
- The folded-window strip (`windows.rs`) lists every window but app_id
  `thinfloe-menu`.

## Approaches considered

- **A. Lift the whole menu window** while a non-grid screen is open, through a
  small labwc patch that leaves always-on-bottom on a title change. Least code,
  but the menu covers the whole monitor, so the other windows are not visible.
- **B. A second full-monitor window, always on top.** No labwc patch, but the
  multi-window work of C without letting the user see other windows.
- **C. Panel windows smaller than the monitor, normal stacking (chosen).** The
  owner wants to see and use other windows while Settings is open. Costs the
  multi-window event loop and layouts that work at panel sizes; Settings already
  has a narrow layout (tested at 700 points wide).

## Design

### Window kinds

| Kind | app_id | Title | labwc rule | Stacking |
|---|---|---|---|---|
| Grid (today's window) | `thinfloe-menu` | unchanged | `ToggleAlwaysOnBottom`, `skipTaskbar` (unchanged) | bottom |
| Settings | `thinfloe-settings` | "Settings" | none needed | normal |
| FloeStore | `thinfloe-floestore` | "FloeStore" | none needed | normal |
| Dialog | `thinfloe-dialog` | dialog's heading | `ToggleAlwaysOnTop`, `skipTaskbar`, `serverDecoration="no"` | always on top |

- `Screen::Settings` and `Screen::FloeStore` stop being screens of the grid
  window; the grid window always shows the grid. Each becomes a window that is
  open or not, at most one of each.
- The dialog states of `Menu::logout` (`Logout::*`) and the Eject panel draw in
  the dialog window, which is open exactly while such a state is set. Without a
  title bar it cannot be minimized or moved; it is centred on the monitor of the
  window it was started from.
- While a dialog is open, the grid, Settings and FloeStore windows take no input
  (today's `Menu::refuses_input`); they keep drawing, without dimming: the
  backdrop freeze (`needs_backdrop`, `freeze_changes`, `frozen`) goes, because the
  dialog is a window of its own on top. If the dialog window cannot be opened,
  the menu answers its question with Stay (the Eject panel: Close), logs a
  warning, and the other windows take input again.
- Questions that appear without user input stay in the grid window, as today:
  the add-on retry question (`Menu::retry`, `offer_retry`). A window mapped
  without input would be focused by labwc over a fullscreen window (patch 0003
  protects only always-on-bottom views). Its rule "on Settings the question
  waits for the grid" goes, since the grid is always shown. While FloeStore is
  open it draws the question too (it covers the grid's copy); an answer in
  either window answers it. It holds back the clicks of the grid and FloeStore
  only, never those of Settings.
- "Keep this arrangement?" (Screen tab, reverts after 15 s) stays inside the
  Settings window: it follows a click there, so that window is in front.
  While it is up the grid's tiles wait for the answer, all but the Settings
  tile, which brings the Settings window back to the front (added 2026-12-16).
- Restart, Power off and Log out with a panel open: the panels close as Back
  closes them today, so fields not yet applied are dropped. Work already running
  (a Network Apply, an add-on job, a stick write) is waited for by the existing
  dialog steps, unchanged.

### Opening, raising, closing

- A tile whose action opens Settings or FloeStore opens its window when it is
  closed. When it is open, the menu restores and activates it through the
  foreign-toplevel handle (`Windows::restore`: `unset_minimized` + `activate`),
  which works without an xdg-activation token. A tile's update mark opens
  FloeStore on the Apps tab as today; an open FloeStore switches to that tab.
- The title bar's close, and Back inside the window, close the window and do
  what Back does today (leave the tab: Escape semantics, unsaved fields restored).
- Minimized Settings or FloeStore windows show as chips in the folded-window
  strip (they are not `thinfloe-menu`), and a chip click restores them, as for
  any window.
- First size: about 70 % of the width and height of the menu's monitor, never
  below the layout's minimum (builder sets it from the narrow Settings layout and
  the log, see Panel content). A resize is kept for the rest of the session (in
  memory) and used when the window opens again.
- Placement (decided after the builder check): labwc places every panel and the
  dialog with its placement policy, on the output under the pointer, which is the
  monitor of the click that opened it. The menu does not try to keep or restore a
  position: a client cannot set it, and the alternatives (a \`MoveToOutput\` rule
  and \`labwc --reconfigure\` per open, a window kept mapped while closed, or a
  labwc patch) cost more than a remembered position is worth.
- The menu exits (0, 10, 11, failure): every window goes with the process.

### Panel content

- A panel has no header and no status area: its title bar names it. It keeps the
  log at its bottom, as `show_screen` draws it today, so results of Apply,
  installs and errors show where the user works. The grid keeps its own log.
- The Status tab's preview of the status area takes its sizes from the grid's
  layout, not from the panel; how it reads the grid's state is left to the
  builder.

### Drawing and input

- Each window has its own softbuffer surface, egui `Context`, egui-winit state,
  canvas, damage tracker and textures (today's `Live`, one per window).
- Scale: each window uses the density scale of the output it is on, found as the
  grid window finds its own (`density.rs`, `seen_monitor`), and follows a move to
  another monitor.
- Covered and shown: the per-window visibility drives the samplers and pollers
  that `shown` and `covered` drive today. A minimized Settings window stops the
  Network tab's polling as a hidden Settings screen does now.
- Keyboard focus is labwc's: a click focuses a window. Escape and the keys each
  screen handles today work in the window that has the focus.

### Keyboard grabs and inhibitors

ThinLinc's X11 grab (patch 0002) and OxuLnk's shortcuts inhibitor (patch 0004)
belong to the window that holds them and apply only while it has the focus; a
click on a menu window moves the focus as it does today. No change to labwc is
planned. The runtime test proves it (below).

### labwc

Only `rc.xml` gains the dialog rule. No patch. If the builder finds that labwc
0.9.3 lacks a needed rule property (for example placement of an undecorated
window), the fallback is placing it from the menu and noting why; a new patch
needs the owner.

## Tests

- Unit (menu crate): the window set as pure state (open, raise an open one,
  close, dialog blocks input, one copy of each), and the existing Settings and
  FloeStore layout tests at panel sizes (smallest size and 70 % of 1080p).
- `test-labwc-runtime.sh`: with a foot window open, the Settings tile opens
  "Settings" above foot and foot stays visible; a click in foot raises foot; the
  tile raises Settings again; minimize gives a chip and the chip restores it;
  Restart opens a dialog above foot that a click in foot does not cover; with a
  fullscreen foot no menu window takes the keyboard (Alt-Tab still reaches foot).
- `make test`, `make test-runtime`, `make qemu-smoke`.

## Docs and changelog

- `docs/notes/menu.md`: the window rules section and a section on the panel
  windows; `CLAUDE.md`: one rule line (the window kinds and that panels map only
  on user input).
- `CHANGES.d/changed/`: Settings and FloeStore open in their own windows over
  other programs, which stay visible and usable; the Restart, Power off, Log out
  and Eject dialogs stay above every window.

## Left to the builder

- How `app.rs` holds the windows (a map by `WindowId` of per-window state is
  the obvious shape) and how `ui::show` / `ui::show_screen` split.
- The minimum panel size, from the existing narrow layouts.
- Whether FloeStore needs layout changes below its current width.

# FloeStore: one place for system and app updates

Date: 2026-12-04. Status: approved by the owner.

## Intent

Today the ThinFloe system and the add-on apps (ThinLinc, OxuLnk) are
updated in two places: the **Upgrade** tile (icon `usb`) opens the Upgrade
screen for the system, and app installs and updates are rows in
**Settings → Packages**. A user should not have to know that. One tile,
**FloeStore**, with an update icon, opens one screen with two tabs:
**ThinFloe** and **Apps**.

## Goals

- One tile, "FloeStore", with an update icon, on USB **and** netboot.
- The FloeStore screen has a tab bar like Settings: **ThinFloe**, **Apps**.
- ThinFloe tab: the current Upgrade screen, unchanged (stick upgrade and
  writing a new stick stay here).
- Apps tab: the current Packages tab, unchanged (install, update, remove).
- Settings loses the Packages tab and opens on Network.

## Non-goals

- No change to what the Upgrade screen or the Packages rows do or how
  they look inside their tab.
- No change to `thinfloe-upgrade`, `thinfloe-addon` or their protocols.

## Anti-goals

- A netboot user must not lose the way to app updates (the Upgrade tile is
  hidden on netboot today; the FloeStore tile is not).
- A running stick write must stay visible and stoppable as today; switching
  tabs during a write must not stop or hide it for good.

## Constraints

- The tile file keeps its name `50-upgrade-image.desktop` and
  `X-TF-Action=upgrade`: `tiles.rs` tests pin them, and a user file that
  rewords the shipped tile matches it by file name.
- Icons are Lucide SVGs in `src/thinfloe-menu/icons/` (installed to
  `/usr/share/thinfloe/icons`), with their LICENSE.
- UI rules from CLAUDE.md: theme colours and `brand.rs` sizes only,
  shadcn-egui lyra, nothing rounded.
- The update mark on a tile (`UiEvent::Packages`, `open_packages`) now
  opens FloeStore at Apps.

## Approaches

- **A. All of Packages moves to the Apps tab** (install, update, remove);
  Packages leaves Settings. One place for apps. Chosen by the owner.
- B. Only updates move; install and remove stay in Settings. Rejected: app
  management would be split in two.

Name: "FloeStore" (owner's proposal, recommended over "Upgrades", which
misses installs and stick writing, and "AppFloe", which hides the system).

## Decided design

- **Tile:** `Name=FloeStore`, icon changed from `usb` to an update icon.
  Its second line keeps "X.Y.Z available" for a system release; the update
  mark for app updates stays on the app tiles.
- **Visibility:** shown on USB and netboot.
- **ThinFloe tab on netboot:** one line, "This machine boots from the
  network; its server provides the system." No stick controls.
- **Which tab opens:** ThinFloe. If no system release is newer but an app
  update waits, Apps. A click on a tile's update mark opens Apps.
- **Settings:** no Packages tab; it opens on Network.
- **Docs and changelog:** `docs/notes/menu.md` (Upgrade screen section),
  `docs/notes/add-ons.md` (where the menu shows add-ons), CLAUDE.md
  pointers that say "Settings → Packages", a `CHANGES.d/changed/` fragment.
- **Tests:** tab choice on open, netboot visibility and the netboot line,
  the update mark opening Apps, Settings tab list without Packages,
  existing Upgrade and Packages tests moved to the new screen.

## Left to the builder (marked as the designer's calls)

- Icon: Lucide `circle-fading-arrow-up` (distinct from Restart's
  `rotate-ccw`).
- Code shape: `Screen::Upgrade` becomes the FloeStore screen with a
  `StoreTab { ThinFloe, Apps }`; `packages_tab` moves from the Settings
  body to the Apps tab body; `upgrade_ui::show` draws the ThinFloe tab.
- Whether the netboot ThinFloe tab still offers "write a new stick" from
  the network image: not now (keep the one line); a follow-up if wanted.
- Rules that today depend on `screen == Screen::Upgrade` (the retry
  question waits, the poll, the logout path) keep their meaning for the
  whole FloeStore screen unless a rule is about the write only.

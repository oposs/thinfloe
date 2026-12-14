# Settings: one click acts at once, typed text has its own Apply

Date: 2026-12-14. Status: approved in conversation. Short design (small change).
Goes on branch `menu-panel-windows` with
[2026-12-14-menu-panel-windows-design.md](2026-12-14-menu-panel-windows-design.md).

## Intent

The Network tab has one Apply, pinned to the foot of the tab, for the Wired,
WiFi networks and DNS bands. After Add in the WiFi dialog the user must still
find that Apply; the owner finds it superfluous where the action is immediate
and wants a local Apply per section where one is needed.

## Rule (all of Settings)

- A single click (switch, select, Add, Forget) takes effect at once; no Apply.
- Typed text gets an Apply next to it, in its band.
- Exception: Screen keeps Apply and "Keep this arrangement?" (a wrong layout can
  leave the user without a picture). Every other tab already follows the rule.

## Network tab

| Band | Today | New |
|---|---|---|
| WiFi networks | Add / Forget, then shared Apply | Add and Forget apply at once; WiFi file only (`netfiles::Change { wifi, wired: None }`) |
| Wired | select + fields, shared Apply | DHCP applies at once on select; Fixed address shows address and gateway with a band Apply; wired file only |
| DNS | field, shared Apply | band Apply; writes both files, as a DNS change does today |

- The pinned Apply bar (`page_with_footer` footer in `network_ui.rs`) goes.
- "A remote session is running" still asks first, before every network change
  (band Apply, Add, Forget, DHCP select) while ThinLinc or OxuLnk runs. Cancel
  undoes the click (Forget keeps the network, the select goes back).
- An error shows under the band that caused it.
- While one change applies, the three bands are locked, as the whole tab is now:
  each restarts the same network. (my call)
- Wired or DNS text not applied is dropped when the tab is left or the panel
  closes, as today. (my call)
- A Wired or DNS Apply writes the other file from the saved setting, never from
  that other band's unapplied text. (my call)
- "WiFi uses other DNS servers. Apply sets the ones above." refers to the DNS
  band's Apply.
- Kept 4.x files, netboot refusals and the "Let the menu manage it" take-over
  keep their current behaviour.

## Approaches

- Per-band Apply everywhere (the owner's first wording): leaves an Apply after
  Add and Forget, which are complete actions.
- Commit typed fields on Enter or focus loss (as the public IP address does):
  a half-typed fixed address would restart the network. Not chosen.
- Chosen: the rule above.

## Tests

- Menu unit tests: Add, Forget and DHCP start `Job::NetApply` with only the
  file concerned; a band Apply likewise; the remote-session confirm for each;
  Cancel restores the click; `every_network_control_scrolls_into_reach` without
  the pinned footer.
- `test/integration/test-network-netplan.sh` unchanged in what it checks.

## Docs and changelog

- `docs/notes/menu.md` (Network tab); one `CHANGES.d/changed/` fragment: Add and
  Forget of a WiFi network and choosing DHCP take effect at once; a fixed address
  and the DNS servers have their own Apply in their band.

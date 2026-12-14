This note covers the menu's status area: elements, placement, the layout in `config.toml`, the Status tab, the samplers, the public IP lookup and what each element shows.

The design is `docs/superpowers/specs/2026-11-10-status-area-design.md`,
with part 1 of `docs/superpowers/specs/2026-11-17-status-redesign-design.md`
on top (tiles show only values that change while the machine runs; fixed
facts moved to the Network, Screen and This machine tabs, see
[menu.md](menu.md#settings-facts-network-screen-and-this-machine)). It
replaces the drawing, configuration and elements of
`docs/superpowers/specs/2026-11-03-status-area.md` (PR #6), which built SVG
elements rendered with resvg and placed by files in `/etc/thinfloe/status/`.
None of that is in the code any more.

## Area

- Below the tile grid and above the log, a grid of the tiles' cell size and
  gap (`ui::TILE_GAP`), 4 columns (`status::COLUMNS`), at most 3 rows
  (`status::ROWS`). A screen under `ui::SHORT_SCREEN_H` (900 pt) is short:
  the grid has 1 row there.
- It takes no input. It is not drawn when nothing is placed, and the menu
  then looks as it did before the area existed.
- Tiles and area are centred together between header and log,
  `ui::STATUS_GAP` (32 pt) apart. The placement uses `Area::planned_rows`,
  the rows the shown elements take when every one has content, so the tiles
  and the top of the area stay where they are when an element appears or
  goes. The area never takes more rows than planned (see Placement). Where
  the planned rows do not fit, the area is pinned `ui::GAP`
  (16 pt) above the log and only the tile grid scrolls, in the band above it
  (`ui::layout`). The cells take the tiles' height, 76 down to 64 pt.
- A fullscreen window (the ThinLinc or OxuLnk client) covers the menu and so
  the area. Covered means winit names no monitor for the window any more
  (`is_covered` in `app.rs`), because winit's Wayland backend never sends
  `WindowEvent::Occluded`. A dark screen (`wlopm --off`) counts as covered
  too: the surface leaves the powered-off output. Uncovering sends no event either, so a covered
  menu looks again once a second (`COVERED_LOOK`) and draws nothing unless a
  frame is due. `test/runtime/test-labwc-runtime.sh` covers the menu with a
  fullscreen foot and requires the `thinfloe-menu[grid]: covered` and `uncovered`
  lines under `TF_MENU_DEBUG`.

## Elements

- An element is a unit struct implementing `status::Element`
  (`src/thinfloe-menu/src/status/mod.rs`): `id`, `name`, `sizes` (the first
  is the default), `short_size`, `sources`, `has_content`, `draw`,
  `next_change`, `refresh` and `shown_by_default` (true unless the element
  waits, hidden, in the Status tab until the user ticks it; no shipped
  element sets it false yet). `status::ELEMENTS` lists them; its order is
  the default order. The comment at the top of `status/mod.rs` lists the
  steps to add one, including a new `Source`.
- `draw` is pure (same data and time, same picture) and draws only inside
  its rectangle; `testing::assert_inside` checks every offered size at both
  cell heights. Colours come from the theme (`brand::role`), sizes from
  `brand::STATUS_LARGE` (76 pt cells) and `brand::STATUS_SMALL` (64 pt),
  interpolated by `status::sizes_for` on half points.
  `ui_code_has_no_style_literals` covers `status/`.
- Labels are in Geo; values, axis ticks and units in the monospace font.

Shipped elements:

| id | name | sizes (first = default) | short size | source | refresh |
|---|---|---|---|---|---|
| `battery` | Keyboard and mouse batteries | 1x1, 2x1 | 1x1 | Battery | on change |
| `network` | Network traffic | 2x2, 3x1, 2x1 | 2x1 | Network | 1 s |
| `connection` | Connection | 1x2, 2x1 | none | Network | 1 s |
| `clock` | Clock | 1x1 | none | none | next minute |
| `temperatures` | Temperatures and fans | 1x1, 1x2 | none | Hardware | 5 s |
| `cpu` | CPU | 1x1 | none | Hardware | 5 s |
| `memory` | Memory | 1x1 | none | Hardware | 5 s |
| `vpn` | VPN | 1x2, 2x1 | none | Probe | 1 s |
| `latency` | Latency | 2x2, 3x1, 2x1 | none | Probe | 1 s |
| `remote` | Remote desktop | 1x2, 2x1 | none | Remote | 1 s |

The Status tab of Settings lays its element rows out in two columns when
the page is wide enough (twice the row minimum plus the gap): down the left
column, then down the right. A note that is cut shows its full text on hover.
Below that width the rows stay in one column. The Latency and Remote desktop elements are
described in [vpn-latency.md](vpn-latency.md); the Remote source is the menu's own
sock_diag sampler, not a file.

The traffic graph's short size is 2x1, so the short screen's one row of
four cells holds the battery 1x1 and the graph and still has room.

## Placement

- `status::layout::pack`: each shown element, in the user's order, goes to
  the first free cell, row by row and left to right, where its size fits.
  One that fits nowhere is left out. On a short screen an element takes its
  `short_size()`, or is left out when it has none.
- An element whose `has_content` is false (no battery device, no sensor, no
  network address) takes no cells, so the elements after it move up into
  its place.
- The elements with content are packed into the planned rows only
  (`Area::shown_where`, `pack`'s `max_rows`). First fit over fewer elements
  can need more rows than over all of them (clock, battery, network 2x2,
  connection 2x1 with no battery: 2 planned, 3 needed), and an unreserved
  row would cover the log. An element that would need one is left out
  ("no room"). So an element gaining content mid-session (a Bolt keyboard
  reconnecting) can push a later one out until it has none again.
  `shown_rows_never_exceed_planned_rows_for_any_content` tries every
  content subset of 302 layouts.
- The default list packs to battery 0,0; network 2x2 at 1,0; connection
  1x2 at 3,0; clock 0,1; temperatures 0,2; cpu 1,2; memory 2,2; cell 3,2
  stays free (`the_default_list_packs_to_the_redesign_layout`). On a short
  screen: battery 1x1 and the graph 2x1
  (`a_short_screen_holds_battery_and_the_traffic_graph`).
- The menu asks for a frame at the soonest `refresh` or `next_change` of the
  elements drawn (`Area::wake`).

## Layout in config.toml

- `[status]` in `~/.config/thinfloe/config.toml`, written only by the menu:
  `lines` holds the layout, one entry per line, `<id> <w>x<h>`, or
  `-<id> <w>x<h>` when hidden. The menu writes every element it knows, shown
  or hidden, so an unticked element keeps its place and size.
- No `lines` key (or no `[status]`): the shipped list. "Reset to default"
  removes the key. A missing or unreadable `config.toml` leaves the layout on
  screen as it is.
- Over 4 KiB or over 64 lines: the shipped list and one note; `config.toml`
  stays as it is until the user changes something in the Status tab.
- A line that is not `<id> <w>x<h>`: skipped, one note ("status line N").
  A second line for an id: skipped, one note.
- An unknown id (a newer image wrote the list): kept, not drawn, written
  back at its place, one note.
- A size the element does not offer: its default size, one note.
- An element the list does not name (a newer image added it): appended
  at its default size, shown unless `shown_by_default` is false. The
  packing places it only where room is left.
- Retired ids (`layout::RETIRED`): a `network-info` line becomes
  `connection` at the same place, size and tick (both offer 1x2 and 2x1);
  a `system` line is dropped (its fans are in `temperatures`). Neither
  gives a note, and neither is written back. When the list also has a
  `connection` line, the first of the two wins: a `network-info` line
  after it is dropped silently, a `connection` line after a mapped
  `network-info` gets the note for a second line.
- Each note opens the menu's log as a warning once; the same list read
  again logs nothing new (notes are compared without their line number,
  `layout::note_key`). `thinfloe-menu --check` prints `status: layout from
  <path>` (with `(missing: the shipped layout)` when there is none) and each
  note; a layout problem never fails `--check`.
- Read at start and when the menu's once-a-second file watch sees
  `config.toml` change. Written only by the menu through the settings store
  (`jobs::status_save`); a change while a write runs follows it, the last one
  wins. A re-read while a write runs is ignored. A home in the 4.x layout
  opens the store read-only and the Status tab is disabled.
- It travels with the home archive; there is no exclude entry.

## Status tab

- `SettingsTab::Status`, after Screen. One row per element this image knows,
  in the list's order: a tick box, a size select offering only the
  element's `sizes()`, and Up and Down buttons. Unknown ids get no row.
  A click on the name ticks the box too. The rows are as high as the small
  controls (shadcn-egui `layout::row`, 2 pt above and below), so all
  seven fit above the preview at 1920 x 1080; `ui.horizontal` made each row the
  default button's height and two scrolled away. The note is cut with an
  ellipsis where the name and the controls leave no room.
- A ticked element that is not drawn shows a muted note (`statustab::rows`),
  decided in this order: "not on a small screen" when the screen is short
  and the element has no short size; "no room" when the packing of every
  ticked element (`Area::planned`) gives it no cells, or it has content and
  the row limit of the shown packing leaves it out; "nothing to show on this
  machine" only when its sources have read at least once
  (`Data::has_read`: the battery file was read, the sampler took a
  reading; `Samplers::copies` passes no copy before the first one).
  An element whose source has not read yet gets no note, so the hardware
  elements on a short screen, where the sampler rests, never say "nothing".
- Every change writes `config.toml` at once, with no Apply. A failed write shows
  in the tab in the warning colour and in the log, and the screen keeps the
  change.
- "Reset to default" removes the `lines` key from `[status]`.
- Below the rows a preview draws the status area with the main screen's
  code at the main screen's cell size, for the current screen (short or
  not), scaled down only when the tab is narrower than the area. Code:
  `statustab.rs` (rows, notes, events), `statustab_ui.rs` (drawing),
  `Menu::status_event` in `menu.rs`.

## Samplers

- `Samplers` in `app.rs`. A sampler starts the first time a ticked element
  needs its source (`Area::needs`, ticked whether placed or not, since an
  element without content needs data to gain some) and is never started
  again; afterwards an `on` flag says whether it reads.
- Network (`netstat.rs`, every 1 s): reads while a ticked element needs it
  and no window covers the menu. No subprocess: `/proc/net/route` (lowest
  metric), `getifaddrs`, `statistics/{rx,tx}_bytes`, `speed` (`-1` is
  none), `/proc/net/wireless` or a `wireless/` directory, and `wg0`'s
  `flags` (`IFF_UP`; its operstate is `unknown` while up), and
  `/proc/uptime`. The DNS servers in use (`netstat::dns_in_use`:
  systemd-resolved's `/run/systemd/resolve/resolv.conf`, else
  `/etc/resolv.conf`) are read at most every 5 s (`DnsCache`,
  `DNS_EVERY`). That file holds the servers resolved sends queries to,
  merged from every link and from the global `DNS=`; networkd's
  `/run/systemd/netif/links/<ifindex>` names one link's own servers only.
  The snapshot carries the last byte counters and uptime. 300 samples per
  direction; a rate is the byte delta over the real elapsed time. A counter
  that goes back or a new interface starts the graph again with no spike.
  The sampler reads on while a window covers the menu or the screen is
  dark (owner, 2026-12-01: after a long remote session the graph shows its
  traffic); only the drawing rests. The public IP lookup still rests while
  covered. A reading more than 3 s after the last (the element was
  unticked, the machine slept) clears the graph and pushes no rate. Without a default route the first
  interface with an address is measured; with no address but loopback and
  link-local the network elements have no content.
  It stays separate from the Network tab's `sudo -n thinfloe-network status`,
  which runs as root only while that tab is open.
- Hardware (`hardware.rs`, every 5 s): reads while no window covers the
  menu and a hardware element has cells on this screen
  (`hardware_wanted`), so it rests on a short screen. It reads `/sys` and
  `/proc`, no root and no subprocess, bounded and treated as hostile.
- Battery: the menu reads `/run/thinfloe/peripherals/battery` at start and
  on every change seen by its once-a-second file watch (`battery.rs`). See
  [peripheral-battery.md](peripheral-battery.md) for the reader.

## Public IP lookup

- Off unless the user switches it on: `public_ip` (default `false`) and
  `public_ip_url` (default `""`, meaning `https://api.ipify.org`) in
  `[network]` of `config.toml`, set on the Network tab (see
  [menu.md](menu.md#settings-facts-network-screen-and-this-machine)).
- Its own thread (`publicip::spawn`), started the first time the switch is
  on and never before; never in the network sampler. It looks every second
  at what the app wants (`publicip::Want`) and is active only while the
  switch is on, `connection` has cells on this screen
  (`Area::places_element`), the network sampler reads (so not while a window
  covers the menu, not on a short screen, not when unticked) and the
  sampler's route has an interface.
- While active it asks (`Schedule::due`) the first time, when the route
  (interface, gateway or IPv4 address) changes but at least 30 s after the
  last ask (`ROUTE_PAUSE`), and 15 minutes after the last (`EVERY`). The
  switch going off or a new lookup address starts the schedule over; off
  also clears the answer, so turning it on shows nothing old. An answer to
  prefs that changed during the lookup is thrown away.
- The request: `curl -q -s --globoff --proto =https --max-redirs 0
  --max-time 5 --max-filesize 64 --write-out '\n%{response_code}' --url
  <address>` through `quiet::run` (own process group, at most 128 bytes of
  stdout, killed after 8 s). `-q` keeps a `.curlrc` in the travelling home
  out (it could set a proxy, `--insecure` or an output file); `--globoff`
  keeps `[]` and `{}` from expanding into more requests; no redirect is
  followed. `TF_CURL_CMD` replaces `curl` for tests.
- Before every request the address is checked again (`publicip::url_ok`),
  since `config.toml` can be edited by hand: `https://` (any case), a host
  with a letter or digit before the first `:`, `/`, `?`, `#` or `@`, no
  whitespace or control character, no `[`, `]`, `{` or `}` (so no IPv6
  literal host either), at most 256 bytes.
- An answer is status 200 and a body of at most 64 bytes that, trimmed,
  parses as an IPv4 or IPv6 address; anything else is `Failed`. A turn to
  `Failed` logs one warning `public IP lookup failed: <reason>` under the
  source `public-ip`; the reason never quotes the body.

## What each element shows

- Battery: one line per device: the kind in Geo (`Keyboard`, `Mouse`,
  `Numpad`, `Presenter`, `Trackball`, `Touchpad`; the name when the kind is
  unknown; `Keyboard 1`, `Keyboard 2` in file order when two share one), a
  battery symbol filled to the level, and the percent right-aligned (`95 %`,
  `–` when not reachable or unknown), `+` while charging in a slot of its
  own. Known kinds first. A reachable device below 10 %, at state
  `critical`, or at state `low` with no percent is in the alert colour; a
  not reachable one is muted. A label is clipped where the symbol column
  starts; a numbered label keeps its number and the name is clipped before
  it. Lines that do not fit turn page every 4 s (`battery::PAGE_EVERY`),
  counted from the last reading, with no page indicator.
- Network: the received (filled) and sent (line) rate of the measured
  interface over the last 5 minutes, a rate axis of 0 and up to three steps
  of 1, 2 or 5 times a power of ten at or above the peak (`rate_ticks`; at
  least 1 kbit/s; labels such as `500`, `1.5k`, `15M`; unit `bit/s` above),
  a time axis `-5m` to `now`, light grid lines and a legend `↓ rx ↑ tx`. In
  one row (3x1, 2x1) it is the graph alone edge to edge, with the rate
  labels (none for 0), unit and legend inside the plot on a backing and no
  time labels.
- Connection: one fact per row, the label in Geo at the left padding, the
  value ending at the right padding (its room starts after its own label):
  `Link` (`eth0 1 Gbit/s`, `wlan0 WiFi -56 dBm`; `no interface` in the
  warning colour), `IPv4` (`192.168.1.23/24`; `no IPv4 address`),
  `Gateway` (`192.168.1.1`; a muted `direct` for a default route without
  a gateway, as on PPP or wwan; `none` without a default route), `DNS` (the first server in use and a
  muted `+N` for the others; `none`), `VPN` (`wg0 up`, only while `wg0` is
  up), `Public` while the lookup is on and has answered (the address, or a
  muted `–` after a failure), `Traffic` (`↓ 1.23 GB ↑ 456 MB`: the
  kernel's byte counters of the measured interface, decimal units with
  three digits, `netstat::bytes`) and `Uptime` (the machine's,
  `4 h 12 m`, as on the This machine tab). Link, IPv4, Gateway and DNS
  always have a row, with the warning word when missing; Traffic and
  Uptime have none when unknown. Uptime is the machine's because the
  kernel counts an interface's bytes since it appeared, for the built-in
  NIC the boot, so the two rows cover one span; a connection uptime has no
  source (the kernel keeps no time of the carrier coming up, and the menu
  restarts at every log out). It has content when the graph has. 1x2 draws
  one column; 2x1 draws two at one row height, the left holding Link,
  IPv4, Gateway and DNS, the right VPN, Public, Traffic and Uptime from
  the top, so no row changes column when the VPN or Public row appears. All eight rows fit at both shipped sizes
  and both cell heights; only a rect squeezed below that first moves the
  rows together down to `min_row`, then, while a column holds more rows
  than fit, leaves out that column's rows in the order Uptime, Traffic,
  DNS, Gateway, Public, VPN (at 2x1 with room for three lines: Link IPv4
  Gateway | VPN Public Traffic); Link and IPv4 stay, at 2x1 with room
  for one line side by side (Link | IPv4). Below one line the rows are
  cut at the edge. A row too wide
  leaves out the word `WiFi`; a value still too long starts after its
  label and is cut at the padding. On the tightest rows the Geo labels are
  half a point smaller (`label_in_row`); the shipped sizes never get that
  tight. History: PR #27 gave the values one column after the widest
  label, showed `wg0 down` and `no VPN`, and left gateway, DNS and byte
  totals to the Network tab; the owner reversed all three after testing
  4.6.0 (2026-11-20).
- Clock: `Time 14:05`, `Date Thu 5 Nov 2026` and `Zone Europe/Zurich` in
  the machine's zone, with English names whatever the locale; drawn again
  when the minute turns. The zone line is the zone's IANA name; a zone
  without one (a POSIX `TZ=CET-1CEST`, a copied `/etc/localtime`, which
  `log::zone_for` names `localtime`) shows its abbreviation in force
  (`CET`); no zone is `UTC`. A value too wide is cut from the start behind
  `…`, keeping the city; only when not even `…` and one letter fit beside
  the label is the label left out. It always has content. It has no short size; the header shows the time on a
  short screen. Wall time and zone come through `Data`, read once per frame
  by the app, so a DHCP zone that arrives later shows at the next minute.
- Hardware: three elements fed by one sampler, nothing pages. A label in Geo
  on the left, the value on the right; a value the machine does not provide
  drops out with no placeholder, and an element with nothing is not drawn.
  `temperatures`: the sensors that fit; those left out are the least
  important (the first CPU sensor stays, then hot ones before normal ones,
  then the order of `sensor_name`: CPU, GPU, Disk, RAM, WiFi, LAN, Chipset,
  Board, others), and those kept stay in that order. After the sensors, in
  a line no sensor needs, the fans: `Fans 1200 900 rpm` (`Fan 1200 rpm`
  for one); those that do not fit beside the label with `rpm` are left
  out, the first ones stay, one fan always stays, and a fan at 0 rpm drops
  out. The fan line goes first when lines run out. Sensors alone or fans
  alone are content. `cpu`: `CPU load`, `CPU clock`. `memory`: `RAM`,
  `zram` (`3.1 / 8.0 GiB`). Uptime, maker and model are on the This machine
  tab; the uptime is also in Connection.
- Temperature colours (`hardware::thresholds`): critical 5 C below `crit`;
  hot at `max` when that is below critical, else 15 C below `crit`; with
  `max` alone, critical 15 C above it; with no limit 80 and 95 C. Limits
  outside 40 to 150 C count as none. Hot draws the line in the warning
  colour, critical in the alert colour.

## Tests

`status/` unit tests (packing, layout list, each element inside its rect at
every size), the Status tab tests in `menu.rs` and `ui.rs`, the sampler
tests in `netstat.rs` and `hardware.rs`, the covered test in
`test/runtime/test-labwc-runtime.sh`, and in
`test/integration/test-session-packages.sh` the absence of
`/etc/thinfloe/status/`. The ignored test that writes PPM pictures per
element and size is for PR reviews.

## Not verified on hardware

- The status area as a whole on real screens: its place, the fonts, the
  hardware elements and the network list, the battery symbol, the alert
  colour (no device was below 10 %) and pages (only two devices).
- The network sampler on real interfaces.
- The public IP lookup against `api.ipify.org` from a real machine, and
  the `Public` row on screen.
- Hardware sensors: the names and labels are from memory (the development
  host is a VM with no hwmon); `k10temp`'s `tempN_max`, if it reports 70,
  would warn at 70 C; reading sensors every 5 s may wake a suspended
  discrete GPU (unmeasured).
- The Status tab with a real mouse.

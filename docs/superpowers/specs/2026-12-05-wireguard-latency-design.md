# WireGuard band, VPN tile, Latency tile and Remote desktop tile

## Intent

The owner wants to set up WireGuard from the menu and to see how the
network is doing while a remote desktop session runs. Today `wg0.conf` is
put into `~/.config/thinfloe/` by hand; the initramfs installs it and
enables `wg-quick@wg0` on every boot (`install_local_network` in
`thinfloe-lib.sh`). The menu shows only a WireGuard row in "Connections
now" (handshake age) and `VPN wg0 up` in the Connection element.

What the owner asked for, in the conversation of 2026-12-05:

- A WireGuard band on the Network tab: the conf file is pasted into a
  popup that opens with an Edit button; a switch turns the tunnel on and
  off; stats below.
- The private key is hidden in the popup.
- `PreUp`/`PostUp`/`PreDown`/`PostDown` are allowed: tfuser has root
  through sudo anyway.
- A VPN status tile with the connection stats.
- A tile for the outgoing connections of the remote desktop clients
  (ThinLinc, OxuLnk) that shows how the connection is doing: capacity,
  latency, endpoint.
- VPN health beyond bytes: loss, measured by ping to the VPN's DNS server
  (inside the tunnel) and to the VPN endpoint (outside the tunnel).
- A latency chart that tracks ping latency to several targets over time.
- The chart's targets are chosen automatically; no user-defined hosts
  for now.
- Pings are sent only while their results are used (a tile in the layout
  or the Network tab open), never all the time on every machine.

## Goals

1. Paste, edit and replace `wg0.conf` from the menu; turn the tunnel on
   and off at once; the choice survives a reboot.
2. Show the tunnel's state, endpoint, handshake, traffic, errors, and
   latency and loss inside and outside the tunnel.
3. Show each remote desktop connection's endpoint, latency, throughput
   and retransmits.
4. Show latency over the last five minutes for the automatic targets in
   one chart.

## Non-goals

- More than one tunnel, or an interface other than `wg0`.
- Building a conf from fields (keys, peers); the owner pastes a file.
- User-defined probe targets (later, maybe a list in Settings → Status).
- Measuring the line's spare capacity: the client cannot (see Remote
  desktop tile).
- Connections of programs other than the remote desktop clients.

## Anti-goals

- The private key or a preshared key on screen after it was saved.
- A probe that measures the wrong path: the endpoint ping must not go
  through the tunnel.
- A target that never answers ping shown as a fault (`100 % loss` in
  red): many VPN servers drop ping on their public address.
- A sudo call or a new process every second from the menu.

## Approaches

The measuring needs root in two places: `wg show` (handshake, per-peer
bytes) and the endpoint ping, which must carry WireGuard's firewall mark
(`SO_MARK`, `CAP_NET_ADMIN`). With `AllowedIPs = 0.0.0.0/0`, wg-quick
routes every packet without the mark into `wg0`, the endpoint's too.

1. **A root probe unit writing a state file (chosen).** A service runs
   always, pings the targets once a second, reads `wg show wg0 dump` and
   writes `/run/thinfloe/probe`. The menu reads the file without root.
   Same pattern as the battery reader. Keeps measuring while the menu
   restarts.
2. **The menu calls `sudo thinfloe-network wg-status` every second.**
   Simple, but a sudo'd Python process every second and a sudo journal
   line each time.
3. **One long-running sudo child of the menu.** No process per second, but
   one more root child to supervise, under the rule that no daemon
   outlives the menu.

The owner chose 1. The remote desktop tile needs no root: the clients run
as tfuser, and netlink `sock_diag` gives the menu its own TCP sockets'
`tcp_info`. Parsing `ss -tinp` was the other option, refused: a process
every second and an unstable text format.

## Design

Three parts, built and tested in this order, each its own branch (or
commit series) with its own gates:

1. WireGuard band and VPN tile.
2. Probe service and Latency tile (the VPN tile's latency and loss rows
   arrive here).
3. Remote desktop tile.

Part 1 already ships the probe service with its WireGuard half (see
Probe service), so the band's stats have one source from the start; part
2 adds the pings.

### Part 1: WireGuard band

A new band "WireGuard VPN" on the Network tab, after DNS.

```
Tunnel        [■ on ]                    [ Edit… ]
State         connected
Address       10.8.0.2/32
Endpoint      vpn.example.com:51820   (the address as written in the conf,
                                       then the resolved one when it differs)
Handshake     42 s ago
Traffic       ↓ 12.3 MB  ↑ 1.4 MB
Errors        (only when a counter is above 0)
```

- No saved conf: the band shows "No configuration" and **Add…**; the
  switch is disabled.
- **Edit… / Add…** opens a popup (a dialog like the WiFi password
  dialog) with a multi-line text field, Save and Cancel.
  - `PrivateKey` and every `PresharedKey` value show as `••••••`.
    On Save, a masked line keeps the saved value (a `PresharedKey` is
    matched to its peer by the peer's `PublicKey`); any other value
    replaces it. A masked key whose peer has no saved key is an error.
  - Save checks the text: one `[Interface]` with a `PrivateKey`, at
    least one `[Peer]` with `PublicKey` and `AllowedIPs`; keys are
    44-character base64 of 32 bytes (checked in the menu); then the
    menu writes the text to `$XDG_RUNTIME_DIR/thinfloe-wg-check.conf`
    (0600) and runs `sudo -n thinfloe-network wg-check <path>`, which
    copies it as root to `/run/thinfloe/network-tmp/<random>/wg0.conf`
    (wg-quick accepts only a file named `<iface>.conf` and re-runs itself
    through sudo when not root) and runs `wg-quick strip` on it. Hook lines
    are allowed. An error is shown in the
    popup and nothing is written.
  - Save writes `~/.config/thinfloe/wg0.conf` atomically, mode 0600, and,
    when the switch is on, applies it (below).
- **The switch** is `[wireguard] enabled` in `config.toml` (written by
  the menu through `store.rs`, as every key). Turning it on or off, and
  Save while on, run `sudo -n thinfloe-network wg-apply`, a new command:
  it copies the user's `wg0.conf` into `/etc/wireguard/wg0.conf` (0600,
  the directory 0700; refuse a symlink) and runs `systemctl restart
  wg-quick@wg0` when on, `systemctl stop wg-quick@wg0` when off, and
  answers `{"result": "ok"|"failed", "reason"}` with the last lines of
  `systemctl status` / the journal of the unit as the reason on a
  failure. The band shows the reason under the switch, the switch stays
  where the user put it.
- **Boot:** the menu writes `generated/wireguard`, one line `on` or
  `off`. `install_local_network` installs `wg0.conf` always and
  creates the `wg-quick@wg0` wants-link only when that file is missing
  or says `on`, so a home with a hand-made `wg0.conf` and no menu
  setting keeps today's behaviour. The legacy layout is unchanged.
- **Stats** come from `/run/thinfloe/probe` (Part 2's file, whose WireGuard
  lines part 1 already writes). State: `off` (switch off), `starting`
  (on, no handshake yet), `connected` (handshake not older than
  `HANDSHAKE_FRESH_S`), `idle` (muted: an older handshake, but nothing
  was sent since; WireGuard does a handshake only on traffic, so a quiet
  split tunnel is healthy), `no answer for N min` (warning: bytes were
  sent since the last handshake and nothing came back).
- The "Connections now" WireGuard row stays as it is.
- `config.toml` gets `[wireguard] enabled`; an old config without it
  reads as "on when `wg0.conf` exists", and the first write stores that.

### Part 1: VPN tile

A new status element `vpn` (one module in `status/`, one line in
`ELEMENTS`), sizes 1 x 2 and 2 x 1 like the Connection element, rows
in the same style (label left, value right, drop order):

| Label | Value | Drop |
|---|---|---|
| `VPN` | `connected` (good), `idle`, `off` (muted), `no answer 4 min` (warn) | 0 |
| `Endpoint` | `198.51.100.7:51820` | 2 |
| `Handshake` | `42 s ago` | 1 |
| `Inside` | `41 ms 2 %` (VPN DNS RTT and loss; part 2) | 1 |
| `Outside` | `18 ms`, `no answer` (muted) (endpoint; part 2) | 3 |
| `Traffic` | `↓ 12.3 MB ↑ 1.4 MB` | 4 |

Shown by default: no (`shown_by_default` false; the Latency tile
too, so a fresh machine sends no pings); the user adds it in
Settings → Status. With no conf it shows "No VPN set up" (muted).

### Probe service (part 1 the WireGuard half, part 2 the pings)

`overlay/usr/libexec/thinfloe/thinfloe-probe` (Python 3, like the other
root helpers) run by `thinfloe-probe.service` (root, `Restart=always`,
`WantedBy=multi-user.target`, no `Before=` on sysinit units). Once a
second it:

- reads `wg show wg0 dump` when `wg0` exists (and `wg show wg0
  fwmark`);
- reads `/sys/class/net/wg0/statistics/{rx,tx}_{errors,dropped}`;
- finds the targets (part 2):
  - `gateway`: the default route's gateway in the main table
    (`/proc/net/route`, not via `wg0`);
  - `vpn-endpoint`: each peer's endpoint address from `wg show`, pinged
    with `SO_MARK` set to the interface's fwmark when it has one;
  - `vpn-dns`: the first `DNS =` address of `/etc/wireguard/wg0.conf`
    that lies inside a peer's `AllowedIPs`; when there is none, no target
    (the owner chose the DNS server; no fallback guessing);
- pings only targets whose results are used (owner, 2026-12-05). The
  menu writes `/run/user/<uid of tfuser>/thinfloe-probe.want`
  (atomically; one word per line, `vpn` and/or `all`) and rewrites it
  every 10 s while it holds: `all` while the Latency tile is *shown* in
  the status layout, `vpn` while the VPN tile is shown or the Network
  tab is open. A hidden element is still a line of the layout (`-<id>`),
  so "in the layout" is not enough; a test checks that the default layout
  writes no want file. The service finds the uid with `getent passwd
  tfuser`, opens the file with `O_NOFOLLOW|O_NONBLOCK`, accepts a
  regular file only and reads at most 256 bytes. The menu
  removes the file when it ends; the service ignores a file older than
  30 s, so a crashed menu stops the pings. Without a fresh file the
  service does nothing but look at the want file every 10 s: no `wg`
  call, no ping. With `vpn` or `all` it reads `wg show` and the
  counters once a second; the WireGuard lines of the band and the VPN
  tile therefore exist only while one of them is shown;
- sends one ICMP echo to each wanted target, waits at most 1 s for the answers
  together (one raw socket per address family and mark, IPv4 and IPv6
  alike, ident per target), and writes the
  file atomically.

`/run/thinfloe/probe` (mode 0644) is a contract between the service, its
only writer, and the menu. One line per item, tab-separated, readers
ignore unknown trailing fields and unknown line kinds:

```
time<TAB><epoch_s>
wg<TAB><state up|down|absent><TAB><fwmark or -><TAB><rx_err><TAB><tx_err><TAB><rx_drop><TAB><tx_drop>
peer<TAB><pubkey><TAB><endpoint or -><TAB><handshake_epoch or 0><TAB><rx_bytes><TAB><tx_bytes>
ping<TAB><target-id><TAB><address><TAB><rtt_us or -><TAB><sent><TAB><answered><TAB><answered_ever 0|1>
```

`sent`/`answered` count since the target appeared; the menu computes loss
over its own window from the differences. `answered_ever` 0 after 10
sends means "no answer" (muted, no line in the chart), not loss. No
private key ever goes into the file (`wg show dump`'s first line carries
it and is dropped).

### Part 2: Latency tile

A new status element `latency`, sizes 2 x 2, 3 x 1, 2 x 1 like the
traffic graph (`status/network.rs`); shown by default: no.

- A sampler in the menu (with the network sampler's thread or its own)
  reads `/run/thinfloe/probe` once a second and keeps `WINDOW` (300)
  RTT samples per target; a target gone for longer than the window is
  dropped.
- One line per target, colours from the theme (a fixed order: gateway,
  endpoint, VPN DNS, remote desktop). A lost ping is a gap with a mark at
  the top edge. The y axis scales to the largest RTT in the window,
  rounded up to a nice step.
- Below or beside the chart, per target: name, last RTT, loss over the
  window (only when above 0), or `no answer` (muted).
- The remote desktop line (part 3) uses the TCP smoothed RTT of the
  connection, not a ping: it measures the real path, the server may not
  answer ping, and no root is needed.

### Part 3: Remote desktop tile

A new status element `remote` (sizes as the Connection element; shown by
default: no).

- **Source:** netlink `NETLINK_SOCK_DIAG` / `inet_diag` dump of IPv4
  and IPv6 TCP sockets in state ESTABLISHED with `INET_DIAG_INFO`, once a
  second in the menu, without root. Sockets are tied to programs through
  `/proc/<pid>/fd` → `socket:[inode]` for tfuser's processes.
- **Transport:** both clients use TCP. ThinLinc runs over SSH (TCP 22);
  OxuLnk's client speaks OxuVNC over one WebSocket (`wss:`) to its
  master (OxuLnk spec 2026-05-19, multiplexed transport). So `tcp_info`
  covers both; no UDP source is needed.
- **Which programs:** the processes the menu itself started from the
  ThinLinc and OxuLnk tiles (the menu knows their pids and which tile),
  and all their descendants (ThinLinc runs `ssh` under `tlclient`),
  found through `/proc/<pid>/stat` parent links. Not by
  `/proc/<pid>/exe`: `Exec=oxulnk-desktop` has no path, and a wrapper
  script shows as its interpreter. Loopback connections are left out.
- **Rows** for the connection with the most bytes received (others as
  `+N`):

| Label | Value |
|---|---|
| `Session` | `ThinLinc` / `OxuLnk`, `none` (muted) |
| `Server` | `203.0.113.9:22` |
| `Latency` | `23 ms ±4` (`tcpi_rtt`, `tcpi_rttvar`) |
| `Down` | `4.2 MB/s` now, `peak 11 MB/s` |
| `Up` | `120 kB/s` |
| `Retrans` | `3/s` (warn above 0 over the last 10 s), from `tcpi_total_retrans` |
| `Via` | `VPN` when the socket's local address is one of `wg0`'s addresses (the main table misses wg-quick's table 51820 for a full tunnel) |

- **Capacity:** the client cannot measure the line's spare capacity (the
  sender knows its congestion window; for screen data that is the
  server). The tile shows throughput now and the session's peak; the
  retransmits show when the link is at its limit. `tcpi_delivery_rate`
  measures our sending side only and is not shown.

## Constraints from the project

- Every status element: one module in `status/`, one line in
  `status::ELEMENTS`, `draw` pure and inside its rect, colours from the
  theme and sizes from `brand.rs` (`ui_code_has_no_style_literals`).
- `config.toml` is written only by the menu; readers before the menu use
  `generated/`.
- The network config is installed by the initramfs, never by a unit; the
  live switch only starts and stops `wg-quick@wg0`, it does not install
  units at boot.
- The initramfs has no `cut`, `head`, `wc` and friends; no `exit` in a
  hook.
- A fresh install's home copy keeps leaving out `wg0.conf`
  (`IDENTITY_EXCLUDES`); `generated/wireguard` may travel (without a
  conf it changes nothing).
- New overlay files and units must be `Makefile` prerequisites
  (`OVERLAY_DIRS`) and enabled in the Dockerfile; no `Before=` on a
  sysinit unit.
- `/run/thinfloe/probe` is a new contract and gets a line in CLAUDE.md
  and a note in `docs/notes/`.
- Changelog fragments under `CHANGES.d/new/`, one per part.

## Left to the builder

- Whether the latency sampler shares the network sampler's thread.
- The exact netlink code (a crate such as `netlink-packet-sock-diag`, or
  hand-rolled `libc` calls); keep the dependency small.
- Colours of the chart lines within the theme.
- Tests: Python unit tests for `thinfloe-probe` (target finding, file
  format, no private key in the output) and `thinfloe-network wg-apply`
  with fake `systemctl`/`wg`; Rust tests for the conf masking and
  validation, the probe file parser, the elements' drawing at every size;
  an integration test that the unit is enabled and the file is written in
  the image; a QEMU smoke for the switch if a WireGuard peer can be set up
  in the test (else an owner check).

## To check while building

- `wg-quick` with `DNS =` calls `resolvconf`. Ubuntu's `systemd-resolved`
  package (in the image) ships `/usr/sbin/resolvconf` as a link to
  `resolvectl` and `Provides: resolvconf` (checked on 24.04's package).
  Confirm the link survives `slim-rootfs.sh` and that a conf with
  `DNS =` comes up; `DNS =` is accepted as written, never rewritten.
- `wg-quick strip` accepts a path outside `/etc/wireguard` only when the
  file is named `<iface>.conf` (checked in the image's wg-quick).

This note covers the WireGuard VPN band on the Network tab, the VPN status element, the root helper commands behind them and the probe service that measures the tunnel, its pings and the Latency element. The Remote desktop element, which shares the Latency chart, is the last section.

## One tunnel

There is one interface, `wg0`. Its configuration lives in
`~/.config/thinfloe/wg0.conf` (mode 0600, written atomically by the menu) and
reaches `/etc/wireguard/wg0.conf` in only two ways: `install_local_network()`
in the initramfs at boot, and `thinfloe-network wg-apply` while the machine
runs. The switch is `[wireguard] enabled` in `config.toml`, written only
through the store, and `generated/wireguard` (the header line, then `on` or
`off`), which the initramfs reads.

## The band and the editor

The band is in `wgband.rs` (state) and `network_ui.rs` (drawing), like the
Time band: outside the Apply group, saved at once. Each click becomes a
request that runs as a job (`jobs::wg_save`, `jobs::wg_switch`).

- No `wg0.conf`: the band offers *Add*, and the switch does nothing.
- With one: the switch, *Edit* and the rows State, Address, Endpoint,
  Handshake, Traffic and, when a counter is above zero, Errors. The Endpoint
  row shows the address as written, and the resolved one in brackets when the
  probe saw that peer at another address (never another peer's address).
- The editor shows the file with every `PrivateKey` and `PresharedKey`
  value replaced by `••••••` (six U+2022). On save a mask is replaced by the
  saved key again; a preshared key is matched by the peer's public key, so
  peers can be reordered. A mask with no saved key is refused. A key is 44
  characters of base64 (32 bytes). The file may be up to 64 KiB.
- Save: the menu writes the text to `$XDG_RUNTIME_DIR/thinfloe-wg-check.conf`
  (0600) and runs `thinfloe-network wg-check`, removes the check copy,
  stores the switch as shown on the first save, then writes `wg0.conf`. When
  the switch is on, `wg-apply on` follows.
- A refused check, a switch that cannot be stored or an unwritten file keeps
  the text in the editor with the reason (no `wg0.conf` is written without
  its switch, which would start the tunnel at the next boot). A file that was written but not installed closes the editor and
  shows the reason in the band. A switch that was not written goes back; one
  that was written but not applied stays and shows the reason.

## Root helper commands

`thinfloe-network` has two commands for the band (both print one JSON line;
exit 0, 1 on a failure, 2 on misuse).

- `wg-check <path>`: accepts only the check file above. It copies it to a
  private directory under `/run/thinfloe/network-tmp/`, named `wg0.conf`,
  and runs `wg-quick strip` on the copy (10 s limit). The reason of a
  rejection is the first lines of `wg-quick`'s message, cut at 300
  characters.
- `wg-apply on|off`: under the tool's lock, installs the home's `wg0.conf`
  when there is one as `/etc/wireguard/wg0.conf` (mode 0600, directory 0700,
  through a temp file; a link is refused), then `systemctl restart` (on) or
  `stop` (off) `wg-quick@wg0`. `on` without a saved file fails with
  "No WireGuard configuration saved". On a failing unit the reason is the
  last five journal lines of the unit.

## The switch at boot

`install_local_network()` copies `wg0.conf` into the new root and enables
`wg-quick@wg0` unless the last `on` or `off` line of `generated/wireguard`
says `off`. A missing file, a link or no such line means on, so a home
from before the band keeps its tunnel. A 4.x home (`home-layout` is
`legacy`) has no switch file and always starts the tunnel. With the switch
off the file is still installed, so *on* later needs no reboot.

## The probe service

`thinfloe-probe.service` runs `/usr/libexec/thinfloe/thinfloe-probe` as root.
It has no `Before=`. It is idle unless the menu's want file asks: it looks at
that file every 10 s and makes no `wg` call. While a fresh want file holds
`vpn` or `all` it reads `wg show wg0 dump` and the interface counters once a
second and writes the probe file. A round whose `wg show` and route read left
less than 0.2 s of its second to wait for answers is not counted (no false
loss). A round that fails (a `wg` error, say) is tried again within the second
while the want stays; the log gets the first failure, then the same one at
most once a minute, a changed one at once, and one line when rounds work
again. Without a want it removes the probe
file. `thinfloe-probe --once`, which the image test runs, makes one round
without pings: its probe file has no `ping` lines.
The private key and the preshared keys of the dump are dropped in the
parser; they never reach the probe file.

The menu wants the probe while the VPN element is shown or the Network tab
is open. A hidden element asks for nothing, so the default layout writes no
want file.

### The want file

`$XDG_RUNTIME_DIR/thinfloe-probe.want` (`/run/user/<uid of tfuser>/` for the
service), the words `vpn` and `all`, one per line. Only the menu writes it, every
10 s, and removes it when it ends. The service reads at most 256 bytes,
opens it with `O_NOFOLLOW|O_NONBLOCK`, accepts a regular file only and
ignores one with a modification time more than 30 s away from its clock, in
the past or in the future.

### The probe file

`/run/thinfloe/probe`, mode 0644, written atomically by the service only.
Lines, tab-separated:

```
time<TAB>epoch_s
wg<TAB>up|down|absent<TAB>fwmark or -<TAB>rx_err<TAB>tx_err<TAB>rx_drop<TAB>tx_drop
peer<TAB>pubkey<TAB>endpoint or -<TAB>handshake_epoch or 0<TAB>rx_bytes<TAB>tx_bytes
ping<TAB>gateway|vpn-endpoint|vpn-dns<TAB>address<TAB>rtt_us or -<TAB>sent<TAB>answered<TAB>answered_ever 0|1
```

`ping` lines name a target and carry its counters; see Pings below. One `peer`
line per peer. Readers ignore unknown trailing fields and line
kinds and drop a malformed line. The menu reads at most 16 KiB, 64 peers,
and cuts text at 64 characters. `up` and `down` come from the interface
flags in `/sys/class/net/wg0` (a WireGuard link has no carrier); `absent`
means no such interface, and then there is no `peer` line.

### Pings

The service pings only what the want file asks for. `vpn` gives the VPN
endpoint of each peer and the VPN DNS server; `all` adds the default
gateway. Peers behind one address give one endpoint target.
The VPN DNS server is the first `DNS =` entry of
`/etc/wireguard/wg0.conf` that is an address inside a peer's
`AllowedIPs`. Each second one echo goes to every target over a raw socket,
and the round waits at most 1 s for the answers. The endpoint ping carries
`SO_MARK` set to the interface's fwmark, so it leaves outside the tunnel
even with `AllowedIPs = 0.0.0.0/0`. The echo idents start at the service's
pid, so another ping on the host keeps its own; a socket for a fwmark no
target uses any more is closed.

A `ping` line holds the round trip in microseconds (`-` when the echo was not
answered), the echoes sent and answered since the target appeared, and
`answered_ever` (1 once it has answered). The service forgets a target
missing from a round, and its counters start again when it returns; the
menu keeps a gone target's history for the 300 s of its window.

How the menu words a target (`probe::ping_text`); the first that applies
wins, in the order `no answer`, `no data`, `waiting`, `lost`, then the time:

| shown | when |
|---|---|
| `4.2 ms`, `41 ms`, `41 ms 2 %` | it answers; the loss over the last five minutes only above 0 |
| `waiting` (muted) | it has not answered yet and has had fewer than 10 sends |
| `no answer` (muted) | it never answered in 10 or more sends |
| `no data` (muted) | the newest reading does not list it, or it is older than 5 s (each second since adds a gap to the chart) |
| `lost` (warning) | it has answered before and the last second went unanswered |

Loss is never shown for a target that never answered: a server that drops
ping is not a lossy link. The menu keeps 300 samples a second per target
(`WINDOW`).

## The Latency status element

`status/latency.rs`, id `latency`, sizes 2x2, 3x1 and 2x1, source Probe,
hidden until added in Settings, Status. It draws a line per target over the
last five minutes (gateway, VPN server, VPN DNS) with a time axis and a
millisecond axis up to the largest round trip. A lost ping is a gap with a
short mark at the top edge; a target that never answered has no line. The
legend carries each target's colour and its `ping_text`; it stands below the
graph in 2x2 and beside it in 3x1, and 2x1 shows only the newest values. While
the element is shown the menu asks the probe for `all`; the VPN element and
the Network tab ask for `vpn`. A window covering the menu does not stop the
probe: the history matters most while a remote session runs in front. The VPN element and the WireGuard band show
the same readings as the rows Inside (the VPN DNS server) and Outside (the VPN
endpoint).

## Tunnel states

The word of the VPN element and the band's State row (`probe::tunnel`), in
the order the checks run:

| state | when |
|---|---|
| No VPN set up | no `wg0.conf` |
| off | the switch is off |
| no data | no probe reading, one older than 5 s, or no `wg` line |
| down | the interface is not up (or absent) |
| starting | up, no peer has had a handshake |
| connected | the newest handshake is at most 180 s old |
| no answer for N min | older, and packets went out since that handshake and none came back |
| idle | older, with no such unanswered traffic |

## The VPN status element

`status/vpn.rs`, id `vpn`, sizes 1x2 and 2x1, source Probe, refresh 1 s,
hidden until added in Settings, Status. It shows the state, and for a tunnel
with peers the endpoint, handshake age and bytes of the newest peer. When
rows do not fit they go in the order traffic, Outside, endpoint, then
handshake and Inside. Notes on
the status area: [status-area.md](status-area.md).

## The Remote desktop status element

`status/remote.rs`, id `remote`, sizes 1x2 and 2x1, source Remote, refresh
1 s, hidden until added in Settings, Status. Rows: Session (the client of the shown connection, else of the first session, with
`+N` for further connections), Server, Latency (round trip with its jitter),
Down (bytes per second, with the connection's peak), Up, Retrans (per second, in the warning
colour for 10 s after a retransmission) and Via (`VPN` when the local
address is the one of `wg0`). Without a session it shows `none`.

### Which sockets

The menu itself reads the TCP sockets, not a root helper, and only those of
the ThinLinc and OxuLnk jobs it started from their tiles (`remote.rs`). A
process belongs to a job when it is the job's group leader, a descendant of
it, or in its process group; `/proc/<pid>/fd` gives the socket inodes and
loopback peers are left out. Nothing else on the machine is looked at.

### sock_diag

`sockdiag.rs` asks the kernel over a netlink `sock_diag` socket for the
established TCP sockets with their `tcp_info`: round trip and its variance,
bytes received and acknowledged, retransmissions. The rates are the change
in bytes between two readings a second apart, shown as `MB/s`; the peak is kept per socket until it
closes. A socket last read more than 3 s before (the sampler rested) shows
no rate at its first reading after the pause, not an average over the pause.
Connections with the same byte count are ordered by server, then by socket,
so the shown one does not change from second to second. An IPv4-mapped IPv6
address is shown as IPv4. A host without IPv6 is
fine. A failed query keeps the last values and leaves a gap in the line; the
menu logs it once per run of failures.

### When it runs

The sampler thread sleeps unless the Remote desktop or the Latency element
is shown. A window that covers the menu does not stop it, so the history
goes on while the session runs in front. The VPN and Latency probe files are
independent of it.

### The Remote line in the Latency chart

When a session has round trips, the Latency element adds a Remote line after
the probe's targets. It comes from the connection's TCP round trip, not from
a ping, with the same legend and no jitter figure.

### Why no capacity

The client cannot measure the line's spare capacity: the sender knows its
congestion window, and for screen data the sender is the server. The element
shows the throughput now and the connection's peak; the retransmits show when
the link is at its limit. `tcpi_delivery_rate` measures only our sending side
and is not shown.

## Tests and owner checks

- `test/unit/test_probe.py` (the service), `test/unit/test_network.py`
  (`wg-check`, `wg-apply`), `test/integration/test-probe-image.sh` (the unit
  is enabled and idle), `test-initramfs-home.sh` (the boot switch),
  `cargo test` in `src/thinfloe-menu` (`wgconf`, `wgband`, `probe`,
  `status/vpn`, `status/latency`, `status/remote`, `sockdiag`, `remote`).
- Owner checks on hardware: save a configuration from a real provider, switch
  on, see *connected* within a few seconds and traffic grow; switch off and
  see the interface gone; reboot with the switch off and see it stay off;
  add the VPN element in Settings, Status and see it follow; start a ThinLinc
  or OxuLnk session from its tile, add Remote desktop and see the server,
  round trip and rates, and the Remote line in the Latency element.

This note covers the WireGuard VPN band on the Network tab, the VPN status element, the root helper commands behind them and the probe service that measures the tunnel. Latency and remote-desktop readings are not part of it yet.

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
  probe saw another.
- The editor shows the file with every `PrivateKey` and `PresharedKey`
  value replaced by `••••••` (six U+2022). On save a mask is replaced by the
  saved key again; a preshared key is matched by the peer's public key, so
  peers can be reordered. A mask with no saved key is refused. A key is 44
  characters of base64 (32 bytes). The file may be up to 64 KiB.
- Save: the menu writes the text to `$XDG_RUNTIME_DIR/thinfloe-wg-check.conf`
  (0600) and runs `thinfloe-network wg-check`, removes the check copy, then
  writes `wg0.conf`. The first save also stores the switch as shown. When the
  switch is on, `wg-apply on` follows.
- A refused check or an unwritten file keeps the text in the editor with the
  reason. A file that was written but not installed closes the editor and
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
second and writes the probe file. Without a want it removes the probe file.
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
ignores one with a modification time older than 30 s.

### The probe file

`/run/thinfloe/probe`, mode 0644, written atomically by the service only.
Lines, tab-separated:

```
time<TAB>epoch_s
wg<TAB>up|down|absent<TAB>fwmark or -<TAB>rx_err<TAB>tx_err<TAB>rx_drop<TAB>tx_drop
peer<TAB>pubkey<TAB>endpoint or -<TAB>handshake_epoch or 0<TAB>rx_bytes<TAB>tx_bytes
```

One `peer` line per peer. The menu also reads `ping` lines, which the
service does not write yet. Readers ignore unknown trailing fields and line
kinds and drop a malformed line. The menu reads at most 16 KiB, 64 peers,
and cuts text at 64 characters. `up` and `down` come from the interface
flags in `/sys/class/net/wg0` (a WireGuard link has no carrier); `absent`
means no such interface, and then there is no `peer` line.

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
rows do not fit they go in the order traffic, endpoint, handshake. Notes on
the status area: [status-area.md](status-area.md).

## Tests and owner checks

- `test/unit/test_probe.py` (the service), `test/unit/test_network.py`
  (`wg-check`, `wg-apply`), `test/integration/test-probe-image.sh` (the unit
  is enabled and idle), `test-initramfs-home.sh` (the boot switch),
  `cargo test` in `src/thinfloe-menu` (`wgconf`, `wgband`, `probe`,
  `status/vpn`).
- Owner checks on hardware: save a configuration from a real provider, switch
  on, see *connected* within a few seconds and traffic grow; switch off and
  see the interface gone; reboot with the switch off and see it stay off;
  add the VPN element in Settings, Status and see it follow.

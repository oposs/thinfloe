# WireGuard band, VPN, Latency and Remote desktop tiles Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Set up and switch WireGuard from the Network tab, and show tunnel health, ping latency and the remote desktop connection in three new status elements.

**Architecture:** A root service `thinfloe-probe` reads `wg show wg0 dump` and pings, gated by a want file the menu rewrites while a consumer is shown, and writes `/run/thinfloe/probe`; the menu reads that file in a sampler thread. The conf is edited in the menu (masked keys), checked and installed as root by two new `thinfloe-network` commands, and switched by `[wireguard] enabled` with `generated/wireguard` for the initramfs. The remote desktop tile reads the menu's own TCP sockets with netlink `sock_diag`, no root.

**Tech Stack:** Rust (menu crate, egui + shadcn-egui lyra, libc), Python 3 root helpers, POSIX sh in the dracut module, systemd units, bash integration tests.

**Spec:** [docs/superpowers/specs/2026-12-05-wireguard-latency-design.md](../specs/2026-12-05-wireguard-latency-design.md). Pushback review: `paad/pushback-reviews/2026-12-05-2026-12-05-wireguard-latency-design-pushback.md` (its fixes are in the spec).

Worktree: `/scratch/oetiker/claude-worktrees/thinfloe-wireguard`, branch `feature/wireguard`. One branch, one commit series: Part 1 (Tasks 1-11), Part 2 (Tasks 12-15), Part 3 (Tasks 16-20). This replaces the spec's "each its own branch".

## Global Constraints

- Builds and tests on this host: at most 4 cores (`CARGO_BUILD_JOBS=4`, `cargo … -j 4`, `--test-threads=4`; the Makefile's `BUILD_JOBS`/`TEST_THREADS` already cap it). Run plain `cargo test` under `systemd-run --user --scope -q -p MemoryMax=2G --`.
- Image targets (`make test`, `make test-integration`, `make test-runtime`, `make qemu-smoke*`) only as `flock -o /scratch/oetiker/claude-tmp/dbrrg-build.lock make VERSION=wireguard …`. Never `touch` `.ubuntu-container`; to force a rebuild remove it.
- Temporary files only under `/scratch/oetiker/claude-tmp/` (or the Makefile's `TMPDIR`), never `/tmp`.
- One interface only: `wg0`. Conf path in the home: `~/.config/thinfloe/wg0.conf` (`ConfigDir::wg0()`), mode 0600, written atomically (`atomic::write`).
- Mask text, exact: `••••••` (six U+2022). Keys: 44-character base64 of 32 bytes.
- Check copy: `$XDG_RUNTIME_DIR/thinfloe-wg-check.conf`, 0600; root copy `/run/thinfloe/network-tmp/<random>/wg0.conf`.
- `config.toml` only through `store.rs`; new table `[wireguard] enabled`; generated file `generated/wireguard` = `HEADER` line, then `on` or `off`.
- Probe file `/run/thinfloe/probe`, mode 0644, written atomically by `thinfloe-probe` only. Want file `/run/user/<uid of tfuser>/thinfloe-probe.want` (`$XDG_RUNTIME_DIR/thinfloe-probe.want` in the menu), words `vpn`/`all`, one per line, rewritten every 10 s, ignored when older than 30 s, read at most 256 bytes, `O_NOFOLLOW|O_NONBLOCK`, regular files only.
- `HANDSHAKE_FRESH_S` = 180 (exists in `nettab.rs`); `WINDOW` = 300 samples, one a second.
- New status elements `vpn`, `latency`, `remote`: `shown_by_default` false; one module in `status/`, one line in `ELEMENTS`; `draw` pure and inside its rect; colours from the theme, sizes from `brand.rs`; every new UI file is added to the list in `brand.rs` `ui_code_has_no_style_literals`.
- No `Before=` in the new unit. No `exit` in a dracut hook; the initramfs has only builtins plus `module-setup.sh`'s commands (no `cut`, `head`, `wc`, …).
- New overlay files are picked up by `OVERLAY_FILES`/`OVERLAY_DIRS` (`find overlay`) in the `Makefile`; no line needed there, but a new unit is enabled in the Dockerfile's `systemctl enable` block.
- Changelog: one fragment per part in `CHANGES.d/new/`, named `$(date -u +%Y%m%d-%H%M)-$(openssl rand -hex 2)-<topic>.md`, entries per the user's CHANGES rules (what the reader sees, three sentences max, no source names).
- Commit messages end with the line `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`.

## Review Focus

1. **A masked line the user did not touch, in a pasted conf with peers reordered or a peer added.** Expected: each masked `PresharedKey` gets the saved key of the peer with the same `PublicKey`; a masked key for a new peer is an error, never another peer's key. Test: Task 1 `unmask_matches_preshared_keys_by_public_key`.
2. **`wg show wg0 dump` peer lines carry the preshared key in field 2, not only the interface line.** Expected: neither the private nor any preshared key reaches `/run/thinfloe/probe`. Test: Task 5 `test_no_key_in_output`.
3. **`wg-check` given a path other than the check file (a link, `/etc/shadow`, a file in another directory).** Expected: refused before reading, so a root read cannot leak another file into the reason. Test: Task 3 `test_wg_check_refuses_other_paths`.
4. **Switch on with `wg-quick` failing (bad DNS, endpoint unresolvable).** Expected: the switch stays on, the reason from the unit's journal shows under it, the state reads `down`, not `starting` forever. Tests: Task 3 `test_wg_apply_failure_reason`, Task 6 `tunnel_is_down_when_enabled_without_interface`.
5. **A stale or missing probe file (service stopped, menu restarted).** Expected: band and tile say `no data` (muted), never a frozen `connected`. Test: Task 6 `a_stale_reading_is_no_data`.

---

# Part 1: WireGuard band, VPN tile, probe service (WireGuard half)

### Task 1: wg0.conf parsing, validation and masking

**Files:**
- Create: `src/thinfloe-menu/src/wgconf.rs` (register `pub mod wgconf;` in `lib.rs`)
- Test: same file, `#[cfg(test)] mod tests`

**Interfaces:**
- Consumes: nothing.
- Produces:
  - `pub const MASK: &str = "••••••";`, `pub const MAX_BYTES: usize = 64 * 1024;`
  - `pub struct Peer { pub public_key: String, pub preshared_key: Option<String>, pub endpoint: Option<String>, pub allowed_ips: Vec<String> }`
  - `pub struct Conf { pub private_key: String, pub address: Vec<String>, pub dns: Vec<String>, pub peers: Vec<Peer> }` (all `Debug, Clone, PartialEq, Eq`)
  - `pub fn key_ok(s: &str) -> bool`
  - `pub fn parse(text: &str) -> Result<Conf, String>` (validates)
  - `pub fn mask(text: &str) -> String`
  - `pub fn unmask(edited: &str, saved: Option<&str>) -> Result<String, String>`

Rules: sections `[Interface]`/`[Peer]` and keys case-insensitive (as `wg-quick`), `#` starts a comment, values trimmed, list values split on `,`. Unknown keys (hooks, `Table`, `MTU`, …) pass through untouched. `mask` and `unmask` change only the value of `PrivateKey`/`PresharedKey` lines and keep every other byte (line ends normalised to `\n`).

- [ ] **Step 1: Write the failing tests**
  - `key_ok_takes_base64_of_32_bytes`: a real key (`"yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk="`) true; 43 chars, 45 chars, `!` in it, last data char `B` before `=` (non-zero padding bits) all false.
  - `parse_requires_interface_key_and_a_peer`: exact errors `"No [Interface] section"`, `"More than one [Interface] section"`, `"[Interface] has no PrivateKey"`, `"No [Peer] section"`, `"A [Peer] has no PublicKey"`, `"A [Peer] has no AllowedIPs"`, `"PrivateKey is not a WireGuard key"`, `"PublicKey is not a WireGuard key"`; over `MAX_BYTES` → `"The configuration is larger than 64 KiB"`.
  - `parse_accepts_hooks_dns_and_mixed_case`: `PostUp = iptables …`, `dns = 10.8.0.1, corp.example`, `[peer]` → `Ok`, `dns == ["10.8.0.1","corp.example"]`.
  - `mask_hides_private_and_preshared_keys`: output contains `MASK` twice, no key text, all other lines byte-equal.
  - `unmask_restores_masked_keys`: `unmask(&mask(t), Some(t)) == Ok(t)`.
  - `unmask_matches_preshared_keys_by_public_key`: saved has peers A, B with PSKs; edited swaps the peer order and adds peer C with a masked PSK → `Err` naming C's key's first 8 chars; without C → each PSK back on its own peer.
  - `unmask_takes_a_new_value_as_typed`: a pasted new `PrivateKey` replaces the saved one.
  - `a_masked_key_without_a_saved_value_is_an_error`: `unmask(masked, None)` → `Err("The masked PrivateKey has no saved value; paste the key")`.
- [ ] **Step 2:** `cargo test -j 4 wgconf` in `src/thinfloe-menu` → FAIL (module missing).
- [ ] **Step 3: Implement** the six items. `key_ok`: 44 chars, chars 0..43 in the base64 alphabet, char 43 in `AEIMQUYcgkosw048` (low two bits zero), char 44 `=`; no base64 crate. `unmask` works per section: first collect each `[Peer]` section's `PublicKey`, then replace masked values; the PSK error text: `"The masked PresharedKey of peer <first 8 chars of its PublicKey>… has no saved value"`.
- [ ] **Step 4:** same command → PASS; `cargo clippy -j 4 --all-targets -- -D warnings` clean.
- [ ] **Step 5: Commit** `menu: wg0.conf parser, checks and key masking`.

### Task 2: `[wireguard] enabled` and `generated/wireguard`

**Files:**
- Modify: `src/thinfloe-menu/src/config.rs` (new `WireguardCfg`, field `wireguard` of `ThinfloeConfig` and its `Default`)
- Modify: `src/thinfloe-menu/src/generated.rs` (`Table::Wireguard`, `files()`, `render("wireguard")`, `mode_of` 0644)
- Modify: `src/thinfloe-menu/src/store.rs` (`ALL_FILES` gets `"wireguard"`, length 9)
- Modify: `src/thinfloe-menu/src/convert.rs` (`from_generated` reads `generated/wireguard` back)

**Interfaces:**
- Produces:
  - `#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)] #[serde(default)] pub struct WireguardCfg { #[serde(skip_serializing_if = "Option::is_none")] pub enabled: Option<bool> }`
  - `impl WireguardCfg { pub fn effective(&self, conf_exists: bool) -> bool }` — `enabled.unwrap_or(conf_exists)`
  - `Table::Wireguard` with `files() == ["wireguard"]`
  - `render(cfg, "wireguard", _)`: `enabled == None` → `Ok(None)` (no file: the initramfs keeps today's behaviour); `Some(true)` → `"{HEADER}\non\n"`; `Some(false)` → `"{HEADER}\noff\n"`.
  - `pub fn wireguard_from_generated(body: &str) -> WireguardCfg` in `convert.rs` (last `on`/`off` line after `strip_header`; neither → `None`).

- [ ] **Step 1: Failing tests**: `generated::tests::table_wireguard_files` (the three render cases above, `mode_of("wireguard") == 0o644`); `config` round trip: a `config.toml` without `[wireguard]` parses to `enabled: None` and serialises without the table; `effective` truth table; `store::tests::update_regenerates_only_its_table` extended so `Table::Wireguard` writes only `generated/wireguard`; `convert` test `wireguard_reads_back`.
- [ ] **Step 2:** `cargo test -j 4 generated store config convert` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** PASS; clippy clean.
- [ ] **Step 5: Commit** `menu: [wireguard] enabled and generated/wireguard`.

### Task 3: `thinfloe-network wg-check` and `wg-apply`

**Files:**
- Modify: `overlay/usr/bin/thinfloe-network` (docstring, `USAGE`, `COMMANDS` with arity, two commands)
- Test: `test/unit/test_network.py` (new `WireguardTests(Env)`)

**Interfaces:**
- Produces (CLI, run as root through `sudo -n /usr/bin/thinfloe-network`):
  - `wg-check <path>` → `{"result": "ok", "reason": ""}` exit 0, or `{"result": "failed", "reason": …}` exit 1. `<path>` must equal `<runtime>/thinfloe-wg-check.conf` where `<runtime>` is `RUNTIME_DIR` (env `TF_NETWORK_RUNTIME`, default `/run/user/<uid of tfuser>`); else exit 2 with reason `"wg-check takes only the menu's check file"`.
  - `wg-apply on|off` → same answer shape; anything but `on`/`off` exit 2.
  - New env-overridable constants: `WG_QUICK` (`TF_NETWORK_WG_QUICK`, `wg-quick`), `SYSTEMCTL` (`TF_NETWORK_SYSTEMCTL`, `systemctl`), `JOURNALCTL` (`TF_NETWORK_JOURNALCTL`, `journalctl`), `ETC_WIREGUARD` (`TF_NETWORK_ETC_WG`, `/etc/wireguard`), `WG_APPLY_TIMEOUT = 60`.

Behaviour: `wg-check` reads the file with `read_home_file` (no link, regular, ≤64 KiB), writes it 0600 as `wg0.conf` in a fresh `tempfile.mkdtemp(dir=WORK_DIR)` (dir 0700), runs `WG_QUICK strip <copy>` (`TOOL_TIMEOUT`), removes the dir; a non-zero exit fails with stderr's non-empty lines joined, cut to 300, or `"wg-quick rejected the configuration"`. `wg-apply` takes `lock_file()`, refuses a link at `.config` or `.config/thinfloe` (as `generated_dir`), reads `~/.config/thinfloe/wg0.conf` with `read_home_file`; when present installs it to `ETC_WIREGUARD/wg0.conf` (dir created 0700; a link at the dir or the file is refused with `"/etc/wireguard is a link"`/`"wg0.conf in /etc/wireguard is a link"`; temp file + rename; 0600). `on` without a conf fails `"No WireGuard configuration saved"`; `on` runs `SYSTEMCTL restart wg-quick@wg0`, `off` runs `SYSTEMCTL stop wg-quick@wg0`; on a non-zero exit the reason is the output of `JOURNALCTL -u wg-quick@wg0 -n 5 --no-pager -o cat` joined with `" "`, cut to 300, else `"systemctl <verb> wg-quick@wg0 failed (exit N)"`.

- [ ] **Step 1: Failing tests** (fake `wg-quick`, `systemctl`, `journalctl` via `Env.script`; `HOME_DIR`, `ETC_WIREGUARD`, `WORK_DIR`, `RUNTIME_DIR`, `LOCK` patched):
  - `test_wg_check_copies_to_a_conf_named_wg0`: fake `wg-quick` records `$2`; it ends in `/wg0.conf` under `WORK_DIR`; the work dir is gone afterwards; answer ok.
  - `test_wg_check_reports_wg_quick_stderr`: fake prints `Line unrecognized: 'Foo=1'` on stderr, exits 1 → rc 1, that text as reason.
  - `test_wg_check_refuses_other_paths`: `/etc/passwd`, a symlink named `thinfloe-wg-check.conf` elsewhere, and a link at the right path → rc 2 or 1, fake `wg-quick` never called, no file content in stdout.
  - `test_wg_apply_on_installs_and_restarts`: `etc/wireguard` 0700, `wg0.conf` 0600 equal to the home file; calls `["systemctl restart wg-quick@wg0"]`.
  - `test_wg_apply_off_stops`: `systemctl stop wg-quick@wg0`; without a home conf still rc 0.
  - `test_wg_apply_on_without_conf_fails`.
  - `test_wg_apply_failure_reason`: `systemctl` exits 1, `journalctl` prints two lines → reason is both joined.
  - `test_wg_apply_refuses_links`: linked home conf, linked `.config/thinfloe`, linked `etc/wireguard` → rc 1, nothing installed.
  - `test_usage_takes_arguments`: `main(["status","x"])`, `main(["wg-apply"])`, `main(["wg-apply","maybe"])` → 2; `main(["status"])` still works.
- [ ] **Step 2:** `python3 -m unittest test/unit/test_network.py -k Wireguard` (from repo root) → FAIL.
- [ ] **Step 3: Implement**; `main` validates arity per command (`COMMANDS = {name: (func, nargs)}`).
- [ ] **Step 4:** `python3 scripts/run-unit-tests.py -j 4 test/unit` → PASS.
- [ ] **Step 5: Commit** `network: wg-check and wg-apply for the WireGuard band`.

### Task 4: The initramfs honours `generated/wireguard`

**Files:**
- Modify: `overlay/usr/lib/dracut/modules.d/90thinfloe/thinfloe-lib.sh` (`install_local_network` and its comment)
- Test: `test/integration/test-initramfs-home.sh` (section `# install_local_network by layout`, near line 1530)

**Interfaces:**
- Consumes: Task 2's file format (`#` lines, then `on`/`off`).
- Produces: `wg0.conf` is always installed; the `wg-quick@wg0` wants-link is created unless the new layout's `~/.config/thinfloe/generated/wireguard` is a regular non-link file whose last `on`/`off` line is `off`. Legacy layout: unchanged (always the link).

- [ ] **Step 1: Failing tests** (with `mknet`/`mkst` helpers there): new layout + `off` → conf installed, no link; `on` → link; file missing → link; header only → link; `off` file as a symlink → link (ignored); legacy layout with an `off` file in `.config/thinfloe/generated` → link.
- [ ] **Step 2:** `bash test/integration/test-initramfs-home.sh` → the new lines FAIL.
- [ ] **Step 3: Implement** with `while read -r` and `case` only (builtins); new locals prefixed `_iln_`; function still always returns 0.
- [ ] **Step 4:** `bash test/integration/test-initramfs-home.sh` → all ok; `bash test/integration/test-initramfs-commands.sh` needs the image, run at the gate.
- [ ] **Step 5: Commit** `initramfs: start wg-quick@wg0 only when the switch is on`.

### Task 5: `thinfloe-probe` service, WireGuard half

**Files:**
- Create: `overlay/usr/libexec/thinfloe/thinfloe-probe` (mode 755, `#!/usr/bin/python3 -I`)
- Create: `overlay/etc/systemd/system/thinfloe-probe.service`
- Modify: `containers/ubuntu/Dockerfile` (add `systemctl enable thinfloe-probe.service && \` to the enable block near line 501)
- Create: `test/unit/test_probe.py` (loads the script with `SourceFileLoader` as `test_network.py`)
- Create: `test/integration/test-probe-image.sh`; Modify: `Makefile` `test-integration` (one line, with `TF_UBUNTU_IMAGE=$(UBUNTU_IMAGE)`)

**Interfaces:**
- Produces the contract file (Part 2 adds `ping` lines):
  ```
  time<TAB><epoch_s>
  wg<TAB><up|down|absent><TAB><fwmark or -><TAB><rx_err><TAB><tx_err><TAB><rx_drop><TAB><tx_drop>
  peer<TAB><pubkey><TAB><endpoint or -><TAB><handshake_epoch or 0><TAB><rx_bytes><TAB><tx_bytes>
  ```
- Python functions (tested): `read_want(path: str, now: float) -> set` (subset of `{"vpn","all"}`), `want_path() -> str`, `parse_dump(text: str) -> tuple[Optional[int], list[dict]]` (fwmark from the interface line's 4th field, `off` → None; peers as dicts `public_key, endpoint, allowed_ips, handshake, rx, tx`; private and preshared keys never kept), `wg_link(sys_net: str) -> str`, `wg_counters(sys_net: str) -> tuple`, `render(now: int, link: str, fwmark, counters, peers, pings: list) -> str`, `write_atomic(path: str, text: str) -> None` (0644), `step(now: float) -> bool` (one round; False when nothing is wanted), `main(argv) -> int` (`--once` runs one `step`).
- Env overrides: `TF_PROBE_OUT` (`/run/thinfloe/probe`), `TF_PROBE_WANT` (default `want_path()`: `/run/user/<getpwnam("tfuser").pw_uid>/thinfloe-probe.want`), `TF_PROBE_WG` (`wg`), `TF_PROBE_SYS` (`/sys/class/net`), `TF_PROBE_ETC_WG` (`/etc/wireguard/wg0.conf`, Part 2).
- Constants: `WANT_MAX_AGE = 30`, `WANT_MAX_BYTES = 256`, `IDLE_EVERY = 10`, `WG_TIMEOUT = 2`.

Loop: no fresh want → remove the probe file if present, sleep `IDLE_EVERY`, no `wg` call; want `vpn` or `all` → once a second: `wg show wg0 dump` only when `/sys/class/net/wg0` exists (else `wg absent - 0 0 0 0` and no peers), counters, render, write. Errors of one round are logged to stderr and the loop goes on.

Unit (exact):
```
[Unit]
Description=Measure the WireGuard tunnel and ping latency for the menu
# Idle unless the menu's want file asks: see docs/notes/vpn-latency.md.
# No Before= on anything: a multi-user.target unit must never declare
# Before= on a sysinit.target unit.

[Service]
Type=simple
ExecStart=/usr/libexec/thinfloe/thinfloe-probe
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
```

- [ ] **Step 1: Failing tests** in `test_probe.py`: `test_read_want` (fresh `vpn`; `vpn\nall\n`; 31 s old → empty; link → empty; FIFO → empty without blocking; 1 MB file → only the first 256 bytes read; unknown words dropped); `test_parse_dump` (fixture with fwmark `0xca6c` and two peers, one never handshaked: handshake 0, endpoint `(none)` → `-`); `test_no_key_in_output` (render of a parsed fixture contains neither the private key nor either preshared key); `test_render_format` (exact lines for a fixture); `test_step_idle_without_want` (fake `wg` records calls: none; probe file removed); `test_step_writes_atomically_0644`; `test_absent_interface` (no `wg` call, `wg\tabsent\t-\t0\t0\t0\t0`); `test_file_is_executable`.
- [ ] **Step 2:** `python3 -m unittest test/unit/test_probe.py` → FAIL.
- [ ] **Step 3: Implement** script, unit, Dockerfile line, `test-probe-image.sh`: from `ramroot.sqsh` (as `test-floedrop-image.sh`, `unsquashfs -processors "${BUILD_JOBS:-4}"`) check the script is executable, `etc/systemd/system/multi-user.target.wants/thinfloe-probe.service` exists, `usr/bin/wg`, `usr/bin/wg-quick` and `usr/sbin/resolvconf` exist (the spec's check that the link survives `slim-rootfs.sh`); then in `podman run --rm --network=none $TF_UBUNTU_IMAGE` write a want file `vpn` and run `TF_PROBE_WANT=… TF_PROBE_OUT=… /usr/libexec/thinfloe/thinfloe-probe --once`; the output has a `time` line and `wg\tabsent`.
- [ ] **Step 4:** unit tests PASS; the image test runs at the gate (Task 11).
- [ ] **Step 5: Commit** `probe: root service with the WireGuard readings`.

### Task 6: The menu's probe reader, want file and tunnel state

**Files:**
- Create: `src/thinfloe-menu/src/probe.rs` (register in `lib.rs`)
- Modify: `src/thinfloe-menu/src/status/mod.rs` (`Source::Probe`, `Data.probe`, `Data.vpn_setup`, `has_read`, `EMPTY`; `pub fn shows(&self, id: &str) -> bool` on `Area`; every `Data { … }` literal in tests gets the new fields or `..Data::EMPTY`)
- Modify: `src/thinfloe-menu/src/app.rs` (`Samplers` gets the probe sampler and want; `sync` takes `net_open: bool`; `copies` returns the probe snapshot; `Data` built with it; the want file removed after the event loop ends)
- Modify: `src/thinfloe-menu/src/menu.rs` (`pub fn network_tab_open(&self) -> bool`: Settings screen on `SettingsTab::Network`)

**Interfaces:**
- Consumes: Task 5's file format; `nettab::HANDSHAKE_FRESH_S`.
- Produces (in `probe.rs`):
  - `pub const FILE: &str = "/run/thinfloe/probe"; pub const WANT_NAME: &str = "thinfloe-probe.want"; pub const MAX_BYTES: u64 = 16 * 1024; pub const STALE_S: u64 = 5; pub const WANT_EVERY: Duration = Duration::from_secs(10);`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)] pub struct Want { pub vpn: bool, pub all: bool }` with `fn is_none(self) -> bool` and `fn text(self) -> Option<String>` (`"vpn\n"`, `"all\n"`, `"vpn\nall\n"`)
  - `pub fn want_for(area: &crate::status::Area, network_tab_open: bool) -> Want` (`vpn` = `area.shows("vpn") || network_tab_open`; `all` = `area.shows("latency")`, wired in Task 13; until then false)
  - `pub enum WgLink { Up, Down, Absent }`; `pub struct WgLine { pub link: WgLink, pub fwmark: Option<u32>, pub errors: [u64; 4] }` (rx_err, tx_err, rx_drop, tx_drop); `pub struct PeerLine { pub public_key: String, pub endpoint: Option<String>, pub handshake: u64, pub rx: u64, pub tx: u64 }`; `pub struct PingLine { pub target: String, pub address: String, pub rtt_us: Option<u64>, pub sent: u64, pub answered: u64, pub answered_ever: bool }`; `pub struct Reading { pub time: u64, pub wg: Option<WgLine>, pub peers: Vec<PeerLine>, pub pings: Vec<PingLine> }` (ping lines parsed now so the parser is complete)
  - `pub fn parse(text: &str) -> Reading` (unknown kinds and trailing fields ignored, malformed lines dropped, at most 64 peers and 64 pings, text fields made printable and cut to 64 chars)
  - `pub fn read(path: &Path) -> Option<Reading>` (`bounded::read_bounded(path, MAX_BYTES, false)`)
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)] pub struct VpnSetup { pub conf: bool, pub enabled: bool }`
  - `pub enum Tunnel { NoConf, Off, NoData, Down, Starting, Connected, Idle, NoAnswer { minutes: u64 } }` with `fn word(&self) -> String` (`"No VPN set up"`, `"off"`, `"no data"`, `"down"`, `"starting"`, `"connected"`, `"idle"`, `"no answer for N min"`) and `fn tone(&self) -> Tone` (`Good` connected; `Muted` NoConf, Off, NoData, Idle; `Warn` Down, NoAnswer; `Normal` Starting), `Tone` being `status::connection::Tone`
  - `pub struct Series` with `pub fn push(&mut self, r: Reading)` and `pub fn snapshot(&self) -> Snapshot`; it remembers per peer the `(handshake, rx, tx)` first seen with each handshake value
  - `#[derive(Debug, Clone, Default)] pub struct Snapshot { pub reading: Option<Reading>, pub sent_unanswered: bool }` (`sent_unanswered`: some peer's `tx` grew and its `rx` did not since its handshake was first seen)
  - `pub fn tunnel(snap: Option<&Snapshot>, setup: VpnSetup, now_epoch: u64) -> Tunnel`: no conf → NoConf; not enabled → Off; no reading, or `time` older than `STALE_S`, or no `wg` line → NoData; link not Up → Down; every handshake 0 → Starting; newest handshake age ≤ `HANDSHAKE_FRESH_S` → Connected; `sent_unanswered` → NoAnswer (minutes since the newest handshake); else Idle
  - `pub fn age_text(secs: u64) -> String`: `"42 s ago"`, `"7 min ago"`, `"3 h ago"`
  - `pub fn spawn(file: PathBuf, want_file: Option<PathBuf>, want: Arc<Mutex<Want>>, wake: impl Fn() + Send + 'static) -> Arc<Mutex<Series>>`: a thread; each second it reads `want`; none → removes the want file once (only one it wrote) and reads nothing; else writes the want file (`atomic::write`, 0644) when the want changed or `WANT_EVERY` passed, reads `file`, pushes, wakes when the snapshot changed
  - `pub fn remove_want(path: &Path)`
  - `Source::Probe`; `Data.probe: Option<&'a probe::Snapshot>`; `Data.vpn_setup: probe::VpnSetup`
  - `Area::shows(&self, id: &str) -> bool` (a shown, known choice with that id)

- [ ] **Step 1: Failing tests** in `probe.rs`: `parse_reads_the_contract` (all four line kinds, an unknown kind and extra fields ignored, a line with a non-number dropped); `the_default_layout_writes_no_want_file` (`want_for(&Area::shipped(), false).is_none()` and `.text() == None`); `a_hidden_vpn_line_wants_nothing` (layout text `-vpn 1x2` → none; `vpn 1x2` → vpn); `the_network_tab_wants_vpn`; `tunnel_states` (one case per variant, ages on both sides of 180 s); `tunnel_is_down_when_enabled_without_interface`; `a_stale_reading_is_no_data` (time 6 s old); `no_answer_needs_bytes_sent_since_the_handshake` (series: handshake 400 s old, tx grows, rx not → NoAnswer{minutes: 6}; tx flat → Idle); `age_texts`; `the_sampler_writes_and_removes_the_want_file` (temp dir, a want `vpn` then none). In `app.rs`: `the_probe_sampler_starts_only_when_wanted` (as `samplers_start_once_and_rest_when_unticked`).
- [ ] **Step 2:** `cargo test -j 4 probe` → FAIL.
- [ ] **Step 3: Implement.** The probe sampler is not stopped by a covering window (latency history matters most during a remote session). The app removes the want file after `event_loop.run_app` returns, before `run` returns.
- [ ] **Step 4:** `make test-menu` → PASS.
- [ ] **Step 5: Commit** `menu: read the probe file, write the want file, tunnel state`.

### Task 7: The WireGuard band's state and jobs

**Files:**
- Create: `src/thinfloe-menu/src/wgband.rs` (register in `lib.rs`)
- Modify: `src/thinfloe-menu/src/network.rs` (`NetEvent::Wireguard(WgEvent)`, `NetRequest::Wireguard(WgRequest)`, `NetTab::wireguard()`/`wireguard_mut()`; the band works outside an Apply, like the Time band)
- Modify: `src/thinfloe-menu/src/menu.rs` (`Job::WgSave { text: String, store_enabled: Option<bool>, apply: bool }`, `Job::WgSwitch(bool)`, `JobResult::WgSaved`, `JobResult::WgSwitched`, mapping in `net_request`, results to the band, log notes)
- Modify: `src/thinfloe-menu/src/jobs.rs` (`wg_load`, `wg_save`, `wg_switch`, `WgFail`, `WG_APPLY_TIMEOUT`)
- Modify: `src/thinfloe-menu/src/app.rs` (run the jobs; at start `menu.network.wireguard_mut().set_loaded(jobs::wg_load(&paths).ok().flatten(), store cfg.wireguard)`; each frame `Data.vpn_setup = menu.network.wireguard().setup()`)

**Interfaces:**
- Consumes: `wgconf::{parse, mask, unmask, MASK}` (Task 1), `WireguardCfg`, `Table::Wireguard` (Task 2), the CLI of Task 3, `probe::{VpnSetup, Snapshot, tunnel, age_text}` (Task 6).
- Produces:
  - `pub enum WgEvent { Switch(bool), OpenEdit, EditText(String), Save, CancelEdit }`
  - `pub enum WgRequest { Save { text: String, store_enabled: Option<bool>, apply: bool }, Switch(bool) }` (`apply` = `enabled()` at the time of Save)
  - `pub struct Editor { pub text: String, pub error: Option<String>, pub busy: bool }`
  - `impl WgBand`: `set_loaded(&mut self, conf: Option<String>, cfg: WireguardCfg)`, `has_conf(&self) -> bool`, `enabled(&self) -> bool` (`cfg.effective(has_conf)`), `setup(&self) -> VpnSetup`, `conf(&self) -> Option<&wgconf::Conf>`, `editor(&self) -> Option<&Editor>`, `error(&self) -> Option<&str>`, `busy(&self) -> bool`, `event(&mut self, e: WgEvent) -> Option<WgRequest>`, `saved(&mut self, text: &str, r: Result<(), WgFail>)`, `switched(&mut self, on: bool, r: Result<(), WgFail>)`, `rows(&self, snap: Option<&probe::Snapshot>, now_epoch: u64) -> Vec<(&'static str, String, Tone)>`
  - `pub enum WgFail { Refused(String), NotSaved(String), NotApplied(String) }` in `jobs.rs`
  - `pub fn wg_load(paths: &Paths) -> Result<Option<String>, String>` (bounded, no link, ≤ `wgconf::MAX_BYTES`)
  - `pub fn wg_save(paths: &Paths, text: &str, store_enabled: Option<bool>, apply: bool, feed: &Arc<Feed>) -> Result<(), WgFail>`: write the check file 0600 → `network_json(["wg-check", path])` (fail → `Refused`, nothing written) → `atomic::write(wg0, 0o600)` (fail → `NotSaved`) → remove the check file always → `store_enabled` given: `store.update(Table::Wireguard, …)` → `apply`: `network_json(["wg-apply","on"], WG_APPLY_TIMEOUT)` (fail → `NotApplied`)
  - `pub fn wg_switch(paths: &Paths, on: bool, feed: &Arc<Feed>) -> Result<(), WgFail>`: store update (fail → `NotSaved`), then `wg-apply on|off` (fail → `NotApplied`)
  - `pub const WG_APPLY_TIMEOUT: Duration = Duration::from_secs(100);` (lock wait 30 + systemctl 60 + journal)

Band rules: `OpenEdit` fills `Editor.text` with `mask(conf)` (empty for Add). `Save`: `unmask` then `parse`; an error goes to `Editor.error`, no request; else `WgRequest::Save` with `store_enabled = Some(enabled())` when `cfg.enabled` is `None` (the first write stores what was shown), else `None`. Editor stays open and busy until `saved`: `Refused`/`NotSaved` keep it open with the error; `Ok`/`NotApplied` close it, take the new text as the conf and set the band error for `NotApplied`. `Switch` without a conf is ignored; `switched`: `NotSaved` puts the switch back, `NotApplied` leaves it and shows the reason. Rows (labels exact): `State` (`probe::tunnel(..).word()`), `Address` (conf `Address`, joined `", "`), `Endpoint` (first peer's conf endpoint; `" (<resolved>)"` appended when the probe's endpoint differs), `Handshake` (`age_text`, `"never"` for 0), `Traffic` (`"↓ {} ↑ {}"` with `netstat::bytes` of the peer sums), `Errors` only when a counter is above 0 (`"rx errors 3, tx dropped 1"`, non-zero ones only). Rows other than `State` and `Address`/`Endpoint` appear only with a fresh reading.

- [ ] **Step 1: Failing tests** in `wgband.rs`: `add_opens_an_empty_editor_and_saves_parsed_text`; `edit_shows_masked_keys`; `a_bad_conf_stays_in_the_editor` (error text from `wgconf`, no request); `the_first_save_stores_what_was_shown` (old config, no conf → `store_enabled: Some(false)`; old config with conf → `Some(true)`; `Some(_)` stored → `None`); `a_refused_save_keeps_the_editor`; `not_applied_closes_the_editor_and_shows_the_reason`; `the_switch_is_disabled_without_conf`; `a_failed_switch_save_reverts_an_unapplied_one_stays`; `rows_from_a_reading` (endpoint as written plus resolved, errors row only when non-zero); `events_are_ignored_while_busy`. In `menu.rs`: `the_wireguard_band_works_outside_an_apply` (as `the_time_band_works_outside_an_apply`); `wireguard_requests_become_jobs`. In `jobs.rs`: `wg_save_writes_nothing_when_the_check_fails` and `wg_save_writes_0600_and_applies_when_on` with a fake `network_cmd` script (as the existing network job tests).
- [ ] **Step 2:** `cargo test -j 4 wgband jobs::tests::wg menu::tests::wireguard` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `make test-menu` → PASS.
- [ ] **Step 5: Commit** `menu: WireGuard band state, save and switch jobs`.

### Task 8: Draw the WireGuard band and its editor

**Files:**
- Modify: `src/thinfloe-menu/src/network_ui.rs` (band "WireGuard VPN" after "DNS"; `wg_dialog`; `dialog_open` counts the editor; module doc names the band and the dialog)
- Modify: `src/thinfloe-menu/src/brand.rs` only if a new named size is needed (e.g. `WG_EDITOR_ROWS`)

**Interfaces:**
- Consumes: `NetTab::wireguard()`, `WgBand::{has_conf, enabled, busy, error, editor, rows}`, `NetEvent::Wireguard(WgEvent)` (Task 7).
- Produces: `fn wireguard(ui: &mut Ui, t: &Theme, net: &NetTab, event: &mut Option<NetEvent>)` and `fn wg_dialog(ui: &Ui, ed: &wgband::Editor) -> Option<NetEvent>`, both private.

Layout per spec: first row `Tunnel` with a shadcn `Switch` (disabled without conf or while busy) and a button `Edit…`/`Add…` at the right; without conf a muted `No configuration`; the band error (warn) under the switch; then the `rows` as labelled rows (`form_row`/`muted`/`warn` helpers, values in the tone given). Dialog via `ui::dialog(ui, "WireGuard configuration", …)` (or `dialog_w` wider): a shadcn `Textarea` (monospace, fixed rows from a `brand.rs` constant), the editor error in warn, Cancel and Save (`ButtonVariant::Default`, disabled while busy), Escape = Cancel. Strings exact: `Tunnel`, `Edit…`, `Add…`, `No configuration`, `Save`, `Cancel`.

- [ ] **Step 1: Failing tests** in `network_ui.rs`/`app.rs` frame tests (as existing frame tests that render the Network tab): `the_wireguard_band_shows_add_without_conf` (text `Add…` and `No configuration`, no `Edit…`); `the_editor_never_shows_a_key` (band loaded with a conf: rendered texts contain `••••••` and no substring of the private key); `ui_code_has_no_style_literals` stays green.
- [ ] **Step 2:** `cargo test -j 4 wireguard` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `make test-menu` → PASS.
- [ ] **Step 5: Commit** `menu: WireGuard VPN band and its editor`.

### Task 9: The VPN status element

**Files:**
- Create: `src/thinfloe-menu/src/status/vpn.rs`
- Modify: `src/thinfloe-menu/src/status/mod.rs` (`pub mod vpn;`, `&vpn::Vpn` appended to `ELEMENTS`; tests `the_default_list_is_every_element_in_order`/`the_default_list_packs_to_the_redesign_layout` list the new id and pack only `shown_by_default` elements)
- Modify: `src/thinfloe-menu/src/status/connection.rs` (make the row painter reusable)
- Modify: `src/thinfloe-menu/src/brand.rs` (`ui_code_has_no_style_literals` list gets `status/vpn.rs`)

**Interfaces:**
- Consumes: `probe::{tunnel, Tunnel, age_text, Snapshot, VpnSetup}`, `Data.probe`, `Data.vpn_setup`, `Data.wall`.
- Produces:
  - in `connection.rs`: `pub fn label(text: impl Into<String>, tone: Tone) -> Run`, `pub fn value(text: impl Into<String>, tone: Tone) -> Run`, `pub fn paint_rows(ui: &egui::Ui, rect: Rect, size: Size, rows: Vec<Row>)` (today's `paint` body after `rows(..)`; `paint` calls it). No change to the Connection element's picture.
  - `pub struct Vpn;` id `"vpn"`, name `"VPN"`, sizes `[1x2, 2x1]`, short `None`, sources `[Source::Probe]`, `has_content` true, `refresh` `Some(1 s)`, `shown_by_default` false
  - `pub fn rows(snap: Option<&probe::Snapshot>, setup: VpnSetup, now_epoch: u64) -> Vec<Row>`: labels/drop/right exactly `VPN` 0 left, `Endpoint` 2 left, `Handshake` 1 left, `Traffic` 4 right (Part 2 adds `Inside` 1 right, `Outside` 3 right). No conf → the single row `VPN` with `label("No VPN set up", Muted)`. Values: VPN = `Tunnel::word` in its tone; Endpoint from the probe peer; Handshake `age_text`; Traffic `"↓ 12.3 MB ↑ 1.4 MB"`. A row whose fact is unknown is left out.

- [ ] **Step 1: Failing tests** in `vpn.rs`: `vpn_draws_inside_its_rect_at_every_size` (`testing::assert_inside` at `CELL_HEIGHTS`); `rows_for_each_state` (labels, tones: connected Good, `no answer for 6 min` Warn, off Muted); `no_conf_is_one_muted_row`; `rows_leave_out_in_drop_order` (tall size at the small cell keeps `VPN`); `no_text_overlaps_another`. In `status/mod.rs`: the two default-list tests updated as above and still green. In `connection.rs`: existing tests unchanged and green.
- [ ] **Step 2:** `cargo test -j 4 status::` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `make test-menu` → PASS.
- [ ] **Step 5: Commit** `status: VPN element`.

### Task 10: Part 1 docs, contracts and changelog

**Files:**
- Create: `docs/notes/vpn-latency.md` (the band and editor, masking, `wg-check`/`wg-apply`, the switch and `generated/wireguard` at boot, the probe service and its want file, the probe file contract, the tunnel states, owner checks)
- Modify: `CLAUDE.md`: "Where code lives" line for WireGuard/probe; a contract line under "Upgrade and netboot" or a new "VPN and latency" heading: *The probe file `/run/thinfloe/probe` (`time`, `wg`, `peer`, `ping` lines as in docs/notes/vpn-latency.md) is a contract between `thinfloe-probe`, its only writer, and the menu; readers ignore unknown trailing fields and line kinds; no private or preshared key ever goes into it. The want file `$XDG_RUNTIME_DIR/thinfloe-probe.want` (`vpn`/`all`) is written only by the menu, rewritten every 10 s and removed at its end; the service ignores one older than 30 s. `wg0.conf` reaches `/etc/wireguard` through `install_local_network` and `thinfloe-network wg-apply` only.* Notes list gets `vpn-latency.md`.
- Modify: `docs/notes/status-area.md` (table row for `vpn`), `docs/notes/menu.md` (Network tab: the WireGuard band, one paragraph and a link)
- Create: `CHANGES.d/new/<stamp>-wireguard-band.md`

- [ ] **Step 1:** Write the note and the CLAUDE.md lines; the changelog entry, e.g. "- The Network tab has a WireGuard VPN band: paste or edit the WireGuard configuration, turn the tunnel on and off, and see its state, endpoint, last handshake and traffic. The keys are shown as dots once saved. A new VPN element for the status area, off until added in Settings → Status, shows the same."
- [ ] **Step 2:** `grep -c '' CHANGES.d/new/*wireguard-band.md` and check it starts with `- ` (the release check refuses anything else).
- [ ] **Step 3: Commit** `docs: WireGuard band, probe service and VPN element`.

### Task 11: Gate, Part 1

- [ ] `make test-menu` → green.
- [ ] `make test-unit` → green (Python count up by the new `test_network` and `test_probe` tests; record both counts).
- [ ] `flock -o /scratch/oetiker/claude-tmp/dbrrg-build.lock make test VERSION=wireguard` → green, including `test-probe-image.sh`, `test-initramfs-home.sh`, `test-initramfs-commands.sh`, `test-session-packages.sh`, `test-image-size.sh` (a size raise needs a reason in its commit).
- [ ] `flock -o … make test-runtime VERSION=wireguard` (menu change) → green.
- [ ] `flock -o … make qemu-smoke VERSION=wireguard` (new unit, initramfs change: no ordering cycle, boot reaches multi-user) → green; `make qemu-smoke-upgrade VERSION=wireguard` (`install_local_network` on an upgraded home) → green.
- [ ] Owner check list in the PR body: a real peer, switch on/off, a conf with `DNS =` comes up (resolvconf), Save while on, reboot keeps the switch, the endpoint ping path (Part 2).

---

# Part 2: Pings and the Latency element

### Task 12: Pings in `thinfloe-probe`

**Files:**
- Modify: `overlay/usr/libexec/thinfloe/thinfloe-probe`
- Test: `test/unit/test_probe.py`

**Interfaces:**
- Consumes: Task 5's loop, `parse_dump` peers (`endpoint`, `allowed_ips`), fwmark.
- Produces: `ping<TAB><target-id><TAB><address><TAB><rtt_us or -><TAB><sent><TAB><answered><TAB><answered_ever 0|1>` lines, target ids `gateway`, `vpn-endpoint`, `vpn-dns`; Python: `default_gateway(route_text: str) -> Optional[str]` (lowest-metric default route of `/proc/net/route` with RTF_GATEWAY, not on `wg0`), `vpn_dns(conf_text: str, allowed: list) -> Optional[str]` (first `DNS =` entry that is an IP address inside any peer's allowed IP network, `ipaddress` module; none → None), `targets(want: set, gateway, peers, dns, fwmark) -> list[Target]` (`all`: gateway, endpoints, DNS; `vpn` only: endpoints and DNS), `class Pinger` (one raw socket per (family, mark), ident per target, `send_all(targets)`, `collect(deadline)`), `Counts` per (id, address): `sent`, `answered`, `answered_ever` since the target appeared; reset when it disappears.

Rules: one echo per wanted target per round; wait at most 1 s for all answers together (`select`); IPv4 `SOCK_RAW/IPPROTO_ICMP`, IPv6 `SOCK_RAW/IPPROTO_ICMPV6`; the endpoint socket sets `SO_MARK` (36) to the interface's fwmark when it has one, so the ping leaves outside the tunnel; answers matched by ident and sequence, the source address checked. Env override `TF_PROBE_ROUTE` (`/proc/net/route`).

- [ ] **Step 1: Failing tests**: `test_default_gateway` (fixture with a `wg0` default and an `eth0` default: eth0's gateway); `test_vpn_dns_inside_allowed_ips` (`DNS = 1.1.1.1, 10.8.0.1, corp` with allowed `10.8.0.0/24` → `10.8.0.1`; none inside → None; IPv6 DNS in `fd00::/8`); `test_targets_by_want`; `test_endpoint_socket_carries_the_mark` (a fake socket factory records `setsockopt(SOL_SOCKET, 36, 0xca6c)` for the endpoint only); `test_counts_and_answered_ever` (fake pinger: 12 rounds without answers → `answered_ever 0`, sent 12); `test_ping_lines_format`; `test_a_lost_answer_is_dash`.
- [ ] **Step 2:** `python3 -m unittest test/unit/test_probe.py` → FAIL.
- [ ] **Step 3: Implement** (socket creation behind a factory the tests replace; no real raw socket in unit tests).
- [ ] **Step 4:** PASS, `python3 scripts/run-unit-tests.py -j 4 test/unit` green.
- [ ] **Step 5: Commit** `probe: ping the gateway, the VPN endpoint and the VPN DNS server`.

### Task 13: Latency series in the menu; Inside and Outside rows

**Files:**
- Modify: `src/thinfloe-menu/src/probe.rs` (per-target history, `want_for` `all`)
- Modify: `src/thinfloe-menu/src/status/vpn.rs` (`Inside`, `Outside` rows)
- Modify: `src/thinfloe-menu/src/wgband.rs` (the band shows `Inside` and `Outside` rows too, for goal 2)

**Interfaces:**
- Consumes: `Reading.pings` (Task 6), `Series::push`.
- Produces:
  - `pub const WINDOW: usize = 300;`, `pub const NO_ANSWER_AFTER: u64 = 10;`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)] pub enum TargetKind { Gateway, VpnEndpoint, VpnDns, Remote }` with `fn from_id(&str) -> Option<TargetKind>` (`gateway`, `vpn-endpoint`, `vpn-dns`) and `fn name(self) -> &'static str` (`"Gateway"`, `"VPN endpoint"`, `"VPN DNS"`, `"Remote desktop"`)
  - `#[derive(Debug, Clone, Copy, PartialEq)] pub enum Sample { Rtt(u32 /*µs*/), Lost, Gap }`
  - `#[derive(Debug, Clone)] pub struct TargetStat { pub kind: TargetKind, pub address: String, pub samples: Vec<Sample> /* oldest first, ≤ WINDOW */, pub last_rtt_us: Option<u32>, pub loss_pct: Option<f32> /* over the window, None without sends */, pub no_answer: bool /* !answered_ever && sent >= NO_ANSWER_AFTER */ }`
  - `Snapshot.targets: Vec<TargetStat>` sorted by `kind` then address; a target unseen for more than `WINDOW` seconds dropped
  - `pub fn ms_text(us: u32) -> String` (`"4.2 ms"` below 10 ms, else `"41 ms"`)
  - `pub fn ping_text(s: &TargetStat) -> (String, Tone)`: `"41 ms"` or `"41 ms 2 %"` (loss shown only above 0, rounded), `("no answer", Muted)` when `no_answer`, `("lost", Warn)` when the last sample is `Lost` and `answered_ever`
  - `want_for`: `all` = `area.shows("latency")`

Sampling: one entry per reading second; seconds skipped between two readings become `Gap`; a target whose `sent` did not grow gets `Gap`; grew without answer `Lost`. Loss = 1 − Δanswered/Δsent over the window.

- [ ] **Step 1: Failing tests**: `samples_follow_sent_and_answered`; `skipped_seconds_are_gaps`; `loss_is_over_the_window` (301 readings, the first lost: 0 %); `a_target_that_never_answers_is_no_answer_not_loss`; `a_gone_target_is_dropped_after_the_window`; `ms_texts`; `the_latency_tile_wants_all`; `vpn::tests::inside_and_outside_rows` (`Inside` = VPN DNS, `Outside` = endpoint `no answer` muted); `wgband::tests::rows_with_pings`.
- [ ] **Step 2:** `cargo test -j 4 probe vpn wgband` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `make test-menu` → PASS.
- [ ] **Step 5: Commit** `menu: latency history and the Inside and Outside rows`.

### Task 14: The Latency status element

**Files:**
- Create: `src/thinfloe-menu/src/status/latency.rs`
- Modify: `src/thinfloe-menu/src/status/mod.rs` (`pub mod latency;`, `&latency::Latency` after `vpn` in `ELEMENTS`; default-list tests)
- Modify: `src/thinfloe-menu/src/status/network.rs` only to make `frame`, `minute_ticks`, `grid_colour`, `axis_colour` reusable (`pub(super)`)
- Modify: `src/thinfloe-menu/src/brand.rs` (style-literal list gets `status/latency.rs`)

**Interfaces:**
- Consumes: `Snapshot.targets`, `TargetStat`, `Sample`, `ping_text` (Task 13).
- Produces: `pub struct Latency;` id `"latency"`, name `"Latency"`, sizes `[2x2, 3x1, 2x1]`, short `None`, sources `[Source::Probe]` (Task 18 adds `Source::Remote`), `has_content`: at least one target, `refresh` `Some(1 s)`, `shown_by_default` false; `pub fn ms_ticks(peak_ms: f64) -> Vec<f64>` (1-2-5 steps, last tick ≥ peak, at least 1 ms); `pub fn colour(t: &Theme, kind: TargetKind) -> Color32` (four distinct theme colours).

Picture: one line per target in `TargetKind` order; `Lost` = a gap with a short mark at the top edge in the target's colour; `Gap` = a gap; a `no_answer` target draws no line; y axis to the largest RTT in the window rounded up by `ms_ticks`; minute ticks as the traffic graph. Legend per target: colour mark, `name()`, `ping_text` — beside the chart in 3x1, below in 2x2; in 2x1 the newest values only as long as they fit.

- [ ] **Step 1: Failing tests**: `latency_draws_inside_its_rect_at_every_size`; `ms_ticks_are_nice` (peak 0.3 → [1]; 37 → [0,10,20,30,40] or [0,20,40]; never a tick label longer than 4 chars); `a_lost_ping_is_a_gap_with_a_mark` (paths split, one mark segment at the top); `no_answer_draws_no_line_and_says_so`; `lines_have_distinct_theme_colours`; `no_text_overlaps_another_or_enters_the_plot`; default-list tests green.
- [ ] **Step 2:** `cargo test -j 4 status::latency` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `make test-menu` → PASS.
- [ ] **Step 5: Commit** `status: Latency element`.

### Task 15: Part 2 docs and changelog, then gate

**Files:** `docs/notes/vpn-latency.md` (targets, ping rules, the mark, `no answer` vs loss, the chart), `docs/notes/status-area.md` (`latency` row), `CLAUDE.md` (contract line names the `ping` line fields), `CHANGES.d/new/<stamp>-latency.md`.

- [ ] **Step 1:** Write them; entry e.g. "- A Latency element for the status area charts the ping time to the router, the VPN server and the VPN's DNS server over the last five minutes; the VPN element shows the ping time and loss inside and outside the tunnel. Pings are sent only while one of them is on screen or the Network tab is open. A server that never answers ping says `no answer` instead of showing loss."
- [ ] **Step 2: Commit** `docs: pings and the Latency element`.
- [ ] **Gate, Part 2:** `make test-menu`; `make test-unit`; `flock -o /scratch/oetiker/claude-tmp/dbrrg-build.lock make test VERSION=wireguard`; `flock -o … make test-runtime VERSION=wireguard`; `flock -o … make qemu-smoke VERSION=wireguard`. All green, counts recorded. Owner check: endpoint ping leaves outside the tunnel with `AllowedIPs = 0.0.0.0/0` (`tcpdump -i <uplink> icmp` on the machine shows it).

---

# Part 3: Remote desktop element

### Task 16: TCP sockets through `sock_diag`

**Files:**
- Create: `src/thinfloe-menu/src/sockdiag.rs` (register in `lib.rs`; `libc` only, no new crate)

**Interfaces:**
- Produces:
  - `#[derive(Debug, Clone, PartialEq, Eq)] pub struct TcpSock { pub inode: u64, pub local: SocketAddr, pub remote: SocketAddr, pub rtt_us: u32, pub rttvar_us: u32, pub total_retrans: u32, pub bytes_received: u64, pub bytes_acked: u64 }`
  - `pub fn dump() -> std::io::Result<Vec<TcpSock>>`: `socket(AF_NETLINK, SOCK_DGRAM|SOCK_CLOEXEC, NETLINK_SOCK_DIAG)`, one `SOCK_DIAG_BY_FAMILY` request per family (`AF_INET`, `AF_INET6`) with `idiag_states = 1 << TCP_ESTABLISHED`, `idiag_ext = 1 << (INET_DIAG_INFO - 1)`, `NLM_F_REQUEST|NLM_F_DUMP`; read until `NLMSG_DONE`; at most 4096 sockets
  - `pub fn parse_messages(buf: &[u8], out: &mut Vec<TcpSock>) -> Result<bool, String>` (true at `NLMSG_DONE`; `NLMSG_ERROR` → `Err`; every length checked)
  - `pub fn parse_tcp_info(b: &[u8]) -> Option<(u32, u32, u32, u64, u64)>`: `tcpi_rtt` at byte 68, `tcpi_rttvar` 72, `tcpi_total_retrans` 100, `tcpi_bytes_acked` 120, `tcpi_bytes_received` 128 (verify against `linux/tcp.h` `struct tcp_info`; `None` when the attribute is shorter than 136)

- [ ] **Step 1: Failing tests**: `tcp_info_fields_at_their_offsets` (a 232-byte buffer with marker values); `a_short_tcp_info_is_none`; `messages_parse_and_stop_at_done` (two crafted `inet_diag_msg` + attribute, then `NLMSG_DONE`); `a_truncated_message_is_an_error_not_a_panic` (every prefix length of the crafted buffer); `dump_finds_a_loopback_connection` (bind `127.0.0.1:0`, connect, send 1000 bytes; `dump()` has a socket with that local/remote pair, `inode > 0`).
- [ ] **Step 2:** `cargo test -j 4 sockdiag` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** PASS; clippy clean.
- [ ] **Step 5: Commit** `menu: read TCP sockets and tcp_info through sock_diag`.

### Task 17: Remote desktop sessions, their sockets and rates

**Files:**
- Create: `src/thinfloe-menu/src/remote.rs` (register in `lib.rs`)
- Modify: `src/thinfloe-menu/src/menu.rs` (`pub fn remote_sessions(&self) -> Vec<remote::Session>`: jobs with a known `pgid` whose tile's `addon_id` is `10-thinlinc` or `20-oxulnk`)

**Interfaces:**
- Consumes: `sockdiag::{dump, TcpSock}` (Task 16); `netstat::addresses()` for `wg0`'s addresses; `probe::{WINDOW, Sample}` (Task 13).
- Produces:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub enum Client { ThinLinc, OxuLnk }` with `fn name(self) -> &'static str` and `pub fn client_of_tile(addon_id: &str) -> Option<Client>`
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq)] pub struct Session { pub client: Client, pub pgid: i32 }`
  - `pub fn processes(proc_dir: &Path, uid: u32) -> Vec<(i32, i32, i32)>` (pid, ppid, pgrp from `/proc/<pid>/stat`, parsed after the last `)`; only `uid`'s processes; at most 4096)
  - `pub fn members(procs: &[(i32, i32, i32)], sessions: &[Session]) -> Vec<(i32, Client)>` (the leader `pid == pgid`, every descendant through ppid links, and every process with `pgrp == pgid`)
  - `pub fn socket_inodes(proc_dir: &Path, pid: i32) -> Vec<u64>` (`fd/*` links `socket:[N]`, at most 1024 per process)
  - `#[derive(Debug, Clone, PartialEq)] pub struct Conn { pub client: Client, pub remote: SocketAddr, pub rtt_us: u32, pub rttvar_us: u32, pub down_bps: f64, pub up_bps: f64, pub peak_down_bps: f64, pub retrans_per_s: f64, pub retrans_warn: bool, pub via_vpn: bool, pub bytes_received: u64 }`
  - `#[derive(Debug, Clone, Default)] pub struct Snapshot { pub sessions: Vec<Client>, pub conns: Vec<Conn> /* most bytes received first */, pub rtt: Vec<probe::Sample> /* the first conn's tcpi_rtt, one a second, ≤ WINDOW */ }`
  - `pub struct Tracker` with `pub fn push(&mut self, now: Instant, sessions: &[Session], socks: Vec<(Client, TcpSock)>, vpn_addrs: &[IpAddr])` and `pub fn snapshot(&self) -> Snapshot`
  - `pub fn spawn(proc_dir: PathBuf, sessions: Arc<Mutex<Vec<Session>>>, on: Arc<AtomicBool>, wake: impl Fn() + Send + 'static) -> Arc<Mutex<Tracker>>` (once a second while `on` and sessions non-empty: `processes` → `members` → inodes → `dump` filtered by inode, loopback remotes left out)

Rates from byte deltas over real elapsed time per socket inode; peak per socket since it appeared; `retrans_per_s` from `total_retrans` delta; `retrans_warn` while the count grew within the last 10 s; `via_vpn` when the socket's local address is one of `wg0`'s addresses.

- [ ] **Step 1: Failing tests** with a fixture `/proc` dir (`testdir`): `stat_parses_names_with_parens` (`(a) b)` comm); `members_follow_children_and_the_group` (tlclient → ssh child; a re-parented process with the same pgrp; a foreign pgrp left out); `socket_inodes_from_fd_links`; `rates_peak_and_retrans_warn` (three pushes); `via_vpn_by_local_address`; `loopback_is_left_out`; `the_top_connection_has_the_most_bytes_received`; `menu::tests::remote_sessions_are_the_thinlinc_and_oxulnk_jobs`.
- [ ] **Step 2:** `cargo test -j 4 remote` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `make test-menu` → PASS.
- [ ] **Step 5: Commit** `menu: remote desktop connections from the menu's own clients`.

### Task 18: The Remote desktop element and its line in the Latency chart

**Files:**
- Create: `src/thinfloe-menu/src/status/remote.rs`
- Modify: `src/thinfloe-menu/src/status/mod.rs` (`Source::Remote`, `Data.remote: Option<&'a remote::Snapshot>`, `has_read`, `EMPTY`, `&remote::Remote` after `latency` in `ELEMENTS`)
- Modify: `src/thinfloe-menu/src/status/latency.rs` (sources `[Probe, Remote]`; a `TargetKind::Remote` line from `Data.remote.rtt`, legend `ms_text(rtt)` and `±` not shown there)
- Modify: `src/thinfloe-menu/src/app.rs` (the remote sampler in `Samplers`; its sessions `Arc` updated from `menu.remote_sessions()` each frame; `Data.remote`)
- Modify: `src/thinfloe-menu/src/brand.rs` (style-literal list gets `status/remote.rs`)

**Interfaces:**
- Consumes: `remote::{Snapshot, Conn, Client}` (Task 17), `connection::{Row, label, value, paint_rows, Tone}` (Task 9), `probe::{ms_text, TargetKind::Remote}`.
- Produces: `pub struct Remote;` id `"remote"`, name `"Remote desktop"`, sizes `[1x2, 2x1]`, short `None`, sources `[Source::Remote]`, `has_content` true, `refresh` `Some(1 s)`, `shown_by_default` false; `pub fn rows(snap: Option<&remote::Snapshot>) -> Vec<Row>` with labels and drop: `Session` 0 (`ThinLinc`/`OxuLnk`, `" +N"` for more connections, `none` muted without a session), `Server` 2 (`203.0.113.9:22`; `no connection` muted with a session but no socket), `Latency` 1 (`"23 ms ±4"`), `Down` 1 (`"4.2 MB/s, peak 11 MB/s"`), `Up` 3, `Retrans` 3 (`"3/s"`, Warn while `retrans_warn`), `Via` 4 (`VPN` only when `via_vpn`); right column: Down, Up, Retrans, Via.

- [ ] **Step 1: Failing tests**: `remote_draws_inside_its_rect_at_every_size`; `no_session_is_none_muted`; `rows_of_a_session` (exact texts above); `retrans_warns`; `latency::tests::the_remote_line_comes_from_tcp_rtt` (a snapshot with `rtt` samples draws a fourth line, legend `Remote desktop`); `app::tests::the_remote_sampler_runs_for_the_latency_tile_too`; default-list tests green.
- [ ] **Step 2:** `cargo test -j 4 status::remote status::latency` → FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `make test-menu` → PASS.
- [ ] **Step 5: Commit** `status: Remote desktop element and its latency line`.

### Task 19: Part 3 docs and changelog

**Files:** `docs/notes/vpn-latency.md` (the remote desktop section: which processes, `sock_diag`, why no capacity), `docs/notes/status-area.md` (`remote` row), `CHANGES.d/new/<stamp>-remote-desktop-tile.md`.

- [ ] **Step 1:** Write them; entry e.g. "- A Remote desktop element for the status area shows the server a ThinLinc or OxuLnk session started from its tile talks to, the round-trip time, the data rate down and up with the session's peak, retransmits and whether it runs through the VPN. Its round-trip time is also a line in the Latency element."
- [ ] **Step 2: Commit** `docs: Remote desktop element`.

### Task 20: Gate, Part 3

- [ ] `make test-menu` → green.
- [ ] `make test-unit` → green.
- [ ] `flock -o /scratch/oetiker/claude-tmp/dbrrg-build.lock make test VERSION=wireguard` → green.
- [ ] `flock -o … make test-runtime VERSION=wireguard` → green.
- [ ] Owner check: a ThinLinc and an OxuLnk session on hardware show their server and rates; a session over the VPN says `Via VPN`.

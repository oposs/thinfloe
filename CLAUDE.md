# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository. It keeps the rules; how finished features work, their history and hardware results are in [docs/notes/](#notes).

## Project Overview

ThinFloe creates bootable diskless client images that run entirely from RAM. The name is an ice floe: the system floats in RAM, carries you for a while, and is gone at power-off, except for the saved home. Releases before 4.0 called the project dbrrg (Docker-Based RamRoot Generator); the old name survives in a few places (the upgrade server path, `dbrrg-usb.img.zst`, the 3.x migration). The system builds Ubuntu 26.04 images with Podman containers, packages them for USB and PXE boot, and boots them with its own dracut module. ThinLinc and OxuLnk are add-ons the user ticks, not part of the image.

Boot in short: syslinux loads the kernel with `ramroot=` (a path on the stick's ESP, or an `http://` URL for netboot); the initramfs mounts the SquashFS, puts a ZRAM-backed OverlayFS over it, persists the machine-id in `/config/machine-id` on the ESP, restores `/home/tfuser` and pivots. tty1 autologs in `tfuser`, `thinfloe-session` starts labwc and the tile menu `thinfloe-menu`. Details: [docs/notes/boot-flow.md](docs/notes/boot-flow.md).

## Commands

```bash
make image               # all stages, bootable files in artifacts/
make rootfs              # Ubuntu container; kernel, initrd, ramroot.sqsh to artifacts/rootfs/
make ipxe                # iPXE loaders to artifacts/rootfs/
make test                # test-unit, then test-integration
make test-integration    # the integration tests alone against the built image (CI's image job)
make test-unit           # Python unit tests in test/unit/ and the menu's cargo test
make test-menu           # fmt, clippy and cargo test of the menu; no image
make test-runtime        # labwc and the menu headless
make qemu-smoke          # boot the USB image in QEMU (also: -addons, -write, -upgrade,
                         #   -netboot, -two-sticks, -grow, -timezone, -timezone-netboot,
                         #   -automount)
make qemu-smoke PREBUILT=1  # any smoke target on artifacts/rootfs/{vmlinuz,initrd.img,ramroot.sqsh}
                         #   and artifacts/images/thinfloe-usb.img.zst(.sha256); no container, no export.
                         #   The files are used as they are: no stale or source-key check (on the dev
                         #   host artifacts is shared between checkouts). Other goals are refused.
make qemu-test           # QEMU with boot, target and empty drives for upgrade tests
dd if=artifacts/images/thinfloe-usb.img of=/dev/sdX bs=1M status=progress conv=fsync
make release-assets TF_VERSION=X.Y.Z  # the six release assets to artifacts/release/
```

Menu crate: `cargo test`, `cargo clippy` and `cargo fmt` in `src/thinfloe-menu`.

A release starts on GitHub: the **Create release PR** workflow
(`release-pr.yml`, run by hand with bugfix, feature or major) moves the
fragments in `CHANGES.d/` into `CHANGES.md`, writes the version to
`RELEASE`, builds the image and runs the ten smoke tests on it (`release-build-local.yml`), runs `ci.yml`, drafts the
release and opens the release pull request; merging it publishes the
release. Each release carries exactly six assets: `vmlinuz`, `initrd.img`,
`ramroot.sqsh`, `thinfloe-usb.img.zst`, `version` and `SHA256SUMS`, no
version in any name. `thinfloe-upgrade` reads
`https://github.com/oposs/thinfloe/releases/latest/download` and pins each
write to one tag. The runner setup, the CI split and the measurements are in
[docs/release-ci.md](docs/release-ci.md); the callers in `.github/workflows/`
follow the repo-infra standard (`.github/repo-infra.json`).

`version` (read by `thinfloe-upgrade check`) is `artifacts/rootfs/version`,
which `scripts/export-rootfs.sh` writes together with the rootfs's
`/etc/thinfloe/version` from `TF_VERSION`. `RELEASE` (one line `X.Y.Z`) is
set only by the release pull request; local builds are `X.Y.Z-dev+<sha>`
(`.dirty` for a changed tree); `make … TF_VERSION=X.Y.Z` reproduces a
release.

## Where code lives

- Build: `containers/ubuntu/Dockerfile` (rootfs, labwc rebuild, `menu-build` stage with Rust 1.96.0), `containers/ipxe/`, `containers/image-builder/`, `scripts/` (export, image, QEMU smoke tests), `Makefile`.
- CI and releases: `.github/workflows/` (repo-infra callers; ThinFloe's own jobs in `ci-local.yml` and `release-build-local.yml`, runner setup in `scripts/ci-runner-setup.sh`), `.github/repo-infra.json` (version file, release assets, exceptions).
- Image customisation: `overlay/` (standard filesystem layout, applied by `tar --exclude="*~"`); rebuild with `make image`.
- Initramfs: `overlay/usr/lib/dracut/modules.d/90thinfloe/` (`module-setup.sh`, hooks, `thinfloe-lib.sh`).
- Boot menu and kernel parameters: `configs/syslinux.cfg`.
- Session: `overlay/usr/bin/thinfloe-session`, `overlay/etc/profile.d/10-thinfloe-session.sh`, `overlay/usr/bin/thinfloe-compose-labwc-config`, `overlay/etc/systemd/system/getty@tty1.service`.
- Compositor config: `overlay/etc/thinfloe/labwc/` (`rc.xml`, `environment`), outside `$HOME`.
- Tile menu: `src/thinfloe-menu/` (look in `brand.rs`, layout in `ui.rs`, state in `menu.rs`, event loop in `app.rs`, FloeStore in `floestore.rs`/`floestore_ui.rs` with the stick writer in `upgrade.rs`/`upgrade_ui.rs`, status area in `status/`, the dropped wake click in `power.rs`, its state file from `overlay/usr/libexec/thinfloe/screen-power`).
- Shipped tiles: `overlay/etc/thinfloe/menu/*.desktop`; user tiles `~/.config/thinfloe/menu/`.
- Home save: `overlay/usr/bin/thinfloe-save-home`; restore: `restore_home()` in `thinfloe-lib.sh`.
- Stick writer and upgrades: `overlay/usr/bin/thinfloe-upgrade`.
- Time zone and NTP: `overlay/usr/bin/thinfloe-time` (live, as root), `install_local_time()` in `thinfloe-lib.sh` (boot), `overlay/usr/libexec/thinfloe/dhcp-timezone` (DHCP zone and NTP servers), the Time band in `timeband.rs`/`network_ui.rs`. Notes: [docs/notes/time-zone.md](docs/notes/time-zone.md).
- WireGuard band, VPN element and probe: `wgband.rs`/`wgconf.rs` and `status/vpn.rs` in `src/thinfloe-menu/src/`, `wg-check`/`wg-apply` in `overlay/usr/bin/thinfloe-network`, `overlay/usr/libexec/thinfloe/thinfloe-probe` and its unit; the Latency and Remote desktop elements: `probe.rs`, `status/latency.rs`, `remote.rs`, `status/remote.rs`, `sockdiag.rs`. Notes: [docs/notes/vpn-latency.md](docs/notes/vpn-latency.md).
- Add-ons: `overlay/usr/bin/thinfloe-addon` (its docstring lists the commands), hooks in `overlay/usr/libexec/thinfloe/addon-hooks/`.
- Deskflow server: `src/thinfloe-menu/src/deskflow/` (daemon, `thinfloe-menu --deskflow`), `daemon_sup.rs` (the menu's supervision of the Deskflow and FloeDrop daemons), `deskflowtab.rs`/`deskflow_ui.rs` (the Deskflow band). Notes: [docs/notes/deskflow.md](docs/notes/deskflow.md).
- Automount of sticks and cards: `overlay/usr/libexec/thinfloe/thinfloe-automount` (root helper), `overlay/etc/udev/rules.d/90-thinfloe-automount.rules`, `thinfloe-automount@.service`, `thinfloe-automount-change@.service` (a card swapped in a reader); the Eject tile in `src/thinfloe-menu/src/` (`removable.rs`, `eject_ui.rs`). Notes: [docs/notes/automount.md](docs/notes/automount.md).
- Battery reader: `overlay/usr/libexec/thinfloe/peripheral-battery` and its units. Bolt microphone mute key (HID++ divert, F20 through uinput): `overlay/usr/libexec/thinfloe/logitech-keys` and `thinfloe-logitech-keys.service`, started by the same udev rule.
- Boot screen: `overlay/usr/share/plymouth/themes/thinfloe/`.
- User defaults: `overlay/home/tfuser/` (`.config/thinfloe/` with `environment`, `sessionrc` and `home-version`; `.thinlinc/tlclient.conf`). Layout of `~/.config/thinfloe/`: [docs/notes/home-persistence.md](docs/notes/home-persistence.md).
- Keyboard tab: `src/thinfloe-menu/src/` (`kbregistry.rs` layout list, `keyboard.rs` state, `keyboardtab_ui.rs` drawing, `jobs::keyboard_apply` the live apply).
- OSD: `src/thinfloe-menu/src/osd/` (`thinfloe-menu --osd`, `--osd-key`).
- Config store and migration: `src/thinfloe-menu/src/` (`config.rs` schema, `store.rs` the only writer, `generated.rs` derived files, `migrate.rs` the 4.x migration).
- FloeDrop (AirDrop with iPhones): daemon and radio helper `src/thinfloe-share/` (`thinfloe-share`, `thinfloe-share --radio`), the Network tab's band in `share_state.rs`/`sharecfg.rs`, folder mount `overlay/etc/systemd/system/media-tfuser-FloeDrop.mount`, Owly units under `overlay/usr/lib/systemd/system/owlyd.service`. Notes: [docs/notes/floedrop.md](docs/notes/floedrop.md).
- Tests: `test/integration/` (`make test`), `test/unit/` (`make test-unit`), `test/runtime/` (`make test-runtime`).

## Rules that are easy to break

Not standing constraints, but each has broken something or is guarded by a test.

### Workflow

- A round of several feature branches goes through one `round/<date>` branch and one PR to `main`: the branches are rebased onto it in turn, the full gates run once on it. A branch that is ready alone with no round open is its own PR.
- Gates: the full set (`make test-unit`, `make test`, `make test-runtime` for session or menu changes, the smoke tests the change touches) before a branch's first push. In a round, a feature branch runs them before it joins the round branch, and the round branch runs the full set once before the round PR's push. After a rebase with no code conflict only `make test-menu`; after a code conflict the full set again.
- Changelog entries go into a new file under `CHANGES.d/new/`, `changed/` or `fixed/`, named as `CHANGES.d/README.md` says; nothing but a release edits `CHANGES.md`.
- Review per branch, before it joins the round: one whole-branch review, one fix wave, one scoped re-review of the fixes. Later findings go to the follow-up list in the PR body (one heading per branch) unless they are a real bug: wrong behaviour, data loss, security, a broken constraint. The round branch gets no second whole review; only the conflict resolutions made during the rebases are checked. After the merge the controller offers the follow-up lists to the owner.

### Build

- `MENU_FILES`, `MENU_DIRS`, `PATCH_FILES` and `OVERLAY_DIRS` in the `Makefile` are prerequisites of `.ubuntu-container`; a new input needs a line there, or tests validate a stale image. Each container stamp holds the image ID it built; build with a distinct `VERSION` per checkout. The cargo cache mount is shared too and judges by mtime, so the menu and share builds bake `TF_SOURCE_KEY`, a hash of their sources, into the binaries; the Dockerfile and `test/integration/lib/source-key.sh` compute it alike. Guard: `test-source-key.sh`. `artifacts` is untracked; on the development host it is a hand-made link (`ln -s ~/scratch/dbrrg-artifacts artifacts`) that every checkout shares: each export writes a key of its sources next to its files, and a foreign key makes them stale. On the development host a build that queues on a lock takes it with `flock -o <lock> make …`: without `-o` podman's fuse-overlayfs helpers inherit the lock and hold it after a stopped build. `.ubuntu-container` also holds a hash of its inputs: to force a rebuild remove it, never `touch` it. Guards: `test-container-inputs.sh`, `test-container-stamp.sh`, `test-artifact-source.sh`.
- `SLIM_FILES` (`containers/ubuntu/slim/`, without `*~` and `__pycache__`) is a prerequisite too, and `scripts/export-rootfs.sh` and `scripts/lib/common.sh` are prerequisites of the rootfs artifacts. Guard: `test-container-inputs.sh`.
- The `RUN` that calls `containers/ubuntu/slim/slim-rootfs.sh` stays the last in the Dockerfile; nothing after it may run `dpkg`, `apt-get` or dracut (a `dpkg` trigger reruns dracut on the slimmed tree). Guard: `test-slim-last-run.sh`.
- `test-image-size.sh` holds the size budget of `ramroot.sqsh`, `initrd.img` and their sum; raising it needs a reason in the commit message.
- Every Dockerfile `RUN` that lets apt download runs `apt-get update` itself (a cached layer's package lists go stale and the archive answers 404); the labwc build runs with `DEB_BUILD_OPTIONS=parallel=4`. Guard: `test-dockerfile-builds.sh`.
- Netplan files are made mode 0600 by a `chmod` in the Dockerfile (git stores only 644/755).
- No symlink in the rootfs may dangle: `slim-rootfs.sh` fails the build on one (targets under `/run`, `/proc`, `/sys`, `/dev`, `/tmp` excepted). `overlay/etc/tmpfiles.d/legacy.conf` and `debian.conf` are systemd's files without the `/var/log/README` and `/etc/vconsole.conf` lines; when systemd changes them, copy them again. Guard: `test-session-packages.sh`.
- `isc-dhcp-client` is not installed and nothing may call `dhclient`; DHCP is `systemd-networkd`'s job, in the initramfs too.
- Every make call of a release build carries `TF_VERSION=X.Y.Z`, not only `make image`: a call without it computes a dev version, exports the rootfs again, and the smoke tests and the assets are a dev build. `release-build-local.yml` sets it for the whole job and compares the assets with the smoke-tested build.

### Initramfs

- No `exit` in any 90thinfloe hook: dracut sources every hook of a stage into one shell, so an `exit` ends the stage. Guard: `test-esp-grow.sh`.
- `tf_log` writes to stderr only; a log line on stdout inside a helper's answer broke `finalize-upgrade.sh`.
- Only the commands `module-setup.sh` installs exist there (see the standing constraint below).

### Home and session

- The home restore runs in the initramfs, never in `thinfloe-session` or `10-thinfloe-session.sh`: `generated/environment` and `environment` must be on disk before labwc reads `XKB_DEFAULT_*`, and `thinfloe-ssh-hostkeys` needs the home before `multi-user.target`.
- Everything the menu manages is in `~/.config/thinfloe/config.toml`, written only by the menu; readers that run before it use `generated/` and pick old or new paths from `/run/thinfloe/state/home-layout` (only `legacy` means old). Guards: `test-initramfs-home.sh`, `test-session-lifecycle.sh`, `migrate.rs` tests. Layout table, migration and attic: [docs/notes/home-persistence.md](docs/notes/home-persistence.md).
- `~/.config/thinfloe/environment` is sourced before labwc (startup variables: cursor, `TZ=`, `LABWC_FULLSCREEN_SPAN_OUTPUTS`; `XKB_DEFAULT_*` and `THINFLOE_NUMLOCK` lines are dropped); `~/.config/thinfloe/sessionrc` inside the session (commands that need a compositor: `wlr-randr`, `kanshi`).
- labwc runs with `-C` on a directory composed by `thinfloe-compose-labwc-config` (system files symlinked, `environment` = system defaults, then `generated/environment`, then the user's file). Pointing `-C` at `/etc/thinfloe/labwc` again makes labwc reset user keys to the system values. Guards: `test-labwc-config-merge.sh`, `test-labwc-runtime.sh`. Story: [docs/notes/session.md](docs/notes/session.md).
- `thinfloe-save-home` takes the home from `getent passwd tfuser`, never `$HOME` (`sudo` sets `HOME=/root`), and every read under `/run/thinfloe/state` ends in `|| true` (`set -e`). On USB it writes only to the ESP mounted at `/run/thinfloe/storage/efi` (tested with `mountpoint -q`), atomically; the netboot upload uses `curl -f`. Exit codes 0 to 5 are a contract. Guard: `test-save-home.sh`.
- The remote-access password hash (`~/.config/thinfloe/password`) and the SSH host keys (`~/.config/thinfloe/ssh-host-keys`) ride the home archive in the clear: on the FAT ESP, or POSTed over plain HTTP on netboot. Accepted; see [docs/notes/home-persistence.md](docs/notes/home-persistence.md).
- A fresh install's home copy always leaves out `~/.config/thinfloe/ssh-host-keys`, `wg0.conf` and `deskflow/` (the Deskflow private key), their 4.x paths, `~/.dbrrg-ssh-host-keys` and the attic copies in `~/cfg-attic/` (`IDENTITY_EXCLUDES`). Guard: `test_upgrade_image.py`.
- Reboot and power off from the session need `sudo systemctl ...`: the image has no polkit.
- Screen blanking uses `swayidle` and `wlopm`, never `wlr-randr --off`, which changes the monitor layout. No lock screen: tfuser has no password.
- No keybinding for a terminal or screenshots (see the keybinding constraint); from a VT: `XDG_RUNTIME_DIR=/run/user/1001 WAYLAND_DISPLAY=wayland-0 foot` (or `grim`).

### Menu

- UI code takes colours from the theme and text sizes from named constants in `brand.rs` (`status/` too); `ui_code_has_no_style_literals` fails on a literal. Widgets are shadcn-egui, `lyra` style, nothing rounded.
- User icons render in a child process (`thinfloe-menu --render-icon`) under rlimits and a kill timer; never render a user icon in-process. Limits in `icons.rs`.
- `X-TF-Action=settings` and `=upgrade` are honoured only in shipped tile files; a user file rewording a shipped tile may change `Name`, `Comment` and `Icon` only, and cannot set `X-TF-Multiple` or `X-TF-Source-*`.
- The menu sends a running `thinfloe-upgrade write` SIGTERM, never SIGKILL (SIGKILL reaches only sudo and the lock stays held). Jobs run in their own process group.
- A fullscreen window that leaves winit no monitor for the menu is not a move: the last known monitor counts (`seen_monitor` in `app.rs`). Taken as a move, it gave the largest mode's scale and the title bars grew (2026-10-30). See [docs/notes/menu.md](docs/notes/menu.md).
- Settings, FloeStore and the dialogs are windows of their own (`thinfloe-settings`, `thinfloe-floestore`, `thinfloe-dialog`, the last always on top); a menu window maps only in answer to input in a menu window, never on its own (patch 0003 protects only the bottom grid). Guard: `test-labwc-runtime.sh`.
- A `[keyboard]` value reaches `generated/environment` only through `keyboard::validate`, and values from outside the tab through `keyboard::repair`; the composer checks again with `thinfloe-menu --check-keyboard`. labwc 0.9.3 segfaults at start on a pair XKB cannot build. See [docs/notes/menu.md](docs/notes/menu.md) (Keyboard tab).
- The scale file `$XDG_RUNTIME_DIR/thinfloe-scale` is written atomically (one number and a newline); `labwc-scale`, `thinfloe-terminal` and the OSD read it.
- The volume file `$XDG_RUNTIME_DIR/thinfloe-volume` (`<percent> <muted> <on|off>[ nospeaker]\n`, the third field the OSD's mode, missing counts as not on, the fourth `nospeaker` when no sink but `auto_null` is listed; readers ignore further fields) is written atomically by the OSD only and removed when it ends; the Sound tab reads it and changes the volume only through the OSD datagrams `volume-set <n>` and `volume-mute-set 0|1`, which `--osd-key` refuses. See [docs/notes/media-keys.md](docs/notes/media-keys.md).
- The screen note `$XDG_RUNTIME_DIR/thinfloe-screen` (`off` or `on` and a newline) is written atomically, under `thinfloe-screen.lock`, only by `/usr/libexec/thinfloe/screen-power` (swayidle's commands); its modification time is the time of the change, the wake time for `on`. Readers use the first line; the menu drops the press that wakes the screen from it. See [docs/notes/session.md](docs/notes/session.md) (screen blanking).
- The OSD never takes focus or a click (layer overlay, empty input region, keyboard interactivity none), and only the composer writes `allowWhenInhibited`. See [docs/notes/media-keys.md](docs/notes/media-keys.md).
- Deskflow: the daemon is its own process (`thinfloe-menu --deskflow`) and reads only `generated/deskflow`, never `config.toml`; the menu is the only writer of `[deskflow]`. The state file `$XDG_RUNTIME_DIR/thinfloe-deskflow.state` (first line `self` or `error`, then `name<TAB>fingerprint<TAB>state<TAB>since<TAB>width<TAB>height<TAB>flags`) and the command socket `thinfloe-deskflow.sock` are a contract between daemon and menu; readers ignore unknown trailing fields. Getting back to ThinFloe never waits for the network or the client (Ctrl+Alt+Shift+Escape, watchdog, keep-alive), and no daemon may outlive the menu. Guard: `test-labwc-runtime.sh`. Notes: [docs/notes/deskflow.md](docs/notes/deskflow.md).
- Status area: an element is one module in `status/` plus a line in `status::ELEMENTS`; `draw` is pure and stays in its rect. The layout is `[status]` in `config.toml`, written only by the menu. Notes: [docs/notes/status-area.md](docs/notes/status-area.md).
- sysfs attribute files are read with `bounded::read_attr`, never a size-checked reader: sysfs reports one page (4096 bytes on most hosts) for every attribute, and a 256-byte check hid every GPU, MAC and WiFi chip in 4.6.0. Facts on the Network, Screen and This machine tabs are `infopanel::Line`s, labelled. Guards: `bounded`, `graphics` and `netdetail` tests (on the host's real `/sys`). See [docs/notes/menu.md](docs/notes/menu.md) (Settings facts).
- The battery file `/run/thinfloe/peripherals/battery` is a contract between the root reader and the menu: one line per device, `name<TAB>percent<TAB>state<TAB>read_epoch<TAB>kind`; the menu still reads a 4-field line (kind unknown). See [docs/notes/peripheral-battery.md](docs/notes/peripheral-battery.md).

### Boot screen

- The Plymouth progress follows elapsed time, never Plymouth's `progress`; the logo is drawn from pre-rendered widths, never `Image.Scale`d; `layout()` runs again on display hotplug; `DeviceScale=1` stays in `plymouthd.conf`. Guard: `test-initramfs-commands.sh`. Notes: [docs/notes/boot-screen.md](docs/notes/boot-screen.md).
- The Geo font path `/usr/share/fonts/truetype/thinfloe/` is also copied into the initrd; moving it breaks the boot screen.

### Automount

- `/run/thinfloe/removable` (`device<TAB>disk<TAB>name<TAB>mountpoint<TAB>fstype<TAB>size_bytes<TAB>model<TAB>kind<TAB>mount<TAB>uuid`) and `/run/thinfloe/removable.event` are a contract between `thinfloe-automount`, their only writer, and the menu; readers ignore unknown trailing fields. `/media/tfuser` stays root's (0755) and no stick is named `FloeDrop` in any case (FloeDrop's tmpfs; `RESERVED_NAMES`); the boot disk and a partition labelled `EFI-SYSTEM` are never mounted; a card reader or built-in SD slot is never powered off. Every write of `thinfloe-upgrade` holds the stick and releases it before the first byte; its hold file is renamed in, and a stale one deleted, only under an flock of the hold directory, never renamed aside. Guards: `test_automount.py`, `test-automount-image.sh`, `make qemu-smoke-automount`. Notes: [docs/notes/automount.md](docs/notes/automount.md).

### Add-ons

- Lock order: `install.lock` -> `/run/thinfloe/esp.lock` -> `.lock`; never take an earlier one while a later one is held. `thinfloe-save-home` takes only `esp.lock`.
- An add-on source is fetched automatically only when every URL is `https:` or it is APT with a key (`auto_allowed`).
- Add-on ids: `ID_RE` in the tool and `valid_id` in the menu apply one rule; `test/unit/addon-ids.tsv` pins both.
- A post-install hook path never comes from a tile or the home, only from `/usr/libexec/thinfloe/addon-hooks/<id>`.
- Every store on the ESP renames the payload before its meta, and `_drop_slot` and `remove` delete the metas before the payloads; `finish_promote`'s recovery after a power loss mid-promote depends on that order. See [docs/notes/add-ons.md](docs/notes/add-ons.md).
- Details: [docs/notes/add-ons.md](docs/notes/add-ons.md).

### FloeDrop

- The state file `$XDG_RUNTIME_DIR/thinfloe-share.state` (first line `starting`, `error<TAB>text` or `ready<TAB>iface<TAB>mode<TAB>channel<TAB>flags<TAB>station<TAB>driver`, iface the AWDL link and station the Wi-Fi card under it, then `name<TAB>folder<TAB>state<TAB>since`, state `receiving` with `files<TAB>bytes<TAB>first` after it), the helper's `up` line with the same fields and the OSD note datagram `note<TAB>tone<TAB>text<LF>` are contracts; readers ignore unknown trailing fields. The daemon reads only `generated/share`, never `config.toml`.
- `media-tfuser-FloeDrop.mount` is a tmpfs with exactly `size=25%,uid=1001,gid=1001,mode=0755,nosuid,nodev,noexec`. Guard: `test-floedrop-image.sh`.
- The radio helper never calls `AcquireDetached` (a crash must give the card back), and a reload SIGHUP goes to the daemon pid only: the process group holds the sudo'd helper. Owly stays pinned to one commit in `Cargo.toml` and the Dockerfile. Notes: [docs/notes/floedrop.md](docs/notes/floedrop.md).

### VPN and probe

- The probe file `/run/thinfloe/probe` (`time`, `wg`, `peer` and `ping` lines, the latter `ping<TAB>gateway|vpn-endpoint|vpn-dns<TAB>address<TAB>rtt_us or -<TAB>sent<TAB>answered<TAB>answered_ever`, as in [docs/notes/vpn-latency.md](docs/notes/vpn-latency.md)) is a contract between `thinfloe-probe`, its only writer, and the menu; readers ignore unknown trailing fields and line kinds; no private or preshared key ever goes into it. The want file `$XDG_RUNTIME_DIR/thinfloe-probe.want` (`vpn`/`all`) is written only by the menu, rewritten every 10 s and removed at its end; the service ignores one older than 30 s. `wg0.conf` reaches `/etc/wireguard` through `install_local_network` and `thinfloe-network wg-apply` only.

### Upgrade and netboot

- `thinfloe-upgrade` takes `esp.lock` only on an upgrade of the boot stick and only in two short places: before the download (removing a stale `tl.new/`, and `tl.old/` when the stick has no room for both) and in the `switch` step (removing a kept `tl.old/`; the boot label and the final `sync`). The download into `tl.new/` runs unlocked, because a save gives up waiting after 30 s and then writes unlocked. See [docs/notes/add-ons.md](docs/notes/add-ons.md) (Locks).
- Every child process of `thinfloe-upgrade` runs in a session of its own (`SPAWN`), because the menu signals the tool's whole process group. See [docs/notes/esp-and-upgrade.md](docs/notes/esp-and-upgrade.md).
- Netboot: the boot MAC comes from the interface holding the default route and is read back from `/run/thinfloe/state/boot-mac` by restore and save, so both agree; `parse-thinfloe.sh` sets `rd.neednet=1` for an http ramroot; `dracut-network` must stay installed (it ships the `systemd-networkd` and `url-lib` dracut modules). See [docs/notes/network-boot.md](docs/notes/network-boot.md).

## Standing Constraints

Twenty rules here look like ordinary configuration but are load-bearing; most
have caused a shipped-image bug. Each has a full story in
[docs/notes/history-of-constraints.md](docs/notes/history-of-constraints.md)
under the same heading.

### No login password ships in the image

tfuser is created with `adduser --disabled-password` and its shadow field is
`!` alone (not `passwd -l` over a hash); root is `passwd -d root && passwd -l
root`, and `PermitRootLogin no`. A shipped password plus `NOPASSWD:ALL` made
every machine root-accessible with one known login. `PasswordAuthentication
yes` stays: the user sets a password with `sudo thinfloe-password`.
Guards: `test-session-packages.sh`, `test-password.sh`.
[Story](docs/notes/history-of-constraints.md#no-login-password-ships-in-the-image).

### Firmware and payloads are selected by package, never by cleanup

Never sweep `/usr/lib/firmware` or a package's files with `find`/`rm`; change the package list in
the Dockerfile instead. A sweep once deleted i915 firmware and CPU microcode
and left dangling symlinks. Guard: `test-firmware.sh`.
The exceptions are four cuts in `containers/ubuntu/slim/slim-rootfs.sh`
(owner, 2026-11-12; perl 2026-11-19):

- Intel WiFi: per series only the ucode the driver loads.
- AMD graphics: only APU firmware (Carrizo, Stoney, Ryzen), by chip name and by the IP versions
  of the kernel's table (`containers/ubuntu/slim/amdgpu-apu-ip.csv`, refreshed
  from `Documentation/gpu/amdgpu/apu-asic-info-table.csv` when the kernel
  changes); graphics card firmware and `radeon/` are dropped. An IP version
  that neither `amdgpu-apu-ip.csv` nor `amdgpu-dgpu-ip.csv` knows fails the
  build (exit 3). No QEMU test runs amdgpu.
- `intel-ucode`, after dracut has built the early microcode archive (the
  build stops without it).
- perl's payload (`perl`, `libperl5.*`, `perl-modules-5.*`; `perl-base`
  stays): `i2c-tools`, pulled in by `ddcutil`, needs perl only for its decode
  scripts. Guard: `test-session-packages.sh` (every perl script in the image
  is listed).

Guards: `test-firmware.sh`, `test-initramfs-drivers.sh`,
`test_iwlwifi_keep.py`, `test_amdgpu_keep.py`, and the build's checks that
every firmware name a module asks for survives unless dropped on purpose and
that no firmware link dangles.
[Story](docs/notes/history-of-constraints.md#firmware-and-payloads-are-selected-by-package-never-by-cleanup).

### The WiFi core stack must come from the kernel, never from a backport

Do not install `linux-modules-iwlwifi-generic`: it ships its own `mac80211`
and `cfg80211` in `ubuntu/dkms/iwlwifi/`, which outrank the kernel's and break
WiFi for every vendor. Guard: `test-wifi-stack.sh`.
[Story](docs/notes/history-of-constraints.md#the-wifi-core-stack-must-come-from-the-kernel-never-from-a-backport).

### dracut must be invoked with --no-hostonly

dracut 110 defaults to hostonly, which filters modules against the build
machine's loaded modules: zram and the NIC drivers were dropped and the boot
aborted. `--add-drivers` is no substitute.
[Story](docs/notes/history-of-constraints.md#dracut-must-be-invoked-with---no-hostonly).

### labwc has no keybindings unless a key switch is on

The system `overlay/etc/thinfloe/labwc/rc.xml` has a `<keyboard>` section
with no `<default />` and no `<keybind>`. That alone is not enough: labwc
0.9.3 loads its built-in bindings (Alt-Tab, Alt-F4 and more) when rc.xml
defines none, and `containers/ubuntu/patches/0005-no-default-keybinds.patch`
removes that fallback. `thinfloe-compose-labwc-config` adds bindings only
when a switch in Settings → Keyboard is on, and then exactly the six media
keys with `allowWhenInhibited="yes"` (patch `0006`), which pass a ThinLinc
grab or an OxuLnk inhibitor but not the Deskflow capture strip's inhibitor
(patch `0007`); every other key reaches the focused program.
Adding any other binding is a deliberate decision followed by `make
test-runtime`. Guards: `test-session-packages.sh`,
`test-labwc-config-merge.sh`, `test-labwc-runtime.sh` (no `load default key
bindings` in the log; Alt-Tab and Alt-Space reach the focused window).
[Story](docs/notes/history-of-constraints.md#labwc-has-no-keybindings-unless-a-key-switch-is-on).

### ssh.socket must stay masked

The Dockerfile runs `systemctl disable ssh.socket`, then `mask`, enables
`ssh.service` alone, and masks `sshd-keygen.service`. An active socket puts
`thinfloe-ssh-hostkeys.service` in an ordering cycle; `disable` before `mask`
removes the `requires` symlink; `sshd-keygen` would race the key unit.
Guard: `test-session-packages.sh`.
[Story](docs/notes/history-of-constraints.md#sshsocket-must-stay-masked).

### A multi-user.target unit must never declare Before= on a sysinit.target unit

Such a unit is implicitly after `basic.target`, so the `Before=` is a cycle and
systemd deletes a job on every boot. `systemd-hwdb-update.service` is masked.
Guards: `scripts/check-boot-smoke.sh` (any `Found ordering cycle`),
`test-session-packages.sh`.
[Story](docs/notes/history-of-constraints.md#a-multi-usertarget-unit-must-never-declare-before-on-a-sysinittarget-unit).

### labwc is a local rebuild, not the archive package

The Dockerfile builds `labwc_0.9.8-1+thinfloe1` (upstream tag `LABWC_VERSION`, checked against `LABWC_COMMIT`, with the `debian/` directory of Ubuntu's 0.9.3 source package) with
`containers/ubuntu/patches/` (fullscreen across outputs,
`LABWC_FULLSCREEN_SPAN_OUTPUTS`; `zwp_xwayland_keyboard_grab_manager_v1`;
no default keybindings, `0005`; `allowWhenInhibited` on a keybind,
`0006`; a layer-surface inhibitor blocks every keybinding, `0007`; a
window that goes fullscreen comes to the front, `0008`).
The archive package silently loses all of them. Patches, overlay and brand
directories are `Makefile` prerequisites. Guards: `make test`, `make
test-runtime`, `test-container-inputs.sh`, `test-container-stamp.sh`.
[Story](docs/notes/history-of-constraints.md#labwc-is-a-local-rebuild-not-the-archive-package).

### Per-machine network config is installed by the initramfs, never by a unit

`install_local_network()` copies `~/.config/thinfloe/generated/wifi.yaml`, `generated/ethernet.yaml`, `~/.config/thinfloe/wg0.conf` (and creates the
`wg-quick@wg0` link) before switch-root, so the netplan generator creates the
WPA units (a 4.x home gives `~/wifi.yaml` and `~/wg0.conf` until it is migrated). Guards: `test-field-report.sh` (no `thinfloe-local-network.service`),
`test-session-packages.sh` (mode 600).
[Story](docs/notes/history-of-constraints.md#per-machine-network-config-is-installed-by-the-initramfs-never-by-a-unit).

### The initramfs has no cut, basename, head, install, wc or date

Only what `inst_multiple` in `module-setup.sh` installs plus dracut's base
set exists; builtins are fine. A missing command fails silently at boot. The
initrd carries no WiFi drivers or firmware. Guards:
`test-initramfs-home.sh` (helpers with a restricted PATH),
`test-initramfs-commands.sh` (every hook command against `lsinitramfs`; no
`iwlwifi`).
[Story](docs/notes/history-of-constraints.md#the-initramfs-has-no-cut-basename-head-install-wc-or-date).

### The ThinFloe pre-mount and mount hooks run after dracut-cmdline

`thinfloe-after-cmdline.conf` orders `dracut-pre-mount.service` and
`dracut-mount.service` `After=dracut-cmdline.service`; without it they race
the hook that sets `root=thinfloe` and the boot stops in the emergency shell.
Guards: `test-initramfs-commands.sh`, `scripts/check-boot-smoke.sh`.
[Story](docs/notes/history-of-constraints.md#the-thinfloe-pre-mount-and-mount-hooks-run-after-dracut-cmdline).

### /etc/hostname is excluded from the squashfs and written by the initramfs

podman's bind-mounted `/etc/hostname` gave every machine the container ID.
`tf_write_hostname` writes `thinfloe-` plus six hex digits of the machine-id
(USB) or the boot MAC (netboot) before switch-root. Guard:
`test-field-report.sh`.
[Story](docs/notes/history-of-constraints.md#etchostname-is-excluded-from-the-squashfs-and-written-by-the-initramfs).

### thinfloe-menu draws on the CPU

No `wgpu`, `glow` or `eframe`: the images have no Vulkan ICD and GL would tie
the menu's start to EGL. Guard: `test-session-packages.sh`.
[Story](docs/notes/history-of-constraints.md#thinfloe-menu-draws-on-the-cpu).

### thinfloe-session never saves; thinfloe-menu saves before it exits 0, 10 or 11

The menu saves the home and shows a failed save at the machine; 0 is log out,
10 restart, 11 power off. Any other status is a failure (the default branch
in `thinfloe-session`), so a crash never archives the home. Guard:
`test-session-lifecycle.sh`.
[Story](docs/notes/history-of-constraints.md#thinfloe-session-never-saves-thinfloe-menu-saves-before-it-exits-0-10-or-11).

### The first boot after an upgrade takes its kernel from tl.new

An upgrade of the running stick stages `tl.new/` and sets `DEFAULT new` in
both `syslinux.cfg` copies; `tf_finalize_upgrade` rotates `tl` -> `tl.old`,
`tl.new` -> `tl` only when `ramroot=` is `tl.new/ramroot.sqsh`. Rotating on a
boot from `tl/` ran an old kernel on new modules. After a space check,
`tl.old/` is removed before the download into `tl.new/`, or after it when the
stick has room for both. Guards: `test_upgrade_image.py`,
`test-initramfs-home.sh`, `make qemu-smoke-upgrade`.
[Story](docs/notes/history-of-constraints.md#the-first-boot-after-an-upgrade-takes-its-kernel-from-tlnew).

### The ESP is chosen by stick ID, never by the partlabel link

Every stick has an `EFI-SYSTEM` partition, so the by-partlabel link names
either of two sticks. The ESP is chosen by `/config/stick-id` and
`thinfloe.stick=<id>` on the `APPEND` lines (`tf_find_esp`, `tf_choose_esp`,
cached in `/run/thinfloe-esp-device`); `tf_stamp_stick` and `thinfloe-upgrade`
write the ID byte for byte alike. Guards: `test-esp-choice.sh`,
`test_upgrade_image.py`, `make qemu-smoke-two-sticks`.
[Story](docs/notes/history-of-constraints.md#the-esp-is-chosen-by-stick-id-never-by-the-partlabel-link).

### The ESP grows once, in the initramfs, and keeps the hybrid MBR

`90thinfloe/grow-esp.sh` grows partition 1 to the end of the stick, at most
6 GiB, and the FAT32 with `fat32expander`. Use `sgdisk`, never `sfdisk`
(which drops the hybrid MBR every stick has); no `exit` in the hook. Guards:
`test-esp-grow.sh`, `test-initramfs-commands.sh`, `make qemu-smoke`, `make
qemu-smoke-grow`.
[Story](docs/notes/history-of-constraints.md#the-esp-grows-once-in-the-initramfs-and-keeps-the-hybrid-mbr).

### Add-on runtime libraries are listed by name in the Dockerfile

`dpkg -i` resolves nothing, so every library ThinLinc and OxuLnk need is in
one `apt-get install` block by name (`libxrandr2` for ThinLinc's dlopen). A
new add-on library needs a line there. Guard: `test-addon-deps.sh`.
perl's payload is cut (see the firmware and payloads constraint): an add-on `.deb` that
needs perl modules passes `dpkg -i`, because dpkg still lists perl as
installed, and breaks at runtime.
[Story](docs/notes/history-of-constraints.md#add-on-runtime-libraries-are-listed-by-name-in-the-dockerfile).

### A 3.x home is migrated once

`tf_migrate_home_names` renames the `.dbrrg-*` files and `.config/dbrrg` of
an archive without `.thinfloe-home-version` and writes the marker; the
archive's listing decides, not the disk. A failed listing or extraction
leaves `home-restore` at `failed`. Old keys (`rd.dbrrg.debug`,
`X-DBRRG-*`, `DBRRG_IDLE_TIMEOUT`) are still read; shipped tile files keep
their names. Guards: `test-initramfs-home.sh`, `test-session-packages.sh`,
`test-cmdline.sh`, `tiles.rs`, `test_upgrade_image.py`, `make
qemu-smoke-upgrade`.
[Story](docs/notes/history-of-constraints.md#a-3x-home-is-migrated-once).

### tty1 does not wait for Plymouth; the session ends it

`getty@tty1.service` is a whole unit without `After=plymouth-quit-wait.service`
that runs `login -f tfuser` (agetty crashed plymouthd at 4K), with
`TTYReset=no`, `TTYVHangup=no`, `TTYVTDisallocate=no`. The session hands the
display over through `sudo -n plymouth-step`; `plymouth-quit.service` is
masked and `thinfloe-plymouth-fallback.timer` ends Plymouth after 300 s. i915
and its firmware are in the initrd. `plymouth.use-simpledrm` stays on the
command line, else machines with amdgpu, nouveau or radeon (left out of the
initrd) show no boot picture. Guards: `test-session-packages.sh`,
`test-session-lifecycle.sh`, `test-plymouth-step.sh`, `test_addon.py`.
[Story](docs/notes/history-of-constraints.md#tty1-does-not-wait-for-plymouth-the-session-ends-it).

## Notes

`docs/notes/` holds how finished features work, their history, measurements
and hardware results:

- [boot-flow.md](docs/notes/boot-flow.md): build containers, boot flow, SquashFS/ZRAM layering, machine-id, old enhancement ideas.
- [boot-screen.md](docs/notes/boot-screen.md): palette, fonts, shadcn-egui, the Plymouth theme and its step line.
- [menu.md](docs/notes/menu.md): window rules, tiles and icons, FloeStore (ThinFloe and Apps tabs), density, monitor arrangement, the Network tab's DNS servers and public IP switch, the Graphics band, the This machine tab, the menu's log and failure handling, known limits.
- [status-area.md](docs/notes/status-area.md): the status area, its elements, layout file, Status tab, samplers and the public IP lookup.
- [vpn-latency.md](docs/notes/vpn-latency.md): the WireGuard band, the VPN element, `wg-check`/`wg-apply`, the switch at boot, the probe service and its files.
- [peripheral-battery.md](docs/notes/peripheral-battery.md): the battery reader, its units, the HID++ details and hardware results.
- [session.md](docs/notes/session.md): session startup, the user files, the labwc config merge, audio volume, screen blanking, GPU wait, terminals, screenshots.
- [time-zone.md](docs/notes/time-zone.md): the Time band, the precedence of menu, DHCP and `TZ=`, chrony and the DHCP NTP servers, and their tests.
- [deskflow.md](docs/notes/deskflow.md): the Deskflow server, pairing, capture and the way back, the state file and socket, known limits.
- [home-persistence.md](docs/notes/home-persistence.md): home restore and save, the archive, the password file, exit codes.
- [esp-and-upgrade.md](docs/notes/esp-and-upgrade.md): `thinfloe-upgrade`: home copy, size check, the batch interface, check timers.
- [network-boot.md](docs/notes/network-boot.md): netboot networking and its smoke test.
- [add-ons.md](docs/notes/add-ons.md): add-on sources, storage, locks, boot install, checks, the menu.
- [automount.md](docs/notes/automount.md): sticks and cards under /media/tfuser, skip rules, the contract and event files, the write hold, locks, power-off, tests and owner checks.
- [media-keys.md](docs/notes/media-keys.md): the volume and brightness keys, the OSD and the microphone mark, DDC/CI, tests and owner checks.
- [floedrop.md](docs/notes/floedrop.md): FloeDrop, AirDrop with iPhones: processes, card choice, folders, contracts, hardware results and the owner checklist.
- [history-of-constraints.md](docs/notes/history-of-constraints.md): the full story behind each standing constraint.

This note covers `thinfloe-upgrade`: the home copy and size check of a fresh install, the batch interface the menu uses, and the check timers.

- `thinfloe-upgrade`'s fresh install can copy this machine's home onto the new
  drive: `home.tar.gz` on its ESP, addressed by device node
  (`find_efi_partition(device)`), never by partlabel - the new stick carries
  the same `EFI-SYSTEM` label as the running one. It uses the save-home
  exclude list and **always** leaves out
  `~/.config/thinfloe/ssh-host-keys` and `~/.config/thinfloe/wg0.conf`, their
  4.x paths (`~/.thinfloe-ssh-host-keys`, `~/wg0.conf`) and the attic copies
  of the host keys, `wg0.conf`, the password and the exclude list under
  `~/cfg-attic/` (`IDENTITY_EXCLUDES`, outside the user-editable list). Those
  are machine identities: two machines would share one SSH host key or one
  WireGuard private key, which breaks both tunnels. `~/.dbrrg-ssh-host-keys`
  is left out too: a save on a 3.x fallback boot leaves the keys 3.x made
  there. `~/.config/thinfloe/password` travels on purpose. Like `thinfloe-save-home`,
  it refuses when this boot's restore failed
  (`/run/thinfloe/state/home-restore` is `failed`), since the live home is
  then a default one. `test/unit/test_upgrade_image.py` guards this, run via
  `make test-unit`.
- Before the fresh install asks to erase the drive, it compares the drive
  (`lsblk -bdno SIZE`) with the image's uncompressed size, read from the
  zstd frame header of `thinfloe-usb.img.zst` (`curl -r 0-17`), and stops when
  the drive is smaller: `dd` onto such a stick failed partway and left it
  unbootable. When the size cannot be learned (no range support, a stream
  compressed from a pipe) it warns and goes on.
- An upgrade of a ThinFloe stick first asks the release server for the
  size (`Content-Length`) of `vmlinuz`, `initrd.img` and `ramroot.sqsh` and
  looks up their SHA-256. A file without a size, or a pinned release without
  a checksum for one, stops it before the stick changes. The space check
  needs the three sizes plus 10 %, a `next.*` beside each add-on's
  `current.*` and the size of `home.tar.gz`; free space, a stale `tl.new/`
  and `tl.old/` count as room. When free space and a stale `tl.new/` alone
  are enough, `tl.old/` stays until the new release is complete and goes in
  the `switch` step; otherwise it is removed before the download. curl
  writes each file straight into `tl.new/` on the stick, with no copy in
  RAM, so the upgrade takes about as long as the download. Each file is
  flushed every 32 MiB, and one bar counts the flushed bytes of all three. A
  file whose length differs from its `Content-Length`, or whose SHA-256
  differs, fails as damaged. A failure or a cancel during the download
  removes `tl.new/`; `tl/` and a kept `tl.old/` are not touched. A staged
  upgrade (`DEFAULT new`, `tl.new/`) is set back to `DEFAULT current` and
  removed when the download starts, so a failed download leaves none; and
  on a stick without room for two releases `tl.old/` is gone too, so the
  stick has only `tl/` until the next upgrade completes. The steps are
  `save` (boot stick only), `download` and `switch`. A SIGTERM, SIGHUP or
  Ctrl-C (also over SSH) cancels the download; one that arrives during the
  short removal of `tl.new/` and `tl.old/` at its start takes effect right
  after it. The switch (the removal of a kept `tl.old/`, the boot label, or
  the rotation on another stick) ignores them.

- `thinfloe-upgrade drives [--all] [--source URL] [--no-size]` and `write --device DEV
  --mode fresh|upgrade --expect-id ID [--source URL] [--copy-home] [--verify]
  [--allow-internal]` are the question-free batch interface the menu calls
  with `sudo -n`; the interactive mode over SSH uses the same functions.
  `drives` prints a JSON list (`device`, `model`, `size_bytes`, `serial`,
  `transport`, `removable`, `mounted`, `is_boot`, `is_thinfloe`, `id`,
  `fits`, ...) of USB or removable drives only, unless `--all`; `write`
  refuses a drive that is not in that list (internal ones need
  `--allow-internal`), whose `id` differs from `--expect-id`, or that is
  mounted (fresh mode: always; upgrade mode: unless it is the boot stick),
  with exit 2. Progress goes to stdout as `@step <id> <text>`, `@progress
  <done> <total or ->`, `@done <id>`, `@touched` (a fresh write's first byte) and one
  `@result ok|failed <reason>`;
  exit 0 done, 1 failed, 2 refused, 130 cancelled by SIGTERM. A fresh write
  that is cancelled or fails after its first byte wipes the start of the
  stick, so it does not try to boot half-written; before the first byte the
  stick is as it was; an upgrade that is cancelled or fails leaves a
  stick that starts its current release (`tl/` whole, `DEFAULT` on a release
  that boots), though `tl.old/` may be gone; a complete `tl.new/` stays
  staged only when the `esp.lock` wait of the switch times out. The `id` is `sn-<serial>` (`nosn` without a serial),
  size and partition table, joined by `:`, so two blank sticks of one
  model without a serial get the same id; it never starts with `-`, so
  `--expect-id ID` and `--expect-id=ID` both work. A write
  holds `/run/thinfloe/upgrade.lock` for the whole job, opens a fresh
  target with `O_EXCL` (busy: exit 2) and checks the id again through that
  open; `drives` waits at most 2 s for the lock and then mounts no ESP
  (`examined: false`). A wipe closes that open before `partprobe`, which
  fails with EBUSY while it is held. The interactive mode takes the lock
  for each drive scan and then again only after the last question, for the
  write, and checks the chosen drive with the same refusals as `write`
  (changed id, mounted, boot drive for a fresh install): an SSH session
  left at a prompt blocks no menu write. An ESP that is mounted already (the boot stick's) is
  read in place: the kernel refuses a second, read-only mount of it, and
  the boot stick looked like no ThinFloe drive. Every child process runs in
  a session of its own, because the menu signals the tool's whole process
  group. `make qemu-smoke-write` writes two blank USB disks in QEMU from a
  boot server in a namespace: one write cancelled, one complete with
  `--verify`, then an upgrade of the boot disk from a stand-in release and
  a boot of the written stick.
  `make qemu-smoke-upgrade` boots the upgraded stick twice
  (`scripts/run-qemu-upgrade-smoke.sh`, with `scripts/smoke-home-report.sh`
  in the VM). Boot 1 starts from a 4.x home, checks `thinfloe: home layout
  legacy`, runs the migration and saves the home. Boot 2 checks layout `new`,
  that `generated/wifi.yaml` is installed and the old `~/wifi.yaml` is not,
  the keyboard layout in `generated/environment`, the old files in
  `~/cfg-attic/`, and that neither a second 3.x rename nor a new 3.x marker
  appears.
  `drives --no-size` sends no request and sets `fits` to null in every row.
  Each row also has `version`: `tl.new/version` when that file exists (an
  upgrade is staged), else `tl/version` (also for a `tl.new/` that a power
  loss cut short), else `/etc/thinfloe/version` for the boot stick, else
  null; a value outside `VERSION_RE` (up to 32 letters, digits, `.`, `+`
  and `-`), or one that does not start with `X.Y.Z`, is null: `notes
  --from foo` stops with a usage error, and the menu showed its usage line
  as the reason.
  `scripts/make-bootable-image.sh` copies the rootfs `version` to
  `::tl/version`, and an upgrade from a release writes the pinned tag's
  version into `tl.new/version`, which `tf_finalize_upgrade` rotates with
  the folder. An upgrade from an address entered under Advanced writes no
  file. `make qemu-smoke-write` checks that a written stick carries it.
  `notes --to X.Y.Z [--from A.B.C | --only]` fetches
  `https://raw.githubusercontent.com/oposs/thinfloe/vX.Y.Z/CHANGES.md` (at
  most 512 KiB, curl `--max-time 30`) and prints its `## A.B.C` sections
  with `from < version <= to`, every one up to the target without `--from`,
  the target's alone with `--only`. Dev versions compare as `X.Y.Z`, and
  `[Unreleased]` never counts. Exit 0 printed, 3 no release in the range, 1
  not fetched or not usable (one `thinfloe-upgrade: <reason>` line on
  stderr), 2 usage.
  `check [--source URL]` reads `<source>/version` (one line `X.Y.Z`) and the
  size of `thinfloe-usb.img.zst`, prints `latest`, `image_bytes`, `checked`,
  `source` and `error` as `key=value` lines and exits 0, or 1 when a request
  failed. Without `--source` it also writes the lines, plus `installed=` from
  `/etc/thinfloe/version`, atomically to `/run/thinfloe/upgrade/status`.
  A failed check of the default source keeps what the last one found: an
  unreadable version keeps the previous `latest=`, and an unreadable size
  keeps the previous `image_bytes=` only when `latest=` is the version that
  size was read for; `error=` says what failed.
  `test/unit/upgrade-write-args.tsv` lists the `write` calls the menu may make.
- `thinfloe-upgrade contents --device DEV` (read only, no lock) prints
  `{"device", "entries", "more", "error"}` for the erase confirmation. It
  lists the top-level names (directories end in `/`, at most 20 in all, names
  over 80 characters cut) of the automounted partitions of DEV's disk, taken
  from `/run/thinfloe/removable` and only below `/media/tfuser`. With several
  partitions each name starts with the partition's name, in the order of the
  contract file, so the first partition may use up the list. A partition that
  cannot be read is left out; `error` ("could not read the stick", exit still
  0) is set when none can be read or the listing takes longer than 3 s. The
  listing runs in a child in a session of its own. The menu asks once when an
  erase of an automounted stick opens, for the drive's device and `id`, and
  drops an answer for another `id`.
- `thinfloe-upgrade-boot-check.timer` (`OnBootSec=1s`, no random delay)
  starts `thinfloe-upgrade check` at boot; the service waits for
  `network-online.target`, so the check runs as soon as the network is up,
  while the session starts, and a new release is on the Upgrade tile before
  the user starts a client (up to 4.16.1 the timer waited 5 min).
  `thinfloe-upgrade-check.timer` runs it once a day (`OnUnitActiveSec=1d`,
  `RandomizedDelaySec=1h`), so the Upgrade tile sees a fresh
  `/run/thinfloe/upgrade/status`. The boot start is a timer and not a
  `WantedBy=multi-user.target`, because a wanted oneshot would hold
  `multi-user.target` until the network is up. The service is skipped on
  netboot (`ConditionPathIsMountPoint` on the ESP); a failed check is
  retried after 15 s, then at growing intervals up to one hour, without limit
  (`Restart=on-failure`, `RestartSec=15s`, `RestartSteps=6`,
  `RestartMaxDelaySec=1h`, `StartLimitIntervalSec=0`). The unit list is `overlay/etc/systemd/system/`, and
  `test/integration/test-session-packages.sh` asserts the enable link and the
  schedule.

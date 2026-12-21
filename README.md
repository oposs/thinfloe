# ThinFloe

[![CI](https://github.com/oposs/thinfloe/actions/workflows/ci.yml/badge.svg)](https://github.com/oposs/thinfloe/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/oposs/thinfloe)](https://github.com/oposs/thinfloe/releases/latest)

ThinFloe turns a PC into a thin client. It boots from a USB stick or over the network, runs entirely in RAM and starts a menu from which you reach your remote desktop with ThinLinc or OxuLnk. Like an ice floe it carries you for a while and is gone at power-off, except for the saved home directory.

The [ThinFloe page](https://oposs.github.io/thinfloe/) shows the boot and every Settings tab. Releases before 4.0 were called dbrrg.

![The ThinFloe menu: tiles for ThinLinc, OxuLnk, Terminal, Back up home, FloeStore, Settings, Eject, Restart and Power off; below them the status area with keyboard and mouse batteries, the time, a network traffic graph, the connection, CPU load and memory; at the bottom the log](docs/screenshot-menu.png)

## Features

- **Runs in RAM**: the system loads from a compressed image into memory. The disk inside the PC is never written, and every boot starts clean.
- **USB stick or network boot**: the same image boots from a stick or from an HTTP boot server.
- **Home directory kept**: Restart and Power off save the home to the stick or the boot server; the next boot restores it before the session starts. Settings travel with it.
- **Upgrades with a way back**: the FloeStore tile says when a release is out, shows its release notes and writes it beside the running one. The previous release stays on the stick and boots with `previous` at the boot prompt.
- **Add-ons**: ThinLinc and OxuLnk are not in the image. Tick them in FloeStore and ThinFloe fetches them from their source, keeps a copy on the stick and looks for new versions every day.
- **Settings on the screen**: WiFi and wired network, DNS, a WireGuard tunnel, time zone and NTP, monitor arrangement, keyboard layout, sound and the status area. A change applies at once.
- **Status area**: batteries of keyboards and mice, network traffic, ping times to the router and the VPN, the remote desktop's round-trip time and data rate, sensors, load and the time.
- **Sticks and cards**: USB sticks and SD cards appear under `/media/tfuser`, where the folder sharing of ThinLinc and OxuLnk reaches them. An Eject tile says when to pull them.
- **FloeDrop**: send files to iPhones nearby over AirDrop and receive them, through one folder. It needs a spare WiFi card that supports AirDrop mode.
- **Deskflow**: ThinFloe's keyboard and mouse drive the computers beside it that run the Deskflow client, with the clipboard shared.
- **Volume and brightness keys**: when switched on, they set the speakers and the monitors (over DDC/CI), with a note on the screen.
- **No password ships**: the image has no login password and no root login. SSH lets nobody in until you run `sudo thinfloe-password` on that machine.

ThinFloe is Ubuntu 26.04 with labwc as Wayland compositor. It boots with UEFI and BIOS and uses 0.7 to 1.3 GiB of RAM on USB boot; a network boot also holds the 410 MB `ramroot.sqsh` in RAM.

## Install on a USB stick

Download `thinfloe-usb.img.zst` from the [latest release](https://github.com/oposs/thinfloe/releases/latest) and write it to a stick of 4 GB or more. Run `lsblk` before and after you plug in the stick; the new disk is `/dev/sdX`.

```bash
zstd -dc thinfloe-usb.img.zst | sudo dd of=/dev/sdX bs=4M conv=fsync status=progress
```

The first boot grows the stick's partition to the size of the stick (6 GiB at most). Later upgrades come from the FloeStore tile, or over SSH with `sudo thinfloe-upgrade`.

## Network boot

A network boot needs `vmlinuz`, `initrd.img` and `ramroot.sqsh` from the release on an HTTP server, and a boot loader that passes `ramroot=` with the URL of `ramroot.sqsh`. An iPXE script:

```
#!ipxe
dhcp
kernel http://boot.example.com/thinfloe/vmlinuz initrd=initrd.img ramroot=http://boot.example.com/thinfloe/ramroot.sqsh quiet splash plymouth.use-simpledrm
initrd http://boot.example.com/thinfloe/initrd.img
boot
```

`make ipxe` builds the iPXE loaders `ipxe.pxe`, `undionly.kpxe` and `ipxe.efi`.

The home directory lives on the same server, beside `ramroot.sqsh`: the boot fetches `home.pkg?mac=<MAC>` with GET, and a save sends it back with a POST of the form field `data` to the same URL. Without that endpoint every boot starts with a fresh home, and the menu reports each save as failed. Add-ons are fetched from their source about a minute after each boot. See [docs/notes/network-boot.md](docs/notes/network-boot.md).

## The menu

The session opens a grid of tiles: ThinLinc and OxuLnk when installed, Terminal, Back up home, FloeStore, Settings, Restart and Power off, and Eject while a stick or card is plugged in. Restart and Power off save the home first; if the save fails, the menu asks whether to stay or go on.

Add a tile for one machine as a `.desktop` file in `~/.config/thinfloe/menu/`:

```ini
[Desktop Entry]
Type=Application
Name=Screenshot
Exec=grim /home/tfuser/screenshot.png
```

- `Name`, `Icon`, `Exec`: Label, icon and command of the tile. Without an `Icon` the tile shows the first letter of `Name`.
- `Terminal=true`: Run the command in a terminal window.
- `X-TF-Save-On-Exit=true`: Save the home directory when the program exits.

The program must be in the image; a tile whose program is missing is drawn grey, and `thinfloe-menu --check` run from a VT says why. A file with the name of a shipped tile (for example `10-thinlinc.desktop`) changes only that tile's `Name`, `Comment` and `Icon`.

An add-on is installed as root. The list of ticked add-ons is part of the home directory, so whoever can change the saved home of a machine can bring software onto it. Keep the boot stick, and the home archives on the boot server, to yourself.

## Boot menu

Press a key at the `boot:` prompt and type one of these:

- `current`: The installed release (default).
- `previous`: The release before the last upgrade.
- `console`: A text console, no graphical session.
- `verbose`: Boot messages on the screen.
- `debug`: A shell in the initramfs before the image is mounted.

After a boot, the initramfs log is in `/var/log/dracut-boot.log` and ThinFloe's boot state in `/var/log/thinfloe/`.

## Build

The build needs podman and make; it runs the Ubuntu build in containers.

```bash
make image        # everything; bootable files in artifacts/
make rootfs       # kernel, initrd and ramroot.sqsh in artifacts/rootfs/
make ipxe         # iPXE loaders in artifacts/rootfs/
make test         # unit and integration tests against the built image
make qemu-smoke   # boot the USB image in QEMU
make help         # every target
```

To change the image, edit `containers/ubuntu/Dockerfile` (packages) or the files under `overlay/` (copied into the root file system) and run `make image` again. To force a rebuild of the container although make sees no change, remove its stamp: `rm .ubuntu-container`.

[CLAUDE.md](CLAUDE.md) maps the source tree and lists the rules that keep the image working; [docs/notes/](docs/notes/) explains how each part works. What changed in each release is in [CHANGES.md](CHANGES.md).

## License

MIT, by [OETIKER+PARTNER AG](https://www.oetiker.ch).

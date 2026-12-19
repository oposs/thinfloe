# Makefile for ThinFloe - SquashFS + OverlayFS + ZRAM + Dracut

PROJECT_NAME := thinfloe
VERSION := 3.0.0
BUILD_ID := $(shell date -u +%Y%m%d-%H%M%S)

# A bare `make` builds the image. The .version-kind rule below comes first
# in the file and was the default goal: make built nothing and exited 0.
.DEFAULT_GOAL := all

CONTAINER_RUNTIME ?= podman

# PREBUILT=1 (see below) is for the smoke targets only; stop before any
# other check runs.
ifeq ($(PREBUILT),1)
PREBUILT_GOALS := qemu-smoke qemu-smoke-addons qemu-smoke-write qemu-smoke-upgrade qemu-smoke-netboot qemu-smoke-two-sticks qemu-smoke-grow qemu-smoke-timezone qemu-smoke-timezone-netboot qemu-smoke-automount
ifneq ($(strip $(MAKECMDGOALS)),)
ifneq ($(filter-out $(PREBUILT_GOALS),$(MAKECMDGOALS)),)
$(error PREBUILT=1 is for the smoke targets only: $(PREBUILT_GOALS))
endif
else
$(error PREBUILT=1 needs a goal: $(PREBUILT_GOALS))
endif
endif

# Parallelism cap. This machine is shared - never use more than this many
# cores for compression, container builds or QEMU.
BUILD_JOBS ?= 4
# The same cap for the threads of the Rust tests: cargo test runs one per
# core (128 here) unless told otherwise. Raise it with TEST_THREADS=n;
# exported for the test scripts that call cargo test.
TEST_THREADS ?= 4
export TEST_THREADS

# Directories
ARTIFACT_DIR := artifacts
ROOTFS_DIR := $(ARTIFACT_DIR)/rootfs
IMAGE_DIR := $(ARTIFACT_DIR)/images

# The version the rootfs carries in /etc/thinfloe/version. RELEASE holds the
# current release X.Y.Z and is set by the release pull request; a local build
# is X.Y.Z-dev+<short sha>, with .dirty when the tree differs from HEAD
# (changed or untracked files that .gitignore does not cover), so it sorts
# below the release and is offered it. `make ... TF_VERSION=X.Y.Z` builds
# the release itself. Both are checked here, before anything is built, in
# the same form export-rootfs.sh checks.
# help and clean build nothing, so they need no version: `make help` with a
# broken RELEASE, or outside git without TF_VERSION, stopped with the
# version error.
NO_VERSION_GOALS := help clean
ifeq ($(MAKECMDGOALS),)
NEEDS_VERSION := 1
else ifneq ($(filter-out $(NO_VERSION_GOALS),$(MAKECMDGOALS)),)
NEEDS_VERSION := 1
endif
# make -n and make -q only look: they must not write the stamp below.
DRY_RUN := $(findstring n,$(firstword -$(MAKEFLAGS)))$(findstring q,$(firstword -$(MAKEFLAGS)))
ifdef NEEDS_VERSION
ifneq ($(shell [ -f RELEASE ] && [ "$$(wc -l <RELEASE)" = 1 ] && grep -qxE '[0-9]+\.[0-9]+\.[0-9]+' RELEASE && echo ok),ok)
$(error RELEASE must be one line X.Y.Z, found: '$(shell cat RELEASE 2>/dev/null)')
endif
RELEASE_VERSION := $(shell cat RELEASE)
TF_VERSION ?= $(RELEASE_VERSION)-dev+$(shell git rev-parse --short HEAD 2>/dev/null)$(shell git rev-parse -q --verify HEAD >/dev/null 2>&1 && [ -z "$$(git status --porcelain 2>/dev/null)" ] || echo .dirty)
override TF_VERSION := $(TF_VERSION)
ifeq ($(TF_VERSION),$(RELEASE_VERSION))
VERSION_KIND := $(RELEASE_VERSION)
else ifeq ($(shell printf '%s\n' '$(TF_VERSION)' | grep -qxE '$(subst .,\.,$(RELEASE_VERSION))-dev\+[0-9a-f]+(\.dirty)?' && echo ok),ok)
VERSION_KIND := $(RELEASE_VERSION)-dev
else
$(error TF_VERSION $(TF_VERSION) is neither RELEASE ($(RELEASE_VERSION)) nor a dev version $(RELEASE_VERSION)-dev+<sha>[.dirty]; outside a git checkout pass TF_VERSION=$(RELEASE_VERSION))
endif
# A release is collected only from a build of RELEASE itself; this stops
# before any prerequisite is built.
ifneq ($(filter release-assets,$(MAKECMDGOALS)),)
ifneq ($(TF_VERSION),$(RELEASE_VERSION))
$(error release-assets needs TF_VERSION $(RELEASE_VERSION) (RELEASE), not $(TF_VERSION))
endif
endif
# The rootfs is exported again when the kind of version changes (a release
# or a dev build, and of which RELEASE), not for every commit: the stamp is
# rewritten only when its content differs. A dev version so names the
# commit the rootfs was last exported from.
VERSION_KIND_STAMP := $(ROOTFS_DIR)/.version-kind
# `artifacts` is a directory the build makes, or a link a developer made by
# hand to share one directory between checkouts. A link whose target is gone
# made the mkdir below fail with "File exists"; name the cause instead.
ifeq ($(shell [ -L $(ARTIFACT_DIR) ] && [ ! -e $(ARTIFACT_DIR) ] && echo dangling),dangling)
$(error $(ARTIFACT_DIR) is a link to $(shell readlink $(ARTIFACT_DIR)), which does not exist: create that directory, or remove the link to build into a directory here)
endif
ifeq ($(DRY_RUN),)
$(shell [ "$$(cat $(VERSION_KIND_STAMP) 2>/dev/null)" = "$(VERSION_KIND)" ] || { mkdir -p $(ROOTFS_DIR) && echo "$(VERSION_KIND)" >$(VERSION_KIND_STAMP); })
else ifneq ($(shell cat $(VERSION_KIND_STAMP) 2>/dev/null),$(VERSION_KIND))
# The stamp is out of date: -q reports it, -n shows the export it causes.
$(VERSION_KIND_STAMP): FORCE
endif
endif
$(VERSION_KIND_STAMP):
	mkdir -p $(ROOTFS_DIR)
	echo "$(VERSION_KIND)" >$@
.PHONY: FORCE
FORCE:

# Container images
UBUNTU_IMAGE := $(PROJECT_NAME)-ubuntu:$(VERSION)
IMAGE_BUILDER := $(PROJECT_NAME)-image-builder:$(VERSION)
IPXE_BUILDER := $(PROJECT_NAME)-ipxe:$(VERSION)

# Artifacts
KERNEL := $(ROOTFS_DIR)/vmlinuz
INITRD := $(ROOTFS_DIR)/initrd.img
SQUASHFS := $(ROOTFS_DIR)/ramroot.sqsh
USB_IMAGE := $(IMAGE_DIR)/$(PROJECT_NAME)-usb.img
USB_IMAGE_COMPRESSED := $(USB_IMAGE).zst
USB_CHECKSUM := $(USB_IMAGE_COMPRESSED).sha256
IPXE_PXE := $(ROOTFS_DIR)/ipxe.pxe
IPXE_KPXE := $(ROOTFS_DIR)/undionly.kpxe
IPXE_EFI := $(ROOTFS_DIR)/ipxe.efi

# Configuration. These shape the shipped image, so a variable of the same
# name in the environment must not change them (`:=`, not `?=`); a
# `make SQUASHFS_COMP_LEVEL=…` on the command line still does.
SQUASHFS_COMP := zstd
SQUASHFS_COMP_LEVEL := 19
EFI_PARTITION_SIZE := 3000

# QEMU settings
QEMU_MEMORY ?= 2G
QEMU_EXTRA_ARGS ?=
# Screen size of the qemu-test window, e.g. QEMU_XRES=2560 QEMU_YRES=1440.
QEMU_XRES ?= 1920
QEMU_YRES ?= 1080

.PHONY: all clean rootfs image ipxe qemu-test qemu-smoke qemu-smoke-netboot qemu-smoke-timezone qemu-smoke-timezone-netboot qemu-smoke-upgrade qemu-smoke-addons qemu-smoke-two-sticks qemu-smoke-write qemu-smoke-grow qemu-smoke-automount release-assets test-unit test-menu test-share test-integration test test-runtime help

all: image
	@echo "✓ Build complete!"

help:
	@echo "ThinFloe Build System"
	@echo ""
	@echo "Targets:"
	@echo "  all (default)     - Build complete USB image"
	@echo "  rootfs            - Build kernel, initrd, squashfs"
	@echo "  ipxe              - Build iPXE network boot loaders"
	@echo "  image             - Build bootable USB image"
	@echo "  release-assets    - Collect the GitHub release assets (TF_VERSION=X.Y.Z)"
	@echo "  qemu-test         - Test boot image in QEMU (EFI)"
	@echo "  qemu-smoke        - Headless USB-style boot smoke test"
	@echo "                      (all qemu-smoke* targets: PREBUILT=1 uses the files in artifacts/ as they are)"
	@echo "  qemu-smoke-netboot - Headless HTTP netboot smoke test"
	@echo "  qemu-smoke-timezone - Headless boot with a DHCP time zone (option 101)"
	@echo "  qemu-smoke-timezone-netboot - Same, netbooted (the initramfs lease)"
	@echo "  qemu-smoke-upgrade - Headless first boot of a staged upgrade"
	@echo "  qemu-smoke-addons - Headless boot of a stick with a ticked add-on"
	@echo "  qemu-smoke-two-sticks - Three headless boots with a second stick attached"
	@echo "  qemu-smoke-write  - Headless write of a USB stick from a boot server, then boot it"
	@echo "  qemu-smoke-grow   - Two headless boots of an 8 GB stick: the ESP grows once"
	@echo "  qemu-smoke-automount - Headless boot with a USB stick and a card reader: mount, card swap, eject"
	@echo "  test-unit         - Run offline unit tests (no rootfs needed)"
	@echo "  test-menu         - Menu crate: cargo fmt --check, clippy, cargo test (no image)"
	@echo "  test-share        - FloeDrop crate: cargo fmt --check, clippy, cargo test (no image)"
	@echo "  test-integration  - Run integration guard tests against rootfs"
	@echo "  test              - test-unit, then test-integration"
	@echo "  test-runtime      - Run runtime session tests (needs network, compositor)"
	@echo "  clean             - Remove artifacts (FORCE=1 if artifacts is a symlink)"
	@echo "  help              - Show this help"
	@echo ""
	@echo "Variables:"
	@echo "  SQUASHFS_COMP=zstd         - Compression algorithm"
	@echo "  SQUASHFS_COMP_LEVEL=19     - Compression level"
	@echo "  EFI_PARTITION_SIZE=3000    - EFI partition size (MB)"
	@echo "  QEMU_MEMORY=2G             - QEMU RAM allocation"
	@echo "  QCOW2_TEST_SIZE=4G         - Size for qemu-test"
	@echo "  QEMU_EXTRA_ARGS=\"\"          - Additional QEMU arguments"

$(ARTIFACT_DIR) $(ROOTFS_DIR) $(IMAGE_DIR):
	mkdir -p $@

# Find all overlay files (excluding editor backups). A deleted file takes its
# own name off OVERLAY_FILES, so by mtime alone make saw nothing changed and
# the image kept the deleted file (test-container-inputs.sh). The names of
# the files and directories are therefore part of the stamp's input hash
# (UBUNTU_INPUTS_HASH below). __pycache__ is pruned: bytecode a tool run
# leaves there is not an input.
OVERLAY_FILES := $(shell find overlay -name __pycache__ -prune -o -type f ! -name '*~' -print 2>/dev/null)
OVERLAY_DIRS := $(shell find overlay -name __pycache__ -prune -o -type d -print 2>/dev/null)

# labwc is rebuilt from source inside the ubuntu container, patched with
# every file here (see containers/ubuntu/Dockerfile's labwc-build stage).
# They must be a build input like OVERLAY_FILES: without this, editing or
# adding a patch doesn't invalidate .ubuntu-container, so 'make rootfs'
# reports "Nothing to be done" and ships a stale image that still passes
# the test suite - false-confidence green, not a real pass.
#
# PATCH_FILES is a wildcard, expanded once at parse time: deleting a patch
# removes its own name from this list along with it, so the deleted file's
# prerequisite vanishes too and make sees nothing that changed. The input
# hash of the stamp, which covers the file names, closes that hole.
BRAND_FILES := $(wildcard brand/*)
PATCH_FILES := $(wildcard containers/ubuntu/patches/*.patch)

# thinfloe-menu is built from source in the ubuntu container's menu-build stage.
# Like PATCH_FILES, its sources must be prerequisites of .ubuntu-container:
# OVERLAY_FILES only finds files under overlay/, and the crate cannot live
# there because overlay/ is copied into the shipped rootfs. Without this,
# editing main.rs leaves the stamp valid, 'make rootfs' reports nothing to
# do, and 'make test' validates a stale binary while printing green. A
# deleted file changes the stamp's input hash.
MENU_FILES := $(shell find src/thinfloe-menu -path src/thinfloe-menu/target -prune -o -type f ! -name '*~' -print 2>/dev/null)
MENU_DIRS := $(shell find src/thinfloe-menu -path src/thinfloe-menu/target -prune -o -type d -print 2>/dev/null)
# thinfloe-share (FloeDrop) is built in the same stage, so it is an input too.
SHARE_FILES := $(shell find src/thinfloe-share -path src/thinfloe-share/target -prune -o -type f ! -name '*~' -print 2>/dev/null)
SHARE_DIRS := $(shell find src/thinfloe-share -path src/thinfloe-share/target -prune -o -type d -print 2>/dev/null)

# The slim step is copied into the ubuntu container and run as its last RUN.
# Like PATCH_FILES, its files are prerequisites of .ubuntu-container and a
# deleted file changes the input hash. Editor backups and bytecode are no
# input (.dockerignore keeps them out of the build context too).
SLIM_FILES := $(filter-out %~ %/__pycache__,$(wildcard containers/ubuntu/slim/*))

# Each container stamp holds the ID of the image its build produced, and is
# removed at parse time unless the tag still names exactly that image.
#
# The stamp is per checkout, but the tag is not: every checkout of this repo
# builds thinfloe-ubuntu:$(VERSION). The old check only asked whether the tag
# existed, so after another checkout built and re-tagged the image, this
# checkout's stamp still said "up to date" and `make test` ran its guards
# against the other checkout's image and reported green. A stamp from before
# this check is empty and so is dropped once. Build with a distinct VERSION
# per checkout, or two checkouts will keep rebuilding over each other.
#
# .ubuntu-container also holds, on its second line, a hash of the names,
# modes and contents of its input files and of the names and modes of their
# directories, and is dropped when they differ. The directories are no
# prerequisites: their mtime changes when a tool creates something in them
# that is no input, and cargo's src/thinfloe-menu/target/ from a test made
# every make image after make test-integration build and export again.
# By mtime alone, `touch .ubuntu-container` after an edit made the stamp
# newer than the edited file, and make exported the old image as if it
# were built from it. To force a rebuild, remove the stamp
# (`rm .ubuntu-container`); never touch it. A mode change (chmod) does not
# change an mtime either, and is caught the same way.
image_id = $(CONTAINER_RUNTIME) image inspect --format '{{.Id}}' $(1)
drop_stale_stamp = $(shell id=$$($(call image_id,$(1)) 2>/dev/null); [ -n "$$id" ] && [ "$$id" = "$$(sed -n 1p $(2) 2>/dev/null)" ] || rm -f $(2))
# PREBUILT=1 is for the CI smoke jobs (guard: test/integration/test-make-targets.sh):
# they download artifacts/rootfs/{vmlinuz,initrd.img,ramroot.sqsh} and
# artifacts/images/thinfloe-usb.img.zst{,.sha256} and have no container image
# or stamp. The container stamps and the build rules for those files are
# left out; the raw image comes from the .zst, and a missing file is a
# "No rule to make target" error.
ifneq ($(PREBUILT),1)
UBUNTU_INPUTS := $(sort containers/ubuntu/Dockerfile $(BRAND_FILES) $(OVERLAY_FILES) $(PATCH_FILES) $(SLIM_FILES) $(MENU_FILES) $(SHARE_FILES))
UBUNTU_INPUT_DIRS := $(sort $(wildcard brand) containers/ubuntu/patches containers/ubuntu/slim $(OVERLAY_DIRS) $(MENU_DIRS) $(SHARE_DIRS))
UBUNTU_INPUTS_HASH := $(shell { stat -c '%a %n' $(UBUNTU_INPUTS) $(UBUNTU_INPUT_DIRS); sha256sum $(UBUNTU_INPUTS); } 2>&1 | sha256sum | cut -d' ' -f1)
$(shell [ "$$(sed -n 2p .ubuntu-container 2>/dev/null)" = "$(UBUNTU_INPUTS_HASH)" ] || rm -f .ubuntu-container)
$(call drop_stale_stamp,$(UBUNTU_IMAGE),.ubuntu-container)
$(call drop_stale_stamp,$(IMAGE_BUILDER),.image-builder-container)
$(call drop_stale_stamp,$(IPXE_BUILDER),.ipxe-container)
endif

# BUILD_CACHE: the directory where podman keeps the cargo target directories
# of the menu-build stage (its RUN --mount=type=cache lines), passed to the
# container build as TMPDIR. Empty: podman's default, $TMPDIR or /var/tmp.
# CI restores it from the cache of main (docs/release-ci.md).
BUILD_CACHE ?=
.ubuntu-container: containers/ubuntu/Dockerfile $(BRAND_FILES) $(OVERLAY_FILES) $(PATCH_FILES) $(SLIM_FILES) $(MENU_FILES) $(SHARE_FILES) | $(ROOTFS_DIR)
	@echo "Building Ubuntu container..."
	$(if $(BUILD_CACHE),mkdir -p '$(BUILD_CACHE)' && TMPDIR='$(BUILD_CACHE)') $(CONTAINER_RUNTIME) build --pull --progress=plain --cpu-period=100000 --cpu-quota=$$(($(BUILD_JOBS)*100000)) \
		--build-arg VERSION=$(VERSION) \
		-t $(UBUNTU_IMAGE) \
		-f containers/ubuntu/Dockerfile \
		.
	{ $(call image_id,$(UBUNTU_IMAGE)) && echo $(UBUNTU_INPUTS_HASH); } >$@

# `artifacts` is a symlink in git: every checkout on the development host
# writes one directory. By mtime alone, a rootfs another checkout exported
# was newer than this checkout's stamp and so "up to date", and `make test`
# checked the other checkout's rootfs and passed. Each export therefore
# records a key of what it was made from (the container stamp, the scripts
# and settings it ran with) next to its files, and a key that differs from
# this checkout's makes them stale. The rules are grouped (&:), so a stale
# key runs the export once, not once per file. A key is removed before its
# export and written after it, so a failed export is never current.
# Test: test-artifact-source.sh.
artifact_key = { $(1); } 2>/dev/null | sha256sum | cut -d' ' -f1
stale_key = $(if $(filter x$(shell $(call artifact_key,$(1))),x$(shell cat $(2) 2>/dev/null)),,FORCE)
ROOTFS_KEY_FILE := $(ROOTFS_DIR)/.exported-from
ROOTFS_KEY = cat .ubuntu-container scripts/export-rootfs.sh scripts/lib/common.sh; echo '$(SQUASHFS_COMP) $(SQUASHFS_COMP_LEVEL)'
IPXE_KEY_FILE := $(ROOTFS_DIR)/.ipxe-from
IPXE_KEY = cat .ipxe-container
USB_KEY_FILE := $(IMAGE_DIR)/.built-from
USB_KEY = cat $(ROOTFS_KEY_FILE) .image-builder-container configs/syslinux.cfg scripts/make-bootable-image.sh scripts/lib/common.sh; echo '$(EFI_PARTITION_SIZE) $(PROJECT_NAME)'

ifneq ($(PREBUILT),1)
$(KERNEL) $(INITRD) $(SQUASHFS) &: .ubuntu-container $(VERSION_KIND_STAMP) scripts/export-rootfs.sh scripts/lib/common.sh $(call stale_key,$(ROOTFS_KEY),$(ROOTFS_KEY_FILE)) | $(ROOTFS_DIR)
	@echo "Exporting rootfs artifacts..."
	rm -f $(ROOTFS_KEY_FILE)
	$(CONTAINER_RUNTIME) run --rm --log-driver=none \
		-v $(CURDIR)/scripts:/scripts:ro \
		-v $(CURDIR)/artifacts:/artifacts \
		-e SQUASHFS_COMP=$(SQUASHFS_COMP) \
		-e SQUASHFS_COMP_LEVEL=$(SQUASHFS_COMP_LEVEL) \
		-e 'TF_VERSION=$(TF_VERSION)' \
		-e BUILD_ID=$(BUILD_ID) \
		-e BUILD_JOBS=$(BUILD_JOBS) \
		$(UBUNTU_IMAGE) \
		/scripts/export-rootfs.sh
	$(call artifact_key,$(ROOTFS_KEY)) >$(ROOTFS_KEY_FILE)
endif

rootfs: $(KERNEL) $(INITRD) $(SQUASHFS)

# iPXE build
.ipxe-container: containers/ipxe/Dockerfile | $(ROOTFS_DIR)
	@echo "Building iPXE container..."
	$(CONTAINER_RUNTIME) build --pull --progress=plain --cpu-period=100000 --cpu-quota=$$(($(BUILD_JOBS)*100000)) \
		-t $(IPXE_BUILDER) \
		-f containers/ipxe/Dockerfile \
		containers/ipxe
	$(call image_id,$(IPXE_BUILDER)) >$@

$(IPXE_PXE) $(IPXE_KPXE) $(IPXE_EFI) &: .ipxe-container $(call stale_key,$(IPXE_KEY),$(IPXE_KEY_FILE)) | $(ROOTFS_DIR)
	@echo "Exporting iPXE boot loaders..."
	rm -f $(IPXE_KEY_FILE)
	$(CONTAINER_RUNTIME) run --rm --log-driver=none \
		-v $(CURDIR)/artifacts/rootfs:/artifacts \
		$(IPXE_BUILDER)
	$(call artifact_key,$(IPXE_KEY)) >$(IPXE_KEY_FILE)

ipxe: $(IPXE_PXE) $(IPXE_KPXE) $(IPXE_EFI)
	@echo "✓ iPXE boot loaders built"

.image-builder-container: containers/image-builder/Dockerfile | $(IMAGE_DIR)
	@echo "Building image builder container..."
	$(CONTAINER_RUNTIME) build --pull --progress=plain --cpu-period=100000 --cpu-quota=$$(($(BUILD_JOBS)*100000)) \
		-t $(IMAGE_BUILDER) \
		-f containers/image-builder/Dockerfile \
		containers/image-builder
	$(call image_id,$(IMAGE_BUILDER)) >$@

# The files the image is built from, not the phony `rootfs`: through that,
# every target needing the image (qemu-smoke, qemu-test) built it again with
# new random GPT GUIDs, and the .zst from `make image` no longer matched it.
ifeq ($(PREBUILT),1)
$(USB_IMAGE): $(USB_IMAGE_COMPRESSED)
	zstd -d -f $< -o $@
else
$(USB_IMAGE): $(KERNEL) $(INITRD) $(SQUASHFS) configs/syslinux.cfg \
		scripts/make-bootable-image.sh scripts/lib/common.sh \
		.image-builder-container $(call stale_key,$(USB_KEY),$(USB_KEY_FILE)) | $(IMAGE_DIR)
	@echo "Creating bootable USB image..."
	rm -f $(USB_KEY_FILE)
	$(CONTAINER_RUNTIME) run --rm --log-driver=none \
		-v $(CURDIR)/scripts:/scripts:ro \
		-v $(CURDIR)/artifacts:/artifacts \
		-v $(CURDIR)/configs:/configs:ro \
		-e EFI_PARTITION_SIZE=$(EFI_PARTITION_SIZE) \
		-e BUILD_ID=$(BUILD_ID) \
		-e PROJECT_NAME=$(PROJECT_NAME) \
		$(IMAGE_BUILDER) \
		/scripts/make-bootable-image.sh
	$(call artifact_key,$(USB_KEY)) >$(USB_KEY_FILE)

$(USB_IMAGE_COMPRESSED): $(USB_IMAGE)
	@echo "Compressing USB image..."
	zstd -f -3 -T$(BUILD_JOBS) $(USB_IMAGE) -o $(USB_IMAGE_COMPRESSED)
	@echo "✓ Compressed: $$(du -h $(USB_IMAGE_COMPRESSED) | cut -f1) (was $$(du -h $(USB_IMAGE) | cut -f1))"

$(USB_CHECKSUM): $(USB_IMAGE_COMPRESSED)
# Record the bare filename, not the path: the checksum is published next
# to the image on the web server, so 'sha256sum -c' must work in whatever
# directory someone downloads the pair into. Naming
# artifacts/images/... made it look for a nested tree that only exists
# in this repo.
	@cd $(IMAGE_DIR) && sha256sum $(notdir $(USB_IMAGE_COMPRESSED)) > $(notdir $(USB_CHECKSUM))
	@echo "✓ Checksum created"
endif

image: $(USB_IMAGE_COMPRESSED) $(USB_CHECKSUM)
	@echo ""
	@echo "To write to USB: zstd -d < $(USB_IMAGE_COMPRESSED) | dd of=/dev/sdX bs=1M status=progress conv=fsync"

# The six assets of a GitHub release, hard-linked into $(ARTIFACT_DIR)/release.
# Needs a build of RELEASE: make release-assets TF_VERSION=X.Y.Z
release-assets: $(KERNEL) $(INITRD) $(SQUASHFS) $(USB_IMAGE_COMPRESSED)
	rm -rf $(ARTIFACT_DIR)/release
	scripts/release-assets.sh $(ARTIFACT_DIR) $(ARTIFACT_DIR)/release $(TF_VERSION)

# Test upgrade with qcow2 drives
QCOW2_BOOT_IMAGE := $(IMAGE_DIR)/$(PROJECT_NAME)-boot.qcow2
QCOW2_TARGET_IMAGE := $(IMAGE_DIR)/$(PROJECT_NAME)-target.qcow2
QCOW2_EMPTY_IMAGE := $(IMAGE_DIR)/$(PROJECT_NAME)-empty.qcow2
QCOW2_TEST_SIZE ?= 4G

# Always rebuild qcow2 from current USB image (force recreate)
.PHONY: $(QCOW2_BOOT_IMAGE) $(QCOW2_TARGET_IMAGE) $(QCOW2_EMPTY_IMAGE)

$(QCOW2_BOOT_IMAGE): $(USB_IMAGE)
	@echo "Creating boot drive ($(QCOW2_TEST_SIZE) sparse qcow2)..."
	rm -f $(QCOW2_BOOT_IMAGE)
	qemu-img convert -f raw -O qcow2 $(USB_IMAGE) $(QCOW2_BOOT_IMAGE)
	qemu-img resize $(QCOW2_BOOT_IMAGE) $(QCOW2_TEST_SIZE)

$(QCOW2_TARGET_IMAGE): $(USB_IMAGE)
	@echo "Creating target drive ($(QCOW2_TEST_SIZE) sparse qcow2)..."
	rm -f $(QCOW2_TARGET_IMAGE)
	qemu-img convert -f raw -O qcow2 $(USB_IMAGE) $(QCOW2_TARGET_IMAGE)
	qemu-img resize $(QCOW2_TARGET_IMAGE) $(QCOW2_TEST_SIZE)

$(QCOW2_EMPTY_IMAGE):
	@echo "Creating empty drive ($(QCOW2_TEST_SIZE) sparse qcow2)..."
	rm -f $(QCOW2_EMPTY_IMAGE)
	qemu-img create -f qcow2 $(QCOW2_EMPTY_IMAGE) $(QCOW2_TEST_SIZE)

qemu-test: $(QCOW2_BOOT_IMAGE) $(QCOW2_TARGET_IMAGE) $(QCOW2_EMPTY_IMAGE)
	@echo "Starting QEMU with 3 drives for upgrade testing..."
	@echo "  Boot drive:   $(QCOW2_BOOT_IMAGE) (vda) - current ThinFloe"
	@echo "  Target drive: $(QCOW2_TARGET_IMAGE) (vdb) - ThinFloe for A/B test"
	@echo "  Empty drive:  $(QCOW2_EMPTY_IMAGE) (vdc) - fresh install test"
	@echo ""
	@echo "Run 'thinfloe-upgrade' to test upgrade workflow"
	@echo "Press Ctrl+A then X to exit QEMU"
	@echo ""
	qemu-system-x86_64 \
   	        -machine type=q35,accel=kvm \
   	        -cpu host,migratable=off \
   	        -object rng-random,filename=/dev/urandom,id=rng0 \
   	        -device virtio-rng-pci,rng=rng0 \
		-m $(QEMU_MEMORY) \
		-bios /usr/share/ovmf/OVMF.fd \
		-boot c \
		-display gtk \
		-device virtio-vga,xres=$(QEMU_XRES),yres=$(QEMU_YRES) \
		-net nic,model=virtio \
		-net user \
		-enable-kvm \
		-drive file=$(QCOW2_BOOT_IMAGE),format=qcow2,if=virtio \
		-drive file=$(QCOW2_TARGET_IMAGE),format=qcow2,if=virtio \
		-drive file=$(QCOW2_EMPTY_IMAGE),format=qcow2,if=virtio \
		-serial mon:stdio \
		$(QEMU_EXTRA_ARGS)

# Headless boot smoke test. QEMU boots the kernel and initramfs directly with
# -kernel/-initrd rather than going through syslinux. That is deliberate:
# driving the bootloader menu over a serial line is racy, and booting
# directly is deterministic while still exercising everything that matters -
# the kernel, the initramfs, the ThinFloe dracut module, the squashfs mount, the
# overlay setup and systemd startup. Syslinux itself is covered by the
# interactive qemu-test target.
#
# scripts/run-qemu-smoke.sh stops the VM QEMU_SMOKE_GRACE seconds after the
# boot reaches multi-user.target; a boot that never does runs into
# QEMU_SMOKE_TIMEOUT and is failed by check-boot-smoke.sh.
QEMU_SMOKE_LOG := $(IMAGE_DIR)/qemu-smoke.log
QEMU_SMOKE_TIMEOUT ?= 300
QEMU_SMOKE_GRACE ?= 15
# serial-getty@ttyS0 is masked because agetty's terminal reset, written to the
# same serial line, has landed inside systemd's "Reached target
# multi-user.target" line and failed a good boot. Nothing in the smoke test
# logs in on the serial console.
QEMU_SMOKE_APPEND := console=ttyS0,115200 systemd.unit=multi-user.target \
	systemd.log_target=console systemd.mask=serial-getty@ttyS0.service

qemu-smoke: $(QCOW2_BOOT_IMAGE) $(KERNEL) $(INITRD)
	@echo "Running headless boot smoke test..."
	scripts/run-qemu-smoke.sh $(QEMU_SMOKE_LOG) $(QEMU_SMOKE_TIMEOUT) $(QEMU_SMOKE_GRACE) -- \
		qemu-system-x86_64 \
		-machine type=q35,accel=kvm \
		-cpu host,migratable=off \
		-smp $(BUILD_JOBS) \
		-m $(QEMU_MEMORY) \
		-display none \
		-no-reboot \
		-object rng-random,filename=/dev/urandom,id=rng0 \
		-device virtio-rng-pci,rng=rng0 \
		-net nic,model=virtio -net user \
		-drive file=$(QCOW2_BOOT_IMAGE),format=qcow2,if=virtio \
		-kernel $(KERNEL) \
		-initrd $(INITRD) \
		-append "ramroot=tl/ramroot.sqsh $(QEMU_SMOKE_APPEND)"
	@scripts/check-boot-smoke.sh $(QEMU_SMOKE_LOG)

# Headless netboot smoke test: the rootfs artifacts are served over HTTP from
# the host and booted with no disk, as a PXE client would boot them. Besides
# the clean-boot checks it requires the MAC-based hostname, a home.pkg
# request under the boot MAC, and a ramroot URL whose host name only the
# DHCP-supplied DNS server knows. It runs in an unprivileged user and network
# namespace; see scripts/run-qemu-netboot-smoke.sh.
QEMU_NETBOOT_LOG := $(IMAGE_DIR)/qemu-netboot-smoke.log

qemu-smoke-netboot: $(KERNEL) $(INITRD) $(SQUASHFS) | $(IMAGE_DIR)
	@echo "Running headless netboot smoke test..."
	scripts/run-qemu-netboot-smoke.sh $(ROOTFS_DIR) $(QEMU_NETBOOT_LOG) \
		$(QEMU_SMOKE_TIMEOUT) $(QEMU_SMOKE_GRACE) \
		-machine type=q35,accel=kvm \
		-cpu host,migratable=off \
		-smp $(BUILD_JOBS) \
		-m 3G \
		-display none \
		-no-reboot \
		-object rng-random,filename=/dev/urandom,id=rng0 \
		-device virtio-rng-pci,rng=rng0

# Headless boot on a tap device whose DHCP server (dnsmasq, unprivileged, in a
# user and network namespace) sends time zone Europe/Zurich as option 101.
# Requires the line "thinfloe: time zone Europe/Zurich from DHCP" on the
# console. See scripts/run-qemu-timezone-smoke.sh.
QEMU_TIMEZONE_LOG := $(IMAGE_DIR)/qemu-timezone-smoke.log

qemu-smoke-timezone: $(QCOW2_BOOT_IMAGE) $(KERNEL) $(INITRD)
	@echo "Running headless time zone smoke test..."
	scripts/run-qemu-timezone-smoke.sh $(QEMU_TIMEZONE_LOG) \
		$(QEMU_SMOKE_TIMEOUT) $(QEMU_SMOKE_GRACE) \
		-machine type=q35,accel=kvm \
		-cpu host,migratable=off \
		-smp $(BUILD_JOBS) \
		-m $(QEMU_MEMORY) \
		-display none \
		-no-reboot \
		-object rng-random,filename=/dev/urandom,id=rng0 \
		-device virtio-rng-pci,rng=rng0 \
		-drive file=$(QCOW2_BOOT_IMAGE),format=qcow2,if=virtio \
		-kernel $(KERNEL) \
		-initrd $(INITRD) \
		-append "ramroot=tl/ramroot.sqsh $(QEMU_SMOKE_APPEND)"

# The same over a netboot: the initramfs's networkd gets the lease, so its
# drop-in (90thinfloe/module-setup.sh) has to ask for option 101.
QEMU_TIMEZONE_NETBOOT_LOG := $(IMAGE_DIR)/qemu-timezone-netboot-smoke.log

qemu-smoke-timezone-netboot: $(KERNEL) $(INITRD) $(SQUASHFS) | $(IMAGE_DIR)
	@echo "Running headless netboot time zone smoke test..."
	TF_TZ_NETBOOT_DIR=$(ROOTFS_DIR) scripts/run-qemu-timezone-smoke.sh \
		$(QEMU_TIMEZONE_NETBOOT_LOG) $(QEMU_SMOKE_TIMEOUT) $(QEMU_SMOKE_GRACE) \
		-machine type=q35,accel=kvm \
		-cpu host,migratable=off \
		-smp $(BUILD_JOBS) \
		-m 3G \
		-display none \
		-no-reboot \
		-object rng-random,filename=/dev/urandom,id=rng0 \
		-device virtio-rng-pci,rng=rng0

# Headless first boot of a staged upgrade: tl.new/ on the stick and
# syslinux.cfg on DEFAULT new, as thinfloe-upgrade leaves them, booted through
# OVMF and syslinux. Requires the initramfs to rotate tl.new into tl/ and set
# DEFAULT current again. See scripts/run-qemu-upgrade-smoke.sh.
QEMU_UPGRADE_LOG := $(IMAGE_DIR)/qemu-upgrade-smoke.log
QEMU_UPGRADE_IMAGE := $(IMAGE_DIR)/$(PROJECT_NAME)-upgrade-smoke.img

qemu-smoke-upgrade: $(USB_IMAGE)
	@echo "Running headless upgrade boot smoke test..."
	BUILD_JOBS=$(BUILD_JOBS) QEMU_MEMORY=$(QEMU_MEMORY) \
		scripts/run-qemu-upgrade-smoke.sh $(USB_IMAGE) $(QEMU_UPGRADE_IMAGE) \
		$(QEMU_UPGRADE_LOG) $(QEMU_SMOKE_TIMEOUT) $(QEMU_SMOKE_GRACE) \
		"$(QEMU_SMOKE_APPEND)"

# Headless boot of a stick that carries a ticked add-on (a tiny .deb in
# addons/90-smoke/ on the ESP). Requires thinfloe-addons.service to install it
# before getty@tty1.service starts, with no network. See
# scripts/run-qemu-addons-smoke.sh.
QEMU_ADDONS_LOG := $(IMAGE_DIR)/qemu-addons-smoke.log
QEMU_ADDONS_IMAGE := $(IMAGE_DIR)/$(PROJECT_NAME)-addons-smoke.img

qemu-smoke-addons: $(USB_IMAGE) $(KERNEL) $(INITRD)
	@echo "Running headless add-ons boot smoke test..."
	BUILD_JOBS=$(BUILD_JOBS) QEMU_MEMORY=$(QEMU_MEMORY) \
		scripts/run-qemu-addons-smoke.sh $(USB_IMAGE) $(QEMU_ADDONS_IMAGE) \
		$(KERNEL) $(INITRD) $(QEMU_ADDONS_LOG) $(QEMU_SMOKE_TIMEOUT) \
		$(QEMU_SMOKE_GRACE) "$(QEMU_SMOKE_APPEND)"

# Three headless boots through OVMF from a fresh stick while a second stick,
# one that already carries a stick id, is attached. Requires every boot to
# mount the ESP of the stick it booted from (not the other one, which the
# partlabel link could name) and that stick to keep the id its first boot
# gave it. See scripts/run-qemu-two-sticks-smoke.sh.
QEMU_TWO_STICKS_LOG := $(IMAGE_DIR)/qemu-two-sticks-smoke.log
QEMU_TWO_STICKS_PREFIX := $(IMAGE_DIR)/$(PROJECT_NAME)-two-sticks

qemu-smoke-two-sticks: $(USB_IMAGE)
	@echo "Running headless two-sticks boot smoke test..."
	BUILD_JOBS=$(BUILD_JOBS) QEMU_MEMORY=$(QEMU_MEMORY) \
		scripts/run-qemu-two-sticks-smoke.sh $(USB_IMAGE) $(QEMU_TWO_STICKS_PREFIX) \
		$(QEMU_TWO_STICKS_LOG) $(QEMU_SMOKE_TIMEOUT) $(QEMU_SMOKE_GRACE) \
		"$(QEMU_SMOKE_APPEND)"

# One boot with two blank USB disks attached: thinfloe-upgrade drives lists
# them, a fresh write to one is cancelled (exit 130, stick wiped), a fresh
# write with --verify to the other from a boot server in a namespace succeeds,
# and a second boot from the written stick alone must pass. Needs the .zst and
# its checksum from `make image`. QEMU_WRITE_TIMEOUT is longer than
# QEMU_SMOKE_TIMEOUT: the guest writes and reads back a whole image. See
# scripts/run-qemu-write-smoke.sh.
QEMU_WRITE_LOG := $(IMAGE_DIR)/qemu-write-smoke.log
QEMU_WRITE_PREFIX := $(IMAGE_DIR)/$(PROJECT_NAME)-write
QEMU_WRITE_TIMEOUT ?= 1200

qemu-smoke-write: $(USB_IMAGE) $(USB_CHECKSUM) $(KERNEL) $(INITRD)
	@echo "Running headless write smoke test..."
	@mkdir -p '$(TEST_TMPDIR)'
	$(TEST_ENV) BUILD_JOBS=$(BUILD_JOBS) QEMU_MEMORY=$(QEMU_MEMORY) \
		scripts/run-qemu-write-smoke.sh $(USB_IMAGE) $(USB_IMAGE_COMPRESSED) \
		$(USB_CHECKSUM) $(KERNEL) $(INITRD) $(QEMU_WRITE_PREFIX) \
		$(QEMU_WRITE_LOG) $(QEMU_WRITE_TIMEOUT) $(QEMU_SMOKE_GRACE) \
		"$(QEMU_SMOKE_APPEND)"

# Two headless boots through OVMF of the image extended to 8 GiB. Requires
# the first boot to grow the ESP to 6 GiB with its files intact and the
# hybrid MBR kept, and the second to leave it alone and reboot with no
# failed unmount and a clean FAT. See
# scripts/run-qemu-grow-smoke.sh.
QEMU_GROW_LOG := $(IMAGE_DIR)/qemu-grow-smoke.log
QEMU_GROW_PREFIX := $(IMAGE_DIR)/$(PROJECT_NAME)-grow

qemu-smoke-grow: $(USB_IMAGE)
	@echo "Running headless ESP grow smoke test..."
	BUILD_JOBS=$(BUILD_JOBS) QEMU_MEMORY=$(QEMU_MEMORY) \
		scripts/run-qemu-grow-smoke.sh $(USB_IMAGE) $(QEMU_GROW_PREFIX) \
		$(QEMU_GROW_LOG) $(QEMU_SMOKE_TIMEOUT) $(QEMU_SMOKE_GRACE) \
		"$(QEMU_SMOKE_APPEND)"

# One headless boot with a USB stick and a two-slot USB card reader attached.
# Requires the stick and the card to be mounted under /media/tfuser, a card
# swapped through the QEMU monitor to be followed, and eject to unmount both,
# powering off the stick but not the reader. See
# scripts/run-qemu-automount-smoke.sh.
QEMU_AUTOMOUNT_LOG := $(IMAGE_DIR)/qemu-automount-smoke.log

qemu-smoke-automount: $(USB_IMAGE) $(KERNEL) $(INITRD)
	@echo "Running headless automount smoke test..."
	@mkdir -p '$(TEST_TMPDIR)'
	$(TEST_ENV) BUILD_JOBS=$(BUILD_JOBS) QEMU_MEMORY=$(QEMU_MEMORY) \
		scripts/run-qemu-automount-smoke.sh $(USB_IMAGE) $(KERNEL) $(INITRD) \
		$(QEMU_AUTOMOUNT_LOG) $(QEMU_SMOKE_TIMEOUT) $(QEMU_SMOKE_GRACE) \
		"$(QEMU_SMOKE_APPEND)"

# Host-side tests. No image, no container, no network: the fast feedback
# loop for the scripts in overlay/usr/bin and for thinfloe-menu's rules.
# Deliberately not dependent on 'rootfs'.
#
# MEMCAP bounds the cargo tests: the tile-file and icon tests feed
# deliberately oversized input, and a broken bound must fail the test rather
# than take the machine's memory. Set MEMCAP= where systemd-run is missing.
MENU_DIR := src/thinfloe-menu
SHARE_DIR := src/thinfloe-share
MEMCAP ?= systemd-run --user --scope -q -p MemoryMax=2G --

# The tests' work dirs (mktemp -d, Python's tempfile, Rust's temp_dir) go
# under TMPDIR. A TMPDIR the caller set wins (CI sets one); otherwise it is
# .tmp/ in the checkout (git-ignored), so no test writes to /tmp. The recipes
# pass it to the test scripts only, not to the image builds.
TEST_TMPDIR := $(or $(TMPDIR),$(CURDIR)/.tmp)
TEST_ENV := TMPDIR='$(TEST_TMPDIR)'
MENU_CARGO_TEST = cd $(MENU_DIR) && $(TEST_ENV) CARGO_BUILD_JOBS=$(BUILD_JOBS) $(MEMCAP) cargo test --locked -j $(BUILD_JOBS) -- --test-threads=$(TEST_THREADS)
SHARE_CARGO_TEST = cd $(SHARE_DIR) && $(TEST_ENV) CARGO_BUILD_JOBS=$(BUILD_JOBS) $(MEMCAP) cargo test --locked -j $(BUILD_JOBS) -- --test-threads=$(TEST_THREADS)

test-unit:
	@mkdir -p '$(TEST_TMPDIR)'
	@$(TEST_ENV) python3 scripts/run-unit-tests.py -j $(TEST_THREADS) test/unit
	$(MENU_CARGO_TEST)
	$(SHARE_CARGO_TEST)

# The menu crate alone: format, lints, tests. No image, no Python.
test-menu:
	@mkdir -p '$(TEST_TMPDIR)'
	cd $(MENU_DIR) && cargo fmt --check
	cd $(MENU_DIR) && CARGO_BUILD_JOBS=$(BUILD_JOBS) $(MEMCAP) cargo clippy --locked --all-targets -j $(BUILD_JOBS) -- -D warnings
	$(MENU_CARGO_TEST)

# The FloeDrop crate alone: format, lints, tests. No image, no Python.
test-share:
	@mkdir -p '$(TEST_TMPDIR)'
	cd $(SHARE_DIR) && cargo fmt --check
	cd $(SHARE_DIR) && CARGO_BUILD_JOBS=$(BUILD_JOBS) $(MEMCAP) cargo clippy --locked --all-targets -j $(BUILD_JOBS) -- -D warnings
	$(SHARE_CARGO_TEST)

test: test-unit test-integration

test-integration: rootfs
	@mkdir -p '$(TEST_TMPDIR)'
	@$(TEST_ENV) test/integration/test-firmware.sh
	@$(TEST_ENV) test/integration/test-wifi-stack.sh
	@$(TEST_ENV) test/integration/test-automount-image.sh
	@$(TEST_ENV) TF_UBUNTU_IMAGE=$(UBUNTU_IMAGE) TF_VERSION='$(TF_VERSION)' test/integration/test-session-packages.sh
	@$(TEST_ENV) test/integration/test-squashfs-format.sh
	@$(TEST_ENV) test/integration/test-image-slim.sh
	@$(TEST_ENV) test/integration/test-slim-last-run.sh
	@$(TEST_ENV) test/integration/test-dockerfile-builds.sh
	@$(TEST_ENV) test/integration/test-initramfs-drivers.sh
	@$(TEST_ENV) test/integration/test-image-size.sh
	@$(TEST_ENV) test/integration/test-floedrop-image.sh
	@$(TEST_ENV) TF_UBUNTU_IMAGE=$(UBUNTU_IMAGE) test/integration/test-probe-image.sh
	@$(TEST_ENV) test/integration/test-source-key.sh
	@$(TEST_ENV) test/integration/test-labwc-config-merge.sh
	@$(TEST_ENV) test/integration/test-labwc-scale.sh
	@$(TEST_ENV) test/integration/test-initramfs-home.sh
	@$(TEST_ENV) test/integration/test-esp-choice.sh
	@$(TEST_ENV) test/integration/test-esp-grow.sh
	@$(TEST_ENV) test/integration/test-initramfs-commands.sh
	@$(TEST_ENV) test/integration/test-terminal.sh
	@$(TEST_ENV) test/integration/test-boot-smoke-check.sh
	@$(TEST_ENV) test/integration/test-ssh-hostkeys.sh
	@$(TEST_ENV) test/integration/test-save-home.sh
	@$(TEST_ENV) test/integration/test-password.sh
	@$(TEST_ENV) test/integration/test-dhcp-timezone.sh
	@$(TEST_ENV) test/integration/test-thinfloe-time.sh
	@$(TEST_ENV) test/integration/test-field-report.sh
	@$(TEST_ENV) test/integration/test-cmdline.sh
	@$(TEST_ENV) test/integration/test-session-lifecycle.sh
	@$(TEST_ENV) test/integration/test-container-stamp.sh
	@$(TEST_ENV) test/integration/test-artifact-source.sh
	@$(TEST_ENV) test/integration/test-usb-image-deps.sh
	@$(TEST_ENV) test/integration/test-container-inputs.sh
	@$(TEST_ENV) test/integration/test-release-version.sh
	@$(TEST_ENV) test/integration/test-release-assets.sh
	@$(TEST_ENV) test/integration/test-public-content.sh
	@$(TEST_ENV) test/integration/test-format-bytes.sh
	@$(TEST_ENV) test/integration/test-plymouth-step.sh
	@$(TEST_ENV) test/integration/test-make-clean.sh
	@$(TEST_ENV) test/integration/test-make-mounts.sh
	@$(TEST_ENV) TF_UBUNTU_IMAGE=$(UBUNTU_IMAGE) test/integration/test-addon-deps.sh
	@$(TEST_ENV) TF_UBUNTU_IMAGE=$(UBUNTU_IMAGE) test/integration/test-network-netplan.sh
	@$(TEST_ENV) test/integration/test-make-targets.sh
	@$(TEST_ENV) test/integration/test-ci-check-prebuilt.sh

# Runtime session tests. Needs network (installs python3-xlib into a
# test-only image) and runs a compositor, so it is deliberately not part of
# 'make test'.
test-runtime: rootfs
	$(CONTAINER_RUNTIME) build --progress=plain \
		--cpu-period=100000 --cpu-quota=$$(($(BUILD_JOBS)*100000)) \
		--build-arg BASE=$(UBUNTU_IMAGE) \
		-t $(PROJECT_NAME)-runtime-test:$(VERSION) \
		-f test/runtime/Dockerfile \
		test/runtime
	@mkdir -p '$(TEST_TMPDIR)'
	@$(TEST_ENV) test/runtime/test-labwc-runtime.sh $(PROJECT_NAME)-runtime-test:$(VERSION)

# A symlinked artifacts directory points somewhere this checkout may not own
# alone: `rm -rf artifacts/*` follows the link and empties the target, other
# checkouts' builds included. clean therefore leaves a link target alone
# unless FORCE=1, and says so. It is still a clean: without the stamps the
# containers are built again, which changes every artifact key, so the next
# make exports everything again. The stamps are this checkout's own and are
# always removed.
clean:
	rm -f .ubuntu-container .image-builder-container .ipxe-container
	@if [ -L "$(ARTIFACT_DIR)" ] && [ "$(FORCE)" != 1 ]; then \
		echo "$(ARTIFACT_DIR) is a symlink to $$(readlink "$(ARTIFACT_DIR)") - not emptying it."; \
		echo "Removed the container stamps, so the next make builds everything again."; \
		echo "To empty the link target too: make clean FORCE=1"; \
	else \
		rm -rf $(ARTIFACT_DIR)/*; \
		echo "✓ Cleaned artifacts"; \
	fi


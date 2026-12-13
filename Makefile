# AngelOS! — one entry point for build, run, test and release.
#
# Every target calls an existing script in scripts/. The Makefile only adds
# naming, versioning and short, readable output on top of them.
#
#   make            same as `make help`
#   make build      kernel + loader + installer + ESP under build/
#   make run        boot the ESP in QEMU/OVMF
#   make test       headless end-to-end test (scripts/test.sh)
#   make release    bootable disk image + SHA-256 in dist/

SHELL := /bin/bash
.DEFAULT_GOAL := help

# Single source for the version: the kernel package in kernel/Cargo.toml.
# All four workspace packages are released together at this version.
VERSION := $(shell sed -n 's/^version = "\([^"]*\)"/\1/p' kernel/Cargo.toml | head -n 1)
ARCH    := x86_64
IMAGE   := AngelOS-$(VERSION)-$(ARCH).img
DIST    := dist

ifeq ($(VERSION),)
$(error cannot read the version from kernel/Cargo.toml)
endif

.PHONY: help all build run test test-installer test-persistence test-recovery \
        fmt fmt-check clippy check image installer-image release \
        print-version clean

help:
	@echo "AngelOS! $(VERSION) — $(ARCH)"
	@echo
	@echo "  make build              build kernel, loader, installer and ESP (scripts/build.sh)"
	@echo "  make run                boot the ESP in QEMU/OVMF (scripts/run.sh)"
	@echo "  make test               headless boot + 193 shell assertions (scripts/test.sh)"
	@echo "  make test-installer     installer image, install and two reboots (scripts/test-installer.sh)"
	@echo "  make test-persistence   file and account persistence over 4 boots (scripts/test-persistence.sh)"
	@echo "  make test-recovery      superblock recovery over 2 boots (scripts/test-recovery.sh)"
	@echo "  make fmt                format the Rust sources (cargo fmt)"
	@echo "  make fmt-check          fail if the Rust sources are not formatted"
	@echo "  make clippy             lint kernel and UEFI binaries (cargo clippy)"
	@echo "  make check              fmt-check, clippy and build"
	@echo "  make image              raw GPT/UEFI image (scripts/make-image.sh)"
	@echo "  make installer-image    bootable installer image (scripts/make-installer.sh)"
	@echo "  make release            image + SHA-256 in $(DIST)/$(IMAGE)[.sha256]"
	@echo "  make print-version      print $(VERSION)"
	@echo "  make clean              remove target/, build/ and $(DIST)/"
	@echo
	@echo "Requirements: rustup with targets x86_64-unknown-none and x86_64-unknown-uefi,"
	@echo "python3 + Pillow, gcc/g++, qemu-system-x86_64 + OVMF, and for images"
	@echo "parted, dosfstools (mkfs.fat) and mtools (mmd, mcopy, mdir)."
	@echo "See docs/BUILD_GUIDE.md."

all: build

build:
	@echo "[make] build $(VERSION): kernel, loader, installer, ESP"
	bash scripts/build.sh

run:
	@echo "[make] run: booting in QEMU/OVMF (quit with Ctrl+A X)"
	bash scripts/run.sh

test:
	@echo "[make] test: headless QEMU/OVMF boot"
	bash scripts/test.sh

test-installer:
	bash scripts/test-installer.sh

test-persistence:
	bash scripts/test-persistence.sh

test-recovery:
	bash scripts/test-recovery.sh

fmt:
	cargo fmt --all

# Whole tree by default. `make fmt-check FILES="a.rs b.rs"` checks only those
# files, which is what CI does for the files a push or pull request touches.
fmt-check:
	@if [ -n "$(FILES)" ]; then \
		echo "[make] rustfmt check: $(words $(FILES)) file(s)"; \
		rustfmt --edition 2021 --check $(FILES); \
	else \
		cargo fmt --all -- --check; \
	fi

# clippy needs the user images and the ESP: the kernel embeds the first and the
# installer embeds the second. The tree still has existing lints (mostly in the
# low-level drivers), so lint warnings are reported but do not fail the build.
clippy:
	@echo "[make] clippy: building user images and ESP first"
	bash scripts/build.sh
	cargo clippy -p angel-bootinfo --target x86_64-unknown-uefi
	cargo clippy -p angelos-kernel --target x86_64-unknown-none
	cargo clippy -p angel-boot -p angel-installer --target x86_64-unknown-uefi -- --cap-lints warn

check: fmt-check clippy build

image:
	bash scripts/make-image.sh

installer-image:
	bash scripts/make-installer.sh

release:
	@echo "[make] release $(VERSION): building the bootable disk image"
	bash scripts/make-image.sh
	@mkdir -p "$(DIST)"
	cp build/AngelOS-baremetal.img "$(DIST)/$(IMAGE)"
	@cd "$(DIST)" && sha256sum "$(IMAGE)" > "$(IMAGE).sha256"
	@echo
	@echo "[make] artifact  $(DIST)/$(IMAGE)"
	@echo "[make] bytes     $$(stat -c%s "$(DIST)/$(IMAGE)")"
	@echo "[make] checksum  $$(cat "$(DIST)/$(IMAGE).sha256")"
	@echo "[make] write     sudo dd if=$(DIST)/$(IMAGE) of=/dev/sdX bs=4M status=progress oflag=sync"
	@echo "[make] note      Secure Boot must be off; the image is not signed."

print-version:
	@echo "$(VERSION)"

clean:
	@echo "[make] removing target/, build/ and $(DIST)/"
	rm -rf target build "$(DIST)"

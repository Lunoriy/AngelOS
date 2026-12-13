# AngelOS! — one entry point for builders.
#
#   make build      release kernel, UEFI loader, installer, ring-3 images
#   make check      cargo check for the whole workspace
#   make run        boot the kernel in QEMU (console on the terminal)
#   make smoke      fast headless boot test, ~30 s
#   make test       full end-to-end test (needs parted, dosfstools, mtools)
#   make release    dist/AngelOS-<version>-x86_64.img + checksum
#   make screenshot regenerate docs/images/*.png from a live run
#   make clean      remove build output and cargo target directory

SHELL := /bin/bash
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' kernel/Cargo.toml | head -1)
DIST := dist

export PATH := $(HOME)/.cargo/bin:$(PATH)

.PHONY: build check run smoke test release screenshot clean help

build:
	@bash scripts/build.sh

check:
	@cargo check --workspace

run:
	@bash scripts/run.sh

smoke:
	@bash scripts/smoke.sh

test:
	@bash scripts/test.sh

release:
	@VERSION="$(VERSION)" bash scripts/release.sh

screenshot:
	@bash scripts/screenshot.sh

clean:
	@rm -rf build
	@cargo clean 2>/dev/null || true

help:
	@echo "AngelOS! $(VERSION)"
	@echo "  make build       release kernel, loader, installer, ring-3 images"
	@echo "  make check       cargo check --workspace"
	@echo "  make run         boot in QEMU + OVMF"
	@echo "  make smoke       fast boot test, about 30 seconds"
	@echo "  make test        full end-to-end test with a GPT disk image"
	@echo "  make release     build $(DIST)/AngelOS-$(VERSION)-x86_64.img"
	@echo "  make screenshot  regenerate docs/images/*.png"
	@echo "  make clean       remove build output"

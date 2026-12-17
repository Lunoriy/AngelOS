# AngelOS! — one entry point for build, run, test and release.
#
#   make build      kernel, UEFI loader, installer, ring-3 images and ESP
#   make check      cargo check --workspace (after the generated assets exist)
#   make run        boot the kernel in QEMU + OVMF
#   make smoke      fast headless boot test, about 30 seconds
#   make test       full end-to-end test (needs parted, dosfstools, mtools)
#   make release    dist/AngelOS-<version>-x86_64.img + SHA-256
#   make screenshot regenerate docs/images/*.png from a live run
#   make fmt        format the Rust sources
#   make fmt-check  fail if the Rust sources are not formatted
#   make clippy     lint the kernel and the UEFI binaries
#   make image      raw GPT/UEFI image under build/
#   make clean      remove build output and the cargo target directory

SHELL := /bin/bash
.DEFAULT_GOAL := help

# Single source for the version: the kernel package in kernel/Cargo.toml.
VERSION := $(shell sed -n 's/^version = "\([^"]*\)"/\1/p' kernel/Cargo.toml | head -n 1)
ARCH    := x86_64
IMAGE   := AngelOS-$(VERSION)-$(ARCH).img
DIST    := dist

export PATH := $(HOME)/.cargo/bin:$(PATH)

.PHONY: help all build check run smoke test test-installer test-persistence \
        test-recovery packages test-packages test-release-sign test-init fmt fmt-check clippy image \
        installer-image release release-iso screenshot print-version clean

help:
	@echo "AngelOS! $(VERSION) — $(ARCH)"
	@echo
	@echo "  make build              kernel, loader, installer, ring-3 images, ESP (scripts/build.sh)"
	@echo "  make check              cargo check --workspace for the whole tree"
	@echo "  make run                boot in QEMU + OVMF (scripts/run.sh)"
	@echo "  make smoke              fast headless boot test, about 30 seconds (scripts/smoke.sh)"
	@echo "  make test               full end-to-end suite, 193 assertions (scripts/test.sh)"
	@echo "  make test-installer     installer image, install and two reboots"
	@echo "  make test-persistence   file and account persistence over 4 boots"
	@echo "  make test-recovery      superblock recovery over 2 boots"
	@echo "  make packages           example packages and index in build/packages"
	@echo "  make test-packages      host package manager tests (tests/packages.rs)"
	@echo "  make test-release-sign  host tests for ISO naming, checksum and signature"
	@echo "  make release-iso        signed release ISO, checksum and signature in dist/"
	@echo "  make test-init          host tests for the init parser, order, cycles, backoff"
	@echo "  make fmt                format the Rust sources"
	@echo "  make fmt-check          fail if the Rust sources are not formatted"
	@echo "  make clippy             lint kernel and UEFI binaries"
	@echo "  make image              raw GPT/UEFI image (scripts/make-image.sh)"
	@echo "  make installer-image    bootable installer image (scripts/make-installer.sh)"
	@echo "  make release            image + SHA-256 in $(DIST)/$(IMAGE)[.sha256]"
	@echo "  make release-iso        build, sign and verify $(DIST)/AngelOS-$(VERSION)-$(ARCH).iso"
	@echo "  make screenshot         regenerate docs/images/*.png from a live run"
	@echo "  make print-version      print $(VERSION)"
	@echo "  make clean              remove target/, build/ and $(DIST)/"
	@echo
	@echo "Requirements: rustup with targets x86_64-unknown-none and x86_64-unknown-uefi,"
	@echo "python3 + Pillow, gcc/g++, QEMU + OVMF and, for images, parted, dosfstools"
	@echo "and mtools. Without root: python3 scripts/fetch-emulator.py."

all: build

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

test-installer:
	@bash scripts/test-installer.sh

test-persistence:
	@bash scripts/test-persistence.sh

test-recovery:
	@bash scripts/test-recovery.sh

packages:
	@bash scripts/build-packages.sh

test-packages:
	@bash scripts/test-packages.sh

test-release-sign:
	@bash scripts/test-release-sign.sh

test-init:
	@mkdir -p build
	gcc -std=c11 -O2 -Wall -Wextra -Werror tests/init.c user/initlib.c -o build/init-host-test
	@build/init-host-test

fmt:
	@cargo fmt --all

# Whole tree by default. `make fmt-check FILES="a.rs b.rs"` checks only those
# files, which is what a narrow pull request wants.
fmt-check:
	@if [ -n "$(FILES)" ]; then \
		echo "[make] rustfmt check: $(words $(FILES)) file(s)"; \
		rustfmt --edition 2021 --check $(FILES); \
	else \
		cargo fmt --all -- --check; \
	fi

# clippy needs the user images and the ESP: the kernel embeds the first and the
# installer embeds the second.
clippy:
	@echo "[make] clippy: building user images and ESP first"
	@bash scripts/build.sh
	cargo clippy -p angel-bootinfo --target x86_64-unknown-uefi
	cargo clippy -p angelos-kernel --target x86_64-unknown-none
	cargo clippy -p angel-boot -p angel-installer --target x86_64-unknown-uefi -- --cap-lints warn

image:
	@bash scripts/make-image.sh

installer-image:
	@bash scripts/make-installer.sh

release:
	@VERSION="$(VERSION)" bash scripts/release.sh

release-iso:
	@bash scripts/release-iso.sh

screenshot:
	@bash scripts/screenshot.sh

print-version:
	@echo "$(VERSION)"

clean:
	@echo "[make] removing target/, build/ and $(DIST)/"
	rm -rf target build "$(DIST)"

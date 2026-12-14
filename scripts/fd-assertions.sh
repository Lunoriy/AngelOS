#!/usr/bin/env bash
# Descriptor layer assertions, sourced by scripts/test.sh after the boot.
#
# `user test` runs the ring-3 image that opens, seeks, appends, stats and
# exhausts the per-process table. Every label below is printed by that image
# only after the call returned the expected value, so a missing line means the
# syscall changed or failed.
#
# The caller defines `expect` and the `FAILED` counter; this file only adds
# assertions.

expect "[fd] create PASS"
expect "[fd] write PASS"
expect "[fd] lseek PASS"
expect "[fd] seek-then-read PASS"
expect "[fd] short-read PASS"
expect "[fd] fstat PASS"
expect "[fd] fstat-size PASS"
expect "[fd] append PASS"
expect "[fd] append-offset PASS"
expect "[fd] stat PASS"
expect "[fd] seek-negative PASS"
expect "[fd] double-close PASS"
expect "[fd] read-closed PASS"
expect "[fd] open-missing PASS"
expect "[fd] open-bad-flags PASS"
expect "[fd] open-write-only PASS"
expect "[fd] read-write-only PASS"
expect "[fd] emfile PASS"
expect "[fd] slot-reuse PASS"
expect "[fd] summary 17 checks, 0 failures: PASS"

# Contributing

Read from commit `e091c09`. Line numbers refer to that tree.

This page collects what the repository enforces and what it only asks for. Where
the two differ, the difference is stated.

## Who merges

One person writes and merges. A pull request from anyone else is a proposal: the
owner can use it, rewrite it or close it (`CONTRIBUTING.md:3`). There is no
second maintainer and no merge queue (`docs/COMMUNITY.md:20`).

| Rule | Where |
| --- | --- |
| Only the owner has write access | `docs/COMMUNITY.md:20` |
| The owner merges, rewrites or closes every pull request | `docs/COMMUNITY.md:22` |
| Scope, roadmap order and dependencies are the owner's decision | `docs/COMMUNITY.md:24` |
| Decisions that are not obvious go in `docs/adr/` | `docs/COMMUNITY.md:25` |

## Branches

`main` is the only long-lived branch (`docs/COMMUNITY.md:35`). The pull request
template fixes the base as `main` (`.github/PULL_REQUEST_TEMPLATE.md:20`). A
merge is a squash and the head branch is deleted
(`.github/workflows/auto-merge.yml:54`), so a branch lives as long as its pull
request.

No workflow matches on a branch name, so no naming pattern is enforced. The area
list in the bug template is a usable prefix set
(`.github/ISSUE_TEMPLATE/bug.yml:10`): `kernel/`, `loader/`, `installer/`,
`storage/`, `syscalls/`, `shell/`, `scripts/`, `docs/`. A name such as
`docs/boot-handoff-offsets` says what the branch changes and groups it with the
subsystem.

## Commits and the changelog

| Rule | Enforced by | Where |
| --- | --- | --- |
| One or two sentences: what changed and why | review only | `CONTRIBUTING.md:49` |
| One change per pull request, no drive-by fixes | review only | `CONTRIBUTING.md:41` |
| One line under `## [Unreleased]` in `CHANGELOG.md` | review only | `CONTRIBUTING.md:27` |
| `CHANGELOG.md` has a section for the crate version | `scripts/check-docs.py` | `.github/workflows/docs.yml:21` |
| English only, in code, commits and documents | review only | `CONTRIBUTING.md:48` |

Because a merge is squashed, the pull request title becomes the commit subject
in the history. Write the title as the sentence you want in `git log`.

## The check chain

Each target is a thin wrapper around a script, so the script is the reference:
`Makefile:58` calls `scripts/build.sh`, `Makefile:67` calls `scripts/smoke.sh`,
`Makefile:70` calls `scripts/test.sh`.

| Command | Runs | Catches | In CI |
| --- | --- | --- | --- |
| `make check` (`Makefile:61`) | `cargo check --workspace` | type errors in all four crates | `.github/workflows/verify.yml:83` |
| `make fmt-check` (`Makefile:87`) | `cargo fmt --all -- --check` | formatting drift | not run |
| `make clippy` (`Makefile:97`) | builds the user images and the ESP first, then clippy per package | lints; `--cap-lints warn` on the UEFI crates means only the kernel fails | not run |
| `make build` (`Makefile:58`) | splash, user ELFs, kernel, loader, installer, ESP | link errors, missing assets | `.github/workflows/verify.yml:79` |
| `make smoke` (`Makefile:67`) | 30 s boot, scripted input, 9 assertions (`scripts/smoke.sh:108`) | kernel panic, missing shell, failing self-tests | `.github/workflows/verify.yml:85` |
| `make test` (`Makefile:70`) | full end-to-end run, 193 assertion calls (`scripts/test.sh:377`) | boot path, ACPI, storage, VFS, users, ring 3, SMP | not run |
| `scripts/test-storage.sh` | host test of the AHCI descriptor plan, then one boot | descriptor arithmetic and real sector I/O | not run |
| `scripts/test-fault.sh` | one boot with 1536 MiB and 4 vCPUs | RAM above 1 GiB, per-CPU IST stacks, fault report | not run |
| `make test-installer` (`Makefile:73`) | write a GPT disk, reboot twice | the installer and the installed image | nightly only |
| `make test-persistence` (`Makefile:76`) | four boots | files and accounts across reboots | nightly only |
| `make test-recovery` (`Makefile:79`) | two boots, damaged primary superblock | the backup superblock path | nightly only |
| `python3 scripts/check-docs.py` | relative links in `README.md` and `docs/**`; changelog section | broken links, missing changelog entry | `.github/workflows/docs.yml:21` |

`make check` needs the generated assets first: the kernel embeds the ring-3
images and the ESP kernel with `include_bytes!`, so a clean checkout has to run
`make build` before `cargo check` can resolve those paths. `verify` does it in
that order (`.github/workflows/verify.yml:79`). `make clippy` has the same
dependency and builds first (`Makefile:98`).

## Continuous integration

| Workflow | Trigger | Runs |
| --- | --- | --- |
| `verify` (`.github/workflows/verify.yml:13`) | every push, every pull request and manual dispatch | build, `cargo check`, boot smoke test, serial log as an artifact on failure |
| `docs` (`.github/workflows/docs.yml:6`) | every push and pull request | `scripts/check-docs.py` |
| `nightly` (`.github/workflows/nightly.yml:6`) | `17 3 * * *` and manual | build, check, smoke, full suite, persistence, recovery, installer |
| `release` (`.github/workflows/release.yml:7`) | a `v*` tag | disk image, `SHA256SUMS`, draft release |

`verify` runs on `ubuntu-24.04` with a 45-minute cap
(`.github/workflows/verify.yml:33`) and skips the boot test with a warning when
QEMU is missing (`.github/workflows/verify.yml:90`). It runs QEMU without an
accelerator, so the boot timings in CI are emulator timings.

## What merges by itself

`auto-merge` runs after `verify` finishes (`.github/workflows/auto-merge.yml:9`).
It enables a squash auto-merge and deletes the branch only when both are true:

1. the workflow run came from a pull request
   (`.github/workflows/auto-merge.yml:24`);
2. the pull request author is `Lunoriy` (`.github/workflows/auto-merge.yml:29`,
   `.github/workflows/auto-merge.yml:47`).

A pull request from anybody else is never merged by the workflow, even when
`verify` is green. When `verify` fails, the workflow adds the `needs-work` label
and one comment that names the failed job (`.github/workflows/auto-merge.yml:63`).

## The pull request template

`.github/PULL_REQUEST_TEMPLATE.md` asks for:

| Field | Line |
| --- | --- |
| What changed, in one or two sentences, with the subsystem named | `.github/PULL_REQUEST_TEMPLATE.md:3` |
| How it was tested: the commands and what they printed | `.github/PULL_REQUEST_TEMPLATE.md:7` |
| Result, and what could not be tested and why | `.github/PULL_REQUEST_TEMPLATE.md:14` |
| Head branch, base branch `main`, commit | `.github/PULL_REQUEST_TEMPLATE.md:19` |
| The checklist: build, test, no new dependency, no unrelated edits, docs, one topic | `.github/PULL_REQUEST_TEMPLATE.md:25` |

## Rules the owner rejects a change for

| Rule | Why | Where |
| --- | --- | --- |
| `no_std`; no `std`, no libc, no second allocator | the kernel runs without an operating system under it | `CONTRIBUTING.md:33` |
| No new dependency, ask first | the kernel has zero external crates; its only dependency is `libs/angel-bootinfo`, by path | `CONTRIBUTING.md:35`, `kernel/Cargo.toml:22` |
| One change per pull request | review is by subsystem | `CONTRIBUTING.md:41` |
| No reformatting of files the change does not touch | it hides the real diff | `CONTRIBUTING.md:40` |
| New behaviour needs a test or an existing assertion | `make test` must stay green | `CONTRIBUTING.md:43` |
| Documents that the change makes wrong are updated in the same change | the docs are the contract | `CONTRIBUTING.md:45` |
| Unsafe code carries a comment that states the caller's invariant | the kernel is mostly unsafe | `CONTRIBUTING.md:47` |

## Reporting a bug, proposing a feature

The bug template requires the area, what happened, what was expected, the steps,
the commit and the environment, and asks for the serial log
(`.github/ISSUE_TEMPLATE/bug.yml:5`). The feature template requires the missing
capability and the proposal, and asks for cost, risk and how it can be tested
(`.github/ISSUE_TEMPLATE/feature.yml:5`). A report that reproduces in
`make smoke` is the most useful kind (`CONTRIBUTING.md:62`).

Numbers from QEMU are regression numbers, not performance claims
(`docs/COMMUNITY.md:49`). See [Performance baseline](../performance/baseline.md)
for what a measurement has to record.

## Limits

- No branch name, commit message or changelog line is checked by a tool. Every
  rule marked "review only" above depends on the owner reading the diff.
- `scripts/test-storage.sh` and `scripts/test-fault.sh` have no `make` target and
  no CI job, so a change to the block layer or the fault path can land with only
  `verify` behind it.
- `make fmt-check` and `make clippy` run on a developer machine but not in CI. A
  formatting or lint regression reaches `main` if `verify` is the only gate that
  ran.
- `make test` and the three separate test scripts run nightly, not per pull
  request. A pull request can be green in `verify` and still break persistence.
- `verify` skips the boot test when QEMU is absent and still succeeds
  (`.github/workflows/verify.yml:93`), so a green check does not prove that the
  kernel booted.
- `docs/COMMUNITY.md:30` points at `docs/ROADMAP.md`, which does not exist in
  this tree. The roadmap section of `README.md` is the only roadmap.

## See also

- [Guides: build](build.md) — toolchain, targets and artifacts.
- [Guides: test](test.md) — what each script boots and asserts.
- [Guides: debug](debug.md) — serial log and GDB.
- [Guides: release](release.md) — versioning and the release image.
- [Documentation index](../README.md)
- [Decision records](../adr/README.md)
- [Performance baseline](../performance/baseline.md)
- [Hardware support matrix](../hardware/support-matrix.md)

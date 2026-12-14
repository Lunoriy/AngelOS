# Contributing

Issues and bug reports are open to everyone. The owner writes the code and
merges every change himself. A pull request is a proposal: it can be used as is,
rewritten or closed. See [docs/COMMUNITY.md](docs/COMMUNITY.md).

## Build, run, test

```bash
rustup target add x86_64-unknown-none x86_64-unknown-uefi
make build      # kernel, loader, installer, ESP under build/
make check      # cargo check --workspace
make run        # boot the ESP in QEMU with OVMF
make smoke      # 30 second headless boot test
make test       # full end-to-end run, 193 assertions
```

`scripts/build.sh`, `scripts/run.sh`, `scripts/smoke.sh` and `scripts/test.sh`
are the same steps by hand. The README lists the tool versions.

The self-tests are `make test` and the extra suites `make test-installer`,
`make test-persistence` and `make test-recovery`. A change is tested when
`make build` and `make check` pass and `make smoke` passes, or when the report
says which check could not run and why. The boot path, the installer and the
block layer have their own scripts.

## Branches and commits

Work on a branch and open a pull request against `main`. `main` is the only
long-lived branch. A merge is a squash, so the pull request title becomes the
commit message in the history: write it as the sentence you want in `git log`.

Every commit in this repository is authored and committed as
`Lunoriy <297418407+Lunoriy@users.noreply.github.com>`. The owner commits an
outside patch himself, so a contributor does not need to set this identity.
There is no CLA and no DCO; the owner decides whether to add one.

## Changelog

Every change adds one line under `## [Unreleased]` in [CHANGELOG.md](CHANGELOG.md).
Write what changed and why, in the active voice. A release moves those lines
into a new version section; nothing else edits that file.

## Coding rules

- The kernel is `no_std`. No `std`, no libc, no allocator other than the kernel
  heap.
- No new dependency without asking first. The kernel has zero external crates
  on purpose; the workspace depends only on `libs/angel-bootinfo`.
- Keep the tree clean. `target/`, `build/` and `dist/` are build output and are
  not committed. Do not add generated files.
- Match the code around you: naming, comment style, error handling. Do not
  reformat files you did not change.
- One change per pull request. No unrelated fixes, no version bumps, no drive-by
  formatting.
- New behavior needs a test or an existing assertion that covers it. `make test`
  must stay green.
- Update the documents that the change makes wrong: the README, `CHANGELOG.md`
  and the wiki page if one describes the behavior.
- Unsafe code needs a comment that states the invariant the caller must hold.
- English only, in code, comments, commits and documents.
- Commit messages say what changed and why, in one or two sentences.
- Never force-push a branch that has an open pull request.

## Reporting a bug

Open an issue with the bug template. It asks for:

- what you did, what you expected and what happened;
- the commit you built;
- QEMU, OVMF, CPU model, vCPU count and memory, or the hardware if you booted
  real hardware;
- the serial log, which is `build/serial.log` after `make test`.

A report that reproduces in `make smoke` is the most useful one. If the kernel
panics or faults, the exception dump and the last lines before it are part
that matters.

## Proposing a feature

Open an issue with the feature template before writing code. Say which milestone
it belongs to, what it costs and what it breaks. Features that need a new
dependency or a new firmware service are decisions for the owner.

## Security

Do not open a public issue for a vulnerability. Follow [SECURITY.md](SECURITY.md).

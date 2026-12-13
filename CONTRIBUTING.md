# Contributing

Issues and bug reports are open to everyone. The owner writes the code and
merges every change himself. A pull request is a proposal: it can be used as is,
rewritten or closed. See [docs/COMMUNITY.md](docs/COMMUNITY.md).

## Build, run, test

```bash
rustup target add x86_64-unknown-none x86_64-unknown-uefi
make build      # kernel, loader, installer, ESP under build/
make run        # boot the ESP in QEMU with OVMF
make test       # headless end-to-end run, 193 assertions
```

`scripts/build.sh`, `scripts/run.sh` and `scripts/test.sh` are the same steps by
hand. `docs/BUILD_GUIDE.md` lists the tool versions, and `docs/TESTING_GUIDE.md`
explains what the test suite asserts.

A change is tested when `make build` passes and `make test` passes, or when the
report says which check could not run and why. The boot path, the installer and
the block layer have their own scripts: `make test-installer`,
`make test-persistence`, `make test-recovery`.

## Coding rules

- The kernel is `no_std`. No `std`, no libc, no allocator other than the kernel
  heap.
- No new dependency without asking first. The kernel has zero external crates
  on purpose (`docs/adr/0010-zero-dependencies.md`); the workspace depends only
  on `libs/angel-bootinfo`.
- Keep the tree clean. `target/`, `build/` and `dist/` are build output and are
  not committed. Do not add generated files.
- Match the code around you: naming, comment style, error handling. Do not
  reformat files you did not change.
- One change per pull request. No unrelated fixes, no version bumps, no drive-by
  formatting.
- New behavior needs a test or an existing assertion that covers it. `make test`
  must stay green.
- Update the documents that the change makes wrong: `docs/` status, ABI or
  design pages, and the wiki page if one describes the behavior.
- Unsafe code needs a comment that states the invariant the caller must hold.
- English only, in code, comments, commits and documents.
- Commit messages say what changed and why, in one or two sentences.
- Never push to `main` and never force-push. Work on a branch.

## Reporting a bug

Open an issue with the bug template. It asks for:

- what you did, what you expected and what happened;
- the commit you built;
- QEMU, OVMF, CPU model, vCPU count and memory, or the hardware if you booted
  real hardware;
- the serial log, which is `build/serial.log` after `make test`.

A report that reproduces in `make test` is the most useful one. If the kernel
panics or faults, the exception dump and the last lines before it are the part
that matters.

## Proposing a feature

Open an issue with the feature template before writing code. Say which milestone
it belongs to (see the roadmap in `docs/ROADMAP.md`), what it costs and what it
breaks. Features that need a new dependency or a new firmware service are
decisions for the owner.

## Security

Do not open a public issue for a vulnerability. Follow [SECURITY.md](SECURITY.md).

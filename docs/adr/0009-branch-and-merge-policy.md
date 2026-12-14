# ADR-0009: `main` only, squash merges, the owner merges

- Status: Accepted
- Date: 2026-12-13
- Read from commit `e091c09`

## Context

One person writes and merges everything. A pull request from someone else is a
proposal, not a handover. A branching model with release branches, a merge queue
or a review requirement would add process without adding a second reviewer.

## Decision

| Rule | Where it is enforced |
| --- | --- |
| `main` is the only long-lived branch | `docs/COMMUNITY.md` |
| Every change arrives as a pull request against `main` | `.github/PULL_REQUEST_TEMPLATE.md` |
| `verify` must be green: build, `cargo check`, boot smoke test | `.github/workflows/verify.yml` |
| A green pull request from the owner is squash-merged and its branch deleted | `.github/workflows/auto-merge.yml:54` |
| A pull request from anyone else is never merged by a workflow | `.github/workflows/auto-merge.yml:29` |
| A red check gets the `needs-work` label and one comment | `.github/workflows/auto-merge.yml:63` |
| One documented behaviour per pull request, plus a `CHANGELOG.md` line | `CONTRIBUTING.md` |

A squash merge means the pull request title becomes the commit subject, so the
title is written as the log line.

## Alternatives rejected

| Alternative | Why not |
| --- | --- |
| Merge commits | a linear history is easier to bisect with a boot test |
| A release branch per version | there is one version and one artifact |
| Rebase merges | the branch is deleted anyway; squash gives one commit per change |
| Required human approval | there is no second reviewer to require |
| Auto-merge for everyone | the owner wants to read every diff before it lands |

## Consequences

- History is one commit per change. A large pull request becomes one large
  commit, so the pull request body has to carry the detail.
- Force-pushing a branch with an open pull request is forbidden
  (`CONTRIBUTING.md`); a squash merge makes the branch irrelevant anyway.
- `verify` runs build, check and smoke, not the full suite. The nightly job runs
  the rest, so a change can be green and still break persistence
  (`docs/guides/contribute.md`).
- The auto-merge workflow only acts on a pull request from `Lunoriy`. A
  contributor's green pull request waits for the owner.

## Limits

- No branch naming rule is enforced by any tool. A prefix convention is
  suggested and nothing checks it.
- No commit-message lint. The style is enforced by reading.
- The workflow that enforces the policy is not itself tested.

## See also

- [Guides: contribute](../guides/contribute.md)
- [Guides: test](../guides/test.md)
- [Guides: release](../guides/release.md)
- [Decision index](README.md)

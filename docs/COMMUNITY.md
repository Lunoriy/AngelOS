# How this project is run

AngelOS is a one-person project. The owner writes the code and merges every
change. This page states that plainly so nobody spends time on a workflow that
does not exist.

## Where everything lives

| What | Where |
| --- | --- |
| Build, test and coding rules | [CONTRIBUTING.md](../CONTRIBUTING.md) |
| Private vulnerability reporting | [SECURITY.md](../SECURITY.md) |
| Conduct and enforcement | [CODE_OF_CONDUCT.md](../CODE_OF_CONDUCT.md) |
| Bug report template | [.github/ISSUE_TEMPLATE/bug.yml](../.github/ISSUE_TEMPLATE/bug.yml) |
| Feature request template | [.github/ISSUE_TEMPLATE/feature.yml](../.github/ISSUE_TEMPLATE/feature.yml) |
| Pull request checklist | [.github/PULL_REQUEST_TEMPLATE.md](../.github/PULL_REQUEST_TEMPLATE.md) |
| Design documents and ADRs | [docs/](README.md) |
| Architecture chapters | [docs/architecture/boot.md](architecture/boot.md) |
| User-facing pages | the wiki of this repository, at the Wiki tab |

`docs/wiki/` in this tree holds older copies of the wiki pages. The wiki is the
version people read; this directory is not kept in step with it.

## What is open to everyone

- **Issues.** Bug reports, build problems and questions about the code. Use the
  templates; they ask for the commit, the environment and the serial log, which
  are the parts needed to answer.
- **Discussions.** Open-ended topics: design questions, "does this work on X",
  ideas that are not yet a feature request. The owner enables the Discussions tab
  in the repository settings; when it is off, open an issue instead.
- **Pull requests.** Read as proposals. Anyone may send one against a branch and
  anyone may comment on it.

## What is not open

- **Write access.** Nobody but the owner commits to this repository. There is no
  second maintainer and no merge queue.
- **Merging.** The owner merges, rewrites or closes every pull request himself.
  A merged change may keep only part of the proposal.
- **Decisions.** Scope, roadmap order and dependencies are decided by the owner.
  The reasons are written down in `docs/adr/` when a decision is not obvious.

## How a change gets in

1. Someone opens an issue with the bug or feature template.
2. The owner decides whether it belongs on the roadmap.
3. A patch arrives as a pull request, usually from the owner, sometimes from a
   contributor.
4. The owner reviews it: it builds, `make test` passes, the docs match, no new
   dependency, no unrelated edits.
5. The owner merges it into `main`. Branches are not long-lived.

`CONTRIBUTING.md` has the build commands and the coding rules. `SECURITY.md`
has the private path for vulnerabilities, which must not go into a public issue.

## Triage rules

The project is small on purpose, so the rules are short:

- A report needs the commit and the QEMU or hardware setup. Without them it
  cannot be reproduced and will be closed with a request for them.
- "Does not boot" needs the last lines of the serial log.
- A feature that needs a new dependency or a new firmware service is unlikely
  to be accepted; the kernel is dependency-free by design.
- Numbers from QEMU are regression numbers, not performance claims. A claim
  about speed needs a measurement on the same hardware as the comparison.

## Tone

Direct, specific and about the code. No marketing and no praise is needed; a
reproduction and a log are worth more than a compliment. `CODE_OF_CONDUCT.md`
applies everywhere in the project.

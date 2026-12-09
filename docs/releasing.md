# Releasing

How versions are numbered, what a release contains and how it is made. Written for maintainers and
for operators who run their own deployment.

## Versions

- [Semantic Versioning](https://semver.org/): `MAJOR.MINOR.PATCH`, one version for the whole
  workspace (`version` in the root `Cargo.toml`), tags `vX.Y.Z`.
- Below 1.0 (now): a **minor** release (`0.2.0`) may need operator action (a new required setting,
  a changed export profile, a data migration that takes time). A **patch** release (`0.1.3`) never
  does: deploy it and the migrations run by themselves.
- 1.0 comes when the core (clocking, location check, roles, corrections, validation, export) has run
  a full payroll cycle in production.
- Database migrations are forward-only. There is no down migration; a rollback is a restore from
  backup (see `docs/operations.md`).

## Changelog

- `CHANGELOG.md` follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/): sections Added,
  Changed, Deprecated, Removed, Fixed, Security, newest version on top.
- Every pull request that changes behaviour adds a line under `## [Unreleased]`, in the same pull
  request. Write for operators and managers: what changed for them, not which files moved.
- Commit messages follow Conventional Commits; they help to find what changed, but the changelog is
  written by hand, not generated.
- A release that needs operator action starts with an **Upgrade notes** paragraph: new or changed
  environment variables, manual steps, long migrations.

## Cadence

- `main` is always releasable: every merge passes the gates in `AGENTS.md`.
- A release when a meaningful set of changes is done, aiming for every two to four weeks. No fixed
  date: a release waits for its browser tests, not the other way round.
- Security fixes and serious bugs get a patch release as soon as they are merged. If `main` already
  holds unreleased minor changes, the fix is cherry-picked onto a `release/X.Y` branch cut from the
  last tag, released from there, and merged back.

## Making a release

Every pull request into `main` is a release: CI (`version bump`) refuses one whose version is
already tagged or has no changelog section.

1. Branch `wip/release-X.Y.Z` from the branch that holds the release (never a `release/...` name:
   a push to such a branch starts the release workflow before the merge): set `version` in the root `Cargo.toml`, rename
   `## [Unreleased]` in `CHANGELOG.md` to `## [X.Y.Z] - YYYY-MM-DD`, add a new empty
   `## [Unreleased]` above it, and update the compare links at the bottom.
2. Pull request, review, merge.

The merge is the release. Every push to `main` (and to a `release/X.Y` branch) runs
`.github/workflows/release.yml`. It runs the gates of `.github/workflows/ci.yml` unless the pull
request already passed them on exactly this code (see below); when the version in `Cargo.toml` has
no tag yet, it then builds the image from `deploy/Dockerfile`, pushes it to
`ghcr.io/edugolo/tijdsregistratie` tagged `X.Y.Z` and `X.Y`, and publishes the GitHub Release
`vX.Y.Z` (creating the tag on the merge commit) with that version's changelog section as its text.
Merge `main` into the release branch before the pull request is merged, so the tested code is the
merged code and the gates do not run a second time.
A version without a changelog section fails the release
job before anything is published. A push that does not change the version releases nothing. If a
run fails, fix the cause and start the workflow again from the Actions tab (`workflow_dispatch`).

The gates (`ci.yml`, including the browser tests) run on every pull request that is ready for
review; a draft gets the quick check only. A push to `main` runs them once more only when the merged
code differs from what its pull request tested (the merge commit's tree is not the tested head's
tree, or the pull request run did not pass): the same code is never tested twice. The browser
tests' screenshots and traces are kept as a workflow artifact for 14 days.

## Deploying a release

Operators pull the image for the new tag (or build it from the tag), read the upgrade notes, back up
the database and the key files, and restart. Migrations run at startup.

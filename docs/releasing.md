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

1. On a fresh `main`: the full gates (fmt, clippy, all tests, browser tests) pass.
2. Branch `release/vX.Y.Z`: set `version` in the root `Cargo.toml`, rename `## [Unreleased]` in
   `CHANGELOG.md` to `## [X.Y.Z] - YYYY-MM-DD`, add a new empty `## [Unreleased]` above it, and
   update the compare links at the bottom.
3. Pull request, review, merge.
4. Tag the merge commit: `git tag -s vX.Y.Z -m "vX.Y.Z"`, push the tag.
5. Publish a GitHub Release for the tag with that version's changelog section as its text.

Pushing the tag starts `.github/workflows/release.yml`: it runs the gates of
`.github/workflows/ci.yml`, builds the image from `deploy/Dockerfile`, pushes it to
`ghcr.io/edugolo/tijdsregistratie` tagged `X.Y.Z` and `X.Y`, and drafts the GitHub Release from the
version's changelog section. Step 5 is then: read the draft and publish it. A tag without a
changelog section fails the release job.

The same gates run on every pull request and every push to `main` (`ci.yml`), including the browser
tests; their screenshots and traces are kept as a workflow artifact for 14 days.

## Deploying a release

Operators pull the image for the new tag (or build it from the tag), read the upgrade notes, back up
the database and the key files, and restart. Migrations run at startup.

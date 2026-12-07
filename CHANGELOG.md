# Changelog

All notable changes to this project are documented in this file. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to
[Semantic Versioning](https://semver.org/spec/v2.0.0.html). How releases are made:
[docs/releasing.md](docs/releasing.md).

## [Unreleased]

### Added

- Continuous integration on GitHub Actions (formatting, lints, tests and browser tests on every
  pull request), and container images on `ghcr.io/edugolo/tijdsregistratie` for every release tag.

## [0.0.1] - 2026-11-25

First tagged version. The core it builds on (clocking with a location check, enrollment with
passkeys, roles, hours, corrections, period validation, payroll export and the API) is described in
[docs/plan.md](docs/plan.md).

### Added

- Employees can explain a start or stop outside the zone. The note is optional, encrypted, only
  possible on the same day and before validation, and removed together with the coordinates.
- Automatic retention purge: coordinates and clock notes are removed after
  `location_retention_days` (default 31); admins see when it last ran.
- Typed enrollment code and a copy-link button next to the QR code, for devices that cannot scan it.
- Clearer export feedback: why downloading is disabled, no empty exports, and the file name and
  row count after a download.

[Unreleased]: https://github.com/edugolo/tijdsregistratie/compare/v0.0.1...HEAD
[0.0.1]: https://github.com/edugolo/tijdsregistratie/releases/tag/v0.0.1

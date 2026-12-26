# Changelog

All notable changes to Lithium are documented in this file. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Security

- Upgrade rusqlite to 0.41 and libsqlite3-sys to 0.39.1, which bundles SQLite
  3.54.1 and fixes RUSTSEC-2026-0459 (CVE-2026-119375). This raises the
  minimum Rust version to 1.89.
- Replace the deprecated serde_yaml dependency with the maintained
  serde_norway fork. This removes the unmaintained unsafe-libyaml crate.
- Run `cargo audit` directly in the CI dependency audit job instead of the
  audit-check action, which needs check-run permissions the workflow token
  does not have. Acknowledge the informational chrono advisory
  (RUSTSEC-2026-0543) in `.cargo/audit.toml`.

### Added

- Project detection engine in `lithium-core` (`detect` module) with separate
  detectors for Node.js, Python, Go, Rust, PHP, Ruby, Java, .NET and static
  sites. It selects the package manager from lockfiles and reports framework,
  runtime version, commands, confidence and warnings.
- Optional `lithium.toml` project configuration (`project` module) with strict
  validation, discovery, effective build plans and starter file generation.
- CLI commands `lithium build detect <path>` and `lithium build plan <path>`
  with `--json`, `--working-directory` and `--generate`.
- Documentation: `docs/configuration/lithium-toml.md` and
  `docs/build/detection.md`.

### Fixed

- Report a cancelled process as cancelled even when it exits immediately after
  termination is requested.
- Build the privileged helper server as part of the library crate so Unix builds
  resolve protocol and validation items correctly.
- Reject a missing or non-numeric `--allow-uid` value in `lithium-privd` with a
  clear error instead of falling back to a sentinel value.

### Added

- PostgreSQL backend for the control plane next to SQLite: bounded connection
  pool, connect timeout, bounded retries with exponential backoff, libpq-style
  `sslmode` with certificate verification, advisory-locked migrations and
  automatic discard/reconnect of closed connections. Selected with
  `[database] backend`. Credentials come from a 0640 file or
  `LITHIUM_DATABASE_URL` and are redacted everywhere.
- Installer database step: interactive `[1] SQLite / [2] PostgreSQL` wizard
  (hidden password prompt, connectivity and schema verification) and
  non-interactive `--database sqlite|postgres`, `--db-path`,
  `--database-url-file` flags. Re-install keeps the existing backend.
- Verified logical snapshots for PostgreSQL backups and cross-backend data
  movement: schema version, row counts and SHA-256 checksum are checked before
  any restore. `lithium backup create` and `lithium backup restore` work for
  both backends; `.snapshot.json` restores into either backend.
- `lithium db status` and `lithium db migrate --to sqlite|postgres` with
  pre-migration backup, post-migration data verification and `--switch` to
  update the configuration file. The source database is never modified.
- `lithium doctor` now checks database reachability and schema version,
  PostgreSQL URL file permissions, Node.js/npm/Python availability and free
  disk space.
- PostgreSQL integration test suite (`crates/lithium-db/tests/backends.rs`) and
  `docs/database.md`.
- Long dashboard values (repository URLs, webhook secrets, hostnames, paths,
  release directories, audit details) are shown on one line with an ellipsis;
  the full text opens in a tooltip on hover or keyboard focus.
- Built-in dashboard **Guide** page (`/guide`) and written tutorial
  (`docs/guide/tutorial.md`) for first-time operators.
- Graphite and silver dashboard theme built from the Lithium brand artwork,
  with light/dark modes, overflow-safe layout for long values and improved
  responsive behaviour.
- Release workflow that builds x86_64 and ARM64 Linux tarballs with checksums
  when a `v*` tag is pushed.
- Initial workspace with `lithium-core`, `lithium-db`, `lithium-runtime`,
  `lithium-build`, `lithium-privd`, `lithiumd` and `lithium-cli`.
- Native systemd runtime with hardened per-application units, dedicated
  `lithium-<app>` users, persistent directories and optional cgroup v2 limits.
- Optional Podman/Docker runtimes for Railpack (0.x), Dockerfile and Compose
  deployments.
- Deployment engine with bounded build queue, state machine validation, bounded
  logs, health checks, automatic rollback and manual rollback.
- Embedded web dashboard (server-rendered HTML, embedded CSS/vanilla JS):
  overview, applications, deployment list/detail with live SSE logs, servers,
  domains, settings, password change and database backup.
- JSON API (`/api/v1`) with loopback CLI bearer token and session/CSRF
  authentication.
- Repository webhook receiver for GitHub/Gitea/GitLab push events with
  signature verification, branch filtering and replay protection.
- SQLite persistence with WAL, embedded migrations, serialized writes,
  `PRAGMA integrity_check`, `VACUUM INTO` backups and offline restore.
- `lithium` CLI: status, doctor, install/uninstall, config validation, app
  management, env/domain management, deployments, backups.
- Optional Caddy integration: one managed Caddyfile, validation with
  `caddy validate`, reload through the loopback admin API, static file serving,
  domain rollback on failed reload.
- Documentation set (architecture, privileged helper, security, deployment
  strategies, installation, development, operations, API, ADRs), systemd units,
  tmpfiles configuration, Makefile, GitHub Actions CI and an idle-memory
  measurement script.

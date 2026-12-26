# Architecture overview

Lithium is a Rust workspace with seven crates:

```text
                 browser / curl / lithium CLI
                              |
                       HTTP 127.0.0.1:8080
                              |
                     +------------------+
                     |     lithiumd     |  unprivileged user "lithium"
                     |  dashboard / API |  SQLite + files in /var/lib/lithium
                     |  deploy engine   |
                     +--------+---------+
                              | Unix socket, JSON frames, SO_PEERCRED
                     +--------v---------+
                     |  lithium-privd   |  root, fixed operations only
                     +--------+---------+
                              |
        /etc/systemd/system/lithium-app-*.service
        /etc/lithium/apps/*.env, /etc/lithium/caddy/Caddyfile
        /var/lib/lithium/apps/<id>/{releases,data,config}
```

## Crates

| Crate | Responsibility |
| ----- | -------------- |
| `lithium-core` | Domain model, configuration, validation, path layout, resource detection, deployment state machine. |
| `lithium-db` | SQLite (rusqlite, bundled) and PostgreSQL (postgres + native-tls) backends behind one `Database` handle: migrations, CRUD for apps, deployments, users, sessions, env vars, domains, volumes, audit events, webhook secrets and deliveries, backups and logical snapshots. |
| `lithium-runtime` | `RuntimeProvider` trait and adapters: `SystemdProvider` (native units through the privileged helper), `PodmanProvider`, `DockerProvider`. |
| `lithium-build` | Repository checkout, strategy detection/build (native, static, Railpack, Dockerfile, Compose), managed Caddyfile, deployment engine, build queue, rollback, logging. |
| `lithium-privd` | Protocol types, server loop, Unix socket client, `PrivilegedOps` trait and `MockOps` for tests. |
| `lithiumd` | Tokio/Axum HTTP server: JSON API, server-rendered dashboard, sessions, CSRF, webhooks, SSE log streaming, security headers. |
| `lithium-cli` | Clap-based `lithium` CLI, minimal std `TcpStream` HTTP client, install/uninstall/doctor for Linux. |

## Process model

- `lithiumd` is a single multithreaded process. Tokio worker threads default to
  `worker_threads = 2`. Deployments run in `tokio::task::spawn_blocking`; builds
  are bounded by the queue capacity (`64`) and `build_concurrency`.
- `lithium-privd` is a single-threaded accept loop that spawns one short-lived
  thread per connection (max 8 concurrent). It runs as root under
  `lithium-privd.socket` activation.
- Applications run as separate system users (`lithium-<app>`) under systemd or
  as containers under Podman/Docker.

## File layout

```text
/var/lib/lithium/
  lithium.db                                   SQLite database (WAL); not used with PostgreSQL
  apps/<app-id>/releases/<deployment-id>/       immutable release directories
  apps/<app-id>/current -> releases/<id>        symlink switched after health passes
  apps/<app-id>/data/                           persistent application data
  apps/<app-id>/config/                         generated configuration
  builds/                                       temporary build roots (cleaned)
  logs/deployments/<deployment-id>.log          bounded deployment logs (2 MiB)
  logs/apps/<app-id>.log                        runtime log excerpts where available
  backups/lithium-YYYYMMDD-HHMMSS.db            SQLite VACUUM INTO backups
  backups/lithium-YYYYMMDD-HHMMSS.snapshot.json PostgreSQL logical snapshots
  backups/pre-migrate-<timestamp>.snapshot.json written before db migrate
/etc/lithium/
  config.toml                                   daemon configuration
  secrets/                                      protected secret files
  apps/<app-id>.env                             runtime environment written by privd
  caddy/Caddyfile                               managed reverse-proxy config
/etc/systemd/system/lithiumd.service
/etc/systemd/system/lithium-privd.service
/etc/systemd/system/lithium-privd.socket
/etc/systemd/system/lithium-app-<app-id>.service
/run/lithium/
  privd.sock                                    helper socket (root:lithium 0660)
  cli.token                                     CLI bearer token (0600)
```

## Deployment state machine

```text
queued -> preparing -> cloning -> detecting -> building -> deploying
       -> starting -> health_checking -> successful
                                       \-> failed (automatic rollback of the previous release)
Any active state -> cancelled (on request)
failed with a previous release -> rolling_back -> successful | failed
```

Transitions are validated in `lithium_core::state::transition`; skipping steps
is rejected. Static deployments skip `starting`/`health_checking`; Compose
deployments run `compose up` during `deploying` and verify container health.

The current release symlink is switched only after the new process or
container passes its health check. Startup uses
`ExecStart=/bin/sh -c "<escaped command>"` with environment variables in the
application's env file. `WorkingDirectory` is the concrete release directory.

If the new release fails to start or fails health checks, the engine records
the failure, restores the previous release and restarts it, and records the
outcome. Manual rollback creates a new deployment record with trigger
`rollback` and the previous successful release.

## Builds and logs

- Builds clone the repository (shallow, branch or exact commit SHA) into
  `<data>/builds/...` as the unprivileged daemon user, never as root.
- The build environment is cleaned and only includes variables scoped for
  builds.
- When `systemd-run --user --scope` is available, build commands run inside a
  transient scope with memory and CPU limits; otherwise Lithium logs an explicit
  warning and applies timeouts and cancellation only.
- Deployment logs are written through a bounded `LogSink` (2 MiB per
  deployment; oldest bytes are replaced by a truncation marker). The dashboard
  streams active logs with SSE and falls back to polling for terminal
  deployments.
- Retention keeps the last 50 deployment records and the last 4 release
  directories per application.

## Database

Two interchangeable backends behind `lithium_db::Database`, selected by
`[database] backend`:

- **SQLite** (default): WAL mode, foreign keys, 5 second busy timeout. One
  serialized writer connection; reads use a small pool (maximum 4). Migrations
  are embedded and applied idempotently at startup; `PRAGMA integrity_check`
  runs before serving. Backups use `VACUUM INTO`.
- **PostgreSQL**: bounded pool (default 4 connections), connect timeout,
  bounded connection retry with exponential backoff, libpq-style `sslmode` with
  certificate verification (`verify-ca`/`verify-full`, optional `sslrootcert`),
  advisory-locked migrations, closed-connection detection and reconnect. The
  URL is read from a 0640 file or `LITHIUM_DATABASE_URL` and is redacted in
  every output.

Logical snapshots (JSON with schema version, counts and a SHA-256 checksum)
back up PostgreSQL, move data between backends (`lithium db migrate`) and are
verified before every restore. See [database.md](../database.md).

## Reverse proxy (optional)

Caddy integration is disabled by default. When enabled, domains are collected
from the database, a single Caddyfile is rendered, validated with `caddy
validate`, installed through `lithium-privd` and reloaded through Caddy's
loopback admin API. Native/container apps are proxied to `127.0.0.1:<port>`;
static apps are served with `root * <data>/apps/<id>/current` and `file_server`.

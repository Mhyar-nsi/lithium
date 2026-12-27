# Lithium

<p align="center">
  <img src="docs/assets/branding/logo.png" alt="Lithium — lightweight deployment platform" width="840">
</p>

[![CI](https://github.com/Mhyar-nsi/lithium/actions/workflows/ci.yml/badge.svg)](https://github.com/Mhyar-nsi/lithium/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust 1.89+](https://img.shields.io/badge/rust-1.89%2B-orange.svg)](rust-toolchain.toml)

**A lightweight, self-hosted deployment and server-management platform, written in Rust.**

Lithium turns a small Linux server into a simple PaaS: connect a Git repository,
let Lithium build and run it, get HTTPS domains, logs, health checks and
rollbacks from one embedded web dashboard and one CLI. It is designed to stay
small and predictable: a single unprivileged daemon (`lithiumd`), one tiny root
helper (`lithium-privd`) and a matching `lithium` CLI.

> **Platform:** Linux with systemd (Ubuntu 22.04+/Debian 12+, x86_64 or ARM64).
> The workspace builds and tests on Windows/macOS for development, but the
> daemon and helper only run on Linux.

## Why Lithium?

- **One small Rust daemon.** No Node.js, no Python, no JVM, no external
  database, no message queue. The dashboard is server-rendered HTML with an
  embedded vanilla JS bundle.
- **Native systemd first.** Ordinary applications run as hardened systemd units
  under dedicated users, with cgroup v2 limits and no container runtime needed.
- **Optional containers.** Podman or Docker can be used for Railpack,
  Dockerfile and multi-service Compose deployments.
- **Safe by default.** Loopback-only binding, Argon2id passwords, server-side
  sessions, CSRF protection, strict security headers, no secret values in
  responses, signed webhooks with replay protection.
- **No telemetry.** Lithium makes no outgoing connections except the ones you
  configure (Git clone, ACME, container registries).
- **MIT licensed.** Small codebase, straightforward to audit and extend.

## Features

| Area | What you get |
| ---- | ------------ |
| **Runtimes** | Native systemd (preferred), optional Podman and Docker |
| **Strategies** | `native`, `static`, `dockerfile`, `compose`, `railpack` (0.x) |
| **Deployments** | Bounded build queue, state machine, live logs, cancellation, timeouts |
| **Reliability** | Health checks (HTTP path / TCP port), automatic rollback, manual rollback |
| **Persistence** | SQLite (WAL, embedded migrations) or PostgreSQL (pooled, TLS, advisory-locked migrations); verified backups, offline restore, backend migration |
| **Dashboard** | Overview, apps, env vars, domains, volumes, deployments with live SSE logs, servers, settings |
| **API** | JSON API under `/api/v1` with loopback bearer token or session cookie + CSRF |
| **Webhooks** | GitHub / Gitea / GitLab push events, HMAC/token verification, branch filter, replay protection |
| **Reverse proxy** | Optional Caddy integration: one managed Caddyfile, validate + reload via admin API |
| **CLI** | `status`, `doctor`, `install`/`uninstall`, `db status`/`db migrate`, app + env + domain + deployment + backup commands |
| **Security** | Argon2id, sessions, CSRF, CSP/no-store headers, strict helper protocol, hardened units |

## Architecture

```text
                 browser / curl / lithium CLI
                              |
                       HTTP 127.0.0.1:8080
                              |
                     +------------------+
                     |     lithiumd     |  unprivileged user "lithium"
                     |  dashboard / API |  SQLite or PostgreSQL + files
                     |  deploy engine   |
                     +--------+---------+
                              | Unix socket, length-prefixed JSON, SO_PEERCRED
                     +--------v---------+
                     |  lithium-privd   |  root, fixed operations only
                     +--------+---------+
                              |
        /etc/systemd/system/lithium-app-*.service
        /etc/lithium/caddy/Caddyfile
        /var/lib/lithium/apps/<id>/{releases,data,config/environment}
```

- **`lithiumd`** runs the web dashboard, JSON API, auth, webhooks and the
  deployment engine. It never runs as root.
- **`lithium-privd`** exposes a closed set of typed, fixed-path operations over
  a Unix socket (install/remove units, start/stop, env files, Caddyfile, app
  users). It refuses arbitrary commands, paths or unit content.
- **`lithium`** is the CLI. It authenticates with a 0600 token in the runtime
  directory and also provides `install`, `uninstall` and `doctor`.

Workspace crates: `lithium-core`, `lithium-db`, `lithium-runtime`,
`lithium-build`, `lithium-privd`, `lithiumd`, `lithium-cli`.

## Quick start (Linux, systemd host)

Requirements: Linux with systemd, root access for installation, Rust (1.89+;
the pinned toolchain is used automatically). `git` is required for repository
deployments. Optional: Caddy, Podman/Docker, Railpack 0.x.

```bash
# 1. Build
cargo build --workspace --release

# 2. Install (binaries, system user, directories, units, database choice)
#    On a terminal this opens a wizard: [1] SQLite (default) or [2] PostgreSQL.
sudo ./target/release/lithium install
# Non-interactive:
# sudo ./target/release/lithium install --database sqlite
# sudo ./target/release/lithium install --database postgres --database-url-file /root/lithium-db-url

# 3. Check
sudo lithium doctor
lithium status
```

`lithium install` copies `lithium`, `lithiumd` and `lithium-privd` to
`/usr/local/bin`, creates the `lithium` system user and the
`/etc/lithium` + `/var/lib/lithium` + `/run/lithium` layout, writes
`/etc/lithium/config.toml` if missing, installs the systemd units and enables
`lithium-privd.socket` and `lithiumd.service`.

The dashboard binds to **`127.0.0.1:8080`** by default. Open it through an SSH
tunnel, then create the first administrator at `/setup`:

```bash
ssh -L 8080:127.0.0.1:8080 <user>@<server>
# browse to http://127.0.0.1:8080/setup
```

For public access, put a TLS reverse proxy in front, set `allow_public_bind =
true` and `cookie_secure = true`, and optionally enable Lithium's own Caddy
integration for application domains.

## Learn Lithium

New to Lithium? The dashboard has a built-in **Guide** page (`/guide`) with a
step-by-step walkthrough: install, create an application, deploy and read the
log, set secret environment variables, add a domain with HTTPS, connect a
webhook, roll back and restore a backup. The same material, with more detail
and explanations, is in the [tutorial](docs/guide/tutorial.md).

## Using the CLI

```bash
# Status and diagnostics
lithium status
lithium doctor
lithium config validate

# Applications
lithium app list
lithium app create --name "My API" \
  --repo https://github.com/you/api.git \
  --branch main \
  --strategy native \
  --start-command "./server --port \$PORT" \
  --port 3000 \
  --health-path /healthz \
  --memory-max-mb 512 --cpu-quota-percent 100
lithium app deploy <id> --watch
lithium app show <id>
lithium app logs <id> --lines 200
lithium app restart <id>
lithium app rollback <id> <deployment-id>
lithium app delete <id> --yes

# Configuration
lithium app env set <id> DATABASE_URL postgres://... --secret --scope runtime
lithium app env list <id>
lithium app domains add <id> app.example.com
lithium app webhook <id>          # webhook URL and secret
lithium app webhook-rotate <id>

# Deployments and backups
lithium deployments list --app <id>
lithium deployments logs <deployment-id>
lithium deployments cancel <deployment-id>
lithium backup create
sudo systemctl stop lithiumd && lithium backup restore <file> --yes && sudo systemctl start lithiumd

# Database backend status and migration (daemon stopped)
lithium db status
sudo systemctl stop lithiumd && sudo lithium db migrate --to postgres \
  --url-file /etc/lithium/secrets/database-url --switch && sudo systemctl start lithiumd
```

The CLI reads the bearer token from `<run_dir>/cli.token` (mode 0600, created
by `lithiumd`). Run it as root or as the `lithium` service user, or pass
`--config <path>`.

## Deployment strategies

| Strategy | How it works | Runtime |
| -------- | ------------ | ------- |
| `native` | Checkout, optional build command, start command supervised by systemd | systemd |
| `static` | Build, copy `output_dir` into an immutable release, serve with Caddy `file_server` | — (needs Caddy for HTTP) |
| `dockerfile` | `podman`/`docker build` with optional build args and target stage | podman/docker |
| `compose` | Validate a supported Compose subset, then `compose up -d` | podman/docker |
| `railpack` | Railpack (0.x) detects the project and builds an OCI image | podman/docker |

Container strategies are rejected when `runtime = "systemd"`. See
[docs/deployment/native.md](docs/deployment/native.md) and the other strategy
guides in [docs/deployment/](docs/deployment/native.md).

### What a deployment does

1. Queue the deployment (bounded queue, `build_concurrency` workers).
2. Clone the repository at the branch or exact commit.
3. Detect the project and run the build in a clean environment as the
   unprivileged daemon user (optionally in a `systemd-run --user --scope` with
   memory/CPU limits).
4. Copy sources or the static output into an immutable release directory.
5. Write env files, install the hardened unit or container configuration,
   start it and wait for the health check.
6. Switch the `current` symlink only after success and reload Caddy if enabled.
7. On failure, restore the previous release automatically. Logs are kept at
   `<data>/logs/deployments/<id>.log` (bounded to 2 MiB).

## Web dashboard

The dashboard is embedded in the binary (Maud templates + one CSS file + one
vanilla JS file; CSP allows scripts from `self` only).

- **Overview** — host, CPU/memory/disk, runtime availability, helper status,
  recent deployments.
- **Applications** — create/edit, start/stop/restart, deploy, live logs, env
  variables (secrets masked), domains, volumes, webhook secret/rotation,
  rollback to any listed deployment.
- **Deployments** — searchable list, detail page with live SSE log stream and
  cancel/rollback actions.
- **Servers** — runtime and privileged-helper status.
- **Domains** — all configured domains in one place.
- **Guide** — built-in tutorial with the first-deployment steps, strategy
  overview, CLI cheat sheet and troubleshooting notes.
- **Settings** — change password, create a database backup, view audit events.

The interface uses a graphite and silver theme that matches the Lithium brand
artwork, with light and dark modes (a toggle is in the sidebar).

## Configuration

`/etc/lithium/config.toml` (see [packaging/config.toml](packaging/config.toml)):

```toml
bind = "127.0.0.1:8080"
data_dir = "/var/lib/lithium"
etc_dir = "/etc/lithium"
run_dir = "/run/lithium"

worker_threads = 2
build_concurrency = 1
build_memory_mb = 1024
build_cpu_quota_percent = 100
build_timeout_secs = 1800

cookie_secure = false
# public_url = "https://lithium.example.com"

[caddy]
enabled = false
config_path = "/etc/lithium/caddy/Caddyfile"
admin_url = "http://127.0.0.1:2019"
caddy_path = "caddy"
# acme_email = "admin@example.com"
```

Environment overrides: `LITHIUM_BIND`, `LITHIUM_DATA_DIR`, `LITHIUM_ETC_DIR`,
`LITHIUM_RUN_DIR`, `LITHIUM_DB_PATH`, `LITHIUM_DATABASE_BACKEND`,
`LITHIUM_DATABASE_URL`, `LITHIUM_DATABASE_URL_FILE`,
`LITHIUM_POSTGRES_MAX_CONNECTIONS`, `LITHIUM_WORKER_THREADS`,
`LITHIUM_BUILD_CONCURRENCY`, `LITHIUM_COOKIE_SECURE`,
`LITHIUM_ALLOW_PUBLIC_BIND`, `LITHIUM_LOG`. Full reference:
[docs/installation/linux.md](docs/installation/linux.md#configuration-reference).
Database backends, TLS, migration and backups:
[docs/database.md](docs/database.md).

## Repository webhooks

Enable automatic deployments on push:

1. Run `lithium app webhook <id>` to get the URL and secret.
2. Add a webhook in GitHub/Gitea (`Content type: application/json`, secret =
   Lithium webhook secret, push events) or GitLab (secret token = Lithium
   webhook secret).
3. Pushes to the configured branch queue a deployment.

Requests must carry a valid `X-Hub-Signature-256`/`X-Gitea-Signature`
(HMAC-SHA256 over the raw body) or `X-Gitlab-Token`. Delivery IDs are recorded
so replays are ignored. Non-push events and other branches are ignored with
`200`.

## Security

- The dashboard/API binds to loopback unless `allow_public_bind = true`.
- `lithiumd` runs as user `lithium`; only `lithium-privd` runs as root, behind a
  peer-credential-checked Unix socket and a closed operation set.
- Applications run as `lithium-<app>` users under hardened units
  (`NoNewPrivileges`, `ProtectSystem=strict`, `ProtectHome`, `PrivateTmp`,
  empty capability set, restrictive `ReadWritePaths`, optional cgroup v2
  limits).
- Secret environment values are never returned by the API or rendered in HTML.
- Every response sends `X-Content-Type-Options`, `X-Frame-Options`,
  `Referrer-Policy`, `Content-Security-Policy`, `Permissions-Policy` and
  `Cache-Control: no-store` (unless set by a handler); HSTS is added for HTTPS
  requests.
- Audit events record logins, management actions, webhook rejections and
  backups.

Details: [docs/architecture/security.md](docs/architecture/security.md) and
[SECURITY.md](SECURITY.md).

## Resource use

The idle memory target for `lithiumd` is about 40 MiB RSS. Run the benchmark on
a Linux host to measure the binary you built:

```bash
./scripts/bench-idle.sh
```

It starts `lithiumd` with temporary directories on a loopback port, waits for
`/health`, sleeps an idle period (default 10 s) and prints `VmRSS`, thread count
and open file descriptors. Record the host kernel, architecture and commit with
any number you publish.

**Preview measurement** (Alpine Linux 3.24.3 / musl, x86_64, Linux 6.18 WSL2
kernel, release build, no applications configured, helper not running,
10 s idle): **VmRSS 6,868 kB (~6.7 MiB), 3 threads, 15 open file descriptors**.
This is well below the 40 MiB target. Results vary with libc, kernel and
configuration; measure on your target distribution.

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Tests do not require root or systemd: runtime and privilege boundaries are
covered with an in-memory `MockOps` implementation. The daemon router is tested
in-process with a temporary SQLite database (`crates/lithiumd/tests/http_api.rs`).
See [CONTRIBUTING.md](CONTRIBUTING.md) and
[docs/development/setup.md](docs/development/setup.md).

## Documentation

- [Tutorial: deploy your first application](docs/guide/tutorial.md)
- [Architecture overview](docs/architecture/overview.md)
- [Privileged helper protocol](docs/architecture/privileged-helper.md)
- [Security model](docs/architecture/security.md)
- [Linux installation and configuration](docs/installation/linux.md)
- [Deployment strategies](docs/deployment/native.md)
- [Application databases and services](docs/deployment/application-services.md)
- [HTTP API reference](docs/api.md)
- [Operations runbook](docs/operations/runbook.md)
- [Acceptance testing](docs/testing/acceptance.md)
- [Access from a Windows host](docs/testing/windows-host-access.md)
- [Development setup](docs/development/setup.md)
- [Architecture decision records](docs/adr/0001-native-systemd-first.md)
- [Changelog](CHANGELOG.md)

## Brand assets

<p align="center">
  <img src="docs/assets/branding/emblem.png" alt="Lithium layered L emblem" width="320">
</p>

The layered **L** emblem and the graphite/silver palette are the visual identity
of the project and are used by the dashboard theme. Both images live in
[`docs/assets/branding/`](docs/assets/branding/):

- [logo.png](docs/assets/branding/logo.png) — logo with wordmark for banners and documents
- [emblem.png](docs/assets/branding/emblem.png) — standalone emblem on a light background

## Contributing

Contributions are welcome: bug reports, documentation fixes, tests and focused
pull requests. Please read [CONTRIBUTING.md](CONTRIBUTING.md) and
[CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) first. Report security issues privately
as described in [SECURITY.md](SECURITY.md).

## License

MIT © Mhyar-nsi. See [LICENSE](LICENSE).

## Website

The official website lives in a separate repository,
[Mhyar-nsi/lithium-website](https://github.com/Mhyar-nsi/lithium-website), and is
linked here as a Git Submodule at `website/`. A normal clone does not download
it. Use `git clone --recurse-submodules` if you want the website source.

GitHub Actions builds the pinned Submodule commit and publishes it to
<https://mhyar-nsi.github.io/lithium/> through
`.github/workflows/deploy-pages.yml`. To update the site, push a commit in the
website repository, then update the pointer here:

```bash
git submodule update --remote website
git add website
git commit -m "chore: update website"
git push
```

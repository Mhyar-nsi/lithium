# Lithium

Lithium is a lightweight, self-hosted deployment and server-management platform.
One small Rust daemon (`lithiumd`) runs a web dashboard, a JSON API, a bounded
deployment queue and runtime adapters for systemd, Podman and Docker. A separate
minimal privileged helper (`lithium-privd`) performs the few root operations
that are unavoidable on a Linux host. A matching CLI (`lithium`) talks to the
daemon over loopback.

Lithium is Linux-first: Ubuntu 22.04+/Debian 12+ on x86_64 or ARM64. The
workspace also compiles and its tests run on Windows for development, but the
daemon and helper only run on Linux with systemd.

## Features

- **Native systemd runtime (preferred)** — applications run as dedicated
  `lithium-<app>` users under hardened units (`NoNewPrivileges`, strict
  `ProtectSystem`, `PrivateTmp`, `ReadWritePaths`, optional cgroup v2 limits).
- **Optional container runtimes** — Podman or Docker for Railpack, Dockerfile and
  Compose strategies; no container socket is exposed to applications.
- **Deployment state machine** — clone, detect, build, deploy, start, health
  check; logs are streamed to the dashboard and stored in bounded files.
- **Automatic rollback** — failed health checks restore the previous release;
  manual rollbacks create a new deployment record.
- **Bounded build queue** — at most `build_concurrency` builds run at once, with
  per-build timeouts, cancellation and optional systemd-scope resource limits.
- **SQLite persistence** — WAL mode, embedded migrations, serialized writer,
  `VACUUM INTO` backups and an offline restore command.
- **Embedded web dashboard** — server-rendered HTML with a small vanilla JS
  bundle; no Node.js, npm, React or external CDNs at build or run time.
- **Secure defaults** — Argon2id passwords, server-side sessions, CSRF
  protection, loopback-only binding, strict security headers and signed
  repository webhooks.
- **Repository webhooks** — GitHub, Gitea and GitLab push events with HMAC/token
  verification, branch filtering and delivery-id replay protection.
- **No telemetry** — no analytics, no external calls except those you configure
  (repository clone, ACME, container registries).

## Repository layout

```text
crates/
  lithium-core/    domain model, validation, configuration, paths, state machine
  lithium-db/      SQLite persistence, migrations, backups
  lithium-runtime/ systemd, Podman and Docker adapters
  lithium-build/   build strategies, compose, Caddy, deployment engine
  lithium-privd/   privileged helper, protocol, Unix socket client, mock
  lithiumd/        daemon: HTTP API, dashboard, auth, webhooks
  lithium-cli/     `lithium` CLI
web/static/        embedded CSS and JS assets
packaging/         systemd units, tmpfiles and default config
docs/              architecture, deployment, installation, development, ADRs
scripts/           helper scripts (idle-memory measurement)
```

## Quick start (Linux, systemd host)

Requirements: Linux with systemd, root access for installation, Rust toolchain
to build from source. Git is required to deploy repositories; Caddy, Podman,
Docker and Railpack are optional.

```bash
cargo build --workspace --release
sudo ./target/release/lithium install
```

`lithium install` copies the three binaries to `/usr/local/bin`, creates the
`lithium` system user and directory layout, installs the systemd units and a
default `/etc/lithium/config.toml`, then enables and starts
`lithium-privd.socket` and `lithiumd.service`.

The dashboard binds to `127.0.0.1:8080` by default. Open it through an SSH
tunnel, then create the first administrator at `/setup`:

```bash
ssh -L 8080:127.0.0.1:8080 <user>@<server>
# browse to http://127.0.0.1:8080/setup
```

Check the installation at any time:

```bash
sudo lithium doctor
lithium status
```

## CLI overview

```text
lithium status                     daemon, host and runtime status (JSON)
lithium doctor                     host prerequisites and daemon health
lithium config validate            validate the effective configuration
lithium install [--no-start]       install units, directories, config and binaries
lithium uninstall [--purge] [--yes] remove services; keep data unless --purge
lithium app list
lithium app create --name "My App" --repo https://github.com/you/app.git \
    --strategy native --start-command "./server --port $PORT"
lithium app deploy <id> [--watch]
lithium app show <id>
lithium app start|stop|restart <id>
lithium app logs <id> [--lines N]
lithium app rollback <id> <deployment-id>
lithium app delete <id> [--yes]
lithium app env list|set|unset ...
lithium app domains list|add|delete ...
lithium app webhook <id> | webhook-rotate <id>
lithium deployments list|show|logs|cancel ...
lithium backup create | backup restore <file> [--yes]
```

The CLI authenticates with the bearer token in `<run_dir>/cli.token` (mode
0600, created by `lithiumd`). Run it as root or as the `lithium` user. Use
`--config <path>` for a non-default configuration file.

## Deployment strategies

| Strategy   | How it works                                                        | Runtime |
| ---------- | ------------------------------------------------------------------- | ------- |
| `native`   | Checkout, optional build command, start command under systemd       | systemd |
| `static`   | Build, copy `output_dir` into an immutable release, serve via Caddy | — (needs Caddy for HTTP) |
| `dockerfile` | `podman`/`docker` build with optional build args and target stage | podman/docker |
| `compose`  | `compose up -d` from the repository's Compose file                  | podman/docker |
| `railpack` | Railpack detects and builds an OCI image, then runs it              | podman/docker |

See [docs/deployment/](docs/deployment/native.md) for each strategy. Container
strategies are rejected when the runtime is set to `systemd`.

## Security model

- The dashboard and API bind to loopback unless `allow_public_bind = true` is
  set explicitly. Put a TLS reverse proxy (for example Caddy) in front and set
  `cookie_secure = true`.
- `lithiumd` runs as the unprivileged `lithium` user. Only `lithium-privd` runs
  as root. The helper accepts connections only from root or the configured UID
  and exposes a fixed, versioned set of operations — never arbitrary commands or
  paths.
- Applications run as their own system users (`lithium-<app>`) with separated
  data directories. Secrets are never rendered in the UI or returned by the API.
- Webhook payloads must carry a valid HMAC-SHA256 signature (GitHub/Gitea) or
  secret token (GitLab); delivery IDs are recorded to reject replays.
- Deleting an application removes its unit/container and configuration but
  keeps persistent data directories and repositories.

See [docs/architecture/security.md](docs/architecture/security.md) and
[SECURITY.md](SECURITY.md).

## Resource use

The idle memory target for `lithiumd` is about 40 MiB RSS. This repository does
not publish a measured figure. On a Linux host, build the release binaries and
run `scripts/bench-idle.sh`; it starts `lithiumd` with temporary directories on
a loopback port and reports the RSS after an idle period. See
[docs/operations/runbook.md](docs/operations/runbook.md#measuring-idle-memory).

## Documentation

- [Architecture overview](docs/architecture/overview.md)
- [Privileged helper protocol](docs/architecture/privileged-helper.md)
- [Security model](docs/architecture/security.md)
- [Linux installation and configuration](docs/installation/linux.md)
- [Deployment strategies](docs/deployment/native.md)
- [HTTP API reference](docs/api.md)
- [Development setup](docs/development/setup.md)
- [Operations runbook](docs/operations/runbook.md)
- [Architecture decision records](docs/adr/0001-native-systemd-first.md)

## Development

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

Tests do not require root or systemd: privilege and runtime boundaries are
covered with an in-memory `MockOps` implementation. See
[CONTRIBUTING.md](CONTRIBUTING.md) and
[docs/development/setup.md](docs/development/setup.md).

## License

MIT © Mhyar-nsi. See [LICENSE](LICENSE).

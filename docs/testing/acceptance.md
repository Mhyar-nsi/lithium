# Acceptance testing

The acceptance suite deploys real applications through Lithium and checks real
services and HTTP behavior on a disposable Linux host. Unit tests use
`MockOps`; this suite uses the installed `lithiumd`, `lithium-privd` and
`lithium` binaries together with systemd, Docker and user-managed services.

## What the runner does

`tests/acceptance/run-acceptance.sh`:

1. Checks required commands, root access, `lithium doctor`, Docker access for
   the `lithium` service user and free TCP ports.
2. Starts its own PostgreSQL and MongoDB containers from
   `tests/fixtures/integration/host-services/compose.yaml` with random
   passwords.
3. Creates Git repositories from the fixtures and serves them on loopback with
   `tests/acceptance/git-http-server.py`.
4. Deploys applications through the `lithium` CLI and runs HTTP checks. It
   also verifies port exposure, secret masking and log redaction, application
   user isolation, dependency outage recovery, and optional rollback paths.
5. Removes only its own applications (`lithium-acceptance-*`), its own Docker
   Compose project, its own volumes and images, and its work directory. It
   never runs a global Docker prune.

## Requirements

- A disposable Linux host with systemd and an installed current Lithium
  release (`lithium`, `lithiumd`, `lithium-privd`).
- Root access (the CLI, helper and app user checks need it).
- Docker with the Compose plugin. The `lithium` service user must be able to
  run `docker info` (for example membership in the `docker` group, then
  `systemctl restart lithiumd`).
- `git`, `curl`, `python3`, and the build tools used by native fixtures: Go,
  Python 3 with `venv`/`pip`, and Node.js/npm for container builds. Base images
  and dependencies need network access on first use.
- Free loopback ports (defaults: apps 4400–4405, host PostgreSQL 15442 and
  15444, MongoDB 27028, fixture Git HTTP 19418) and the Docker bridge gateway
  address (default `172.17.0.1`).
- Disk space: about 4 GiB free for all options; Lithium requires at least
  1 GiB free before a build. On a small disk, run the matrix/Dockerfile and
  rollback groups in separate invocations as shown below.

## Usage

```bash
# Core checks: Node Compose, Go native, Python native, static release,
# isolation, secret masking and dependency recovery
sudo tests/acceptance/run-acceptance.sh

# Optional groups
sudo tests/acceptance/run-acceptance.sh --include-matrix --include-dockerfile
sudo tests/acceptance/run-acceptance.sh --include-rollback

# Everything on a host with enough free disk
sudo tests/acceptance/run-acceptance.sh \
  --include-matrix --include-dockerfile --include-rollback
```

| Option | Effect |
| ------ | ------ |
| `--include-matrix` | Deploy the six-service Compose project (MariaDB, MongoDB, Redis, RabbitMQ, NATS, MinIO) and run `/matrix/check` |
| `--include-dockerfile` | Deploy the Go Dockerfile fixture on Docker using the host PostgreSQL bridge endpoint |
| `--include-rollback` | Deploy a Go app, push a failing commit, verify automatic rollback, then verify manual rollback |
| `--no-recovery` | Skip PostgreSQL/MongoDB stop-start and persistence checks |
| `--keep` | Keep resources and print cleanup commands |
| `-h`, `--help` | Show usage |

Environment overrides: `ACCEPTANCE_PORT_BASE`, `ACCEPTANCE_HOST_PG_PORT`,
`ACCEPTANCE_HOST_PG_DOCKER_PORT`, `ACCEPTANCE_HOST_MONGO_PORT`,
`ACCEPTANCE_HOST_PG_GATEWAY`, `ACCEPTANCE_GIT_PORT`, `ACCEPTANCE_WORK_DIR`
and `LITHIUM_BIN`.

The runner prints `PASS`/`FAIL` lines and a final summary, and exits non-zero if
any check fails. With `--keep`, the work directory contains deployment logs
and a root-only `secrets.env`; do not share it.

## Verified run

Environment: Ubuntu 26.04.1 VM, kernel `7.0.0-56-generic` x86_64, 2 vCPU,
7 GiB RAM, 19 GiB disk, systemd, Docker 29.1.3, SQLite control plane.
Service versions from the run: PostgreSQL 16.16, MariaDB 11.4.14,
MongoDB 7.0.16, Redis 7, RabbitMQ 3.13, NATS 2.10.24, MinIO
2025.7.23 (pinned `bitnamilegacy/minio` image).

| Invocation | Result |
| ---------- | ------ |
| `--include-matrix --include-dockerfile` | `PASS=70 FAIL=0` |
| `--include-rollback` | `PASS=61 FAIL=0` |

The two groups were run separately because the 19 GiB test VM did not have
enough free disk for the rollback build after the matrix volumes and images
were active. Both groups exercised the same core, isolation, secret masking
and recovery checks successfully. A single all-options run was not completed
on that VM.

Manual checks that complement the runner:

- Static HTTP serving through Caddy was verified separately by temporarily
  enabling Caddy, adding a domain for the static fixture, and requesting
  `index.html`, `app.js`, `styles.css` (HTTP 200) and a missing path (HTTP 404)
  on the VM. The original disabled Caddy configuration and placeholder
  Caddyfile were restored afterwards. The runner itself verifies static release
  artifacts only.
- The PostgreSQL control-plane backend was verified with the isolated ignored
  test suite (3 passed, 0 failed) against `lithium-acceptance-pg-test`. See
  [database](../database.md#verification).
- Windows-host HTTP and TCP checks are recorded in
  [Windows host access](windows-host-access.md).
- `lithium backup create` produced a valid SQLite backup on the live test
  instance. Backup restore and migrations are covered by the ignored backend
  tests.

## Not covered on the acceptance VM

- **Railpack strategy**: not run. The `railpack` binary was not installed on
  the VM and `lithium doctor` reported a warning. Install Railpack 0.x to test
  that strategy.
- **Live PostgreSQL control plane**: the acceptance VM kept its existing
  SQLite control plane. PostgreSQL was verified through the isolated backend
  test container, not by switching the live instance.
- **Windows browser UI**: checks from Windows used PowerShell HTTP and TCP
  requests, not a visual browser inspection. Use an SSH tunnel for the
  loopback-only dashboard.
- **Podman runtime**: only the Docker runtime was exercised.

## Fixtures and manual testing

See [`tests/fixtures/integration/README.md`](../../tests/fixtures/integration/README.md)
for fixture endpoints, Compose variables, images and manual deployment notes.
Application databases and services are described in
[Application databases and services](../deployment/application-services.md).

# Compose deployments

The `compose` strategy deploys a multi-service project from a Compose file in
the repository using `podman compose` or `docker compose` (selected by the
configured runtime).

## Requirements

- `runtime` is `podman` or `docker`; `systemd` is rejected for container
  strategies.
- The repository must contain one of `compose.yaml`, `compose.yml`,
  `docker-compose.yml` or `docker-compose.yaml` at the repository root (or in
  `base_dir`).
- The Compose CLI plugin must be available to the `lithium` service user.
- When using the Docker runtime, the `lithium` service user needs access to
  the Docker daemon (for example membership in the `docker` group, followed by
  `systemctl restart lithiumd`). Verify as that user:
  `runuser -u lithium -- docker info`. With Podman, check the user's rootless
  Podman configuration. Lithium never exposes the engine socket to
  applications.

## Supported Compose subset

Lithium validates the Compose file strictly and reports unsupported keys as
errors instead of silently dropping them.

- Top-level keys: `version`, `name`, `services`, `volumes`, `networks`
  (`x-` extension keys are ignored).
- Service keys: `image`, `build` (`context`, `dockerfile`, `args`, `target`),
  `environment`, `env_file`, `ports`, `expose`, `volumes`, `networks`,
  `depends_on`, `healthcheck` (`test`, `interval`, `timeout`, `retries`,
  `start_period`, `disable`), `restart`, `deploy.resources.limits`
  (`cpus`, `memory`, `pids`), `command`, `entrypoint`, `working_dir`, `labels`,
  `init`, `read_only`, `cap_drop`, `cap_add`.
- Files larger than 512 KiB are rejected.

## Deployment flow

1. Clone the repository and copy the Compose project into an immutable release
   directory under `<data>/apps/<id>/releases/<deployment-id>`.
2. Validate the Compose file, then run `compose up -d --build` with the project
   name `lithium-<app-id>` and build/runtime environment variables. `--build`
   is always passed so local `build:` services are rebuilt on every deployment
   instead of reusing a stale image.
3. Wait until services reach a running state (bounded by the startup timeout).
4. Run the optional application health check (`health.http_path` or
   `health.tcp_port`), then reload Caddy if enabled.
5. Rollback runs `compose up -d` against the previous release directory.

`lithium app start|stop|restart` map to `compose start|stop|restart`.
`lithium app logs` shows deployment and Compose output. Removing the
application runs `compose down` (named volumes are kept) and deletes the env
file and unit record.

Notes:

- Named volumes are preserved by `compose down` rollback/removal; use bind
  mounts under the application data directory when you need Lithium-managed
  persistent storage.
- `build_command` is rejected for the Compose strategy.
- `start_command` and the native resource-limit fields are not applied to
  Compose services; declare limits in the Compose file (`deploy.resources`).
- Compose files can use `${VAR}` interpolation with runtime application
  environment variables. The integration fixtures use
  `0.0.0.0:${APP_PORT:-4100}:3000` to make the published port configurable.
- Build context files are checked out read-only for app users. In Dockerfiles
  that switch to a non-root user, copy with `--chown` or make files readable
  (for example `COPY --chown=node:node ...` and `chmod -R a+rX /app`).
- How applications connect to databases, queues and object storage is
  described in [Application databases and services](application-services.md).
  Verified fixtures are in `tests/fixtures/integration/`.

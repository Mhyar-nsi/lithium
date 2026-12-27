# Dockerfile deployments

The `dockerfile` strategy builds an OCI image with Podman or Docker and runs it
with that runtime. The container engine socket is never exposed to the
application.

## Requirements

- `runtime` must be `podman` or `docker` (the `systemd` runtime is rejected for
  container strategies). The CLI must be reachable by the `lithium` service
  user and the daemon must be able to use it without interactive prompts.
- Set `port` if the application listens on a TCP port. Lithium publishes it on
  loopback as `127.0.0.1:<port>:<port>` and sets `PORT=<port>` inside the
  container.
- A repository is required.

## Configuration

```bash
lithium app create --name "Web" \
  --repo https://github.com/you/web.git \
  --strategy dockerfile \
  --runtime podman \
  --port 8080 \
  --dockerfile Dockerfile \
  --build-context . \
  --target-stage runtime \
  --health-path /healthz
```

Options:

- `dockerfile`: path relative to the repository root (default `Dockerfile`).
- `build_context`: path relative to the base directory (defaults to the base
  directory).
- `target_stage`: optional multi-stage build target.
- `build_args`: list of `--build-arg` values in `KEY=VALUE` form, validated by
  the daemon.
- `start_command`: optional command override; executed as `/bin/sh -c "<cmd>"`
  inside the container.
- Environment variables with scope `build` or `both` are set in the build
  process environment (use `build_args` for Docker `ARG` values); scope
  `runtime`/`both` are passed to the container through `--env-file`.

## Runtime details

- Image tag: `lithium-<app-id>:<deployment-id>`.
- Container name: `lithium-app-<app-id>`.
- Restart policy maps from `restart_policy` (`on-failure`, `always`, `never`).
- Resource limits map to `--memory`, `--memory-reservation` (when
  `memory_high_mb` is set), `--cpus` and `--pids-limit`.
- Persistent volumes mount `<data>/apps/<id>/data/<name>` at the configured
  container path.
- Health checks probe the configured HTTP path/TCP port; failure triggers
  rollback to the previous image and container configuration.
- Startup waits for the container to be running before health checks begin.
- `lithium app logs` reads container logs where available; deployment logs
  capture build and lifecycle output.

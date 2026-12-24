# Railpack deployments

The `railpack` strategy lets [Railpack](https://railpack.com/) detect the
project type and produce an OCI image automatically, which is then run with
Podman or Docker.

## Requirements

- `runtime` must be `podman` or `docker`.
- Railpack must be installed on the host at the path configured in
  `railpack_path` (default `railpack` in `PATH`). Lithium checks the version
  and supports Railpack **0.x** (`SUPPORTED_RAILPACK_MAJOR = 0`); other major
  versions are rejected with a clear error.
- The container runtime CLI must be usable by the `lithium` service user.
- A Git repository is required.

## Configuration

```bash
lithium app create --name "Auto App" \
  --repo https://github.com/you/app.git \
  --strategy railpack \
  --runtime podman \
  --port 3000
```

- `start_command`: optional override passed to the container runtime.
- `port`: published on loopback as `127.0.0.1:<port>:<port>` with
  `PORT=<port>` set in the container.
- `build_args` and build-environment variables (`scope = build` or `both`) are
  passed to Railpack.
- Resource limits map to container limits (`--memory`, `--cpus`,
  `--pids-limit`).

## Flow and rollback

1. Clone the repository, run `railpack build` (with timeout/cancellation) to
   produce image `lithium-<app-id>:<deployment-id>`.
2. Start the container, wait for it to run, then run configured health checks.
3. Reload Caddy if enabled.
4. On failure, restore the previous image/container configuration.

Railpack runs build steps inside the container runtime; the daemon itself
remains unprivileged.

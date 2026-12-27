# Native deployments (systemd)

The `native` strategy runs a prebuilt binary or an application built with an
explicit (or detected) build command, supervised by systemd as the dedicated
user `lithium-<app>`.

## Requirements

- A Git repository URL (`repo_url`) or a start command for repository-less
  applications.
- If `repo_url` is set, Git must be available to `lithiumd` and the `lithium`
  service user must be able to reach the repository (public HTTPS, or an SSH
  deploy key / credential helper configured for that user). Repository URLs
  must not embed passwords.
- `start_command` is required (explicitly, or detected from the repository).
  Use `$PORT` if the application reads the port; when `port` is set, systemd
  receives `Environment=PORT=<port>`.

## Configuration

```bash
lithium app create --name "My API" \
  --repo https://github.com/you/api.git \
  --branch main \
  --strategy native \
  --runtime systemd \
  --port 3000 \
  --build-command "cargo build --release" \
  --start-command "./target/release/api" \
  --health-path /healthz \
  --memory-max-mb 512 --cpu-quota-percent 100 --tasks-max 256
```

Available per-application build options: `build_command`, `base_dir`,
`build_memory_mb`, `build_cpu_quota_percent`, `build_timeout_secs`, `cache`
(keeps dependency caches under the data directory for npm, pip, Go, Cargo,
Composer and XDG), and `persistent_dirs` (subdirectories of the application
data directory that are linked into each release).

Health checks: set `health.http_path` (relative URL such as `/healthz`) and/or
`health.tcp_port`; tune `timeout_secs`, `interval_secs`, `retries` and
`start_period_secs`. Without a health check, Lithium waits for the unit to
become active and treats that as success.

## Deployment flow

1. Clone the repository at `branch` or exact `commit_sha` (shallow checkout).
2. Build in the base directory with a clean environment containing only
   variables scoped `build` or `both`. When `systemd-run --user --scope` is
   available, the build runs in a transient scope with memory/CPU limits;
   otherwise the log records a warning and only timeouts/cancellation apply.
3. Copy sources (excluding `.git`) into
   `/var/lib/lithium/apps/<id>/releases/<deployment-id>/`, link persistent
   directories, freeze the tree read-only.
4. Write environment files through the privileged helper, render and install
   the hardened unit, reload systemd, start the unit and wait for health. If
   the unit is already running during a redeploy or rollback, Lithium restarts
   it so the new release is actually active before the health check runs.
5. Switch the `current` symlink only after the health check passes, then
   reload Caddy if enabled.

If the process exits, the health check fails, or startup times out, Lithium
records the failure and restores the previous release and unit configuration.
A failed release can hit systemd's start limit; the privileged helper clears
failed unit state (`systemctl reset-failed`) before starting or restarting so
recovery and rollback succeed. Manual rollback creates a new deployment record
with trigger `rollback`.

## Users and directory permissions

Each application runs as `lithium-<app>` with its own group. Shared parents
`/var/lib/lithium` and `/var/lib/lithium/apps` are traverse-only (`0711`), and
each application directory is `0710 lithium:lithium-<app>`. `lithium install`
and `/usr/lib/tmpfiles.d/lithium.conf` use the same modes so upgrades and
reboots keep native applications able to reach their own releases. Other
applications' directories, the control-plane database, `/run/lithium` and
`/etc/lithium` stay inaccessible to application users. Units do not receive
the `lithium` group.

How native applications connect to databases and other services is described
in [Application databases and services](application-services.md).

## Unit hardening

Managed units include: `NoNewPrivileges=true`, `ProtectSystem=strict`,
`ProtectHome=true`, `PrivateTmp=true`, empty `CapabilityBoundingSet`,
`RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX`, `RestrictSUIDSGID=true`,
`LockPersonality=true`, `ProtectKernelTunables/Modules`,
`ProtectControlGroups=true`, `RestrictRealtime=true`, `UMask=0077`,
`KillMode=mixed`. `ReadWritePaths` contains only the release directory,
configured data volumes and `/dev/null`. Resource limits are emitted only when
configured (`MemoryHigh`, `MemoryMax` with `MemorySwapMax=0` on cgroup v2,
`CPUQuota`, `CPUWeight`, `TasksMax`).

# Operations runbook

## Service management

```bash
systemctl status lithiumd lithium-privd.socket lithium-privd.service
systemctl restart lithiumd
journalctl -u lithiumd -f
journalctl -u lithium-privd -u lithium-privd.socket
```

The helper is socket-activated. `lithiumd` requires `/run/lithium` (tmpfiles
entry `/usr/lib/tmpfiles.d/lithium.conf` recreates it at boot).

## Health checks

- `lithium doctor` — host and daemon checks with `ok` / `warn` / `fail` and a
  non-zero exit code when a check fails.
- `lithium status` — JSON from `/api/v1/system` plus the application list.
- `GET /health` and `GET /healthz` — unauthenticated liveness endpoints.
- Application health checks are configured per app (`health.http_path` or
  `health.tcp_port` + timeouts/retries/start period).

## Common issues

| Symptom | Check |
| ------- | ----- |
| CLI says "cannot read the CLI token" | Run as root or the `lithium` user; `/run/lithium/cli.token` must exist (created by `lithiumd`). |
| `privileged helper` fails in doctor | `systemctl status lithium-privd.socket lithium-privd.service`; socket must be `/run/lithium/privd.sock` and `--allow-uid` must equal `id -u lithium`. |
| Dashboard unreachable | It binds to `127.0.0.1:8080` by default; use an SSH tunnel or configure a TLS proxy with `allow_public_bind` and `cookie_secure`. |
| Deployment fails at clone | The `lithium` user needs read access to the repository (public HTTPS URL, or deploy key/credential helper for the `lithium` user). URLs with embedded passwords are rejected. |
| Build fails immediately | Check the deployment log in the dashboard or `lithium deployments logs <id>`; install missing toolchains or set a `build_command`. |
| Build limits warning | Without `systemd-run --user` (user systemd manager for `lithium`) build scopes are unavailable; Lithium logs a warning and still enforces timeouts and cancellation. |
| Caddy reload fails | Check `caddy validate` output in the deployment log, `caddy.admin_url` (must be loopback) and that Caddy is running. Failed domain add rolls the domain back. |
| Static site 404 | Caddy must be enabled and a domain added; check `<data>/apps/<id>/current` points to the release. |
| Container strategy rejected | Set `runtime` to `podman` or `docker`; `systemd` is only valid for native/static. |
| Compose or Dockerfile deploy cannot reach `docker` | The `lithium` service user needs daemon access (for example membership in the `docker` group). Verify `runuser -u lithium -- docker info` and restart `lithiumd`. |
| Native app fails with `status=200/CHDIR` after a host upgrade | Shared parents must be `0711`; reinstall with the current `tmpfiles` layout and check `/var/lib/lithium` and `/var/lib/lithium/apps`. |
| Railpack rejected | Only Railpack 0.x is supported; check `railpack --version` matches `railpack_path`. |
| Compose file rejected | Only the documented Compose subset is accepted; unsupported keys are errors. |
| Database integrity failure at start | Restore the latest backup offline (`lithium backup restore <file> --yes` with `lithiumd` stopped). |
| PostgreSQL connection failure | Check `lithium doctor` database line, the URL file mode, server reachability, credentials and `sslmode` (`verify-full` needs a trusted CA or `sslrootcert`). Lithium retries the initial connection and reconnects closed pooled connections automatically. |
| `lithium db migrate` says the daemon is running | Stop `lithiumd` first; the source database must be write-consistent. |

## Backups

- `lithium backup create` calls the API. SQLite writes
  `<data>/backups/lithium-<timestamp>.db` (`VACUUM INTO`); PostgreSQL writes
  `<data>/backups/lithium-<timestamp>.snapshot.json` (logical snapshot with
  schema version, row counts and SHA-256 checksum). Copy backups off the host
  regularly; backups are not pruned automatically.
- `lithium backup restore <file> --yes` requires `lithiumd` to be stopped; the
  command refuses if `/health` answers. Every restore verifies the checksum and
  row counts first; a failed restore leaves the current data unchanged.
- `.snapshot.json` backups restore into PostgreSQL and into SQLite. `.db`
  backups restore into SQLite only.
- Persistent application data is not part of the database backup; back up
  `<data>/apps/*/data` separately.
- Changing backend: stop `lithiumd`, run `sudo lithium db migrate --to postgres
  --url-file /etc/lithium/secrets/database-url --switch` (or `--to sqlite
  --sqlite-path <path> --switch`), start `lithiumd`. A pre-migration snapshot is
  written to `<data>/backups/pre-migrate-<timestamp>.snapshot.json` and the old
  database is never modified. See [database](../database.md).

## Logs and retention

- Deployment logs: `<data>/logs/deployments/<deployment-id>.log`, bounded to
  2 MiB with a truncation marker.
- The dashboard shows live logs via SSE while a deployment is active.
- Each application keeps the 50 most recent deployment records and the 4 most
  recent successful release directories; older records/releases are pruned.

## Measuring idle memory

`scripts/bench-idle.sh` builds the release binary if needed, starts `lithiumd`
with temporary directories and a loopback port, waits for `/health`, sleeps an
idle period, and prints `VmRSS` from `/proc/<pid>/status`. It requires Linux and
does not need root or systemd for the daemon itself (the helper socket is not
used for idle measurement). Example:

```bash
./scripts/bench-idle.sh
```

Record the measured value together with the host kernel, CPU architecture and
build commit. The design target is about 40 MiB RSS.

Example measurement: on Alpine Linux 3.24.3 (musl, x86_64) under the Linux
6.18 WSL2 kernel, with a release build, no applications configured and the
helper not running, `scripts/bench-idle.sh` reported `VmRSS: 6868 kB` (~6.7
MiB), 3 threads and 15 open file descriptors after 10 seconds idle. Measure on
your own distribution and workload before quoting a figure.

## Security incident checklist

1. Rotate webhook secrets for affected applications
   (`lithium app webhook-rotate <id>`).
2. Change the administrator password in Settings (invalidates sessions).
3. Inspect `GET /api/v1/audit` for login failures and management actions.
4. Replace `/run/lithium/cli.token` by restarting `lithiumd` after removing the
   file.
5. Review `/etc/systemd/system/lithium-app-*.service`,
   `/var/lib/lithium/apps/*/config/environment` and
   `/etc/lithium/caddy/Caddyfile` for unexpected content.

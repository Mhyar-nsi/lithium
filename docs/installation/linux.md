# Linux installation and configuration

## Supported hosts

- Linux with systemd (Ubuntu 22.04+/Debian 12+ tested targets; x86_64 or
  ARM64).
- Root access for installation.
- Rust 1.80+ (project pins a toolchain via `rust-toolchain.toml`) to build from
  source.
- `git` for repository deployments. Optional: `caddy` for domains and static
  sites, `podman`/`docker` for container strategies, `railpack` (0.x) for
  Railpack builds.
- The daemon and helper do not support Windows or macOS; the workspace builds
  and tests on Windows for development only.

## Install from source

```bash
cargo build --workspace --release
sudo ./target/release/lithium install
```

The `install` command:

1. Verifies it runs as root.
2. Creates the `lithium` system user/group if missing.
3. Creates `/var/lib/lithium` (and `apps`, `builds`, `backups`, `logs`,
   `logs/deployments`, `logs/apps`) and `/run/lithium` owned by
   `lithium:lithium`, and `/etc/lithium` (`secrets`, `caddy`, `apps`) owned by
   `root:lithium` with mode 0750.
4. Copies `lithium`, `lithiumd` and `lithium-privd` to `/usr/local/bin`
   (mode 0755). The three binaries must be in the same directory as the CLI
   being run.
5. Writes `/etc/lithium/config.toml` from the default template if it does not
   exist (mode 0640, `root:lithium`).
6. Installs `lithiumd.service`, `lithium-privd.service`,
   `lithium-privd.socket` and `/usr/lib/tmpfiles.d/lithium.conf`.
7. Runs `systemd-tmpfiles --create`, `systemctl daemon-reload`, then enables
   and starts `lithium-privd.socket` and `lithiumd.service` (use `--no-start`
   to only enable them).

Open `http://127.0.0.1:8080/setup` through an SSH tunnel to create the first
administrator.

## Configuration reference

Configuration is read from `--config <path>` (the systemd unit passes
`/etc/lithium/config.toml`). Environment variables override the file:
`LITHIUM_BIND`, `LITHIUM_DATA_DIR`, `LITHIUM_ETC_DIR`, `LITHIUM_RUN_DIR`,
`LITHIUM_DB_PATH`, `LITHIUM_WORKER_THREADS`, `LITHIUM_BUILD_CONCURRENCY`,
`LITHIUM_COOKIE_SECURE`, `LITHIUM_ALLOW_PUBLIC_BIND`, `LITHIUM_LOG`.

| Key | Default | Notes |
| --- | ------- | ----- |
| `bind` | `127.0.0.1:8080` | Non-loopback binds require `allow_public_bind = true`. |
| `data_dir` | `/var/lib/lithium` | Releases, data, logs, builds, backups. |
| `etc_dir` | `/etc/lithium` | Configuration, managed env/Caddy files, secrets. |
| `run_dir` | `/run/lithium` | Helper socket and CLI token. |
| `db_path` | `<data_dir>/lithium.db` | Optional override. |
| `worker_threads` | `2` | Tokio worker threads (1–64). |
| `build_concurrency` | `1` | Concurrent builds (1–16). |
| `build_memory_mb` | `1024` | Default build memory limit (≥ 64). |
| `build_cpu_quota_percent` | `100` | Default build CPU quota (1–6400). |
| `build_timeout_secs` | `1800` | Default build timeout (≥ 10). |
| `build_min_free_memory_mb` | `256` | Minimum free host memory before scheduling. |
| `build_min_free_disk_mb` | `1024` | Minimum free disk in data dir before scheduling. |
| `max_body_bytes` | `1048576` | HTTP request body limit (1 KiB–64 MiB). |
| `cookie_secure` | `false` | Set `true` behind HTTPS. |
| `public_url` | unset | Base URL for generated webhook links. |
| `allow_public_bind` | `false` | Explicit opt-in for non-loopback binds. |
| `session_hours` | `12` | Session lifetime (1–720). |
| `caddy.enabled` | `false` | Enable managed reverse proxy. |
| `caddy.config_path` | `/etc/lithium/caddy/Caddyfile` | Managed file. |
| `caddy.admin_url` | `http://127.0.0.1:2019` | Must be loopback. |
| `caddy.caddy_path` | `caddy` | Caddy executable used for validation/reload. |
| `caddy.acme_email` | unset | ACME account email. |
| `railpack_path` | `railpack` | Railpack executable. |
| `git_path` | `git` | Git executable. |
| `log` | `info` | Tracing filter for lithiumd. |

Validate the effective configuration with `lithium config validate`.

### Caddy

To use domains and static sites, install Caddy (for example from your
distribution packages), run it as a systemd service with its admin API on
`127.0.0.1:2019`, set `caddy.enabled = true` and restart `lithiumd`. Lithium
writes `/etc/lithium/caddy/Caddyfile` through `lithium-privd`, validates it
with `caddy validate` and reloads through the admin API. Do not edit the managed
Caddyfile manually.

## Upgrade

```bash
cargo build --workspace --release
sudo ./target/release/lithium install     # idempotent: replaces binaries and units
```

The install command keeps existing configuration and data. Embedded database
migrations run automatically when `lithiumd` starts (the daemon refuses to
serve if `PRAGMA integrity_check` fails).

## Uninstall

```bash
sudo lithium uninstall            # stops/removes services and binaries, keeps data
sudo lithium uninstall --purge    # also removes data/config dirs and lithium user
```

`--purge` asks for confirmation unless `--yes` is passed. It removes
`/var/lib/lithium`, `/etc/lithium` and `/run/lithium`, including application
data. Per-application system users (`lithium-<app>`) are not removed by purge;
remove them manually if required.

## Backups and restore

```bash
lithium backup create                       # writes <data>/backups/lithium-<timestamp>.db
sudo systemctl stop lithiumd
lithium backup restore <file> --yes         # offline restore
sudo systemctl start lithiumd
```

`lithium backup create` calls the API (`VACUUM INTO`), so it is safe while the
daemon runs. Restore refuses to run while the daemon answers `/health`.

## Troubleshooting

- `sudo lithium doctor` checks platform, configuration, systemd, cgroup v2,
  service user, directories, helper connectivity, daemon reachability, Git,
  Railpack and Caddy (when enabled).
- `journalctl -u lithiumd -u lithium-privd -u lithium-privd.socket` shows
  service logs.
- `lithium status` and `GET /api/v1/system` show runtime availability and
  privileged-helper status.
- If the CLI reports a missing token, run it as root or as the `lithium` user;
  the token lives in `/run/lithium/cli.token` (mode 0600).

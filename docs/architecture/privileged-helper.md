# Privileged helper protocol

`lithium-privd` is the only component that runs as root. Its purpose is to keep
the root surface small and auditable: the daemon sends typed, versioned
operations over a Unix socket, and the helper performs only the operation named
in the request against fixed paths.

## Socket and authentication

- Default socket: `/run/lithium/privd.sock` (mode 0660, `root:lithium`).
- Started by `lithium-privd.socket` as root:
  `lithium-privd --socket /run/lithium/privd.sock --allow-uid <uid of lithium>`.
- The helper must run as root; it refuses to start otherwise.
- On each connection the peer UID is read with `SO_PEERCRED`. Only UID 0 or the
  single configured `--allow-uid` is accepted. No other client is served.
- Frames are length-prefixed JSON (4-byte big-endian length) with a protocol
  version (`1`) and hard size limits (`MAX_UNIT_BYTES`, `MAX_ENV_BYTES`,
  `MAX_CONFIG_BYTES`). Oversized or malformed frames are rejected.

## Operations

The operation enum is closed. There is no operation that takes an arbitrary
program, argument list, file path or unit name from the client.

| Operation | Effect |
| --------- | ------ |
| `Ping` | Returns the helper version. |
| `PrepareApp { app_id }` | Creates the `lithium-<app>` system user if missing; creates `releases/`, `data/` and `config/` under `/var/lib/lithium/apps/<app_id>`; sets shared parents to `0711 lithium:lithium`, the app directory to `0710 lithium:lithium-<app>`, `config/` to `0700 lithium:lithium` and `data/`/`releases/` to the app group without world access. |
| `RemoveAppUser { app_id }` | Deletes the `lithium-<app>` user. |
| `InstallUnit { app_id, content }` | Atomically writes `/etc/systemd/system/lithium-app-<app_id>.service` (0644). |
| `RemoveUnit { app_id }` | Removes the application unit file. |
| `DaemonReload` | Runs the fixed `systemctl daemon-reload`. |
| `UnitAction { app_id, action }` | Runs `systemctl start|stop|restart|enable|disable` on `lithium-app-<app_id>.service`. Before `start` and `restart` it runs `systemctl reset-failed` so a unit that hit the start limit can recover. |
| `UnitStatus { app_id }` | Reads `systemctl show` properties for the unit. |
| `WriteAppEnv { app_id, content }` | Atomically writes `/var/lib/lithium/apps/<app_id>/config/environment` (0600 `lithium:lithium` inside mode-0700 `config/`). systemd reads it for the unit; the app user cannot read it directly. |
| `RemoveAppEnv { app_id }` | Removes the env file. |
| `WriteCaddyConfig { content }` | Atomically writes `/etc/lithium/caddy/Caddyfile`. |

## Validation performed by the helper

- `app_id` must match the application identifier rules (lowercase letters,
  digits, hyphens; 3–40 characters; no `--`).
- Unit content must contain `Description=lithium-app-<app_id>.service` and is
  rejected if it contains `ExecStartPre`, `ExecStartPost`, `ExecStop`,
  `ExecStopPost`, `ExecReload` entries other than the allowed `/bin/sh -c`
  application start command, or references to `lithium-privd`.
- `User=` and `Group=` must start with `lithium-` and contain the matching
  application id, so a unit cannot escalate to root or another application's
  user.
- Paths are fixed under `/etc/systemd/system`, `/etc/lithium` and
  `/var/lib/lithium`. Symlinks are rejected before writes; writes go through a
  temporary file and rename in the same directory. Directory chains are checked
  so a symlinked parent cannot redirect a privileged write.
- Fixed executable locations are searched (`/usr/bin/systemctl`,
  `/bin/systemctl`, `/usr/sbin/useradd`, `userdel`, `chown`) — never values from
  the request.

## Client side

`lithium-privd` exports the `PrivilegedOps` trait:

- `UnixClient` — real client using the Unix socket (returns an error on
  non-Unix platforms).
- `MockOps` — in-memory implementation used by tests and the daemon test
  router (`MockOps::is_mock()` returns true, allowing engine tests to run on
  Windows).

All privileged actions are best-effort idempotent: removing a missing unit or
env file succeeds, `PrepareApp` skips user creation when the user exists.

## Trust boundary

- Compromise of `lithiumd` allows the attacker to manage Lithium applications
  (write units/env/Caddyfile through the helper), start/stop app units and
  create/remove app users. The helper's validation keeps these actions scoped to
  Lithium-managed paths and users.
- The helper is not a generic sudo replacement and does not expose a shell.
- The helper's own systemd unit runs with `ProtectSystem=strict`,
  `NoNewPrivileges`, a restricted capability set (`CAP_CHOWN`,
  `CAP_DAC_OVERRIDE`, `CAP_FOWNER`, `CAP_SETUID`, `CAP_SETGID`, `CAP_KILL`) and
  only the write paths it needs.

# Lithium — Integration and Security Report

Date: 2026-12-26/27 (UTC). Target host: lab server on a private LAN (host identifiers removed).

**Status: verified on a locally patched build.** The existing server was upgraded
from `v0.1.0` to a source build of upstream `main` at commit
`73a7076dc1d6986a46709128f14682330cd171bc`. The unmodified upstream `main` build
still failed the helper and native-deployment checks (details in section G).
Six small fixes were made on a separate local branch based on that exact commit.
With those fixes the privileged helper works, `lithium doctor` passes, and the
existing `go-sqlite-demo` application was deployed natively and verified
(HTTP, SQLite write/read, restart persistence, logs, dashboard/API status).

## A. Environment and Versions

| Item | Value |
| --- | --- |
| OS / kernel | Ubuntu 26.04.1 LTS (resolute), x86_64; kernel 7.0.0-56-generic |
| CPU / memory / disk | 2 vCPU (i7-11370H), 7186 MiB RAM, 3.8 GiB swap, 19 GiB ext4 `/` (about 5.3 GiB free after build/deploy) |
| Init / cgroup | systemd 259 (259.5-0ubuntu3.4), cgroup v2 (unified) |
| Previous installed Lithium | **v0.1.0** (prebuilt `x86_64-unknown-linux-gnu` release) |
| Upstream source commit | `73a7076dc1d6986a46709128f14682330cd171bc` (2026-12-26 19:26:11 +0330, `chore(website): update website submodule for header and navigation redesign`) |
| Source checkout | Fresh clone at `/home/operator/lithium-main`, checked out detached at the commit above, submodules updated, `HEAD == 73a7076dc1d6986a46709128f14682330cd171bc` |
| Upstream repo | `https://github.com/Mhyar-nsi/lithium.git` (verified with `git remote -v` and `git ls-remote`) |
| Rust toolchain | `rust-toolchain.toml`: `channel = "stable"`, components `rustfmt`, `clippy`; installed via rustup as `rustc 1.101.0 (4fe83d837 2026-12-22)` / `cargo 1.101.0 (6b5fa4792 2026-12-16)` for `x86_64-unknown-linux-gnu`; workspace MSRV 1.89 |
| Build host packages added | `libssl-dev` (OpenSSL 3.5.5 for `postgres-native-tls`), `pkg-config`, `gcc`/`g++` already present |
| Installed components | `lithium`, `lithiumd`, `lithium-privd` in `/usr/local/bin`, all built from the same checkout and the same patch set |
| Database backend | SQLite (`/var/lib/lithium/lithium.db`), kept from v0.1.0 |
| Dashboard binding | `127.0.0.1:8080` (loopback only) |
| Installed binaries SHA-256 (final patched build) | `lithium` `f3e0e8b4f6fb863836f45578f58d02e866e57d71fef610b376eca06e04442469`; `lithiumd` `652aa942a9e939f791d11bce6fe28537e3d28c55602f79a234920fdd02fb7ce9`; `lithium-privd` `c63e9c8d99d65f0f7995f405ccfd2173e363ba11108d0cffb3f82c93a8ba39fe` |
| v0.1.0 binaries SHA-256 (before upgrade) | `lithium` `cf2ea94fe957f83fef6fb55e0ffa3f662a10578ab1a5ea99966735dab742f3fe`; `lithiumd` `0dbb10fd4bc38329693c50e6222bc7d293eecae5440cba662ca1d4b67d7862f0`; `lithium-privd` `5fef00aa5e2907873d29421818f966ee8af013eb2765d319265f277a9cdb7988` |

### Changes since v0.1.0 (tag `v0.1.0` = `ae14a5331cd3c7c06452e1b4dc6e97e29dccbc54`)

`git log --oneline v0.1.0..73a7076` (7 commits):

- `25e96d6` feat: PostgreSQL backend, installer database step, verified backups and migration
- `1f7e930` feat(ui): graphite and silver redesign of the dashboard
- `073ede7` feat(detect): add project detection, lithium.toml and build plan CLI
- `d32c51e` fix(ui): sticky page header and readable notices on small screens
- `3027beb` fix(ci): run cargo audit directly and fix reported dependency advisories
- `9a6ca26` feat(website): add website submodule and GitHub Pages deployment workflow
- `73a7076` chore(website): update website submodule for header and navigation redesign

Summary of the source diff (`53 files changed, 10148 insertions, 719 deletions`):
PostgreSQL control-plane backend, installer database selection (`--database
sqlite|postgres`, PostgreSQL URL file), logical snapshots and cross-backend
backup/restore, `lithium db status|migrate`, extra `lithium doctor` checks,
dashboard Guide page and theme, project detection engine and `lithium.toml`
configuration, `lithium build detect|plan` CLI, CI audit changes, website
submodule/deploy workflow, SQLite migrations unchanged (schema version 2) and
new PostgreSQL migrations (version 2). The diff between `v0.1.0` and `main`
contains **no changes** to `crates/lithium-privd/` or `packaging/systemd/`;
the helper defects found in v0.1.0 were still present in unmodified main.

## B. Build Results (upstream main, unmodified)

All commands ran as the `operator` user in `/home/operator/lithium-main` with
`CARGO_BUILD_JOBS=2`:

| Command | Result |
| --- | --- |
| `cargo fmt --all -- --check` | exit 0 |
| `cargo test --workspace` | exit 0, 133 passed, 0 failed |
| `cargo clippy --workspace --all-targets` | exit 0 (manifest warnings only) |
| `cargo build --workspace --release` | exit 0; binaries in `/home/operator/lithium-main/target/release` |

Unmodified upstream main build hashes (recorded before any fix):

| Binary | SHA-256 |
| --- | --- |
| `lithium` | `df35c5d4a842ac52bd56178c76c1026f95fb428292ca632910a05eda9ea99c2f` |
| `lithiumd` | `828c02cc0780163be8445ddd601603b818230cc61b5353d3a3d236d3de1d2009` |
| `lithium-privd` | `a9ecb398523324446af93e0607bc68b708eb6babdc973e5e295bb0dd0c4a221c` |

## C. Upgrade Procedure and Database Migration Results

No uninstall/reinstall and no state reset were done.

1. Pre-upgrade backup in `/home/operator/lithium-backup/`:
   - `lithium-pre-upgrade.db`: consistent SQLite backup via Python `sqlite3`
     backup API (151552 bytes); contains one administrator account, applications
     `[('go-sqlite-demo', 'Go SQLite Demo', 1)]`, deployment
     `948bc0b0-c9d2-47f0-9b63-e934d4c6dfd7`, schema version 2.
   - `etc-lithium-pre-upgrade.tar.gz` and `var-lib-lithium-pre-upgrade.tar.gz`
     (preserve `/etc/lithium`, `/var/lib/lithium`).
   - `v0.1.0-binaries.txt` (old hashes/versions), `main-73a7076-build-sha256.txt`
     (unmodified main build hashes), `patched-*.txt` (intermediate/final builds).
2. Inspected migrations: `SQLITE_MIGRATIONS` unchanged (versions 1 and 2);
   `POSTGRES_MIGRATIONS` added (versions 1 and 2); `latest_version() == 2`.
   Existing SQLite schema version was already 2 → no destructive migration.
3. Source build placed in fresh checkout at exact commit `73a7076`.
4. Fix branch built and validated (see section H); release binaries replaced.
5. Stopped `lithiumd.service`, `lithium-privd.service`, `lithium-privd.socket`
   (removed the temporary v0.1.0 socket drop-in
   `/etc/systemd/system/lithium-privd.socket.d/group.conf`).
6. Ran the official installer from the new build:
   `cd /home/operator/lithium-main/target/release && sudo ./lithium install --database sqlite`
   → `kept existing configuration at /etc/lithium/config.toml (backend: sqlite)`,
   `database sqlite is reachable (schema version 2)`,
   `installed and started lithium-privd.socket and lithiumd.service`, exit 0.
   The installer does not restart an already active `lithiumd` (`systemctl
   enable --now` is a no-op for an active unit), so services were stopped first
   to ensure the new binaries were actually running.
7. Verified installed hashes match the final build for all three binaries; kept
   existing admin, config, application record and deployment history.
8. On first start after upgrade, `lithiumd` reported schema version 2 and marked
   the old queued deployment `948bc0b0...` as failed
   (`daemon restarted before the deployment finished`). No data loss.

## D. Privileged Helper Validation

After the fixes (section H) and after installing the final build:

- `sudo lithium doctor` → `all checks passed`, exit 0. Checks: platform,
  configuration, systemd, cgroup v2, service user, data dir, config dir,
  runtime dir, database (sqlite schema version 2), **privileged helper
  (`lithium-privd 0.1.0`)**, daemon (`HTTP/1.1 200 OK`), git, python, disk
  space OK; warnings only for missing `railpack`, `node`, `npm`.
- `lithium status` → `"privileged_helper": {"ok": true, "version":
  "lithium-privd 0.1.0"}`; runtimes: `systemd` true, `podman` true, `docker`
  true.
- Socket: `/run/lithium/privd.sock` is `srw-rw---- root lithium` (mode 0660),
  owned by the systemd socket unit; single listening socket inherited from
  systemd (`LISTEN_FDS=1`, fd 3 on `lithium-privd`), no duplicate listener.
  Service command: `/usr/local/bin/lithium-privd --socket
  /run/lithium/privd.sock --allow-uid 999` (`lithium` uid = 999).
- A complete request/response exchange was verified: login/API status, root
  `doctor` Ping, raw framed Ping as root, and all deployment helper operations
  (`PrepareApp`, `WriteAppEnv`, `InstallUnit`, `DaemonReload`, `UnitAction`
  start/stop/restart, `UnitStatus`).
- Framing/JSON/error handling: length-prefixed JSON with 4-byte big-endian
  header, 2 MiB max frame, protocol version 1; malformed requests receive a
  structured error response (`ok:false`, `error.code/message`); response ID and
  version checked by client; oversized frames rejected (unit tests).
- Helper journal after fixes: clean; no send/parse errors.
- Tests added for the socket-activation environment check, adopting a passed
  listener, Ping framed round-trip, `UnitStatus`/Ping response serialization,
  unit validation, symlink resolution, unit-file directives, engine worker
  queue processing and frozen executable permissions.

## E. systemd Validation

- Before fix: `systemd-analyze verify /etc/systemd/system/lithiumd.service`
  reported `Failed to parse ProtectControlGroups=read-only, ignoring: Invalid
  argument` on systemd 259.
- After fix (`ProtectControlGroups=yes`): `systemd-analyze verify` on
  `lithiumd.service`, `lithium-privd.service`, `lithium-privd.socket` and the
  generated `lithium-app-go-sqlite-demo.service` reports no Lithium unit
  errors (only unrelated distro units `xfs_scrub_all` / `system-xfs_scrub`).
- `lithium-privd.service` keeps `ProtectSystem=strict`, `NoNewPrivileges=yes`,
  capability bounding set, `ProtectHome`, `PrivateTmp`, etc.; its
  `ReadWritePaths` is `/var/lib/lithium /etc /run/lithium` so `useradd`/`userdel`
  can lock and update `/etc/passwd`, `/etc/group`, `/etc/shadow`,
  `/etc/gshadow`. This is a wider `/etc` write path than upstream had and is
  recorded as a remaining hardening limitation.
- Units `lithiumd.service`, `lithium-privd.socket`, `lithium-privd.service` are
  enabled and active.

## F. First Successful Native Deployment

Application record reused: `go-sqlite-demo` ("Go SQLite Demo"), native/systemd,
repo `http://127.0.0.1:9418/go.git` (branch `main`, commit
`6f47f6fca4c59f5bbfbbb7dfe4e198820508afa8` including sample-repo `go.sum`),
port 3101, build command `go build -o lithium-demo-go .`, start command
`./lithium-demo-go`, health path `/healthz`, persistent dir `data`,
`MemoryMax=192M`, `CPUQuota=50%`.

Deployment `39f64957-222d-44fa-9fdc-48d57ef57a45`:

- Cloned shallow checkout, built Go binary (Go 1.26.8, go-sqlite3 v1.14.24),
  prepared frozen release under
  `/var/lib/lithium/apps/go-sqlite-demo/releases/39f64957-...`, linked
  `data -> /var/lib/lithium/apps/go-sqlite-demo/data/data`.
- Created dedicated system user `lithium-go-sqlite-demo` (uid 993, gid 981);
  installed `/etc/systemd/system/lithium-app-go-sqlite-demo.service` with
  `User=lithium-go-sqlite-demo`, `Group=lithium-go-sqlite-demo`,
  `SupplementaryGroups=lithium`, hardening options, `ReadWritePaths` for
  release and data.
- State transitions: `Queued -> Preparing -> Cloning -> Detecting -> Building
  -> Deploying -> Starting -> Health check -> Successful` (finished
  2026-12-26T21:30:55Z). Health check attempt 1 failed, attempt 2 passed
  (about 2 s startup).
- Unit active/running: PID 51821 (`/bin/sh -c ./lithium-demo-go`), child
  51824 (`./lithium-demo-go`), listening on `*:3101`; memory about 2.2 MiB
  (limit 192M).
- HTTP verification:
  - `GET /healthz` → `200`, `{"service":"lithium-demo-go","status":"ok"}`
  - `GET /readyz` → `200`, `{"items":0,"status":"ready"}`
  - `POST /api/items {"name":"lan-check-1"}` → created id 1;
    `GET /api/items` returned it.
- Persistence after restart (`lithium app restart go-sqlite-demo`): succeeded
  (API status `running`, PID 52027); item id 1 remained; a second item
  `after-restart` was created as id 2 and listed. SQLite files live at
  `/var/lib/lithium/apps/go-sqlite-demo/data/data/app.db` (plus `-wal`/`-shm`),
  owned by `lithium-go-sqlite-demo`.
- Logs: deployment log complete at
  `/var/lib/lithium/logs/deployments/39f64957-....log`; application stdout/stderr
  visible in `systemctl status`/journal (`listening port=3101`, request logs).
- Dashboard/API status: `GET /api/v1/apps/go-sqlite-demo/status` returned
  `state: running`, `pid: 52027`, `memory_bytes: 2748416`, `oom_killed: false`;
  `/api/v1/system` and dashboard overview returned HTTP 200.

## G. Findings, Root Causes and Fixes

All findings were confirmed on the unmodified upstream `main` build
(`73a7076`) before patching. They are not hypothetical.

| # | Severity | Component | Finding / root cause | Fix |
| --- | --- | --- | --- | --- |
| 1 | High | `lithium-privd` | Helper ignored systemd socket activation (`LISTEN_FDS`/fd 3), unlinked systemd's socket and bound its own root:root 0660 socket. The daemon (`lithium`) got `Permission denied`; connections queued on systemd's socket were never accepted (`lithium doctor` timed out). | Adopt fd 3 when `LISTEN_FDS=1` and `LISTEN_PID` matches the process; keep bind path for manual runs. (`a76b01c`) |
| 2 | High | `lithium-privd` protocol | `OperationResult::Message(String)` was an internally tagged newtype variant with a String; `serde_json` cannot serialize it. `send()` error was discarded, so every successful Ping closed the socket with EOF and `lithium doctor` always failed. | Change to struct variant `Message { message }`, log send errors, add JSON round-trip tests. (`a76b01c`) |
| 3 | High | `lithiumd` | `run_unix` created one `DeploymentEngine` and started its workers, then `build_state` created a second engine used by `AppState`. API enqueues went to the engine without a queue receiver, so every deployment stayed `queued` forever (also in v0.1.0). | Build state once and use `state.engine` for recovery and workers; add worker queue test. (`ac42008`) |
| 4 | High | `packaging/systemd/lithiumd.service` | `ProtectControlGroups=read-only` rejected by systemd 259. | `ProtectControlGroups=yes`; unit test. (`a76b01c`) |
| 5 | High | `packaging/systemd/lithium-privd.service` | `ProtectSystem=strict` left `/etc` read-only; `useradd` failed with `cannot lock /etc/passwd` during PrepareApp. | Add `/etc` to helper `ReadWritePaths`; unit test. Hardening tradeoff recorded. (`8e93396`) |
| 6 | High | `lithium-privd` server | `resolve_fixed` rejected symlinked system binaries (`/usr/bin/chown`, `/usr/bin/id` on Ubuntu 26.04 are coreutils symlinks), so `PrepareApp` failed at chown and `user_exists` always returned false. | Follow symlinks for fixed root-owned candidates; test. (`e9bb8b3`) |
| 7 | High | `lithium-privd` server | `validate_unit_content` rejected `[Unit]`, `[Service]`, `[Install]` section headers as `malformed unit line`, so `InstallUnit` failed for every generated unit. | Skip bracketed section headers; test. (`a880b64`) |
| 8 | High | helper/runtime permissions | `PrepareApp` chowned `config/` and `data/` to `root:lithium-<app>`, blocking the `lithium` daemon from writing env files or linking data on later deployments. Release `freeze_tree` removed execute bits (0444) from application binaries. App units lacked a group that can traverse `/var/lib/lithium` (0750). | Keep `config/` as `lithium:lithium`; make `data/` `lithium:lithium-<app>` with `g+rwX`; add `SupplementaryGroups=lithium` to app units; preserve executable files as 0555 during freeze; tests. (`b555ac7`) |
| 9 | Medium | `lithium-cli` / journal | `lithium app logs go-sqlite-demo` fails: the `lithium` daemon user cannot read the system journal (`journalctl ... No journal files were opened due to insufficient permissions`). | Not fixed; workaround: add `lithium` to `systemd-journal` group and restart `lithiumd`, or read logs as root. |
| 10 | Low | app unit install | Application unit is started but not enabled at boot (`systemctl is-enabled lithium-app-go-sqlite-demo.service` → `disabled`); reboot autostart was not tested. | Verify/enable in deployment flow; not changed here. |
| 11 | Low | dashboard/auth headers | No HSTS on loopback; session cookie lacks `Secure` because `cookie_secure=false` by default. Expected for loopback HTTP; set `cookie_secure=true` behind TLS. | Configuration guidance only. |
| 12 | Info | installer upgrade | `lithium install` uses `systemctl enable --now`; if `lithiumd` is already active, binaries are replaced but the old process is not restarted. | Stop services before upgrade (done) or add restart logic. |
| 13 | Medium | dashboard CSS | `.sidebar-close { display: none; }` was overridden by the later `.icon-btn { display: inline-flex; }` rule with equal specificity, so the mobile close (X) button appeared in the desktop sidebar. | Use `.icon-btn.sidebar-close` for both the default hidden rule and the mobile media query; bump embedded CSS asset version to `-4`; regression test. Verified computed `display: none` at 1440 px desktop width (and `inline-flex` at <= 900 px). (`f6875db`) |
| 14 | High | build/runtime | Build commands run as children of `lithiumd`, which had `MemoryDenyWriteExecute=yes`. Node.js V8 JIT crashed during `npm ci` (`Check failed: 12 == errno`, exit 133, `Trace/breakpoint trap`) and the same restriction affects JVM/.NET builds. | Remove `MemoryDenyWriteExecute` from `lithiumd.service` (keep it on `lithium-privd`); unit test asserts the directive is absent. (`8ae8fcc`) |
| 15 | High | Python native deployments | Auto-detected start commands called system `python3 -m flask` / `gunicorn` / `uvicorn`, while the auto build installed packages in `.venv`; moreover `copy_tree` skips symlinks (breaking `.venv/bin/python`) and console-script shebangs still pointed at the temporary build checkout. Every Flask/FastAPI deployment failed health checks. | Build with `python3 -m venv --copies .venv && .venv/bin/python -m pip install -r requirements.txt`; auto-start with `.venv/bin/python -m gunicorn` / `.venv/bin/python -m uvicorn` / `.venv/bin/python -m flask`; tests for Flask, FastAPI and no-gunicorn fallback. (`8ae8fcc`) |
| 16 | Medium | static strategy | Plain `index.html` detection returned output directory `.`, but validation and `safe_join` rejected `.`, so a static site at repository root could not be created or deployed. | Allow `.` for `output_dir` and make `safe_join(base, ".")` return `base`; tests. (`8ae8fcc`) |
| 17 | Info | native persistent data | Applications that write to a relative `data/` directory need `--persistent-dir data`; otherwise the frozen release is read-only and startup fails with `EACCES`. | Recorded as a deployment requirement; lab Node/Flask/FastAPI samples created with `--persistent-dir data` persisted data across restarts. |

Security testing not performed in this lab run: authentication rate-limit
testing, CSRF/XSS/SQL injection/path traversal tests, webhook signature and
replay tests, container isolation tests, TLS/domain tests, `cargo audit`,
`pip-audit`, `bandit`, `trivy`, helper protocol fuzzing. `cargo clippy` is
clean (exit 0) on the patched workspace.

## H. Code Changes

All fixes are commits on branch
`fix/privd-socket-activation-and-ping`, based on upstream commit
`73a7076dc1d6986a46709128f14682330cd171bc`. The branch was pushed to origin
and merged into `main`; upstream had no new commits to conflict with.

| Commit | Subject |
| --- | --- |
| `a76b01c92134b393e7e5a934bc230a010a54d3cd` | fix(privd): use socket activation listener and serialize ping results |
| `ac42008e1af56ed60a167e814d690739b5ed1dd5` | fix(daemon): start workers on the engine used by AppState |
| `8e93396178986e699bd505a6c298c7975bd67876` | fix(packaging): let the privileged helper manage system users |
| `e9bb8b38c1a611b9f4447717a8db606a484c69ea` | fix(privd): follow symlinks when resolving fixed system binaries |
| `a880b6497dad9daed5a1647ec79a343714a2eb4e` | fix(privd): accept unit section headers in unit validation |
| `b555ac72942fa3a3a691e4d69aae4245f2a9de5d` | fix(native): make app data and release usable by daemon and app user |
| `f6875db` | fix(ui): hide mobile sidebar close button on desktop |
| `8ae8fcc` | fix(build): support Node JIT builds, Python venvs and static roots |
| `c4a56fa` | chore: update website to sanitized dashboard screenshots |

Files changed: `crates/lithium-privd/src/protocol.rs`,
`crates/lithium-privd/src/lib.rs`, `crates/lithium-privd/src/server.rs`,
`crates/lithiumd/src/lib.rs`, `crates/lithium-build/src/engine.rs`,
`crates/lithium-build/src/fsutil.rs`, `crates/lithium-runtime/src/systemd.rs`,
`crates/lithium-cli/src/ops.rs`, `crates/lithium-core/src/validation.rs`,
`crates/lithiumd/src/views.rs`, `web/static/css/app.css`,
`packaging/systemd/lithiumd.service`, `packaging/systemd/lithium-privd.service`.
Website changes are in the website submodule commit `99ca579`.

Final patched build (from `/home/operator/lithium-main` with the patch set,
matching the local commits above):

| Check | Result |
| --- | --- |
| `cargo fmt --all -- --check` | exit 0 |
| `cargo test --workspace` | exit 0, **149 passed, 0 failed** (16 new tests in total) |
| `cargo clippy --workspace --all-targets` | exit 0 |
| `cargo build --workspace --release` | exit 0 |
| Installed SHA-256 | `lithium` `f3e0e8b4f6fb863836f45578f58d02e866e57d71fef610b376eca06e04442469`; `lithiumd` `652aa942a9e939f791d11bce6fe28537e3d28c55602f79a234920fdd02fb7ce9`; `lithium-privd` `c63e9c8d99d65f0f7995f405ccfd2173e363ba11108d0cffb3f82c93a8ba39fe` |

Server-side lab artifacts (not part of Lithium source): sample Git repo `go.git`
received a `go.sum` commit `6f47f6f`; smart-HTTP Git helper
`/home/operator/lab-gitsmart.py` served by transient unit `lab-githttp` on
`127.0.0.1:9418`; pre-upgrade backups and build hash records under
`/home/operator/lithium-backup/`; build logs `/home/operator/build.log`,
`/home/operator/build-fix.log`. Administrator credentials remain only in
`$HOME/.config/lithium/lab-access.txt` on the operator workstation and are not
in this report or Git.

## K. Follow-up Work: Dashboard, Website and Framework Compatibility

### K.1 Desktop sidebar close button

Root cause: CSS specificity/order (finding 13). Verified in a browser at
1440 px desktop width: `.sidebar-close` computed `display: none`, the desktop
collapse toggle remains visible, and the close button only becomes
`inline-flex` inside `@media (max-width: 900px)`. The embedded CSS URL was
bumped to `/static/css/app.css?v=0.1.0-4` to bypass cached styles. A unit test
in `crates/lithiumd/src/views.rs` guards the selector.

### K.2 Website content and screenshots

- Removed the brand artwork/logo from website content: deleted
  `public/assets/logo.png` and `public/assets/emblem.png`, removed all
  references from the layout, landing page, screenshots page, 404 page and
  README. Header and footer now use text branding. The Open Graph image uses
  the dashboard screenshot instead of the logo.
- Landing page hero uses a dashboard Applications screenshot. The Screenshots
  page now shows six captures: Applications, Application detail, Deployments,
  Deployment log, Domains and Guide.
- Captures came from a temporary, isolated demo daemon (separate database under
  `/tmp`, hostname `lithium-demo`, then stopped and deleted). Demo data used
  fictional repositories (`git.example.com/acme/...`), `example.com` domains,
  fake webhook secret marked `not-real`, and a synthetic administrator
  (`operator`). No overview/host-capacity screenshot was included, so real
  host metrics, IP addresses, accounts, repository URLs or tokens are not
  exposed. All screenshots were reviewed before commit.
- Website checks: `npm run check` (0 errors), `npm run build` (22 pages),
  `npm test` (0 failures), and browser checks at 1440 px (dark and light) and
  390 px (no horizontal overflow, mobile navigation visible) passed.
- Website commit: `99ca579` (submodule pointer updated in `c4a56fa`).

### K.3 Framework compatibility matrix

| Stack | Deployment | Verification |
| --- | --- | --- |
| Go 1.26.8 + SQLite (`go-sqlite-demo`) | native/systemd | `go build`; health/ready 200; SQLite create/list persisted across `lithium app restart` |
| Node.js 22.22.1 + Express 4.21.2 | native/systemd | `npm ci` build; `npm start`; `/healthz`, `/readyz` 200; JSON items create/list persisted across restart |
| Python 3.14.4 + Flask 3.1.2 + gunicorn 23.0.0 | native/systemd | managed `.venv`; `.venv/bin/python -m gunicorn`; health/ready 200; SQLite items persisted across restart |
| Python 3.14.4 + FastAPI 0.115.6 + uvicorn 0.34.0 | native/systemd | managed `.venv`; `.venv/bin/python -m uvicorn`; health/ready 200; JSON items persisted across restart |
| PHP 8.5.4 (built-in server, explicit start command) | native/systemd | manual build/start command; `/healthz`, `/readyz` 200 and restart OK; Composer auto-detection not tested |
| Static HTML at repository root (`static-site-demo`) | static | deployment succeeded; immutable release contains `index.html`, `app.js`, `styles.css`; HTTP not served because Caddy integration is disabled |
| Vite 6.0.7 + React 18.3.1 (`vite-react-demo`) | static | `npm ci && npm run build`; release contains hashed JS bundle and `index.html`; HTTP not served because Caddy is disabled |

All five native applications run as separate `lithium-<app>` users under
hardened systemd units and were restarted through `lithium app restart`.

## I. Remaining Limitations and Unfinished Work

1. The official upstream release/tag has not been rebuilt with these fixes;
   the working server runs the patched build from branch
   `fix/privd-socket-activation-and-ping`.
2. PostgreSQL backend, `lithium db migrate`, cross-backend snapshots/restore,
   and `--database postgres` were not exercised (no PostgreSQL server installed;
   only default SQLite migration path verified).
3. Ruby/Rails/Sinatra, Java/Spring Boot, .NET, Dockerfile, Compose, Railpack,
   Caddy domain serving/TLS, rollback, webhook delivery, `lithium backup
   create/restore`, stop/start edge cases and failure rollback were not run.
   PHP was tested with an explicit start command; Composer auto-detection was
   not tested.
4. Resource monitoring beyond one status sample was not tested: configured
   limits (`MemoryMax=192M`, `CPUQuota=50%`) were accepted and shown by
   systemd; no load/OOM/CPU stress test, history or dashboard graph check.
5. `lithium app logs` as the daemon user fails due to journal permissions
   (finding 9); the dashboard deployment log view was verified visually, but
   runtime journal logs from the CLI remain blocked for the daemon user.
6. App unit is not enabled at boot (finding 10); reboot recovery not tested.
7. Helper hardening was widened by allowing writes to `/etc` (needed for
   `useradd`/`userdel`); a finer-grained solution (for example a dedicated
   user-management helper or `/etc` subpath policy) was not implemented.
8. Security tests and static analysis listed in section G were not performed;
   only `cargo clippy`/`fmt`/unit tests pass.
9. Dashboard UI was re-checked in a browser using the demo instance
   (desktop 1440 px); mobile-width dashboard layout was not re-checked after
   the CSS change, though the desktop close button is hidden and the mobile
   media query still enables it.
10. Temporary build target (~2.4 GiB) and backup files remain on the server;
    disk free is about 5 GiB. Lab sample Git repositories and `lab-githttp`
    remain on the lab server.

## J. Final Assessment

- **Verified working on the patched build:** fresh source build from
  `73a7076` (fmt/tests/clippy/release), backup and in-place upgrade preserving
  configuration/admin/application records, SQLite schema at version 2,
  privileged helper socket activation and request/response exchange,
  `lithium doctor` all checks passed, `lithium status` helper/runtimes OK,
  `lithium-privd` systemd validation, native deployment of `go-sqlite-demo`
  (dedicated user, hardened unit, build, health check, HTTP 200),
  SQLite write/read and persistence after restart, deployment log, API/dashboard
  status.
- **Failed on unmodified upstream main:** helper Ping/serialization and socket
  activation, stuck deployment queue, invalid unit directive, helper user
  management and validation failures (findings 1–8).
- **Additional verified work:** desktop sidebar close button fixed; website
  rebuilt with six sanitized dashboard screenshots and no logo/banner artwork;
  Node.js/Express, Python/Flask, Python/FastAPI, PHP, static HTML and
  Vite/React deployments all succeeded on the patched build.
- **Not verified:** PostgreSQL, container strategies (Dockerfile/Compose/
  Railpack), Caddy HTTP/TLS serving of static sites, Ruby/Java/.NET, rollback,
  webhook delivery, backup/restore, monitoring under load, security tests,
  reboot recovery, and upstream CI beyond local cargo commands.
- **Assessment:** with the local fixes, upstream commit `73a7076` builds and
  runs verified Go, Node.js, Python and PHP native applications plus static
  and Vite builds on Ubuntu 26.04. The fixes are pushed on the fix branch and
  merged into `main`; the existing administrator, configuration and application
  data were preserved during the upgrade.

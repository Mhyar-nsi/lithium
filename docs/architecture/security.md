# Security model

## Network exposure

- Default bind address is `127.0.0.1:8080`. Binding a non-loopback or wildcard
  address requires `allow_public_bind = true` (or
  `LITHIUM_ALLOW_PUBLIC_BIND=1`). Configuration validation fails otherwise.
- Public deployments are expected to sit behind a TLS reverse proxy. Set
  `cookie_secure = true` so session cookies carry `Secure`, and set
  `public_url` for generated webhook links.

## Authentication

- Passwords are hashed with Argon2id (random salt per password). Verification
  uses constant-time comparison.
- Sessions are random 256-bit tokens stored server-side as SHA-256 hashes with
  expiry (`session_hours`, default 12). The cookie is `HttpOnly`, `SameSite=Lax`
  and optionally `Secure`.
- Login failures are rate-limited per username (see `state.rs` limiter).
- The first administrator is created through `/setup`, which is only available
  while no user exists. After that `/setup` redirects to `/login`.
- The CLI uses a separate bearer token stored in `<run_dir>/cli.token` (mode
  0600), created on daemon start and compared in constant time. Bearer requests
  do not require CSRF tokens because no browser cookie is present.

## Authorization and CSRF

- The dashboard is single-tier: any authenticated user can manage applications.
- All dashboard state-changing forms are `POST` with the session CSRF token
  (`_csrf`, or `X-CSRF-Token` for API calls using cookie sessions); missing or
  wrong tokens return `403 Forbidden`.
- API requests authenticate with either a bearer token or a session cookie.

## HTTP hardening

Every response includes:

- `X-Content-Type-Options: nosniff`
- `X-Frame-Options: DENY`
- `Referrer-Policy: no-referrer`
- `Content-Security-Policy: default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; font-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'`
- `Permissions-Policy: camera=(), microphone=(), geolocation=()`
- `Cache-Control: no-store` unless a handler sets caching (static assets)
- `Strict-Transport-Security` when the request arrives with
  `X-Forwarded-Proto: https`
- Request bodies are limited to `max_body_bytes` (default 1 MiB).

## Secrets

- Secret environment variables (`is_secret`) are never returned by the API or
  rendered in HTML. API responses return `value: null` for them.
- Runtime environment files are written through `lithium-privd` with restricted
  ownership: `/var/lib/lithium/apps/<id>/config/environment` is mode `0600`
  `lithium:lithium` inside a `0700` `config/` directory. systemd reads it for
  the unit, and the application user cannot read the file directly.
- Webhook secrets are generated randomly per application and can be rotated;
  rotation invalidates the old secret immediately.
- Configuration `secrets/` directory is created with owner-only permissions.
- Repository URLs with embedded passwords are rejected; use deploy keys or a
  credential helper.

## Webhooks

`POST /webhooks/{app_id}`:

- Requires a valid `X-Hub-Signature-256: sha256=<hex>` (GitHub/Gitea) or
  `X-Gitea-Signature` HMAC-SHA256 over the raw body, or `X-Gitlab-Token`
  matching the shared secret. Missing/invalid signatures return `401`.
- Only push events are accepted; non-push events are ignored with `200`.
- Payloads carrying a `ref` must match `refs/heads/<app.branch>`.
- Each delivery ID (`X-GitHub-Delivery`, `X-Gitea-Delivery`,
  `X-Gitlab-Event-UUID`, or a SHA-256 of the body if absent) is recorded; a
  repeated ID is not deployed again. Delivery records older than 48 hours are
  pruned.
- Accepted pushes enqueue a deployment with trigger `webhook`. If a deployment
  for that application is already active, the response reports
  `already_deploying`.
- Invalid signatures are logged and written to the audit trail.

## Application isolation

- Native applications run as `lithium-<app>` with generated hardened units:
  `NoNewPrivileges=true`, `ProtectSystem=strict`, `ProtectHome=true`,
  `PrivateTmp=true`, empty `CapabilityBoundingSet`, `RestrictAddressFamilies`,
  `ProtectKernelTunables/Modules`, `ProtectControlGroups`, `RestrictRealtime`,
  `RestrictSUIDSGID`, `LockPersonality`, `UMask=0077`, `KillMode=mixed`.
- Writable paths are limited to the concrete release directory and configured
  persistent data volumes. Resource limits (`MemoryHigh`, `MemoryMax` with
  `MemorySwapMax=0` on cgroup v2, `CPUQuota`, `CPUWeight`, `TasksMax`) are
  emitted only when configured.
- Shared data parents `/var/lib/lithium` and `/var/lib/lithium/apps` are
  traverse-only (`0711`). Each application directory is `0710
  lithium:lithium-<app>` so one app user cannot list or read another app's
  directory, the control-plane database (`0640 lithium:lithium`), `/run/lithium`
  or `/etc/lithium`. Units do not receive the `lithium` group.
- Container strategies use rootless Podman or Docker; the daemon never exposes
  the container engine socket to applications.

## Auditing

Security-relevant actions (setup, login failures, app create/update/delete,
env/domain/volume changes, deployments, rollbacks, webhook rejections and
rotations, backups) are recorded in the `audit_events` table, exposed through
`GET /api/v1/audit` and shown on the settings page.

## Reporting vulnerabilities

See [SECURITY.md](../../SECURITY.md). Do not open public issues for security
reports.

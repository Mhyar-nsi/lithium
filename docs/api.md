# HTTP API reference

Base URL: `http://127.0.0.1:8080` (default). Authenticate with
`Authorization: Bearer <token>` using the value from `<run_dir>/cli.token`, or
with a dashboard session cookie plus `X-CSRF-Token` on state-changing requests.

Errors are JSON: `{"error": {"code": "...", "message": "..."}}`. Status codes
follow `lithium_core::LithiumError::status_code`: 400 invalid/config, 401
unauthenticated, 403 forbidden/CSRF/privileged, 404 missing, 409 conflict, 422
runtime/build/serialization, 500 internal (message hidden).

## System

| Method | Path | Description |
| ------ | ---- | ----------- |
| GET | `/health` | Liveness JSON (`{"status":"ok"}`). No auth. |
| GET | `/healthz` | Liveness JSON with service and version. No auth. |
| GET | `/api/v1/system` | Host snapshot, runtime availability, Caddy/helper status, effective config. |

## Applications

| Method | Path | Description |
| ------ | ---- | ----------- |
| GET | `/api/v1/apps` | List applications. |
| POST | `/api/v1/apps` | Create an application from `ApplicationInput` JSON (name required). Returns `201` with `application` and `webhook_secret`. |
| GET | `/api/v1/apps/{id}` | Application with domains, volumes, masked env vars, latest deployment and webhook secret. |
| PUT | `/api/v1/apps/{id}` | Update an application (`ApplicationInput`). |
| DELETE | `/api/v1/apps/{id}` | Stop/remove runtime resources and delete the record; persistent data is kept. |
| POST | `/api/v1/apps/{id}/deploy` | Queue a manual deployment (`202` with `deployment`). |
| POST | `/api/v1/apps/{id}/start` | Start the current release. |
| POST | `/api/v1/apps/{id}/stop` | Stop the application. |
| POST | `/api/v1/apps/{id}/restart` | Restart the application. |
| POST | `/api/v1/apps/{id}/rollback` | Body `{"deployment_id":"..."}`; queue a rollback (`202`). |
| GET | `/api/v1/apps/{id}/status` | Runtime status for the application. |
| GET | `/api/v1/apps/{id}/logs?lines=200` | Recent runtime log lines (1–2000). |
| GET | `/api/v1/apps/{id}/webhook` | Webhook URL and secret. |
| POST | `/api/v1/apps/{id}/webhook/rotate` | Rotate the webhook secret. |

`ApplicationInput` fields (all have defaults except `name`):

```json
{
  "name": "My App",
  "description": "",
  "repo_url": "https://github.com/you/app.git",
  "branch": "main",
  "commit_sha": null,
  "build_strategy": "native",
  "runtime": "systemd",
  "port": 3000,
  "restart_policy": "on-failure",
  "startup_timeout_secs": 30,
  "shutdown_timeout_secs": 15,
  "enabled": true,
  "build": {
    "build_command": null,
    "start_command": "./server",
    "base_dir": ".",
    "output_dir": null,
    "dockerfile": null,
    "build_context": null,
    "target_stage": null,
    "build_args": [],
    "build_memory_mb": null,
    "build_cpu_quota_percent": null,
    "build_timeout_secs": null,
    "cache": false,
    "persistent_dirs": []
  },
  "health": {
    "http_path": null,
    "tcp_port": null,
    "timeout_secs": 5,
    "interval_secs": 2,
    "retries": 5,
    "start_period_secs": 0
  },
  "resources": {
    "memory_high_mb": null,
    "memory_max_mb": null,
    "cpu_quota_percent": null,
    "cpu_weight": null,
    "tasks_max": null
  }
}
```

Validation highlights: `build_strategy` is one of `native`, `static`,
`railpack`, `dockerfile`, `compose`; `runtime` is `systemd`, `podman` or
`docker`; container strategies require a container runtime; static requires
`build.output_dir`; native requires a repository URL or a start command;
resource limits must be within documented ranges.

## Environment variables

| Method | Path | Description |
| ------ | ---- | ----------- |
| GET | `/api/v1/apps/{id}/env` | List variables with secret values masked (`null`). |
| POST | `/api/v1/apps/{id}/env` | Body `{"key","value","is_secret","scope"}`; `scope` is `both`, `build` or `runtime`. Upserts. |
| DELETE | `/api/v1/apps/{id}/env/{key}` | Delete a variable. |

## Domains and volumes

| Method | Path | Description |
| ------ | ---- | ----------- |
| GET | `/api/v1/apps/{id}/domains` | List domains. |
| POST | `/api/v1/apps/{id}/domains` | Body `{"hostname","port"?,"https"?}`. Hostnames are normalized; default port is the app port or 80; HTTPS defaults to true. If Caddy is enabled, the proxy configuration must apply or the domain is rolled back. |
| DELETE | `/api/v1/domains/{id}` | Delete a domain (reloads Caddy when enabled). |
| GET | `/api/v1/apps/{id}/volumes` | List persistent volumes. |
| POST | `/api/v1/apps/{id}/volumes` | Body `{"name","mount_path"}` (relative mount path under the app data directory). |
| DELETE | `/api/v1/apps/{id}/volumes/{volume_id}` | Remove the volume record; data is kept. |

## Deployments

| Method | Path | Description |
| ------ | ---- | ----------- |
| GET | `/api/v1/deployments?app_id=&limit=25&offset=0` | List deployments (limit 1–200) and total. |
| GET | `/api/v1/deployments/{id}` | Deployment and up to 128 KiB of its log. |
| POST | `/api/v1/deployments/{id}/cancel` | Request cancellation of an active deployment. |
| GET | `/api/v1/deployments/{id}/logs?tail=131072` | Log tail (1 KiB–8 MiB). |
| GET | `/deployments/{id}/stream` | Server-Sent Events log stream for the dashboard. Requires a session cookie. |

## Backups, audit and webhooks

| Method | Path | Description |
| ------ | ---- | ----------- |
| POST | `/api/v1/backups` | Create a database backup in `<data>/backups/`. SQLite: `lithium-<timestamp>.db` (`VACUUM INTO`). PostgreSQL: `lithium-<timestamp>.snapshot.json` (logical snapshot). Returns the path. |
| GET | `/api/v1/audit?limit=100` | Recent audit events (1–500). |
| POST | `/webhooks/{app_id}` | Repository webhook receiver. No bearer auth; verified by signature/token. |

Webhook responses: `401` missing/invalid signature, `400` invalid JSON, `200`
ignored (non-push event or branch mismatch), `202` with status `queued`,
`duplicate` or `already_deploying`, `404` unknown app or webhooks disabled,
`503` deployment could not be queued.

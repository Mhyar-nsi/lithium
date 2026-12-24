# Tutorial: deploy your first application

This tutorial takes you from a fresh Linux server to a running application with
a domain, environment variables and automatic deployments. It uses the web
dashboard and the `lithium` CLI side by side. Every page in the dashboard also
has a shorter version of these steps under **Guide** in the sidebar.

Estimated time: 15 minutes after the server has Rust and `git`.

## 1. Install Lithium

Requirements: Linux with systemd (Ubuntu 22.04+/Debian 12+, x86_64 or ARM64),
root access, Rust 1.80+, `git`.

```bash
git clone https://github.com/Mhyar-nsi/lithium.git
cd lithium
cargo build --workspace --release
sudo ./target/release/lithium install
```

`lithium install` copies the three binaries to `/usr/local/bin`, creates the
`lithium` system user and the `/etc/lithium`, `/var/lib/lithium` and
`/run/lithium` directories, writes a default `/etc/lithium/config.toml`, and
enables `lithium-privd.socket` and `lithiumd.service`.

Check the result:

```bash
lithium doctor
lithium status
```

`doctor` checks the platform, the helper socket, the daemon, the database and
optional tools (`git`, `caddy`, `podman`/`docker`, `railpack`).

## 2. Open the dashboard

`lithiumd` binds to `127.0.0.1:8080`. From your laptop, open an SSH tunnel:

```bash
ssh -L 8080:127.0.0.1:8080 <user>@<server>
```

Then open <http://127.0.0.1:8080/setup> and create the first administrator
(password: at least 12 characters). After setup, that page is closed.

> For public access, place a TLS reverse proxy in front of Lithium, set
> `allow_public_bind = true` and `cookie_secure = true` in
> `/etc/lithium/config.toml`, and restart `lithiumd`.

## 3. Create an application

A small example: a Node.js HTTP server on port 3000.

1. Go to **Applications → New application**.
2. Fill the form:
   - **Name:** `hello-api` (the identifier `hello-api` is generated for you)
   - **Repository URL:** `https://github.com/<you>/hello-api.git`
   - **Branch:** `main`
   - **Application port:** `3000`
   - **Build strategy:** `Native (systemd)`
   - **Runtime:** `systemd (native)`
   - **Build command:** `npm ci && npm run build` (leave empty if not needed)
   - **Start command:** `node server.js`
   - **Health check HTTP path:** `/healthz`
3. Press **Create application**.

The same application from the CLI:

```bash
lithium app create --name "Hello API" \
  --repo https://github.com/you/hello-api.git \
  --branch main \
  --strategy native \
  --start-command "node server.js" \
  --port 3000 \
  --health-path /healthz
```

The CLI prints the application identifier; the examples below use `<app-id>`.

## 4. Deploy and read the log

Press **Deploy** on the application page, or run:

```bash
lithium app deploy <app-id> --watch
```

What happens:

1. The deployment is queued. Concurrency is limited by `build_concurrency`.
2. The repository is cloned at the branch head (or the exact commit you set).
3. The build command runs as the unprivileged `lithiumd` user with the build
   limits from the configuration.
4. A new immutable release is written under
   `/var/lib/lithium/apps/<app-id>/releases`.
5. The environment file and systemd unit are installed, the service starts,
   and the health check runs.
6. Only after a successful health check does `current` switch to the new
   release.

The deployment detail page streams the log with Server-Sent Events. You can
cancel a running deployment; child processes are terminated. If the build or
health check fails, the previous release is restored automatically and the
error is shown on the deployment.

Useful commands:

```bash
lithium deployments list --app <app-id>
lithium app logs <app-id> --lines 200
lithium app restart <app-id>
```

## 5. Add environment variables

Open the **Environment** tab. Mark passwords and API keys as **secret**: the
value is stored, shown as dots, and never returned by the API or the HTML
again.

```bash
lithium app env set <app-id> APP_ENV production --scope runtime
lithium app env set <app-id> DATABASE_URL 'postgres://user:pass@host/db' --secret --scope runtime
lithium app env list <app-id>
```

Scopes:

- `runtime` — written to the environment file used by the running service.
- `build` — passed to the build command only.
- `both` — both.

Variables changed after a deployment take effect on the next deploy or restart
of the application.

## 6. Serve a domain with HTTPS

1. Create an A or AAAA DNS record that points the hostname at this server.
2. Allow inbound TCP 80 and 443 through the firewall.
3. Install Caddy on the server. Even without Caddy, save the domain first.
4. Enable the Caddy integration in `/etc/lithium/config.toml`:

   ```toml
   [caddy]
   enabled = true
   config_path = "/etc/lithium/caddy/Caddyfile"
   admin_url = "http://127.0.0.1:2019"
   caddy_path = "caddy"
   acme_email = "admin@example.com"
   ```

   Then restart `lithiumd`:
   `sudo systemctl restart lithiumd`.
5. Open the application's **Domains** tab and add the hostname, or run:

   ```bash
   lithium app domains add <app-id> app.example.com
   ```

Lithium writes one managed Caddyfile, validates it with `caddy validate`,
installs it through the privileged helper and reloads Caddy through its loopback
admin API. If Caddy rejects the configuration, the domain is not saved.
Certificate issuance is done by Caddy through ACME; watch the Caddy logs for
the certificate result.

For a `static` application, the build output directory (`output_dir`, default
`dist`) is copied into an immutable release and served by Caddy `file_server`.
Static applications need Caddy for HTTP.

## 7. Deploy on every push (webhooks)

The application overview shows the webhook URL and signing secret. From the
CLI:

```bash
lithium app webhook <app-id>          # URL and secret
lithium app webhook-rotate <app-id>   # replace the secret
```

Add the webhook in your Git host:

- **GitHub / Gitea:** payload URL
  `https://<your-domain>/webhooks/<app-id>`, content type
  `application/json`, secret = the Lithium webhook secret, push events.
- **GitLab:** secret token = the Lithium webhook secret.

A push to the configured branch queues a deployment. Requests must carry a
valid `X-Hub-Signature-256` / `X-Gitea-Signature` (HMAC-SHA256 of the raw body)
or `X-Gitlab-Token`. Delivery IDs are recorded so replayed deliveries are
ignored. Other branches and non-push events are ignored with `200`.

The webhook endpoint must be reachable from the Git host. For a loopback-only
dashboard, expose `/webhooks/` through your TLS reverse proxy or set
`public_url` in the configuration.

## 8. Roll back

Every successful deployment stays on disk. To go back to an earlier release:

- Dashboard: open the **Deployments** tab of the application and press
  **Roll back** on the target deployment.
- CLI:

  ```bash
  lithium deployments list --app <app-id>
  lithium app rollback <app-id> <deployment-id>
  ```

Rollback creates a new deployment record that activates the old release. It
does not rebuild; the recorded release is reused. Persistent directories are
shared across releases, so uploads and databases stay in place.

## 9. Backups and recovery

```bash
lithium backup create
```

Backups are consistent SQLite copies written to
`<data_dir>/backups/` with owner-only permissions. You can also press
**Create backup now** in **Settings**.

Restore (offline only):

```bash
sudo systemctl stop lithiumd
lithium backup restore <file> --yes
sudo systemctl start lithiumd
```

Verify with `lithium status` and check the audit log in **Settings**.

## Deployment strategies

| Strategy | How it works | Needs |
| -------- | ------------ | ----- |
| `native` | Checkout, optional build, start command run as `lithium-<app>` under systemd | systemd |
| `static` | Build, copy `output_dir` into a release, serve with Caddy `file_server` | Caddy |
| `dockerfile` | `podman`/`docker build` with optional build args and target stage | Podman/Docker |
| `compose` | Validate a supported Compose subset, then `compose up -d` | Podman/Docker |
| `railpack` | Railpack (0.x) detects the project and builds an OCI image | Railpack + Podman/Docker |

See the strategy guides in [docs/deployment](../deployment/native.md) for
details and limits.

## Troubleshooting

**Deployment failed.** Open the deployment log on the detail page. The most
common causes are a missing build command, a wrong start command, the process
not listening on the configured port, or a health path that returns a non-2xx
status.

**Privileged helper unreachable.** Check that `lithium-privd.socket` and
`lithium-privd.service` are active (`systemctl status lithium-privd.socket`),
and run `lithium doctor`. The daemon never runs as root; privileged actions go
through the helper.

**Static application returns nothing.** Static applications are served by
Caddy. Enable `[caddy] enabled = true`, add a domain and check that DNS points
at the server.

**Cannot open the dashboard.** The dashboard binds to `127.0.0.1` by default.
Use an SSH tunnel, or place a TLS reverse proxy in front and enable
`allow_public_bind` and `cookie_secure`.

**Where are the logs?** Deployment logs are stored in
`<data_dir>/logs/deployments/<deployment-id>.log` (bounded to 2 MiB). Runtime
logs of a native application come from `journalctl -u lithium-app-<app-id>`.

## Next steps

- [Operations runbook](../operations/runbook.md) — health checks, backups,
  upgrades and incident steps.
- [Security model](../architecture/security.md) — users, units, secrets, helper
  protocol.
- [Privileged helper protocol](../architecture/privileged-helper.md).
- [HTTP API reference](../api.md).

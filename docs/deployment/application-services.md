# Application databases and services

Lithium manages the lifecycle of your applications. It does **not** provision
or administer the databases, caches, queues, message brokers or object storage
that those applications use. Those services are user-managed.

## Control plane versus application services

| Layer | Owned by | What it stores | Supported choices |
| ----- | -------- | -------------- | ----------------- |
| Lithium control plane | Lithium | Applications, deployments, env vars, domains, volumes, users, sessions, webhook secrets, audit events | SQLite or PostgreSQL (see [database](../database.md)) |
| Application services | You | Your application's own data and messages | PostgreSQL, MySQL/MariaDB, MongoDB, Redis, RabbitMQ, NATS, S3-compatible object storage (for example MinIO) and others |

The Lithium control-plane database is internal to the platform. Never point
`[database]` in `/etc/lithium/config.toml` at an application database. The
opposite is also true: an application connects to its own services, not to
Lithium's control-plane database.

Lithium does not create databases, roles, buckets, exchanges or schemas, and
does not run your application migrations. Create those resources in the
service and run migrations from your application or build/start command.

## Passing connection settings to applications

Application services are reached through ordinary environment variables. Store
credentials as secret variables and keep non-secret settings separate:

```bash
lithium app env set my-api DATABASE_URL \
  'postgres://app:CHANGE_ME@127.0.0.1:5432/app?sslmode=disable' \
  --secret --scope runtime
lithium app env set my-api REDIS_URL 'redis://127.0.0.1:6379' --scope runtime
```

- `--scope runtime` variables are passed to the running application (and to
  native `systemctl` units through the application environment file). For
  Compose projects, runtime variables are also available for `${VAR}`
  interpolation in the Compose file.
- `--scope build` and `--scope both` variables are available during builds. Do
  not put runtime database passwords in build scope unless the build genuinely
  needs them.
- `lithium app env list` and the API show secret values as hidden (`value:
  null` in JSON). Secret values are written to the application's restricted
  environment file, not to logs or the application record.
- Repository URLs must not contain credentials. Credentials belong in
  application environment variables.

## Native and Dockerfile applications

Native systemd applications and single-container Dockerfile applications run
outside Compose. They reach services that listen on the host or on another
reachable address.

- Bind service ports to `127.0.0.1` when only local applications need them.
  Do not expose database ports on public interfaces.
- If the service runs on another host, use that host's private address and
  configure TLS and authentication for the connection.
- A native app on the same host can use `127.0.0.1:<port>`. A Dockerfile
  container cannot reach the host's loopback address; use the container
  gateway address instead (usually `172.17.0.1` on a default Linux Docker
  bridge). Publish the service on that gateway address only, not on all
  interfaces.

Example for a container that needs host PostgreSQL:

```yaml
# host-services compose fragment (user-managed test service)
ports:
  - "127.0.0.1:15432:5432"          # native apps
  - "172.17.0.1:15434:5432"         # Docker containers
```

```bash
lithium app env set my-container DATABASE_URL \
  'postgres://app:CHANGE_ME@172.17.0.1:15434/app?sslmode=disable' \
  --secret --scope runtime
```

The application user still needs permission to open that port (host firewall
rules are your responsibility).

## Compose applications

For the `compose` strategy, Lithium runs the services declared in the
repository's Compose file as one project named `lithium-<app-id>`.

- Services in the same Compose project reach each other over the project
  network by service name and the service's internal port, for example
  `postgres:5432`, `redis:6379`, `mysql:3306`, `mongo:27017`, `rabbitmq:5672`,
  `nats:4222`, `minio:9000`.
- Do not publish internal service ports to the host unless you have a specific
  reason. Publish only the application's HTTP port. Lithium's strict Compose
  validator accepts `ports`; the test fixtures use
  `"0.0.0.0:${APP_PORT:-4100}:3000"` so the application port can be changed
  without editing the Compose file.
- Credentials can come from Lithium application env vars through Compose
  variable substitution (`${POSTGRES_PASSWORD}`). Do not commit real secrets
  in `compose.yaml`; keep the placeholders in the file and set the secret value
  with `lithium app env set`.
- Use `depends_on` health conditions so the application starts after its
  datastore is ready. Use named volumes so data survives container restarts.
  Named volumes belong to the project and are preserved when the application is
  stopped or deleted; removing them is your decision.
- The application runtime environment receives only the variables you pass
  through the Compose service's `environment` section. Lithium app env vars
  are used for Compose interpolation but are not injected into every container
  automatically.

## Tested service combinations

The integration fixtures in
[`tests/fixtures/integration/`](../../tests/fixtures/integration/) connect real
applications to real services through Lithium:

| Fixture | Strategy / runtime | Services | Verified behavior |
| ------- | ------------------ | -------- | ----------------- |
| `node-postgres-redis` | Compose / Docker | PostgreSQL 16, Redis 7 | Fastify API, BullMQ worker, CRUD, queue job result, persistence across stop/start and dependency restart |
| `go-postgres` | Native / systemd, and Dockerfile / Docker | PostgreSQL 16 | `pgx` queries, record create/list, HTTP health, hardened unit, dependency outage returns 503 and recovers |
| `python-mongodb` | Native / systemd | MongoDB 7.0 | FastAPI and `pymongo` insert/list, dependency outage returns 503 and recovers |
| `service-matrix` | Compose / Docker | MariaDB 11.4, MongoDB 7.0, Redis 7, RabbitMQ 3.13, NATS 2.10, MinIO | Transaction, document update, TTL, publish/consume/ack, publish/receive, object upload/download, data persistence, only app port published |
| `static-site` | Static / Caddy | Caddy reverse proxy | Release files served with HTTP 200 and 404 for missing files when a domain is configured |
| `host-services` | Helper Compose project | PostgreSQL 16, MongoDB 7.0 | Loopback and Docker bridge PostgreSQL endpoints for native and container fixtures |

Image notes: the MinIO fixture uses a pinned
`bitnamilegacy/minio:2025.7.23-debian-12-r5` image because the previously used
`minio/minio` image was not available from Docker Hub during acceptance
testing. The MySQL fixture uses `mariadb:11.4` as a MySQL-compatible service.
Pin the image tag you verify and replace it with a maintained S3-compatible
image in your own deployment.

## Security checklist

- Keep service ports on loopback or a private container network. Publish only
  the application port that clients need.
- Use separate service credentials for each application. Do not reuse the
  control-plane database credentials.
- Set passwords with `lithium app env set ... --secret --scope runtime`; avoid
  putting them in `compose.yaml`, Git, deployment logs or the CLI shell
  history.
- Enable authentication and TLS on services that cross host boundaries.
- Back up application volumes and databases separately. Lithium database
  backups contain only control-plane data.
- Run migrations from the application release, and keep them compatible with
  rollbacks.

## Related documentation

- [Database architecture](../database.md) — control-plane backends and backups
- [Compose deployments](compose.md) — Compose subset and lifecycle
- [Dockerfile deployments](dockerfile.md) — container ports and volumes
- [Native deployments](native.md) — systemd units and environment files
- [Acceptance testing](../testing/acceptance.md) — automated fixture runner

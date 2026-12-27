# Integration fixtures

These small applications are real services used by the Lithium acceptance
tests. They are not part of the Lithium binaries. Deploy them on a disposable
Linux VM with systemd and a container engine.

## Fixtures

| Directory | Purpose | Runtime / strategy |
| --------- | ------- | ------------------ |
| `node-postgres-redis/` | Fastify API, BullMQ worker, PostgreSQL and Redis in one Compose project | `compose` / `docker` |
| `go-postgres/` | Go `pgx` API, hardened native unit, and a Dockerfile for the `dockerfile` strategy | `native` / `systemd`, `dockerfile` / `docker` |
| `python-mongodb/` | FastAPI application with `pymongo` | `native` / `systemd` |
| `service-matrix/` | Compose project with MariaDB, MongoDB, Redis, RabbitMQ, NATS and MinIO plus one app service | `compose` / `docker` |
| `static-site/` | Plain HTML/CSS/JS release for the static strategy and Caddy file server | `static` |
| `host-services/` | Shared PostgreSQL and MongoDB containers for native and Dockerfile fixtures | helper Compose project |

## Service images

The fixtures use pinned tags:

- `postgres:16-alpine` — tested with PostgreSQL 16.16
- `mariadb:11.4` — tested with MariaDB 11.4.14
- `mongo:7.0.16`
- `redis:7-alpine`
- `rabbitmq:3.13-management-alpine`
- `nats:2.10.24-alpine`
- `bitnamilegacy/minio:2025.7.23-debian-12-r5` — the official `minio/minio`
  image was unavailable from Docker Hub during acceptance testing; replace it
  with a maintained S3-compatible image when needed

## Endpoints

| Fixture | Methods and paths |
| ------- | ----------------- |
| `node-postgres-redis` | `GET /healthz`, `GET /readyz`, `GET /records`, `POST /records`, `POST /jobs`, `GET /jobs/:id`, `GET /integration-check` |
| `go-postgres` | `GET /healthz`, `GET /readyz`, `GET /db-info`, `GET /records`, `POST /records` |
| `python-mongodb` | `GET /healthz`, `GET /readyz`, `GET /items`, `POST /items` |
| `service-matrix` | `GET /healthz`, `GET /readyz`, `GET /matrix/check`, `GET /records`, `POST /records` |
| `static-site` | `/index.html`, `/app.js`, `/styles.css` through Caddy when a domain is configured |

## Configuration notes

- Required secret environment variable names are `POSTGRES_PASSWORD`,
  `MYSQL_PASSWORD`, `MYSQL_ROOT_PASSWORD`, `RABBITMQ_PASSWORD` and
  `MINIO_PASSWORD`. Generate random values for each test run; never commit real
  secrets.
- Compose fixtures accept an optional `APP_PORT` variable for the published
  application port. Defaults are `4100` for `node-postgres-redis` and `4200`
  for `service-matrix`.
- `host-services/compose.yaml` accepts `HOST_PG_PORT` (default `15432`),
  `HOST_PG_DOCKER_PORT` (default `15434`), `HOST_PG_GATEWAY` (default
  `172.17.0.1`) and `HOST_MONGO_PORT` (default `27018`).
- `go-postgres/go.mod` includes the indirect requirements needed for an
  offline-safe build; `package-lock.json` files are committed for `npm ci`.
- The Dockerfiles set readable ownership (`COPY --chown=node:node` and
  `chmod -R a+rX /app`) because repositories checked out by Lithium can be
  read-only to the container `node` user.

## Docker daemon access

When Lithium runs a Compose or Dockerfile deployment with the Docker runtime,
the `lithium` service user must be able to run `docker` commands without a
terminal. On the test VM the `lithium` user was added to the `docker` group,
followed by `systemctl restart lithiumd`. Verify with:

```bash
runuser -u lithium -- docker info >/dev/null && echo docker-ok
```

## Using the fixtures

The reusable runner in [`tests/acceptance/run-acceptance.sh`](../../acceptance/run-acceptance.sh)
creates Git repositories from these directories, starts `host-services` and
serves the repositories over loopback HTTP. It deploys each fixture through
the Lithium CLI and runs real HTTP checks. See
[Acceptance testing](../../../docs/testing/acceptance.md) for requirements,
options and the verified results.

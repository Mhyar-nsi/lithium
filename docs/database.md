# Database architecture

Lithium stores its own control-plane data in either **SQLite** or
**PostgreSQL**. The backend is chosen at installation time and can be changed
later with a verified offline migration. This database stores applications,
deployments, env vars, domains, volumes, users, sessions, webhook secrets and
delivery records, settings and audit events. It is unrelated to the databases
that deployed applications use; PostgreSQL, MySQL/MariaDB, MongoDB, Redis,
RabbitMQ, NATS and S3-compatible storage for applications are user-managed
services. See [Application databases and services](deployment/application-services.md).

## Backend abstraction

`lithium-db` exposes one backend-neutral handle, `Database`, with one method
per operation. Two implementations back it:

- `SqliteDb` (`crates/lithium-db/src/sqlite.rs`, `apps.rs`, `auth.rs`,
  `deployments.rs`, `misc.rs`) — the original embedded backend.
- `PostgresDb` (`crates/lithium-db/src/postgres.rs`, `pg_*.rs`) — a bounded
  synchronous connection pool.

Both backends have separate migration sets in `migrations.rs`. The schema is
kept equivalent: same tables, columns and constraints, same version numbers,
timestamps stored as UTC RFC 3339 text with millisecond precision. `int4` is
used on PostgreSQL where SQLite uses `INTEGER`, `BOOLEAN` where SQLite uses 0/1
integers, and `BIGSERIAL` for `audit_log.id`.

## SQLite backend

- WAL journal mode, `synchronous = NORMAL`, `foreign_keys = ON`,
  `wal_autocheckpoint = 1000`, busy timeout 5 seconds.
- One serialized writer connection; a pool of up to 4 reader connections for
  file-backed databases.
- Embedded migrations run in transactions at startup; already applied versions
  are skipped. `PRAGMA integrity_check` runs before serving.
- Backups use `VACUUM INTO` to a new file with mode 0600. Restore checks
  `PRAGMA integrity_check` and the `schema_migrations` table before replacing
  the file atomically (the daemon must be stopped).
- WAL is checkpointed with `TRUNCATE` during graceful shutdown.

**When to use it:** single-node installs, small VPS instances, no external
service to operate. **Limits:** one writer at a time and no shared storage.
Do **not** put the SQLite file on NFS, SMB or any other network filesystem
whose locking semantics are not reliable; use PostgreSQL for shared or
multi-host setups.

## PostgreSQL backend

- Pool of synchronous `postgres` clients. `database.postgres_max_connections`
  (default 4, range 1–64) bounds total connections. When all connections are
  busy, callers wait up to the connect timeout and then get a clear error.
- Connections are opened lazily (first one at startup). Connection attempts use
  bounded exponential backoff (`postgres_connect_retries`, default 5, start
  250 ms, cap 5 s) and a connect timeout (`postgres_connect_timeout_secs`,
  default 10).
- Connections closed by the server (for example after a PostgreSQL restart)
  are detected and discarded when checked out; the next operation opens a new
  connection. There is no background reconnect loop and no polling.
- Migrations run under `pg_advisory_lock` so two daemons starting together do
  not race; each migration runs in its own transaction and the lock is released
  even on failure.
- Unique-constraint violations are mapped to conflict errors (application id,
  domain hostname, volume name) like the SQLite backend.

### Connection URL and TLS

The URL uses the libpq form:

```text
postgres://user:password@host:5432/lithium?sslmode=verify-full&sslrootcert=/etc/ssl/certs/lithium-ca.pem
```

`sslmode` values:

| Mode | Behaviour |
| ---- | --------- |
| `disable` | No TLS. Only for local sockets/trusted hosts. |
| `prefer` (default) | TLS when the server offers it, no certificate verification (libpq semantics). |
| `require` | TLS required, no certificate verification. |
| `verify-ca`, `verify-full` | TLS required and the server certificate and hostname are verified against system roots or `sslrootcert`. TLS 1.2 is the minimum version. |

`sslrootcert` is read as a PEM file. Percent-encoded user names and passwords
are supported.

### Credential handling

- The URL is a secret. It is read from `LITHIUM_DATABASE_URL` (environment) or
  from `database.postgres_url_file` (default
  `/etc/lithium/secrets/database-url`, mode 0640 `root:lithium`, directory
  `/etc/lithium/secrets` mode 0750 `root:lithium`).
- Lithium never accepts the URL as a command-line argument. `lithium install`
  and `lithium db migrate` take `--database-url-file <path>` or
  `--url-file <path>`.
- `Debug` output, configuration summaries, logs, dashboard pages and
  `lithium doctor` show only a redacted URL (`postgres://user:***@host/db`).
- Passwords are not echoed by the installer prompt (terminal echo is turned
  off) and are never written to configuration files or logs.
- The URL file permission is checked by `lithium doctor`, which warns when it
  is readable by other users.

## Configuration

```toml
[database]
backend = "sqlite"          # or "postgres"
# postgres_url_file = "/etc/lithium/secrets/database-url"
postgres_max_connections = 4
postgres_connect_timeout_secs = 10
postgres_connect_retries = 5
```

Environment overrides: `LITHIUM_DATABASE_BACKEND`,
`LITHIUM_DATABASE_URL_FILE`, `LITHIUM_DATABASE_URL`,
`LITHIUM_POSTGRES_MAX_CONNECTIONS`. `LITHIUM_DB_PATH` still sets the SQLite
file (or the top-level `db_path` key).

## Installation

`sudo lithium install` on a terminal starts a wizard:

```text
Select your internal database:

[1] SQLite
    Lightweight, embedded, no external database service.
    Recommended for small single-server installations.

[2] PostgreSQL
    External database, connection pooling, better support
    for higher concurrency and larger deployments.

Choose database [1]:
```

- SQLite: asks for the database path (default
  `/var/lib/lithium/lithium.db`), creates the schema and runs an integrity
  check. An existing database is opened, never reset.
- PostgreSQL: asks for host, port (5432), database name (`lithium`), user
  (`lithium`), password (hidden) and SSL mode, writes the URL to
  `/etc/lithium/secrets/database-url` (mode 0640 `root:lithium`), connects,
  runs migrations and verifies the schema before continuing. If verification
  fails, installation stops and the generated URL file is removed.

Non-interactive installation requires an explicit choice:

```bash
sudo lithium install --database sqlite
sudo lithium install --database sqlite --db-path /srv/lithium/lithium.db
sudo lithium install --database postgres --database-url-file /root/lithium-db-url
```

`--database-url-file` must point to a file containing only the URL (mode 0640
or stricter). Without a terminal and without `--database`, the installer
refuses to guess instead of opening a prompt.

Re-installing keeps the existing configuration and backend. Passing a
different `--database` for an existing configuration is an error that points to
`lithium db migrate`.

PostgreSQL requirements: the database and role must exist (for example
`CREATE ROLE lithium LOGIN PASSWORD '...'; CREATE DATABASE lithium OWNER lithium;`),
and the role needs permission to create tables and indexes in the `public`
schema.

## Moving data between backends

`lithium db migrate` copies all control-plane data using a verified logical
snapshot:

```bash
# stop the daemon first: the source must be write-consistent
sudo systemctl stop lithiumd

# SQLite -> PostgreSQL, then switch the configuration file
sudo lithium db migrate --to postgres \
  --url-file /etc/lithium/secrets/database-url --switch

# PostgreSQL -> SQLite, then switch the configuration file
sudo lithium db migrate --to sqlite \
  --sqlite-path /var/lib/lithium/lithium.db --switch

sudo systemctl start lithiumd
```

Steps performed by the command:

1. Refuses to run while `lithiumd` answers on its bind address.
2. Checks the source schema version against the current release.
3. Exports a consistent snapshot in one read transaction.
4. Writes a pre-migration backup to
   `<data_dir>/backups/pre-migrate-<timestamp>.snapshot.json` (mode 0600).
5. Opens the target (PostgreSQL runs migrations), refuses a non-empty target
   unless `--replace` is given, and asks for confirmation unless `--yes`.
6. Imports the snapshot in one transaction, then verifies integrity, row counts
   and the exact checksum of every table.
7. With `--switch`, updates the configuration file (the `[database]` section
   and `db_path`/`postgres_url_file`). Comments in the file are normalized when
   this rewrite happens.
8. The original database is **not** deleted or modified.

Both directions preserve application, deployment, domain, volume, env-var,
user and session identifiers, timestamps, password hashes, webhook secrets and
audit history. Back up the old database file/URL until you have verified the
new backend in production.

`lithium db status` prints the configured backend, a redacted target, schema
version and row counts.

## Backup and restore

Backups are written to `<data_dir>/backups/` with mode 0600.

| Backend | `lithium backup create` produces | Contents |
| ------- | -------------------------------- | -------- |
| SQLite | `lithium-<timestamp>.db` | `VACUUM INTO` snapshot of the database file |
| PostgreSQL | `lithium-<timestamp>.snapshot.json` | logical snapshot: all tables as canonical text rows |

A logical snapshot contains `format`, `backend`, `created_at`,
`schema_version`, per-table rows, per-table row counts and a SHA-256 checksum
over format, schema version and data. Restore and migration always verify
format, schema version, checksum, table set, row shape and counts before
touching data. A file that exists but fails verification is rejected.

```bash
# while the daemon runs
lithium backup create

# offline restore (refuses while /health answers)
sudo systemctl stop lithiumd
lithium backup restore <file> --yes
sudo systemctl start lithiumd
```

- SQLite `.db` files restore into SQLite only.
- `.snapshot.json` files restore into PostgreSQL, and also into SQLite
  (rows are replaced in one transaction, then foreign keys and counts are
  verified).
- PostgreSQL restore replaces all rows in one transaction; a failed or
  tampered restore leaves existing data unchanged.
- Backups are not pruned automatically. Copy them off the host and keep only
  what your retention policy requires.
- An app's persistent data (`<data_dir>/apps/<id>/data`) is not part of any
  database backup.

## Verification

```bash
cargo test --workspace --locked                       # all unit tests (SQLite)

# real PostgreSQL server required; this database is wiped by the tests
LITHIUM_TEST_DATABASE_URL="postgres://lithium:secret@127.0.0.1:5432/lithium_test?sslmode=disable" \
  cargo test -p lithium-db --test backends -- --ignored --test-threads=1
```

`crates/lithium-db/tests/backends.rs` covers: fresh migrations, CRUD for all
entities, unique/foreign-key constraints, cascades, session expiry, deployment
transitions and prune, concurrent access through the pool, pool connection
limit, sqlite→PostgreSQL migration with exact checksum equality, PostgreSQL
backup/restore, tampered backup rejection, PostgreSQL→SQLite migration and
bounded retry failure (with no password in the error text).

On the acceptance VM these ignored tests passed against an isolated
PostgreSQL 16 container (`lithium-acceptance-pg-test`): 3 passed, 0 failed.
The live SQLite control plane also produced a valid backup with
`lithium backup create`. See [Acceptance testing](testing/acceptance.md).

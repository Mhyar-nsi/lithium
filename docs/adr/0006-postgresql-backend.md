# ADR 0006: Dual database backends (SQLite and PostgreSQL)

## Status

Accepted.

## Context

The control plane originally used embedded SQLite only (ADR 0002). That is the
right default for single-node, small VPS installations: no external service, low
memory, simple backups. Some operators need higher write concurrency, a managed
database with its own backup/PITR policy, or a database that is not stored on
the application host.

## Decision

- Keep SQLite as the default backend and keep `SqliteDb` unchanged in its
  concurrency model (one serialized writer, bounded reader pool, WAL).
- Add `PostgresDb` using the synchronous `postgres` crate with a small bounded
  pool (default 4 connections), bounded connection retries with exponential
  backoff, `native-tls` with libpq-style `sslmode` (including `verify-full` and
  `sslrootcert`), and advisory-locked migrations.
- Introduce `Database` as a thin enum dispatcher with the existing method
  signatures, so business logic, HTTP handlers, the deployment engine and the
  CLI do not change.
- Keep separate SQL migration files per dialect but keep version numbers and
  logical schema identical so data can move between backends.
- Use a backend-neutral JSON logical snapshot for PostgreSQL backups, for
  cross-backend migration (`lithium db migrate`) and for restore verification
  (format, schema version, row counts, SHA-256 checksum, row shape).
- Credentials are only accepted from a file or an environment variable, never
  from process arguments, and are redacted in every display or error path.

## Consequences

- Two SQL implementations of the same operations must be kept in sync; the
  PostgreSQL integration tests in `crates/lithium-db/tests/backends.rs` and the
  shared schema version check guard this.
- The `postgres` crate brings a small TLS stack (`native-tls`); SQLite builds
  still work without a database server or OpenSSL headers on Windows
  (Schannel) and need `openssl-dev`/`pkg-config` on Linux build hosts.
- Logical snapshots are not PostgreSQL physical backups; operators who need
  point-in-time recovery should also use their PostgreSQL provider's tooling.

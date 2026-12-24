# ADR 0002: Embedded SQLite persistence

## Status

Accepted.

## Context

Lithium manages a small number of applications, deployments and users per
server. An external database server would add operational weight and another
service to secure and back up.

## Decision

- Use SQLite through `rusqlite` with the bundled SQLite library (no system
  dependency).
- Enable WAL mode, foreign keys and a 5 second busy timeout.
- Serialize writes through one connection and use a small read pool (max 4).
- Embed schema migrations and apply them idempotently at startup; run
  `PRAGMA integrity_check` before serving.
- Backups use `VACUUM INTO`; restore is an offline CLI command that refuses to
  run while the daemon is reachable.

## Consequences

- The entire control-plane state is one file under the data directory.
- Write throughput is bounded by a single writer, which is sufficient for the
  daemon's management workload.
- Backups are consistent without stopping the daemon.

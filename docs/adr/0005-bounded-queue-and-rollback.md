# ADR 0005: Bounded build queue and automatic rollback

## Status

Accepted.

## Context

Unbounded concurrent builds can exhaust CPU, memory and disk on small servers,
and a failed release must not take a working application offline.

## Decision

- Deployments enter a bounded queue (capacity 64) served by
  `build_concurrency` workers (default 1, max 16).
- Deployments run in blocking tasks with cancellation tokens and timeouts.
- Build commands run as the unprivileged daemon user with a clean environment;
  when `systemd-run --user --scope` is available they run in a transient scope
  with memory and CPU limits, otherwise a warning is logged.
- The current release symlink is switched only after startup and health checks
  pass. On failure the engine restores the previous release and records the
  outcome; manual rollback creates a new deployment record.
- Logs are bounded to 2 MiB per deployment; retention keeps 50 deployment
  records and 4 releases per application.
- Only one active deployment per application is allowed; requests during an
  active deployment return a conflict (webhooks report `already_deploying`).

## Consequences

- Resource usage is predictable on small hosts.
- Interrupted deployments from a previous shutdown are marked failed at
  startup (`recover_after_restart`), and partially written releases are
  cleaned up by retention.
- Rollback depends on the previous release directory still being present
  (guaranteed for the 4 most recent successful releases).

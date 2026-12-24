# ADR 0003: Separate privileged helper

## Status

Accepted.

## Context

Managing systemd units, application system users and managed configuration
files requires root. Running the HTTP daemon as root would expose a large
network-facing codebase with full privileges.

## Decision

- Keep `lithiumd` unprivileged (user `lithium`).
- Run a small helper, `lithium-privd`, as root behind a socket-activated Unix
  socket (`/run/lithium/privd.sock`).
- Authenticate peers with `SO_PEERCRED` (root or one configured UID).
- Allow only a closed enum of fixed-path operations with strict validation of
  identifiers, unit content and paths.
- Make all operations available through a `PrivilegedOps` trait with a
  `MockOps` implementation for tests.

## Consequences

- The root attack surface is the helper's protocol and validators, not the web
  stack or build tooling.
- New privileged actions require protocol and helper changes plus validation
  and tests.
- The daemon remains testable on non-Linux hosts through `MockOps`.

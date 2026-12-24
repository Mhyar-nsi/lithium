# ADR 0001: Native systemd runtime first

## Status

Accepted.

## Context

Lithium targets small Linux servers that should not need a container runtime
for ordinary applications. systemd is present on supported hosts and provides
process supervision, restart policies, cgroup v2 resource limits and strong
sandboxing directives without an extra daemon.

## Decision

- The default and preferred runtime is `systemd`.
- Native applications run as dedicated `lithium-<app>` system users under units
  rendered by `lithium-runtime`, installed through the privileged helper.
- Podman and Docker are optional runtimes for Railpack, Dockerfile and Compose
  strategies; validation rejects container strategies with the systemd runtime.
- The runtime abstraction is a `RuntimeProvider` trait so the engine is not
  tied to systemd.

## Consequences

- No container runtime is required for the common case; idle overhead is one
  small control-plane daemon.
- Unit rendering must stay within directives acceptable to the helper and to
  systemd on Ubuntu 22.04+/Debian 12+.
- Container features are optional and reported as unavailable when the CLI is
  missing.

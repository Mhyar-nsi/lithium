# Development setup

## Requirements

- Rust toolchain (the repository pins one in `rust-toolchain.toml`; minimum
  supported version is 1.89).
- `git` for tests that exercise local repository cloning (the engine tests use
  local repositories and skip network access).
- On Linux: nothing else for unit/integration tests. Root and systemd are not
  required because privilege boundaries are tested with `MockOps`.

## Build and test

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
cargo build --workspace --release
```

The workspace builds and tests on Windows, macOS and Linux. Platform-specific
code (Unix sockets, permissions, privileged helper server, systemd client,
install/uninstall) is gated with `#[cfg(unix)]`; on non-Unix targets those
paths compile as unsupported-stubs and the daemon/helper binaries return a
clear error at runtime.

## Test architecture

- `lithium-core`: validation, configuration, state machine, resource parsing.
- `lithium-db`: migrations, CRUD, sessions, env vars, webhook secret/replay
  storage, integrity check.
- `lithium-privd`: protocol framing, mock operations, OOM detection.
- `lithium-runtime`: unit rendering/hardening, provider setup through mock ops,
  container CLI argument and size parsing.
- `lithium-build`: deployment engine end-to-end tests using local temporary
  repositories and `MockOps` (successful native deploy, conflict handling,
  failed health checks with rollback, manual rollback, static deployments,
  lifecycle stop/start/restart, env secrecy, cancellation, restart recovery).
- `lithiumd`:
  - Unit tests for auth/session helpers, form conversion and webhook signature
    helpers.
  - `tests/http_api.rs` builds the full Axum router with `MockOps` and a
    temporary SQLite database, then covers API auth, application CRUD and
    validation, secret masking, domains, web setup/login/logout, CSRF
    enforcement, webhook signature/branch/replay handling and security headers.
- `lithium-cli`: minimal HTTP client response/chunked decoding and identifier
  checks.

## Limitations

- Tests on Windows cannot run `systemd-run`, real `lithium-privd`, or actual
  systemd units; Linux-only behavior is verified by rendering/argument tests and
  `MockOps`, not by a live systemd host in this repository's CI.
- The release workflow compiles Linux x86_64 and ARM64 binaries; it does not
  deploy them to a host.
- The daemon binary refuses to start on non-Unix platforms by design.

## Manual verification on Linux

```bash
cargo build --workspace --release
sudo ./target/release/lithium install
sudo lithium doctor
lithium status
```

`lithium install` changes the host (users, directories, systemd units). Use a
disposable VM or container with systemd when testing installation. For the
repeatable end-to-end acceptance runner, fixtures and Windows access checks,
see [Acceptance testing](../testing/acceptance.md) and
[Integration fixtures](../../tests/fixtures/integration/README.md).

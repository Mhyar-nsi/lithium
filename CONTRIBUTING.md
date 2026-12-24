# Contributing to Lithium

Thanks for your interest in improving Lithium. Please keep changes focused,
reviewable and tested.

## Ground rules

- Lithium stays lightweight: avoid new runtime dependencies unless they are
  clearly justified, and keep the dashboard free of Node.js/npm build steps.
- Never add telemetry or hard-coded external calls beyond configured services.
- Keep the privileged helper surface minimal. New privileged operations must be
  typed, fixed-path and validated on the helper side; never add an operation that
  executes arbitrary commands or writes arbitrary paths.
- Do not claim behaviour you did not verify. Tests run with `MockOps` on any
  platform; Linux-only behaviour must be marked as such.

## Development workflow

1. Fork/clone the repository and create a topic branch.
2. Install Rust (the pinned toolchain in `rust-toolchain.toml` is used
   automatically).
3. Make your change with tests.
4. Run the quality gates:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo test --workspace
cargo build --workspace --release
```

See [docs/development/setup.md](docs/development/setup.md) for test layout and
platform notes.

## Commit messages

Use Conventional Commits, for example:

```text
feat(engine): add health check retries
fix(privd): reject symlinked env targets
docs(install): document offline restore
```

Keep commits small and logically grouped. Explain the reason in the body when
it is not obvious.

## Code style

- Run `cargo fmt` before committing; formatting is checked in CI.
- Clippy runs with `-D warnings`; do not add `#[allow]` without a comment when
  the lint is intentional.
- Avoid `unwrap`/`expect` in production paths; return `Result` with a clear
  message.
- Never log secrets, tokens, environment values marked secret, or webhook
  payload secrets.
- Keep HTML rendering in Maud views and escape all user-controlled values.
- New configuration options need validation, environment override (when
  relevant), documentation in `docs/installation/linux.md`, and tests.

## Changing the privileged helper

- Update `lithium-privd/src/protocol.rs`, the server dispatch and validation,
  and `MockOps` together.
- Add tests for rejection cases (bad identifiers, oversized frames, invalid
  unit content).
- Update `docs/architecture/privileged-helper.md`.

## Documentation

Documentation lives in `docs/`; update it in the same pull request as the
behaviour change. README claims must match the implementation.

## Reporting security issues

Do not open a public issue. Follow [SECURITY.md](SECURITY.md).

## Code of conduct

Participation is governed by [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md).

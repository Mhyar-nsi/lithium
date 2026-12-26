# Project configuration: `lithium.toml`

`lithium.toml` is an optional file in the repository root. It is not required:
without it, Lithium uses automatic detection and the application settings
stored in the dashboard or CLI.

The file is parsed strictly. Unknown fields, an unsupported `version`, bad
paths or impossible values are reported as errors. Empty command strings mean
"not set" and fall back to detection.

## Precedence

1. Explicit command-line options.
2. `lithium.toml` (in the working directory, or the configured path).
3. Application settings stored in Lithium.
4. Automatic detection (`lithium build detect`).
5. Defaults.

## Reference (version 1)

```toml
version = 1

[application]
name = "my-api"
description = "Public API"
working_directory = "."          # relative path inside the repository

[git]
branch = "main"
auto_deploy = true
deploy_branches = ["main"]       # empty: any push to `branch`
pull_request_checks = true

[build]
builder = "auto"                 # auto | native | static | railpack | dockerfile | compose
runtime = "systemd"              # systemd | podman | docker
runtime_version = "20"           # overrides .nvmrc, go.mod, .python-version, ...
install_command = "npm ci"
build_command = "npm run build"
output_directory = "dist"
dockerfile = "Dockerfile"
build_context = "."
cache = true

[run]
command = "npm start"
port = 3000
release_command = ""             # optional, runs once before start
persistent_dirs = ["uploads"]    # relative to the release, linked to app data

[health]
http_path = "/health"
tcp_port = 3000
interval_seconds = 2
timeout_seconds = 5
retries = 5
start_period_seconds = 0

[resources]
memory_limit_mb = 512
memory_high_mb = 384
cpu_quota_percent = 100
cpu_weight = 100
tasks_max = 256
build_memory_mb = 1024
build_cpu_quota_percent = 100
build_timeout_seconds = 600

[ci]
run_lint = false
run_tests = true
run_typecheck = true
deploy_after_success = true
install_command = ""
lint_command = ""
typecheck_command = ""
test_command = ""

[deploy]
strategy = "automatic"           # automatic | manual
rollback_on_failure = true
timeout_seconds = 900
approval_required = false        # not allowed with strategy = "automatic"
min_free_disk_mb = 1024

[env]
NODE_ENV = "production"
```

### Validation rules

- `version` must be `1`.
- `application.working_directory` must be relative and must not contain `..`.
- `build.output_directory` must be relative and must not contain `..`.
- `build.builder` must be one of the listed builders; `build.runtime` must be
  `systemd`, `podman` or `docker`.
- `run.port` and `health.tcp_port` must be 1 to 65535 (0 is rejected).
- `health.http_path` must start with `/`. `health.retries` must be at least 1.
- `resources.memory_high_mb` must not be larger than `memory_limit_mb`.
- `resources.tasks_max` must be at least 1.
- `deploy.approval_required = true` conflicts with `deploy.strategy = "automatic"`.
- Environment variable names must match `[A-Za-z_][A-Za-z0-9_]*` and values
  must be single-line.

## Examples per ecosystem

Node.js (Next.js, pnpm):

```toml
version = 1
[build]
install_command = "pnpm install --frozen-lockfile"
build_command = "pnpm build"
[run]
command = "pnpm start"
port = 3000
[health]
http_path = "/"
```

Python (FastAPI, uv):

```toml
version = 1
[build]
runtime_version = "3.12"
install_command = "uv sync --frozen --no-dev"
[run]
command = "uv run uvicorn main:app --host 0.0.0.0 --port $PORT"
port = 8000
[health]
http_path = "/health"
```

Go:

```toml
version = 1
[build]
build_command = "go build -trimpath -o app ."
[run]
command = "./app"
port = 8080
```

Rust (workspace member):

```toml
version = 1
[application]
working_directory = "services/api"
[run]
command = "./target/release/api"
port = 8080
```

Static site:

```toml
version = 1
[build]
builder = "static"
build_command = "npm run build"
output_directory = "dist"
```

## CLI

```bash
# Show what Lithium detects in a project directory
lithium build detect <path> [--json]

# Show the effective plan (lithium.toml overrides detection)
lithium build plan <path> [--working-directory apps/api] [--json]

# Generate a starter lithium.toml for the detected project
lithium build plan <path> --generate
```

`lithium build plan` exits with status 2 when `lithium.toml` is invalid.

## Current scope

Detection and `lithium.toml` parsing are implemented in `lithium-core`
(`detect` and `project` modules) and exposed by the CLI commands above.
The deployment engine does not yet read `lithium.toml` or call the detection
engine automatically; that integration is a separate step.

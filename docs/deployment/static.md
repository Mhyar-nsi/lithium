# Static sites

The `static` strategy builds a site once, copies the configured output
directory into an immutable release and serves it directly from Caddy's
`file_server`. No application process is started.

## Configuration

```bash
lithium app create --name "Docs" \
  --repo https://github.com/you/docs.git \
  --strategy static \
  --output-dir dist \
  --build-command "npm ci && npm run build"
```

- `output_dir` is **required** and must be a relative path inside the build
  base directory. It must exist after the build; symlinks and paths escaping
  the project are rejected.
- `build_command` is optional. If omitted, Lithium attempts to detect a build
  command from the repository (for example `npm run build` when a `build`
  script exists).
- The repository is optional; without one the release is prepared from an
  empty source directory (useful only with an external artifact).

## Requirements

- Caddy integration must be enabled (`[caddy] enabled = true`) for the site to
  be reachable over HTTP. Add a domain with `lithium app domains add <id>
  docs.example.com`; Lithium writes `root * <data>/apps/<id>/current` and
  `file_server` into the managed Caddyfile.
- If Caddy is disabled the deployment still succeeds and the `current` symlink
  is updated, but only a warning is shown in the dashboard; nothing is served.

## Behaviour

- Deployment state machine skips `starting` and `health_checking`. Lithium
  verifies the release directory is non-empty and logs a warning when no
  `index.html` exists at its root.
- Afterwards, the `current` symlink points at the new release and the proxy is
  reloaded. Start/stop/restart actions are disabled for static applications.
- Rollback switches `current` back to the previous release directory and
  reloads Caddy. Previous releases (up to 4) are retained for rollbacks.
- Deleting the application removes its domains and Caddy routes but keeps the
  release and data directories.

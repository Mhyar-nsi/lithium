# Automatic project detection

Lithium inspects repository files (manifests, lockfiles, version files and
framework configuration) and proposes build plans. Each ecosystem has its own
detector. When several detectors match, all candidates are returned ordered by
confidence and the plan is marked ambiguous.

Run it on any directory:

```bash
lithium build detect .           # all candidates, recommended first
lithium build detect . --json    # machine-readable output
```

Each candidate contains: language, framework, package manager, runtime
version, install command, build command, start command, output directory,
runtime kind (server or static), port, confidence (0-100) and warnings.

## Supported ecosystems

| Language | Package managers | Frameworks / frameworks hints |
|---|---|---|
| Node.js / TypeScript | npm, pnpm, Yarn (classic and Berry), Bun | Next.js, Nuxt, SvelteKit, Astro, Angular, Vite, NestJS, Fastify, Express, Hono, React, Vue, Svelte |
| Python | uv, Poetry, PDM, Pipenv, pip | Django, FastAPI, Starlette, Flask |
| Go | Go modules | Gin, Fiber, Echo, Chi, Beego |
| Rust | Cargo | Axum, Actix Web, Rocket, Warp |
| PHP | Composer | Laravel, Symfony, WordPress |
| Ruby | Bundler | Rails, Sinatra |
| Java | Maven, Gradle | Spring Boot, Quarkus, Micronaut |
| .NET | NuGet | ASP.NET Core |
| Static | none | plain `index.html` |

### How package managers are selected

- Node.js: `bun.lock`/`bun.lockb` -> Bun; `pnpm-lock.yaml` -> pnpm;
  `yarn.lock` -> Yarn (with `YARN_ENABLE_IMMUTABLE_INSTALLS` for Berry);
  `package-lock.json` -> `npm ci`; otherwise `packageManager` in
  `package.json`; otherwise `npm install` with a warning (no lockfile).
- Python: `uv.lock`/`uv.toml` -> uv; `poetry.lock` or `[tool.poetry]` ->
  Poetry; `pdm.lock` -> PDM; `Pipfile(.lock)` -> Pipenv; otherwise pip.
- Version files are respected: `.nvmrc`, `.node-version`, `engines.node`,
  `.python-version`, `runtime.txt`, `requires-python`, `go` directive in
  `go.mod`, `rust-toolchain(.toml)`, `rust-version`, `.ruby-version`,
  `composer.json` PHP requirement, `.java-version`, `TargetFramework`.

### Production start commands

- Django: `gunicorn <project>.wsgi:application --bind 0.0.0.0:$PORT`
- FastAPI / Starlette: `uvicorn <module>:app --host 0.0.0.0 --port $PORT`
- Flask: `gunicorn <module>:app --bind 0.0.0.0:$PORT` (warns when gunicorn is
  not listed)
- Rails: `bundle exec rails server -b 0.0.0.0 -p $PORT`
- .NET: warns that `ASPNETCORE_URLS=http://0.0.0.0:$PORT` is required
- PHP: warns that `php artisan serve` and `php -S` are development servers and
  that PHP-FPM with a web server is needed for production.

### Known limits

- Java start commands contain a JAR name pattern (`target/*.jar`); set the
  exact artifact in `lithium.toml` `[run].command`.
- Rust workspace roots without a package are reported at low confidence; set
  `working_directory` and `run.command`.
- Monorepos are handled by pointing the plan at a sub-directory
  (`--working-directory apps/api`). Changed-file based selective pipelines are
  not implemented yet.
- Detection reads files only. It does not run project code.

## Tests

`crates/lithium-core/tests/detection.rs` covers Next.js with pnpm, Vite with
Yarn, Express with npm, Bun, FastAPI with uv, Django, Flask with Pipenv, Go
with Gin, Axum, Cargo workspace root, Laravel, Rails, Spring Boot, ASP.NET,
static HTML, a monorepo working directory and `lithium.toml` overrides and
errors.

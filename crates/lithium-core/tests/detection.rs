//! Detection and lithium.toml tests against fixture project directories.

use lithium_core::detect::{detect, RuntimeKind};
use lithium_core::project;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Temporary project directory that is removed when dropped.
struct Fixture {
    dir: PathBuf,
}

impl Fixture {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let id = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "lithium-detect-{}-{}-{}",
            std::process::id(),
            id,
            name
        ));
        let _ = fs::remove_dir_all(&dir);
        for (path, content) in files {
            let full = dir.join(path);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(full, content).unwrap();
        }
        fs::create_dir_all(&dir).unwrap();
        Self { dir }
    }

    fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn detects_nextjs_with_pnpm() {
    let f = Fixture::new(
        "next",
        &[
            (
                "package.json",
                r#"{"name":"web","scripts":{"dev":"next dev","build":"next build","start":"next start"},"dependencies":{"next":"14.2.0","react":"18.2.0"}}"#,
            ),
            ("pnpm-lock.yaml", "lockfileVersion: '9.0'\n"),
            (".nvmrc", "20.11.1\n"),
        ],
    );
    let d = detect(f.path());
    let c = d.recommended().expect("candidate");
    assert_eq!(c.language, "nodejs");
    assert_eq!(c.framework.as_deref(), Some("nextjs"));
    assert_eq!(c.package_manager.as_deref(), Some("pnpm"));
    assert_eq!(
        c.install_command.as_deref(),
        Some("pnpm install --frozen-lockfile")
    );
    assert_eq!(c.build_command.as_deref(), Some("pnpm build"));
    assert_eq!(c.start_command.as_deref(), Some("pnpm start"));
    assert_eq!(c.runtime_version.as_deref(), Some("20.11.1"));
    assert_eq!(c.runtime, RuntimeKind::Server);
    assert!(!d.ambiguous);
}

#[test]
fn detects_vite_static_with_yarn_and_npm_ci() {
    let f = Fixture::new(
        "vite",
        &[
            (
                "package.json",
                r#"{"name":"site","scripts":{"dev":"vite","build":"vite build"},"devDependencies":{"vite":"5.0.0","react":"18.0.0"}}"#,
            ),
            ("yarn.lock", "# yarn lockfile\n"),
        ],
    );
    let c = detect(f.path()).recommended().cloned().expect("candidate");
    assert_eq!(c.package_manager.as_deref(), Some("yarn"));
    assert_eq!(
        c.install_command.as_deref(),
        Some("yarn install --frozen-lockfile")
    );
    assert_eq!(c.runtime, RuntimeKind::Static);
    assert_eq!(c.output_directory.as_deref(), Some("dist"));
    assert!(c.start_command.is_none());

    let npm = Fixture::new(
        "express",
        &[
            (
                "package.json",
                r#"{"name":"api","main":"server.js","scripts":{"build":"tsc","start":"node server.js"},"dependencies":{"express":"4.18.0"}}"#,
            ),
            ("package-lock.json", "{}"),
        ],
    );
    let c = detect(npm.path())
        .recommended()
        .cloned()
        .expect("candidate");
    assert_eq!(c.framework.as_deref(), Some("express"));
    assert_eq!(c.install_command.as_deref(), Some("npm ci"));
    assert_eq!(c.runtime, RuntimeKind::Server);
}

#[test]
fn detects_bun_project() {
    let f = Fixture::new(
        "bun",
        &[
            (
                "package.json",
                r#"{"name":"api","dependencies":{"hono":"4.0.0"},"scripts":{"start":"bun run src/index.ts"}}"#,
            ),
            ("bun.lock", ""),
        ],
    );
    let c = detect(f.path()).recommended().cloned().expect("candidate");
    assert_eq!(c.package_manager.as_deref(), Some("bun"));
    assert_eq!(
        c.install_command.as_deref(),
        Some("bun install --frozen-lockfile")
    );
    assert_eq!(c.framework.as_deref(), Some("hono"));
}

#[test]
fn detects_fastapi_with_uv() {
    let f = Fixture::new(
        "fastapi",
        &[
            ("pyproject.toml", "[project]\nname = \"api\"\nrequires-python = \">=3.11\"\ndependencies = [\"fastapi\"]\n"),
            ("uv.lock", ""),
            (".python-version", "3.12.2\n"),
            ("main.py", "app = None\n"),
        ],
    );
    let c = detect(f.path()).recommended().cloned().expect("candidate");
    assert_eq!(c.language, "python");
    assert_eq!(c.framework.as_deref(), Some("fastapi"));
    assert_eq!(c.package_manager.as_deref(), Some("uv"));
    assert_eq!(
        c.install_command.as_deref(),
        Some("uv sync --frozen --no-dev")
    );
    assert_eq!(
        c.start_command.as_deref(),
        Some("uv run uvicorn main:app --host 0.0.0.0 --port $PORT")
    );
    assert_eq!(c.runtime_version.as_deref(), Some("3.12.2"));
}

#[test]
fn detects_django_and_flask() {
    let django = Fixture::new(
        "django",
        &[
            ("requirements.txt", "Django==5.0\ngunicorn==22.0\n"),
            ("manage.py", "#!/usr/bin/env python\n"),
            ("shop/wsgi.py", ""),
        ],
    );
    let c = detect(django.path())
        .recommended()
        .cloned()
        .expect("candidate");
    assert_eq!(c.framework.as_deref(), Some("django"));
    assert_eq!(
        c.start_command.as_deref(),
        Some("gunicorn shop.wsgi:application --bind 0.0.0.0:$PORT")
    );
    assert_eq!(
        c.build_command.as_deref(),
        Some("python manage.py collectstatic --noinput")
    );

    let flask = Fixture::new(
        "flask",
        &[
            ("requirements.txt", "Flask==3.0\n"),
            ("Pipfile.lock", "{}"),
            ("app.py", ""),
        ],
    );
    let c = detect(flask.path())
        .recommended()
        .cloned()
        .expect("candidate");
    assert_eq!(c.framework.as_deref(), Some("flask"));
    assert_eq!(c.package_manager.as_deref(), Some("pipenv"));
    assert_eq!(
        c.start_command.as_deref(),
        Some("pipenv run gunicorn app:app --bind 0.0.0.0:$PORT")
    );
    assert!(c.warnings.iter().any(|w| w.contains("gunicorn")));
}

#[test]
fn detects_go_gin() {
    let f = Fixture::new(
        "go",
        &[(
            "go.mod",
            "module github.com/acme/api\n\ngo 1.22\n\nrequire (\n\tgithub.com/gin-gonic/gin v1.10.0\n)\n",
        )],
    );
    let c = detect(f.path()).recommended().cloned().expect("candidate");
    assert_eq!(c.language, "go");
    assert_eq!(c.framework.as_deref(), Some("gin"));
    assert_eq!(c.runtime_version.as_deref(), Some("1.22"));
    assert_eq!(c.start_command.as_deref(), Some("./app"));
}

#[test]
fn detects_rust_axum_and_workspace_root() {
    let axum = Fixture::new(
        "axum",
        &[
            (
                "Cargo.toml",
                "[package]\nname = \"api\"\nversion = \"0.1.0\"\n[dependencies]\naxum = \"0.7\"\n",
            ),
            ("src/main.rs", "fn main() {}\n"),
        ],
    );
    let c = detect(axum.path())
        .recommended()
        .cloned()
        .expect("candidate");
    assert_eq!(c.language, "rust");
    assert_eq!(c.framework.as_deref(), Some("axum"));
    assert_eq!(c.start_command.as_deref(), Some("./target/release/api"));
    assert_eq!(c.build_command.as_deref(), Some("cargo build --release"));

    let workspace = Fixture::new(
        "workspace",
        &[(
            "Cargo.toml",
            "[workspace]\nmembers = [\"apps/*\"]\nresolver = \"2\"\n",
        )],
    );
    let c = detect(workspace.path())
        .recommended()
        .cloned()
        .expect("candidate");
    assert!(c.start_command.is_none());
    assert!(c.warnings.iter().any(|w| w.contains("workspace")));
}

#[test]
fn detects_php_ruby_java_dotnet_and_static() {
    let laravel = Fixture::new(
        "laravel",
        &[
            (
                "composer.json",
                r#"{"require":{"php":"^8.2","laravel/framework":"^11.0"}}"#,
            ),
            ("composer.lock", "{}"),
            ("artisan", ""),
        ],
    );
    let c = detect(laravel.path())
        .recommended()
        .cloned()
        .expect("candidate");
    assert_eq!(c.framework.as_deref(), Some("laravel"));
    assert_eq!(c.runtime_version.as_deref(), Some("8.2"));

    let rails = Fixture::new(
        "rails",
        &[
            ("Gemfile", "gem \"rails\", \"~> 7.1\"\n"),
            ("Gemfile.lock", ""),
            ("bin/rails", ""),
            (".ruby-version", "3.3.0\n"),
        ],
    );
    let c = detect(rails.path())
        .recommended()
        .cloned()
        .expect("candidate");
    assert_eq!(c.framework.as_deref(), Some("rails"));
    assert_eq!(c.runtime_version.as_deref(), Some("3.3.0"));
    assert_eq!(
        c.start_command.as_deref(),
        Some("bundle exec rails server -b 0.0.0.0 -p $PORT")
    );

    let spring = Fixture::new(
        "spring",
        &[(
            "pom.xml",
            "<project><groupId>com.acme</groupId><artifactId>demo</artifactId><dependencies><dependency><artifactId>spring-boot-starter-web</artifactId></dependency></dependencies></project>",
        )],
    );
    let c = detect(spring.path())
        .recommended()
        .cloned()
        .expect("candidate");
    assert_eq!(c.framework.as_deref(), Some("spring-boot"));
    assert_eq!(c.package_manager.as_deref(), Some("maven"));
    assert!(c
        .start_command
        .as_deref()
        .unwrap()
        .starts_with("java -jar target/"));

    let dotnet = Fixture::new(
        "dotnet",
        &[(
            "Api.csproj",
            "<Project Sdk=\"Microsoft.NET.Sdk.Web\"><PropertyGroup><TargetFramework>net8.0</TargetFramework></PropertyGroup></Project>",
        )],
    );
    let c = detect(dotnet.path())
        .recommended()
        .cloned()
        .expect("candidate");
    assert_eq!(c.framework.as_deref(), Some("aspnetcore"));
    assert_eq!(c.start_command.as_deref(), Some("dotnet out/Api.dll"));
    assert_eq!(c.runtime_version.as_deref(), Some("net8.0"));

    let html = Fixture::new(
        "static",
        &[("index.html", "<h1>hi</h1>"), ("style.css", "")],
    );
    let c = detect(html.path())
        .recommended()
        .cloned()
        .expect("candidate");
    assert_eq!(c.runtime, RuntimeKind::Static);
    assert_eq!(c.output_directory.as_deref(), Some("."));
}

#[test]
fn monorepo_working_directory_and_plan_overrides() {
    let f = Fixture::new(
        "mono",
        &[
            (
                "package.json",
                r#"{"name":"root","private":true,"scripts":{"build":"turbo build"}}"#,
            ),
            (
                "apps/api/package.json",
                r#"{"name":"api","scripts":{"build":"tsc","start":"node dist/index.js"},"dependencies":{"fastify":"4.0.0"}}"#,
            ),
            ("apps/api/package-lock.json", "{}"),
        ],
    );
    let plan = project::plan(f.path(), Some("apps/api"));
    assert!(plan.config_error.is_none());
    let c = plan.effective.clone().expect("effective plan");
    assert_eq!(c.framework.as_deref(), Some("fastify"));
    assert_eq!(c.start_command.as_deref(), Some("npm start"));
    let generated = plan.render_toml();
    assert!(generated.contains("version = 1"));
    assert!(generated.contains("command = \"npm start\""));

    // A lithium.toml in the working directory overrides detection.
    fs::write(
        f.path().join("apps/api/lithium.toml"),
        "version = 1\n[build]\nbuilder = \"static\"\noutput_directory = \"public\"\n[run]\nport = 4000\n[deploy]\nstrategy = \"manual\"\n",
    )
    .unwrap();
    let plan = project::plan(f.path(), Some("apps/api"));
    assert!(plan.config_error.is_none());
    let c = plan.effective.clone().expect("effective plan");
    assert_eq!(c.runtime, RuntimeKind::Static);
    assert!(c.start_command.is_none());
    assert_eq!(c.port, Some(4000));

    // Invalid configuration is reported, not ignored.
    fs::write(f.path().join("apps/api/lithium.toml"), "version = 3\n").unwrap();
    let plan = project::plan(f.path(), Some("apps/api"));
    assert!(plan.config_error.as_deref().unwrap().contains("version"));
}

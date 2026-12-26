//! Project detection: inspects repository files and proposes build plans.
//!
//! Each ecosystem has its own detector that implements [`Detector`]. Detectors
//! are independent: adding a language never changes the existing ones. When
//! several detectors match, all candidates are returned ordered by confidence;
//! the caller decides or asks the user.

use serde::Serialize;
use std::fs;
use std::path::Path;

/// How the application is served after deployment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    Server,
    Static,
}

/// One possible interpretation of a repository.
#[derive(Debug, Clone, Serialize)]
pub struct Candidate {
    pub language: String,
    pub framework: Option<String>,
    pub package_manager: Option<String>,
    pub runtime_version: Option<String>,
    pub install_command: Option<String>,
    pub build_command: Option<String>,
    pub start_command: Option<String>,
    pub output_directory: Option<String>,
    pub runtime: RuntimeKind,
    pub port: Option<u16>,
    /// 0..=100. Higher means stronger evidence for this candidate.
    pub confidence: u8,
    pub warnings: Vec<String>,
}

impl Candidate {
    fn new(language: &str, runtime: RuntimeKind, confidence: u8) -> Self {
        Self {
            language: language.to_string(),
            framework: None,
            package_manager: None,
            runtime_version: None,
            install_command: None,
            build_command: None,
            start_command: None,
            output_directory: None,
            runtime,
            port: None,
            confidence,
            warnings: Vec::new(),
        }
    }
}

/// A detector inspects a project directory and optionally returns a candidate.
pub trait Detector: Send + Sync {
    fn name(&self) -> &'static str;
    fn detect(&self, dir: &Path) -> Option<Candidate>;
}

/// Result of running all detectors on a directory.
#[derive(Debug, Clone, Serialize)]
pub struct Detection {
    /// Ordered by confidence, highest first.
    pub candidates: Vec<Candidate>,
    pub ambiguous: bool,
    pub notes: Vec<String>,
}

impl Detection {
    pub fn recommended(&self) -> Option<&Candidate> {
        self.candidates.first()
    }
}

/// All detectors in priority order. A detector that cannot find its manifest
/// returns `None`; several can match the same directory.
pub fn detectors() -> Vec<Box<dyn Detector>> {
    vec![
        Box::new(NodeDetector),
        Box::new(PythonDetector),
        Box::new(GoDetector),
        Box::new(RustDetector),
        Box::new(PhpDetector),
        Box::new(RubyDetector),
        Box::new(JavaDetector),
        Box::new(DotnetDetector),
        Box::new(StaticDetector),
    ]
}

/// Run every detector against `dir`.
pub fn detect(dir: &Path) -> Detection {
    let mut candidates: Vec<Candidate> = Vec::new();
    for detector in detectors() {
        if let Some(candidate) = detector.detect(dir) {
            candidates.push(candidate);
        }
    }
    // Stable ordering: confidence desc, then language name.
    candidates.sort_by(|a, b| {
        b.confidence
            .cmp(&a.confidence)
            .then(a.language.cmp(&b.language))
    });
    let ambiguous = match candidates.as_slice() {
        [first, second, ..] => first.confidence.saturating_sub(second.confidence) <= 10,
        _ => false,
    };
    let mut notes = Vec::new();
    if ambiguous {
        notes.push(
            "More than one project was detected with similar confidence. Set the language or commands in lithium.toml or in the application settings."
                .to_string(),
        );
    }
    if candidates.is_empty() {
        notes.push("No supported project manifest was found.".to_string());
    }
    Detection {
        candidates,
        ambiguous,
        notes,
    }
}

fn read(dir: &Path, name: &str) -> Option<String> {
    fs::read_to_string(dir.join(name)).ok()
}

fn has(dir: &Path, name: &str) -> bool {
    dir.join(name).exists()
}

fn first_line(text: &str) -> Option<String> {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.trim_start_matches('v').to_string())
}

// ---------------------------------------------------------------- Node.js --

struct NodeDetector;

impl NodeDetector {
    fn package_manager(dir: &Path, pkg: &serde_json::Value) -> (&'static str, String) {
        if has(dir, "bun.lock") || has(dir, "bun.lockb") {
            return ("bun", "bun install --frozen-lockfile".to_string());
        }
        if has(dir, "pnpm-lock.yaml") {
            return ("pnpm", "pnpm install --frozen-lockfile".to_string());
        }
        // Yarn Berry uses .yarnrc.yml and YARN_ENABLE_IMMUTABLE_INSTALLS.
        if has(dir, "yarn.lock") {
            if has(dir, ".yarnrc.yml") {
                return (
                    "yarn",
                    "YARN_ENABLE_IMMUTABLE_INSTALLS=true yarn install".to_string(),
                );
            }
            return ("yarn", "yarn install --frozen-lockfile".to_string());
        }
        if has(dir, "package-lock.json") || has(dir, "npm-shrinkwrap.json") {
            return ("npm", "npm ci".to_string());
        }
        let declared = pkg
            .get("packageManager")
            .and_then(|v| v.as_str())
            .and_then(|v| v.split('@').next())
            .unwrap_or("npm");
        match declared {
            "pnpm" => ("pnpm", "pnpm install".to_string()),
            "yarn" => ("yarn", "yarn install".to_string()),
            "bun" => ("bun", "bun install".to_string()),
            _ => ("npm", "npm install".to_string()),
        }
    }

    fn node_version(dir: &Path, pkg: &serde_json::Value) -> Option<String> {
        if let Some(text) = read(dir, ".node-version") {
            if let Some(v) = first_line(&text) {
                return Some(v);
            }
        }
        if let Some(text) = read(dir, ".nvmrc") {
            if let Some(v) = first_line(&text) {
                return Some(v);
            }
        }
        pkg.get("engines")
            .and_then(|e| e.get("node"))
            .and_then(|v| v.as_str())
            .map(str::to_string)
    }
}

impl Detector for NodeDetector {
    fn name(&self) -> &'static str {
        "node"
    }

    fn detect(&self, dir: &Path) -> Option<Candidate> {
        let text = read(dir, "package.json")?;
        let pkg: serde_json::Value = serde_json::from_str(&text).ok()?;
        let (pm, install) = Self::package_manager(dir, &pkg);
        let mut c = Candidate::new("nodejs", RuntimeKind::Server, 60);
        c.package_manager = Some(pm.to_string());
        c.runtime_version = Self::node_version(dir, &pkg);
        c.install_command = Some(install);
        c.port = Some(3000);
        if c.package_manager.as_deref() == Some("npm") && !has(dir, "package-lock.json") {
            c.warnings
                .push("No lockfile found. Dependency versions are not pinned.".to_string());
        }

        let mut deps: Vec<String> = Vec::new();
        for key in ["dependencies", "devDependencies"] {
            if let Some(map) = pkg.get(key).and_then(|v| v.as_object()) {
                deps.extend(map.keys().cloned());
            }
        }
        let has_dep = |name: &str| deps.iter().any(|d| d == name);
        let scripts = pkg.get("scripts").and_then(|v| v.as_object());
        let has_script = |name: &str| scripts.map(|s| s.contains_key(name)).unwrap_or(false);
        let run = |script: &str| match pm {
            "npm" => {
                if script == "start" {
                    "npm start".to_string()
                } else {
                    format!("npm run {script}")
                }
            }
            other => format!("{other} {script}"),
        };
        if has_script("build") {
            c.build_command = Some(run("build"));
        }

        if has_dep("next") {
            c.framework = Some("nextjs".into());
            c.confidence = 92;
            c.start_command = Some(if has_script("start") {
                run("start")
            } else {
                format!("{pm} exec next start -p $PORT")
            });
            c.port = Some(3000);
        } else if has_dep("nuxt") || has_dep("nuxt3") {
            c.framework = Some("nuxt".into());
            c.confidence = 90;
            c.start_command = Some("node .output/server/index.mjs".into());
            c.port = Some(3000);
        } else if has_dep("@sveltejs/kit") {
            c.framework = Some("sveltekit".into());
            c.confidence = 88;
            c.start_command = Some("node build".into());
            c.port = Some(3000);
            c.warnings.push(
                "SvelteKit needs a Node adapter (for example adapter-node) for a server build."
                    .into(),
            );
        } else if has_dep("astro") {
            c.framework = Some("astro".into());
            c.confidence = 88;
            if has_dep("@astrojs/node") {
                c.start_command = Some("node ./dist/server/entry.mjs".into());
                c.port = Some(4321);
            } else {
                c.runtime = RuntimeKind::Static;
                c.output_directory = Some("dist".into());
                c.start_command = None;
            }
        } else if has_dep("@angular/core") {
            c.framework = Some("angular".into());
            c.confidence = 86;
            c.runtime = RuntimeKind::Static;
            c.output_directory = Some("dist".into());
            c.start_command = None;
            c.warnings.push(
                "Angular output may be in dist/<project>/browser. Set output_directory if needed."
                    .into(),
            );
        } else if has_dep("vite") {
            c.framework = Some("vite".into());
            c.confidence = 82;
            if has_script("start") || has_script("serve") {
                c.start_command = Some(if has_script("start") {
                    run("start")
                } else {
                    run("serve")
                });
            } else {
                c.runtime = RuntimeKind::Static;
                c.output_directory = Some("dist".into());
            }
        } else if has_dep("@nestjs/core") {
            c.framework = Some("nestjs".into());
            c.confidence = 88;
            c.start_command = Some(if has_script("start:prod") {
                run("start:prod")
            } else {
                "node dist/main.js".to_string()
            });
        } else if has_dep("fastify")
            || has_dep("express")
            || has_dep("hono")
            || has_dep("@hono/node-server")
        {
            c.framework = Some(if has_dep("fastify") {
                "fastify".into()
            } else if has_dep("hono") || has_dep("@hono/node-server") {
                "hono".into()
            } else {
                "express".into()
            });
            c.confidence = 80;
            c.start_command = has_script("start").then(|| run("start")).or_else(|| {
                pkg.get("main")
                    .and_then(|v| v.as_str())
                    .map(|main| format!("node {main}"))
            });
        } else if has_dep("react") || has_dep("vue") || has_dep("svelte") {
            c.framework = Some(if has_dep("react") {
                "react".into()
            } else if has_dep("vue") {
                "vue".into()
            } else {
                "svelte".into()
            });
            c.confidence = 75;
            if has_script("start") && !has_script("dev") {
                c.start_command = Some(run("start"));
            } else {
                c.runtime = RuntimeKind::Static;
                c.output_directory = Some("dist".into());
                c.warnings
                    .push("Assuming a static build in dist/. Change output_directory if the project builds elsewhere.".into());
            }
        }

        if c.runtime == RuntimeKind::Server && c.start_command.is_none() {
            if has_script("start") {
                c.start_command = Some(run("start"));
            } else if let Some(main) = pkg.get("main").and_then(|v| v.as_str()) {
                c.start_command = Some(format!("node {main}"));
            } else {
                c.warnings
                    .push("No start script or main entry was found. Set run.command.".into());
            }
        }
        if c.runtime == RuntimeKind::Server && c.confidence == 60 {
            c.confidence = 55;
        }
        Some(c)
    }
}

// ----------------------------------------------------------------- Python --

struct PythonDetector;

impl PythonDetector {
    fn manager(dir: &Path) -> (&'static str, String, Option<String>) {
        let req = has(dir, "requirements.txt");
        if has(dir, "uv.lock") || has(dir, "uv.toml") {
            return ("uv", "uv sync --frozen --no-dev".into(), Some("uv".into()));
        }
        let pyproject = read(dir, "pyproject.toml").unwrap_or_default();
        if has(dir, "poetry.lock") || pyproject.contains("[tool.poetry]") {
            return (
                "poetry",
                "poetry install --only main --no-root".into(),
                Some("poetry".into()),
            );
        }
        if has(dir, "pdm.lock") {
            return ("pdm", "pdm install --prod".into(), Some("pdm".into()));
        }
        if has(dir, "Pipfile.lock") || has(dir, "Pipfile") {
            return (
                "pipenv",
                "pipenv install --deploy".into(),
                Some("pipenv".into()),
            );
        }
        if req {
            return ("pip", "pip install -r requirements.txt".into(), None);
        }
        if has(dir, "pyproject.toml") {
            return ("pip", "pip install .".into(), None);
        }
        ("pip", String::new(), None)
    }

    fn module_name(dir: &Path) -> Option<String> {
        for name in [
            "main.py",
            "app.py",
            "application.py",
            "server.py",
            "wsgi.py",
            "asgi.py",
        ] {
            if has(dir, name) {
                return Some(name.trim_end_matches(".py").to_string());
            }
        }
        None
    }
}

impl Detector for PythonDetector {
    fn name(&self) -> &'static str {
        "python"
    }

    fn detect(&self, dir: &Path) -> Option<Candidate> {
        let has_pyproject = has(dir, "pyproject.toml");
        let has_requirements = has(dir, "requirements.txt");
        let has_pipfile = has(dir, "Pipfile");
        if !has_pyproject && !has_requirements && !has_pipfile {
            return None;
        }
        let (pm, install, runner) = Self::manager(dir);
        let mut c = Candidate::new("python", RuntimeKind::Server, 62);
        c.package_manager = Some(pm.to_string());
        if !install.is_empty() {
            c.install_command = Some(install);
        }
        c.port = Some(8000);
        c.runtime_version = read(dir, ".python-version")
            .and_then(|t| first_line(&t))
            .or_else(|| {
                read(dir, "runtime.txt")
                    .and_then(|t| first_line(&t))
                    .map(|v| v.trim_start_matches("python-").to_string())
            })
            .or_else(|| {
                read(dir, "pyproject.toml").and_then(|t| {
                    t.lines()
                        .find(|l| l.trim_start().starts_with("requires-python"))
                        .and_then(|l| l.split('"').nth(1).map(str::to_string))
                })
            });

        let mut sources = String::new();
        // Framework hints are collected from every dependency manifest.
        for name in ["requirements.txt", "pyproject.toml", "Pipfile"] {
            if let Some(text) = read(dir, name) {
                sources.push_str(&text.to_lowercase());
                sources.push('\n');
            }
        }
        let run = |cmd: &str| match &runner {
            Some(r) => format!("{r} run {cmd}"),
            None => cmd.to_string(),
        };
        let module = Self::module_name(dir);

        if has(dir, "manage.py") || sources.contains("django") {
            c.framework = Some("django".into());
            c.confidence = 90;
            c.build_command = Some(run("python manage.py collectstatic --noinput"));
            let wsgi = {
                // Common layout: <project>/wsgi.py next to manage.py.
                fs::read_dir(dir).ok()?.flatten().find_map(|entry| {
                    let p = entry.path();
                    if p.is_dir() && p.join("wsgi.py").is_file() {
                        p.file_name().map(|n| n.to_string_lossy().to_string())
                    } else {
                        None
                    }
                })
            };
            let target = wsgi.unwrap_or_else(|| "project".into());
            c.start_command = Some(run(&format!(
                "gunicorn {target}.wsgi:application --bind 0.0.0.0:$PORT"
            )));
            if target == "project" {
                c.warnings
                    .push("Set the WSGI module name in lithium.toml [run].command if it is not project.wsgi.".into());
            }
        } else if sources.contains("fastapi") || sources.contains("starlette") {
            c.framework = Some(if sources.contains("fastapi") {
                "fastapi".into()
            } else {
                "starlette".into()
            });
            c.confidence = 88;
            let app = module.clone().unwrap_or_else(|| "main".into());
            c.start_command = Some(run(&format!(
                "uvicorn {app}:app --host 0.0.0.0 --port $PORT"
            )));
        } else if sources.contains("flask") {
            c.framework = Some("flask".into());
            c.confidence = 85;
            let app = module.clone().unwrap_or_else(|| "app".into());
            c.start_command = Some(run(&format!("gunicorn {app}:app --bind 0.0.0.0:$PORT")));
            c.warnings
                .push("Add gunicorn (or another WSGI server) to the project dependencies. Do not use the Flask development server in production.".into());
        }
        if c.start_command.is_none() {
            c.warnings
                .push("No known Python web framework was found. Set run.command and add gunicorn, uvicorn or hypercorn.".into());
        }
        Some(c)
    }
}

// --------------------------------------------------------------------- Go --

struct GoDetector;

impl Detector for GoDetector {
    fn name(&self) -> &'static str {
        "go"
    }

    fn detect(&self, dir: &Path) -> Option<Candidate> {
        let text = read(dir, "go.mod")?;
        let mut c = Candidate::new("go", RuntimeKind::Server, 85);
        c.package_manager = Some("go modules".into());
        c.runtime_version = text.lines().find_map(|l| {
            l.trim()
                .strip_prefix("go ")
                .map(|v| v.split_whitespace().next().unwrap_or(v).to_string())
        });
        c.build_command = Some("go build -trimpath -ldflags=\"-s -w\" -o app .".into());
        c.start_command = Some("./app".into());
        c.port = Some(8080);
        let hints = [
            ("github.com/gin-gonic/gin", "gin"),
            ("github.com/gofiber/fiber", "fiber"),
            ("github.com/labstack/echo", "echo"),
            ("github.com/go-chi/chi", "chi"),
            ("github.com/beego/beego", "beego"),
        ];
        for (needle, name) in hints {
            if text.contains(needle) {
                c.framework = Some(name.into());
                c.confidence = 90;
                break;
            }
        }
        if c.framework.is_none() {
            c.warnings
                .push("Go modules found; the HTTP framework was not identified. The binary must listen on the PORT environment variable.".into());
        }
        Some(c)
    }
}

// ------------------------------------------------------------------- Rust --

struct RustDetector;

fn toml_section(text: &str, name: &str) -> Option<String> {
    let mut out = String::new();
    let mut inside = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            inside = trimmed == format!("[{name}]") || trimmed.starts_with(&format!("[{name}."));
            continue;
        }
        if inside {
            out.push_str(trimmed);
            out.push(' ');
        }
    }
    let out = out.trim().to_string();
    (!out.is_empty()).then_some(out)
}

impl Detector for RustDetector {
    fn name(&self) -> &'static str {
        "rust"
    }

    fn detect(&self, dir: &Path) -> Option<Candidate> {
        let text = read(dir, "Cargo.toml")?;
        let is_workspace_only = text.contains("[workspace]") && !text.contains("[package]");
        let mut c = Candidate::new("rust", RuntimeKind::Server, 85);
        c.package_manager = Some("cargo".into());
        c.runtime_version = read(dir, "rust-toolchain.toml")
            .or_else(|| read(dir, "rust-toolchain"))
            .and_then(|t| {
                t.lines()
                    .find_map(|l| {
                        let (key, value) = l.trim().split_once('=')?;
                        if key.trim() != "channel" {
                            return None;
                        }
                        let value = value.trim().trim_matches('"');
                        (!value.is_empty()).then(|| value.to_string())
                    })
                    .or_else(|| first_line(&t))
            })
            .or_else(|| {
                text.lines().find_map(|l| {
                    let (key, value) = l.trim().split_once('=')?;
                    if key.trim() != "rust-version" {
                        return None;
                    }
                    let value = value.trim().trim_matches('"');
                    value
                        .chars()
                        .next()
                        .filter(char::is_ascii_digit)
                        .map(|_| value.to_string())
                })
            });
        c.build_command = Some("cargo build --release".into());
        c.port = Some(8080);
        for (needle, name) in [
            ("axum", "axum"),
            ("actix-web", "actix-web"),
            ("rocket", "rocket"),
            ("warp", "warp"),
        ] {
            if text.contains(needle) {
                c.framework = Some(name.into());
                break;
            }
        }
        if let Some(pkg) = toml_section(&text, "package") {
            if let Some(name) = pkg.split("name").nth(1).and_then(|v| v.split('"').nth(1)) {
                c.start_command = Some(format!("./target/release/{name}"));
                c.confidence = 90;
            }
        }
        if is_workspace_only {
            c.confidence = 60;
            c.start_command = None;
            c.warnings.push(
                "Cargo workspace root without a package. Select the member directory with working_directory and the binary with run.command."
                    .into(),
            );
        } else if c.start_command.is_none() {
            c.start_command = Some("./target/release/app".into());
            c.warnings.push(
                "Binary name not found in Cargo.toml. Set run.command to the built binary.".into(),
            );
        }
        if c.framework.is_none() {
            c.warnings
                .push("Rust application without a known web framework. The binary must listen on the PORT environment variable.".into());
        }
        Some(c)
    }
}

// -------------------------------------------------------------------- PHP --

struct PhpDetector;

impl Detector for PhpDetector {
    fn name(&self) -> &'static str {
        "php"
    }

    fn detect(&self, dir: &Path) -> Option<Candidate> {
        let composer = read(dir, "composer.json");
        let has_wp = has(dir, "wp-config-sample.php") || has(dir, "wp-config.php");
        if composer.is_none() && !has_wp {
            return None;
        }
        let text = composer.unwrap_or_default();
        let mut c = Candidate::new("php", RuntimeKind::Server, 65);
        c.package_manager = Some("composer".into());
        c.port = Some(8000);
        c.install_command = Some(if has(dir, "composer.lock") {
            "composer install --no-dev --no-interaction --optimize-autoloader".into()
        } else {
            "composer install --no-dev --no-interaction".into()
        });
        if let Some(req) = text
            .split("\"php\"")
            .nth(1)
            .and_then(|v| v.split('"').nth(1))
        {
            c.runtime_version = Some(req.trim_start_matches('^').to_string());
        }
        if text.contains("laravel/framework") || has(dir, "artisan") {
            c.framework = Some("laravel".into());
            c.confidence = 90;
            c.build_command = Some(
                "php artisan config:cache && php artisan route:cache && php artisan view:cache"
                    .into(),
            );
            c.start_command = Some("php artisan serve --host=0.0.0.0 --port=$PORT".into());
            c.warnings.push(
                "php artisan serve is a development server. Serve public/ with nginx and php-fpm for production traffic."
                    .into(),
            );
        } else if text.contains("symfony/") || has(dir, "bin/console") {
            c.framework = Some("symfony".into());
            c.confidence = 85;
            c.start_command = Some("php -S 0.0.0.0:$PORT -t public".into());
            c.warnings
                .push("Symfony should run behind nginx with php-fpm in production.".into());
        } else if has_wp {
            c.framework = Some("wordpress".into());
            c.confidence = 80;
            c.warnings
                .push("WordPress needs a web server with PHP and a database. Lithium does not provide PHP-FPM integration.".into());
        } else {
            c.start_command = Some("php -S 0.0.0.0:$PORT -t public".into());
        }
        Some(c)
    }
}

// ------------------------------------------------------------------- Ruby --

struct RubyDetector;

impl Detector for RubyDetector {
    fn name(&self) -> &'static str {
        "ruby"
    }

    fn detect(&self, dir: &Path) -> Option<Candidate> {
        let gemfile = read(dir, "Gemfile")?;
        let mut c = Candidate::new("ruby", RuntimeKind::Server, 70);
        c.package_manager = Some("bundler".into());
        c.runtime_version = read(dir, ".ruby-version").and_then(|t| first_line(&t));
        c.install_command = Some("bundle install --without development test".into());
        c.port = Some(3000);
        if has(dir, "bin/rails") || has(dir, "config/application.rb") || gemfile.contains("rails") {
            c.framework = Some("rails".into());
            c.confidence = 90;
            if has(dir, "package.json") {
                c.build_command = Some("bundle exec rails assets:precompile".into());
            }
            c.start_command = Some("bundle exec rails server -b 0.0.0.0 -p $PORT".into());
        } else if gemfile.contains("sinatra") {
            c.framework = Some("sinatra".into());
            c.confidence = 82;
            c.start_command = Some("bundle exec ruby app.rb -o 0.0.0.0 -p $PORT".into());
        } else {
            c.warnings
                .push("Ruby project without Rails or Sinatra. Set run.command.".into());
        }
        Some(c)
    }
}

// -------------------------------------------------------------------- JVM --

struct JavaDetector;

impl Detector for JavaDetector {
    fn name(&self) -> &'static str {
        "java"
    }

    fn detect(&self, dir: &Path) -> Option<Candidate> {
        let pom = read(dir, "pom.xml");
        let gradle = read(dir, "build.gradle").or_else(|| read(dir, "build.gradle.kts"));
        if pom.is_none() && gradle.is_none() {
            return None;
        }
        let text = pom.clone().or(gradle.clone()).unwrap_or_default();
        let mut c = Candidate::new("java", RuntimeKind::Server, 80);
        c.port = Some(8080);
        c.runtime_version = read(dir, ".java-version")
            .and_then(|t| first_line(&t))
            .or_else(|| {
                read(dir, ".sdkmanrc").and_then(|t| {
                    t.lines()
                        .find_map(|l| l.trim().strip_prefix("java=").map(str::to_string))
                })
            });
        if text.contains("spring-boot") || text.contains("org.springframework.boot") {
            c.framework = Some("spring-boot".into());
            c.confidence = 90;
        } else if text.contains("quarkus") {
            c.framework = Some("quarkus".into());
            c.confidence = 88;
        } else if text.contains("micronaut") {
            c.framework = Some("micronaut".into());
            c.confidence = 88;
        }
        if let Some(pom) = pom {
            c.package_manager = Some("maven".into());
            let wrapper = has(dir, "mvnw") || has(dir, "mvnw.cmd");
            let mvn = if wrapper { "./mvnw" } else { "mvn" };
            c.install_command = Some(format!("{mvn} -B -DskipTests dependency:go-offline"));
            c.build_command = Some(format!("{mvn} -B -DskipTests package"));
            let artifact = pom
                .split("<artifactId>")
                .nth(2)
                .and_then(|v| v.split("</artifactId>").next())
                .map(|v| format!("target/{v}-*.jar"))
                .unwrap_or_else(|| "target/*.jar".into());
            c.start_command = Some(format!("java -jar {artifact}"));
            c.warnings
                .push("Replace the artifact name pattern with the exact JAR path in lithium.toml [run].command.".into());
        } else if let Some(gradle) = gradle {
            c.package_manager = Some("gradle".into());
            let wrapper = has(dir, "gradlew");
            let gradle_cmd = if wrapper { "./gradlew" } else { "gradle" };
            c.build_command = Some(format!("{gradle_cmd} -x test build"));
            let _uses_boot_plugin =
                gradle.contains("org.springframework.boot") || gradle.contains("bootJar");
            c.start_command = Some("java -jar build/libs/*.jar".into());
            c.warnings
                .push("Set the exact JAR path in lithium.toml [run].command.".into());
        }
        Some(c)
    }
}

// ------------------------------------------------------------------ .NET --

struct DotnetDetector;

impl Detector for DotnetDetector {
    fn name(&self) -> &'static str {
        "dotnet"
    }

    fn detect(&self, dir: &Path) -> Option<Candidate> {
        let mut project: Option<(std::path::PathBuf, String)> = None;
        if let Ok(entries) = fs::read_dir(dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if matches!(ext, "csproj" | "fsproj" | "vbproj") {
                    let text = fs::read_to_string(&path).unwrap_or_default();
                    project = Some((path, text));
                    break;
                }
            }
        }
        let (path, text) = project?;
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("app")
            .to_string();
        let mut c = Candidate::new("dotnet", RuntimeKind::Server, 85);
        c.package_manager = Some("nuget".into());
        c.runtime_version = text
            .split("<TargetFramework>")
            .nth(1)
            .and_then(|v| v.split("</TargetFramework>").next())
            .map(str::to_string)
            .or_else(|| {
                read(dir, "global.json").and_then(|t| {
                    t.split("\"version\"")
                        .nth(1)
                        .and_then(|v| v.split('"').nth(1).map(str::to_string))
                })
            });
        if text.contains("Microsoft.NET.Sdk.Web") {
            c.framework = Some("aspnetcore".into());
            c.confidence = 90;
        }
        c.install_command = Some("dotnet restore".into());
        c.build_command = Some("dotnet publish -c Release -o out --no-restore".into());
        c.start_command = Some(format!("dotnet out/{stem}.dll"));
        c.port = Some(5000);
        c.warnings
            .push("ASP.NET Core must listen on the assigned port: set ASPNETCORE_URLS=http://0.0.0.0:$PORT or use --urls.".into());
        Some(c)
    }
}

// ----------------------------------------------------------------- Static --

struct StaticDetector;

impl Detector for StaticDetector {
    fn name(&self) -> &'static str {
        "static"
    }

    fn detect(&self, dir: &Path) -> Option<Candidate> {
        if !has(dir, "index.html") {
            return None;
        }
        let mut c = Candidate::new("static", RuntimeKind::Static, 45);
        c.framework = Some("html".into());
        c.output_directory = Some(".".into());
        if has(dir, "package.json") {
            // A project with package.json is better described by the Node detector.
            return None;
        }
        Some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_name_helpers() {
        assert_eq!(first_line("\n  v20.11.0 \n"), Some("20.11.0".into()));
        assert_eq!(
            toml_section(
                "[package]\nname = \"demo\"\n[dependencies]\naxum = \"0.7\"\n",
                "package"
            ),
            Some("name = \"demo\"".to_string())
        );
    }
}

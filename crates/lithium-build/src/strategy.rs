//! Deployment planning and project detection.

use std::path::Path;

use lithium_core::model::{Application, BuildStrategy};
use lithium_core::{LithiumError, Result};
use serde_json::Value;

/// Concrete build plan for one deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeploymentPlan {
    pub strategy: BuildStrategy,
    /// Build command executed in the base directory, if needed.
    pub build_command: Option<String>,
    /// Start command for native applications.
    pub start_command: Option<String>,
    /// Output directory (static sites), relative to the base directory.
    pub output_dir: Option<String>,
    /// OCI image tag produced by container builds.
    pub image: Option<String>,
    /// Human-readable explanation of what was detected.
    pub detected: String,
}

/// Build a deployment plan from application configuration and repository contents.
pub fn plan_deployment(
    app: &Application,
    repo_dir: Option<&Path>,
    deployment_id: &str,
) -> Result<DeploymentPlan> {
    let strategy = app.build_strategy;
    let image = format!("lithium-{app_id}:{deployment_id}", app_id = app.id);
    let base = match repo_dir {
        Some(dir) => resolve_base_dir(dir, &app.build.base_dir)?,
        None => None,
    };

    match strategy {
        BuildStrategy::Native => {
            let mut build_command = app.build.build_command.clone();
            let mut start_command = app.build.start_command.clone();
            let mut detected = String::from("native process supervised by systemd");
            if let Some(dir) = &base {
                if build_command.is_none() {
                    if let Some(cmd) = detect_build_command(dir) {
                        detected = format!("detected project type in repository: {}", cmd.kind);
                        build_command = Some(cmd.build);
                    }
                }
                if start_command.is_none() {
                    if let Some(cmd) = detect_start_command(dir) {
                        start_command = Some(cmd);
                    }
                }
            }
            if start_command
                .as_deref()
                .map(|s| s.trim().is_empty())
                .unwrap_or(true)
            {
                return Err(LithiumError::Invalid(
                    "no start command configured and none could be detected; set a start command"
                        .into(),
                ));
            }
            Ok(DeploymentPlan {
                strategy,
                build_command,
                start_command,
                output_dir: None,
                image: None,
                detected,
            })
        }
        BuildStrategy::Static => {
            let output_dir = app.build.output_dir.clone().ok_or_else(|| {
                LithiumError::Invalid("static deployments require an output directory".into())
            })?;
            let mut build_command = app.build.build_command.clone();
            let mut detected = String::from("static site served directly by the reverse proxy");
            if build_command.is_none() {
                if let Some(dir) = &base {
                    if let Some(cmd) = detect_build_command(dir) {
                        detected = format!("detected project type in repository: {}", cmd.kind);
                        build_command = Some(cmd.build);
                    }
                }
            }
            Ok(DeploymentPlan {
                strategy,
                build_command,
                start_command: None,
                output_dir: Some(output_dir),
                image: None,
                detected,
            })
        }
        BuildStrategy::Railpack => {
            if base.is_none() {
                return Err(LithiumError::Invalid(
                    "Railpack deployments require a Git repository".into(),
                ));
            }
            Ok(DeploymentPlan {
                strategy,
                build_command: None,
                start_command: app.build.start_command.clone(),
                output_dir: None,
                image: Some(image),
                detected: "automatic build with Railpack".into(),
            })
        }
        BuildStrategy::Dockerfile => {
            if base.is_none() {
                return Err(LithiumError::Invalid(
                    "Dockerfile deployments require a Git repository".into(),
                ));
            }
            Ok(DeploymentPlan {
                strategy,
                build_command: None,
                start_command: app.build.start_command.clone(),
                output_dir: None,
                image: Some(image),
                detected: format!(
                    "Dockerfile build ({})",
                    app.build.dockerfile.as_deref().unwrap_or("Dockerfile")
                ),
            })
        }
        BuildStrategy::Compose => {
            if base.is_none() {
                return Err(LithiumError::Invalid(
                    "Compose deployments require a Git repository".into(),
                ));
            }
            Ok(DeploymentPlan {
                strategy,
                build_command: None,
                start_command: None,
                output_dir: None,
                image: None,
                detected: "Compose multi-service deployment".into(),
            })
        }
    }
}

/// Resolve `base_dir` inside `repo_dir`, rejecting paths that escape the checkout.
pub fn resolve_base_dir(repo_dir: &Path, base_dir: &str) -> Result<Option<std::path::PathBuf>> {
    let repo = repo_dir.canonicalize().map_err(|source| LithiumError::Io {
        path: repo_dir.to_path_buf(),
        source,
    })?;
    let joined = if base_dir == "." || base_dir.is_empty() {
        repo.clone()
    } else {
        repo.join(base_dir)
    };
    let canonical = joined.canonicalize().map_err(|source| LithiumError::Io {
        path: joined.clone(),
        source,
    })?;
    if !canonical.starts_with(&repo) {
        return Err(LithiumError::Invalid(format!(
            "base directory '{base_dir}' escapes the repository"
        )));
    }
    Ok(Some(canonical))
}

struct DetectedBuild {
    kind: &'static str,
    build: String,
}

fn detect_build_command(dir: &Path) -> Option<DetectedBuild> {
    if dir.join("package.json").is_file() {
        let has_build = std::fs::read_to_string(dir.join("package.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|v| v.get("scripts").and_then(|s| s.get("build")).cloned())
            .map(|v| !v.is_null())
            .unwrap_or(false);
        let npm = if dir.join("package-lock.json").is_file() {
            "npm ci"
        } else {
            "npm install"
        };
        let build = if has_build {
            format!("{npm} && npm run build")
        } else {
            npm.to_string()
        };
        return Some(DetectedBuild {
            kind: "Node.js",
            build,
        });
    }
    if dir.join("go.mod").is_file() {
        return Some(DetectedBuild {
            kind: "Go",
            build: "go build -o app .".into(),
        });
    }
    if dir.join("Cargo.toml").is_file() {
        return Some(DetectedBuild {
            kind: "Rust",
            build: "cargo build --release".into(),
        });
    }
    if dir.join("requirements.txt").is_file() {
        return Some(DetectedBuild {
            kind: "Python",
            build: "python3 -m venv .venv && .venv/bin/pip install -r requirements.txt".into(),
        });
    }
    if dir.join("composer.json").is_file() {
        return Some(DetectedBuild {
            kind: "PHP",
            build: "composer install --no-dev --optimize-autoloader".into(),
        });
    }
    None
}

fn detect_start_command(dir: &Path) -> Option<String> {
    if dir.join("package.json").is_file() {
        if let Some(start) = std::fs::read_to_string(dir.join("package.json"))
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|v| v.get("scripts").and_then(|s| s.get("start")).cloned())
            .filter(|v| !v.is_null())
        {
            let _ = start;
            return Some("npm start".into());
        }
        if dir.join("server.js").is_file() {
            return Some("node server.js".into());
        }
        if dir.join("index.js").is_file() {
            return Some("node index.js".into());
        }
    }
    if dir.join("go.mod").is_file() {
        return Some("./app".into());
    }
    if dir.join("Cargo.toml").is_file() {
        let package_name = std::fs::read_to_string(dir.join("Cargo.toml"))
            .ok()
            .and_then(|text| toml_package_name(&text));
        if let Some(name) = package_name {
            return Some(format!("./target/release/{name}"));
        }
    }
    if dir.join("manage.py").is_file() {
        return Some("python3 manage.py runserver 0.0.0.0:${PORT:-8000}".into());
    }
    if dir.join("app.py").is_file() {
        return Some("python3 -m flask --app app run --host 0.0.0.0 --port ${PORT:-8000}".into());
    }
    if dir.join("main.py").is_file() {
        return Some("python3 main.py".into());
    }
    None
}

fn toml_package_name(text: &str) -> Option<String> {
    let mut in_package = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_package = line == "[package]";
            continue;
        }
        if in_package {
            if let Some(rest) = line.strip_prefix("name") {
                if let Some((_, value)) = rest.split_once('=') {
                    let name = value.trim().trim_matches('"').trim_matches('\'');
                    if !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                    {
                        return Some(name.to_string());
                    }
                }
            }
        }
    }
    None
}

/// Detect the default Compose file in a project directory.
pub fn find_compose_file(dir: &Path) -> Option<std::path::PathBuf> {
    for name in [
        "compose.yaml",
        "compose.yml",
        "docker-compose.yml",
        "docker-compose.yaml",
    ] {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use lithium_core::model::{ApplicationInput, BuildConfig, RuntimeKind};

    fn app(strategy: BuildStrategy, runtime: RuntimeKind) -> Application {
        Application {
            id: "demo".into(),
            name: "Demo".into(),
            description: String::new(),
            repo_url: Some("https://github.com/example/app.git".into()),
            branch: "main".into(),
            commit_sha: None,
            build_strategy: strategy,
            runtime,
            build: BuildConfig::default(),
            health: Default::default(),
            resources: Default::default(),
            port: Some(3000),
            restart_policy: "on-failure".into(),
            startup_timeout_secs: 30,
            shutdown_timeout_secs: 15,
            enabled: true,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_deployed_at: None,
        }
    }

    #[test]
    fn detects_node_project_from_repository() {
        let dir = std::env::temp_dir().join(format!("lithium-plan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{"name":"x","scripts":{"build":"vite build","start":"node dist/index.js"}}"#,
        )
        .unwrap();
        let mut app = app(BuildStrategy::Native, RuntimeKind::Systemd);
        app.repo_url = Some("https://github.com/example/app.git".into());
        let plan = plan_deployment(&app, Some(&dir), "dep1").unwrap();
        assert_eq!(
            plan.build_command.as_deref(),
            Some("npm install && npm run build")
        );
        assert_eq!(plan.start_command.as_deref(), Some("npm start"));
        assert!(plan.detected.contains("Node.js"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_static_output() {
        let dir = std::env::temp_dir().join(format!("lithium-plan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("package.json"),
            r#"{"scripts":{"build":"vite build"}}"#,
        )
        .unwrap();
        let mut app = app(BuildStrategy::Static, RuntimeKind::Systemd);
        app.build.output_dir = Some("dist".into());
        let plan = plan_deployment(&app, Some(&dir), "dep1").unwrap();
        assert_eq!(
            plan.build_command.as_deref(),
            Some("npm install && npm run build")
        );
        assert_eq!(plan.output_dir.as_deref(), Some("dist"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_dir_cannot_escape_repository() {
        let dir = std::env::temp_dir().join(format!("lithium-plan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("repo")).unwrap();
        std::fs::create_dir_all(dir.join("outside")).unwrap();
        assert!(resolve_base_dir(&dir.join("repo"), "../outside").is_err());
        assert!(resolve_base_dir(&dir.join("repo"), ".").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_requires_start_command() {
        let dir = std::env::temp_dir().join(format!("lithium-plan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let app = app(BuildStrategy::Native, RuntimeKind::Systemd);
        assert!(plan_deployment(&app, Some(&dir), "dep1").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn container_strategies_require_repository() {
        let app = app(BuildStrategy::Dockerfile, RuntimeKind::Podman);
        assert!(plan_deployment(&app, None, "dep1").is_err());
        let dir = std::env::temp_dir().join(format!("lithium-plan-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let plan = plan_deployment(&app, Some(&dir), "dep1").unwrap();
        assert_eq!(plan.image.as_deref(), Some("lithium-demo:dep1"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_input_default_is_native() {
        let input = ApplicationInput::default();
        assert_eq!(input.build_strategy, BuildStrategy::Native);
        assert_eq!(input.runtime, RuntimeKind::Systemd);
    }
}

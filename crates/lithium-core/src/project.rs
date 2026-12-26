//! The optional `lithium.toml` project configuration file.
//!
//! Precedence, highest first:
//! 1. Explicit CLI overrides.
//! 2. `lithium.toml` in the repository (or the configured path).
//! 3. Application settings stored in Lithium.
//! 4. Automatic detection ([`crate::detect`]).
//! 5. Defaults.
//!
//! Invalid configuration is always reported as an error. Nothing is ignored
//! silently.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use crate::detect::{detect, Candidate, Detection};

pub const CONFIG_FILE: &str = "lithium.toml";
pub const SUPPORTED_VERSION: u32 = 1;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    pub version: u32,
    #[serde(default)]
    pub application: ApplicationSection,
    #[serde(default)]
    pub git: GitSection,
    #[serde(default)]
    pub build: BuildSection,
    #[serde(default)]
    pub run: RunSection,
    #[serde(default)]
    pub health: HealthSection,
    #[serde(default)]
    pub resources: ResourcesSection,
    #[serde(default)]
    pub ci: CiSection,
    #[serde(default)]
    pub deploy: DeploySection,
    /// Environment variables available to build and runtime. Use the
    /// `build` and `runtime` tables to separate scopes.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ApplicationSection {
    pub name: Option<String>,
    pub description: Option<String>,
    pub working_directory: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GitSection {
    pub branch: Option<String>,
    #[serde(default = "yes")]
    pub auto_deploy: bool,
    /// Branches that may deploy. Empty means any push to `branch`.
    #[serde(default)]
    pub deploy_branches: Vec<String>,
    /// Run CI pipelines for pull and merge requests.
    #[serde(default = "yes")]
    pub pull_request_checks: bool,
}
impl Default for GitSection {
    fn default() -> Self {
        Self {
            branch: None,
            auto_deploy: true,
            deploy_branches: Vec::new(),
            pull_request_checks: true,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BuildSection {
    /// auto, native, static, railpack, dockerfile, compose
    pub builder: Option<String>,
    pub runtime: Option<String>,
    pub runtime_version: Option<String>,
    pub install_command: Option<String>,
    pub build_command: Option<String>,
    pub output_directory: Option<String>,
    pub dockerfile: Option<String>,
    pub build_context: Option<String>,
    #[serde(default = "yes")]
    pub cache: bool,
}
impl Default for BuildSection {
    fn default() -> Self {
        Self {
            builder: None,
            runtime: None,
            runtime_version: None,
            install_command: None,
            build_command: None,
            output_directory: None,
            dockerfile: None,
            build_context: None,
            cache: true,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RunSection {
    pub command: Option<String>,
    pub port: Option<u16>,
    pub release_command: Option<String>,
    #[serde(default)]
    pub persistent_dirs: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HealthSection {
    pub http_path: Option<String>,
    pub tcp_port: Option<u16>,
    pub interval_seconds: Option<u32>,
    pub timeout_seconds: Option<u32>,
    pub retries: Option<u32>,
    pub start_period_seconds: Option<u32>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ResourcesSection {
    pub memory_limit_mb: Option<u64>,
    pub memory_high_mb: Option<u64>,
    pub cpu_quota_percent: Option<u32>,
    pub cpu_weight: Option<u32>,
    pub tasks_max: Option<u32>,
    pub build_memory_mb: Option<u64>,
    pub build_cpu_quota_percent: Option<u32>,
    pub build_timeout_seconds: Option<u32>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CiSection {
    #[serde(default)]
    pub run_lint: bool,
    #[serde(default = "yes")]
    pub run_tests: bool,
    #[serde(default = "yes")]
    pub run_typecheck: bool,
    #[serde(default = "yes")]
    pub deploy_after_success: bool,
    pub install_command: Option<String>,
    pub lint_command: Option<String>,
    pub typecheck_command: Option<String>,
    pub test_command: Option<String>,
}
impl Default for CiSection {
    fn default() -> Self {
        Self {
            run_lint: false,
            run_tests: true,
            run_typecheck: true,
            deploy_after_success: true,
            install_command: None,
            lint_command: None,
            typecheck_command: None,
            test_command: None,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeploySection {
    /// automatic or manual
    pub strategy: Option<String>,
    #[serde(default = "yes")]
    pub rollback_on_failure: bool,
    pub timeout_seconds: Option<u32>,
    #[serde(default)]
    pub approval_required: bool,
    pub min_free_disk_mb: Option<u64>,
}
impl Default for DeploySection {
    fn default() -> Self {
        Self {
            strategy: None,
            rollback_on_failure: true,
            timeout_seconds: None,
            approval_required: false,
            min_free_disk_mb: None,
        }
    }
}

fn yes() -> bool {
    true
}

/// One problem in a `lithium.toml` file.
#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub field: String,
    pub message: String,
}

impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.field, self.message)
    }
}

impl ProjectConfig {
    /// Parse and validate configuration text.
    pub fn parse(text: &str) -> Result<Self, Vec<Diagnostic>> {
        let config: ProjectConfig = toml::from_str(text).map_err(|err| {
            vec![Diagnostic {
                field: "lithium.toml".into(),
                message: err.message().to_string(),
            }]
        })?;
        config.validate()?;
        Ok(config)
    }

    /// Validate semantic rules that serde cannot express.
    pub fn validate(&self) -> Result<(), Vec<Diagnostic>> {
        let mut problems = Vec::new();
        let mut push = |field: &str, message: &str| {
            problems.push(Diagnostic {
                field: field.into(),
                message: message.into(),
            })
        };
        if self.version != SUPPORTED_VERSION {
            push(
                "version",
                &format!(
                    "unsupported configuration version {}. This Lithium supports version {SUPPORTED_VERSION}.",
                    self.version
                ),
            );
        }
        if let Some(dir) = &self.application.working_directory {
            if dir.starts_with('/') || dir.split('/').any(|part| part == "..") {
                push(
                    "application.working_directory",
                    "must be a relative path inside the repository",
                );
            }
        }
        if let Some(builder) = &self.build.builder {
            const BUILDERS: [&str; 6] = [
                "auto",
                "native",
                "static",
                "railpack",
                "dockerfile",
                "compose",
            ];
            if !BUILDERS.contains(&builder.as_str()) {
                push(
                    "build.builder",
                    "must be one of: auto, native, static, railpack, dockerfile, compose",
                );
            }
        }
        if let Some(runtime) = &self.build.runtime {
            const RUNTIMES: [&str; 3] = ["systemd", "podman", "docker"];
            if !RUNTIMES.contains(&runtime.as_str()) {
                push("build.runtime", "must be one of: systemd, podman, docker");
            }
        }
        if let Some(dir) = &self.build.output_directory {
            if dir.starts_with('/') || dir.split('/').any(|part| part == "..") {
                push(
                    "build.output_directory",
                    "must be a relative path inside the release",
                );
            }
        }
        if let Some(port) = self.run.port {
            if port == 0 {
                push("run.port", "must be between 1 and 65535");
            }
        }
        if let Some(path) = &self.health.http_path {
            if !path.starts_with('/') {
                push("health.http_path", "must start with /");
            }
        }
        if self.health.retries == Some(0) {
            push("health.retries", "must be at least 1");
        }
        if self.resources.memory_high_mb.is_some()
            && self.resources.memory_limit_mb.is_some()
            && self.resources.memory_high_mb.unwrap() > self.resources.memory_limit_mb.unwrap()
        {
            push(
                "resources.memory_high_mb",
                "must not be greater than resources.memory_limit_mb",
            );
        }
        if self.resources.tasks_max == Some(0) {
            push("resources.tasks_max", "must be at least 1");
        }
        if let Some(strategy) = &self.deploy.strategy {
            if !["automatic", "manual"].contains(&strategy.as_str()) {
                push("deploy.strategy", "must be automatic or manual");
            }
        }
        if self.deploy.approval_required && self.deploy.strategy.as_deref() == Some("automatic") {
            push(
                "deploy.approval_required",
                "cannot be true when deploy.strategy is automatic",
            );
        }
        for (key, value) in &self.env {
            let valid_key = {
                let mut chars = key.chars();
                match chars.next() {
                    Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                        chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
                    }
                    _ => false,
                }
            };
            if !valid_key {
                push("env", &format!("invalid variable name '{key}'"));
            }
            if value.contains('\n') {
                push("env", &format!("value of {key} must be a single line"));
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(problems)
        }
    }
}

/// Read the repository configuration file in `dir`, if it exists.
pub fn load(dir: &Path) -> Option<Result<ProjectConfig, Vec<Diagnostic>>> {
    let path = dir.join(CONFIG_FILE);
    if !path.is_file() {
        return None;
    }
    match fs::read_to_string(&path) {
        Ok(text) => Some(ProjectConfig::parse(&text)),
        Err(err) => Some(Err(vec![Diagnostic {
            field: CONFIG_FILE.into(),
            message: format!("cannot read file: {err}"),
        }])),
    }
}

/// The effective build plan for a repository: detected values overridden by
/// `lithium.toml` when present.
#[derive(Debug, Clone, Serialize)]
pub struct ProjectPlan {
    pub working_directory: String,
    pub config_path: Option<String>,
    pub config_error: Option<String>,
    pub config: Option<ProjectConfig>,
    pub detection: Detection,
    pub effective: Option<Candidate>,
    pub source_notes: Vec<String>,
}

impl ProjectPlan {
    /// Render a starter `lithium.toml` from the recommended candidate.
    pub fn render_toml(&self) -> String {
        let mut out = String::from(
            "# Lithium project configuration. See docs/configuration/lithium-toml.md\nversion = 1\n",
        );
        let candidate = self.detection.recommended();
        let name = self
            .config
            .as_ref()
            .and_then(|c| c.application.name.clone())
            .or_else(|| {
                Path::new(&self.working_directory)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| "app".into());
        out.push_str(&format!(
            "\n[application]\nname = \"{}\"\n",
            name.replace('"', "")
        ));
        if let Some(c) = candidate {
            out.push_str(&format!(
                "working_directory = \"{}\"\n",
                if self.working_directory.is_empty() {
                    "."
                } else {
                    &self.working_directory
                }
            ));
            out.push_str("\n[build]\nbuilder = \"auto\"\n");
            if let Some(cmd) = &c.install_command {
                out.push_str(&format!("install_command = \"{}\"\n", escape(cmd)));
            } else {
                out.push_str("install_command = \"\"\n");
            }
            if let Some(cmd) = &c.build_command {
                out.push_str(&format!("build_command = \"{}\"\n", escape(cmd)));
            } else {
                out.push_str("build_command = \"\"\n");
            }
            if let Some(dir) = &c.output_directory {
                out.push_str(&format!("output_directory = \"{}\"\n", escape(dir)));
            }
            out.push_str("\n[run]\n");
            if let Some(cmd) = &c.start_command {
                out.push_str(&format!("command = \"{}\"\n", escape(cmd)));
            }
            if let Some(port) = c.port {
                out.push_str(&format!("port = {port}\n"));
            }
            out.push_str("\n[health]\nhttp_path = \"/\"\ninterval_seconds = 2\ntimeout_seconds = 5\nretries = 5\n");
        }
        out.push_str("\n[ci]\nrun_tests = true\ndeploy_after_success = true\n");
        out.push_str("\n[deploy]\nstrategy = \"automatic\"\nrollback_on_failure = true\n");
        out
    }
}

fn escape(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

/// Inspect `repo_dir` (optionally a sub-directory `working_directory`) and
/// build the effective plan.
pub fn plan(repo_dir: &Path, working_directory: Option<&str>) -> ProjectPlan {
    let mut notes = Vec::new();
    let base = match working_directory {
        Some(dir) if !dir.is_empty() && dir != "." => {
            let candidate = repo_dir.join(dir);
            if candidate.is_dir() {
                candidate
            } else {
                notes.push(format!(
                    "working_directory '{dir}' does not exist in the repository; using the repository root."
                ));
                repo_dir.to_path_buf()
            }
        }
        _ => repo_dir.to_path_buf(),
    };
    let loaded = load(&base);
    let mut config = None;
    let mut config_error = None;
    let config_path = base
        .join(CONFIG_FILE)
        .is_file()
        .then(|| CONFIG_FILE.to_string());
    match loaded {
        Some(Ok(cfg)) => {
            notes.push(format!(
                "{} loaded: values from the file override detection.",
                CONFIG_FILE
            ));
            config = Some(cfg);
        }
        Some(Err(problems)) => {
            let text = problems
                .iter()
                .map(|p| p.to_string())
                .collect::<Vec<_>>()
                .join("; ");
            notes.push(format!("{} is invalid: {text}", CONFIG_FILE));
            config_error = Some(text);
        }
        None => notes.push(format!(
            "No {CONFIG_FILE} in this directory; using automatic detection."
        )),
    }
    let detection = detect(&base);
    let mut effective = detection.recommended().cloned();
    if let (Some(cfg), Some(candidate)) = (&config, effective.as_mut()) {
        if let Some(cmd) = &cfg.build.install_command {
            candidate.install_command = Some(cmd.clone());
        }
        if let Some(cmd) = &cfg.build.build_command {
            candidate.build_command = (!cmd.is_empty()).then(|| cmd.clone());
        }
        if let Some(dir) = &cfg.build.output_directory {
            candidate.output_directory = (!dir.is_empty()).then(|| dir.clone());
        }
        if let Some(cmd) = &cfg.run.command {
            candidate.start_command = (!cmd.trim().is_empty()).then(|| cmd.clone());
        }
        if let Some(port) = cfg.run.port {
            candidate.port = Some(port);
        }
        if let Some(version) = &cfg.build.runtime_version {
            candidate.runtime_version = Some(version.clone());
        }
        if let Some(builder) = cfg.build.builder.as_deref() {
            if builder == "static" {
                candidate.runtime = crate::detect::RuntimeKind::Static;
                candidate.start_command = None;
            } else if builder != "auto" {
                candidate.runtime = crate::detect::RuntimeKind::Server;
            }
        }
    }
    ProjectPlan {
        working_directory: working_directory.unwrap_or(".").to_string(),
        config_path,
        config_error,
        config,
        detection,
        effective,
        source_notes: notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
version = 1
[application]
name = "my-api"
working_directory = "apps/api"
[git]
branch = "main"
auto_deploy = true
[build]
builder = "auto"
install_command = ""
build_command = ""
output_directory = ""
[run]
command = "npm run start"
port = 3000
[health]
http_path = "/health"
interval_seconds = 10
timeout_seconds = 5
retries = 3
[resources]
memory_limit_mb = 512
cpu_quota_percent = 100
tasks_max = 256
[ci]
run_lint = true
run_tests = true
run_typecheck = true
deploy_after_success = true
[deploy]
strategy = "automatic"
rollback_on_failure = true
[env]
NODE_ENV = "production"
"#;

    #[test]
    fn parses_full_example() {
        let cfg = ProjectConfig::parse(SAMPLE).expect("valid config");
        assert_eq!(cfg.version, 1);
        assert_eq!(cfg.run.port, Some(3000));
        assert_eq!(
            cfg.application.working_directory.as_deref(),
            Some("apps/api")
        );
        assert_eq!(
            cfg.env.get("NODE_ENV").map(String::as_str),
            Some("production")
        );
    }

    #[test]
    fn rejects_unknown_field() {
        let err = ProjectConfig::parse("version = 1\n[build]\nbuild_cmd = \"x\"\n").unwrap_err();
        assert!(err[0].message.contains("unknown field"));
    }

    #[test]
    fn rejects_future_version_and_bad_values() {
        let err = ProjectConfig::parse("version = 2\n").unwrap_err();
        assert_eq!(err[0].field, "version");
        let err = ProjectConfig::parse(
            "version = 1\n[application]\nworking_directory = \"../etc\"\n[health]\nhttp_path = \"health\"\n",
        )
        .unwrap_err();
        assert!(err
            .iter()
            .any(|d| d.field == "application.working_directory"));
        assert!(err.iter().any(|d| d.field == "health.http_path"));
    }

    #[test]
    fn rejects_conflicting_approval_and_memory_limits() {
        let err = ProjectConfig::parse(
            "version = 1\n[resources]\nmemory_limit_mb = 256\nmemory_high_mb = 512\n[deploy]\nstrategy = \"automatic\"\napproval_required = true\n",
        )
        .unwrap_err();
        assert!(err.iter().any(|d| d.field == "resources.memory_high_mb"));
        assert!(err.iter().any(|d| d.field == "deploy.approval_required"));
        // Empty commands mean "not set" and are valid.
        assert!(ProjectConfig::parse("version = 1\n[run]\ncommand = \"\"\n").is_ok());
    }
}

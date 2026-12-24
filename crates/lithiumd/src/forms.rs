//! HTML form models and conversions into validated domain input.

use lithium_core::model::{
    Application, ApplicationInput, BuildConfig, BuildStrategy, EnvScope, HealthConfig,
    ResourceLimits, RuntimeKind,
};
use lithium_core::validation::validate_application_input;
use lithium_core::{LithiumError, Result};
use serde::Deserialize;

fn parse_opt_u64(value: &str, label: &str) -> std::result::Result<Option<u64>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse::<u64>()
        .map(Some)
        .map_err(|_| format!("{label} must be a non-negative whole number"))
}

fn parse_opt_u32(value: &str, label: &str) -> std::result::Result<Option<u32>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    value
        .parse::<u32>()
        .map(Some)
        .map_err(|_| format!("{label} must be a non-negative whole number"))
}

fn parse_u64_or(value: &str, label: &str, default: u64) -> std::result::Result<u64, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(default);
    }
    value
        .parse::<u64>()
        .map_err(|_| format!("{label} must be a non-negative whole number"))
}

fn parse_u32_or(value: &str, label: &str, default: u32) -> std::result::Result<u32, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(default);
    }
    value
        .parse::<u32>()
        .map_err(|_| format!("{label} must be a non-negative whole number"))
}

fn non_empty(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Form used to create and edit applications.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AppForm {
    pub _csrf: String,
    pub name: String,
    pub description: String,
    pub repo_url: String,
    pub branch: String,
    pub commit_sha: String,
    pub build_strategy: String,
    pub runtime: String,
    pub port: String,
    pub build_command: String,
    pub start_command: String,
    pub base_dir: String,
    pub output_dir: String,
    pub dockerfile: String,
    pub build_context: String,
    pub target_stage: String,
    pub build_args: String,
    pub persistent_dirs: String,
    pub build_memory_mb: String,
    pub build_cpu_quota_percent: String,
    pub build_timeout_secs: String,
    pub cache: Option<String>,
    pub memory_high_mb: String,
    pub memory_max_mb: String,
    pub cpu_quota_percent: String,
    pub cpu_weight: String,
    pub tasks_max: String,
    pub health_http_path: String,
    pub health_tcp_port: String,
    pub health_timeout_secs: String,
    pub health_interval_secs: String,
    pub health_retries: String,
    pub health_start_period_secs: String,
    pub restart_policy: String,
    pub startup_timeout_secs: String,
    pub shutdown_timeout_secs: String,
    pub enabled: Option<String>,
}

impl AppForm {
    pub fn from_app(app: &Application) -> Self {
        let opt = |value: &Option<String>| value.clone().unwrap_or_default();
        let opt_num = |value: Option<u64>| value.map(|v| v.to_string()).unwrap_or_default();
        let opt_num32 = |value: Option<u32>| value.map(|v| v.to_string()).unwrap_or_default();
        Self {
            _csrf: String::new(),
            name: app.name.clone(),
            description: app.description.clone(),
            repo_url: opt(&app.repo_url),
            branch: app.branch.clone(),
            commit_sha: opt(&app.commit_sha),
            build_strategy: app.build_strategy.as_str().to_string(),
            runtime: app.runtime.as_str().to_string(),
            port: app.port.map(|p| p.to_string()).unwrap_or_default(),
            build_command: opt(&app.build.build_command),
            start_command: opt(&app.build.start_command),
            base_dir: app.build.base_dir.clone(),
            output_dir: opt(&app.build.output_dir),
            dockerfile: opt(&app.build.dockerfile),
            build_context: opt(&app.build.build_context),
            target_stage: opt(&app.build.target_stage),
            build_args: app.build.build_args.join("\n"),
            persistent_dirs: app.build.persistent_dirs.join("\n"),
            build_memory_mb: opt_num(app.build.build_memory_mb),
            build_cpu_quota_percent: opt_num32(app.build.build_cpu_quota_percent),
            build_timeout_secs: opt_num(app.build.build_timeout_secs),
            cache: if app.build.cache {
                Some("on".into())
            } else {
                None
            },
            memory_high_mb: opt_num(app.resources.memory_high_mb),
            memory_max_mb: opt_num(app.resources.memory_max_mb),
            cpu_quota_percent: opt_num32(app.resources.cpu_quota_percent),
            cpu_weight: opt_num32(app.resources.cpu_weight),
            tasks_max: opt_num32(app.resources.tasks_max),
            health_http_path: opt(&app.health.http_path),
            health_tcp_port: app
                .health
                .tcp_port
                .map(|p| p.to_string())
                .unwrap_or_default(),
            health_timeout_secs: app.health.timeout_secs.to_string(),
            health_interval_secs: app.health.interval_secs.to_string(),
            health_retries: app.health.retries.to_string(),
            health_start_period_secs: app.health.start_period_secs.to_string(),
            restart_policy: app.restart_policy.clone(),
            startup_timeout_secs: app.startup_timeout_secs.to_string(),
            shutdown_timeout_secs: app.shutdown_timeout_secs.to_string(),
            enabled: if app.enabled { Some("on".into()) } else { None },
        }
    }

    pub fn to_input(&self) -> Result<ApplicationInput> {
        self.to_input_inner().map_err(LithiumError::Invalid)
    }

    fn to_input_inner(&self) -> std::result::Result<ApplicationInput, String> {
        let strategy = BuildStrategy::parse(self.build_strategy.trim()).unwrap_or_default();
        let runtime = RuntimeKind::parse(self.runtime.trim()).unwrap_or_default();
        let build_args: Vec<String> = self
            .build_args
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(str::to_string)
            .collect();
        let persistent_dirs: Vec<String> = self
            .persistent_dirs
            .split([',', '\n'])
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_string)
            .collect();
        let base_dir = non_empty(&self.base_dir).unwrap_or_else(|| ".".into());
        let port = match self.port.trim() {
            "" => None,
            value => Some(
                value
                    .parse::<u16>()
                    .map_err(|_| "port must be between 1 and 65535".to_string())?,
            ),
        };
        let input = ApplicationInput {
            name: self.name.trim().to_string(),
            description: self.description.trim().to_string(),
            repo_url: non_empty(&self.repo_url),
            branch: non_empty(&self.branch).unwrap_or_else(|| "main".into()),
            commit_sha: non_empty(&self.commit_sha),
            build_strategy: strategy,
            runtime,
            build: BuildConfig {
                build_command: non_empty(&self.build_command),
                start_command: non_empty(&self.start_command),
                base_dir,
                output_dir: non_empty(&self.output_dir),
                dockerfile: non_empty(&self.dockerfile),
                build_context: non_empty(&self.build_context),
                target_stage: non_empty(&self.target_stage),
                build_args,
                build_memory_mb: parse_opt_u64(&self.build_memory_mb, "build memory")?,
                build_cpu_quota_percent: parse_opt_u32(
                    &self.build_cpu_quota_percent,
                    "build CPU quota",
                )?,
                build_timeout_secs: parse_opt_u64(&self.build_timeout_secs, "build timeout")?,
                cache: self.cache.is_some(),
                persistent_dirs,
            },
            health: HealthConfig {
                http_path: non_empty(&self.health_http_path),
                tcp_port: match self.health_tcp_port.trim() {
                    "" => None,
                    value => {
                        Some(value.parse::<u16>().map_err(|_| {
                            "health TCP port must be between 1 and 65535".to_string()
                        })?)
                    }
                },
                timeout_secs: parse_u64_or(&self.health_timeout_secs, "health timeout", 5)?,
                interval_secs: parse_u64_or(&self.health_interval_secs, "health interval", 2)?,
                retries: parse_u32_or(&self.health_retries, "health retries", 5)?,
                start_period_secs: parse_u64_or(
                    &self.health_start_period_secs,
                    "health start period",
                    0,
                )?,
            },
            resources: ResourceLimits {
                memory_high_mb: parse_opt_u64(&self.memory_high_mb, "memory high limit")?,
                memory_max_mb: parse_opt_u64(&self.memory_max_mb, "memory max limit")?,
                cpu_quota_percent: parse_opt_u32(&self.cpu_quota_percent, "CPU quota")?,
                cpu_weight: parse_opt_u32(&self.cpu_weight, "CPU weight")?,
                tasks_max: parse_opt_u32(&self.tasks_max, "task limit")?,
            },
            port,
            restart_policy: non_empty(&self.restart_policy).unwrap_or_else(|| "on-failure".into()),
            startup_timeout_secs: parse_u64_or(&self.startup_timeout_secs, "startup timeout", 30)?,
            shutdown_timeout_secs: parse_u64_or(
                &self.shutdown_timeout_secs,
                "shutdown timeout",
                15,
            )?,
            enabled: self.enabled.is_some(),
        };
        validate_application_input(&input).map_err(|e| e.to_string())?;
        Ok(input)
    }
}

#[derive(Debug, Deserialize)]
pub struct SetupForm {
    pub username: String,
    pub password: String,
    #[serde(default)]
    pub password_confirm: String,
}

#[derive(Debug, Deserialize)]
pub struct LoginForm {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Deserialize)]
pub struct CsrfForm {
    #[serde(default)]
    pub _csrf: String,
}

#[derive(Debug, Deserialize)]
pub struct PasswordForm {
    #[serde(default)]
    pub _csrf: String,
    pub current_password: String,
    pub new_password: String,
    #[serde(default)]
    pub confirm_password: String,
}

#[derive(Debug, Deserialize)]
pub struct EnvForm {
    #[serde(default)]
    pub _csrf: String,
    pub key: String,
    #[serde(default)]
    pub value: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub is_secret: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct DomainForm {
    #[serde(default)]
    pub _csrf: String,
    pub hostname: String,
    #[serde(default)]
    pub port: String,
    #[serde(default)]
    pub https: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct JsonDomainInput {
    pub hostname: String,
    pub port: Option<u16>,
    pub https: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct VolumeForm {
    #[serde(default)]
    pub _csrf: String,
    pub name: String,
    pub mount_path: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct JsonVolumeInput {
    pub name: String,
    pub mount_path: String,
}

#[derive(Debug, Deserialize)]
pub struct RollbackForm {
    #[serde(default)]
    pub _csrf: String,
    pub deployment_id: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct JsonEnvInput {
    pub key: String,
    pub value: String,
    pub is_secret: bool,
    pub scope: String,
}

#[derive(Debug, Deserialize)]
pub struct KeyForm {
    #[serde(default)]
    pub _csrf: String,
    pub key: String,
}

#[derive(Debug, Deserialize)]
pub struct JsonRollbackInput {
    pub deployment_id: String,
}

/// Convert an environment form into (key, value, is_secret, scope).
pub fn env_from_form(form: &EnvForm) -> Result<(String, String, bool, EnvScope)> {
    let scope = EnvScope::parse(form.scope.trim()).unwrap_or_default();
    Ok((
        form.key.trim().to_string(),
        form.value.clone(),
        form.is_secret.is_some(),
        scope,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_converts_valid_native_app() {
        let form = AppForm {
            name: "My App".into(),
            branch: "main".into(),
            build_strategy: "native".into(),
            runtime: "systemd".into(),
            start_command: "node server.js".into(),
            port: "3000".into(),
            memory_max_mb: "256".into(),
            enabled: Some("on".into()),
            ..Default::default()
        };
        let input = form.to_input().unwrap();
        assert_eq!(input.name, "My App");
        assert_eq!(input.port, Some(3000));
        assert_eq!(input.resources.memory_max_mb, Some(256));
        assert_eq!(input.build.base_dir, ".");
    }

    #[test]
    fn form_reports_invalid_numbers_and_limits() {
        let form = AppForm {
            name: "Bad".into(),
            start_command: "x".into(),
            port: "not-a-port".into(),
            ..Default::default()
        };
        assert!(form.to_input().is_err());

        let mut form = AppForm {
            name: "Bad".into(),
            start_command: "x".into(),
            memory_high_mb: "512".into(),
            memory_max_mb: "256".into(),
            ..Default::default()
        };
        let err = form.to_input().unwrap_err().to_string();
        assert!(err.contains("memory_high_mb"), "{err}");
        form.memory_high_mb.clear();
        assert!(form.to_input().is_ok());
    }

    #[test]
    fn roundtrip_form_from_application() {
        let form = AppForm {
            name: "Round".into(),
            repo_url: "https://github.com/example/app.git".into(),
            start_command: "node server.js".into(),
            build_args: "A=1\nB=2".into(),
            persistent_dirs: "uploads, cache".into(),
            enabled: Some("on".into()),
            ..Default::default()
        };
        let input = form.to_input().unwrap();
        assert_eq!(input.build.build_args, vec!["A=1", "B=2"]);
        assert_eq!(input.build.persistent_dirs, vec!["uploads", "cache"]);
        assert!(input.enabled);
    }
}

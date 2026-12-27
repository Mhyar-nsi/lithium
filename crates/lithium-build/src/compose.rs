//! Compose definition validation and CLI integration.
//!
//! The validator is intentionally strict: configuration keys that Lithium
//! does not support are reported as errors instead of being silently dropped.

use std::path::Path;
use std::time::Duration;

use lithium_core::model::RuntimeKind;
use lithium_core::{LithiumError, Result};
use serde_norway::Value;

use crate::logger::LogSink;
use crate::process::{run_capture, run_logged, CancelToken, RunOutcome};
use crate::strategy::find_compose_file;

/// Summary of a validated Compose file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposeSummary {
    pub services: Vec<String>,
    pub volumes: Vec<String>,
    pub networks: Vec<String>,
}

const TOP_LEVEL_KEYS: &[&str] = &["version", "name", "services", "volumes", "networks"];
const SERVICE_KEYS: &[&str] = &[
    "image",
    "build",
    "environment",
    "env_file",
    "ports",
    "expose",
    "volumes",
    "networks",
    "depends_on",
    "healthcheck",
    "restart",
    "deploy",
    "command",
    "entrypoint",
    "working_dir",
    "labels",
    "init",
    "read_only",
    "cap_drop",
    "cap_add",
];
const BUILD_KEYS: &[&str] = &["context", "dockerfile", "args", "target"];
const HEALTHCHECK_KEYS: &[&str] = &[
    "test",
    "interval",
    "timeout",
    "retries",
    "start_period",
    "disable",
];
const DEPLOY_KEYS: &[&str] = &["resources"];
const RESOURCE_KEYS: &[&str] = &["limits", "reservations"];
const LIMIT_KEYS: &[&str] = &["cpus", "memory", "pids"];

/// Validate a Compose YAML document. Returns a summary or a clear error that
/// names the unsupported key.
pub fn validate_compose(content: &str) -> Result<ComposeSummary> {
    if content.len() > 512 * 1024 {
        return Err(LithiumError::Invalid(
            "Compose file is larger than 512 KiB".into(),
        ));
    }
    let root: Value = serde_norway::from_str(content)
        .map_err(|e| LithiumError::Invalid(format!("invalid Compose YAML: {e}")))?;
    let map = root
        .as_mapping()
        .ok_or_else(|| LithiumError::Invalid("Compose file must be a YAML mapping".into()))?;

    for key in map.keys() {
        let key = yaml_key(key)?;
        if key.starts_with("x-") {
            continue;
        }
        if !TOP_LEVEL_KEYS.contains(&key.as_str()) {
            return Err(LithiumError::Invalid(format!(
                "unsupported top-level Compose key '{key}'"
            )));
        }
    }

    let volumes = optional_named_map(map, "volumes", "volume")?;
    let networks = optional_named_map(map, "networks", "network")?;

    let services_value = map
        .get(Value::from("services"))
        .ok_or_else(|| LithiumError::Invalid("Compose file has no 'services' section".into()))?;
    let services_map = services_value
        .as_mapping()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| {
            LithiumError::Invalid("Compose 'services' must be a non-empty mapping".into())
        })?;

    let mut service_names = Vec::new();
    for (name_value, service_value) in services_map {
        let name = yaml_key(name_value)?;
        validate_service_name(&name)?;
        let service = service_value
            .as_mapping()
            .ok_or_else(|| LithiumError::Invalid(format!("service '{name}' must be a mapping")))?;
        for key in service.keys() {
            let key = yaml_key(key)?;
            if !SERVICE_KEYS.contains(&key.as_str()) {
                return Err(LithiumError::Invalid(format!(
                    "service '{name}' uses unsupported key '{key}'"
                )));
            }
        }
        if !service.contains_key(Value::from("image"))
            && !service.contains_key(Value::from("build"))
        {
            return Err(LithiumError::Invalid(format!(
                "service '{name}' must define 'image' or 'build'"
            )));
        }
        if let Some(image) = service.get(Value::from("image")) {
            let image = image.as_str().ok_or_else(|| {
                LithiumError::Invalid(format!("service '{name}' image must be a string"))
            })?;
            if image.trim().is_empty() || image.len() > 512 {
                return Err(LithiumError::Invalid(format!(
                    "service '{name}' has an invalid image reference"
                )));
            }
        }
        if let Some(build) = service.get(Value::from("build")) {
            validate_build(name.as_str(), build)?;
        }
        if let Some(env) = service.get(Value::from("environment")) {
            validate_environment(name.as_str(), env)?;
        }
        if let Some(env_file) = service.get(Value::from("env_file")) {
            validate_string_or_list(name.as_str(), "env_file", env_file)?;
        }
        if let Some(ports) = service.get(Value::from("ports")) {
            validate_scalar_list(name.as_str(), "ports", ports)?;
        }
        if let Some(expose) = service.get(Value::from("expose")) {
            validate_scalar_list(name.as_str(), "expose", expose)?;
        }
        if let Some(vols) = service.get(Value::from("volumes")) {
            let list = vols.as_sequence().ok_or_else(|| {
                LithiumError::Invalid(format!("service '{name}' volumes must be a list"))
            })?;
            for item in list {
                let text = item.as_str().ok_or_else(|| {
                    LithiumError::Invalid(format!(
                        "service '{name}' volumes must use short string syntax"
                    ))
                })?;
                validate_volume_mount(name.as_str(), text, &volumes)?;
            }
        }
        if let Some(nets) = service.get(Value::from("networks")) {
            validate_networks(name.as_str(), nets, &networks)?;
        }
        if let Some(depends) = service.get(Value::from("depends_on")) {
            validate_depends(name.as_str(), depends)?;
        }
        if let Some(health) = service.get(Value::from("healthcheck")) {
            let hmap = health.as_mapping().ok_or_else(|| {
                LithiumError::Invalid(format!("service '{name}' healthcheck must be a mapping"))
            })?;
            for key in hmap.keys() {
                let key = yaml_key(key)?;
                if !HEALTHCHECK_KEYS.contains(&key.as_str()) {
                    return Err(LithiumError::Invalid(format!(
                        "service '{name}' healthcheck uses unsupported key '{key}'"
                    )));
                }
            }
        }
        if let Some(restart) = service.get(Value::from("restart")) {
            let restart = restart.as_str().unwrap_or_default();
            if !matches!(restart, "no" | "always" | "on-failure" | "unless-stopped") {
                return Err(LithiumError::Invalid(format!(
                    "service '{name}' has unsupported restart policy '{restart}'"
                )));
            }
        }
        if let Some(deploy) = service.get(Value::from("deploy")) {
            validate_deploy(name.as_str(), deploy)?;
        }
        for key in ["command", "entrypoint"] {
            if let Some(value) = service.get(Value::from(key)) {
                if !(value.is_string() || value.is_sequence()) {
                    return Err(LithiumError::Invalid(format!(
                        "service '{name}' {key} must be a string or list"
                    )));
                }
            }
        }
        if let Some(value) = service.get(Value::from("working_dir")) {
            if value.as_str().is_none() {
                return Err(LithiumError::Invalid(format!(
                    "service '{name}' working_dir must be a string"
                )));
            }
        }
        if let Some(value) = service.get(Value::from("labels")) {
            if !(value.is_mapping() || value.is_sequence()) {
                return Err(LithiumError::Invalid(format!(
                    "service '{name}' labels must be a mapping or list"
                )));
            }
        }
        service_names.push(name);
    }

    Ok(ComposeSummary {
        services: service_names,
        volumes,
        networks,
    })
}

fn yaml_key(value: &Value) -> Result<String> {
    value
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| LithiumError::Invalid("Compose keys must be strings".into()))
}

fn optional_named_map(root: &serde_norway::Mapping, key: &str, label: &str) -> Result<Vec<String>> {
    let Some(value) = root.get(Value::from(key)) else {
        return Ok(Vec::new());
    };
    let mapping = value
        .as_mapping()
        .ok_or_else(|| LithiumError::Invalid(format!("Compose '{key}' must be a mapping")))?;
    let mut names = Vec::new();
    for (name_value, config) in mapping {
        let name = yaml_key(name_value)?;
        if !config.is_mapping() && !config.is_null() {
            return Err(LithiumError::Invalid(format!(
                "{label} '{name}' definition must be a mapping"
            )));
        }
        names.push(name);
    }
    Ok(names)
}

fn validate_service_name(name: &str) -> Result<()> {
    let valid = (1..=63).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
        && name
            .as_bytes()
            .first()
            .map(|b| b.is_ascii_alphanumeric())
            .unwrap_or(false);
    if valid {
        Ok(())
    } else {
        Err(LithiumError::Invalid(format!(
            "invalid Compose service name '{name}'"
        )))
    }
}

fn validate_build(service: &str, build: &Value) -> Result<()> {
    match build {
        Value::String(context) => {
            if context.trim().is_empty() {
                return Err(LithiumError::Invalid(format!(
                    "service '{service}' build context must not be empty"
                )));
            }
            Ok(())
        }
        Value::Mapping(map) => {
            for key in map.keys() {
                let key = yaml_key(key)?;
                if !BUILD_KEYS.contains(&key.as_str()) {
                    return Err(LithiumError::Invalid(format!(
                        "service '{service}' build uses unsupported key '{key}'"
                    )));
                }
            }
            let context = map
                .get(Value::from("context"))
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    LithiumError::Invalid(format!(
                        "service '{service}' build requires a string 'context'"
                    ))
                })?;
            if context.contains("..") || context.starts_with('/') {
                return Err(LithiumError::Invalid(format!(
                    "service '{service}' build context must stay inside the project"
                )));
            }
            if let Some(args) = map.get(Value::from("args")) {
                if !(args.is_mapping() || args.is_sequence()) {
                    return Err(LithiumError::Invalid(format!(
                        "service '{service}' build args must be a mapping or list"
                    )));
                }
            }
            Ok(())
        }
        _ => Err(LithiumError::Invalid(format!(
            "service '{service}' build must be a string or mapping"
        ))),
    }
}

fn validate_environment(service: &str, env: &Value) -> Result<()> {
    match env {
        Value::Mapping(map) => {
            for (key, value) in map {
                let key = yaml_key(key)?;
                if key.is_empty() || key.len() > 128 {
                    return Err(LithiumError::Invalid(format!(
                        "service '{service}' has an invalid environment key"
                    )));
                }
                if !(value.is_string() || value.is_number() || value.is_bool() || value.is_null()) {
                    return Err(LithiumError::Invalid(format!(
                        "service '{service}' environment value for '{key}' must be a scalar"
                    )));
                }
            }
            Ok(())
        }
        Value::Sequence(list) => {
            for item in list {
                if item.as_str().is_none() {
                    return Err(LithiumError::Invalid(format!(
                        "service '{service}' environment entries must be strings"
                    )));
                }
            }
            Ok(())
        }
        _ => Err(LithiumError::Invalid(format!(
            "service '{service}' environment must be a mapping or list"
        ))),
    }
}

fn validate_string_or_list(service: &str, key: &str, value: &Value) -> Result<()> {
    if value.is_string() {
        return Ok(());
    }
    if let Some(list) = value.as_sequence() {
        if list.iter().all(Value::is_string) {
            return Ok(());
        }
    }
    Err(LithiumError::Invalid(format!(
        "service '{service}' {key} must be a string or a list of strings"
    )))
}

fn validate_scalar_list(service: &str, key: &str, value: &Value) -> Result<()> {
    let list = value.as_sequence().ok_or_else(|| {
        LithiumError::Invalid(format!("service '{service}' {key} must be a list"))
    })?;
    for item in list {
        if !(item.is_string() || item.is_number()) {
            return Err(LithiumError::Invalid(format!(
                "service '{service}' {key} entries must be strings or numbers"
            )));
        }
    }
    Ok(())
}

fn validate_volume_mount(service: &str, spec: &str, named_volumes: &[String]) -> Result<()> {
    let parts: Vec<&str> = spec.split(':').collect();
    if parts.len() < 2 || parts.len() > 3 {
        return Err(LithiumError::Invalid(format!(
            "service '{service}' volume '{spec}' must use 'source:target[:mode]' syntax"
        )));
    }
    let source = parts[0];
    let target = parts[1];
    if target.is_empty() || !target.starts_with('/') || target.contains("..") {
        return Err(LithiumError::Invalid(format!(
            "service '{service}' volume target '{target}' must be an absolute path"
        )));
    }
    if parts.len() == 3 && parts[2] != "ro" && parts[2] != "rw" {
        return Err(LithiumError::Invalid(format!(
            "service '{service}' volume mode '{}' is not supported",
            parts[2]
        )));
    }
    if source.is_empty() {
        return Err(LithiumError::Invalid(format!(
            "service '{service}' volume '{spec}' has an empty source"
        )));
    }
    let is_bind = source.starts_with('.') || source.starts_with('/') || source.starts_with('~');
    if is_bind {
        if source.split('/').any(|c| c == "..") || source.starts_with('~') {
            return Err(LithiumError::Invalid(format!(
                "service '{service}' bind mount '{source}' is not allowed"
            )));
        }
    } else if !named_volumes.iter().any(|v| v == source) {
        return Err(LithiumError::Invalid(format!(
            "service '{service}' uses undeclared named volume '{source}'"
        )));
    }
    Ok(())
}

fn validate_networks(service: &str, nets: &Value, declared: &[String]) -> Result<()> {
    let mut names = Vec::new();
    if let Some(list) = nets.as_sequence() {
        for item in list {
            names.push(yaml_key(item)?);
        }
    } else if let Some(map) = nets.as_mapping() {
        for key in map.keys() {
            names.push(yaml_key(key)?);
        }
    } else {
        return Err(LithiumError::Invalid(format!(
            "service '{service}' networks must be a list or mapping"
        )));
    }
    for name in names {
        if name != "default" && !declared.iter().any(|d| d == &name) {
            return Err(LithiumError::Invalid(format!(
                "service '{service}' uses undeclared network '{name}'"
            )));
        }
    }
    Ok(())
}

fn validate_depends(service: &str, depends: &Value) -> Result<()> {
    if let Some(list) = depends.as_sequence() {
        for item in list {
            yaml_key(item)?;
        }
        return Ok(());
    }
    if let Some(map) = depends.as_mapping() {
        for (key, value) in map {
            yaml_key(key)?;
            let condition = value
                .as_mapping()
                .and_then(|m| m.get(Value::from("condition")))
                .and_then(Value::as_str);
            if let Some(condition) = condition {
                if !matches!(
                    condition,
                    "service_started" | "service_healthy" | "service_completed_successfully"
                ) {
                    return Err(LithiumError::Invalid(format!(
                        "service '{service}' has unsupported depends_on condition '{condition}'"
                    )));
                }
            }
        }
        return Ok(());
    }
    Err(LithiumError::Invalid(format!(
        "service '{service}' depends_on must be a list or mapping"
    )))
}

fn validate_deploy(service: &str, deploy: &Value) -> Result<()> {
    let map = deploy.as_mapping().ok_or_else(|| {
        LithiumError::Invalid(format!("service '{service}' deploy must be a mapping"))
    })?;
    for key in map.keys() {
        let key = yaml_key(key)?;
        if !DEPLOY_KEYS.contains(&key.as_str()) {
            return Err(LithiumError::Invalid(format!(
                "service '{service}' deploy uses unsupported key '{key}'"
            )));
        }
    }
    let Some(resources) = map.get(Value::from("resources")) else {
        return Ok(());
    };
    let rmap = resources.as_mapping().ok_or_else(|| {
        LithiumError::Invalid(format!(
            "service '{service}' deploy.resources must be a mapping"
        ))
    })?;
    for key in rmap.keys() {
        let key = yaml_key(key)?;
        if !RESOURCE_KEYS.contains(&key.as_str()) {
            return Err(LithiumError::Invalid(format!(
                "service '{service}' deploy.resources uses unsupported key '{key}'"
            )));
        }
    }
    for section in ["limits", "reservations"] {
        if let Some(section_value) = rmap.get(Value::from(section)) {
            let smap = section_value.as_mapping().ok_or_else(|| {
                LithiumError::Invalid(format!(
                    "service '{service}' deploy.resources.{section} must be a mapping"
                ))
            })?;
            for key in smap.keys() {
                let key = yaml_key(key)?;
                if !LIMIT_KEYS.contains(&key.as_str()) {
                    return Err(LithiumError::Invalid(format!(
                        "service '{service}' deploy.resources.{section} uses unsupported key '{key}'"
                    )));
                }
            }
        }
    }
    Ok(())
}

fn runtime_program(runtime: RuntimeKind) -> Result<&'static str> {
    match runtime {
        RuntimeKind::Docker => Ok("docker"),
        RuntimeKind::Podman => Ok("podman"),
        RuntimeKind::Systemd => Err(LithiumError::Invalid(
            "Compose deployments require the podman or docker runtime".into(),
        )),
    }
}

fn compose_base_args(file: &Path, project: &str) -> Vec<String> {
    vec![
        "compose".into(),
        "-f".into(),
        file.display().to_string(),
        "-p".into(),
        project.into(),
    ]
}

/// Arguments for `compose up`. `--build` rebuilds local images so a
/// redeployment always runs the Dockerfile from the new release.
fn compose_up_args(file: &Path, project: &str) -> Vec<String> {
    let mut args = compose_base_args(file, project);
    args.push("up".into());
    args.push("-d".into());
    args.push("--build".into());
    args
}

/// Start a Compose project.
#[allow(clippy::too_many_arguments)]
pub fn compose_up(
    runtime: RuntimeKind,
    project_dir: &Path,
    file: &Path,
    project: &str,
    envs: &[(String, String)],
    timeout: Duration,
    cancel: &CancelToken,
    logs: &LogSink,
) -> Result<RunOutcome> {
    let program = runtime_program(runtime)?;
    let args = compose_up_args(file, project);
    run_logged(
        program,
        &args,
        Some(project_dir),
        envs,
        timeout,
        cancel,
        logs,
        "compose up",
    )
}

/// Stop and remove the containers of a Compose project. Named volumes are kept.
#[allow(clippy::too_many_arguments)]
pub fn compose_down(
    runtime: RuntimeKind,
    project_dir: &Path,
    file: &Path,
    project: &str,
    envs: &[(String, String)],
    timeout: Duration,
    cancel: &CancelToken,
    logs: &LogSink,
) -> Result<RunOutcome> {
    let program = runtime_program(runtime)?;
    let mut args = compose_base_args(file, project);
    args.push("down".into());
    run_logged(
        program,
        &args,
        Some(project_dir),
        envs,
        timeout,
        cancel,
        logs,
        "compose down",
    )
}

/// Restart all services of a Compose project.
#[allow(clippy::too_many_arguments)]
pub fn compose_restart(
    runtime: RuntimeKind,
    project_dir: &Path,
    file: &Path,
    project: &str,
    envs: &[(String, String)],
    timeout: Duration,
    cancel: &CancelToken,
    logs: &LogSink,
) -> Result<RunOutcome> {
    let program = runtime_program(runtime)?;
    let mut args = compose_base_args(file, project);
    args.push("restart".into());
    run_logged(
        program,
        &args,
        Some(project_dir),
        envs,
        timeout,
        cancel,
        logs,
        "compose restart",
    )
}

/// Query the aggregate state of a Compose project.
pub fn compose_status(
    runtime: RuntimeKind,
    project_dir: &Path,
    file: &Path,
    project: &str,
) -> Result<(String, usize, usize)> {
    let program = runtime_program(runtime)?;
    let mut args = compose_base_args(file, project);
    args.push("ps".into());
    args.push("--format".into());
    args.push("json".into());
    let output = run_capture(program, &args, Some(project_dir), Duration::from_secs(30))?;
    let mut states: Vec<String> = Vec::new();
    if let Ok(value) = serde_json::from_str::<Value>(&output) {
        collect_compose_states(&value, &mut states);
    } else {
        for line in output.lines() {
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                collect_compose_states(&value, &mut states);
            }
        }
    }
    let total = states.len();
    let running = states
        .iter()
        .filter(|s| s.eq_ignore_ascii_case("running"))
        .count();
    let aggregate = if total == 0 {
        "stopped".to_string()
    } else if running == total {
        "running".to_string()
    } else if running > 0 {
        "degraded".to_string()
    } else {
        "stopped".to_string()
    };
    Ok((aggregate, running, total))
}

fn collect_compose_states(value: &Value, out: &mut Vec<String>) {
    if let Some(array) = value.as_sequence() {
        for item in array {
            collect_compose_states(item, out);
        }
        return;
    }
    let state = value
        .get("State")
        .and_then(Value::as_str)
        .or_else(|| value.get("state").and_then(Value::as_str));
    if let Some(state) = state {
        if let Some(first) = state.split_whitespace().next() {
            out.push(first.to_string());
        }
    }
}

/// Read recent logs of a Compose project.
pub fn compose_logs(
    runtime: RuntimeKind,
    project_dir: &Path,
    file: &Path,
    project: &str,
    lines: u32,
) -> Result<String> {
    let program = runtime_program(runtime)?;
    let mut args = compose_base_args(file, project);
    args.push("logs".into());
    args.push("--no-color".into());
    args.push("--tail".into());
    args.push(lines.clamp(1, 2000).to_string());
    run_capture(program, &args, Some(project_dir), Duration::from_secs(30))
}

/// Find and validate the Compose file in a project directory.
pub fn load_compose_file(project_dir: &Path) -> Result<(std::path::PathBuf, ComposeSummary)> {
    let file = find_compose_file(project_dir).ok_or_else(|| {
        LithiumError::Invalid(
            "no Compose file found (compose.yaml, compose.yml, docker-compose.yml)".into(),
        )
    })?;
    let content = std::fs::read_to_string(&file).map_err(|source| LithiumError::Io {
        path: file.clone(),
        source,
    })?;
    let summary = validate_compose(&content)?;
    Ok((file, summary))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
services:
  web:
    build:
      context: .
      dockerfile: Dockerfile
    ports:
      - "8080:80"
    environment:
      NODE_ENV: production
    depends_on:
      - db
    deploy:
      resources:
        limits:
          cpus: "0.5"
          memory: 256M
    networks:
      - backend
  db:
    image: postgres:16-alpine
    volumes:
      - dbdata:/var/lib/postgresql/data
    healthcheck:
      test: ["CMD", "pg_isready"]
      interval: 10s
    restart: unless-stopped
volumes:
  dbdata: {}
networks:
  backend: {}
"#;

    #[test]
    fn accepts_supported_compose_subset() {
        let summary = validate_compose(VALID).unwrap();
        assert_eq!(summary.services, vec!["web", "db"]);
        assert_eq!(summary.volumes, vec!["dbdata"]);
        assert_eq!(summary.networks, vec!["backend"]);
    }

    #[test]
    fn rejects_unsupported_keys_explicitly() {
        let unsupported_service = "services:\n  web:\n    image: nginx\n    privileged: true\n";
        let err = validate_compose(unsupported_service)
            .unwrap_err()
            .to_string();
        assert!(err.contains("privileged"), "{err}");

        let unsupported_top =
            "secrets:\n  token:\n    file: ./token\nservices:\n  web:\n    image: nginx\n";
        let err = validate_compose(unsupported_top).unwrap_err().to_string();
        assert!(err.contains("secrets"), "{err}");
    }

    #[test]
    fn rejects_escape_paths_and_undeclared_volumes() {
        let bind_escape =
            "services:\n  web:\n    image: nginx\n    volumes:\n      - ../../etc:/etc\n";
        assert!(validate_compose(bind_escape).is_err());
        let undeclared =
            "services:\n  web:\n    image: nginx\n    volumes:\n      - missing:/data\n";
        assert!(validate_compose(undeclared).is_err());
    }

    #[test]
    fn requires_services_and_image_or_build() {
        assert!(validate_compose("services: {}\n").is_err());
        assert!(validate_compose("services:\n  web:\n    ports: []\n").is_err());
        assert!(validate_compose("not yaml: [").is_err());
    }

    #[test]
    fn compose_up_rebuilds_local_images() {
        let file = Path::new("/tmp/compose.yaml");
        let args = compose_up_args(file, "lithium-demo");
        assert!(args.contains(&"up".to_string()), "{args:?}");
        assert!(args.contains(&"-d".to_string()), "{args:?}");
        assert!(args.contains(&"--build".to_string()), "{args:?}");
        assert!(args.contains(&"lithium-demo".to_string()), "{args:?}");
    }

    #[test]
    fn integration_fixture_compose_files_are_valid() {
        let node = validate_compose(include_str!(
            "../../../tests/fixtures/integration/node-postgres-redis/compose.yaml"
        ))
        .unwrap();
        assert_eq!(node.services.len(), 4, "{:?}", node.services);
        let matrix = validate_compose(include_str!(
            "../../../tests/fixtures/integration/service-matrix/compose.yaml"
        ))
        .unwrap();
        assert_eq!(matrix.services.len(), 7, "{:?}", matrix.services);
        let host = validate_compose(include_str!(
            "../../../tests/fixtures/integration/host-services/compose.yaml"
        ))
        .unwrap();
        assert_eq!(host.services.len(), 2, "{:?}", host.services);
    }
}

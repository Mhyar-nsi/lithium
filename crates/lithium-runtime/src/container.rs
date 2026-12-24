//! Optional OCI runtime providers backed by the Podman or Docker CLI.
//!
//! Commands are executed with explicit argument arrays. No shell is involved.
//! Neither provider is required to install or start Lithium.

use std::process::{Command, Stdio};

use lithium_core::model::RuntimeKind;

use crate::types::{
    Result, RuntimeAvailability, RuntimeCapabilities, RuntimeConfig, RuntimeError, RuntimeMetrics,
    RuntimeProvider, RuntimeState, RuntimeStatus,
};

/// Shared implementation for CLI-driven OCI runtime providers.
struct CliRuntime {
    kind: RuntimeKind,
    binary: &'static str,
    label: &'static str,
}

impl CliRuntime {
    fn container_name(app_id: &str) -> String {
        format!("lithium-app-{app_id}")
    }

    fn run(&self, args: &[&str]) -> Result<std::process::Output> {
        Command::new(self.binary)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| RuntimeError::Unavailable(format!("cannot run {}: {e}", self.binary)))
    }

    fn run_checked(&self, args: &[&str]) -> Result<String> {
        let output = self.run(args)?;
        if !output.status.success() {
            return Err(RuntimeError::Command(format!(
                "{} {} failed: {}",
                self.binary,
                args.first().copied().unwrap_or(""),
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    fn version(&self) -> Option<String> {
        let output = self.run(&["--version"]).ok()?;
        if !output.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }

    fn detect(&self) -> RuntimeAvailability {
        let version = self.version();
        let available = version.is_some();
        let notes = vec![
            "OCI containers provide a stronger isolation boundary than native execution".into(),
            "the container engine socket is never exposed to applications".into(),
            "resource limits use the container runtime cgroup support".into(),
        ];
        RuntimeAvailability {
            kind: self.kind,
            name: self.label.to_string(),
            available,
            version: version.clone(),
            detail: match &version {
                Some(v) => v.to_string(),
                None => format!("{} CLI not found", self.label),
            },
            capabilities: RuntimeCapabilities {
                native_processes: false,
                oci_containers: true,
                resource_limits: available,
                cgroup_v2: true,
                persistent_volumes: true,
                logs: true,
                zero_downtime: false,
                notes,
            },
        }
    }

    fn prepare(&self, config: &RuntimeConfig) -> Result<()> {
        let Some(image) = config.image.as_deref().filter(|i| !i.is_empty()) else {
            return Err(RuntimeError::InvalidConfig(
                "container runtimes require an image".into(),
            ));
        };
        let name = Self::container_name(&config.app_id);
        // Replace an existing container of this application, if any.
        let _ = self.run(&["rm", "-f", &name]);

        let mut args: Vec<String> = vec![
            "run".into(),
            "-d".into(),
            "--name".into(),
            name.clone(),
            "--label".into(),
            "managed-by=lithium".into(),
            "--label".into(),
            format!("lithium.app={}", config.app_id),
            "--security-opt".into(),
            "no-new-privileges:true".into(),
            "--cap-drop".into(),
            "ALL".into(),
            "--restart".into(),
            if matches!(config.restart_policy.as_str(), "never") {
                "no".into()
            } else if config.restart_policy == "always" {
                "always".into()
            } else {
                "on-failure".into()
            },
        ];
        if let Some(memory_mb) = config.resources.memory_max_mb {
            args.push("--memory".into());
            args.push(format!("{memory_mb}m"));
            if let Some(high) = config.resources.memory_high_mb {
                args.push("--memory-reservation".into());
                args.push(format!("{high}m"));
            }
        }
        if let Some(quota) = config.resources.cpu_quota_percent {
            args.push("--cpus".into());
            args.push(format!("{:.2}", quota as f64 / 100.0));
        }
        if let Some(tasks) = config.resources.tasks_max {
            args.push("--pids-limit".into());
            args.push(tasks.to_string());
        }
        for volume in &config.volumes {
            args.push("-v".into());
            args.push(format!(
                "{}:{}",
                volume.host_path.display(),
                volume.mount_path
            ));
        }
        if config.env_file.exists() {
            args.push("--env-file".into());
            args.push(config.env_file.display().to_string());
        }
        if let Some(port) = config.port {
            args.push("-p".into());
            args.push(format!("127.0.0.1:{port}:{port}"));
            args.push("-e".into());
            args.push(format!("PORT={port}"));
        }
        args.push(image.to_string());
        if let Some(command) = config.command.as_deref().filter(|c| !c.trim().is_empty()) {
            if command.len() > 8192 || command.contains('\0') {
                return Err(RuntimeError::InvalidConfig(
                    "invalid container command".into(),
                ));
            }
            // The OCI runtime accepts a command as a single string and runs it
            // inside the container; argument injection into the host is not possible.
            args.push("/bin/sh".into());
            args.push("-c".into());
            args.push(command.to_string());
        }
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run_checked(&arg_refs)?;
        Ok(())
    }

    fn action(&self, verb: &str, app_id: &str) -> Result<()> {
        let name = Self::container_name(app_id);
        let mut args: Vec<String> = vec![verb.into()];
        if verb == "stop" {
            args.push("--time".into());
            args.push("10".into());
        }
        args.push(name);
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        self.run_checked(&arg_refs)?;
        Ok(())
    }

    fn status(&self, app_id: &str) -> Result<RuntimeStatus> {
        let name = Self::container_name(app_id);
        let output = self.run(&["inspect", &name])?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).to_lowercase();
            if stderr.contains("no such") || stderr.contains("not found") {
                return Ok(RuntimeStatus {
                    state: Some(RuntimeState::Stopped),
                    detail: Some("container does not exist".into()),
                    ..Default::default()
                });
            }
            return Err(RuntimeError::Command(format!(
                "inspect failed: {}",
                stderr.trim()
            )));
        }
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|e| RuntimeError::Other(format!("cannot parse inspect output: {e}")))?;
        let Some(first) = value.as_array().and_then(|a| a.first()) else {
            return Err(RuntimeError::Other("empty inspect output".into()));
        };
        let state = first
            .get("State")
            .cloned()
            .unwrap_or(serde_json::Value::Null);
        let running = state
            .get("Running")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let oom_killed = state
            .get("OOMKilled")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let pid = state
            .get("Pid")
            .and_then(serde_json::Value::as_u64)
            .and_then(|p| u32::try_from(p).ok())
            .filter(|p| *p > 0);
        let exit_code = state
            .get("ExitCode")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or(0);
        let runtime_state = if running {
            RuntimeState::Running
        } else if oom_killed || exit_code != 0 {
            RuntimeState::Failed
        } else {
            RuntimeState::Stopped
        };
        let mut status = RuntimeStatus {
            state: Some(runtime_state),
            detail: if oom_killed {
                Some("out of memory".into())
            } else {
                None
            },
            pid,
            oom_killed,
            ..Default::default()
        };
        if runtime_state == RuntimeState::Running {
            if let Ok(metrics) = self.metrics(app_id) {
                status.memory_bytes = metrics.memory_bytes;
                status.cpu_usage_usec = metrics.cpu_usage_usec;
            }
        }
        Ok(status)
    }

    fn metrics(&self, app_id: &str) -> Result<RuntimeMetrics> {
        let name = Self::container_name(app_id);
        // `stats --no-stream` samples once and exits; it is only invoked on
        // demand when a status or dashboard view asks for live metrics.
        let output = self.run(&["stats", "--no-stream", "--format", "{{.MemUsage}}", &name])?;
        if !output.status.success() {
            return Ok(RuntimeMetrics::default());
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let used = text.split('/').next().unwrap_or("").trim();
        Ok(RuntimeMetrics {
            memory_bytes: parse_size_bytes(used),
            cpu_usage_usec: None,
            pid: None,
        })
    }

    fn logs(&self, app_id: &str, lines: u32) -> Result<String> {
        let name = Self::container_name(app_id);
        let lines = lines.clamp(1, 2000).to_string();
        let output = self.run(&["logs", "--tail", &lines, &name])?;
        if !output.status.success() {
            return Err(RuntimeError::Command(format!(
                "cannot read container logs: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        if text.len() > 256 * 1024 {
            let start = text.len() - 256 * 1024;
            let start = text
                .char_indices()
                .find(|(i, _)| *i >= start)
                .map(|(i, _)| i)
                .unwrap_or(0);
            text = text[start..].to_string();
        }
        Ok(text)
    }
}

/// Parse container stats sizes such as `12.5MiB`, `1.2GB`, `512kB`.
pub fn parse_size_bytes(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let value: f64 = number.parse().ok()?;
    let multiplier: f64 = match unit.trim().to_ascii_lowercase().as_str() {
        "b" | "" => 1.0,
        "kb" | "k" | "kib" => 1024.0,
        "mb" | "m" | "mib" => 1024.0 * 1024.0,
        "gb" | "g" | "gib" => 1024.0 * 1024.0 * 1024.0,
        "tb" | "t" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((value * multiplier) as u64)
}

macro_rules! define_cli_provider {
    ($name:ident, $kind:expr, $binary:expr, $label:expr) => {
        pub struct $name {
            inner: CliRuntime,
        }

        impl $name {
            pub fn new() -> Self {
                Self {
                    inner: CliRuntime {
                        kind: $kind,
                        binary: $binary,
                        label: $label,
                    },
                }
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl RuntimeProvider for $name {
            fn kind(&self) -> RuntimeKind {
                self.inner.kind
            }

            fn name(&self) -> &'static str {
                self.inner.label
            }

            fn detect(&self) -> RuntimeAvailability {
                self.inner.detect()
            }

            fn capabilities(&self) -> RuntimeCapabilities {
                self.inner.detect().capabilities
            }

            fn prepare(&self, config: &RuntimeConfig) -> Result<()> {
                self.inner.prepare(config)
            }

            fn start(&self, config: &RuntimeConfig) -> Result<()> {
                self.inner.action("start", &config.app_id)
            }

            fn stop(&self, app_id: &str) -> Result<()> {
                self.inner.action("stop", app_id)
            }

            fn restart(&self, config: &RuntimeConfig) -> Result<()> {
                self.inner.action("restart", &config.app_id)
            }

            fn status(&self, app_id: &str) -> Result<RuntimeStatus> {
                self.inner.status(app_id)
            }

            fn remove(&self, app_id: &str) -> Result<()> {
                let name = CliRuntime::container_name(app_id);
                let _ = self.inner.run(&["rm", "-f", &name]);
                Ok(())
            }

            fn logs(&self, app_id: &str, lines: u32) -> Result<String> {
                self.inner.logs(app_id, lines)
            }
        }
    };
}

define_cli_provider!(PodmanProvider, RuntimeKind::Podman, "podman", "Podman");
define_cli_provider!(DockerProvider, RuntimeKind::Docker, "docker", "Docker");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_container_sizes() {
        assert_eq!(parse_size_bytes("12.5MiB"), Some(13_107_200));
        assert_eq!(parse_size_bytes("1GB"), Some(1_073_741_824));
        assert_eq!(parse_size_bytes("512kB"), Some(524_288));
        assert_eq!(parse_size_bytes("100B"), Some(100));
        assert_eq!(parse_size_bytes("garbage"), None);
    }

    #[test]
    fn container_name_is_prefixed() {
        assert_eq!(CliRuntime::container_name("demo"), "lithium-app-demo");
    }
}

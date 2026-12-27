use std::path::PathBuf;

use lithium_core::model::{ResourceLimits, RuntimeKind};
use serde::{Deserialize, Serialize};

/// Errors from runtime operations.
#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("runtime unavailable: {0}")]
    Unavailable(String),
    #[error("unsupported capability: {0}")]
    Unsupported(String),
    #[error("runtime command failed: {0}")]
    Command(String),
    #[error("invalid runtime configuration: {0}")]
    InvalidConfig(String),
    #[error("application is not deployed: {0}")]
    NotDeployed(String),
    #[error("privileged helper error: {0}")]
    Privileged(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("runtime error: {0}")]
    Other(String),
}

impl From<lithium_privd::PrivError> for RuntimeError {
    fn from(value: lithium_privd::PrivError) -> Self {
        Self::Privileged(value.to_string())
    }
}

impl From<RuntimeError> for lithium_core::LithiumError {
    fn from(value: RuntimeError) -> Self {
        lithium_core::LithiumError::Runtime(value.to_string())
    }
}

/// Result alias for runtime operations.
pub type Result<T> = std::result::Result<T, RuntimeError>;

/// Volume mapping for a runtime deployment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeVolume {
    /// Host directory. Created and owned by the application user.
    pub host_path: PathBuf,
    /// Mount path inside the application (absolute for containers, relative
    /// to the release directory for native applications).
    pub mount_path: String,
}

/// Complete runtime configuration for one application.
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub app_id: String,
    pub runtime: RuntimeKind,
    /// OCI image reference. Required for container runtimes.
    pub image: Option<String>,
    /// Start command for native systemd applications.
    pub command: Option<String>,
    /// Application port.
    pub port: Option<u16>,
    pub resources: ResourceLimits,
    /// Absolute path of the active release directory (native).
    pub release_dir: PathBuf,
    /// Path of the runtime environment file on the host.
    pub env_file: PathBuf,
    /// Persistent directories (native) or volumes (containers).
    pub volumes: Vec<RuntimeVolume>,
    pub restart_policy: String,
    pub startup_timeout_secs: u64,
    pub shutdown_timeout_secs: u64,
    /// Whether the application is enabled to run and start at boot.
    pub enabled: bool,
}

/// Normalized runtime state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeState {
    Running,
    Stopped,
    Failed,
    Unknown,
}

impl RuntimeState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::Stopped => "Stopped",
            Self::Failed => "Failed",
            Self::Unknown => "Unknown",
        }
    }
}

/// Runtime status and metrics of one application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RuntimeStatus {
    pub state: Option<RuntimeState>,
    pub detail: Option<String>,
    pub pid: Option<u32>,
    pub memory_bytes: Option<u64>,
    pub cpu_usage_usec: Option<u64>,
    pub oom_killed: bool,
}

impl RuntimeStatus {
    pub fn is_running(&self) -> bool {
        self.state == Some(RuntimeState::Running)
    }

    pub fn state_or_unknown(&self) -> RuntimeState {
        self.state.unwrap_or(RuntimeState::Unknown)
    }
}

/// Lightweight runtime metrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RuntimeMetrics {
    pub memory_bytes: Option<u64>,
    pub cpu_usage_usec: Option<u64>,
    pub pid: Option<u32>,
}

/// What a runtime provider can do. Limitations are explicit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeCapabilities {
    pub native_processes: bool,
    pub oci_containers: bool,
    pub resource_limits: bool,
    pub cgroup_v2: bool,
    pub persistent_volumes: bool,
    pub logs: bool,
    pub zero_downtime: bool,
    pub notes: Vec<String>,
}

/// Result of detecting a runtime on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeAvailability {
    pub kind: RuntimeKind,
    pub name: String,
    pub available: bool,
    pub version: Option<String>,
    pub detail: String,
    pub capabilities: RuntimeCapabilities,
}

/// Runtime provider abstraction.
pub trait RuntimeProvider: Send + Sync {
    /// Runtime kind handled by this provider.
    fn kind(&self) -> RuntimeKind;
    /// Human-readable provider name.
    fn name(&self) -> &'static str;
    /// Detect whether the runtime is usable on this host.
    fn detect(&self) -> RuntimeAvailability;
    /// Capabilities and limitations of this provider.
    fn capabilities(&self) -> RuntimeCapabilities;
    /// Install or create the runtime object for an application.
    fn prepare(&self, config: &RuntimeConfig) -> Result<()>;
    /// Start the application.
    fn start(&self, config: &RuntimeConfig) -> Result<()>;
    /// Stop the application gracefully.
    fn stop(&self, app_id: &str) -> Result<()>;
    /// Restart the application.
    fn restart(&self, config: &RuntimeConfig) -> Result<()>;
    /// Query status and resource usage.
    fn status(&self, app_id: &str) -> Result<RuntimeStatus>;
    /// Remove the runtime object. Persistent data is never deleted.
    fn remove(&self, app_id: &str) -> Result<()>;
    /// Read recent logs, bounded by `lines`.
    fn logs(&self, app_id: &str, lines: u32) -> Result<String>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_errors_map_to_core_errors() {
        let err = RuntimeError::Unavailable("podman missing".into());
        let core: lithium_core::LithiumError = err.into();
        assert!(core.to_string().contains("podman missing"));
    }

    #[test]
    fn status_helpers() {
        let status = RuntimeStatus {
            state: Some(RuntimeState::Running),
            ..Default::default()
        };
        assert!(status.is_running());
        assert_eq!(
            RuntimeStatus::default().state_or_unknown(),
            RuntimeState::Unknown
        );
    }
}

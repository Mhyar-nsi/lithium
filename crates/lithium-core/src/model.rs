use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Build strategy chosen for an application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BuildStrategy {
    /// Prebuilt binary or user-defined build and start commands, supervised by systemd.
    #[default]
    Native,
    /// Static site built once and served directly by the reverse proxy.
    Static,
    /// Automatic build through Railpack, producing an OCI image.
    Railpack,
    /// Build from a Dockerfile with an OCI builder.
    Dockerfile,
    /// Multi-service deployment from a Compose file.
    Compose,
}

impl BuildStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Static => "static",
            Self::Railpack => "railpack",
            Self::Dockerfile => "dockerfile",
            Self::Compose => "compose",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "native" => Some(Self::Native),
            "static" => Some(Self::Static),
            "railpack" => Some(Self::Railpack),
            "dockerfile" => Some(Self::Dockerfile),
            "compose" => Some(Self::Compose),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Native => "Native",
            Self::Static => "Static",
            Self::Railpack => "Railpack",
            Self::Dockerfile => "Dockerfile",
            Self::Compose => "Compose",
        }
    }
}

/// Runtime provider used to supervise a deployed application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeKind {
    #[default]
    Systemd,
    Podman,
    Docker,
}

impl RuntimeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::Podman => "podman",
            Self::Docker => "docker",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "systemd" => Some(Self::Systemd),
            "podman" => Some(Self::Podman),
            "docker" => Some(Self::Docker),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Systemd => "systemd",
            Self::Podman => "Podman",
            Self::Docker => "Docker",
        }
    }
}

/// Build configuration of an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildConfig {
    /// Shell-free command line executed through `/bin/sh -c` in the build sandbox.
    pub build_command: Option<String>,
    /// Start command for native applications.
    pub start_command: Option<String>,
    /// Subdirectory of the repository used as the build root.
    pub base_dir: String,
    /// Output directory of a static build, relative to the base directory.
    pub output_dir: Option<String>,
    /// Dockerfile path relative to the repository root.
    pub dockerfile: Option<String>,
    /// Build context, relative to the repository root.
    pub build_context: Option<String>,
    /// Target build stage for multi-stage Dockerfiles.
    pub target_stage: Option<String>,
    /// Build arguments (`KEY=VALUE`).
    pub build_args: Vec<String>,
    /// Optional per-application build memory limit in MiB.
    pub build_memory_mb: Option<u64>,
    /// Optional per-application build CPU quota as a percentage of one core.
    pub build_cpu_quota_percent: Option<u32>,
    /// Optional per-application build timeout in seconds.
    pub build_timeout_secs: Option<u64>,
    /// Keep dependency caches between builds.
    pub cache: bool,
    /// Persistent directories, relative to the application data directory,
    /// that are linked into each release before start.
    pub persistent_dirs: Vec<String>,
}

impl Default for BuildConfig {
    fn default() -> Self {
        Self {
            build_command: None,
            start_command: None,
            base_dir: ".".to_string(),
            output_dir: None,
            dockerfile: None,
            build_context: None,
            target_stage: None,
            build_args: Vec::new(),
            build_memory_mb: None,
            build_cpu_quota_percent: None,
            build_timeout_secs: None,
            cache: false,
            persistent_dirs: Vec::new(),
        }
    }
}

/// HTTP and command health check configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HealthConfig {
    pub http_path: Option<String>,
    pub tcp_port: Option<u16>,
    pub timeout_secs: u64,
    pub interval_secs: u64,
    pub retries: u32,
    pub start_period_secs: u64,
}

impl Default for HealthConfig {
    fn default() -> Self {
        Self {
            http_path: None,
            tcp_port: None,
            timeout_secs: 5,
            interval_secs: 2,
            retries: 5,
            start_period_secs: 0,
        }
    }
}

impl HealthConfig {
    /// True when at least one health probe is configured.
    pub fn is_enabled(&self) -> bool {
        self.http_path.is_some() || self.tcp_port.is_some()
    }
}

/// Operating-system level resource limits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ResourceLimits {
    /// Memory soft limit in MiB (`MemoryHigh`).
    pub memory_high_mb: Option<u64>,
    /// Memory hard limit in MiB (`MemoryMax`).
    pub memory_max_mb: Option<u64>,
    /// CPU quota as a percentage of one core; 100 means one full core.
    pub cpu_quota_percent: Option<u32>,
    /// Relative CPU weight (1..10000).
    pub cpu_weight: Option<u32>,
    /// Maximum number of tasks (`TasksMax`).
    pub tasks_max: Option<u32>,
}

impl ResourceLimits {
    /// Validate limit ranges and the relation between soft and hard memory limits.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(high) = self.memory_high_mb {
            if high < 16 {
                return Err("memory_high_mb must be at least 16".into());
            }
        }
        if let Some(max) = self.memory_max_mb {
            if max < 16 {
                return Err("memory_max_mb must be at least 16".into());
            }
        }
        if let (Some(high), Some(max)) = (self.memory_high_mb, self.memory_max_mb) {
            if high > max {
                return Err("memory_high_mb must not exceed memory_max_mb".into());
            }
        }
        if let Some(quota) = self.cpu_quota_percent {
            if quota == 0 || quota > 6400 {
                return Err("cpu_quota_percent must be between 1 and 6400".into());
            }
        }
        if let Some(weight) = self.cpu_weight {
            if !(1..=10000).contains(&weight) {
                return Err("cpu_weight must be between 1 and 10000".into());
            }
        }
        if let Some(tasks) = self.tasks_max {
            if tasks == 0 || tasks > 65536 {
                return Err("tasks_max must be between 1 and 65536".into());
            }
        }
        Ok(())
    }
}

/// Deployment trigger source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    #[default]
    Manual,
    Webhook,
    Rollback,
    Cli,
}

impl Trigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Webhook => "webhook",
            Self::Rollback => "rollback",
            Self::Cli => "cli",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "webhook" => Self::Webhook,
            "rollback" => Self::Rollback,
            "cli" => Self::Cli,
            _ => Self::Manual,
        }
    }
}

/// A managed application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Application {
    pub id: String,
    pub name: String,
    pub description: String,
    pub repo_url: Option<String>,
    pub branch: String,
    pub commit_sha: Option<String>,
    pub build_strategy: BuildStrategy,
    pub runtime: RuntimeKind,
    pub build: BuildConfig,
    pub health: HealthConfig,
    pub resources: ResourceLimits,
    /// HTTP port exposed by the application process.
    pub port: Option<u16>,
    /// Restart policy: `on-failure`, `always` or `never`.
    pub restart_policy: String,
    /// Seconds to wait for the process to start.
    pub startup_timeout_secs: u64,
    /// Seconds to wait for a graceful shutdown.
    pub shutdown_timeout_secs: u64,
    /// Whether the application is expected to run.
    pub enabled: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_deployed_at: Option<DateTime<Utc>>,
}

/// Input used to create or update an application.
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ApplicationInput {
    pub name: String,
    pub description: String,
    pub repo_url: Option<String>,
    pub branch: String,
    pub commit_sha: Option<String>,
    pub build_strategy: BuildStrategy,
    pub runtime: RuntimeKind,
    pub build: BuildConfig,
    pub health: HealthConfig,
    pub resources: ResourceLimits,
    pub port: Option<u16>,
    pub restart_policy: String,
    pub startup_timeout_secs: u64,
    pub shutdown_timeout_secs: u64,
    pub enabled: bool,
}

impl Default for ApplicationInput {
    fn default() -> Self {
        Self {
            name: String::new(),
            description: String::new(),
            repo_url: None,
            branch: "main".to_string(),
            commit_sha: None,
            build_strategy: BuildStrategy::Native,
            runtime: RuntimeKind::Systemd,
            build: BuildConfig::default(),
            health: HealthConfig::default(),
            resources: ResourceLimits::default(),
            port: None,
            restart_policy: "on-failure".to_string(),
            startup_timeout_secs: 30,
            shutdown_timeout_secs: 15,
            enabled: true,
        }
    }
}

/// Deployment state. Persisted as a short string.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeploymentState {
    Queued,
    Preparing,
    Cloning,
    Detecting,
    Building,
    Deploying,
    Starting,
    HealthChecking,
    Successful,
    Failed,
    Cancelled,
    RollingBack,
}

impl DeploymentState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Preparing => "preparing",
            Self::Cloning => "cloning",
            Self::Detecting => "detecting",
            Self::Building => "building",
            Self::Deploying => "deploying",
            Self::Starting => "starting",
            Self::HealthChecking => "health_checking",
            Self::Successful => "successful",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::RollingBack => "rolling_back",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "queued" => Some(Self::Queued),
            "preparing" => Some(Self::Preparing),
            "cloning" => Some(Self::Cloning),
            "detecting" => Some(Self::Detecting),
            "building" => Some(Self::Building),
            "deploying" => Some(Self::Deploying),
            "starting" => Some(Self::Starting),
            "health_checking" => Some(Self::HealthChecking),
            "successful" => Some(Self::Successful),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "rolling_back" => Some(Self::RollingBack),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Preparing => "Preparing",
            Self::Cloning => "Cloning",
            Self::Detecting => "Detecting",
            Self::Building => "Building",
            Self::Deploying => "Deploying",
            Self::Starting => "Starting",
            Self::HealthChecking => "Health check",
            Self::Successful => "Successful",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
            Self::RollingBack => "Rolling back",
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Successful | Self::Failed | Self::Cancelled)
    }

    pub fn is_active(self) -> bool {
        !self.is_terminal()
    }
}

/// A deployment record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deployment {
    pub id: String,
    pub app_id: String,
    pub commit_sha: Option<String>,
    pub previous_deployment_id: Option<String>,
    pub state: DeploymentState,
    pub trigger: Trigger,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub error: Option<String>,
    pub release_dir: Option<String>,
    pub image: Option<String>,
    pub build_metadata: serde_json::Value,
}

/// A domain routed to an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Domain {
    pub id: String,
    pub app_id: String,
    pub hostname: String,
    /// Backend port. Defaults to the application port.
    pub port: u16,
    pub https: bool,
    pub created_at: DateTime<Utc>,
}

/// Environment variable scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum EnvScope {
    #[default]
    Both,
    Build,
    Runtime,
}

impl EnvScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Both => "both",
            Self::Build => "build",
            Self::Runtime => "runtime",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "both" => Some(Self::Both),
            "build" => Some(Self::Build),
            "runtime" => Some(Self::Runtime),
            _ => None,
        }
    }

    pub fn in_build(self) -> bool {
        matches!(self, Self::Both | Self::Build)
    }

    pub fn in_runtime(self) -> bool {
        matches!(self, Self::Both | Self::Runtime)
    }
}

/// A stored environment variable. `value` holds the real value internally;
/// handlers must never render it for secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVar {
    pub id: String,
    pub app_id: String,
    pub key: String,
    pub value: String,
    pub is_secret: bool,
    pub scope: EnvScope,
}

impl EnvVar {
    /// Value shown to clients: masked for secrets.
    pub fn display_value(&self) -> String {
        if self.is_secret {
            "••••••••".to_string()
        } else {
            self.value.clone()
        }
    }
}

/// Persistent storage directory of an application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Volume {
    pub id: String,
    pub app_id: String,
    /// Name inside the application data directory, relative and validated.
    pub name: String,
    /// Mount path inside the application (absolute for containers, relative
    /// to the release directory for native applications).
    pub mount_path: String,
    pub created_at: DateTime<Utc>,
}

/// Configured administrator account (without password hash).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    pub created_at: DateTime<Utc>,
    pub password_changed_at: DateTime<Utc>,
}

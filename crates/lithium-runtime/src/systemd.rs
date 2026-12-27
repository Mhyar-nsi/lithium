//! Native systemd runtime provider.
//!
//! Each application gets a dedicated unprivileged user, an immutable release
//! directory and its own hardened systemd service with resource controls.

use std::path::PathBuf;

use lithium_core::model::RuntimeKind;
use lithium_core::paths::{app_user, unit_name};
use lithium_core::resource::cgroup_version;
use lithium_core::resource::{clamp_cpu_weight, systemd_cpu_quota, systemd_memory, HostSnapshot};
use lithium_privd::{SharedOps, UnitAction};

use crate::types::{
    Result, RuntimeAvailability, RuntimeCapabilities, RuntimeConfig, RuntimeError, RuntimeMetrics,
    RuntimeProvider, RuntimeState, RuntimeStatus,
};

/// Input used to render a systemd unit file.
#[derive(Debug, Clone)]
pub struct UnitSpec<'a> {
    pub app_id: &'a str,
    pub command: &'a str,
    pub release_dir: &'a std::path::Path,
    pub env_file: &'a std::path::Path,
    pub port: Option<u16>,
    pub resources: &'a lithium_core::model::ResourceLimits,
    pub restart_policy: &'a str,
    pub startup_timeout_secs: u64,
    pub shutdown_timeout_secs: u64,
    pub writable_paths: &'a [PathBuf],
    pub readable_paths: &'a [PathBuf],
    /// Whether the host has cgroup v2 with the controllers needed for limits.
    pub cgroups_v2: bool,
}

/// Render a hardened systemd service unit for a native application.
pub fn render_unit(spec: &UnitSpec<'_>) -> String {
    let user = app_user(spec.app_id);
    let unit = unit_name(spec.app_id);
    let mut out = String::new();
    out.push_str("# Managed by Lithium. Changes are overwritten.\n");
    out.push_str("[Unit]\n");
    out.push_str(&format!("Description={unit}\n"));
    out.push_str("After=network-online.target\n");
    out.push_str("Wants=network-online.target\n");
    out.push_str("StartLimitIntervalSec=300\n");
    out.push_str("StartLimitBurst=5\n\n");

    out.push_str("[Service]\n");
    out.push_str("Type=simple\n");
    out.push_str(&format!("User={user}\n"));
    out.push_str(&format!("Group={user}\n"));
    // Each application can traverse only its own release and data directories.
    // It deliberately has no supplementary group that could read the
    // control-plane database, helper socket or other applications' files.
    out.push_str(&format!(
        "WorkingDirectory={}\n",
        unit_path(spec.release_dir)
    ));
    out.push_str(&format!("EnvironmentFile=-{}\n", unit_path(spec.env_file)));
    if let Some(port) = spec.port {
        out.push_str(&format!("Environment=PORT={port}\n"));
    }
    out.push_str(&format!(
        "ExecStart=/bin/sh -c {}\n",
        shell_quote(spec.command)
    ));
    out.push_str(&format!(
        "Restart={}\n",
        systemd_restart(spec.restart_policy)
    ));
    out.push_str("RestartSec=2\n");
    out.push_str(&format!("TimeoutStartSec={}\n", spec.startup_timeout_secs));
    out.push_str(&format!("TimeoutStopSec={}\n", spec.shutdown_timeout_secs));
    out.push_str("KillSignal=SIGTERM\n");
    out.push_str("KillMode=mixed\n");
    out.push_str("SendSIGKILL=yes\n");

    // Resource controls. MemoryMax etc. are only emitted when configured;
    // systemd rejects unit files with invalid values.
    let resources = spec.resources;
    if let Some(high) = resources.memory_high_mb {
        out.push_str(&format!("MemoryHigh={}\n", systemd_memory(high)));
    }
    if let Some(max) = resources.memory_max_mb {
        out.push_str(&format!("MemoryMax={}\n", systemd_memory(max)));
        if spec.cgroups_v2 {
            out.push_str("MemorySwapMax=0\n");
        }
    }
    if let Some(quota) = resources.cpu_quota_percent {
        out.push_str(&format!("CPUQuota={}\n", systemd_cpu_quota(quota)));
    }
    if let Some(weight) = resources.cpu_weight {
        out.push_str(&format!("CPUWeight={}\n", clamp_cpu_weight(weight)));
    }
    if let Some(tasks) = resources.tasks_max {
        out.push_str(&format!("TasksMax={tasks}\n"));
    }
    if spec.cgroups_v2 {
        out.push_str("IOWeight=100\n");
    }

    // Security hardening. These settings are compatible with ordinary
    // unprivileged application processes.
    out.push_str("NoNewPrivileges=true\n");
    out.push_str("ProtectSystem=strict\n");
    out.push_str("ProtectHome=true\n");
    out.push_str("PrivateTmp=true\n");
    out.push_str("PrivateDevices=false\n");
    out.push_str("RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX\n");
    out.push_str("CapabilityBoundingSet=\n");
    out.push_str("AmbientCapabilities=\n");
    out.push_str("RestrictSUIDSGID=true\n");
    out.push_str("LockPersonality=true\n");
    out.push_str("ProtectKernelTunables=true\n");
    out.push_str("ProtectKernelModules=true\n");
    out.push_str("ProtectControlGroups=true\n");
    out.push_str("RestrictRealtime=true\n");
    out.push_str("UMask=0077\n");
    let mut writable: Vec<String> = Vec::new();
    for path in std::iter::once(spec.release_dir)
        .chain(spec.writable_paths.iter().map(std::path::PathBuf::as_path))
    {
        let rendered = unit_path(path);
        if !writable.contains(&rendered) {
            writable.push(rendered);
        }
    }
    writable.push("/dev/null".to_string());
    out.push_str(&format!("ReadWritePaths={}\n", writable.join(" ")));
    for path in spec.readable_paths {
        out.push_str(&format!("ReadOnlyPaths={}\n", unit_path(path)));
    }

    out.push_str("\n[Install]\n");
    out.push_str("WantedBy=multi-user.target\n");
    out
}

/// Render a path for a unit file using Unix separators. On Unix this is the
/// path unchanged; on other platforms it keeps unit tests meaningful.
fn unit_path(path: &std::path::Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn systemd_restart(policy: &str) -> &'static str {
    match policy {
        "always" => "always",
        "never" => "no",
        "on-failure" | "" => "on-failure",
        _ => "on-failure",
    }
}

/// Quote a command for `/bin/sh -c` inside a systemd unit.
///
/// The command is passed as one argument to `/bin/sh -c`. The value is wrapped
/// in double quotes and escaped for systemd's command-line parser. `%` is
/// doubled so systemd does not expand it as a specifier.
fn shell_quote(command: &str) -> String {
    let mut escaped = String::with_capacity(command.len() + 2);
    escaped.push('"');
    for ch in command.chars() {
        match ch {
            '%' => escaped.push_str("%%"),
            '"' => escaped.push_str("\\\""),
            '\\' => escaped.push_str("\\\\"),
            '$' => escaped.push_str("$$"),
            '\n' => escaped.push(' '),
            '\r' => {}
            c if c.is_control() => {}
            c => escaped.push(c),
        }
    }
    escaped.push('"');
    escaped
}

/// Native systemd runtime provider.
pub struct SystemdProvider {
    ops: SharedOps,
}

impl SystemdProvider {
    pub fn new(ops: SharedOps) -> Self {
        Self { ops }
    }

    fn build_unit(&self, config: &RuntimeConfig) -> Result<String> {
        let Some(command) = config.command.as_deref().filter(|c| !c.trim().is_empty()) else {
            return Err(RuntimeError::InvalidConfig(
                "native applications require a start command".into(),
            ));
        };
        if command.contains('\0') {
            return Err(RuntimeError::InvalidConfig(
                "start command contains invalid characters".into(),
            ));
        }
        let mut writable = vec![config.release_dir.clone()];
        for volume in &config.volumes {
            writable.push(volume.host_path.clone());
        }
        let spec = UnitSpec {
            app_id: &config.app_id,
            command,
            release_dir: &config.release_dir,
            env_file: &config.env_file,
            port: config.port,
            resources: &config.resources,
            restart_policy: &config.restart_policy,
            startup_timeout_secs: config.startup_timeout_secs,
            shutdown_timeout_secs: config.shutdown_timeout_secs,
            writable_paths: &writable,
            readable_paths: &[],
            cgroups_v2: config_has_cgroup_v2(),
        };
        Ok(render_unit(&spec))
    }
}

fn config_has_cgroup_v2() -> bool {
    matches!(cgroup_version(), lithium_core::resource::CgroupVersion::V2)
}

/// Whether the host can enforce resource limits for native units.
pub fn host_supports_limits() -> (bool, Option<String>) {
    let snap: HostSnapshot = lithium_core::resource::host_snapshot();
    match snap.cgroup {
        Some(lithium_core::resource::CgroupVersion::V2) => (true, None),
        Some(lithium_core::resource::CgroupVersion::V1) => (
            true,
            Some(
                "cgroup v1 detected; memory and CPU limits rely on systemd compatibility support"
                    .into(),
            ),
        ),
        _ => (
            false,
            Some("no cgroup hierarchy detected; resource limits cannot be enforced".into()),
        ),
    }
}

fn map_status(status: lithium_privd::UnitStatus) -> RuntimeStatus {
    let state = match status.active_state.as_str() {
        "active" => RuntimeState::Running,
        "inactive" | "deactivating" => RuntimeState::Stopped,
        "failed" => RuntimeState::Failed,
        _ => RuntimeState::Unknown,
    };
    RuntimeStatus {
        state: Some(state),
        detail: status.result.clone(),
        pid: status.main_pid,
        memory_bytes: status.memory_bytes,
        cpu_usage_usec: status.cpu_usage_usec,
        oom_killed: status.out_of_memory(),
    }
}

impl RuntimeProvider for SystemdProvider {
    fn kind(&self) -> RuntimeKind {
        RuntimeKind::Systemd
    }

    fn name(&self) -> &'static str {
        "systemd"
    }

    fn detect(&self) -> RuntimeAvailability {
        let has_systemd = std::path::Path::new("/run/systemd/system").exists();
        let simulated = self.ops.is_mock();
        let (limits, limit_note) = host_supports_limits();
        let ping = self.ops.ping();
        let (available, detail, version) = match (has_systemd || simulated, ping) {
            (true, Ok(msg)) if simulated => (
                true,
                format!("systemd provider backed by the in-memory test helper ({msg})"),
                None,
            ),
            (true, Ok(msg)) => (
                true,
                format!("systemd is running; privileged helper: {msg}"),
                None,
            ),
            (true, Err(e)) => (
                false,
                format!("systemd is present but the privileged helper is unavailable: {e}"),
                None,
            ),
            (false, _) => (
                false,
                "systemd is not running on this host (or this is not a Linux host)".into(),
                None,
            ),
        };
        let mut notes = Vec::new();
        if let Some(note) = limit_note {
            notes.push(note);
        }
        notes.push(
            "native execution isolates processes, files and resources, but is not a container security boundary"
                .into(),
        );
        RuntimeAvailability {
            kind: RuntimeKind::Systemd,
            name: self.name().to_string(),
            available,
            version,
            detail,
            capabilities: RuntimeCapabilities {
                native_processes: true,
                oci_containers: false,
                resource_limits: limits,
                cgroup_v2: config_has_cgroup_v2(),
                persistent_volumes: true,
                logs: true,
                zero_downtime: false,
                notes,
            },
        }
    }

    fn capabilities(&self) -> RuntimeCapabilities {
        self.detect().capabilities
    }

    fn prepare(&self, config: &RuntimeConfig) -> Result<()> {
        let unit = self.build_unit(config)?;
        if !config.env_file.as_os_str().is_empty() {
            // The environment file is written by the deployment engine through
            // `write_env_file`; when it does not exist yet, skip it.
        }
        self.ops.prepare_app(&config.app_id)?;
        if config.env_file.exists() {
            let content = std::fs::read_to_string(&config.env_file).map_err(|e| {
                RuntimeError::Other(format!(
                    "cannot read environment file {}: {e}",
                    config.env_file.display()
                ))
            })?;
            self.ops.write_app_env(&config.app_id, &content)?;
        }
        self.ops.install_unit(&config.app_id, &unit)?;
        self.ops.daemon_reload()?;
        // Enable applications so they start after a host reboot. Disabled
        // applications are installed but kept from autostarting until enabled.
        self.ops.unit_action(
            &config.app_id,
            if config.enabled {
                UnitAction::Enable
            } else {
                UnitAction::Disable
            },
        )?;
        Ok(())
    }

    fn start(&self, config: &RuntimeConfig) -> Result<()> {
        self.ops.unit_action(&config.app_id, UnitAction::Start)?;
        Ok(())
    }

    fn stop(&self, app_id: &str) -> Result<()> {
        self.ops.unit_action(app_id, UnitAction::Stop)?;
        Ok(())
    }

    fn restart(&self, config: &RuntimeConfig) -> Result<()> {
        self.ops.unit_action(&config.app_id, UnitAction::Restart)?;
        Ok(())
    }

    fn status(&self, app_id: &str) -> Result<RuntimeStatus> {
        Ok(map_status(self.ops.unit_status(app_id)?))
    }

    fn remove(&self, app_id: &str) -> Result<()> {
        let _ = self.ops.unit_action(app_id, UnitAction::Stop);
        let _ = self.ops.unit_action(app_id, UnitAction::Disable);
        self.ops.remove_unit(app_id)?;
        let _ = self.ops.daemon_reload();
        Ok(())
    }

    fn logs(&self, app_id: &str, lines: u32) -> Result<String> {
        let unit = unit_name(app_id);
        let lines = lines.clamp(1, 2000).to_string();
        let program = if std::path::Path::new("/usr/bin/journalctl").exists() {
            "/usr/bin/journalctl"
        } else {
            "/bin/journalctl"
        };
        let output = std::process::Command::new(program)
            .args([
                "-u",
                &unit,
                "-n",
                &lines,
                "--no-pager",
                "-o",
                "short-iso",
                "--output-fields=MESSAGE",
            ])
            .output()
            .map_err(|e| RuntimeError::Command(format!("cannot run journalctl: {e}")))?;
        if !output.status.success() {
            return Err(RuntimeError::Command(format!(
                "journalctl failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}

/// Build runtime metrics from a status value.
pub fn metrics_from_status(status: &RuntimeStatus) -> RuntimeMetrics {
    RuntimeMetrics {
        memory_bytes: status.memory_bytes,
        cpu_usage_usec: status.cpu_usage_usec,
        pid: status.pid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_core::model::ResourceLimits;
    use lithium_privd::MockOps;
    use std::sync::Arc;

    fn spec<'a>(resources: &'a ResourceLimits, writable: &'a [PathBuf]) -> UnitSpec<'a> {
        UnitSpec {
            app_id: "demo",
            command: "node server.js",
            release_dir: std::path::Path::new("/var/lib/lithium/apps/demo/releases/abc"),
            env_file: std::path::Path::new("/etc/lithium/apps/demo.env"),
            port: Some(3000),
            resources,
            restart_policy: "on-failure",
            startup_timeout_secs: 30,
            shutdown_timeout_secs: 15,
            writable_paths: writable,
            readable_paths: &[],
            cgroups_v2: true,
        }
    }

    #[test]
    fn unit_contains_hardening_and_limits() {
        let resources = ResourceLimits {
            memory_high_mb: Some(256),
            memory_max_mb: Some(512),
            cpu_quota_percent: Some(150),
            cpu_weight: Some(200),
            tasks_max: Some(128),
        };
        let writable = vec![PathBuf::from("/var/lib/lithium/apps/demo/data/uploads")];
        let unit = render_unit(&spec(&resources, &writable));
        assert!(unit.contains("Description=lithium-app-demo.service"));
        assert!(unit.contains("User=lithium-demo"));
        assert!(!unit.contains("SupplementaryGroups="));
        assert!(unit.contains("WorkingDirectory=/var/lib/lithium/apps/demo/releases/abc"));
        assert!(unit.contains("ExecStart=/bin/sh -c \"node server.js\""));
        assert!(unit.contains("MemoryHigh=256M"));
        assert!(unit.contains("MemoryMax=512M"));
        assert!(unit.contains("CPUQuota=150%"));
        assert!(unit.contains("CPUWeight=200"));
        assert!(unit.contains("TasksMax=128"));
        assert!(unit.contains("NoNewPrivileges=true"));
        assert!(unit.contains("ProtectSystem=strict"));
        assert!(unit.contains("ProtectHome=true"));
        assert!(unit.contains("PrivateTmp=true"));
        assert!(unit.contains("CapabilityBoundingSet="));
        assert!(unit.contains("RestrictSUIDSGID=true"));
        assert!(
            unit.contains("ReadWritePaths=/var/lib/lithium/apps/demo/releases/abc /var/lib/lithium/apps/demo/data/uploads /dev/null"),
            "unit was:\n{unit}"
        );
    }

    #[test]
    fn unit_omits_unset_limits() {
        let resources = ResourceLimits::default();
        let unit = render_unit(&spec(&resources, &[]));
        assert!(!unit.contains("MemoryMax="));
        assert!(!unit.contains("CPUQuota="));
        assert!(!unit.contains("TasksMax="));
    }

    #[test]
    fn command_is_escaped_for_systemd_and_shell() {
        let resources = ResourceLimits::default();
        let mut s = spec(&resources, &[]);
        s.command = "echo \"50% $HOME\" && ./run";
        let unit = render_unit(&s);
        assert!(unit.contains("ExecStart=/bin/sh -c \"echo \\\"50%% $$HOME\\\" && ./run\""));
    }

    #[test]
    fn provider_installs_and_starts_unit_through_privileged_ops() {
        let ops = Arc::new(MockOps::new());
        let provider = SystemdProvider::new(ops.clone());
        let config = RuntimeConfig {
            app_id: "demo".into(),
            runtime: RuntimeKind::Systemd,
            image: None,
            command: Some("node server.js".into()),
            port: Some(3000),
            resources: ResourceLimits::default(),
            release_dir: PathBuf::from("/var/lib/lithium/apps/demo/releases/r1"),
            env_file: PathBuf::new(),
            volumes: Vec::new(),
            restart_policy: "on-failure".into(),
            startup_timeout_secs: 30,
            shutdown_timeout_secs: 15,
            enabled: true,
        };
        provider.prepare(&config).unwrap();
        assert!(ops.installed_unit("demo").unwrap().contains("ExecStart="));
        provider.start(&config).unwrap();
        let status = provider.status("demo").unwrap();
        assert!(status.is_running());
        provider.stop("demo").unwrap();
        assert_eq!(
            provider.status("demo").unwrap().state,
            Some(RuntimeState::Stopped)
        );
    }

    #[test]
    fn prepare_requires_start_command() {
        let ops = Arc::new(MockOps::new());
        let provider = SystemdProvider::new(ops);
        let config = RuntimeConfig {
            app_id: "demo".into(),
            runtime: RuntimeKind::Systemd,
            image: None,
            command: None,
            port: None,
            resources: ResourceLimits::default(),
            release_dir: PathBuf::from("/tmp"),
            env_file: PathBuf::new(),
            volumes: Vec::new(),
            restart_policy: "on-failure".into(),
            startup_timeout_secs: 30,
            shutdown_timeout_secs: 15,
            enabled: true,
        };
        assert!(matches!(
            provider.prepare(&config),
            Err(RuntimeError::InvalidConfig(_))
        ));
    }
}

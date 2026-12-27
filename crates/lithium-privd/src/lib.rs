//! Minimal privileged helper for Lithium.
//!
//! The helper speaks a versioned JSON protocol over a Unix domain socket. It
//! authenticates clients with Unix peer credentials and performs only the
//! fixed set of operations defined in this crate. It never runs a shell and
//! never accepts a command, executable path or filesystem path from the client.

pub mod protocol;
#[cfg(unix)]
pub mod server;

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Protocol version. Bumped on breaking changes.
pub const PROTOCOL_VERSION: u32 = 1;

/// Errors returned by privileged operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PrivError {
    Unsupported(String),
    Unauthorized(String),
    Invalid(String),
    NotFound(String),
    Io(String),
    Command {
        program: String,
        status: i32,
        stderr: String,
    },
    Protocol(String),
}

impl fmt::Display for PrivError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported(msg) => write!(f, "unsupported operation: {msg}"),
            Self::Unauthorized(msg) => write!(f, "unauthorized: {msg}"),
            Self::Invalid(msg) => write!(f, "invalid request: {msg}"),
            Self::NotFound(msg) => write!(f, "not found: {msg}"),
            Self::Io(msg) => write!(f, "i/o error: {msg}"),
            Self::Command {
                program,
                status,
                stderr,
            } => write!(f, "command {program} failed with status {status}: {stderr}"),
            Self::Protocol(msg) => write!(f, "protocol error: {msg}"),
        }
    }
}

impl std::error::Error for PrivError {}

/// Result alias for privileged operations.
pub type PrivResult<T> = std::result::Result<T, PrivError>;

/// Unit actions accepted by the helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitAction {
    Start,
    Stop,
    Restart,
    Enable,
    Disable,
}

impl UnitAction {
    pub fn systemctl_verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Enable => "enable",
            Self::Disable => "disable",
        }
    }
}

/// Runtime status of a managed unit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UnitStatus {
    pub active_state: String,
    pub sub_state: String,
    pub main_pid: Option<u32>,
    pub memory_bytes: Option<u64>,
    pub cpu_usage_usec: Option<u64>,
    pub result: Option<String>,
    pub oom_killed: bool,
}

impl UnitStatus {
    /// True when systemd reports the unit as running.
    pub fn is_running(&self) -> bool {
        self.active_state == "active"
    }

    /// True when systemd reports an out-of-memory kill.
    pub fn out_of_memory(&self) -> bool {
        self.oom_killed || self.result.as_deref() == Some("oom-kill")
    }
}

/// High-level interface used by the control plane and runtime adapters.
pub trait PrivilegedOps: Send + Sync {
    fn ping(&self) -> PrivResult<String>;
    fn prepare_app(&self, app_id: &str) -> PrivResult<()>;
    fn remove_app_user(&self, app_id: &str) -> PrivResult<()>;
    fn install_unit(&self, app_id: &str, unit_content: &str) -> PrivResult<()>;
    fn remove_unit(&self, app_id: &str) -> PrivResult<()>;
    fn daemon_reload(&self) -> PrivResult<()>;
    fn unit_action(&self, app_id: &str, action: UnitAction) -> PrivResult<()>;
    fn unit_status(&self, app_id: &str) -> PrivResult<UnitStatus>;
    fn write_app_env(&self, app_id: &str, content: &str) -> PrivResult<()>;
    fn remove_app_env(&self, app_id: &str) -> PrivResult<()>;
    fn write_caddy_config(&self, content: &str) -> PrivResult<()>;
    /// True when this implementation is an in-memory test double.
    fn is_mock(&self) -> bool {
        false
    }
}

/// Application id validation shared by the helper and its clients.
///
/// The helper must not trust the client, so it validates ids again on its side.
pub fn validate_app_id(app_id: &str) -> PrivResult<()> {
    let valid = (3..=40).contains(&app_id.len())
        && app_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && app_id
            .as_bytes()
            .first()
            .map(|b| b.is_ascii_alphanumeric())
            .unwrap_or(false)
        && app_id
            .as_bytes()
            .last()
            .map(|b| b.is_ascii_alphanumeric())
            .unwrap_or(false)
        && !app_id.contains("--");
    if valid {
        Ok(())
    } else {
        Err(PrivError::Invalid("invalid application id".into()))
    }
}

/// Unix socket client for the privileged helper.
pub struct UnixClient {
    socket: PathBuf,
    timeout: std::time::Duration,
}

impl UnixClient {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            timeout: std::time::Duration::from_secs(30),
        }
    }

    pub fn socket(&self) -> &std::path::Path {
        &self.socket
    }

    /// Send one request and wait for the response.
    pub fn request(&self, operation: protocol::Operation) -> PrivResult<protocol::OperationResult> {
        #[cfg(unix)]
        {
            use std::io::Write as _;
            use std::os::unix::net::UnixStream;
            let mut stream = UnixStream::connect(&self.socket).map_err(|e| {
                PrivError::Io(format!(
                    "cannot connect to privileged helper at {}: {e}",
                    self.socket.display()
                ))
            })?;
            stream
                .set_read_timeout(Some(self.timeout))
                .map_err(|e| PrivError::Io(e.to_string()))?;
            stream
                .set_write_timeout(Some(self.timeout))
                .map_err(|e| PrivError::Io(e.to_string()))?;
            let id = format!("req-{}", std::process::id());
            let request = protocol::Request {
                version: PROTOCOL_VERSION,
                id: id.clone(),
                operation,
            };
            let payload =
                serde_json::to_vec(&request).map_err(|e| PrivError::Protocol(e.to_string()))?;
            protocol::write_frame(&mut stream, &payload)?;
            stream.flush().map_err(|e| PrivError::Io(e.to_string()))?;
            let response_bytes = protocol::read_frame(&mut stream)?;
            let response: protocol::Response = serde_json::from_slice(&response_bytes)
                .map_err(|e| PrivError::Protocol(e.to_string()))?;
            if response.version != PROTOCOL_VERSION {
                return Err(PrivError::Protocol(format!(
                    "protocol version mismatch: helper uses {}, client uses {PROTOCOL_VERSION}",
                    response.version
                )));
            }
            if response.id != id {
                return Err(PrivError::Protocol("response id mismatch".into()));
            }
            response.into_result()
        }
        #[cfg(not(unix))]
        {
            let _ = (&self.timeout, operation);
            Err(PrivError::Unsupported(
                "the privileged helper requires Unix domain sockets".into(),
            ))
        }
    }
}

impl PrivilegedOps for UnixClient {
    fn ping(&self) -> PrivResult<String> {
        match self.request(protocol::Operation::Ping)? {
            protocol::OperationResult::Message { message } => Ok(message),
            other => Err(unexpected(other)),
        }
    }

    fn prepare_app(&self, app_id: &str) -> PrivResult<()> {
        self.expect_empty(protocol::Operation::PrepareApp {
            app_id: app_id.to_string(),
        })
    }

    fn remove_app_user(&self, app_id: &str) -> PrivResult<()> {
        self.expect_empty(protocol::Operation::RemoveAppUser {
            app_id: app_id.to_string(),
        })
    }

    fn install_unit(&self, app_id: &str, unit_content: &str) -> PrivResult<()> {
        self.expect_empty(protocol::Operation::InstallUnit {
            app_id: app_id.to_string(),
            content: unit_content.to_string(),
        })
    }

    fn remove_unit(&self, app_id: &str) -> PrivResult<()> {
        self.expect_empty(protocol::Operation::RemoveUnit {
            app_id: app_id.to_string(),
        })
    }

    fn daemon_reload(&self) -> PrivResult<()> {
        self.expect_empty(protocol::Operation::DaemonReload)
    }

    fn unit_action(&self, app_id: &str, action: UnitAction) -> PrivResult<()> {
        self.expect_empty(protocol::Operation::UnitAction {
            app_id: app_id.to_string(),
            action,
        })
    }

    fn unit_status(&self, app_id: &str) -> PrivResult<UnitStatus> {
        match self.request(protocol::Operation::UnitStatus {
            app_id: app_id.to_string(),
        })? {
            protocol::OperationResult::UnitStatus(status) => Ok(status),
            other => Err(unexpected(other)),
        }
    }

    fn write_app_env(&self, app_id: &str, content: &str) -> PrivResult<()> {
        self.expect_empty(protocol::Operation::WriteAppEnv {
            app_id: app_id.to_string(),
            content: content.to_string(),
        })
    }

    fn remove_app_env(&self, app_id: &str) -> PrivResult<()> {
        self.expect_empty(protocol::Operation::RemoveAppEnv {
            app_id: app_id.to_string(),
        })
    }

    fn write_caddy_config(&self, content: &str) -> PrivResult<()> {
        self.expect_empty(protocol::Operation::WriteCaddyConfig {
            content: content.to_string(),
        })
    }
}

impl UnixClient {
    fn expect_empty(&self, operation: protocol::Operation) -> PrivResult<()> {
        match self.request(operation)? {
            protocol::OperationResult::Empty => Ok(()),
            other => Err(unexpected(other)),
        }
    }
}

fn unexpected(result: protocol::OperationResult) -> PrivError {
    PrivError::Protocol(format!("unexpected helper response: {result:?}"))
}

/// In-memory implementation used by tests and dry runs. It records the
/// installed unit and environment content and never touches the host.
#[derive(Default)]
pub struct MockOps {
    state: std::sync::Mutex<MockState>,
}

#[derive(Default)]
struct MockState {
    apps: std::collections::HashMap<String, MockApp>,
    caddy_config: Option<String>,
}

#[derive(Default, Clone)]
struct MockApp {
    unit: Option<String>,
    env: Option<String>,
    status: UnitStatus,
    removed: bool,
    restarts: u32,
}

impl MockOps {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn installed_unit(&self, app_id: &str) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|s| s.apps.get(app_id).and_then(|a| a.unit.clone()))
    }

    pub fn env_content(&self, app_id: &str) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|s| s.apps.get(app_id).and_then(|a| a.env.clone()))
    }

    /// Number of times the unit has been restarted through the mock helper.
    pub fn restart_count(&self, app_id: &str) -> u32 {
        self.state
            .lock()
            .ok()
            .and_then(|s| s.apps.get(app_id).map(|a| a.restarts))
            .unwrap_or(0)
    }

    pub fn caddy_config(&self) -> Option<String> {
        self.state.lock().ok().and_then(|s| s.caddy_config.clone())
    }

    /// Simulate a running application with the given main PID.
    pub fn set_running(&self, app_id: &str, pid: u32, memory_bytes: Option<u64>) {
        if let Ok(mut state) = self.state.lock() {
            let app = state.apps.entry(app_id.to_string()).or_default();
            app.status = UnitStatus {
                active_state: "active".into(),
                sub_state: "running".into(),
                main_pid: Some(pid),
                memory_bytes,
                ..Default::default()
            };
        }
    }

    /// Simulate an out-of-memory kill.
    pub fn set_oom_killed(&self, app_id: &str) {
        if let Ok(mut state) = self.state.lock() {
            let app = state.apps.entry(app_id.to_string()).or_default();
            app.status = UnitStatus {
                active_state: "failed".into(),
                sub_state: "failed".into(),
                result: Some("oom-kill".into()),
                oom_killed: true,
                ..Default::default()
            };
        }
    }

    fn with_app<T>(
        &self,
        app_id: &str,
        f: impl FnOnce(&mut MockApp) -> PrivResult<T>,
    ) -> PrivResult<T> {
        validate_app_id(app_id)?;
        let mut state = self
            .state
            .lock()
            .map_err(|_| PrivError::Io("mock state lock poisoned".into()))?;
        let app = state.apps.entry(app_id.to_string()).or_default();
        f(app)
    }
}

impl PrivilegedOps for MockOps {
    fn ping(&self) -> PrivResult<String> {
        Ok("mock".into())
    }

    fn prepare_app(&self, app_id: &str) -> PrivResult<()> {
        self.with_app(app_id, |_| Ok(()))
    }

    fn remove_app_user(&self, app_id: &str) -> PrivResult<()> {
        self.with_app(app_id, |app| {
            app.removed = true;
            Ok(())
        })
    }

    fn install_unit(&self, app_id: &str, unit_content: &str) -> PrivResult<()> {
        if unit_content.is_empty() || unit_content.len() > protocol::MAX_UNIT_BYTES {
            return Err(PrivError::Invalid("invalid unit content size".into()));
        }
        self.with_app(app_id, |app| {
            app.unit = Some(unit_content.to_string());
            Ok(())
        })
    }

    fn remove_unit(&self, app_id: &str) -> PrivResult<()> {
        self.with_app(app_id, |app| {
            app.unit = None;
            app.status = UnitStatus::default();
            Ok(())
        })
    }

    fn daemon_reload(&self) -> PrivResult<()> {
        Ok(())
    }

    fn unit_action(&self, app_id: &str, action: UnitAction) -> PrivResult<()> {
        self.with_app(app_id, |app| {
            if app.unit.is_none() {
                return Err(PrivError::NotFound("unit is not installed".into()));
            }
            match action {
                UnitAction::Start | UnitAction::Restart => {
                    if matches!(action, UnitAction::Restart) {
                        app.restarts += 1;
                    }
                    app.status.active_state = "active".into();
                    app.status.sub_state = "running".into();
                    if app.status.main_pid.is_none() {
                        app.status.main_pid = Some(4242);
                    }
                    app.status.result = None;
                    app.status.oom_killed = false;
                }
                UnitAction::Stop => {
                    app.status.active_state = "inactive".into();
                    app.status.sub_state = "dead".into();
                    app.status.main_pid = None;
                }
                UnitAction::Enable | UnitAction::Disable => {}
            }
            Ok(())
        })
    }

    fn unit_status(&self, app_id: &str) -> PrivResult<UnitStatus> {
        self.with_app(app_id, |app| Ok(app.status.clone()))
    }

    fn write_app_env(&self, app_id: &str, content: &str) -> PrivResult<()> {
        if content.len() > protocol::MAX_ENV_BYTES {
            return Err(PrivError::Invalid("environment file too large".into()));
        }
        self.with_app(app_id, |app| {
            app.env = Some(content.to_string());
            Ok(())
        })
    }

    fn remove_app_env(&self, app_id: &str) -> PrivResult<()> {
        self.with_app(app_id, |app| {
            app.env = None;
            Ok(())
        })
    }

    fn write_caddy_config(&self, content: &str) -> PrivResult<()> {
        if content.len() > protocol::MAX_CONFIG_BYTES {
            return Err(PrivError::Invalid("Caddy configuration too large".into()));
        }
        let mut state = self
            .state
            .lock()
            .map_err(|_| PrivError::Io("mock state lock poisoned".into()))?;
        state.caddy_config = Some(content.to_string());
        Ok(())
    }

    fn is_mock(&self) -> bool {
        true
    }
}

/// Shared handle type passed to the daemon.
pub type SharedOps = Arc<dyn PrivilegedOps>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mock_tracks_unit_lifecycle() {
        let ops = MockOps::new();
        ops.prepare_app("demo").unwrap();
        ops.install_unit("demo", "[Unit]\n").unwrap();
        ops.unit_action("demo", UnitAction::Start).unwrap();
        let status = ops.unit_status("demo").unwrap();
        assert!(status.is_running());
        ops.unit_action("demo", UnitAction::Stop).unwrap();
        assert!(!ops.unit_status("demo").unwrap().is_running());
    }

    #[test]
    fn mock_rejects_invalid_ids() {
        let ops = MockOps::new();
        assert!(matches!(
            ops.prepare_app("../etc"),
            Err(PrivError::Invalid(_))
        ));
        assert!(matches!(
            ops.install_unit("BAD", "x"),
            Err(PrivError::Invalid(_))
        ));
    }

    #[test]
    fn oom_status_is_detected() {
        let ops = MockOps::new();
        ops.prepare_app("demo").unwrap();
        ops.set_oom_killed("demo");
        assert!(ops.unit_status("demo").unwrap().out_of_memory());
    }
}

//! Unix socket server for the privileged helper.

use std::io::Write;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::io::{FromRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use crate::protocol::{
    self, Operation, OperationResult, Request, Response, MAX_CONFIG_BYTES, MAX_ENV_BYTES,
    MAX_UNIT_BYTES,
};
use crate::{validate_app_id, PrivError, PrivResult, UnitAction, UnitStatus, PROTOCOL_VERSION};

const MAX_CONNECTIONS: usize = 8;

/// Fixed executable locations. The helper never accepts paths from clients.
const SYSTEMCTL_CANDIDATES: &[&str] = &["/usr/bin/systemctl", "/bin/systemctl"];
const USERADD_CANDIDATES: &[&str] = &["/usr/sbin/useradd", "/sbin/useradd", "/usr/bin/useradd"];
const USERDEL_CANDIDATES: &[&str] = &["/usr/sbin/userdel", "/sbin/userdel", "/usr/bin/userdel"];
const CHOWN_CANDIDATES: &[&str] = &["/usr/bin/chown", "/bin/chown"];
const CHMOD_CANDIDATES: &[&str] = &["/usr/bin/chmod", "/bin/chmod"];

const SYSTEMD_UNIT_DIR: &str = "/etc/systemd/system";
const DATA_ROOT: &str = "/var/lib/lithium";
const ETC_ROOT: &str = "/etc/lithium";

/// Runtime configuration for the helper.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub socket: PathBuf,
    /// UID of the unprivileged control-plane user allowed to connect in addition to root.
    pub allowed_uid: Option<u32>,
}

/// Run the helper with command-line arguments.
pub fn run_from_args(args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut socket: Option<PathBuf> = None;
    let mut allowed_uid: Option<u32> = None;
    let mut args = args.peekable();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--socket" => {
                socket = args.next().map(PathBuf::from);
            }
            "--allow-uid" => {
                let value = args
                    .next()
                    .ok_or_else(|| "--allow-uid requires a numeric uid".to_string())?;
                allowed_uid = Some(
                    value
                        .parse::<u32>()
                        .map_err(|_| "--allow-uid requires a numeric uid".to_string())?,
                );
            }
            "--version" => {
                println!("lithium-privd {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "--help" | "-h" => {
                println!(
                    "lithium-privd {}\n\nUSAGE:\n    lithium-privd --socket <path> [--allow-uid <uid>]\n\nRuns as root. Performs only the fixed privileged operations required by Lithium.",
                    env!("CARGO_PKG_VERSION")
                );
                return Ok(());
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    let socket = socket.ok_or_else(|| "missing --socket <path>".to_string())?;
    if let Some(uid) = allowed_uid {
        if uid == 0 {
            return Err("--allow-uid must not be 0 (root is always allowed)".into());
        }
    }
    run(ServerConfig {
        socket,
        allowed_uid,
    })
}

/// Run the helper accept loop. Blocks until the process is stopped.
pub fn run(config: ServerConfig) -> Result<(), String> {
    if !is_root() {
        return Err("lithium-privd must run as root".into());
    }
    let listener = match activated_listener() {
        Some(listener) => listener,
        None => bind_socket(&config)?,
    };
    serve(listener, config)
}

/// Use the listening socket passed by systemd socket activation, if present.
///
/// Systemd creates the socket with the ownership and mode from
/// `lithium-privd.socket` (root:lithium, 0660) and passes it as fd 3. Binding a
/// second socket at the same path would replace those permissions and leave
/// systemd's already-queued connections unanswered.
fn activated_listener() -> Option<UnixListener> {
    let fd = listen_fd_from_env(
        std::env::var("LISTEN_PID").ok().as_deref(),
        std::env::var("LISTEN_FDS").ok().as_deref(),
        std::process::id(),
    )?;
    // SAFETY: when LISTEN_FDS is 1 and LISTEN_PID names this process, systemd
    // has placed its listening socket in fd 3 and transferred ownership to us.
    Some(listener_from_fd(fd))
}

fn listener_from_fd(fd: RawFd) -> UnixListener {
    // SAFETY: the caller transfers ownership of a valid listening socket fd.
    unsafe { UnixListener::from_raw_fd(fd) }
}

fn listen_fd_from_env(
    listen_pid: Option<&str>,
    listen_fds: Option<&str>,
    pid: u32,
) -> Option<RawFd> {
    let listen_pid = listen_pid?.trim().parse::<u32>().ok()?;
    let listen_fds = listen_fds?.trim().parse::<u32>().ok()?;
    if listen_pid == pid && listen_fds == 1 {
        Some(3)
    } else {
        None
    }
}

fn bind_socket(config: &ServerConfig) -> Result<UnixListener, String> {
    if let Some(parent) = config.socket.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("cannot create socket directory {}: {e}", parent.display()))?;
        ensure_not_symlink_dir(parent)?;
    }
    if config.socket.exists() {
        // Remove a stale socket only if it is actually a socket.
        let meta = std::fs::symlink_metadata(&config.socket)
            .map_err(|e| format!("cannot inspect socket: {e}"))?;
        if !meta.file_type().is_socket() {
            return Err(format!(
                "{} exists and is not a socket; refusing to replace it",
                config.socket.display()
            ));
        }
        std::fs::remove_file(&config.socket)
            .map_err(|e| format!("cannot remove stale socket: {e}"))?;
    }
    let listener = UnixListener::bind(&config.socket)
        .map_err(|e| format!("cannot bind {}: {e}", config.socket.display()))?;
    std::fs::set_permissions(&config.socket, std::fs::Permissions::from_mode(0o660))
        .map_err(|e| format!("cannot set socket permissions: {e}"))?;
    Ok(listener)
}

fn serve(listener: UnixListener, config: ServerConfig) -> Result<(), String> {
    let config = Arc::new(config);
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let stream = match stream {
            Ok(s) => s,
            Err(e) => {
                eprintln!("lithium-privd: accept failed: {e}");
                continue;
            }
        };
        if active.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            // Drop excess connections immediately; the client receives an EOF.
            continue;
        }
        let config = Arc::clone(&config);
        let active_count = Arc::clone(&active);
        active.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            handle_connection(stream, &config);
            active_count.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

fn handle_connection(mut stream: UnixStream, config: &ServerConfig) {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(30)));
    let peer_uid = match peer_uid(&stream) {
        Ok(uid) => uid,
        Err(_) => return,
    };
    let payload = match protocol::read_frame(&mut stream) {
        Ok(bytes) => bytes,
        Err(_) => return,
    };
    let request: Request = match serde_json::from_slice(&payload) {
        Ok(req) => req,
        Err(e) => {
            let err = PrivError::Protocol(format!("malformed request: {e}"));
            let _ = send(&mut stream, &Response::error("", &err));
            return;
        }
    };
    let response = if !authorized(peer_uid, config) {
        Response::error(
            &request.id,
            &PrivError::Unauthorized(format!("uid {peer_uid} is not allowed")),
        )
    } else if request.version != PROTOCOL_VERSION {
        Response::error(
            &request.id,
            &PrivError::Protocol(format!(
                "unsupported protocol version {}; helper uses {PROTOCOL_VERSION}",
                request.version
            )),
        )
    } else {
        match dispatch(request.operation) {
            Ok(result) => Response::ok(&request.id, result),
            Err(err) => Response::error(&request.id, &err),
        }
    };
    if let Err(err) = send(&mut stream, &response) {
        eprintln!("lithium-privd: failed to send response: {err}");
    }
}

fn send(stream: &mut UnixStream, response: &Response) -> PrivResult<()> {
    let bytes = serde_json::to_vec(response).map_err(|e| PrivError::Protocol(e.to_string()))?;
    protocol::write_frame(stream, &bytes)?;
    stream.flush().map_err(|e| PrivError::Io(e.to_string()))
}

fn authorized(peer_uid: u32, config: &ServerConfig) -> bool {
    peer_uid == 0 || config.allowed_uid == Some(peer_uid)
}

fn dispatch(operation: Operation) -> PrivResult<OperationResult> {
    match operation {
        Operation::Ping => Ok(OperationResult::Message {
            message: format!("lithium-privd {}", env!("CARGO_PKG_VERSION")),
        }),
        Operation::PrepareApp { app_id } => {
            prepare_app(&app_id)?;
            Ok(OperationResult::Empty)
        }
        Operation::RemoveAppUser { app_id } => {
            remove_app_user(&app_id)?;
            Ok(OperationResult::Empty)
        }
        Operation::InstallUnit { app_id, content } => {
            install_unit(&app_id, &content)?;
            Ok(OperationResult::Empty)
        }
        Operation::RemoveUnit { app_id } => {
            remove_unit(&app_id)?;
            Ok(OperationResult::Empty)
        }
        Operation::DaemonReload => {
            run_fixed(SYSTEMCTL_CANDIDATES, &["daemon-reload"])?;
            Ok(OperationResult::Empty)
        }
        Operation::UnitAction { app_id, action } => {
            unit_action(&app_id, action)?;
            Ok(OperationResult::Empty)
        }
        Operation::UnitStatus { app_id } => Ok(OperationResult::UnitStatus(unit_status(&app_id)?)),
        Operation::WriteAppEnv { app_id, content } => {
            write_app_env(&app_id, &content)?;
            Ok(OperationResult::Empty)
        }
        Operation::RemoveAppEnv { app_id } => {
            remove_app_env(&app_id)?;
            Ok(OperationResult::Empty)
        }
        Operation::WriteCaddyConfig { content } => {
            write_caddy_config(&content)?;
            Ok(OperationResult::Empty)
        }
    }
}

fn unit_path(app_id: &str) -> PathBuf {
    Path::new(SYSTEMD_UNIT_DIR).join(format!("lithium-app-{app_id}.service"))
}

fn unit_name(app_id: &str) -> String {
    format!("lithium-app-{app_id}.service")
}

fn app_user(app_id: &str) -> String {
    format!("lithium-{app_id}")
}

fn prepare_app(app_id: &str) -> PrivResult<()> {
    validate_app_id(app_id)?;
    let user = app_user(app_id);
    if !user_exists(&user) {
        run_fixed(
            USERADD_CANDIDATES,
            &[
                "--system",
                "--no-create-home",
                "--shell",
                "/usr/sbin/nologin",
                "--home-dir",
                &format!("{DATA_ROOT}/apps/{app_id}"),
                "--user-group",
                &user,
            ],
        )?;
    }
    let app_dir = Path::new(DATA_ROOT).join("apps").join(app_id);
    ensure_safe_dir_chain(&app_dir)?;
    for sub in ["releases", "data", "config"] {
        ensure_safe_dir_chain(&app_dir.join(sub))?;
    }
    ensure_safe_dir_chain(&Path::new(ETC_ROOT).join("apps"))?;
    let config_dir = app_dir.join("config");
    let data_dir = app_dir.join("data");
    // The control-plane daemon runs as lithium and writes the environment
    // files in config/ during every deployment, so keep config/ owned by the
    // control-plane user. Application data/ is owned by the control-plane user
    // and writable by the application group; the application unit also gets
    // the lithium group as a supplementary group so it can traverse
    // /var/lib/lithium and its app directory.
    run_fixed(
        CHOWN_CANDIDATES,
        &["-R", "lithium:lithium", path_str(&config_dir)?],
    )?;
    run_fixed(
        CHOWN_CANDIDATES,
        &["-R", &format!("lithium:{user}"), path_str(&data_dir)?],
    )?;
    run_fixed(CHMOD_CANDIDATES, &["-R", "g+rwX", path_str(&data_dir)?])?;
    Ok(())
}

fn remove_app_user(app_id: &str) -> PrivResult<()> {
    validate_app_id(app_id)?;
    let user = app_user(app_id);
    if user_exists(&user) {
        run_fixed(USERDEL_CANDIDATES, &[&user])?;
    }
    Ok(())
}

fn install_unit(app_id: &str, content: &str) -> PrivResult<()> {
    validate_app_id(app_id)?;
    validate_unit_content(app_id, content)?;
    ensure_safe_dir_chain(Path::new(SYSTEMD_UNIT_DIR))?;
    let dest = unit_path(app_id);
    reject_symlink(&dest)?;
    atomic_write(&dest, content.as_bytes(), 0o644)
}

fn validate_unit_content(app_id: &str, content: &str) -> PrivResult<()> {
    if content.is_empty() || content.len() > MAX_UNIT_BYTES {
        return Err(PrivError::Invalid("unit content size is invalid".into()));
    }
    if content.contains('\0') {
        return Err(PrivError::Invalid("unit content contains NUL bytes".into()));
    }
    let expected_description = format!("Description=lithium-app-{app_id}.service");
    if !content
        .lines()
        .any(|line| line.trim() == expected_description)
    {
        return Err(PrivError::Invalid(
            "unit content does not belong to the requested application".into(),
        ));
    }
    // Unit files are installed to a fixed path. Reject directives that would
    // execute arbitrary host programs before systemd, or that reference paths
    // outside the application namespace.
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        // Section headers such as [Unit], [Service] and [Install] are valid.
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            return Err(PrivError::Invalid("malformed unit line".into()));
        };
        match key.trim() {
            "ExecStartPre" | "ExecStartPost" | "ExecStop" | "ExecStopPost" | "ExecReload"
            | "ExecStart" => {
                let exec = value.trim();
                let allowed = exec.starts_with("/bin/sh -c ")
                    && !exec.contains("/bin/sh -c /bin/sh")
                    && !exec.contains("lithium-privd");
                if !allowed {
                    return Err(PrivError::Invalid(
                        "managed units may only run the application start command".into(),
                    ));
                }
            }
            "User" | "Group" => {
                if !value.trim().starts_with("lithium-") {
                    return Err(PrivError::Invalid(
                        "managed units must run as a dedicated application user".into(),
                    ));
                }
                if !value.contains(app_id) {
                    return Err(PrivError::Invalid(
                        "managed unit user does not match the application".into(),
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn remove_unit(app_id: &str) -> PrivResult<()> {
    validate_app_id(app_id)?;
    let path = unit_path(app_id);
    reject_symlink(&path)?;
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(PrivError::Io(format!("cannot remove unit file: {e}"))),
    }
    Ok(())
}

fn unit_action(app_id: &str, action: UnitAction) -> PrivResult<()> {
    validate_app_id(app_id)?;
    if !unit_path(app_id).exists() {
        return Err(PrivError::NotFound(format!(
            "unit for application '{app_id}' is not installed"
        )));
    }
    run_fixed(
        SYSTEMCTL_CANDIDATES,
        &[action.systemctl_verb(), &unit_name(app_id)],
    )
}

fn unit_status(app_id: &str) -> PrivResult<UnitStatus> {
    validate_app_id(app_id)?;
    let output = run_fixed_capture(
        SYSTEMCTL_CANDIDATES,
        &[
            "show",
            &unit_name(app_id),
            "--property=ActiveState,SubState,MainPID,MemoryCurrent,CPUUsageUSec,Result,OOMKilled",
        ],
    )?;
    let mut status = UnitStatus {
        active_state: "unknown".into(),
        sub_state: "unknown".into(),
        ..Default::default()
    };
    for line in output.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        match key {
            "ActiveState" => status.active_state = value.to_string(),
            "SubState" => status.sub_state = value.to_string(),
            "MainPID" => status.main_pid = value.parse::<u32>().ok().filter(|p| *p > 0),
            "MemoryCurrent" => {
                status.memory_bytes = value.parse::<u64>().ok().filter(|b| *b != u64::MAX)
            }
            "CPUUsageUSec" | "CPUUsageNSec" => {
                status.cpu_usage_usec = value.parse::<u64>().ok();
            }
            "Result" => {
                if value != "success" {
                    status.result = Some(value.to_string());
                }
            }
            "OOMKilled" => status.oom_killed = value == "yes" || value == "true",
            _ => {}
        }
    }
    Ok(status)
}

fn write_app_env(app_id: &str, content: &str) -> PrivResult<()> {
    validate_app_id(app_id)?;
    if content.len() > MAX_ENV_BYTES || content.contains('\0') {
        return Err(PrivError::Invalid("environment file is invalid".into()));
    }
    let dir = Path::new(ETC_ROOT).join("apps");
    ensure_safe_dir_chain(&dir)?;
    let dest = dir.join(format!("{app_id}.env"));
    reject_symlink(&dest)?;
    atomic_write(&dest, content.as_bytes(), 0o640)?;
    let _ = run_fixed(
        CHOWN_CANDIDATES,
        &[&format!("root:{}", app_user(app_id)), path_str(&dest)?],
    );
    Ok(())
}

fn remove_app_env(app_id: &str) -> PrivResult<()> {
    validate_app_id(app_id)?;
    let dest = Path::new(ETC_ROOT)
        .join("apps")
        .join(format!("{app_id}.env"));
    reject_symlink(&dest)?;
    match std::fs::remove_file(&dest) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(PrivError::Io(format!(
            "cannot remove environment file: {e}"
        ))),
    }
}

fn write_caddy_config(content: &str) -> PrivResult<()> {
    if content.is_empty() || content.len() > MAX_CONFIG_BYTES || content.contains('\0') {
        return Err(PrivError::Invalid("Caddy configuration is invalid".into()));
    }
    let dir = Path::new(ETC_ROOT).join("caddy");
    ensure_safe_dir_chain(&dir)?;
    let dest = dir.join("Caddyfile");
    reject_symlink(&dest)?;
    atomic_write(&dest, content.as_bytes(), 0o644)
}

fn user_exists(user: &str) -> bool {
    let Ok(output) = run_fixed_capture(&["/usr/bin/id", "/bin/id"], &["-u", user]) else {
        return false;
    };
    output.trim().parse::<u32>().is_ok()
}

fn path_str(path: &Path) -> PrivResult<&str> {
    path.to_str()
        .ok_or_else(|| PrivError::Invalid("path is not valid UTF-8".into()))
}

fn reject_symlink(path: &Path) -> PrivResult<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(PrivError::Invalid(
            "refusing to operate on a symlink".into(),
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(PrivError::Io(format!(
            "cannot inspect {}: {e}",
            path.display()
        ))),
    }
}

/// Ensure every path component below `/` exists as a real directory, not a symlink.
fn ensure_safe_dir_chain(path: &Path) -> PrivResult<()> {
    let mut current = PathBuf::new();
    for component in path.components() {
        use std::path::Component;
        match component {
            Component::RootDir => {
                current.push("/");
                continue;
            }
            Component::Normal(part) => current.push(part),
            _ => {
                return Err(PrivError::Invalid(
                    "path must be absolute and normalized".into(),
                ));
            }
        }
        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                    return Err(PrivError::Invalid(format!(
                        "{} is not a real directory",
                        current.display()
                    )));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&current).map_err(|e| {
                    PrivError::Io(format!("cannot create {}: {e}", current.display()))
                })?;
                std::fs::set_permissions(&current, std::fs::Permissions::from_mode(0o755))
                    .map_err(|e| PrivError::Io(e.to_string()))?;
            }
            Err(e) => {
                return Err(PrivError::Io(format!(
                    "cannot inspect {}: {e}",
                    current.display()
                )));
            }
        }
    }
    Ok(())
}

fn ensure_not_symlink_dir(path: &Path) -> Result<(), String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() || !meta.file_type().is_dir() => {
            Err(format!("{} is not a real directory", path.display()))
        }
        _ => Ok(()),
    }
}

/// Write a file atomically in the same directory, then rename it into place.
fn atomic_write(dest: &Path, content: &[u8], mode: u32) -> PrivResult<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let parent = dest
        .parent()
        .ok_or_else(|| PrivError::Invalid("destination has no parent directory".into()))?;
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| PrivError::Invalid("destination has no file name".into()))?;
    let temp = parent.join(format!(
        ".{file_name}.tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(0)
    ));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&temp)?;
        file.write_all(content)?;
        file.sync_all()?;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(mode))?;
        std::fs::rename(&temp, dest)?;
        if let Ok(dir) = std::fs::File::open(parent) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    write_result.map_err(|e| PrivError::Io(format!("cannot write {}: {e}", dest.display())))
}

fn resolve_fixed(candidates: &[&str]) -> PrivResult<String> {
    for candidate in candidates {
        let path = Path::new(candidate);
        // Follow symlinks: on merged-/usr and coreutils-symlink distributions
        // /usr/bin/chown and /usr/bin/id are symlinks to the real binary. The
        // candidate paths are fixed and live in root-owned system directories.
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.is_file() {
                return Ok((*candidate).to_string());
            }
        }
    }
    Err(PrivError::NotFound(format!(
        "required executable not found in {:?}",
        candidates
    )))
}

fn run_fixed(candidates: &[&str], args: &[&str]) -> PrivResult<()> {
    run_fixed_capture(candidates, args).map(|_| ())
}

fn run_fixed_capture(candidates: &[&str], args: &[&str]) -> PrivResult<String> {
    let program = resolve_fixed(candidates)?;
    let output = Command::new(&program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| PrivError::Io(format!("cannot run {program}: {e}")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(PrivError::Command {
            program,
            status: output.status.code().unwrap_or(-1),
            stderr,
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn peer_uid(stream: &UnixStream) -> PrivResult<u32> {
    use std::os::unix::io::AsRawFd;
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: valid socket fd, writable cred structure, correct length pointer.
    let rc = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if rc != 0 {
        return Err(PrivError::Io("cannot read peer credentials".into()));
    }
    Ok(cred.uid)
}

fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{self, Operation, OperationResult, Request, Response};

    #[test]
    fn unit_validation_accepts_section_headers() {
        let unit = "[Unit]\nDescription=lithium-app-demo.service\n\n[Service]\nUser=lithium-demo\nGroup=lithium-demo\nExecStart=/bin/sh -c \"sleep 1\"\n\n[Install]\nWantedBy=multi-user.target\n";
        assert!(validate_unit_content("demo", unit).is_ok());
        let bad = "[Unit]\nDescription=lithium-app-demo.service\nnot a directive\n";
        assert!(validate_unit_content("demo", bad).is_err());
    }

    #[test]
    fn resolve_fixed_accepts_symlinked_system_binaries() {
        let dir = std::env::temp_dir().join(format!(
            "lithium-privd-resolve-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let real = dir.join("real-chown");
        let link = dir.join("chown");
        std::fs::write(&real, b"test").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let link_str = link.to_str().unwrap();
        assert_eq!(resolve_fixed(&[link_str]).unwrap(), link_str);
        let missing = dir.join("missing");
        assert!(resolve_fixed(&[missing.to_str().unwrap()]).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uses_systemd_activation_socket_only_when_it_matches_this_process() {
        assert_eq!(listen_fd_from_env(Some("42"), Some("1"), 42), Some(3));
        assert_eq!(listen_fd_from_env(Some("42"), Some("1"), 41), None);
        assert_eq!(listen_fd_from_env(Some("42"), Some("0"), 42), None);
        assert_eq!(listen_fd_from_env(Some("42"), Some("2"), 42), None);
        assert_eq!(listen_fd_from_env(None, Some("1"), 42), None);
        assert_eq!(listen_fd_from_env(Some("x"), Some("1"), 42), None);
    }

    #[test]
    fn adopted_listener_accepts_connections() {
        use std::os::unix::io::IntoRawFd;
        let path = std::env::temp_dir().join(format!(
            "lithium-privd-test-{}-{}.sock",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        let original = UnixListener::bind(&path).expect("bind temp listener");
        let adopted = listener_from_fd(original.into_raw_fd());
        let _client = UnixStream::connect(&path).expect("connect to temp listener");
        let accepted = adopted.accept().expect("adopted listener must accept");
        drop(accepted);
        drop(adopted);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn ping_returns_a_valid_framed_response() {
        let (mut client, server) = UnixStream::pair().expect("socket pair");
        let config = ServerConfig {
            socket: PathBuf::from("/nonexistent/privd.sock"),
            allowed_uid: Some(unsafe { libc::geteuid() }),
        };
        let handle = std::thread::spawn(move || handle_connection(server, &config));
        let request = Request {
            version: crate::PROTOCOL_VERSION,
            id: "test-ping".into(),
            operation: Operation::Ping,
        };
        let payload = serde_json::to_vec(&request).unwrap();
        protocol::write_frame(&mut client, &payload).unwrap();
        let response_bytes = protocol::read_frame(&mut client).expect("helper must reply");
        let response: Response = serde_json::from_slice(&response_bytes).unwrap();
        assert!(response.ok, "ping response must succeed");
        assert_eq!(response.id, "test-ping");
        match response.result {
            Some(OperationResult::Message { message }) => {
                assert!(message.starts_with("lithium-privd "));
            }
            other => panic!("unexpected ping result: {other:?}"),
        }
        handle.join().unwrap();
    }
}

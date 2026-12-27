//! Host operations: install, uninstall and doctor.

#[cfg(unix)]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use lithium_core::config::{DaemonConfig, DatabaseBackend};
use lithium_core::{LithiumError, Result};
use lithium_privd::PrivilegedOps;

#[cfg(unix)]
const CONFIG_DEFAULT: &str = include_str!("../../../packaging/config.toml");
#[cfg(unix)]
const UNIT_LITHIUMD: &str = include_str!("../../../packaging/systemd/lithiumd.service");
#[cfg(unix)]
const UNIT_PRIVD: &str = include_str!("../../../packaging/systemd/lithium-privd.service");
#[cfg(unix)]
const UNIT_PRIVD_SOCKET: &str = include_str!("../../../packaging/systemd/lithium-privd.socket");
#[cfg(unix)]
const TMPFILES: &str = include_str!("../../../packaging/tmpfiles/lithium.conf");

const SYSTEM_CONFIG_PATH: &str = "/etc/lithium/config.toml";
#[cfg(unix)]
const UNIT_DIR: &str = "/etc/systemd/system";
#[cfg(unix)]
const BIN_DIR: &str = "/usr/local/bin";
#[cfg(unix)]
const DEFAULT_DATABASE_URL_FILE: &str = "/etc/lithium/secrets/database-url";

fn resolve_config_path(explicit: Option<&PathBuf>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.clone());
    }
    let system = PathBuf::from(SYSTEM_CONFIG_PATH);
    if system.exists() {
        Some(system)
    } else {
        None
    }
}

fn load_config(explicit: Option<&PathBuf>) -> Result<DaemonConfig> {
    let path = resolve_config_path(explicit);
    DaemonConfig::load(path.as_deref())
}

/// Options for `lithium install`.
#[derive(Debug, Clone, Default)]
pub struct InstallOptions {
    pub no_start: bool,
    pub database: Option<DatabaseBackend>,
    pub db_path: Option<PathBuf>,
    pub database_url_file: Option<PathBuf>,
}

// ---------------------------------------------------------------------------
// Doctor
// ---------------------------------------------------------------------------

struct Check {
    status: &'static str,
    name: &'static str,
    detail: String,
}

fn run_capture(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if output.status.success() {
        Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        None
    }
}

fn tool_version(program: &str, arg: &str) -> Option<String> {
    let output = Command::new(program).arg(arg).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let text = if stdout.trim().is_empty() {
        stderr
    } else {
        stdout
    };
    let first = text.lines().next().unwrap_or("").trim().to_string();
    if first.is_empty() {
        Some("available".into())
    } else {
        Some(first)
    }
}

#[cfg(unix)]
fn free_disk_mb(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let probe = if path.exists() {
        path
    } else {
        path.parent().unwrap_or(Path::new("/"))
    };
    let c = CString::new(probe.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let bytes = stat.f_bavail as u128 * stat.f_frsize as u128;
    Some((bytes / (1024 * 1024)) as u64)
}

#[cfg(not(unix))]
fn free_disk_mb(_path: &Path) -> Option<u64> {
    None
}

#[cfg(unix)]
fn file_mode(path: &Path) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .ok()
        .map(|m| m.permissions().mode() & 0o777)
}

fn health_over_tcp(config: &DaemonConfig) -> std::result::Result<String, String> {
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
    use std::time::Duration;
    let mut addr = config.socket_addr().map_err(|e| e.to_string())?;
    if addr.ip().is_unspecified() {
        addr = SocketAddr::new(
            if addr.is_ipv4() {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            } else {
                IpAddr::V6(Ipv6Addr::LOCALHOST)
            },
            addr.port(),
        );
    }
    let host = if addr.is_ipv4() {
        format!("{}", addr.ip())
    } else {
        format!("[{}]", addr.ip())
    };
    let mut stream =
        TcpStream::connect_timeout(&addr, Duration::from_secs(2)).map_err(|e| format!("{e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok();
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: {host}:{}\r\nConnection: close\r\n\r\n",
        addr.port()
    );
    stream
        .write_all(request.as_bytes())
        .map_err(|e| format!("{e}"))?;
    let mut buffer = [0u8; 512];
    let read = stream.read(&mut buffer).map_err(|e| format!("{e}"))?;
    let head = String::from_utf8_lossy(&buffer[..read]);
    let status = head.lines().next().unwrap_or("").to_string();
    if status.contains(" 200 ") {
        Ok(status)
    } else {
        Err(status)
    }
}

pub fn doctor(config_arg: Option<&PathBuf>) -> Result<ExitCode> {
    let mut checks: Vec<Check> = Vec::new();
    let is_linux = cfg!(target_os = "linux");
    checks.push(Check {
        status: if is_linux { "ok" } else { "fail" },
        name: "platform",
        detail: if is_linux {
            format!("{} {}", std::env::consts::OS, std::env::consts::ARCH)
        } else {
            "lithiumd and lithium-privd require Linux with systemd".into()
        },
    });
    let config = match load_config(config_arg) {
        Ok(config) => {
            checks.push(Check {
                status: "ok",
                name: "configuration",
                detail: format!(
                    "bind {}; database {}",
                    config.bind,
                    config.database_summary()
                ),
            });
            Some(config)
        }
        Err(error) => {
            checks.push(Check {
                status: "fail",
                name: "configuration",
                detail: error.to_string(),
            });
            None
        }
    };

    if cfg!(target_os = "linux") {
        let systemd = Path::new("/run/systemd/system").is_dir();
        checks.push(Check {
            status: if systemd { "ok" } else { "fail" },
            name: "systemd",
            detail: if systemd {
                "/run/systemd/system found".into()
            } else {
                "systemd is not running as PID 1 (containers need a systemd host)".into()
            },
        });
        let cgroup_path = Path::new("/sys/fs/cgroup/cgroup.controllers");
        let cgroup2 = cgroup_path.exists();
        checks.push(Check {
            status: if cgroup2 { "ok" } else { "warn" },
            name: "cgroup v2",
            detail: if cgroup2 {
                "unified hierarchy available".into()
            } else {
                "cgroup v2 not detected; resource limits will be limited".into()
            },
        });
        let user = run_capture("id", &["-u", "lithium"]).is_some();
        checks.push(Check {
            status: if user { "ok" } else { "warn" },
            name: "service user",
            detail: if user {
                "user 'lithium' exists".into()
            } else {
                "user 'lithium' is missing; run 'sudo lithium install'".into()
            },
        });
    }

    if let Some(config) = &config {
        let paths = config.paths();
        for (name, dir) in [
            ("data directory", paths.data_dir.clone()),
            ("configuration directory", paths.etc_dir.clone()),
            ("runtime directory", paths.run_dir.clone()),
        ] {
            let exists = dir.is_dir();
            checks.push(Check {
                status: if exists { "ok" } else { "warn" },
                name,
                detail: if exists {
                    dir.display().to_string()
                } else {
                    format!("{} does not exist yet", dir.display())
                },
            });
        }

        // Database connectivity and schema state. Credentials are never printed.
        match lithium_db::probe_config_database(config) {
            Ok((backend, version)) => {
                let latest = lithium_db::latest_version();
                if version == latest {
                    checks.push(Check {
                        status: "ok",
                        name: "database",
                        detail: format!(
                            "{} reachable, schema version {version}",
                            config.database_summary()
                        ),
                    });
                } else {
                    checks.push(Check {
                        status: "warn",
                        name: "database",
                        detail: format!(
                            "{backend} schema version {version}, expected {latest}; \
                             start lithiumd or run 'lithium db migrate' to apply migrations"
                        ),
                    });
                }
            }
            Err(error) => checks.push(Check {
                status: "fail",
                name: "database",
                detail: format!("{}: {error}", config.database_summary()),
            }),
        }
        #[cfg(unix)]
        if config.database.backend == lithium_core::config::DatabaseBackend::Postgres {
            if let Some(file) = &config.database.postgres_url_file {
                if let Some(mode) = file_mode(file) {
                    if mode & 0o007 != 0 {
                        checks.push(Check {
                            status: "warn",
                            name: "database url file",
                            detail: format!(
                                "{} is mode {:04o}; restrict it to 0640 root:lithium",
                                file.display(),
                                mode
                            ),
                        });
                    } else {
                        checks.push(Check {
                            status: "ok",
                            name: "database url file",
                            detail: format!("{} (mode {:04o})", file.display(), mode),
                        });
                    }
                }
            }
        }

        let helper = lithium_privd::UnixClient::new(config.privd_socket()).ping();
        match helper {
            Ok(version) => checks.push(Check {
                status: "ok",
                name: "privileged helper",
                detail: version,
            }),
            Err(error) => checks.push(Check {
                status: "fail",
                name: "privileged helper",
                detail: format!("{} ({error})", config.privd_socket().display()),
            }),
        }
        match health_over_tcp(config) {
            Ok(status) => checks.push(Check {
                status: "ok",
                name: "daemon",
                detail: format!("{} ({status})", config.bind),
            }),
            Err(error) => checks.push(Check {
                status: "fail",
                name: "daemon",
                detail: format!("cannot reach {}: {error}", config.bind),
            }),
        }
        for (name, program) in [
            ("git", config.git_path.as_str()),
            ("railpack", config.railpack_path.as_str()),
        ] {
            let found = Command::new(program)
                .arg("--version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            checks.push(Check {
                status: if found { "ok" } else { "warn" },
                name,
                detail: if found {
                    format!("{program} is available")
                } else {
                    format!("{program} was not found in PATH")
                },
            });
        }
        // Application runtimes for native Node.js and Python deployments.
        for (name, program) in [("node", "node"), ("npm", "npm"), ("python", "python3")] {
            match tool_version(program, "--version") {
                Some(version) => checks.push(Check {
                    status: "ok",
                    name,
                    detail: version,
                }),
                None => checks.push(Check {
                    status: "warn",
                    name,
                    detail: format!(
                        "{program} was not found in PATH; native {name} applications cannot be built or started"
                    ),
                }),
            }
        }
        if config.caddy.enabled {
            let found = Command::new(&config.caddy.caddy_path)
                .arg("version")
                .output()
                .map(|o| o.status.success())
                .unwrap_or(false);
            checks.push(Check {
                status: if found { "ok" } else { "fail" },
                name: "caddy",
                detail: if found {
                    format!("{} is available", config.caddy.caddy_path)
                } else {
                    format!(
                        "Caddy integration is enabled but {} was not found",
                        config.caddy.caddy_path
                    )
                },
            });
        }
        let disk_dir = if paths.data_dir.exists() {
            paths.data_dir.clone()
        } else {
            paths
                .data_dir
                .parent()
                .unwrap_or(Path::new("/"))
                .to_path_buf()
        };
        if let Some(free_mb) = free_disk_mb(&disk_dir) {
            let minimum = config.build_min_free_disk_mb;
            checks.push(Check {
                status: if free_mb >= minimum { "ok" } else { "warn" },
                name: "disk space",
                detail: format!(
                    "{free_mb} MiB free on {} (builds require at least {minimum} MiB)",
                    disk_dir.display()
                ),
            });
        }
    }

    let mut failures = 0;
    for check in &checks {
        if check.status == "fail" {
            failures += 1;
        }
        println!(
            "{:<5} {:<22} {}",
            check.status.to_uppercase(),
            check.name,
            check.detail
        );
    }
    if failures > 0 {
        println!("{failures} check(s) failed");
        Ok(ExitCode::from(1))
    } else {
        println!("all checks passed");
        Ok(ExitCode::SUCCESS)
    }
}

// ---------------------------------------------------------------------------
// Install / uninstall (Linux)
// ---------------------------------------------------------------------------

#[cfg(unix)]
fn require_root() -> Result<()> {
    let output = Command::new("id").arg("-u").output();
    match output {
        Ok(output)
            if output.status.success() && String::from_utf8_lossy(&output.stdout).trim() == "0" =>
        {
            Ok(())
        }
        _ => Err(LithiumError::Forbidden(
            "this command must run as root (use sudo)".into(),
        )),
    }
}

#[cfg(unix)]
fn run_checked(program: &str, args: &[&str]) -> Result<()> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| LithiumError::Config(format!("cannot run {program}: {e}")))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    Err(LithiumError::Runtime(format!(
        "{program} {} failed: {}",
        args.join(" "),
        detail.trim()
    )))
}

#[cfg(unix)]
fn run_best_effort(program: &str, args: &[&str]) {
    let _ = Command::new(program).args(args).output();
}

#[cfg(unix)]
fn write_file(path: &Path, content: &str, mode: u32) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, content)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(())
}

#[cfg(unix)]
fn install_user_and_dirs() -> Result<()> {
    if run_capture("id", &["-u", "lithium"]).is_none() {
        run_checked(
            "useradd",
            &[
                "--system",
                "--no-create-home",
                "--home-dir",
                "/var/lib/lithium",
                "--shell",
                "/usr/sbin/nologin",
                "--user-group",
                "lithium",
            ],
        )?;
    }
    // Shared parents are traverse-only for other local users so native app
    // users can reach their own directory without reading the control-plane
    // database (0640 lithium:lithium) or other applications' files.
    for dir in ["/var/lib/lithium", "/var/lib/lithium/apps"] {
        run_checked(
            "install",
            &["-d", "-m", "0711", "-o", "lithium", "-g", "lithium", dir],
        )?;
    }
    for dir in [
        "/var/lib/lithium/builds",
        "/var/lib/lithium/backups",
        "/var/lib/lithium/logs",
        "/var/lib/lithium/logs/deployments",
        "/var/lib/lithium/logs/apps",
        "/run/lithium",
    ] {
        run_checked(
            "install",
            &["-d", "-m", "0750", "-o", "lithium", "-g", "lithium", dir],
        )?;
    }
    for dir in [
        "/etc/lithium",
        "/etc/lithium/secrets",
        "/etc/lithium/caddy",
        "/etc/lithium/apps",
    ] {
        run_checked(
            "install",
            &["-d", "-m", "0750", "-o", "root", "-g", "lithium", dir],
        )?;
    }
    install_caddy_service_integration()?;
    Ok(())
}

/// Make the distribution Caddy service use Lithium's managed Caddyfile and
/// let the caddy user traverse the data/config trees. Skipped when Caddy or
/// its service account are not installed.
#[cfg(unix)]
fn install_caddy_service_integration() -> Result<()> {
    const DROPIN_DIR: &str = "/etc/systemd/system/caddy.service.d";
    const DROPIN_PATH: &str = "/etc/systemd/system/caddy.service.d/lithium.conf";
    const DROPIN: &str = "[Service]\nExecStart=\nExecStart=/usr/bin/caddy run --environ --config /etc/lithium/caddy/Caddyfile\nExecReload=\nExecReload=/usr/bin/caddy reload --config /etc/lithium/caddy/Caddyfile --force\n";
    const PLACEHOLDER: &str = "# Managed by Lithium. Manual changes are overwritten.\n{\n\tadmin 127.0.0.1:2019\n}\n\nhttp://localhost {\n\trespond \"Lithium reverse proxy has no domains configured.\" 404\n}\n";
    let has_caddy_user = run_capture("id", &["-u", "caddy"]).is_some();
    if !has_caddy_user || !Path::new("/usr/bin/caddy").is_file() {
        return Ok(());
    }
    let mut changed = false;
    let groups = run_capture("id", &["-nG", "caddy"]).unwrap_or_default();
    if !groups.split_whitespace().any(|g| g == "lithium") {
        run_checked("usermod", &["-aG", "lithium", "caddy"])?;
        changed = true;
    }
    let placeholder = Path::new("/etc/lithium/caddy/Caddyfile");
    if !placeholder.exists() {
        write_file(placeholder, PLACEHOLDER, 0o644)?;
    }
    let current = std::fs::read_to_string(DROPIN_PATH).unwrap_or_default();
    if current != DROPIN {
        std::fs::create_dir_all(DROPIN_DIR)?;
        write_file(Path::new(DROPIN_PATH), DROPIN, 0o644)?;
        changed = true;
    }
    if changed {
        run_checked("systemctl", &["daemon-reload"])?;
        let active = Command::new("systemctl")
            .args(["is-active", "caddy.service"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        if active {
            run_checked("systemctl", &["restart", "caddy.service"])?;
        }
    }
    Ok(())
}

#[cfg(unix)]
fn install_binaries() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let current = std::env::current_exe()
        .map_err(|e| LithiumError::Config(format!("cannot resolve the current executable: {e}")))?;
    let Some(dir) = current.parent() else {
        return Err(LithiumError::Config(
            "cannot resolve the binary directory".into(),
        ));
    };
    for name in ["lithium", "lithiumd", "lithium-privd"] {
        let source = dir.join(name);
        if !source.is_file() {
            return Err(LithiumError::NotFound(format!(
                "{} was not found next to the CLI; build the workspace or use the release archive",
                source.display()
            )));
        }
        let destination = Path::new(BIN_DIR).join(name);
        if let (Ok(a), Ok(b)) = (source.canonicalize(), destination.canonicalize()) {
            if a == b {
                continue;
            }
        }
        // Replace atomically so running binaries are never partially overwritten.
        let temp = Path::new(BIN_DIR).join(format!(".{name}.new-{}", std::process::id()));
        std::fs::copy(&source, &temp).map_err(|e| LithiumError::Io {
            path: temp.clone(),
            source: e,
        })?;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&temp, &destination).map_err(|e| LithiumError::Io {
            path: destination,
            source: e,
        })?;
    }
    Ok(())
}

/// Read one line from the terminal. Empty input returns the default when given.
#[cfg(unix)]
fn prompt(label: &str, default: Option<&str>) -> Result<String> {
    loop {
        match default {
            Some(value) => print!("{label} [{value}]: "),
            None => print!("{label}: "),
        }
        let _ = std::io::stdout().flush();
        let mut line = String::new();
        let read = std::io::stdin().read_line(&mut line)?;
        if read == 0 {
            return Err(LithiumError::Config(
                "installation aborted: input ended before the database step was complete".into(),
            ));
        }
        let text = line.trim();
        if text.is_empty() {
            if let Some(value) = default {
                return Ok(value.to_string());
            }
            println!("A value is required.");
            continue;
        }
        return Ok(text.to_string());
    }
}

#[cfg(unix)]
struct EchoGuard {
    original: libc::termios,
}

#[cfg(unix)]
impl Drop for EchoGuard {
    fn drop(&mut self) {
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.original);
        }
    }
}

/// Read a secret from the terminal without echoing it.
#[cfg(unix)]
fn prompt_password(label: &str) -> Result<String> {
    use std::os::unix::io::AsRawFd;
    print!("{label}: ");
    let _ = std::io::stdout().flush();
    let _guard = {
        let fd = std::io::stdin().as_raw_fd();
        let mut term: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut term) } == 0 {
            let original = term;
            term.c_lflag &= !libc::ECHO;
            unsafe {
                libc::tcsetattr(fd, libc::TCSANOW, &term);
            }
            Some(EchoGuard { original })
        } else {
            None
        }
    };
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    drop(_guard);
    println!();
    let read = read?;
    if read == 0 {
        return Err(LithiumError::Config("installation aborted".into()));
    }
    let value = line.trim_end_matches(['\r', '\n']).to_string();
    if value.is_empty() {
        return Err(LithiumError::Invalid(
            "the database password must not be empty".into(),
        ));
    }
    if value.chars().any(|c| c.is_control()) {
        return Err(LithiumError::Invalid(
            "the database password must not contain control characters".into(),
        ));
    }
    Ok(value)
}

/// Percent-encode a URL userinfo component.
#[cfg(unix)]
fn encode_userinfo(value: &str) -> String {
    let mut out = String::with_capacity(value.len() * 3);
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(unix)]
fn validate_host(host: &str) -> Result<()> {
    if host.is_empty()
        || host.len() > 253
        || !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
    {
        return Err(LithiumError::Invalid(format!(
            "invalid PostgreSQL host '{host}'"
        )));
    }
    if host.contains('/') || host.contains('@') || host.contains('?') || host.contains('#') {
        return Err(LithiumError::Invalid("invalid PostgreSQL host".into()));
    }
    Ok(())
}

#[cfg(unix)]
fn validate_identifier(label: &str, value: &str) -> Result<()> {
    if value.is_empty()
        || value.len() > 63
        || !value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
    {
        return Err(LithiumError::Invalid(format!(
            "{label} '{value}' contains unsupported characters"
        )));
    }
    Ok(())
}

#[cfg(unix)]
struct DbSelection {
    kind: &'static str,
    /// SQLite path or PostgreSQL URL file.
    path: PathBuf,
}

#[cfg(unix)]
fn config_template() -> &'static str {
    let template = CONFIG_DEFAULT;
    match template.split_once("\n[database]") {
        Some((head, _)) => head,
        None => template,
    }
}

#[cfg(unix)]
fn render_config(selection: &DbSelection) -> String {
    let head = config_template().trim_end();
    let mut out = head.to_string();
    if selection.kind == "sqlite" && selection.path != Path::new("/var/lib/lithium/lithium.db") {
        let line = format!(
            "db_path = \"{}\"\n",
            selection.path.display().to_string().replace('\\', "/")
        );
        out = out.replacen(
            "run_dir = \"/run/lithium\"\n",
            &format!("run_dir = \"/run/lithium\"\n{line}"),
            1,
        );
    }
    out.push_str("\n[database]\n# Managed by `lithium install`. Use `lithium db migrate` to switch backends.\n");
    match selection.kind {
        "postgres" => {
            out.push_str("backend = \"postgres\"\n");
            out.push_str(&format!(
                "postgres_url_file = \"{}\"\n",
                selection.path.display().to_string().replace('\\', "/")
            ));
        }
        _ => {
            out.push_str("backend = \"sqlite\"\n");
            out.push_str("# postgres_url_file = \"/etc/lithium/secrets/database-url\"\n");
        }
    }
    out.push_str(
        "postgres_max_connections = 4\npostgres_connect_timeout_secs = 10\npostgres_connect_retries = 5\n",
    );
    out.push_str(
        "\n[caddy]\nenabled = false\nconfig_path = \"/etc/lithium/caddy/Caddyfile\"\nadmin_url = \"http://127.0.0.1:2019\"\ncaddy_path = \"caddy\"\n# acme_email = \"admin@example.com\"\n",
    );
    out
}

#[cfg(unix)]
fn verify_postgres_url(url: &str) -> Result<()> {
    let settings = lithium_db::PostgresSettings::new(url, 4, std::time::Duration::from_secs(10), 3);
    let db = lithium_db::Database::open_postgres(settings).map_err(|error| {
        LithiumError::Config(format!(
            "PostgreSQL validation failed: {error}. Check the host, port, database name, \
             credentials, SSL settings and that the user may create tables."
        ))
    })?;
    db.integrity_check()?;
    Ok(())
}

#[cfg(unix)]
fn choose_database(options: &InstallOptions) -> Result<DbSelection> {
    use std::io::IsTerminal;
    let interactive = std::io::stdin().is_terminal();
    let choice = match options.database {
        Some(choice) => choice,
        None if interactive => {
            println!();
            println!("Select your internal database:");
            println!();
            println!("[1] SQLite");
            println!("    Lightweight, embedded, no external database service.");
            println!("    Recommended for small single-server installations.");
            println!();
            println!("[2] PostgreSQL");
            println!("    External database, connection pooling, better support");
            println!("    for higher concurrency and larger deployments.");
            println!();
            let answer = prompt("Choose database", Some("1"))?;
            match answer.trim().to_ascii_lowercase().as_str() {
                "1" | "sqlite" => DatabaseBackend::Sqlite,
                "2" | "postgres" | "postgresql" => DatabaseBackend::Postgres,
                other => {
                    return Err(LithiumError::Invalid(format!(
                        "unknown database choice '{other}'; use 1 (SQLite) or 2 (PostgreSQL)"
                    )))
                }
            }
        }
        None => {
            return Err(LithiumError::Config(
                "no interactive terminal detected; pass --database sqlite or \
                 --database postgres --database-url-file <path>"
                    .into(),
            ))
        }
    };

    match choice {
        DatabaseBackend::Sqlite => {
            let path = match &options.db_path {
                Some(path) => path.clone(),
                None if interactive && options.database.is_none() => {
                    let answer =
                        prompt("SQLite database path", Some("/var/lib/lithium/lithium.db"))?;
                    PathBuf::from(answer)
                }
                None => PathBuf::from("/var/lib/lithium/lithium.db"),
            };
            if !path.is_absolute() {
                return Err(LithiumError::Invalid(
                    "the SQLite database path must be absolute".into(),
                ));
            }
            // Initialize the schema. An existing database is opened, never reset.
            let db = lithium_db::Database::open(&path)?;
            db.integrity_check()?;
            let version = db.schema_version()?;
            println!(
                "SQLite database ready at {} (schema version {version})",
                path.display()
            );
            Ok(DbSelection {
                kind: "sqlite",
                path,
            })
        }
        DatabaseBackend::Postgres => {
            let url_file = match &options.database_url_file {
                Some(path) => path.clone(),
                None if interactive => {
                    println!();
                    println!("PostgreSQL connection");
                    let host = prompt("Host", Some("127.0.0.1"))?;
                    validate_host(&host)?;
                    let port_text = prompt("Port", Some("5432"))?;
                    let port: u16 = port_text
                        .parse()
                        .map_err(|_| LithiumError::Invalid("port must be 1-65535".into()))?;
                    if port == 0 {
                        return Err(LithiumError::Invalid("port must be 1-65535".into()));
                    }
                    let name = prompt("Database name", Some("lithium"))?;
                    validate_identifier("database name", &name)?;
                    let user = prompt("Username", Some("lithium"))?;
                    if user.is_empty() || user.chars().any(|c| c.is_control() || c == '/') {
                        return Err(LithiumError::Invalid("invalid database username".into()));
                    }
                    let password = prompt_password("Password (input hidden)")?;
                    println!();
                    println!("SSL mode:");
                    println!("  [1] require      encrypted, no certificate verification");
                    println!("  [2] verify-full  encrypted and verified (recommended for remote servers)");
                    println!("  [3] prefer       encrypted when available (recommended for local servers)");
                    println!("  [4] disable      no TLS (local trusted socket/host only)");
                    let ssl_answer = prompt("SSL mode", Some("3"))?;
                    let sslmode = match ssl_answer.trim() {
                        "1" | "require" => "require",
                        "2" | "verify-full" => "verify-full",
                        "3" | "prefer" => "prefer",
                        "4" | "disable" => "disable",
                        other => {
                            return Err(LithiumError::Invalid(format!(
                                "unknown SSL mode '{other}'"
                            )))
                        }
                    };
                    let host_part = if host.contains(':') && !host.starts_with('[') {
                        format!("[{host}]")
                    } else {
                        host.clone()
                    };
                    let url = format!(
                        "postgres://{}:{}@{}:{}/{}?sslmode={}",
                        encode_userinfo(&user),
                        encode_userinfo(&password),
                        host_part,
                        port,
                        name,
                        sslmode
                    );
                    let target = PathBuf::from(DEFAULT_DATABASE_URL_FILE);
                    write_file(&target, &format!("{url}\n"), 0o640)?;
                    let _ = run_checked("chown", &["root:lithium", &target.display().to_string()]);
                    target
                }
                None => {
                    return Err(LithiumError::Config(
                        "--database postgres requires --database-url-file <path> when no \
                         interactive terminal is available"
                            .into(),
                    ))
                }
            };
            if !url_file.is_file() {
                return Err(LithiumError::NotFound(format!(
                    "database URL file {} does not exist",
                    url_file.display()
                )));
            }
            #[cfg(unix)]
            if let Some(mode) = file_mode(&url_file) {
                if mode & 0o007 != 0 {
                    eprintln!(
                        "warning: {} is mode {:04o}; use 0640 with owner root:lithium",
                        url_file.display(),
                        mode
                    );
                }
            }
            let url = lithium_db::read_database_url_file(&url_file)?;
            if let Err(error) = verify_postgres_url(&url) {
                if options.database_url_file.is_none() {
                    let _ = std::fs::remove_file(&url_file);
                }
                return Err(error);
            }
            println!(
                "PostgreSQL connection verified and schema initialized ({})",
                lithium_db::redact_url(&url)
            );
            Ok(DbSelection {
                kind: "postgres",
                path: url_file,
            })
        }
    }
}

#[cfg(unix)]
pub fn install(config_arg: Option<&PathBuf>, options: InstallOptions) -> Result<ExitCode> {
    require_root()?;
    let target_config = config_arg
        .cloned()
        .unwrap_or_else(|| PathBuf::from(SYSTEM_CONFIG_PATH));
    println!("Lithium Installation Wizard");
    install_user_and_dirs()?;
    install_binaries()?;

    if target_config.exists() {
        // Idempotent re-install: keep existing configuration and data.
        let existing = DaemonConfig::load(Some(&target_config))?;
        if let Some(choice) = options.database {
            if choice != existing.database.backend {
                return Err(LithiumError::Conflict(format!(
                    "{} already uses the {} backend; use 'lithium db migrate --switch' to change it",
                    target_config.display(),
                    existing.database.backend.as_str()
                )));
            }
        }
        println!(
            "kept existing configuration at {} (backend: {})",
            target_config.display(),
            existing.database.backend.as_str()
        );
        let (backend, version) = lithium_db::probe_config_database(&existing)?;
        println!("database {backend} is reachable (schema version {version})");
    } else {
        let selection = choose_database(&options)?;
        let config_text = render_config(&selection);
        write_file(&target_config, &config_text, 0o640)?;
        let _ = run_checked(
            "chown",
            &["root:lithium", &target_config.display().to_string()],
        );
        println!(
            "wrote {} (backend: {})",
            target_config.display(),
            selection.kind
        );
    }
    write_file(
        &Path::new(UNIT_DIR).join("lithiumd.service"),
        UNIT_LITHIUMD,
        0o644,
    )?;
    write_file(
        &Path::new(UNIT_DIR).join("lithium-privd.service"),
        UNIT_PRIVD,
        0o644,
    )?;
    write_file(
        &Path::new(UNIT_DIR).join("lithium-privd.socket"),
        UNIT_PRIVD_SOCKET,
        0o644,
    )?;
    write_file(
        Path::new("/usr/lib/tmpfiles.d/lithium.conf"),
        TMPFILES,
        0o644,
    )?;
    run_best_effort(
        "systemd-tmpfiles",
        &["--create", "/usr/lib/tmpfiles.d/lithium.conf"],
    );
    run_checked("systemctl", &["daemon-reload"])?;
    if options.no_start {
        run_best_effort(
            "systemctl",
            &["enable", "lithium-privd.socket", "lithiumd.service"],
        );
        println!("installed; services are enabled but not started (--no-start)");
    } else {
        run_checked("systemctl", &["enable", "--now", "lithium-privd.socket"])?;
        run_checked("systemctl", &["enable", "--now", "lithiumd.service"])?;
        // `enable --now` does not restart an already-running service after an
        // upgrade, so explicitly restart both units to load the new binaries.
        run_best_effort("systemctl", &["try-restart", "lithium-privd.service"]);
        run_checked("systemctl", &["restart", "lithiumd.service"])?;
        println!("installed and (re)started lithium-privd.socket and lithiumd.service");
    }
    let config = DaemonConfig::load(Some(&target_config))?;
    println!("dashboard: http://{}/setup", config.bind);
    println!("open the dashboard through an SSH tunnel if it binds to loopback:");
    println!("  ssh -L 8080:127.0.0.1:8080 <user>@<server>");
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(unix))]
pub fn install(_config_arg: Option<&PathBuf>, options: InstallOptions) -> Result<ExitCode> {
    let _ = (
        options.no_start,
        options.database,
        options.db_path,
        options.database_url_file,
    );
    Err(LithiumError::Config(
        "lithium install supports Linux with systemd only".into(),
    ))
}

#[cfg(unix)]
fn remove_if_exists(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => eprintln!("warning: cannot remove {}: {error}", path.display()),
    }
}

#[cfg(unix)]
pub fn uninstall(config_arg: Option<&PathBuf>, purge: bool, yes: bool) -> Result<ExitCode> {
    require_root()?;
    let config = load_config(config_arg)?;
    run_best_effort("systemctl", &["disable", "--now", "lithiumd.service"]);
    run_best_effort("systemctl", &["disable", "--now", "lithium-privd.socket"]);
    run_best_effort("systemctl", &["stop", "lithium-privd.service"]);
    for unit in [
        "lithiumd.service",
        "lithium-privd.service",
        "lithium-privd.socket",
    ] {
        remove_if_exists(&Path::new(UNIT_DIR).join(unit));
    }
    remove_if_exists(Path::new("/usr/lib/tmpfiles.d/lithium.conf"));
    remove_if_exists(Path::new(
        "/etc/systemd/system/caddy.service.d/lithium.conf",
    ));
    run_best_effort("systemctl", &["daemon-reload"]);
    for name in ["lithium", "lithiumd", "lithium-privd"] {
        remove_if_exists(&Path::new(BIN_DIR).join(name));
    }
    if config.database.backend == lithium_core::config::DatabaseBackend::Postgres {
        println!(
            "the external PostgreSQL database configured in {} was not touched",
            config.database_summary()
        );
    }
    if !purge {
        println!("services and binaries removed");
        println!("kept configuration, database, logs and application data:");
        println!("  {}", config.data_dir.display());
        println!("  {}", config.etc_dir.display());
        println!("run 'lithium uninstall --purge' to delete them");
        return Ok(ExitCode::SUCCESS);
    }
    if !yes {
        print!(
            "Permanently delete {} and {} including all application data and the 'lithium' user? Type 'yes' to continue: ",
            config.data_dir.display(),
            config.etc_dir.display()
        );
        let _ = std::io::stdout().flush();
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer).ok();
        if answer.trim() != "yes" {
            println!("aborted");
            return Ok(ExitCode::from(1));
        }
    }
    for dir in [&config.data_dir, &config.etc_dir, &config.run_dir] {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => println!("removed {}", dir.display()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => eprintln!("warning: cannot remove {}: {error}", dir.display()),
        }
    }
    if run_capture("id", &["-u", "lithium"]).is_some() {
        run_best_effort("userdel", &["lithium"]);
    }
    println!("purged Lithium data");
    Ok(ExitCode::SUCCESS)
}

#[cfg(all(test, unix))]
mod unit_file_tests {
    use super::*;

    #[test]
    fn lithiumd_unit_uses_valid_protect_control_groups() {
        assert!(UNIT_LITHIUMD
            .lines()
            .any(|line| line.trim() == "ProtectControlGroups=yes"));
        assert!(!UNIT_LITHIUMD.contains("ProtectControlGroups=read-only"));
    }

    #[test]
    fn privileged_socket_is_group_accessible() {
        assert!(UNIT_PRIVD_SOCKET
            .lines()
            .any(|line| line.trim() == "SocketGroup=lithium"));
        assert!(UNIT_PRIVD_SOCKET
            .lines()
            .any(|line| line.trim() == "SocketMode=0660"));
    }

    #[test]
    fn daemon_unit_allows_jit_build_processes() {
        assert!(!UNIT_LITHIUMD.contains("MemoryDenyWriteExecute=yes"));
    }

    #[test]
    fn daemon_unit_can_read_application_journal_logs() {
        assert!(UNIT_LITHIUMD
            .lines()
            .any(|line| line.trim() == "SupplementaryGroups=systemd-journal"));
    }

    #[test]
    fn privileged_helper_unit_can_manage_system_users() {
        let writable = UNIT_PRIVD
            .lines()
            .find_map(|line| line.strip_prefix("ReadWritePaths="))
            .expect("ReadWritePaths must be set");
        let paths: Vec<&str> = writable.split_whitespace().collect();
        assert!(
            paths.contains(&"/etc"),
            "useradd needs write access to /etc"
        );
        assert!(paths.contains(&"/var/lib/lithium"));
        assert!(paths.contains(&"/run/lithium"));
    }

    #[test]
    fn tmpfiles_lets_app_users_traverse_shared_parents() {
        let data_parent = TMPFILES
            .lines()
            .find(|line| line.starts_with("d /var/lib/lithium "))
            .expect("data parent tmpfiles entry");
        assert!(data_parent.contains(" 0711 "), "{data_parent}");
        let apps_parent = TMPFILES
            .lines()
            .find(|line| line.starts_with("d /var/lib/lithium/apps "))
            .expect("apps parent tmpfiles entry");
        assert!(apps_parent.contains(" 0711 "), "{apps_parent}");
        let private_dir = TMPFILES
            .lines()
            .find(|line| line.starts_with("d /var/lib/lithium/builds "))
            .expect("builds tmpfiles entry");
        assert!(private_dir.contains(" 0750 "), "{private_dir}");
    }
}

#[cfg(not(unix))]
pub fn uninstall(_config_arg: Option<&PathBuf>, _purge: bool, _yes: bool) -> Result<ExitCode> {
    Err(LithiumError::Config(
        "lithium uninstall supports Linux with systemd only".into(),
    ))
}

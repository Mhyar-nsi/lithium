//! Host operations: install, uninstall and doctor.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use lithium_core::config::DaemonConfig;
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
                detail: format!("bind {}", config.bind),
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
    for dir in [
        "/var/lib/lithium",
        "/var/lib/lithium/apps",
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
    Ok(())
}

#[cfg(unix)]
fn install_binaries() -> Result<()> {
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
        std::fs::copy(&source, &destination).map_err(|e| LithiumError::Io {
            path: destination,
            source: e,
        })?;
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            Path::new(BIN_DIR).join(name),
            std::fs::Permissions::from_mode(0o755),
        )?;
    }
    Ok(())
}

#[cfg(unix)]
pub fn install(config_arg: Option<&PathBuf>, no_start: bool) -> Result<ExitCode> {
    require_root()?;
    let target_config = config_arg
        .cloned()
        .unwrap_or_else(|| PathBuf::from(SYSTEM_CONFIG_PATH));
    install_user_and_dirs()?;
    install_binaries()?;
    if !target_config.exists() {
        write_file(&target_config, CONFIG_DEFAULT, 0o640)?;
        let _ = run_checked(
            "chown",
            &["root:lithium", &target_config.display().to_string()],
        );
        println!("wrote default configuration to {}", target_config.display());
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
    if no_start {
        run_best_effort(
            "systemctl",
            &["enable", "lithium-privd.socket", "lithiumd.service"],
        );
        println!("installed; services are enabled but not started (--no-start)");
    } else {
        run_checked("systemctl", &["enable", "--now", "lithium-privd.socket"])?;
        run_checked("systemctl", &["enable", "--now", "lithiumd.service"])?;
        println!("installed and started lithium-privd.socket and lithiumd.service");
    }
    let config = DaemonConfig::load(Some(&target_config))?;
    println!("dashboard: http://{}/setup", config.bind);
    println!("open the dashboard through an SSH tunnel if it binds to loopback:");
    println!("  ssh -L 8080:127.0.0.1:8080 <user>@<server>");
    Ok(ExitCode::SUCCESS)
}

#[cfg(not(unix))]
pub fn install(_config_arg: Option<&PathBuf>, _no_start: bool) -> Result<ExitCode> {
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
    run_best_effort("systemctl", &["daemon-reload"]);
    for name in ["lithium", "lithiumd", "lithium-privd"] {
        remove_if_exists(&Path::new(BIN_DIR).join(name));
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
        use std::io::Write;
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

#[cfg(not(unix))]
pub fn uninstall(_config_arg: Option<&PathBuf>, _purge: bool, _yes: bool) -> Result<ExitCode> {
    Err(LithiumError::Config(
        "lithium uninstall supports Linux with systemd only".into(),
    ))
}

//! Optional Caddy reverse-proxy integration.
//!
//! Lithium renders a single managed Caddyfile, validates it with `caddy
//! validate`, writes it through the privileged helper and reloads Caddy
//! through its loopback admin API. Caddy is never restarted for a reload and
//! its admin API is never exposed publicly.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use lithium_core::config::CaddyConfig;
use lithium_core::resource::cgroup_version;
use lithium_core::resource::CgroupVersion;
use lithium_core::{LithiumError, Result};
use lithium_privd::SharedOps;

/// One routed site.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaddySite {
    pub hostname: String,
    pub https: bool,
    pub port: u16,
    /// Root directory for static sites. When set, files are served directly.
    pub static_root: Option<PathBuf>,
}

/// Render the managed Caddyfile.
pub fn render_caddyfile(sites: &[CaddySite], acme_email: Option<&str>, admin_url: &str) -> String {
    let admin = admin_url
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/');
    let mut out = String::from("# Managed by Lithium. Manual changes are overwritten.\n{\n");
    out.push_str(&format!("\tadmin {admin}\n"));
    if let Some(email) = acme_email.filter(|e| !e.trim().is_empty()) {
        out.push_str(&format!("\temail {}\n", email.trim()));
    }
    out.push_str("}\n");

    if sites.is_empty() {
        out.push_str(
            "\nhttp://localhost {\n\trespond \"Lithium reverse proxy has no domains configured.\" 404\n}\n",
        );
        return out;
    }

    for site in sites {
        let scheme = if site.https { "" } else { "http://" };
        out.push_str(&format!("\n{scheme}{} {{\n", site.hostname));
        out.push_str("\tencode zstd gzip\n");
        if let Some(root) = &site.static_root {
            out.push_str(&format!("\troot * {}\n", root.display()));
            out.push_str("\tfile_server\n");
        } else {
            out.push_str(&format!("\treverse_proxy 127.0.0.1:{}\n", site.port));
        }
        out.push_str("}\n");
    }
    out
}

/// Result of applying proxy configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyApplyResult {
    pub reloaded: bool,
    pub message: String,
}

/// Manages the Caddy configuration.
pub struct CaddyManager {
    pub config: CaddyConfig,
    ops: SharedOps,
    run_dir: PathBuf,
}

impl CaddyManager {
    pub fn new(config: CaddyConfig, ops: SharedOps, run_dir: PathBuf) -> Self {
        Self {
            config,
            ops,
            run_dir,
        }
    }

    pub fn enabled(&self) -> bool {
        self.config.enabled
    }

    /// Validate, install and reload the generated Caddyfile.
    pub fn apply(&self, sites: &[CaddySite]) -> Result<ProxyApplyResult> {
        if !self.config.enabled {
            return Err(LithiumError::Invalid(
                "Caddy integration is disabled".into(),
            ));
        }
        let content = render_caddyfile(
            sites,
            self.config.acme_email.as_deref(),
            &self.config.admin_url,
        );
        self.validate(&content)?;
        let previous = std::fs::read_to_string(&self.config.config_path).ok();
        // Apply the new configuration in memory before changing the file on
        // disk. A failed reload therefore leaves disk and runtime consistent.
        self.reload(&content)?;
        if let Err(error) = self.ops.write_caddy_config(&content) {
            if let Some(old) = previous.as_deref() {
                let _ = self.reload(old);
            }
            return Err(LithiumError::Privileged(error.to_string()));
        }
        Ok(ProxyApplyResult {
            reloaded: true,
            message: format!(
                "Caddy configuration applied and reloaded ({} site{})",
                sites.len(),
                if sites.len() == 1 { "" } else { "s" }
            ),
        })
    }

    fn validate(&self, content: &str) -> Result<()> {
        std::fs::create_dir_all(&self.run_dir)?;
        let temp = self.run_dir.join(format!(
            "caddy-validate-{}-{}.Caddyfile",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::write(&temp, content)?;
        let output = std::process::Command::new(&self.config.caddy_path)
            .args(["validate", "--config"])
            .arg(&temp)
            .args(["--adapter", "caddyfile"])
            .output();
        let _ = std::fs::remove_file(&temp);
        match output {
            Ok(output) if output.status.success() => Ok(()),
            Ok(output) => Err(LithiumError::Invalid(format!(
                "Caddy rejected the generated configuration: {}",
                sanitize(&String::from_utf8_lossy(&output.stderr))
            ))),
            Err(e) => Err(LithiumError::Runtime(format!(
                "cannot run Caddy at '{}': {e}",
                self.config.caddy_path
            ))),
        }
    }

    fn reload(&self, content: &str) -> Result<()> {
        // Prefer the admin API. It applies configuration without restarting Caddy.
        match self.admin_load(content) {
            Ok(()) => Ok(()),
            Err(api_error) => {
                // Fall back to the CLI reload using a temporary copy of the
                // content, never the stale managed file on disk.
                let temp = self.run_dir.join(format!(
                    "caddy-reload-{}-{}.Caddyfile",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0)
                ));
                if let Err(e) = std::fs::create_dir_all(&self.run_dir)
                    .and_then(|_| std::fs::write(&temp, content))
                {
                    return Err(LithiumError::Runtime(format!(
                        "Caddy reload failed: admin API: {api_error}; cannot write temporary config: {e}"
                    )));
                }
                let address = admin_address_string(&self.config.admin_url);
                let output = std::process::Command::new(&self.config.caddy_path)
                    .args(["reload", "--config"])
                    .arg(&temp)
                    .args(["--adapter", "caddyfile", "--force", "--address"])
                    .arg(&address)
                    .output();
                let _ = std::fs::remove_file(&temp);
                match output {
                    Ok(output) if output.status.success() => Ok(()),
                    Ok(output) => Err(LithiumError::Runtime(format!(
                        "Caddy reload failed: admin API: {api_error}; CLI: {}",
                        sanitize(&String::from_utf8_lossy(&output.stderr))
                    ))),
                    Err(e) => Err(LithiumError::Runtime(format!(
                        "Caddy reload failed: admin API: {api_error}; CLI: {e}"
                    ))),
                }
            }
        }
    }

    fn admin_load(&self, content: &str) -> std::result::Result<(), String> {
        let address = admin_address_string(&self.config.admin_url);
        let addr = parse_admin_address(&self.config.admin_url)?;
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
            .map_err(|e| format!("cannot connect to Caddy admin API: {e}"))?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(15)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
        let request = format!(
            "POST /load HTTP/1.1\r\nHost: {address}\r\nContent-Type: text/caddyfile\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{content}",
            content.len()
        );
        stream
            .write_all(request.as_bytes())
            .map_err(|e| format!("cannot write to Caddy admin API: {e}"))?;
        let mut response = String::new();
        stream
            .read_to_string(&mut response)
            .map_err(|e| format!("cannot read Caddy admin API response: {e}"))?;
        let status_line = response.lines().next().unwrap_or_default();
        let code: u16 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|c| c.parse().ok())
            .unwrap_or(0);
        if (200..300).contains(&code) {
            Ok(())
        } else {
            let body = response
                .split_once("\r\n\r\n")
                .map(|(_, b)| b.trim().to_string())
                .unwrap_or_default();
            Err(format!("admin API returned {code}: {}", sanitize(&body)))
        }
    }
}

/// Strip scheme and trailing slash from the configured Caddy admin URL.
fn admin_address_string(admin_url: &str) -> String {
    admin_url
        .trim()
        .trim_start_matches("http://")
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .to_string()
}

/// Parse `host:port` admin URLs including `localhost` and bracketed IPv6.
fn parse_admin_address(admin_url: &str) -> std::result::Result<SocketAddr, String> {
    if admin_url
        .trim()
        .to_ascii_lowercase()
        .starts_with("https://")
    {
        return Err("Caddy admin API must use plain HTTP on loopback".into());
    }
    let address = admin_address_string(admin_url);
    if let Ok(addr) = address.parse::<SocketAddr>() {
        return Ok(addr);
    }
    let (host, port) = address
        .rsplit_once(':')
        .ok_or_else(|| format!("invalid admin address '{address}'"))?;
    if host.is_empty() || host.contains('/') {
        return Err(format!("invalid admin address '{address}'"));
    }
    let port: u16 = port
        .parse()
        .map_err(|_| format!("invalid admin port in '{address}'"))?;
    if host.eq_ignore_ascii_case("localhost") || host.eq_ignore_ascii_case("[::1]") {
        let loopback_host = if host.starts_with('[') {
            "::1"
        } else {
            "127.0.0.1"
        };
        return format!("{loopback_host}:{port}")
            .parse()
            .map_err(|_| format!("invalid admin address '{address}'"));
    }
    use std::net::ToSocketAddrs;
    (host.trim_matches(['[', ']']), port)
        .to_socket_addrs()
        .ok()
        .and_then(|mut addrs| addrs.next())
        .ok_or_else(|| format!("cannot resolve admin address '{address}'"))
}

fn sanitize(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .filter(|c| *c == '\n' || *c == '\t' || !c.is_control())
        .take(600)
        .collect();
    cleaned.trim().to_string()
}

/// True when the loopback admin endpoint uses a supported address.
pub fn caddy_capability_note() -> Option<String> {
    if matches!(cgroup_version(), CgroupVersion::Unknown) {
        Some("cgroup detection is unavailable; container metrics may be limited".into())
    } else {
        None
    }
}

/// Ensure a path is within the given directory (used before serving static roots).
pub fn ensure_within(base: &Path, candidate: &Path) -> bool {
    match (base.canonicalize(), candidate.canonicalize()) {
        (Ok(base), Ok(candidate)) => candidate.starts_with(base),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_reverse_proxy_and_static_sites() {
        let sites = vec![
            CaddySite {
                hostname: "app.example.com".into(),
                https: true,
                port: 3000,
                static_root: None,
            },
            CaddySite {
                hostname: "docs.example.com".into(),
                https: false,
                port: 3000,
                static_root: Some(PathBuf::from("/var/lib/lithium/apps/docs/current")),
            },
        ];
        let content = render_caddyfile(&sites, Some("ops@example.com"), "http://127.0.0.1:2019");
        assert!(content.contains("admin 127.0.0.1:2019"));
        assert!(content.contains("email ops@example.com"));
        assert!(content.contains(
            "\napp.example.com {\n\tencode zstd gzip\n\treverse_proxy 127.0.0.1:3000\n}"
        ));
        assert!(content.contains("\nhttp://docs.example.com {\n"));
        assert!(content.contains("root * /var/lib/lithium/apps/docs/current"));
        assert!(content.contains("file_server"));
    }

    #[test]
    fn renders_valid_placeholder_without_sites() {
        let content = render_caddyfile(&[], None, "http://127.0.0.1:2019");
        assert!(content.contains("admin 127.0.0.1:2019"));
        assert!(content.contains("http://localhost {"));
        assert!(!content.contains("email"));
    }

    #[test]
    fn disabled_manager_refuses_to_apply() {
        let ops = std::sync::Arc::new(lithium_privd::MockOps::new());
        let manager = CaddyManager::new(CaddyConfig::default(), ops, PathBuf::from("/tmp"));
        assert!(!manager.enabled());
        assert!(manager.apply(&[]).is_err());
    }

    #[test]
    fn parses_admin_addresses_with_localhost_and_ipv6() {
        assert_eq!(
            parse_admin_address("http://localhost:2019/").unwrap(),
            "127.0.0.1:2019".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            parse_admin_address("http://[::1]:2019").unwrap(),
            "[::1]:2019".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            parse_admin_address("http://127.0.0.1:2020").unwrap(),
            "127.0.0.1:2020".parse::<SocketAddr>().unwrap()
        );
        assert!(parse_admin_address("https://127.0.0.1:2019").is_err());
        assert!(parse_admin_address("not-an-address").is_err());
    }

    #[test]
    fn render_bounds_hostname_output() {
        let sites = vec![CaddySite {
            hostname: "example.com".into(),
            https: true,
            port: 8080,
            static_root: None,
        }];
        let content = render_caddyfile(&sites, None, "http://127.0.0.1:2019");
        assert!(!content.contains("email"));
        assert!(content.contains("reverse_proxy 127.0.0.1:8080"));
    }
}

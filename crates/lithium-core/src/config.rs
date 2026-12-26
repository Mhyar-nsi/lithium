use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{LithiumError, Result};
use crate::paths::LithiumPaths;

/// Default HTTP listen address. Loopback only until explicitly changed.
pub const DEFAULT_BIND: &str = "127.0.0.1:8080";

/// Secret text that never reveals its value through `Debug`.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Access the secret value. Callers must not log or display it.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SecretString {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// Internal control-plane database backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseBackend {
    /// Embedded SQLite database. Recommended for single-node installations.
    #[default]
    Sqlite,
    /// External PostgreSQL server.
    Postgres,
}

impl DatabaseBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "sqlite" | "sqlite3" => Some(Self::Sqlite),
            "postgres" | "postgresql" => Some(Self::Postgres),
            _ => None,
        }
    }
}

/// Database settings for the Lithium control plane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseConfig {
    /// Selected backend. Defaults to SQLite.
    pub backend: DatabaseBackend,
    /// File that contains the PostgreSQL connection URL (mode 0600).
    /// The `LITHIUM_DATABASE_URL` environment variable takes precedence.
    pub postgres_url_file: Option<PathBuf>,
    /// Maximum pooled PostgreSQL connections. Keep this small on small servers.
    pub postgres_max_connections: u32,
    /// PostgreSQL connection timeout in seconds.
    pub postgres_connect_timeout_secs: u64,
    /// Connection attempts with bounded exponential backoff at startup.
    pub postgres_connect_retries: u32,
}

impl Default for DatabaseConfig {
    fn default() -> Self {
        Self {
            backend: DatabaseBackend::Sqlite,
            postgres_url_file: None,
            postgres_max_connections: 4,
            postgres_connect_timeout_secs: 10,
            postgres_connect_retries: 5,
        }
    }
}

/// Daemon and build configuration, loaded from TOML and environment overrides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    /// HTTP listen address for the dashboard and API.
    pub bind: String,
    /// PostgreSQL URL from `LITHIUM_DATABASE_URL`. Never serialized.
    #[serde(skip)]
    pub database_url_override: Option<SecretString>,
    /// Data directory (`/var/lib/lithium` by default).
    pub data_dir: PathBuf,
    /// Configuration directory (`/etc/lithium` by default).
    pub etc_dir: PathBuf,
    /// Runtime directory (`/run/lithium` by default).
    pub run_dir: PathBuf,
    /// Optional SQLite database path. Defaults to `<data_dir>/lithium.db`.
    pub db_path: Option<PathBuf>,
    /// Database backend selection and PostgreSQL settings.
    pub database: DatabaseConfig,
    /// Tokio worker threads. Kept conservative.
    pub worker_threads: usize,
    /// Maximum number of concurrent builds.
    pub build_concurrency: usize,
    /// Default memory limit for a build in MiB.
    pub build_memory_mb: u64,
    /// Default CPU quota for a build as a percentage of one core.
    pub build_cpu_quota_percent: u32,
    /// Default build timeout in seconds.
    pub build_timeout_secs: u64,
    /// Minimum free host memory before a build is scheduled, in MiB.
    pub build_min_free_memory_mb: u64,
    /// Minimum free disk space in the data directory before a build, in MiB.
    pub build_min_free_disk_mb: u64,
    /// Maximum accepted HTTP request body in bytes.
    pub max_body_bytes: usize,
    /// Mark session cookies `Secure`. Required when TLS terminates in front.
    pub cookie_secure: bool,
    /// Public base URL used in generated links and webhook URLs.
    pub public_url: Option<String>,
    /// Allow binding to a non-loopback address.
    pub allow_public_bind: bool,
    /// Session lifetime in hours.
    pub session_hours: u64,
    /// Reverse proxy integration.
    pub caddy: CaddyConfig,
    /// Path to the Railpack executable.
    pub railpack_path: String,
    /// Path to the git executable.
    pub git_path: String,
    /// Log filter directive for lithiumd.
    pub log: String,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            bind: DEFAULT_BIND.to_string(),
            database_url_override: None,
            data_dir: PathBuf::from("/var/lib/lithium"),
            etc_dir: PathBuf::from("/etc/lithium"),
            run_dir: PathBuf::from("/run/lithium"),
            db_path: None,
            database: DatabaseConfig::default(),
            worker_threads: 2,
            build_concurrency: 1,
            build_memory_mb: 1024,
            build_cpu_quota_percent: 100,
            build_timeout_secs: 1800,
            build_min_free_memory_mb: 256,
            build_min_free_disk_mb: 1024,
            max_body_bytes: 1024 * 1024,
            cookie_secure: false,
            public_url: None,
            allow_public_bind: false,
            session_hours: 12,
            caddy: CaddyConfig::default(),
            railpack_path: "railpack".to_string(),
            git_path: "git".to_string(),
            log: "info".to_string(),
        }
    }
}

/// Optional Caddy integration settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaddyConfig {
    /// Enable Caddy integration.
    pub enabled: bool,
    /// Managed Caddyfile path.
    pub config_path: PathBuf,
    /// Admin API endpoint (loopback only).
    pub admin_url: String,
    /// Caddy executable, used for validation and reload.
    pub caddy_path: String,
    /// Email address for ACME registration.
    pub acme_email: Option<String>,
}

impl Default for CaddyConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            config_path: PathBuf::from("/etc/lithium/caddy/Caddyfile"),
            admin_url: "http://127.0.0.1:2019".to_string(),
            caddy_path: "caddy".to_string(),
            acme_email: None,
        }
    }
}

impl DaemonConfig {
    /// Load configuration from an optional TOML file, then apply environment overrides.
    pub fn load(path: Option<&Path>) -> Result<Self> {
        let mut config = Self::default();
        if let Some(path) = path {
            if path.exists() {
                let text = std::fs::read_to_string(path).map_err(|source| LithiumError::Io {
                    path: path.to_path_buf(),
                    source,
                })?;
                config = toml::from_str(&text)
                    .map_err(|e| LithiumError::Config(format!("{}: {e}", path.display())))?;
            }
        }
        config.apply_env(|key| std::env::var(key).ok());
        config.validate()?;
        Ok(config)
    }

    /// Apply environment overrides using the supplied lookup function.
    pub fn apply_env(&mut self, get: impl Fn(&str) -> Option<String>) {
        if let Some(v) = get("LITHIUM_BIND") {
            self.bind = v;
        }
        if let Some(v) = get("LITHIUM_DATA_DIR") {
            self.data_dir = PathBuf::from(v);
        }
        if let Some(v) = get("LITHIUM_ETC_DIR") {
            self.etc_dir = PathBuf::from(v);
        }
        if let Some(v) = get("LITHIUM_RUN_DIR") {
            self.run_dir = PathBuf::from(v);
        }
        if let Some(v) = get("LITHIUM_DB_PATH") {
            self.db_path = Some(PathBuf::from(v));
        }
        if let Some(v) = get("LITHIUM_DATABASE_BACKEND") {
            if let Some(backend) = DatabaseBackend::parse(&v) {
                self.database.backend = backend;
            }
        }
        if let Some(v) = get("LITHIUM_DATABASE_URL_FILE") {
            self.database.postgres_url_file = Some(PathBuf::from(v));
        }
        if let Some(v) = get("LITHIUM_DATABASE_URL").filter(|v| !v.trim().is_empty()) {
            // The URL is a secret. It is never written to configuration output.
            self.database_url_override = Some(SecretString::new(v));
        }
        if let Some(v) = get("LITHIUM_POSTGRES_MAX_CONNECTIONS").and_then(|v| v.parse().ok()) {
            self.database.postgres_max_connections = v;
        }
        if let Some(v) = get("LITHIUM_WORKER_THREADS").and_then(|v| v.parse().ok()) {
            self.worker_threads = v;
        }
        if let Some(v) = get("LITHIUM_BUILD_CONCURRENCY").and_then(|v| v.parse().ok()) {
            self.build_concurrency = v;
        }
        if let Some(v) = get("LITHIUM_COOKIE_SECURE").map(|v| truthy(&v)) {
            self.cookie_secure = v;
        }
        if let Some(v) = get("LITHIUM_ALLOW_PUBLIC_BIND").map(|v| truthy(&v)) {
            self.allow_public_bind = v;
        }
        if let Some(v) = get("LITHIUM_LOG") {
            self.log = v;
        }
    }

    /// Parse and validate the bind address.
    pub fn socket_addr(&self) -> Result<SocketAddr> {
        self.bind
            .parse::<SocketAddr>()
            .map_err(|_| LithiumError::Config(format!("invalid bind address: {}", self.bind)))
    }

    /// Validate configuration invariants.
    pub fn validate(&self) -> Result<()> {
        let addr = self.socket_addr()?;
        if !addr.ip().is_loopback() && !self.allow_public_bind {
            return Err(LithiumError::Config(format!(
                "refusing to bind {addr}: set allow_public_bind = true (or LITHIUM_ALLOW_PUBLIC_BIND=1) to expose the admin interface"
            )));
        }
        if addr.ip().is_unspecified() && !self.allow_public_bind {
            return Err(LithiumError::Config(
                "refusing to bind a wildcard address without allow_public_bind".into(),
            ));
        }
        if self.worker_threads == 0 || self.worker_threads > 64 {
            return Err(LithiumError::Config(
                "worker_threads must be between 1 and 64".into(),
            ));
        }
        if self.build_concurrency == 0 || self.build_concurrency > 16 {
            return Err(LithiumError::Config(
                "build_concurrency must be between 1 and 16".into(),
            ));
        }
        if self.build_memory_mb < 64 {
            return Err(LithiumError::Config(
                "build_memory_mb must be at least 64".into(),
            ));
        }
        if self.build_cpu_quota_percent == 0 || self.build_cpu_quota_percent > 6400 {
            return Err(LithiumError::Config(
                "build_cpu_quota_percent must be between 1 and 6400".into(),
            ));
        }
        if self.build_timeout_secs < 10 {
            return Err(LithiumError::Config(
                "build_timeout_secs must be at least 10".into(),
            ));
        }
        if self.max_body_bytes < 1024 || self.max_body_bytes > 64 * 1024 * 1024 {
            return Err(LithiumError::Config(
                "max_body_bytes must be between 1024 and 67108864".into(),
            ));
        }
        if self.session_hours == 0 || self.session_hours > 24 * 30 {
            return Err(LithiumError::Config(
                "session_hours must be between 1 and 720".into(),
            ));
        }
        if self.database.postgres_max_connections == 0
            || self.database.postgres_max_connections > 64
        {
            return Err(LithiumError::Config(
                "database.postgres_max_connections must be between 1 and 64".into(),
            ));
        }
        if self.database.postgres_connect_timeout_secs == 0
            || self.database.postgres_connect_timeout_secs > 120
        {
            return Err(LithiumError::Config(
                "database.postgres_connect_timeout_secs must be between 1 and 120".into(),
            ));
        }
        if self.database.postgres_connect_retries == 0
            || self.database.postgres_connect_retries > 20
        {
            return Err(LithiumError::Config(
                "database.postgres_connect_retries must be between 1 and 20".into(),
            ));
        }
        if self.database.backend == DatabaseBackend::Postgres {
            self.database_url()?;
        }
        if !self.caddy.admin_url.starts_with("http://127.0.0.1:")
            && !self.caddy.admin_url.starts_with("http://localhost:")
            && !self.caddy.admin_url.starts_with("http://[::1]:")
        {
            return Err(LithiumError::Config(
                "caddy.admin_url must point to a loopback address".into(),
            ));
        }
        if let Some(url) = &self.public_url {
            if !url.starts_with("http://") && !url.starts_with("https://") {
                return Err(LithiumError::Config(
                    "public_url must start with http:// or https://".into(),
                ));
            }
        }
        Ok(())
    }

    /// Path layout derived from this configuration.
    pub fn paths(&self) -> LithiumPaths {
        LithiumPaths::new(&self.data_dir, &self.etc_dir, &self.run_dir)
    }

    /// Resolved SQLite database path.
    pub fn database_path(&self) -> PathBuf {
        self.db_path
            .clone()
            .unwrap_or_else(|| self.paths().database_file())
    }

    /// Resolve the PostgreSQL connection URL from `LITHIUM_DATABASE_URL` or the
    /// configured URL file. The value is a secret; never log or print it.
    pub fn database_url(&self) -> Result<String> {
        if let Some(url) = &self.database_url_override {
            let url = url.expose();
            if !url.starts_with("postgres://") && !url.starts_with("postgresql://") {
                return Err(LithiumError::Config(
                    "LITHIUM_DATABASE_URL must start with postgres:// or postgresql://".into(),
                ));
            }
            return Ok(url.to_string());
        }
        let path = self.database.postgres_url_file.as_ref().ok_or_else(|| {
            LithiumError::Config(
                "database.backend is postgres but neither LITHIUM_DATABASE_URL nor \
                 database.postgres_url_file is configured"
                    .into(),
            )
        })?;
        let text = std::fs::read_to_string(path).map_err(|e| {
            LithiumError::Config(format!(
                "cannot read PostgreSQL URL file {}: {e}",
                path.display()
            ))
        })?;
        let url = text.trim().to_string();
        if !url.starts_with("postgres://") && !url.starts_with("postgresql://") {
            return Err(LithiumError::Config(format!(
                "{} does not contain a postgres:// URL",
                path.display()
            )));
        }
        Ok(url)
    }

    /// Human-readable database description without credentials.
    pub fn database_summary(&self) -> String {
        match self.database.backend {
            DatabaseBackend::Sqlite => {
                format!("sqlite ({})", self.database_path().display())
            }
            DatabaseBackend::Postgres => {
                let source = if self.database_url_override.is_some() {
                    "LITHIUM_DATABASE_URL".to_string()
                } else {
                    self.database
                        .postgres_url_file
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "not configured".into())
                };
                format!("postgres (URL from {source})")
            }
        }
    }

    /// Unix socket of the privileged helper.
    pub fn privd_socket(&self) -> PathBuf {
        self.paths().privd_socket()
    }

    /// True when the bind address is reachable only from the local host.
    pub fn is_loopback(&self) -> bool {
        self.socket_addr()
            .map(|a| a.ip().is_loopback())
            .unwrap_or(false)
    }
}

fn truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// Check whether the given address is a loopback address.
pub fn is_loopback_ip(ip: IpAddr) -> bool {
    ip.is_loopback()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_binds_to_loopback() {
        let config = DaemonConfig::default();
        assert!(config.is_loopback());
        assert!(config.validate().is_ok());
    }

    #[test]
    fn public_bind_requires_opt_in() {
        let mut config = DaemonConfig {
            bind: "0.0.0.0:8080".into(),
            ..DaemonConfig::default()
        };
        assert!(config.validate().is_err());
        config.allow_public_bind = true;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn env_overrides_apply() {
        let mut config = DaemonConfig::default();
        config.apply_env(|key| match key {
            "LITHIUM_BIND" => Some("127.0.0.1:9090".into()),
            "LITHIUM_WORKER_THREADS" => Some("3".into()),
            "LITHIUM_COOKIE_SECURE" => Some("true".into()),
            _ => None,
        });
        assert_eq!(config.bind, "127.0.0.1:9090");
        assert_eq!(config.worker_threads, 3);
        assert!(config.cookie_secure);
    }

    #[test]
    fn database_backend_selection_and_secret_redaction() {
        let config: DaemonConfig = toml::from_str(
            r#"
[database]
backend = "postgres"
postgres_url_file = "/nonexistent/lithium-url"
"#,
        )
        .unwrap();
        assert_eq!(config.database.backend, DatabaseBackend::Postgres);
        assert!(
            config.validate().is_err(),
            "missing URL file must fail validation"
        );
        assert!(config.database_summary().contains("postgres"));

        let mut config = DaemonConfig::default();
        config.apply_env(|key| match key {
            "LITHIUM_DATABASE_URL" => Some("postgres://lithium:topsecret@db:5432/lithium".into()),
            _ => None,
        });
        assert_eq!(
            config.database_url().unwrap(),
            "postgres://lithium:topsecret@db:5432/lithium"
        );
        let shown = format!("{config:?}");
        assert!(!shown.contains("topsecret"), "Debug output leaked the URL");
        assert!(config.validate().is_ok());

        let bad: DaemonConfig = toml::from_str(
            r#"
[database]
backend = "sqlite"
postgres_max_connections = 0
"#,
        )
        .unwrap();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn caddy_admin_must_be_loopback() {
        let mut config = DaemonConfig::default();
        config.caddy.admin_url = "http://10.0.0.5:2019".into();
        assert!(config.validate().is_err());
    }
}

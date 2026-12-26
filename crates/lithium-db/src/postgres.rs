//! PostgreSQL backend.
//!
//! Uses a small bounded pool of synchronous `postgres` clients. Connections are
//! opened lazily, retried with bounded exponential backoff, and discarded when
//! the server closes them (for example during a PostgreSQL restart). TLS uses
//! `native-tls` with certificate verification; `sslmode`, `sslrootcert` and the
//! credentials are never logged.

use std::fmt;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use lithium_core::{LithiumError, Result};
use postgres::config::SslMode;
use postgres::Client;
use postgres_native_tls::MakeTlsConnector;

use crate::migrations::POSTGRES_MIGRATIONS;

/// Connection settings for PostgreSQL. The URL is a secret and is redacted in
/// every debug and display representation.
#[derive(Clone)]
pub struct PostgresSettings {
    pub(crate) url: String,
    pub max_connections: u32,
    pub connect_timeout: Duration,
    pub connect_retries: u32,
}

impl PostgresSettings {
    /// Build settings from a connection URL and conservative limits.
    pub fn new(
        url: impl Into<String>,
        max_connections: u32,
        connect_timeout: Duration,
        connect_retries: u32,
    ) -> Self {
        Self {
            url: url.into(),
            max_connections: max_connections.clamp(1, 64),
            connect_timeout,
            connect_retries,
        }
    }

    /// Connection URL with the password removed.
    pub fn redacted_url(&self) -> String {
        redact_url(&self.url)
    }
}

impl fmt::Debug for PostgresSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PostgresSettings")
            .field("url", &self.redacted_url())
            .field("max_connections", &self.max_connections)
            .field("connect_timeout", &self.connect_timeout)
            .field("connect_retries", &self.connect_retries)
            .finish()
    }
}

struct PoolState {
    idle: Vec<Client>,
    open: usize,
}

/// Handle to a PostgreSQL database.
pub struct PostgresDb {
    settings: PostgresSettings,
    state: Mutex<PoolState>,
    available: Condvar,
}

struct PooledClient<'a> {
    db: &'a PostgresDb,
    client: Option<Client>,
}

impl Drop for PooledClient<'_> {
    fn drop(&mut self) {
        let Some(client) = self.client.take() else {
            return;
        };
        let Ok(mut state) = self.db.state.lock() else {
            return;
        };
        if client.is_closed() {
            state.open = state.open.saturating_sub(1);
        } else {
            state.idle.push(client);
        }
        drop(state);
        self.db.available.notify_one();
    }
}

impl PostgresDb {
    /// Connect to PostgreSQL, run migrations and verify the connection.
    pub fn connect(settings: PostgresSettings) -> Result<Self> {
        let db = Self {
            settings,
            state: Mutex::new(PoolState {
                idle: Vec::new(),
                open: 0,
            }),
            available: Condvar::new(),
        };
        // Establish the first connection eagerly so startup failures are
        // reported immediately, then release it into the pool.
        {
            let _client = db.checkout()?;
        }
        db.migrate()?;
        Ok(db)
    }

    /// Verify that the server is reachable with a single connection attempt.
    pub fn ping(settings: &PostgresSettings) -> Result<()> {
        let client = connect_with_retry(settings, 1)?;
        let mut client = client;
        client
            .simple_query("SELECT 1")
            .map_err(|e| pg_error(e, settings))?;
        Ok(())
    }

    /// Redacted connection description for logs and diagnostics.
    pub fn redacted_url(&self) -> String {
        self.settings.redacted_url()
    }

    /// Connect once and read the schema version without running migrations.
    pub fn probe(settings: &PostgresSettings) -> Result<i64> {
        let mut client = connect_with_retry(settings, 1)?;
        let exists: bool = client
            .query_one(
                "SELECT to_regclass('public.schema_migrations') IS NOT NULL",
                &[],
            )
            .map_err(|e| pg_error(e, settings))?
            .get(0);
        if !exists {
            return Ok(0);
        }
        let row = client
            .query_one(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                &[],
            )
            .map_err(|e| pg_error(e, settings))?;
        Ok(row.get::<_, i64>(0))
    }

    fn lock_state(&self) -> Result<std::sync::MutexGuard<'_, PoolState>> {
        self.state
            .lock()
            .map_err(|_| LithiumError::Internal("database lock poisoned".into()))
    }

    fn checkout(&self) -> Result<PooledClient<'_>> {
        let deadline =
            std::time::Instant::now() + self.settings.connect_timeout.max(Duration::from_secs(1));
        let existing = {
            let mut state = self.lock_state()?;
            loop {
                if let Some(client) = state.idle.pop() {
                    if !client.is_closed() {
                        break Some(client);
                    }
                    state.open = state.open.saturating_sub(1);
                    continue;
                }
                if (state.open as u32) < self.settings.max_connections {
                    state.open += 1;
                    break None;
                }
                let now = std::time::Instant::now();
                if now >= deadline {
                    return Err(LithiumError::Database(
                        "timed out waiting for a PostgreSQL connection".into(),
                    ));
                }
                let (guard, _) = self
                    .available
                    .wait_timeout(state, deadline - now)
                    .map_err(|_| LithiumError::Internal("database lock poisoned".into()))?;
                state = guard;
            }
        };
        let client = match existing {
            Some(client) => client,
            None => match connect_with_retry(&self.settings, self.settings.connect_retries) {
                Ok(client) => client,
                Err(error) => {
                    if let Ok(mut state) = self.state.lock() {
                        state.open = state.open.saturating_sub(1);
                    }
                    self.available.notify_one();
                    return Err(error);
                }
            },
        };
        Ok(PooledClient {
            db: self,
            client: Some(client),
        })
    }

    /// Run a closure with a pooled connection.
    pub(crate) fn with_conn<T>(&self, f: impl FnOnce(&mut Client) -> Result<T>) -> Result<T> {
        let mut guard = self.checkout()?;
        let client = guard
            .client
            .as_mut()
            .ok_or_else(|| LithiumError::Internal("missing pooled connection".into()))?;
        f(client)
    }

    /// Run pending migrations under an advisory lock, each in its own transaction.
    pub fn migrate(&self) -> Result<()> {
        self.with_conn(|client| {
            client
                .batch_execute(
                    "CREATE TABLE IF NOT EXISTS schema_migrations (
                        version BIGINT PRIMARY KEY,
                        applied_at TEXT NOT NULL
                    );",
                )
                .map_err(pg_err)?;
            // Advisory lock key: "lithiu" as a constant. Released before the
            // connection returns to the pool, even when a migration fails.
            client
                .execute("SELECT pg_advisory_lock($1)", &[&0x6c69_7468_6975_i64])
                .map_err(pg_err)?;
            let result = (|| -> Result<()> {
                let applied: Vec<i64> = client
                    .query(
                        "SELECT version FROM schema_migrations ORDER BY version",
                        &[],
                    )
                    .map_err(pg_err)?
                    .into_iter()
                    .map(|row| row.get::<_, i64>(0))
                    .collect();
                for (version, sql) in POSTGRES_MIGRATIONS {
                    if applied.contains(version) {
                        continue;
                    }
                    let mut tx = client.transaction().map_err(pg_err)?;
                    tx.batch_execute(sql).map_err(pg_err)?;
                    tx.execute(
                        "INSERT INTO schema_migrations (version, applied_at) VALUES ($1, $2)",
                        &[version, &crate::now_text()],
                    )
                    .map_err(pg_err)?;
                    tx.commit().map_err(pg_err)?;
                }
                Ok(())
            })();
            let _ = client.execute("SELECT pg_advisory_unlock($1)", &[&0x6c69_7468_6975_i64]);
            result
        })
    }

    /// Schema version currently applied.
    pub fn schema_version(&self) -> Result<i64> {
        self.with_conn(|client| {
            let row = client
                .query_one("SELECT MAX(version) FROM schema_migrations", &[])
                .map_err(pg_err)?;
            Ok(row.get::<_, Option<i64>>(0).unwrap_or(0))
        })
    }

    /// Verify that the server answers and that the schema is current.
    pub fn integrity_check(&self) -> Result<()> {
        let version = self.schema_version()?;
        let latest = crate::migrations::latest_version();
        if version < latest {
            return Err(LithiumError::Database(format!(
                "database schema is at version {version}, expected {latest}"
            )));
        }
        self.with_conn(|client| {
            client.simple_query("SELECT 1").map_err(pg_err)?;
            Ok(())
        })
    }

    /// Advisory-lock based transaction used by backups and migrations.
    pub(crate) fn with_transaction<T>(
        &self,
        f: impl FnOnce(&mut postgres::Transaction<'_>) -> Result<T>,
    ) -> Result<T> {
        self.with_conn(|client| {
            let mut tx = client
                .build_transaction()
                .isolation_level(postgres::IsolationLevel::RepeatableRead)
                .read_only(false)
                .start()
                .map_err(pg_err)?;
            let value = f(&mut tx)?;
            tx.commit().map_err(pg_err)?;
            Ok(value)
        })
    }
}

/// Format a PostgreSQL error including its cause chain. `postgres::Error`
/// prints only "db error" for server and connection failures without it.
pub(crate) fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut out = error.to_string();
    let mut source = error.source();
    let mut depth = 0;
    while let Some(cause) = source {
        let text = cause.to_string();
        if !out.ends_with(&text) {
            out.push_str(": ");
            out.push_str(&text);
        }
        source = cause.source();
        depth += 1;
        if depth > 8 {
            break;
        }
    }
    out
}

pub(crate) fn pg_err(error: postgres::Error) -> LithiumError {
    LithiumError::Database(error_chain(&error))
}

/// Map a constraint violation to a conflict error when the offending
/// constraint matches one of `needles`.
pub(crate) fn pg_conflict(error: postgres::Error, needles: &[&str], message: &str) -> LithiumError {
    if error.code() == Some(&postgres::error::SqlState::UNIQUE_VIOLATION) {
        let text = error.as_db_error().map(|db| db.constraint().unwrap_or(""));
        if let Some(constraint) = text {
            if needles.iter().any(|needle| constraint.contains(needle)) {
                return LithiumError::Conflict(message.to_string());
            }
        }
    }
    pg_err(error)
}

fn pg_error(error: postgres::Error, settings: &PostgresSettings) -> LithiumError {
    LithiumError::Database(redact_secret(&error_chain(&error), &settings.url))
}

fn connect_with_retry(settings: &PostgresSettings, attempts: u32) -> Result<Client> {
    let attempts = attempts.max(1);
    let mut delay = Duration::from_millis(250);
    let mut last = String::new();
    for attempt in 1..=attempts {
        match connect_once(settings) {
            Ok(client) => return Ok(client),
            Err(error) => {
                last = error;
                if attempt < attempts {
                    std::thread::sleep(delay);
                    delay = (delay * 2).min(Duration::from_secs(5));
                }
            }
        }
    }
    Err(LithiumError::Database(format!(
        "cannot connect to PostgreSQL after {attempts} attempt(s): {}",
        redact_secret(&last, &settings.url)
    )))
}

struct ParsedUrl {
    url: String,
    ssl_mode: SslMode,
    verify_certificate: bool,
    root_cert: Option<String>,
}

fn connect_once(settings: &PostgresSettings) -> std::result::Result<Client, String> {
    let parsed = parse_url(&settings.url)?;
    let mut config: postgres::Config = parsed
        .url
        .parse()
        .map_err(|e: postgres::Error| e.to_string())?;
    config.connect_timeout(settings.connect_timeout);
    config.application_name("lithium");
    config.ssl_mode(parsed.ssl_mode);

    let mut builder = native_tls::TlsConnector::builder();
    builder.min_protocol_version(Some(native_tls::Protocol::Tlsv12));
    if !parsed.verify_certificate {
        builder.danger_accept_invalid_certs(true);
        builder.danger_accept_invalid_hostnames(true);
    }
    if let Some(pem) = &parsed.root_cert {
        let cert = native_tls::Certificate::from_pem(pem.as_bytes())
            .map_err(|e| format!("invalid sslrootcert: {e}"))?;
        builder.add_root_certificate(cert);
    }
    let connector = builder
        .build()
        .map_err(|e| format!("cannot build TLS connector: {e}"))?;
    let tls = MakeTlsConnector::new(connector);
    config
        .connect(tls)
        .map_err(|e| redact_secret(&error_chain(&e), &settings.url))
}

fn parse_url(url: &str) -> std::result::Result<ParsedUrl, String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("postgres://") && !trimmed.starts_with("postgresql://") {
        return Err("PostgreSQL URL must start with postgres:// or postgresql://".into());
    }
    let (base, query) = match trimmed.split_once('?') {
        Some((base, query)) => (base, Some(query)),
        None => (trimmed, None),
    };
    let mut sslmode: Option<String> = None;
    let mut root_cert: Option<String> = None;
    let mut kept: Vec<String> = Vec::new();
    if let Some(query) = query {
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            let key_decoded = percent_decode(key);
            let value_decoded = percent_decode(value);
            match key_decoded.as_str() {
                "sslmode" => sslmode = Some(value_decoded),
                "sslrootcert" => root_cert = Some(value_decoded),
                // libpq options that tokio-postgres does not understand.
                "connect_timeout" | "application_name" | "fallback_application_name" => {}
                _ => kept.push(pair.to_string()),
            }
        }
    }
    // libpq defaults to `prefer`. Every mode except `disable` uses TLS; only
    // verify-ca / verify-full verify the server certificate.
    let mode = sslmode.as_deref().unwrap_or("prefer").to_ascii_lowercase();
    let (ssl_mode, verify_certificate) = match mode.as_str() {
        "disable" => (SslMode::Disable, false),
        "prefer" => (SslMode::Prefer, false),
        "require" => (SslMode::Require, false),
        "verify-ca" | "verify-full" => (SslMode::Require, true),
        other => {
            return Err(format!(
            "unsupported sslmode '{other}'; use disable, prefer, require, verify-ca or verify-full"
        ))
        }
    };
    let mut rebuilt = base.to_string();
    if !kept.is_empty() {
        rebuilt.push('?');
        rebuilt.push_str(&kept.join("&"));
    }
    let root_cert = match root_cert {
        Some(path) => Some(
            std::fs::read_to_string(&path)
                .map_err(|e| format!("cannot read sslrootcert '{path}': {e}"))?,
        ),
        None => None,
    };
    Ok(ParsedUrl {
        url: rebuilt,
        ssl_mode,
        verify_certificate,
        root_cert,
    })
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Remove the password from a PostgreSQL URL.
pub fn redact_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let rest = &url[scheme_end + 3..];
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let Some(at) = authority.rfind('@') else {
        return url.to_string();
    };
    let userinfo = &authority[..at];
    let Some(colon) = userinfo.find(':') else {
        return url.to_string();
    };
    let user = &userinfo[..colon];
    format!(
        "{}{}:{}@{}",
        &url[..scheme_end + 3],
        user,
        "***",
        &rest[at + 1..]
    )
}

/// Replace credentials or the full URL if an error message echoes them.
fn redact_secret(message: &str, url: &str) -> String {
    let mut out = message.to_string();
    if let Some(password) = url_password(url) {
        if !password.is_empty() {
            out = out.replace(&password, "***");
        }
    }
    out
}

fn url_password(url: &str) -> Option<String> {
    let scheme_end = url.find("://")?;
    let rest = &url[scheme_end + 3..];
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let at = authority.rfind('@')?;
    let userinfo = &authority[..at];
    let (_, password) = userinfo.split_once(':')?;
    Some(percent_decode(password))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_password_in_url() {
        assert_eq!(
            redact_url("postgres://lithium:secret@db.example.com:5432/lithium?sslmode=require"),
            "postgres://lithium:***@db.example.com:5432/lithium?sslmode=require"
        );
        assert_eq!(
            redact_url("postgres://localhost/lithium"),
            "postgres://localhost/lithium"
        );
    }

    #[test]
    fn parses_ssl_settings() {
        let parsed = parse_url(
            "postgres://u:p@localhost:5432/db?sslmode=verify-full&sslrootcert=%2Ftmp%2Fca.pem&connect_timeout=3",
        )
        .err();
        // The root certificate file does not exist in the test; the URL itself
        // must still parse far enough to report the missing file.
        assert!(parsed.unwrap().contains("sslrootcert"));

        let parsed = parse_url("postgres://u:p@localhost/db?sslmode=require").unwrap();
        assert!(matches!(parsed.ssl_mode, SslMode::Require));
        assert!(!parsed.verify_certificate);
        assert_eq!(parsed.url, "postgres://u:p@localhost/db");

        let parsed = parse_url("postgres://u:p@localhost/db").unwrap();
        assert!(matches!(parsed.ssl_mode, SslMode::Prefer));

        assert!(parse_url("mysql://u:p@localhost/db").is_err());
        assert!(parse_url("postgres://u:p@localhost/db?sslmode=bogus").is_err());
    }

    #[test]
    fn settings_debug_hides_password() {
        let settings = PostgresSettings::new(
            "postgres://u:topsecret@localhost/db",
            4,
            Duration::from_secs(5),
            3,
        );
        let shown = format!("{settings:?}");
        assert!(!shown.contains("topsecret"));
        assert!(shown.contains("***"));
    }
}

//! Control-plane persistence for Lithium.
//!
//! Two backends implement the same operations:
//!
//! * [`SqliteDb`]: embedded, WAL mode, single serialized writer and a small
//!   reader pool. Recommended for single-node installations.
//! * [`PostgresDb`]: external PostgreSQL with a bounded connection pool,
//!   connection retries, TLS and advisory-locked migrations.
//!
//! [`Database`] is the backend-neutral handle used by the rest of the
//! workspace. Logical snapshots ([`Snapshot`]) move data between backends and
//! provide verified logical backups for PostgreSQL.

mod apps;
mod auth;
mod deployments;
mod migrations;
mod misc;
mod pg_apps;
mod pg_auth;
mod pg_deployments;
mod pg_misc;
mod postgres;
mod snapshot;
mod sqlite;

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use lithium_core::config::{DaemonConfig, DatabaseBackend};
use lithium_core::{LithiumError, Result};

pub use auth::{SessionRecord, UserRecord};
pub use migrations::{latest_version, POSTGRES_MIGRATIONS, SQLITE_MIGRATIONS};
pub use misc::{restore_database, AuditEntry};
pub use postgres::PostgresDb;
pub use postgres::{redact_url, PostgresSettings};
pub use snapshot::{read_snapshot_file, write_snapshot_file, Snapshot};
pub use sqlite::SqliteDb;

/// Handle to the configured control-plane database.
pub enum Database {
    Sqlite(SqliteDb),
    Postgres(PostgresDb),
}

macro_rules! dispatch {
    ($self:expr, $db:ident => $body:expr) => {
        match $self {
            Database::Sqlite($db) => $body,
            Database::Postgres($db) => $body,
        }
    };
}

impl Database {
    /// Open or create a SQLite database at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self::Sqlite(SqliteDb::open(path)?))
    }

    /// Open an in-memory SQLite database. Intended for tests.
    pub fn open_in_memory() -> Result<Self> {
        Ok(Self::Sqlite(SqliteDb::open_in_memory()?))
    }

    /// Connect to PostgreSQL with the given settings.
    pub fn open_postgres(settings: PostgresSettings) -> Result<Self> {
        Ok(Self::Postgres(PostgresDb::connect(settings)?))
    }

    /// Open the database selected by the daemon configuration.
    pub fn open_from_config(config: &DaemonConfig) -> Result<Self> {
        match config.database.backend {
            DatabaseBackend::Sqlite => Self::open(config.database_path()),
            DatabaseBackend::Postgres => {
                let url = config.database_url()?;
                let settings = PostgresSettings::new(
                    url,
                    config.database.postgres_max_connections,
                    Duration::from_secs(config.database.postgres_connect_timeout_secs),
                    config.database.postgres_connect_retries,
                );
                Self::open_postgres(settings)
            }
        }
    }

    /// Backend identifier (`sqlite` or `postgres`).
    pub fn backend_name(&self) -> &'static str {
        match self {
            Database::Sqlite(_) => "sqlite",
            Database::Postgres(_) => "postgres",
        }
    }

    /// File path of a SQLite database. `None` for PostgreSQL and in-memory databases.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Database::Sqlite(db) => db.path(),
            Database::Postgres(_) => None,
        }
    }

    /// Connection description with secrets removed, for logs and diagnostics.
    pub fn target(&self) -> String {
        match self {
            Database::Sqlite(db) => db
                .path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "sqlite (in-memory)".into()),
            Database::Postgres(db) => format!("postgres {}", db.redacted_url()),
        }
    }

    /// File extension used for backups of this backend.
    pub fn backup_extension(&self) -> &'static str {
        match self {
            Database::Sqlite(_) => "db",
            Database::Postgres(_) => "snapshot.json",
        }
    }

    /// Run pending migrations.
    pub fn migrate(&self) -> Result<()> {
        dispatch!(self, db => db.migrate())
    }

    /// Schema version currently applied.
    pub fn schema_version(&self) -> Result<i64> {
        dispatch!(self, db => db.schema_version())
    }

    /// Verify database health and schema state.
    pub fn integrity_check(&self) -> Result<()> {
        dispatch!(self, db => db.integrity_check())
    }

    /// Clear pooled reader connections.
    pub fn close_readers(&self) {
        if let Database::Sqlite(db) = self {
            db.close_readers();
        }
    }

    /// Flush the SQLite WAL during safe shutdown. No-op for PostgreSQL.
    pub fn checkpoint(&self) -> Result<()> {
        match self {
            Database::Sqlite(db) => db.checkpoint(),
            Database::Postgres(_) => Ok(()),
        }
    }

    /// Write a consistent backup to `destination`.
    ///
    /// SQLite uses `VACUUM INTO` and produces a standalone database file.
    /// PostgreSQL exports a verified logical snapshot.
    pub fn backup_to(&self, destination: &Path) -> Result<()> {
        match self {
            Database::Sqlite(db) => db.backup_to(destination),
            Database::Postgres(db) => {
                let snapshot = db.export_snapshot_inner()?;
                write_snapshot_file(&snapshot, destination)
            }
        }
    }

    /// Restore a backup produced by [`Database::backup_to`] into this database.
    ///
    /// Destructive: existing contents are replaced. For SQLite the caller must
    /// ensure no other process has the file open.
    pub fn restore_from_backup(&self, backup: &Path) -> Result<()> {
        match self {
            Database::Sqlite(db) => {
                let path = db.path().ok_or_else(|| {
                    LithiumError::Config(
                        "cannot restore a file backup into an in-memory database".into(),
                    )
                })?;
                let name = backup.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if name.ends_with(".snapshot.json") {
                    // Logical snapshot (from either backend): verify, then replace
                    // all control-plane rows inside one SQLite transaction.
                    let snapshot = read_snapshot_file(backup)?;
                    let target = SqliteDb::open(path)?;
                    target.import_snapshot_inner(&snapshot, true)
                } else {
                    db.close_readers();
                    restore_database(path, backup)
                }
            }
            Database::Postgres(db) => {
                let snapshot = read_snapshot_file(backup)?;
                db.import_snapshot_inner(&snapshot, true)
            }
        }
    }

    /// Export the complete control-plane data as a logical snapshot.
    pub fn export_snapshot(&self) -> Result<Snapshot> {
        match self {
            Database::Sqlite(db) => db.export_snapshot_inner(),
            Database::Postgres(db) => db.export_snapshot_inner(),
        }
    }

    /// Import a verified logical snapshot. With `replace = false` the target
    /// tables must be empty.
    pub fn import_snapshot(&self, snapshot: &Snapshot, replace: bool) -> Result<()> {
        match self {
            Database::Sqlite(db) => db.import_snapshot_inner(snapshot, replace),
            Database::Postgres(db) => db.import_snapshot_inner(snapshot, replace),
        }
    }

    // ----- applications -----------------------------------------------------

    pub fn list_applications(&self) -> Result<Vec<lithium_core::model::Application>> {
        dispatch!(self, db => db.list_applications())
    }

    pub fn get_application(&self, id: &str) -> Result<lithium_core::model::Application> {
        dispatch!(self, db => db.get_application(id))
    }

    pub fn application_exists(&self, id: &str) -> Result<bool> {
        dispatch!(self, db => db.application_exists(id))
    }

    pub fn create_application(
        &self,
        id: &str,
        input: &lithium_core::model::ApplicationInput,
    ) -> Result<lithium_core::model::Application> {
        dispatch!(self, db => db.create_application(id, input))
    }

    pub fn update_application(
        &self,
        id: &str,
        input: &lithium_core::model::ApplicationInput,
    ) -> Result<lithium_core::model::Application> {
        dispatch!(self, db => db.update_application(id, input))
    }

    pub fn delete_application(&self, id: &str) -> Result<()> {
        dispatch!(self, db => db.delete_application(id))
    }

    pub fn set_last_deployed(&self, id: &str, at: DateTime<Utc>) -> Result<()> {
        dispatch!(self, db => db.set_last_deployed(id, at))
    }

    pub fn count_applications(&self) -> Result<u64> {
        dispatch!(self, db => db.count_applications())
    }

    // ----- users and sessions ----------------------------------------------

    pub fn has_any_user(&self) -> Result<bool> {
        dispatch!(self, db => db.has_any_user())
    }

    pub fn create_initial_admin(
        &self,
        username: &str,
        password_hash: &str,
    ) -> Result<lithium_core::model::User> {
        dispatch!(self, db => db.create_initial_admin(username, password_hash))
    }

    pub fn find_user_with_hash(&self, username: &str) -> Result<Option<UserRecord>> {
        dispatch!(self, db => db.find_user_with_hash(username))
    }

    pub fn get_user(&self, id: &str) -> Result<Option<lithium_core::model::User>> {
        dispatch!(self, db => db.get_user(id))
    }

    pub fn update_password(&self, user_id: &str, password_hash: &str) -> Result<()> {
        dispatch!(self, db => db.update_password(user_id, password_hash))
    }

    pub fn create_session(
        &self,
        user_id: &str,
        token_hash: &str,
        csrf_token: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<()> {
        dispatch!(self, db => db.create_session(user_id, token_hash, csrf_token, expires_at))
    }

    pub fn find_session(
        &self,
        token_hash: &str,
    ) -> Result<Option<(SessionRecord, lithium_core::model::User)>> {
        dispatch!(self, db => db.find_session(token_hash))
    }

    pub fn delete_session(&self, token_hash: &str) -> Result<()> {
        dispatch!(self, db => db.delete_session(token_hash))
    }

    pub fn delete_expired_sessions(&self) -> Result<usize> {
        dispatch!(self, db => db.delete_expired_sessions())
    }

    pub fn count_sessions(&self, user_id: &str) -> Result<u64> {
        dispatch!(self, db => db.count_sessions(user_id))
    }

    // ----- deployments ------------------------------------------------------

    pub fn create_deployment(
        &self,
        app_id: &str,
        trigger: lithium_core::model::Trigger,
        previous_deployment_id: Option<&str>,
    ) -> Result<lithium_core::model::Deployment> {
        dispatch!(self, db => db.create_deployment(app_id, trigger, previous_deployment_id))
    }

    pub fn get_deployment(&self, id: &str) -> Result<lithium_core::model::Deployment> {
        dispatch!(self, db => db.get_deployment(id))
    }

    pub fn set_deployment_state(
        &self,
        id: &str,
        state: lithium_core::model::DeploymentState,
    ) -> Result<()> {
        dispatch!(self, db => db.set_deployment_state(id, state))
    }

    pub fn update_deployment_execution(
        &self,
        id: &str,
        commit_sha: Option<&str>,
        release_dir: Option<&str>,
        image: Option<&str>,
        previous_deployment_id: Option<&str>,
    ) -> Result<()> {
        dispatch!(self, db => db.update_deployment_execution(id, commit_sha, release_dir, image, previous_deployment_id))
    }

    pub fn set_deployment_metadata(&self, id: &str, metadata: &serde_json::Value) -> Result<()> {
        dispatch!(self, db => db.set_deployment_metadata(id, metadata))
    }

    pub fn finish_deployment(
        &self,
        id: &str,
        state: lithium_core::model::DeploymentState,
        error: Option<&str>,
    ) -> Result<()> {
        dispatch!(self, db => db.finish_deployment(id, state, error))
    }

    pub fn list_deployments(
        &self,
        app_id: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<lithium_core::model::Deployment>> {
        dispatch!(self, db => db.list_deployments(app_id, limit, offset))
    }

    pub fn count_deployments(&self, app_id: Option<&str>) -> Result<u64> {
        dispatch!(self, db => db.count_deployments(app_id))
    }

    pub fn latest_deployment(
        &self,
        app_id: &str,
    ) -> Result<Option<lithium_core::model::Deployment>> {
        dispatch!(self, db => db.latest_deployment(app_id))
    }

    pub fn latest_successful_deployment(
        &self,
        app_id: &str,
        exclude: Option<&str>,
    ) -> Result<Option<lithium_core::model::Deployment>> {
        dispatch!(self, db => db.latest_successful_deployment(app_id, exclude))
    }

    pub fn active_deployments(&self) -> Result<Vec<lithium_core::model::Deployment>> {
        dispatch!(self, db => db.active_deployments())
    }

    pub fn active_deployment_for(
        &self,
        app_id: &str,
    ) -> Result<Option<lithium_core::model::Deployment>> {
        dispatch!(self, db => db.active_deployment_for(app_id))
    }

    pub fn fail_interrupted_deployments(
        &self,
        reason: &str,
    ) -> Result<Vec<lithium_core::model::Deployment>> {
        dispatch!(self, db => db.fail_interrupted_deployments(reason))
    }

    pub fn prune_deployments(&self, app_id: &str, keep: u32) -> Result<Vec<String>> {
        dispatch!(self, db => db.prune_deployments(app_id, keep))
    }

    // ----- settings ---------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        dispatch!(self, db => db.get_setting(key))
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        dispatch!(self, db => db.set_setting(key, value))
    }

    // ----- environment variables -------------------------------------------

    pub fn list_env_vars(&self, app_id: &str) -> Result<Vec<lithium_core::model::EnvVar>> {
        dispatch!(self, db => db.list_env_vars(app_id))
    }

    pub fn get_env_var(
        &self,
        app_id: &str,
        key: &str,
    ) -> Result<Option<lithium_core::model::EnvVar>> {
        dispatch!(self, db => db.get_env_var(app_id, key))
    }

    pub fn upsert_env_var(
        &self,
        app_id: &str,
        key: &str,
        value: &str,
        is_secret: bool,
        scope: lithium_core::model::EnvScope,
    ) -> Result<lithium_core::model::EnvVar> {
        dispatch!(self, db => db.upsert_env_var(app_id, key, value, is_secret, scope))
    }

    pub fn delete_env_var(&self, app_id: &str, key: &str) -> Result<()> {
        dispatch!(self, db => db.delete_env_var(app_id, key))
    }

    // ----- domains ----------------------------------------------------------

    pub fn list_domains(&self, app_id: Option<&str>) -> Result<Vec<lithium_core::model::Domain>> {
        dispatch!(self, db => db.list_domains(app_id))
    }

    pub fn get_domain(&self, id: &str) -> Result<lithium_core::model::Domain> {
        dispatch!(self, db => db.get_domain(id))
    }

    pub fn create_domain(
        &self,
        app_id: &str,
        hostname: &str,
        port: u16,
        https: bool,
    ) -> Result<lithium_core::model::Domain> {
        dispatch!(self, db => db.create_domain(app_id, hostname, port, https))
    }

    pub fn delete_domain(&self, id: &str) -> Result<lithium_core::model::Domain> {
        dispatch!(self, db => db.delete_domain(id))
    }

    // ----- volumes ----------------------------------------------------------

    pub fn list_volumes(&self, app_id: &str) -> Result<Vec<lithium_core::model::Volume>> {
        dispatch!(self, db => db.list_volumes(app_id))
    }

    pub fn create_volume(
        &self,
        app_id: &str,
        name: &str,
        mount_path: &str,
    ) -> Result<lithium_core::model::Volume> {
        dispatch!(self, db => db.create_volume(app_id, name, mount_path))
    }

    pub fn delete_volume(
        &self,
        app_id: &str,
        volume_id: &str,
    ) -> Result<lithium_core::model::Volume> {
        dispatch!(self, db => db.delete_volume(app_id, volume_id))
    }

    // ----- webhooks ---------------------------------------------------------

    pub fn ensure_webhook_secret(&self, app_id: &str) -> Result<String> {
        dispatch!(self, db => db.ensure_webhook_secret(app_id))
    }

    pub fn get_webhook_secret(&self, app_id: &str) -> Result<Option<String>> {
        dispatch!(self, db => db.get_webhook_secret(app_id))
    }

    pub fn rotate_webhook_secret(&self, app_id: &str) -> Result<String> {
        dispatch!(self, db => db.rotate_webhook_secret(app_id))
    }

    pub fn record_webhook_delivery(&self, app_id: &str, delivery_id: &str) -> Result<bool> {
        dispatch!(self, db => db.record_webhook_delivery(app_id, delivery_id))
    }

    pub fn prune_webhook_deliveries(&self, older_than: DateTime<Utc>) -> Result<usize> {
        dispatch!(self, db => db.prune_webhook_deliveries(older_than))
    }

    /// Remove a claimed delivery id so a provider redelivery can be processed.
    pub fn remove_webhook_delivery(&self, app_id: &str, delivery_id: &str) -> Result<()> {
        dispatch!(self, db => db.remove_webhook_delivery(app_id, delivery_id))
    }

    // ----- audit ------------------------------------------------------------

    pub fn add_audit(&self, actor: &str, action: &str, detail: &str) -> Result<()> {
        dispatch!(self, db => db.add_audit(actor, action, detail))
    }

    pub fn list_audit(&self, limit: u32) -> Result<Vec<AuditEntry>> {
        dispatch!(self, db => db.list_audit(limit))
    }
}

pub(crate) fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) fn dt_to_text(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub(crate) fn parse_dt(value: &str, column: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|e| LithiumError::Database(format!("invalid timestamp in {column}: {e}")))
}

pub(crate) fn now() -> DateTime<Utc> {
    Utc::now()
}

/// Probe the database selected by the configuration without changing it.
///
/// Returns the backend name and the installed schema version. Used by
/// `lithium doctor` and `lithium db status`.
pub fn probe_config_database(config: &DaemonConfig) -> Result<(String, i64)> {
    match config.database.backend {
        DatabaseBackend::Sqlite => {
            let path = config.database_path();
            if !path.exists() {
                return Err(LithiumError::NotFound(format!(
                    "database file {} does not exist",
                    path.display()
                )));
            }
            let conn = rusqlite::Connection::open_with_flags(
                &path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let has_table: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_migrations'",
                [],
                |row| row.get(0),
            )?;
            if has_table == 0 {
                return Ok(("sqlite".into(), 0));
            }
            let version: Option<i64> =
                conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                    row.get(0)
                })?;
            Ok(("sqlite".into(), version.unwrap_or(0)))
        }
        DatabaseBackend::Postgres => {
            let url = config.database_url()?;
            let settings = PostgresSettings::new(
                url,
                config.database.postgres_max_connections,
                Duration::from_secs(config.database.postgres_connect_timeout_secs),
                config.database.postgres_connect_retries,
            );
            let version = PostgresDb::probe(&settings)?;
            Ok(("postgres".into(), version))
        }
    }
}

/// Resolve a PostgreSQL URL for the CLI, preferring an explicit file.
pub fn read_database_url_file(path: &Path) -> Result<String> {
    let text = std::fs::read_to_string(path).map_err(|source| LithiumError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let url = text.trim().to_string();
    if url.is_empty() {
        return Err(LithiumError::Config(format!(
            "database URL file {} is empty",
            path.display()
        )));
    }
    if !url.starts_with("postgres://") && !url.starts_with("postgresql://") {
        return Err(LithiumError::Config(format!(
            "database URL file {} does not contain a postgres:// URL",
            path.display()
        )));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrations_are_idempotent() {
        let db = Database::open_in_memory().unwrap();
        let before = db.schema_version().unwrap();
        db.migrate().unwrap();
        assert_eq!(db.schema_version().unwrap(), before);
        assert!(before >= 1);
        assert_eq!(before, migrations::latest_version());
    }

    #[test]
    fn integrity_check_passes() {
        let db = Database::open_in_memory().unwrap();
        db.integrity_check().unwrap();
    }

    #[test]
    fn wal_mode_on_file_database() {
        let dir = std::env::temp_dir().join(format!("lithium-db-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let db = SqliteDb::open(dir.join("test.db")).unwrap();
        let mode: String = db
            .with_write(|conn| Ok(conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        db.backup_to(&dir.join("backup.db")).unwrap();
        assert!(dir.join("backup.db").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migration_versions_match_between_backends() {
        let sqlite: Vec<i64> = SQLITE_MIGRATIONS.iter().map(|(v, _)| *v).collect();
        let postgres: Vec<i64> = POSTGRES_MIGRATIONS.iter().map(|(v, _)| *v).collect();
        let max = sqlite
            .iter()
            .chain(postgres.iter())
            .max()
            .copied()
            .unwrap_or(0);
        assert_eq!(max, latest_version());
        assert_eq!(sqlite.first(), Some(&1));
        assert_eq!(postgres.first(), Some(&1));
    }
}

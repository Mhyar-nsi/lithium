//! SQLite persistence for Lithium.
//!
//! Uses WAL mode, enforced foreign keys and a busy timeout. Writes go through
//! one serialized connection; reads use a small bounded pool of connections so
//! concurrent readers do not block on each other.

mod apps;
mod auth;
mod deployments;
mod migrations;
mod misc;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use lithium_core::{LithiumError, Result};
use rusqlite::{Connection, TransactionBehavior};

pub use auth::{SessionRecord, UserRecord};
pub use migrations::MIGRATIONS;
pub use misc::{restore_database, AuditEntry};

const MAX_READERS: usize = 4;

/// Handle to the SQLite database.
pub struct Database {
    pub(crate) write: Mutex<Connection>,
    pub(crate) readers: Mutex<Vec<Connection>>,
    pub(crate) path: Option<PathBuf>,
    pub(crate) busy_timeout: Duration,
}

impl Database {
    /// Open or create the database at `path`, apply pragmas and run migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| LithiumError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
        }
        let conn = Connection::open(path)?;
        let busy_timeout = Duration::from_millis(5000);
        configure(&conn, busy_timeout)?;
        let db = Self {
            write: Mutex::new(conn),
            readers: Mutex::new(Vec::new()),
            path: Some(path.to_path_buf()),
            busy_timeout,
        };
        db.migrate()?;
        Ok(db)
    }

    /// Open an in-memory database. Intended for tests.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let busy_timeout = Duration::from_millis(5000);
        configure(&conn, busy_timeout)?;
        let db = Self {
            write: Mutex::new(conn),
            readers: Mutex::new(Vec::new()),
            path: None,
            busy_timeout,
        };
        db.migrate()?;
        Ok(db)
    }

    /// Path of the database file, if the database is file-backed.
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Run pending migrations, each inside its own transaction.
    pub fn migrate(&self) -> Result<()> {
        let mut conn = self.write.lock().map_err(lock_error)?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                version INTEGER PRIMARY KEY,
                applied_at TEXT NOT NULL
            );",
        )?;
        let mut applied: Vec<i64> = {
            let mut stmt =
                conn.prepare("SELECT version FROM schema_migrations ORDER BY version")?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect::<std::result::Result<Vec<i64>, _>>()?
        };
        for (version, sql) in MIGRATIONS {
            if applied.contains(version) {
                continue;
            }
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            tx.execute_batch(sql)?;
            tx.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
                rusqlite::params![version, now_text()],
            )?;
            tx.commit()?;
            applied.push(*version);
        }
        Ok(())
    }

    /// Schema version currently applied.
    pub fn schema_version(&self) -> Result<i64> {
        self.with_write(|conn| {
            let version: Option<i64> =
                conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
                    row.get(0)
                })?;
            Ok(version.unwrap_or(0))
        })
    }

    /// Run SQLite's integrity check. Returns an error when the database is damaged.
    pub fn integrity_check(&self) -> Result<()> {
        self.with_write(|conn| {
            let result: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
            if result == "ok" {
                Ok(())
            } else {
                Err(LithiumError::Database(format!(
                    "integrity check failed: {result}"
                )))
            }
        })
    }

    /// Write a consistent single-file backup using `VACUUM INTO`.
    pub fn backup_to(&self, destination: &Path) -> Result<()> {
        if destination.exists() {
            return Err(LithiumError::Conflict(format!(
                "backup destination already exists: {}",
                destination.display()
            )));
        }
        if let Some(parent) = destination.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let dest = destination.to_str().ok_or_else(|| {
            LithiumError::Invalid("backup destination must be valid UTF-8".into())
        })?;
        let conn = self.write.lock().map_err(lock_error)?;
        conn.execute("VACUUM INTO ?1", rusqlite::params![dest])?;
        restrict_file(destination);
        Ok(())
    }

    /// Run a closure on the serialized writer connection.
    pub(crate) fn with_write<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut conn = self.write.lock().map_err(lock_error)?;
        f(&mut conn)
    }

    /// Run a closure on a pooled reader connection. Falls back to the writer
    /// connection for in-memory databases.
    pub(crate) fn with_read<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        if self.path.is_none() {
            let conn = self.write.lock().map_err(lock_error)?;
            return f(&conn);
        }
        let conn = {
            let mut pool = self.readers.lock().map_err(lock_error)?;
            pool.pop()
        };
        let conn = match conn {
            Some(conn) => conn,
            None => {
                let path = self.path.as_ref().ok_or_else(|| {
                    LithiumError::Internal("in-memory database has no path".into())
                })?;
                let conn = Connection::open(path)?;
                configure_read(&conn, self.busy_timeout)?;
                conn
            }
        };
        let result = f(&conn);
        let mut pool = self.readers.lock().map_err(lock_error)?;
        if pool.len() < MAX_READERS {
            pool.push(conn);
        }
        result
    }

    /// Clear the reader pool. Used before restore and during shutdown.
    pub fn close_readers(&self) {
        if let Ok(mut pool) = self.readers.lock() {
            pool.clear();
        }
    }

    /// Checkpoint the WAL and truncate it. Called during safe shutdown.
    pub fn checkpoint(&self) -> Result<()> {
        let conn = self.write.lock().map_err(lock_error)?;
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(())
    }
}

fn configure(conn: &Connection, busy_timeout: Duration) -> Result<()> {
    conn.busy_timeout(busy_timeout)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         PRAGMA wal_autocheckpoint = 1000;
         PRAGMA temp_store = FILE;",
    )?;
    Ok(())
}

fn configure_read(conn: &Connection, busy_timeout: Duration) -> Result<()> {
    conn.busy_timeout(busy_timeout)?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA temp_store = FILE;",
    )?;
    Ok(())
}

fn lock_error<T>(_: T) -> LithiumError {
    LithiumError::Internal("database lock poisoned".into())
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

#[cfg(unix)]
fn restrict_file(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict_file(_path: &Path) {}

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
        let db = Database::open(dir.join("test.db")).unwrap();
        let mode: String = db
            .with_write(|conn| Ok(conn.query_row("PRAGMA journal_mode", [], |r| r.get(0))?))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        db.backup_to(&dir.join("backup.db")).unwrap();
        assert!(dir.join("backup.db").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

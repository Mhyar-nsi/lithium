use chrono::{DateTime, Utc};
use lithium_core::model::{Domain, EnvScope, EnvVar, Volume};
use lithium_core::{LithiumError, Result};
use rand::RngCore;
use rusqlite::{params, OptionalExtension, Row};

use crate::{dt_to_text, parse_dt, SqliteDb};

/// Audit log entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub id: i64,
    pub at: DateTime<Utc>,
    pub actor: String,
    pub action: String,
    pub detail: String,
}

fn row_to_env(row: &Row<'_>) -> rusqlite::Result<EnvVar> {
    let scope: String = row.get(5)?;
    Ok(EnvVar {
        id: row.get(0)?,
        app_id: row.get(1)?,
        key: row.get(2)?,
        value: row.get(3)?,
        is_secret: row.get::<_, i64>(4)? != 0,
        scope: EnvScope::parse(&scope).unwrap_or_default(),
    })
}

fn row_to_domain(row: &Row<'_>) -> rusqlite::Result<Domain> {
    Ok(Domain {
        id: row.get(0)?,
        app_id: row.get(1)?,
        hostname: row.get(2)?,
        port: row.get::<_, i64>(3)?.clamp(1, 65535) as u16,
        https: row.get::<_, i64>(4)? != 0,
        created_at: parse_dt(&row.get::<_, String>(5)?, "created_at")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
    })
}

impl SqliteDb {
    // ----- settings ---------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        self.with_read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT value FROM settings WHERE key = ?1",
                    params![key],
                    |r| r.get(0),
                )
                .optional()?)
        })
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.with_write(|conn| {
            conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2) \
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?;
            Ok(())
        })
    }

    // ----- environment variables -------------------------------------------

    pub fn list_env_vars(&self, app_id: &str) -> Result<Vec<EnvVar>> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, app_id, key, value, is_secret, scope FROM env_vars \
                 WHERE app_id = ?1 ORDER BY key COLLATE NOCASE",
            )?;
            let rows = stmt.query_map(params![app_id], row_to_env)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    pub fn get_env_var(&self, app_id: &str, key: &str) -> Result<Option<EnvVar>> {
        self.with_read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id, app_id, key, value, is_secret, scope FROM env_vars \
                     WHERE app_id = ?1 AND key = ?2",
                    params![app_id, key],
                    row_to_env,
                )
                .optional()?)
        })
    }

    /// Insert or update an environment variable, keeping the original id.
    pub fn upsert_env_var(
        &self,
        app_id: &str,
        key: &str,
        value: &str,
        is_secret: bool,
        scope: EnvScope,
    ) -> Result<EnvVar> {
        let existing = self.get_env_var(app_id, key)?;
        let id = existing
            .as_ref()
            .map(|v| v.id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        self.with_write(|conn| {
            conn.execute(
                "INSERT INTO env_vars (id, app_id, key, value, is_secret, scope) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
                 ON CONFLICT(app_id, key) DO UPDATE SET value = excluded.value, \
                 is_secret = excluded.is_secret, scope = excluded.scope",
                params![id, app_id, key, value, i64::from(is_secret), scope.as_str()],
            )?;
            Ok(())
        })?;
        Ok(EnvVar {
            id,
            app_id: app_id.to_string(),
            key: key.to_string(),
            value: value.to_string(),
            is_secret,
            scope,
        })
    }

    pub fn delete_env_var(&self, app_id: &str, key: &str) -> Result<()> {
        self.with_write(|conn| {
            let changed = conn.execute(
                "DELETE FROM env_vars WHERE app_id = ?1 AND key = ?2",
                params![app_id, key],
            )?;
            if changed == 0 {
                return Err(LithiumError::NotFound(format!(
                    "environment variable '{key}' not found"
                )));
            }
            Ok(())
        })
    }

    // ----- domains ----------------------------------------------------------

    pub fn list_domains(&self, app_id: Option<&str>) -> Result<Vec<Domain>> {
        self.with_read(|conn| {
            let mut out = Vec::new();
            if let Some(app_id) = app_id {
                let mut stmt = conn.prepare(
                    "SELECT id, app_id, hostname, port, https, created_at FROM domains \
                     WHERE app_id = ?1 ORDER BY hostname",
                )?;
                for row in stmt.query_map(params![app_id], row_to_domain)? {
                    out.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, app_id, hostname, port, https, created_at FROM domains \
                     ORDER BY hostname",
                )?;
                for row in stmt.query_map([], row_to_domain)? {
                    out.push(row?);
                }
            }
            Ok(out)
        })
    }

    pub fn get_domain(&self, id: &str) -> Result<Domain> {
        self.with_read(|conn| {
            conn.query_row(
                "SELECT id, app_id, hostname, port, https, created_at FROM domains WHERE id = ?1",
                params![id],
                row_to_domain,
            )
            .optional()?
            .ok_or_else(|| LithiumError::NotFound(format!("domain '{id}' not found")))
        })
    }

    pub fn create_domain(
        &self,
        app_id: &str,
        hostname: &str,
        port: u16,
        https: bool,
    ) -> Result<Domain> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = crate::now();
        self.with_write(|conn| {
            conn.execute(
                "INSERT INTO domains (id, app_id, hostname, port, https, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    id,
                    app_id,
                    hostname,
                    i64::from(port),
                    i64::from(https),
                    dt_to_text(now)
                ],
            )
            .map_err(|e| match e {
                rusqlite::Error::SqliteFailure(err, _)
                    if err.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    LithiumError::Conflict(format!("domain '{hostname}' is already in use"))
                }
                other => LithiumError::from(other),
            })?;
            Ok(())
        })?;
        self.get_domain(&id)
    }

    pub fn delete_domain(&self, id: &str) -> Result<Domain> {
        let domain = self.get_domain(id)?;
        self.with_write(|conn| {
            conn.execute("DELETE FROM domains WHERE id = ?1", params![id])?;
            Ok(())
        })?;
        Ok(domain)
    }

    // ----- volumes ----------------------------------------------------------

    pub fn list_volumes(&self, app_id: &str) -> Result<Vec<Volume>> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, app_id, name, mount_path, created_at FROM volumes \
                 WHERE app_id = ?1 ORDER BY name",
            )?;
            let rows = stmt.query_map(params![app_id], |row| {
                Ok(Volume {
                    id: row.get(0)?,
                    app_id: row.get(1)?,
                    name: row.get(2)?,
                    mount_path: row.get(3)?,
                    created_at: parse_dt(&row.get::<_, String>(4)?, "created_at")
                        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
                })
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    pub fn create_volume(&self, app_id: &str, name: &str, mount_path: &str) -> Result<Volume> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = crate::now();
        self.with_write(|conn| {
            conn.execute(
                "INSERT INTO volumes (id, app_id, name, mount_path, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, app_id, name, mount_path, dt_to_text(now)],
            )
            .map_err(|e| match e {
                rusqlite::Error::SqliteFailure(err, _)
                    if err.code == rusqlite::ErrorCode::ConstraintViolation =>
                {
                    LithiumError::Conflict(format!("volume '{name}' already exists"))
                }
                other => LithiumError::from(other),
            })?;
            Ok(())
        })?;
        Ok(Volume {
            id,
            app_id: app_id.to_string(),
            name: name.to_string(),
            mount_path: mount_path.to_string(),
            created_at: now,
        })
    }

    pub fn delete_volume(&self, app_id: &str, volume_id: &str) -> Result<Volume> {
        let volume = self.with_read(|conn| {
            conn.query_row(
                "SELECT id, app_id, name, mount_path, created_at FROM volumes \
                 WHERE id = ?1 AND app_id = ?2",
                params![volume_id, app_id],
                |row| {
                    Ok(Volume {
                        id: row.get(0)?,
                        app_id: row.get(1)?,
                        name: row.get(2)?,
                        mount_path: row.get(3)?,
                        created_at: parse_dt(&row.get::<_, String>(4)?, "created_at")
                            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| LithiumError::NotFound("volume not found".into()))
        })?;
        self.with_write(|conn| {
            conn.execute("DELETE FROM volumes WHERE id = ?1", params![volume_id])?;
            Ok(())
        })?;
        Ok(volume)
    }

    // ----- webhooks ---------------------------------------------------------

    /// Return the webhook secret of an application, generating one if needed.
    pub fn ensure_webhook_secret(&self, app_id: &str) -> Result<String> {
        if let Some(secret) = self.get_webhook_secret(app_id)? {
            return Ok(secret);
        }
        let secret = random_hex(32);
        self.with_write(|conn| {
            conn.execute(
                "INSERT OR IGNORE INTO webhooks (app_id, secret) VALUES (?1, ?2)",
                params![app_id, secret],
            )?;
            Ok(())
        })?;
        self.get_webhook_secret(app_id)?
            .ok_or_else(|| LithiumError::Internal("webhook secret was not stored".into()))
    }

    pub fn get_webhook_secret(&self, app_id: &str) -> Result<Option<String>> {
        self.with_read(|conn| {
            Ok(conn
                .query_row(
                    "SELECT secret FROM webhooks WHERE app_id = ?1",
                    params![app_id],
                    |r| r.get(0),
                )
                .optional()?)
        })
    }

    pub fn rotate_webhook_secret(&self, app_id: &str) -> Result<String> {
        let secret = random_hex(32);
        self.with_write(|conn| {
            conn.execute(
                "INSERT INTO webhooks (app_id, secret) VALUES (?1, ?2) \
                 ON CONFLICT(app_id) DO UPDATE SET secret = excluded.secret",
                params![app_id, secret],
            )?;
            Ok(())
        })?;
        Ok(secret)
    }

    /// Record a webhook delivery id. Returns `false` for a replayed delivery.
    pub fn record_webhook_delivery(&self, app_id: &str, delivery_id: &str) -> Result<bool> {
        self.with_write(|conn| {
            let inserted = conn.execute(
                "INSERT OR IGNORE INTO webhook_deliveries (app_id, delivery_id, received_at) \
                 VALUES (?1, ?2, ?3)",
                params![app_id, delivery_id, dt_to_text(crate::now())],
            )?;
            Ok(inserted > 0)
        })
    }

    /// Remove one delivery claim, used when queueing the deployment fails so a
    /// provider redelivery is not discarded as a duplicate.
    pub fn remove_webhook_delivery(&self, app_id: &str, delivery_id: &str) -> Result<()> {
        self.with_write(|conn| {
            conn.execute(
                "DELETE FROM webhook_deliveries WHERE app_id = ?1 AND delivery_id = ?2",
                params![app_id, delivery_id],
            )?;
            Ok(())
        })
    }

    /// Delete webhook delivery records older than the given time.
    pub fn prune_webhook_deliveries(&self, older_than: DateTime<Utc>) -> Result<usize> {
        let cutoff = dt_to_text(older_than);
        self.with_write(|conn| {
            let count = conn.execute(
                "DELETE FROM webhook_deliveries WHERE received_at < ?1",
                params![cutoff],
            )?;
            Ok(count)
        })
    }

    // ----- audit ------------------------------------------------------------

    pub fn add_audit(&self, actor: &str, action: &str, detail: &str) -> Result<()> {
        self.with_write(|conn| {
            conn.execute(
                "INSERT INTO audit_log (at, actor, action, detail) VALUES (?1, ?2, ?3, ?4)",
                params![dt_to_text(crate::now()), actor, action, detail],
            )?;
            Ok(())
        })
    }

    pub fn list_audit(&self, limit: u32) -> Result<Vec<AuditEntry>> {
        let limit = limit.clamp(1, 500) as i64;
        self.with_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, at, actor, action, detail FROM audit_log ORDER BY id DESC LIMIT ?1",
            )?;
            let rows = stmt.query_map(params![limit], |row| {
                Ok(AuditEntry {
                    id: row.get(0)?,
                    at: parse_dt(&row.get::<_, String>(1)?, "at")
                        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
                    actor: row.get(2)?,
                    action: row.get(3)?,
                    detail: row.get(4)?,
                })
            })?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

/// Restore a database file from a backup produced by [`Database::backup_to`].
///
/// The backup is integrity-checked first, and copied atomically. The caller
/// must ensure no daemon has the database open.
pub fn restore_database(
    database_path: &std::path::Path,
    backup_path: &std::path::Path,
) -> Result<()> {
    {
        let backup = rusqlite::Connection::open_with_flags(
            backup_path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let result: String = backup.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
        if result != "ok" {
            return Err(LithiumError::Invalid(format!(
                "backup failed integrity check: {result}"
            )));
        }
        let has_migrations: i64 = backup.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='schema_migrations'",
            [],
            |r| r.get(0),
        )?;
        if has_migrations == 0 {
            return Err(LithiumError::Invalid(
                "backup is not a Lithium database".into(),
            ));
        }
    }
    if let Some(parent) = database_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = database_path.with_extension("restore.tmp");
    std::fs::copy(backup_path, &temp)?;
    std::fs::rename(&temp, database_path)?;
    for suffix in ["-wal", "-shm"] {
        let sidecar = std::path::PathBuf::from(format!("{}{}", database_path.display(), suffix));
        if sidecar.exists() {
            std::fs::remove_file(sidecar)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;
    use lithium_core::model::ApplicationInput;

    fn seed(db: &Database) -> String {
        db.create_application(
            "demo",
            &ApplicationInput {
                name: "Demo".into(),
                repo_url: Some("https://github.com/example/app.git".into()),
                ..Default::default()
            },
        )
        .unwrap()
        .id
    }

    #[test]
    fn env_vars_upsert_and_delete() {
        let db = Database::open_in_memory().unwrap();
        let app = seed(&db);
        let first = db
            .upsert_env_var(&app, "API_KEY", "secret1", true, EnvScope::Runtime)
            .unwrap();
        assert_eq!(first.display_value(), "••••••••");
        let second = db
            .upsert_env_var(&app, "API_KEY", "secret2", true, EnvScope::Both)
            .unwrap();
        assert_eq!(first.id, second.id);
        assert_eq!(db.list_env_vars(&app).unwrap().len(), 1);
        assert_eq!(
            db.get_env_var(&app, "API_KEY").unwrap().unwrap().value,
            "secret2"
        );
        db.delete_env_var(&app, "API_KEY").unwrap();
        assert!(db.delete_env_var(&app, "API_KEY").is_err());
    }

    #[test]
    fn domains_are_unique() {
        let db = Database::open_in_memory().unwrap();
        let app = seed(&db);
        let d = db
            .create_domain(&app, "app.example.com", 3000, true)
            .unwrap();
        assert_eq!(d.hostname, "app.example.com");
        assert!(matches!(
            db.create_domain(&app, "app.example.com", 3000, true),
            Err(LithiumError::Conflict(_))
        ));
        db.delete_domain(&d.id).unwrap();
        assert!(db.list_domains(None).unwrap().is_empty());
    }

    #[test]
    fn volumes_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        let app = seed(&db);
        let v = db.create_volume(&app, "uploads", "/app/uploads").unwrap();
        assert_eq!(db.list_volumes(&app).unwrap().len(), 1);
        assert!(matches!(
            db.create_volume(&app, "uploads", "/x"),
            Err(LithiumError::Conflict(_))
        ));
        db.delete_volume(&app, &v.id).unwrap();
        assert!(db.list_volumes(&app).unwrap().is_empty());
    }

    #[test]
    fn webhooks_rotate_and_replay_protection() {
        let db = Database::open_in_memory().unwrap();
        let app = seed(&db);
        let s1 = db.ensure_webhook_secret(&app).unwrap();
        let s2 = db.ensure_webhook_secret(&app).unwrap();
        assert_eq!(s1, s2);
        assert_eq!(s1.len(), 64);
        let s3 = db.rotate_webhook_secret(&app).unwrap();
        assert_ne!(s1, s3);
        assert!(db.record_webhook_delivery(&app, "delivery-1").unwrap());
        assert!(!db.record_webhook_delivery(&app, "delivery-1").unwrap());
    }

    #[test]
    fn settings_and_audit() {
        let db = Database::open_in_memory().unwrap();
        assert!(db.get_setting("k").unwrap().is_none());
        db.set_setting("k", "v").unwrap();
        db.set_setting("k", "v2").unwrap();
        assert_eq!(db.get_setting("k").unwrap().as_deref(), Some("v2"));
        db.add_audit("admin", "app.create", "demo").unwrap();
        let entries = db.list_audit(10).unwrap();
        assert_eq!(entries[0].action, "app.create");
    }
}

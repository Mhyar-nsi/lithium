use lithium_core::model::{
    Application, ApplicationInput, BuildConfig, BuildStrategy, HealthConfig, ResourceLimits,
    RuntimeKind,
};
use lithium_core::{LithiumError, Result};
use rusqlite::{params, OptionalExtension, Row};
use serde::{Deserialize, Serialize};

use crate::{dt_to_text, parse_dt, SqliteDb};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StoredConfig {
    pub build: BuildConfig,
    pub health: HealthConfig,
    pub resources: ResourceLimits,
    #[serde(default = "default_restart_policy")]
    pub restart_policy: String,
    #[serde(default = "default_startup_timeout")]
    pub startup_timeout_secs: u64,
    #[serde(default = "default_shutdown_timeout")]
    pub shutdown_timeout_secs: u64,
}

pub(crate) fn default_restart_policy() -> String {
    "on-failure".to_string()
}

pub(crate) fn default_startup_timeout() -> u64 {
    30
}

pub(crate) fn default_shutdown_timeout() -> u64 {
    15
}

const APP_COLUMNS: &str = "id, name, description, repo_url, branch, commit_sha, build_strategy, \
runtime, config_json, port, enabled, created_at, updated_at, last_deployed_at";

fn row_to_application(row: &Row<'_>) -> rusqlite::Result<Application> {
    let id: String = row.get(0)?;
    let config_json: String = row.get(8)?;
    let strategy: String = row.get(6)?;
    let runtime: String = row.get(7)?;
    let port: Option<i64> = row.get(9)?;
    let enabled: i64 = row.get(10)?;
    let mut app = Application {
        id,
        name: row.get(1)?,
        description: row.get(2)?,
        repo_url: row.get(3)?,
        branch: row.get(4)?,
        commit_sha: row.get(5)?,
        build_strategy: BuildStrategy::parse(&strategy).unwrap_or_default(),
        runtime: RuntimeKind::parse(&runtime).unwrap_or_default(),
        build: Default::default(),
        health: Default::default(),
        resources: Default::default(),
        port: port.and_then(|p| u16::try_from(p).ok()),
        restart_policy: "on-failure".to_string(),
        startup_timeout_secs: 30,
        shutdown_timeout_secs: 15,
        enabled: enabled != 0,
        created_at: parse_dt(&row.get::<_, String>(11)?, "created_at")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
        updated_at: parse_dt(&row.get::<_, String>(12)?, "updated_at")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
        last_deployed_at: match row.get::<_, Option<String>>(13)? {
            Some(text) => Some(
                parse_dt(&text, "last_deployed_at")
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
            ),
            None => None,
        },
    };
    let stored: StoredConfig =
        serde_json::from_str(&config_json).unwrap_or_else(|_| StoredConfig {
            build: BuildConfig::default(),
            health: HealthConfig::default(),
            resources: ResourceLimits::default(),
            restart_policy: default_restart_policy(),
            startup_timeout_secs: default_startup_timeout(),
            shutdown_timeout_secs: default_shutdown_timeout(),
        });
    app.build = stored.build;
    app.health = stored.health;
    app.resources = stored.resources;
    app.restart_policy = stored.restart_policy;
    app.startup_timeout_secs = stored.startup_timeout_secs;
    app.shutdown_timeout_secs = stored.shutdown_timeout_secs;
    Ok(app)
}

impl SqliteDb {
    /// List all applications ordered by name.
    pub fn list_applications(&self) -> Result<Vec<Application>> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {APP_COLUMNS} FROM applications ORDER BY name COLLATE NOCASE"
            ))?;
            let rows = stmt.query_map([], row_to_application)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// Fetch one application by id.
    pub fn get_application(&self, id: &str) -> Result<Application> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {APP_COLUMNS} FROM applications WHERE id = ?1"
            ))?;
            stmt.query_row(params![id], row_to_application)
                .optional()?
                .ok_or_else(|| LithiumError::NotFound(format!("application '{id}' not found")))
        })
    }

    /// True when an application with this id exists.
    pub fn application_exists(&self, id: &str) -> Result<bool> {
        self.with_read(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM applications WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )?;
            Ok(count > 0)
        })
    }

    /// Create an application with a caller-provided unique id.
    pub fn create_application(&self, id: &str, input: &ApplicationInput) -> Result<Application> {
        let now = crate::now();
        let stored = stored_config(input);
        let config_json = serde_json::to_string(&stored)?;
        let now_text = dt_to_text(now);
        self.with_write(|conn| {
            conn.execute(
                "INSERT INTO applications (id, name, description, repo_url, branch, commit_sha, \
                 build_strategy, runtime, config_json, port, enabled, created_at, updated_at, \
                 last_deployed_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12, NULL)",
                params![
                    id,
                    input.name.trim(),
                    input.description.trim(),
                    input.repo_url,
                    input.branch,
                    input.commit_sha,
                    input.build_strategy.as_str(),
                    input.runtime.as_str(),
                    config_json,
                    input.port.map(i64::from),
                    i64::from(input.enabled),
                    now_text,
                ],
            )
            .map_err(map_unique)?;
            Ok(())
        })?;
        self.get_application(id)
    }

    /// Update an application definition. Deployment timestamps are preserved.
    pub fn update_application(&self, id: &str, input: &ApplicationInput) -> Result<Application> {
        let now = dt_to_text(crate::now());
        let stored = stored_config(input);
        let config_json = serde_json::to_string(&stored)?;
        self.with_write(|conn| {
            let changed = conn.execute(
                "UPDATE applications SET name = ?2, description = ?3, repo_url = ?4, branch = ?5, \
                 commit_sha = ?6, build_strategy = ?7, runtime = ?8, config_json = ?9, port = ?10, \
                 enabled = ?11, updated_at = ?12 WHERE id = ?1",
                params![
                    id,
                    input.name.trim(),
                    input.description.trim(),
                    input.repo_url,
                    input.branch,
                    input.commit_sha,
                    input.build_strategy.as_str(),
                    input.runtime.as_str(),
                    config_json,
                    input.port.map(i64::from),
                    i64::from(input.enabled),
                    now,
                ],
            )?;
            if changed == 0 {
                return Err(LithiumError::NotFound(format!(
                    "application '{id}' not found"
                )));
            }
            Ok(())
        })?;
        self.get_application(id)
    }

    /// Delete an application record. Persistent files under the data directory
    /// are never deleted by this operation.
    pub fn delete_application(&self, id: &str) -> Result<()> {
        self.with_write(|conn| {
            let changed = conn.execute("DELETE FROM applications WHERE id = ?1", params![id])?;
            if changed == 0 {
                return Err(LithiumError::NotFound(format!(
                    "application '{id}' not found"
                )));
            }
            Ok(())
        })
    }

    /// Record a successful deployment timestamp.
    pub fn set_last_deployed(&self, id: &str, at: chrono::DateTime<chrono::Utc>) -> Result<()> {
        let text = dt_to_text(at);
        self.with_write(|conn| {
            conn.execute(
                "UPDATE applications SET last_deployed_at = ?2, updated_at = ?2 WHERE id = ?1",
                params![id, text],
            )?;
            Ok(())
        })
    }

    /// Count applications.
    pub fn count_applications(&self) -> Result<u64> {
        self.with_read(|conn| {
            let count: i64 =
                conn.query_row("SELECT COUNT(*) FROM applications", [], |r| r.get(0))?;
            Ok(count as u64)
        })
    }
}

pub(crate) fn stored_config(input: &ApplicationInput) -> StoredConfig {
    StoredConfig {
        build: input.build.clone(),
        health: input.health.clone(),
        resources: input.resources.clone(),
        restart_policy: input.restart_policy.clone(),
        startup_timeout_secs: input.startup_timeout_secs,
        shutdown_timeout_secs: input.shutdown_timeout_secs,
    }
}

fn map_unique(err: rusqlite::Error) -> LithiumError {
    match err {
        rusqlite::Error::SqliteFailure(e, _)
            if e.code == rusqlite::ErrorCode::ConstraintViolation =>
        {
            LithiumError::Conflict("application identifier already exists".into())
        }
        other => LithiumError::from(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;

    fn input(name: &str) -> ApplicationInput {
        ApplicationInput {
            name: name.into(),
            repo_url: Some("https://github.com/example/app.git".into()),
            ..Default::default()
        }
    }

    #[test]
    fn application_crud_roundtrip() {
        let db = Database::open_in_memory().unwrap();
        let app = db.create_application("demo", &input("Demo")).unwrap();
        assert_eq!(app.name, "Demo");
        assert_eq!(app.build_strategy, BuildStrategy::Native);
        assert!(db.application_exists("demo").unwrap());
        assert!(matches!(
            db.create_application("demo", &input("Again")),
            Err(LithiumError::Conflict(_))
        ));

        let mut updated = input("Renamed");
        updated.resources.memory_max_mb = Some(256);
        updated.port = Some(3000);
        let app = db.update_application("demo", &updated).unwrap();
        assert_eq!(app.name, "Renamed");
        assert_eq!(app.resources.memory_max_mb, Some(256));
        assert_eq!(app.port, Some(3000));

        let all = db.list_applications().unwrap();
        assert_eq!(all.len(), 1);
        db.delete_application("demo").unwrap();
        assert!(matches!(
            db.get_application("demo"),
            Err(LithiumError::NotFound(_))
        ));
    }

    #[test]
    fn missing_application_is_not_found() {
        let db = Database::open_in_memory().unwrap();
        assert!(matches!(
            db.update_application("nope", &input("x")),
            Err(LithiumError::NotFound(_))
        ));
        assert!(matches!(
            db.delete_application("nope"),
            Err(LithiumError::NotFound(_))
        ));
    }
}

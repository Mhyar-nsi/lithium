//! Application operations for PostgreSQL.

use chrono::{DateTime, Utc};
use lithium_core::model::{Application, ApplicationInput, BuildStrategy, RuntimeKind};
use lithium_core::{LithiumError, Result};
use postgres::Row;

use crate::apps::{
    default_restart_policy, default_shutdown_timeout, default_startup_timeout, stored_config,
    StoredConfig,
};
use crate::postgres::{pg_conflict, pg_err, PostgresDb};
use crate::{dt_to_text, parse_dt};

const APP_COLUMNS: &str = "id, name, description, repo_url, branch, commit_sha, build_strategy, \
runtime, config_json, port, enabled, created_at, updated_at, last_deployed_at";

fn row_to_application(row: &Row) -> Result<Application> {
    let config_json: String = row.get(8);
    let strategy: String = row.get(6);
    let runtime: String = row.get(7);
    let port: Option<i32> = row.get(9);
    let enabled: bool = row.get(10);
    let mut app = Application {
        id: row.get(0),
        name: row.get(1),
        description: row.get(2),
        repo_url: row.get(3),
        branch: row.get(4),
        commit_sha: row.get(5),
        build_strategy: BuildStrategy::parse(&strategy).unwrap_or_default(),
        runtime: RuntimeKind::parse(&runtime).unwrap_or_default(),
        build: Default::default(),
        health: Default::default(),
        resources: Default::default(),
        port: port.and_then(|p| u16::try_from(p).ok()),
        restart_policy: default_restart_policy(),
        startup_timeout_secs: default_startup_timeout(),
        shutdown_timeout_secs: default_shutdown_timeout(),
        enabled,
        created_at: parse_dt(&row.get::<_, String>(11), "created_at")?,
        updated_at: parse_dt(&row.get::<_, String>(12), "updated_at")?,
        last_deployed_at: match row.get::<_, Option<String>>(13) {
            Some(text) => Some(parse_dt(&text, "last_deployed_at")?),
            None => None,
        },
    };
    let stored: StoredConfig =
        serde_json::from_str(&config_json).unwrap_or_else(|_| StoredConfig {
            build: Default::default(),
            health: Default::default(),
            resources: Default::default(),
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

impl PostgresDb {
    /// List all applications ordered by name.
    pub fn list_applications(&self) -> Result<Vec<Application>> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    &format!("SELECT {APP_COLUMNS} FROM applications ORDER BY lower(name)"),
                    &[],
                )
                .map_err(pg_err)?;
            rows.iter().map(row_to_application).collect()
        })
    }

    /// Fetch one application by id.
    pub fn get_application(&self, id: &str) -> Result<Application> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    &format!("SELECT {APP_COLUMNS} FROM applications WHERE id = $1"),
                    &[&id],
                )
                .map_err(pg_err)?;
            match rows.first() {
                Some(row) => row_to_application(row),
                None => Err(LithiumError::NotFound(format!(
                    "application '{id}' not found"
                ))),
            }
        })
    }

    /// True when an application with this id exists.
    pub fn application_exists(&self, id: &str) -> Result<bool> {
        self.with_conn(|client| {
            let row = client
                .query_one(
                    "SELECT EXISTS(SELECT 1 FROM applications WHERE id = $1)",
                    &[&id],
                )
                .map_err(pg_err)?;
            Ok(row.get::<_, bool>(0))
        })
    }

    /// Create an application with a caller-provided unique id.
    pub fn create_application(&self, id: &str, input: &ApplicationInput) -> Result<Application> {
        let now = dt_to_text(crate::now());
        let stored = stored_config(input);
        let config_json = serde_json::to_string(&stored)?;
        self.with_conn(|client| {
            client
                .execute(
                    "INSERT INTO applications (id, name, description, repo_url, branch, commit_sha, \
                     build_strategy, runtime, config_json, port, enabled, created_at, updated_at, \
                     last_deployed_at) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $12, NULL)",
                    &[
                        &id,
                        &input.name.trim(),
                        &input.description.trim(),
                        &input.repo_url,
                        &input.branch,
                        &input.commit_sha,
                        &input.build_strategy.as_str(),
                        &input.runtime.as_str(),
                        &config_json,
                        &input.port.map(i32::from),
                        &input.enabled,
                        &now,
                    ],
                )
                .map_err(|e| {
                    pg_conflict(
                        e,
                        &["applications_pkey"],
                        "application identifier already exists",
                    )
                })?;
            Ok(())
        })?;
        self.get_application(id)
    }

    /// Update an application definition. Deployment timestamps are preserved.
    pub fn update_application(&self, id: &str, input: &ApplicationInput) -> Result<Application> {
        let now = dt_to_text(crate::now());
        let stored = stored_config(input);
        let config_json = serde_json::to_string(&stored)?;
        self.with_conn(|client| {
            let changed = client
                .execute(
                    "UPDATE applications SET name = $2, description = $3, repo_url = $4, branch = $5, \
                     commit_sha = $6, build_strategy = $7, runtime = $8, config_json = $9, port = $10, \
                     enabled = $11, updated_at = $12 WHERE id = $1",
                    &[
                        &id,
                        &input.name.trim(),
                        &input.description.trim(),
                        &input.repo_url,
                        &input.branch,
                        &input.commit_sha,
                        &input.build_strategy.as_str(),
                        &input.runtime.as_str(),
                        &config_json,
                        &input.port.map(i32::from),
                        &input.enabled,
                        &now,
                    ],
                )
                .map_err(pg_err)?;
            if changed == 0 {
                return Err(LithiumError::NotFound(format!(
                    "application '{id}' not found"
                )));
            }
            Ok(())
        })?;
        self.get_application(id)
    }

    /// Delete an application record. Persistent files are never deleted here.
    pub fn delete_application(&self, id: &str) -> Result<()> {
        self.with_conn(|client| {
            let changed = client
                .execute("DELETE FROM applications WHERE id = $1", &[&id])
                .map_err(pg_err)?;
            if changed == 0 {
                return Err(LithiumError::NotFound(format!(
                    "application '{id}' not found"
                )));
            }
            Ok(())
        })
    }

    /// Record a successful deployment timestamp.
    pub fn set_last_deployed(&self, id: &str, at: DateTime<Utc>) -> Result<()> {
        let text = dt_to_text(at);
        self.with_conn(|client| {
            client
                .execute(
                    "UPDATE applications SET last_deployed_at = $2, updated_at = $2 WHERE id = $1",
                    &[&id, &text],
                )
                .map_err(pg_err)?;
            Ok(())
        })
    }

    /// Count applications.
    pub fn count_applications(&self) -> Result<u64> {
        self.with_conn(|client| {
            let row = client
                .query_one("SELECT COUNT(*) FROM applications", &[])
                .map_err(pg_err)?;
            Ok(row.get::<_, i64>(0) as u64)
        })
    }
}

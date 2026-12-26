use lithium_core::model::{Deployment, DeploymentState, Trigger};
use lithium_core::{LithiumError, Result};
use rusqlite::{params, OptionalExtension, Row};

use crate::{dt_to_text, parse_dt, SqliteDb};

const DEPLOYMENT_COLUMNS: &str = "id, app_id, commit_sha, previous_deployment_id, state, trigger, \
started_at, finished_at, error, release_dir, image, build_metadata";

fn row_to_deployment(row: &Row<'_>) -> rusqlite::Result<Deployment> {
    let state: String = row.get(4)?;
    let trigger: String = row.get(5)?;
    let metadata: String = row.get(11)?;
    Ok(Deployment {
        id: row.get(0)?,
        app_id: row.get(1)?,
        commit_sha: row.get(2)?,
        previous_deployment_id: row.get(3)?,
        state: DeploymentState::parse(&state).unwrap_or(DeploymentState::Failed),
        trigger: Trigger::parse(&trigger),
        started_at: parse_dt(&row.get::<_, String>(6)?, "started_at")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
        finished_at: match row.get::<_, Option<String>>(7)? {
            Some(text) => Some(
                parse_dt(&text, "finished_at")
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
            ),
            None => None,
        },
        error: row.get(8)?,
        release_dir: row.get(9)?,
        image: row.get(10)?,
        build_metadata: serde_json::from_str(&metadata).unwrap_or(serde_json::Value::Null),
    })
}

impl SqliteDb {
    /// Insert a new deployment in the `queued` state.
    pub fn create_deployment(
        &self,
        app_id: &str,
        trigger: Trigger,
        previous_deployment_id: Option<&str>,
    ) -> Result<Deployment> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = crate::now();
        self.with_write(|conn| {
            conn.execute(
                "INSERT INTO deployments (id, app_id, state, trigger, started_at, previous_deployment_id, \
                 build_metadata) VALUES (?1, ?2, 'queued', ?3, ?4, ?5, '{}')",
                params![id, app_id, trigger.as_str(), dt_to_text(now), previous_deployment_id],
            )?;
            Ok(())
        })?;
        self.get_deployment(&id)
    }

    /// Fetch a deployment by id.
    pub fn get_deployment(&self, id: &str) -> Result<Deployment> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {DEPLOYMENT_COLUMNS} FROM deployments WHERE id = ?1"
            ))?;
            stmt.query_row(params![id], row_to_deployment)
                .optional()?
                .ok_or_else(|| LithiumError::NotFound(format!("deployment '{id}' not found")))
        })
    }

    /// Update only the state of a deployment.
    pub fn set_deployment_state(&self, id: &str, state: DeploymentState) -> Result<()> {
        let terminal = state.is_terminal();
        self.with_write(|conn| {
            if terminal {
                let now = dt_to_text(crate::now());
                conn.execute(
                    "UPDATE deployments SET state = ?2, finished_at = ?3 WHERE id = ?1",
                    params![id, state.as_str(), now],
                )?;
            } else {
                conn.execute(
                    "UPDATE deployments SET state = ?2 WHERE id = ?1",
                    params![id, state.as_str()],
                )?;
            }
            Ok(())
        })
    }

    /// Update mutable execution details of a deployment.
    pub fn update_deployment_execution(
        &self,
        id: &str,
        commit_sha: Option<&str>,
        release_dir: Option<&str>,
        image: Option<&str>,
        previous_deployment_id: Option<&str>,
    ) -> Result<()> {
        self.with_write(|conn| {
            conn.execute(
                "UPDATE deployments SET commit_sha = COALESCE(?2, commit_sha), \
                 release_dir = COALESCE(?3, release_dir), image = COALESCE(?4, image), \
                 previous_deployment_id = COALESCE(?5, previous_deployment_id) WHERE id = ?1",
                params![id, commit_sha, release_dir, image, previous_deployment_id],
            )?;
            Ok(())
        })
    }

    /// Store structured build metadata.
    pub fn set_deployment_metadata(&self, id: &str, metadata: &serde_json::Value) -> Result<()> {
        let text = serde_json::to_string(metadata)?;
        self.with_write(|conn| {
            conn.execute(
                "UPDATE deployments SET build_metadata = ?2 WHERE id = ?1",
                params![id, text],
            )?;
            Ok(())
        })
    }

    /// Finish a deployment in a terminal state with an optional error message.
    pub fn finish_deployment(
        &self,
        id: &str,
        state: DeploymentState,
        error: Option<&str>,
    ) -> Result<()> {
        if !state.is_terminal() {
            return Err(LithiumError::Invalid(
                "finish_deployment requires a terminal state".into(),
            ));
        }
        let now = dt_to_text(crate::now());
        self.with_write(|conn| {
            let changed = conn.execute(
                "UPDATE deployments SET state = ?2, finished_at = ?3, error = ?4 WHERE id = ?1",
                params![id, state.as_str(), now, error],
            )?;
            if changed == 0 {
                return Err(LithiumError::NotFound(format!(
                    "deployment '{id}' not found"
                )));
            }
            Ok(())
        })
    }

    /// List deployments, newest first. Optionally filtered by application.
    pub fn list_deployments(
        &self,
        app_id: Option<&str>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<Deployment>> {
        let limit = limit.clamp(1, 200) as i64;
        let offset = offset as i64;
        self.with_read(|conn| {
            let mut out = Vec::new();
            if let Some(app_id) = app_id {
                let mut stmt = conn.prepare(&format!(
                    "SELECT {DEPLOYMENT_COLUMNS} FROM deployments WHERE app_id = ?1 \
                     ORDER BY started_at DESC, id DESC LIMIT ?2 OFFSET ?3"
                ))?;
                let rows = stmt.query_map(params![app_id, limit, offset], row_to_deployment)?;
                for row in rows {
                    out.push(row?);
                }
            } else {
                let mut stmt = conn.prepare(&format!(
                    "SELECT {DEPLOYMENT_COLUMNS} FROM deployments \
                     ORDER BY started_at DESC, id DESC LIMIT ?1 OFFSET ?2"
                ))?;
                let rows = stmt.query_map(params![limit, offset], row_to_deployment)?;
                for row in rows {
                    out.push(row?);
                }
            }
            Ok(out)
        })
    }

    /// Count deployments, optionally for one application.
    pub fn count_deployments(&self, app_id: Option<&str>) -> Result<u64> {
        self.with_read(|conn| {
            let count: i64 = match app_id {
                Some(app_id) => conn.query_row(
                    "SELECT COUNT(*) FROM deployments WHERE app_id = ?1",
                    params![app_id],
                    |r| r.get(0),
                )?,
                None => conn.query_row("SELECT COUNT(*) FROM deployments", [], |r| r.get(0))?,
            };
            Ok(count as u64)
        })
    }

    /// Latest deployment of an application.
    pub fn latest_deployment(&self, app_id: &str) -> Result<Option<Deployment>> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {DEPLOYMENT_COLUMNS} FROM deployments WHERE app_id = ?1 \
                 ORDER BY started_at DESC, id DESC LIMIT 1"
            ))?;
            Ok(stmt
                .query_row(params![app_id], row_to_deployment)
                .optional()?)
        })
    }

    /// Latest successful deployment of an application, optionally excluding one.
    pub fn latest_successful_deployment(
        &self,
        app_id: &str,
        exclude: Option<&str>,
    ) -> Result<Option<Deployment>> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {DEPLOYMENT_COLUMNS} FROM deployments \
                 WHERE app_id = ?1 AND state = 'successful' AND (?2 IS NULL OR id != ?2) \
                 ORDER BY finished_at DESC, started_at DESC LIMIT 1"
            ))?;
            Ok(stmt
                .query_row(params![app_id, exclude], row_to_deployment)
                .optional()?)
        })
    }

    /// Active (non-terminal) deployments, used for conflict checks and recovery.
    pub fn active_deployments(&self) -> Result<Vec<Deployment>> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {DEPLOYMENT_COLUMNS} FROM deployments \
                 WHERE state NOT IN ('successful', 'failed', 'cancelled') ORDER BY started_at"
            ))?;
            let rows = stmt.query_map([], row_to_deployment)?;
            Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
        })
    }

    /// Active deployment for a specific application.
    pub fn active_deployment_for(&self, app_id: &str) -> Result<Option<Deployment>> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {DEPLOYMENT_COLUMNS} FROM deployments \
                 WHERE app_id = ?1 AND state NOT IN ('successful', 'failed', 'cancelled') \
                 ORDER BY started_at DESC LIMIT 1"
            ))?;
            Ok(stmt
                .query_row(params![app_id], row_to_deployment)
                .optional()?)
        })
    }

    /// Mark every active deployment as failed. Used after a daemon restart so
    /// that interrupted jobs are not left permanently running.
    pub fn fail_interrupted_deployments(&self, reason: &str) -> Result<Vec<Deployment>> {
        let active = self.active_deployments()?;
        if active.is_empty() {
            return Ok(active);
        }
        let now = dt_to_text(crate::now());
        self.with_write(|conn| {
            let tx = conn.transaction()?;
            for dep in &active {
                tx.execute(
                    "UPDATE deployments SET state = 'failed', finished_at = ?2, error = COALESCE(error, ?3) \
                     WHERE id = ?1",
                    params![dep.id, now, reason],
                )?;
            }
            tx.commit()?;
            Ok(())
        })?;
        Ok(active)
    }

    /// Prune deployment records older than `keep` newest entries for an app.
    /// Returns the ids of removed records so log files can be cleaned.
    pub fn prune_deployments(&self, app_id: &str, keep: u32) -> Result<Vec<String>> {
        let keep = keep as i64;
        self.with_write(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id FROM deployments WHERE app_id = ?1 AND state IN ('successful','failed','cancelled') \
                 ORDER BY started_at DESC LIMIT -1 OFFSET ?2",
            )?;
            let ids: Vec<String> = stmt
                .query_map(params![app_id, keep], |row| row.get(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            drop(stmt);
            for id in &ids {
                conn.execute("DELETE FROM deployments WHERE id = ?1", params![id])?;
            }
            Ok(ids)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;
    use lithium_core::model::ApplicationInput;

    fn seed(db: &Database) -> String {
        let app = db
            .create_application(
                "demo",
                &ApplicationInput {
                    name: "Demo".into(),
                    repo_url: Some("https://github.com/example/app.git".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        app.id
    }

    #[test]
    fn deployment_lifecycle_records() {
        let db = Database::open_in_memory().unwrap();
        let app_id = seed(&db);
        let dep = db
            .create_deployment(&app_id, Trigger::Manual, None)
            .unwrap();
        assert_eq!(dep.state, DeploymentState::Queued);
        db.set_deployment_state(&dep.id, DeploymentState::Preparing)
            .unwrap();
        db.set_deployment_state(&dep.id, DeploymentState::Failed)
            .unwrap();
        let stored = db.get_deployment(&dep.id).unwrap();
        assert_eq!(stored.state, DeploymentState::Failed);
        assert!(stored.finished_at.is_some());
        assert_eq!(db.count_deployments(Some(&app_id)).unwrap(), 1);
        assert_eq!(db.list_deployments(Some(&app_id), 10, 0).unwrap().len(), 1);
    }

    #[test]
    fn interrupted_deployments_are_failed() {
        let db = Database::open_in_memory().unwrap();
        let app_id = seed(&db);
        let dep = db.create_deployment(&app_id, Trigger::Cli, None).unwrap();
        db.set_deployment_state(&dep.id, DeploymentState::Building)
            .unwrap();
        let changed = db.fail_interrupted_deployments("daemon restarted").unwrap();
        assert_eq!(changed.len(), 1);
        let stored = db.get_deployment(&dep.id).unwrap();
        assert_eq!(stored.state, DeploymentState::Failed);
        assert_eq!(stored.error.as_deref(), Some("daemon restarted"));
        assert!(db.active_deployments().unwrap().is_empty());
    }

    #[test]
    fn successful_lookup_skips_failed() {
        let db = Database::open_in_memory().unwrap();
        let app_id = seed(&db);
        let good = db
            .create_deployment(&app_id, Trigger::Manual, None)
            .unwrap();
        db.finish_deployment(&good.id, DeploymentState::Successful, None)
            .unwrap();
        let bad = db
            .create_deployment(&app_id, Trigger::Manual, Some(&good.id))
            .unwrap();
        db.finish_deployment(&bad.id, DeploymentState::Failed, Some("boom"))
            .unwrap();
        let latest = db
            .latest_successful_deployment(&app_id, None)
            .unwrap()
            .unwrap();
        assert_eq!(latest.id, good.id);
    }

    #[test]
    fn deleting_application_cascades() {
        let db = Database::open_in_memory().unwrap();
        let app_id = seed(&db);
        let dep = db
            .create_deployment(&app_id, Trigger::Manual, None)
            .unwrap();
        db.delete_application(&app_id).unwrap();
        assert!(matches!(
            db.get_deployment(&dep.id),
            Err(LithiumError::NotFound(_))
        ));
    }
}

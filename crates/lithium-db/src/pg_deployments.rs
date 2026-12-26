//! Deployment operations for PostgreSQL.

use lithium_core::model::{Deployment, DeploymentState, Trigger};
use lithium_core::{LithiumError, Result};
use postgres::Row;

use crate::postgres::{pg_err, PostgresDb};
use crate::{dt_to_text, parse_dt};

const DEPLOYMENT_COLUMNS: &str = "id, app_id, commit_sha, previous_deployment_id, state, trigger, \
started_at, finished_at, error, release_dir, image, build_metadata";

fn row_to_deployment(row: &Row) -> Result<Deployment> {
    let state: String = row.get(4);
    let trigger: String = row.get(5);
    let metadata: String = row.get(11);
    Ok(Deployment {
        id: row.get(0),
        app_id: row.get(1),
        commit_sha: row.get(2),
        previous_deployment_id: row.get(3),
        state: DeploymentState::parse(&state).unwrap_or(DeploymentState::Failed),
        trigger: Trigger::parse(&trigger),
        started_at: parse_dt(&row.get::<_, String>(6), "started_at")?,
        finished_at: match row.get::<_, Option<String>>(7) {
            Some(text) => Some(parse_dt(&text, "finished_at")?),
            None => None,
        },
        error: row.get(8),
        release_dir: row.get(9),
        image: row.get(10),
        build_metadata: serde_json::from_str(&metadata).unwrap_or(serde_json::Value::Null),
    })
}

impl PostgresDb {
    /// Insert a new deployment in the `queued` state.
    pub fn create_deployment(
        &self,
        app_id: &str,
        trigger: Trigger,
        previous_deployment_id: Option<&str>,
    ) -> Result<Deployment> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = dt_to_text(crate::now());
        self.with_conn(|client| {
            client
                .execute(
                    "INSERT INTO deployments (id, app_id, state, trigger, started_at, previous_deployment_id, \
                     build_metadata) VALUES ($1, $2, 'queued', $3, $4, $5, '{}')",
                    &[&id, &app_id, &trigger.as_str(), &now, &previous_deployment_id],
                )
                .map_err(pg_err)?;
            Ok(())
        })?;
        self.get_deployment(&id)
    }

    /// Fetch a deployment by id.
    pub fn get_deployment(&self, id: &str) -> Result<Deployment> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    &format!("SELECT {DEPLOYMENT_COLUMNS} FROM deployments WHERE id = $1"),
                    &[&id],
                )
                .map_err(pg_err)?;
            match rows.first() {
                Some(row) => row_to_deployment(row),
                None => Err(LithiumError::NotFound(format!(
                    "deployment '{id}' not found"
                ))),
            }
        })
    }

    /// Update only the state of a deployment.
    pub fn set_deployment_state(&self, id: &str, state: DeploymentState) -> Result<()> {
        self.with_conn(|client| {
            if state.is_terminal() {
                let now = dt_to_text(crate::now());
                client
                    .execute(
                        "UPDATE deployments SET state = $2, finished_at = $3 WHERE id = $1",
                        &[&id, &state.as_str(), &now],
                    )
                    .map_err(pg_err)?;
            } else {
                client
                    .execute(
                        "UPDATE deployments SET state = $2 WHERE id = $1",
                        &[&id, &state.as_str()],
                    )
                    .map_err(pg_err)?;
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
        self.with_conn(|client| {
            client
                .execute(
                    "UPDATE deployments SET commit_sha = COALESCE($2, commit_sha), \
                     release_dir = COALESCE($3, release_dir), image = COALESCE($4, image), \
                     previous_deployment_id = COALESCE($5, previous_deployment_id) WHERE id = $1",
                    &[
                        &id,
                        &commit_sha,
                        &release_dir,
                        &image,
                        &previous_deployment_id,
                    ],
                )
                .map_err(pg_err)?;
            Ok(())
        })
    }

    /// Store structured build metadata.
    pub fn set_deployment_metadata(&self, id: &str, metadata: &serde_json::Value) -> Result<()> {
        let text = serde_json::to_string(metadata)?;
        self.with_conn(|client| {
            client
                .execute(
                    "UPDATE deployments SET build_metadata = $2 WHERE id = $1",
                    &[&id, &text],
                )
                .map_err(pg_err)?;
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
        self.with_conn(|client| {
            let changed = client
                .execute(
                    "UPDATE deployments SET state = $2, finished_at = $3, error = $4 WHERE id = $1",
                    &[&id, &state.as_str(), &now, &error],
                )
                .map_err(pg_err)?;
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
        let limit = i64::from(limit.clamp(1, 200));
        let offset = i64::from(offset);
        self.with_conn(|client| {
            let rows = match app_id {
                Some(app_id) => client
                    .query(
                        &format!(
                            "SELECT {DEPLOYMENT_COLUMNS} FROM deployments WHERE app_id = $1 \
                             ORDER BY started_at DESC, id DESC LIMIT $2 OFFSET $3"
                        ),
                        &[&app_id, &limit, &offset],
                    )
                    .map_err(pg_err)?,
                None => client
                    .query(
                        &format!(
                            "SELECT {DEPLOYMENT_COLUMNS} FROM deployments \
                             ORDER BY started_at DESC, id DESC LIMIT $1 OFFSET $2"
                        ),
                        &[&limit, &offset],
                    )
                    .map_err(pg_err)?,
            };
            rows.iter().map(row_to_deployment).collect()
        })
    }

    /// Count deployments, optionally for one application.
    pub fn count_deployments(&self, app_id: Option<&str>) -> Result<u64> {
        self.with_conn(|client| {
            let row = match app_id {
                Some(app_id) => client
                    .query_one(
                        "SELECT COUNT(*) FROM deployments WHERE app_id = $1",
                        &[&app_id],
                    )
                    .map_err(pg_err)?,
                None => client
                    .query_one("SELECT COUNT(*) FROM deployments", &[])
                    .map_err(pg_err)?,
            };
            Ok(row.get::<_, i64>(0) as u64)
        })
    }

    /// Latest deployment of an application.
    pub fn latest_deployment(&self, app_id: &str) -> Result<Option<Deployment>> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    &format!(
                        "SELECT {DEPLOYMENT_COLUMNS} FROM deployments WHERE app_id = $1 \
                         ORDER BY started_at DESC, id DESC LIMIT 1"
                    ),
                    &[&app_id],
                )
                .map_err(pg_err)?;
            match rows.first() {
                Some(row) => Ok(Some(row_to_deployment(row)?)),
                None => Ok(None),
            }
        })
    }

    /// Latest successful deployment of an application, optionally excluding one.
    pub fn latest_successful_deployment(
        &self,
        app_id: &str,
        exclude: Option<&str>,
    ) -> Result<Option<Deployment>> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    &format!(
                        "SELECT {DEPLOYMENT_COLUMNS} FROM deployments \
                         WHERE app_id = $1 AND state = 'successful' AND ($2::text IS NULL OR id != $2) \
                         ORDER BY finished_at DESC, started_at DESC LIMIT 1"
                    ),
                    &[&app_id, &exclude],
                )
                .map_err(pg_err)?;
            match rows.first() {
                Some(row) => Ok(Some(row_to_deployment(row)?)),
                None => Ok(None),
            }
        })
    }

    /// Active (non-terminal) deployments, used for conflict checks and recovery.
    pub fn active_deployments(&self) -> Result<Vec<Deployment>> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    &format!(
                        "SELECT {DEPLOYMENT_COLUMNS} FROM deployments \
                         WHERE state NOT IN ('successful', 'failed', 'cancelled') ORDER BY started_at"
                    ),
                    &[],
                )
                .map_err(pg_err)?;
            rows.iter().map(row_to_deployment).collect()
        })
    }

    /// Active deployment for a specific application.
    pub fn active_deployment_for(&self, app_id: &str) -> Result<Option<Deployment>> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    &format!(
                        "SELECT {DEPLOYMENT_COLUMNS} FROM deployments \
                         WHERE app_id = $1 AND state NOT IN ('successful', 'failed', 'cancelled') \
                         ORDER BY started_at DESC LIMIT 1"
                    ),
                    &[&app_id],
                )
                .map_err(pg_err)?;
            match rows.first() {
                Some(row) => Ok(Some(row_to_deployment(row)?)),
                None => Ok(None),
            }
        })
    }

    /// Mark every active deployment as failed. Used after a daemon restart.
    pub fn fail_interrupted_deployments(&self, reason: &str) -> Result<Vec<Deployment>> {
        let active = self.active_deployments()?;
        if active.is_empty() {
            return Ok(active);
        }
        let now = dt_to_text(crate::now());
        self.with_conn(|client| {
            let mut tx = client.transaction().map_err(pg_err)?;
            for dep in &active {
                tx.execute(
                    "UPDATE deployments SET state = 'failed', finished_at = $2, error = COALESCE(error, $3) \
                     WHERE id = $1",
                    &[&dep.id, &now, &reason],
                )
                .map_err(pg_err)?;
            }
            tx.commit().map_err(pg_err)?;
            Ok(())
        })?;
        Ok(active)
    }

    /// Prune deployment records older than `keep` newest entries for an app.
    pub fn prune_deployments(&self, app_id: &str, keep: u32) -> Result<Vec<String>> {
        let keep = i64::from(keep);
        self.with_conn(|client| {
            let mut tx = client.transaction().map_err(pg_err)?;
            let rows = tx
                .query(
                    "SELECT id FROM deployments WHERE app_id = $1 \
                     AND state IN ('successful','failed','cancelled') \
                     ORDER BY started_at DESC OFFSET $2",
                    &[&app_id, &keep],
                )
                .map_err(pg_err)?;
            let ids: Vec<String> = rows.iter().map(|row| row.get(0)).collect();
            for id in &ids {
                tx.execute("DELETE FROM deployments WHERE id = $1", &[&id])
                    .map_err(pg_err)?;
            }
            tx.commit().map_err(pg_err)?;
            Ok(ids)
        })
    }
}

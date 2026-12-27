//! Settings, environment, domain, volume, webhook and audit operations for
//! PostgreSQL.

use chrono::{DateTime, Utc};
use lithium_core::model::{Domain, EnvScope, EnvVar, Volume};
use lithium_core::{LithiumError, Result};
use postgres::Row;
use rand::RngCore;

use crate::misc::AuditEntry;
use crate::postgres::{pg_conflict, pg_err, PostgresDb};
use crate::{dt_to_text, parse_dt};

fn row_to_env(row: &Row) -> EnvVar {
    let scope: String = row.get(5);
    EnvVar {
        id: row.get(0),
        app_id: row.get(1),
        key: row.get(2),
        value: row.get(3),
        is_secret: row.get(4),
        scope: EnvScope::parse(&scope).unwrap_or_default(),
    }
}

fn row_to_domain(row: &Row) -> Result<Domain> {
    let port: i32 = row.get(3);
    Ok(Domain {
        id: row.get(0),
        app_id: row.get(1),
        hostname: row.get(2),
        port: port.clamp(1, 65535) as u16,
        https: row.get(4),
        created_at: parse_dt(&row.get::<_, String>(5), "created_at")?,
    })
}

fn row_to_volume(row: &Row) -> Result<Volume> {
    Ok(Volume {
        id: row.get(0),
        app_id: row.get(1),
        name: row.get(2),
        mount_path: row.get(3),
        created_at: parse_dt(&row.get::<_, String>(4), "created_at")?,
    })
}

fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

impl PostgresDb {
    // ----- settings ---------------------------------------------------------

    pub fn get_setting(&self, key: &str) -> Result<Option<String>> {
        self.with_conn(|client| {
            let rows = client
                .query("SELECT value FROM settings WHERE key = $1", &[&key])
                .map_err(pg_err)?;
            Ok(rows.first().map(|row| row.get(0)))
        })
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.with_conn(|client| {
            client
                .execute(
                    "INSERT INTO settings (key, value) VALUES ($1, $2) \
                     ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
                    &[&key, &value],
                )
                .map_err(pg_err)?;
            Ok(())
        })
    }

    // ----- environment variables -------------------------------------------

    pub fn list_env_vars(&self, app_id: &str) -> Result<Vec<EnvVar>> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    "SELECT id, app_id, key, value, is_secret, scope FROM env_vars \
                     WHERE app_id = $1 ORDER BY lower(key)",
                    &[&app_id],
                )
                .map_err(pg_err)?;
            Ok(rows.iter().map(row_to_env).collect())
        })
    }

    pub fn get_env_var(&self, app_id: &str, key: &str) -> Result<Option<EnvVar>> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    "SELECT id, app_id, key, value, is_secret, scope FROM env_vars \
                     WHERE app_id = $1 AND key = $2",
                    &[&app_id, &key],
                )
                .map_err(pg_err)?;
            Ok(rows.first().map(row_to_env))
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
        let candidate = uuid::Uuid::new_v4().to_string();
        let stored_id: String = self.with_conn(|client| {
            let row = client
                .query_one(
                    "INSERT INTO env_vars (id, app_id, key, value, is_secret, scope) \
                     VALUES ($1, $2, $3, $4, $5, $6) \
                     ON CONFLICT (app_id, key) DO UPDATE SET value = EXCLUDED.value, \
                     is_secret = EXCLUDED.is_secret, scope = EXCLUDED.scope \
                     RETURNING id",
                    &[
                        &candidate,
                        &app_id,
                        &key,
                        &value,
                        &is_secret,
                        &scope.as_str(),
                    ],
                )
                .map_err(pg_err)?;
            Ok(row.get(0))
        })?;
        Ok(EnvVar {
            id: stored_id,
            app_id: app_id.to_string(),
            key: key.to_string(),
            value: value.to_string(),
            is_secret,
            scope,
        })
    }

    pub fn delete_env_var(&self, app_id: &str, key: &str) -> Result<()> {
        self.with_conn(|client| {
            let changed = client
                .execute(
                    "DELETE FROM env_vars WHERE app_id = $1 AND key = $2",
                    &[&app_id, &key],
                )
                .map_err(pg_err)?;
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
        self.with_conn(|client| {
            let rows = match app_id {
                Some(app_id) => client
                    .query(
                        "SELECT id, app_id, hostname, port, https, created_at FROM domains \
                         WHERE app_id = $1 ORDER BY hostname",
                        &[&app_id],
                    )
                    .map_err(pg_err)?,
                None => client
                    .query(
                        "SELECT id, app_id, hostname, port, https, created_at FROM domains \
                         ORDER BY hostname",
                        &[],
                    )
                    .map_err(pg_err)?,
            };
            rows.iter().map(row_to_domain).collect()
        })
    }

    pub fn get_domain(&self, id: &str) -> Result<Domain> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    "SELECT id, app_id, hostname, port, https, created_at FROM domains WHERE id = $1",
                    &[&id],
                )
                .map_err(pg_err)?;
            match rows.first() {
                Some(row) => row_to_domain(row),
                None => Err(LithiumError::NotFound(format!("domain '{id}' not found"))),
            }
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
        self.with_conn(|client| {
            client
                .execute(
                    "INSERT INTO domains (id, app_id, hostname, port, https, created_at) \
                     VALUES ($1, $2, $3, $4, $5, $6)",
                    &[
                        &id,
                        &app_id,
                        &hostname,
                        &i32::from(port),
                        &https,
                        &dt_to_text(now),
                    ],
                )
                .map_err(|e| {
                    pg_conflict(
                        e,
                        &["domains_hostname_key"],
                        &format!("domain '{hostname}' is already in use"),
                    )
                })?;
            Ok(())
        })?;
        self.get_domain(&id)
    }

    pub fn delete_domain(&self, id: &str) -> Result<Domain> {
        let domain = self.get_domain(id)?;
        self.with_conn(|client| {
            client
                .execute("DELETE FROM domains WHERE id = $1", &[&id])
                .map_err(pg_err)?;
            Ok(())
        })?;
        Ok(domain)
    }

    // ----- volumes ----------------------------------------------------------

    pub fn list_volumes(&self, app_id: &str) -> Result<Vec<Volume>> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    "SELECT id, app_id, name, mount_path, created_at FROM volumes \
                     WHERE app_id = $1 ORDER BY name",
                    &[&app_id],
                )
                .map_err(pg_err)?;
            rows.iter().map(row_to_volume).collect()
        })
    }

    pub fn create_volume(&self, app_id: &str, name: &str, mount_path: &str) -> Result<Volume> {
        let id = uuid::Uuid::new_v4().to_string();
        let now = crate::now();
        self.with_conn(|client| {
            client
                .execute(
                    "INSERT INTO volumes (id, app_id, name, mount_path, created_at) \
                     VALUES ($1, $2, $3, $4, $5)",
                    &[&id, &app_id, &name, &mount_path, &dt_to_text(now)],
                )
                .map_err(|e| {
                    pg_conflict(
                        e,
                        &["volumes_app_id_name_key"],
                        &format!("volume '{name}' already exists"),
                    )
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
        self.with_conn(|client| {
            let rows = client
                .query(
                    "SELECT id, app_id, name, mount_path, created_at FROM volumes \
                     WHERE id = $1 AND app_id = $2",
                    &[&volume_id, &app_id],
                )
                .map_err(pg_err)?;
            let volume = match rows.first() {
                Some(row) => row_to_volume(row)?,
                None => return Err(LithiumError::NotFound("volume not found".into())),
            };
            client
                .execute("DELETE FROM volumes WHERE id = $1", &[&volume_id])
                .map_err(pg_err)?;
            Ok(volume)
        })
    }

    // ----- webhooks ---------------------------------------------------------

    /// Return the webhook secret of an application, generating one if needed.
    pub fn ensure_webhook_secret(&self, app_id: &str) -> Result<String> {
        let secret = random_hex(32);
        self.with_conn(|client| {
            client
                .execute(
                    "INSERT INTO webhooks (app_id, secret) VALUES ($1, $2) \
                     ON CONFLICT (app_id) DO NOTHING",
                    &[&app_id, &secret],
                )
                .map_err(pg_err)?;
            let row = client
                .query_one("SELECT secret FROM webhooks WHERE app_id = $1", &[&app_id])
                .map_err(pg_err)?;
            Ok(row.get::<_, String>(0))
        })
    }

    pub fn get_webhook_secret(&self, app_id: &str) -> Result<Option<String>> {
        self.with_conn(|client| {
            let rows = client
                .query("SELECT secret FROM webhooks WHERE app_id = $1", &[&app_id])
                .map_err(pg_err)?;
            Ok(rows.first().map(|row| row.get(0)))
        })
    }

    pub fn rotate_webhook_secret(&self, app_id: &str) -> Result<String> {
        let secret = random_hex(32);
        self.with_conn(|client| {
            client
                .execute(
                    "INSERT INTO webhooks (app_id, secret) VALUES ($1, $2) \
                     ON CONFLICT (app_id) DO UPDATE SET secret = EXCLUDED.secret",
                    &[&app_id, &secret],
                )
                .map_err(pg_err)?;
            Ok(())
        })?;
        Ok(secret)
    }

    /// Record a webhook delivery id. Returns `false` for a replayed delivery.
    pub fn record_webhook_delivery(&self, app_id: &str, delivery_id: &str) -> Result<bool> {
        self.with_conn(|client| {
            let inserted = client
                .execute(
                    "INSERT INTO webhook_deliveries (app_id, delivery_id, received_at) \
                     VALUES ($1, $2, $3) ON CONFLICT (app_id, delivery_id) DO NOTHING",
                    &[&app_id, &delivery_id, &dt_to_text(crate::now())],
                )
                .map_err(pg_err)?;
            Ok(inserted > 0)
        })
    }

    /// Remove one delivery claim, used when queueing the deployment fails so a
    /// provider redelivery is not discarded as a duplicate.
    pub fn remove_webhook_delivery(&self, app_id: &str, delivery_id: &str) -> Result<()> {
        self.with_conn(|client| {
            client
                .execute(
                    "DELETE FROM webhook_deliveries WHERE app_id = $1 AND delivery_id = $2",
                    &[&app_id, &delivery_id],
                )
                .map_err(pg_err)?;
            Ok(())
        })
    }

    /// Delete webhook delivery records older than the given time.
    pub fn prune_webhook_deliveries(&self, older_than: DateTime<Utc>) -> Result<usize> {
        let cutoff = dt_to_text(older_than);
        self.with_conn(|client| {
            let count = client
                .execute(
                    "DELETE FROM webhook_deliveries WHERE received_at < $1",
                    &[&cutoff],
                )
                .map_err(pg_err)?;
            Ok(count as usize)
        })
    }

    // ----- audit ------------------------------------------------------------

    pub fn add_audit(&self, actor: &str, action: &str, detail: &str) -> Result<()> {
        self.with_conn(|client| {
            client
                .execute(
                    "INSERT INTO audit_log (at, actor, action, detail) VALUES ($1, $2, $3, $4)",
                    &[&dt_to_text(crate::now()), &actor, &action, &detail],
                )
                .map_err(pg_err)?;
            Ok(())
        })
    }

    pub fn list_audit(&self, limit: u32) -> Result<Vec<AuditEntry>> {
        let limit = i64::from(limit.clamp(1, 500));
        self.with_conn(|client| {
            let rows = client
                .query(
                    "SELECT id, at, actor, action, detail FROM audit_log ORDER BY id DESC LIMIT $1",
                    &[&limit],
                )
                .map_err(pg_err)?;
            rows.iter()
                .map(|row| {
                    Ok(AuditEntry {
                        id: row.get(0),
                        at: parse_dt(&row.get::<_, String>(1), "at")?,
                        actor: row.get(2),
                        action: row.get(3),
                        detail: row.get(4),
                    })
                })
                .collect()
        })
    }
}

//! Authentication and session operations for PostgreSQL.

use chrono::{DateTime, Utc};
use lithium_core::model::User;
use lithium_core::{LithiumError, Result};

use crate::auth::{SessionRecord, UserRecord};
use crate::postgres::{pg_err, PostgresDb};
use crate::{dt_to_text, parse_dt};

impl PostgresDb {
    /// True when an administrator account exists.
    pub fn has_any_user(&self) -> Result<bool> {
        self.with_conn(|client| {
            let row = client
                .query_one("SELECT EXISTS(SELECT 1 FROM users)", &[])
                .map_err(pg_err)?;
            Ok(row.get::<_, bool>(0))
        })
    }

    /// Create the first administrator. Fails if any user already exists.
    pub fn create_initial_admin(&self, username: &str, password_hash: &str) -> Result<User> {
        let now = crate::now();
        let now_text = dt_to_text(now);
        let id = uuid::Uuid::new_v4().to_string();
        self.with_conn(|client| {
            let mut tx = client.transaction().map_err(pg_err)?;
            // Serialize concurrent first-admin creation.
            tx.execute("SELECT pg_advisory_xact_lock($1)", &[&0x6c69_7573_6572_i64])
                .map_err(pg_err)?;
            let row = tx
                .query_one("SELECT COUNT(*) FROM users", &[])
                .map_err(pg_err)?;
            let count: i64 = row.get(0);
            if count > 0 {
                return Err(LithiumError::Conflict(
                    "initial setup is already complete".into(),
                ));
            }
            tx.execute(
                "INSERT INTO users (id, username, password_hash, created_at, password_changed_at) \
                 VALUES ($1, $2, $3, $4, $4)",
                &[&id, &username, &password_hash, &now_text],
            )
            .map_err(pg_err)?;
            tx.commit().map_err(pg_err)?;
            Ok(())
        })?;
        Ok(User {
            id,
            username: username.to_string(),
            created_at: now,
            password_changed_at: now,
        })
    }

    /// Fetch a user and password hash by username.
    pub fn find_user_with_hash(&self, username: &str) -> Result<Option<UserRecord>> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    "SELECT id, username, password_hash, created_at, password_changed_at \
                     FROM users WHERE username = $1",
                    &[&username],
                )
                .map_err(pg_err)?;
            match rows.first() {
                Some(row) => Ok(Some(UserRecord {
                    user: User {
                        id: row.get(0),
                        username: row.get(1),
                        created_at: parse_dt(&row.get::<_, String>(3), "created_at")?,
                        password_changed_at: parse_dt(
                            &row.get::<_, String>(4),
                            "password_changed_at",
                        )?,
                    },
                    password_hash: row.get(2),
                })),
                None => Ok(None),
            }
        })
    }

    /// Fetch a user by id.
    pub fn get_user(&self, id: &str) -> Result<Option<User>> {
        self.with_conn(|client| {
            let rows = client
                .query(
                    "SELECT id, username, created_at, password_changed_at FROM users WHERE id = $1",
                    &[&id],
                )
                .map_err(pg_err)?;
            match rows.first() {
                Some(row) => Ok(Some(User {
                    id: row.get(0),
                    username: row.get(1),
                    created_at: parse_dt(&row.get::<_, String>(2), "created_at")?,
                    password_changed_at: parse_dt(&row.get::<_, String>(3), "password_changed_at")?,
                })),
                None => Ok(None),
            }
        })
    }

    /// Update a user's password hash and invalidate all of their sessions.
    pub fn update_password(&self, user_id: &str, password_hash: &str) -> Result<()> {
        let now = dt_to_text(crate::now());
        self.with_conn(|client| {
            let mut tx = client.transaction().map_err(pg_err)?;
            let changed = tx
                .execute(
                    "UPDATE users SET password_hash = $2, password_changed_at = $3 WHERE id = $1",
                    &[&user_id, &password_hash, &now],
                )
                .map_err(pg_err)?;
            if changed == 0 {
                return Err(LithiumError::NotFound("user not found".into()));
            }
            tx.execute("DELETE FROM sessions WHERE user_id = $1", &[&user_id])
                .map_err(pg_err)?;
            tx.commit().map_err(pg_err)?;
            Ok(())
        })
    }

    /// Store a new session. The raw token is never persisted, only its hash.
    pub fn create_session(
        &self,
        user_id: &str,
        token_hash: &str,
        csrf_token: &str,
        expires_at: DateTime<Utc>,
    ) -> Result<()> {
        let now = dt_to_text(crate::now());
        let expires = dt_to_text(expires_at);
        self.with_conn(|client| {
            client
                .execute(
                    "INSERT INTO sessions (token_hash, user_id, csrf_token, created_at, expires_at) \
                     VALUES ($1, $2, $3, $4, $5)",
                    &[&token_hash, &user_id, &csrf_token, &now, &expires],
                )
                .map_err(pg_err)?;
            Ok(())
        })
    }

    /// Look up a valid, unexpired session and its user.
    pub fn find_session(&self, token_hash: &str) -> Result<Option<(SessionRecord, User)>> {
        let now = dt_to_text(crate::now());
        self.with_conn(|client| {
            let rows = client
                .query(
                    "SELECT s.token_hash, s.user_id, s.csrf_token, s.expires_at, \
                            u.id, u.username, u.created_at, u.password_changed_at \
                     FROM sessions s JOIN users u ON u.id = s.user_id \
                     WHERE s.token_hash = $1 AND s.expires_at > $2",
                    &[&token_hash, &now],
                )
                .map_err(pg_err)?;
            match rows.first() {
                Some(row) => {
                    let session = SessionRecord {
                        token_hash: row.get(0),
                        user_id: row.get(1),
                        csrf_token: row.get(2),
                        expires_at: parse_dt(&row.get::<_, String>(3), "expires_at")?,
                    };
                    let user = User {
                        id: row.get(4),
                        username: row.get(5),
                        created_at: parse_dt(&row.get::<_, String>(6), "created_at")?,
                        password_changed_at: parse_dt(
                            &row.get::<_, String>(7),
                            "password_changed_at",
                        )?,
                    };
                    Ok(Some((session, user)))
                }
                None => Ok(None),
            }
        })
    }

    /// Delete one session (logout).
    pub fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.with_conn(|client| {
            client
                .execute("DELETE FROM sessions WHERE token_hash = $1", &[&token_hash])
                .map_err(pg_err)?;
            Ok(())
        })
    }

    /// Remove expired sessions. Returns the number of deleted rows.
    pub fn delete_expired_sessions(&self) -> Result<usize> {
        let now = dt_to_text(crate::now());
        self.with_conn(|client| {
            let count = client
                .execute("DELETE FROM sessions WHERE expires_at <= $1", &[&now])
                .map_err(pg_err)?;
            Ok(count as usize)
        })
    }

    /// Number of sessions for a user.
    pub fn count_sessions(&self, user_id: &str) -> Result<u64> {
        self.with_conn(|client| {
            let row = client
                .query_one(
                    "SELECT COUNT(*) FROM sessions WHERE user_id = $1",
                    &[&user_id],
                )
                .map_err(pg_err)?;
            Ok(row.get::<_, i64>(0) as u64)
        })
    }
}

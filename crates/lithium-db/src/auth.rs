use chrono::{DateTime, Utc};
use lithium_core::model::User;
use lithium_core::{LithiumError, Result};
use rusqlite::{params, OptionalExtension, Row};

use crate::{dt_to_text, parse_dt, SqliteDb};

/// Stored user including the password hash. Never exposed through the API.
#[derive(Debug, Clone)]
pub struct UserRecord {
    pub user: User,
    pub password_hash: String,
}

/// Stored session record.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub token_hash: String,
    pub user_id: String,
    pub csrf_token: String,
    pub expires_at: DateTime<Utc>,
}

fn row_to_user(row: &Row<'_>) -> rusqlite::Result<User> {
    Ok(User {
        id: row.get(0)?,
        username: row.get(1)?,
        created_at: parse_dt(&row.get::<_, String>(3)?, "created_at")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
        password_changed_at: parse_dt(&row.get::<_, String>(4)?, "password_changed_at")
            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
    })
}

impl SqliteDb {
    /// True when an administrator account exists.
    pub fn has_any_user(&self) -> Result<bool> {
        self.with_read(|conn| {
            let count: i64 = conn.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?;
            Ok(count > 0)
        })
    }

    /// Create the first administrator. Fails if any user already exists, which
    /// prevents a second unauthenticated setup request from taking over.
    pub fn create_initial_admin(&self, username: &str, password_hash: &str) -> Result<User> {
        let now = dt_to_text(crate::now());
        let id = uuid::Uuid::new_v4().to_string();
        self.with_write(|conn| {
            let tx = conn.transaction()?;
            let count: i64 = tx.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0))?;
            if count > 0 {
                return Err(LithiumError::Conflict(
                    "initial setup is already complete".into(),
                ));
            }
            tx.execute(
                "INSERT INTO users (id, username, password_hash, created_at, password_changed_at) \
                 VALUES (?1, ?2, ?3, ?4, ?4)",
                params![id, username, password_hash, now],
            )?;
            tx.commit()?;
            Ok(())
        })?;
        Ok(User {
            id,
            username: username.to_string(),
            created_at: crate::now(),
            password_changed_at: crate::now(),
        })
    }

    /// Fetch a user and password hash by username.
    pub fn find_user_with_hash(&self, username: &str) -> Result<Option<UserRecord>> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, username, password_hash, created_at, password_changed_at \
                 FROM users WHERE username = ?1",
            )?;
            let row = stmt
                .query_row(params![username], |row| {
                    Ok((row_to_user(row)?, row.get::<_, String>(2)?))
                })
                .optional()?;
            Ok(row.map(|(user, password_hash)| UserRecord {
                user,
                password_hash,
            }))
        })
    }

    /// Fetch a user by id.
    pub fn get_user(&self, id: &str) -> Result<Option<User>> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, username, password_hash, created_at, password_changed_at \
                 FROM users WHERE id = ?1",
            )?;
            Ok(stmt.query_row(params![id], row_to_user).optional()?)
        })
    }

    /// Update a user's password hash and invalidate all of their sessions.
    pub fn update_password(&self, user_id: &str, password_hash: &str) -> Result<()> {
        let now = dt_to_text(crate::now());
        self.with_write(|conn| {
            let tx = conn.transaction()?;
            let changed = tx.execute(
                "UPDATE users SET password_hash = ?2, password_changed_at = ?3 WHERE id = ?1",
                params![user_id, password_hash, now],
            )?;
            if changed == 0 {
                return Err(LithiumError::NotFound("user not found".into()));
            }
            tx.execute("DELETE FROM sessions WHERE user_id = ?1", params![user_id])?;
            tx.commit()?;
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
        self.with_write(|conn| {
            conn.execute(
                "INSERT INTO sessions (token_hash, user_id, csrf_token, created_at, expires_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![token_hash, user_id, csrf_token, now, expires],
            )?;
            Ok(())
        })
    }

    /// Look up a valid, unexpired session and its user.
    pub fn find_session(&self, token_hash: &str) -> Result<Option<(SessionRecord, User)>> {
        let now = dt_to_text(crate::now());
        self.with_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT s.token_hash, s.user_id, s.csrf_token, s.expires_at, \
                        u.id, u.username, u.password_hash, u.created_at, u.password_changed_at \
                 FROM sessions s JOIN users u ON u.id = s.user_id \
                 WHERE s.token_hash = ?1 AND s.expires_at > ?2",
            )?;
            let row = stmt
                .query_row(params![token_hash, now], |row| {
                    let expires_at = parse_dt(&row.get::<_, String>(3)?, "expires_at")
                        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                    let session = SessionRecord {
                        token_hash: row.get(0)?,
                        user_id: row.get(1)?,
                        csrf_token: row.get(2)?,
                        expires_at,
                    };
                    let user = User {
                        id: row.get(4)?,
                        username: row.get(5)?,
                        created_at: parse_dt(&row.get::<_, String>(7)?, "created_at")
                            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
                        password_changed_at: parse_dt(
                            &row.get::<_, String>(8)?,
                            "password_changed_at",
                        )
                        .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?,
                    };
                    Ok((session, user))
                })
                .optional()?;
            Ok(row)
        })
    }

    /// Delete one session (logout).
    pub fn delete_session(&self, token_hash: &str) -> Result<()> {
        self.with_write(|conn| {
            conn.execute(
                "DELETE FROM sessions WHERE token_hash = ?1",
                params![token_hash],
            )?;
            Ok(())
        })
    }

    /// Remove expired sessions. Returns the number of deleted rows.
    pub fn delete_expired_sessions(&self) -> Result<usize> {
        let now = dt_to_text(crate::now());
        self.with_write(|conn| {
            let count =
                conn.execute("DELETE FROM sessions WHERE expires_at <= ?1", params![now])?;
            Ok(count)
        })
    }

    /// Number of sessions for a user.
    pub fn count_sessions(&self, user_id: &str) -> Result<u64> {
        self.with_read(|conn| {
            let count: i64 = conn.query_row(
                "SELECT COUNT(*) FROM sessions WHERE user_id = ?1",
                params![user_id],
                |r| r.get(0),
            )?;
            Ok(count as u64)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;

    #[test]
    fn initial_admin_is_created_once() {
        let db = Database::open_in_memory().unwrap();
        assert!(!db.has_any_user().unwrap());
        let user = db.create_initial_admin("admin", "hash").unwrap();
        assert_eq!(user.username, "admin");
        assert!(db.has_any_user().unwrap());
        assert!(matches!(
            db.create_initial_admin("other", "hash"),
            Err(LithiumError::Conflict(_))
        ));
        let record = db.find_user_with_hash("admin").unwrap().unwrap();
        assert_eq!(record.password_hash, "hash");
    }

    #[test]
    fn sessions_respect_expiry_and_password_change() {
        let db = Database::open_in_memory().unwrap();
        let user = db.create_initial_admin("admin", "hash").unwrap();
        let future = Utc::now() + chrono::Duration::hours(1);
        db.create_session(&user.id, "tokenhash", "csrf", future)
            .unwrap();
        let (session, found) = db.find_session("tokenhash").unwrap().unwrap();
        assert_eq!(session.csrf_token, "csrf");
        assert_eq!(found.id, user.id);

        let past = Utc::now() - chrono::Duration::seconds(1);
        db.create_session(&user.id, "expired", "csrf", past)
            .unwrap();
        assert!(db.find_session("expired").unwrap().is_none());
        db.delete_expired_sessions().unwrap();
        assert!(db.find_session("expired").unwrap().is_none());

        db.update_password(&user.id, "newhash").unwrap();
        assert!(db.find_session("tokenhash").unwrap().is_none());
        assert_eq!(db.count_sessions(&user.id).unwrap(), 0);
    }
}

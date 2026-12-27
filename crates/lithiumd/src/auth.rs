//! Authentication, sessions and CSRF helpers.

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use axum::http::HeaderMap;
use base64::Engine;
use chrono::{Duration, Utc};
use lithium_core::model::User;
use lithium_core::paths::LithiumPaths;
use lithium_core::{LithiumError, Result};
use lithium_db::{Database, SessionRecord};
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::state::AppState;

pub const SESSION_COOKIE: &str = "lithium_session";

/// Hash a password with Argon2id.
pub fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|e| LithiumError::Internal(format!("password hashing failed: {e}")))
}

/// Verify a password against a stored Argon2id hash.
pub fn verify_password(password: &str, hash: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Perform a dummy Argon2 verification for unknown usernames so response
/// timing does not reveal whether an account exists.
pub fn dummy_password_verify(password: &str) {
    use std::sync::OnceLock;
    static DUMMY_HASH: OnceLock<String> = OnceLock::new();
    let hash = DUMMY_HASH.get_or_init(|| {
        hash_password("lithium-timing-equalizer-not-a-real-account").unwrap_or_else(|_| {
            "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQ$ZmFrZWhhc2hmb3J0aW1pbmc".into()
        })
    });
    let _ = verify_password(password, hash);
}

/// Validate password strength: 12-128 characters.
pub fn validate_password(password: &str) -> Result<()> {
    let len = password.chars().count();
    if len < 12 {
        return Err(LithiumError::Invalid(
            "password must contain at least 12 characters".into(),
        ));
    }
    if len > 128 {
        return Err(LithiumError::Invalid(
            "password must contain at most 128 characters".into(),
        ));
    }
    Ok(())
}

/// Validate an administrator username.
pub fn validate_username(username: &str) -> Result<()> {
    let valid = (3..=32).contains(&username.len())
        && username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
        && username
            .chars()
            .next()
            .map(|c| c.is_ascii_alphanumeric())
            .unwrap_or(false);
    if valid {
        Ok(())
    } else {
        Err(LithiumError::Invalid(
            "username must be 3-32 characters: letters, digits, '.', '_' or '-', starting with a letter or digit"
                .into(),
        ))
    }
}

pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(buf)
}

pub fn random_hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Constant-time byte comparison.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Create a session and return the raw cookie value and CSRF token.
pub fn create_session(
    db: &Database,
    config: &lithium_core::config::DaemonConfig,
    user_id: &str,
) -> Result<(String, String)> {
    let token = random_token(32);
    let token_hash = sha256_hex(token.as_bytes());
    let csrf = random_hex(32);
    let expires = Utc::now() + Duration::hours(config.session_hours as i64);
    db.create_session(user_id, &token_hash, &csrf, expires)?;
    Ok((token, csrf))
}

/// Build the `Set-Cookie` header value for a session.
pub fn session_cookie(config: &lithium_core::config::DaemonConfig, token: &str) -> String {
    let max_age = config.session_hours * 3600;
    let mut cookie =
        format!("{SESSION_COOKIE}={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}");
    if config.cookie_secure {
        cookie.push_str("; Secure");
    }
    cookie
}

pub fn clear_cookie(config: &lithium_core::config::DaemonConfig) -> String {
    let mut cookie = format!("{SESSION_COOKIE}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0");
    if config.cookie_secure {
        cookie.push_str("; Secure");
    }
    cookie
}

pub fn extract_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let header = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;
    for part in header.split(';') {
        let part = part.trim();
        if let Some((key, value)) = part.split_once('=') {
            if key.trim() == name {
                return Some(value.trim().to_string());
            }
        }
    }
    None
}

pub fn extract_bearer(headers: &HeaderMap) -> Option<String> {
    let value = headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?;
    value.strip_prefix("Bearer ").map(str::to_string)
}

/// Resolved caller identity.
#[derive(Debug, Clone)]
pub struct AuthContext {
    pub actor: String,
    pub user: Option<User>,
    /// CSRF token for cookie-based sessions. `None` for CLI bearer requests.
    pub csrf: Option<String>,
    pub session_token_hash: Option<String>,
}

/// Authenticate an API request using either a CLI bearer token or a session cookie.
pub fn authenticate(state: &AppState, headers: &HeaderMap) -> Result<AuthContext> {
    if let Some(token) = extract_bearer(headers) {
        if constant_time_eq(token.as_bytes(), state.cli_token.as_bytes()) {
            return Ok(AuthContext {
                actor: "cli".into(),
                user: None,
                csrf: None,
                session_token_hash: None,
            });
        }
        return Err(LithiumError::Unauthorized);
    }
    let Some(token) = extract_cookie(headers, SESSION_COOKIE) else {
        return Err(LithiumError::Unauthorized);
    };
    let token_hash = sha256_hex(token.as_bytes());
    let Some((session, user)) = state.db.find_session(&token_hash)? else {
        return Err(LithiumError::Unauthorized);
    };
    Ok(AuthContext {
        actor: user.username.clone(),
        user: Some(user),
        csrf: Some(session.csrf_token),
        session_token_hash: Some(token_hash),
    })
}

/// Verify the CSRF token for cookie-authenticated requests.
pub fn verify_csrf(ctx: &AuthContext, provided: Option<&str>) -> Result<()> {
    match &ctx.csrf {
        None => Ok(()),
        Some(expected) => match provided {
            Some(token) if constant_time_eq(token.as_bytes(), expected.as_bytes()) => Ok(()),
            _ => Err(LithiumError::Forbidden("invalid CSRF token".into())),
        },
    }
}

/// Read the CSRF header used by API clients with cookie sessions.
pub fn csrf_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// Load or create the local CLI authentication token in the runtime directory.
pub fn load_or_create_cli_token(paths: &LithiumPaths) -> Result<String> {
    let path = paths.run_dir.join("cli.token");
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let trimmed = existing.trim().to_string();
        if trimmed.len() >= 32 {
            return Ok(trimmed);
        }
    }
    std::fs::create_dir_all(&paths.run_dir)?;
    let token = random_hex(32);
    let temp = paths
        .run_dir
        .join(format!("cli.token.tmp-{}", std::process::id()));
    std::fs::write(&temp, format!("{token}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&temp, &path)?;
    Ok(token)
}

/// Look up a session by raw token without requiring it to be valid.
pub fn find_session(db: &Database, token: &str) -> Option<(SessionRecord, User)> {
    db.find_session(&sha256_hex(token.as_bytes()))
        .ok()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_hash_roundtrip() {
        let hash = hash_password("correct horse battery staple").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(verify_password("correct horse battery staple", &hash));
        assert!(!verify_password("wrong password", &hash));
        assert!(!verify_password("anything", "not-a-hash"));
    }

    #[test]
    fn password_policy() {
        assert!(validate_password("short").is_err());
        assert!(validate_password("a-long-enough-password").is_ok());
        assert!(validate_password(&"a".repeat(129)).is_err());
    }

    #[test]
    fn username_validation() {
        assert!(validate_username("admin").is_ok());
        assert!(validate_username("ops.user").is_ok());
        assert!(validate_username("ab").is_err());
        assert!(validate_username("-bad").is_err());
        assert!(validate_username("bad name").is_err());
    }

    #[test]
    fn constant_time_compare() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
    }
}

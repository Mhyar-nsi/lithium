use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lithium_build::DeploymentEngine;
use lithium_core::config::DaemonConfig;
use lithium_core::paths::LithiumPaths;
use lithium_db::Database;
use lithium_privd::SharedOps;

/// Login rate limiter: at most five failures per key in a rolling window.
pub struct LoginLimiter {
    failures: Mutex<HashMap<String, Vec<Instant>>>,
    max_failures: usize,
    window: Duration,
}

impl LoginLimiter {
    pub fn new() -> Self {
        Self {
            failures: Mutex::new(HashMap::new()),
            max_failures: 5,
            window: Duration::from_secs(15 * 60),
        }
    }

    /// Returns `Err(seconds)` when the key is currently blocked.
    pub fn check(&self, key: &str) -> Result<(), u64> {
        let now = Instant::now();
        let Ok(mut map) = self.failures.lock() else {
            return Ok(());
        };
        if let Some(entry) = map.get_mut(key) {
            entry.retain(|t| now.duration_since(*t) < self.window);
            if entry.len() >= self.max_failures {
                let retry = entry
                    .iter()
                    .map(|t| self.window.saturating_sub(now.duration_since(*t)))
                    .max()
                    .unwrap_or(Duration::from_secs(60));
                return Err(retry.as_secs().max(1));
            }
        }
        Ok(())
    }

    pub fn record_failure(&self, key: &str) {
        let Ok(mut map) = self.failures.lock() else {
            return;
        };
        let now = Instant::now();
        // Bound memory use against login floods with many distinct usernames:
        // prune expired keys first, then ignore new keys beyond the cap.
        if !map.contains_key(key) && map.len() >= 2048 {
            map.retain(|_, v| v.iter().any(|t| now.duration_since(*t) < self.window));
            if map.len() >= 2048 {
                return;
            }
        }
        let entry = map.entry(key.to_string()).or_default();
        entry.retain(|t| now.duration_since(*t) < self.window);
        entry.push(now);
        if entry.len() > 32 {
            let excess = entry.len() - 32;
            entry.drain(..excess);
        }
    }

    pub fn clear(&self, key: &str) {
        if let Ok(mut map) = self.failures.lock() {
            map.remove(key);
        }
    }
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self::new()
    }
}

/// Shared control-plane state.
#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Database>,
    pub engine: Arc<DeploymentEngine>,
    pub config: Arc<DaemonConfig>,
    pub ops: SharedOps,
    pub paths: LithiumPaths,
    pub login_limiter: Arc<LoginLimiter>,
    /// Token that lets the local CLI authenticate over loopback HTTP.
    pub cli_token: Arc<String>,
    pub started_at: Instant,
    pub request_counter: Arc<AtomicU64>,
}

impl AppState {
    pub fn record_request(&self) {
        self.request_counter.fetch_add(1, Ordering::Relaxed);
    }
}

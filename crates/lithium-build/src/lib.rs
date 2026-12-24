//! Build system and deployment engine for Lithium.
//!
//! The deployment engine is shared by the control-plane daemon and the tests.
//! Build commands never run inside the asynchronous control-plane runtime:
//! workers execute deployments on Tokio's blocking thread pool.

pub mod builder;
pub mod caddy;
pub mod compose;
pub mod engine;
pub mod fsutil;
pub mod git;
pub mod logger;
pub mod process;
pub mod strategy;

pub use engine::{DeploymentEngine, EngineConfig};
pub use logger::{read_log_tail, LogSink, DEFAULT_MAX_LOG_BYTES};

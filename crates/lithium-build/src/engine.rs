//! Deployment engine: state machine, bounded build queue, releases, rollback,
//! health checks and runtime lifecycle.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use lithium_core::config::DaemonConfig;
use lithium_core::model::{
    Application, BuildStrategy, Deployment, DeploymentState, Domain, RuntimeKind, Trigger,
};
use lithium_core::paths::LithiumPaths;
use lithium_core::resource::{available_memory_mb, free_disk_mb};
use lithium_core::state;
use lithium_core::{LithiumError, Result};
use lithium_db::Database;
use lithium_privd::{SharedOps, UnitAction};
use lithium_runtime::types::RuntimeConfig;
use lithium_runtime::{RuntimeRegistry, RuntimeState, RuntimeStatus, RuntimeVolume};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::builder::{self, BuildRequest};
use crate::caddy::{CaddyManager, CaddySite};
use crate::compose;
use crate::fsutil::{copy_tree, freeze_tree, remove_release, safe_join, switch_current};
use crate::git::GitClient;
use crate::logger::{read_log_tail, LogSink, DEFAULT_MAX_LOG_BYTES};
use crate::process::CancelToken;
use crate::strategy::{plan_deployment, resolve_base_dir, DeploymentPlan};

/// Queue capacity for pending deployments.
const BUILD_QUEUE_CAPACITY: usize = 64;
/// Number of recent deployment records kept per application.
const DEPLOYMENTS_KEPT: u32 = 50;
/// Number of successful release directories kept per application.
const RELEASES_KEPT: usize = 4;

/// Engine configuration derived from the daemon configuration.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub git_path: String,
    pub railpack_path: String,
    pub build_concurrency: usize,
    pub build_memory_mb: u64,
    pub build_cpu_quota_percent: u32,
    pub build_timeout_secs: u64,
    pub build_min_free_memory_mb: u64,
    pub build_min_free_disk_mb: u64,
}

impl From<&DaemonConfig> for EngineConfig {
    fn from(config: &DaemonConfig) -> Self {
        Self {
            git_path: config.git_path.clone(),
            railpack_path: config.railpack_path.clone(),
            build_concurrency: config.build_concurrency,
            build_memory_mb: config.build_memory_mb,
            build_cpu_quota_percent: config.build_cpu_quota_percent,
            build_timeout_secs: config.build_timeout_secs,
            build_min_free_memory_mb: config.build_min_free_memory_mb,
            build_min_free_disk_mb: config.build_min_free_disk_mb,
        }
    }
}

type StepResult<T> = std::result::Result<T, Failure>;

#[derive(Debug)]
struct Failure {
    message: String,
    cancelled: bool,
    rollback: bool,
}

impl Failure {
    fn error(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            cancelled: false,
            rollback: false,
        }
    }

    fn cancelled() -> Self {
        Self {
            message: "cancelled".into(),
            cancelled: true,
            rollback: false,
        }
    }

    fn rollback(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            cancelled: false,
            rollback: true,
        }
    }

    fn with_rollback(mut self) -> Self {
        self.rollback = true;
        self
    }
}

impl std::fmt::Display for Failure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<std::io::Error> for Failure {
    fn from(error: std::io::Error) -> Self {
        Self::from(LithiumError::from(error))
    }
}

impl From<LithiumError> for Failure {
    fn from(error: LithiumError) -> Self {
        if let LithiumError::Build(message) = &error {
            if message == "cancelled" {
                return Self::cancelled();
            }
        }
        Self::error(error.to_string())
    }
}

/// The deployment engine shared by the daemon and tests.
pub struct DeploymentEngine {
    db: Arc<Database>,
    paths: LithiumPaths,
    config: EngineConfig,
    runtimes: Arc<RuntimeRegistry>,
    caddy: CaddyManager,
    cancel_tokens: Mutex<HashMap<String, Arc<CancelToken>>>,
    enqueue_lock: Mutex<()>,
    queue_tx: mpsc::Sender<String>,
    queue_rx: Mutex<Option<mpsc::Receiver<String>>>,
}

impl DeploymentEngine {
    /// Create an engine. Call [`DeploymentEngine::start_workers`] from an
    /// async context to start processing the build queue.
    pub fn new(
        db: Arc<Database>,
        paths: LithiumPaths,
        config: EngineConfig,
        runtimes: Arc<RuntimeRegistry>,
        caddy: CaddyManager,
    ) -> Arc<Self> {
        let (queue_tx, queue_rx) = mpsc::channel(BUILD_QUEUE_CAPACITY);
        Arc::new(Self {
            db,
            paths,
            config,
            runtimes,
            caddy,
            cancel_tokens: Mutex::new(HashMap::new()),
            enqueue_lock: Mutex::new(()),
            queue_tx,
            queue_rx: Mutex::new(Some(queue_rx)),
        })
    }

    /// Build an engine from the daemon configuration.
    pub fn from_config(config: &DaemonConfig, db: Arc<Database>, ops: SharedOps) -> Arc<Self> {
        let paths = config.paths();
        let runtimes = Arc::new(RuntimeRegistry::new(ops.clone()));
        let caddy = CaddyManager::new(config.caddy.clone(), ops, paths.run_dir.clone());
        Self::new(db, paths, EngineConfig::from(config), runtimes, caddy)
    }

    /// Start the configured number of build workers on the current Tokio runtime.
    pub fn start_workers(self: &Arc<Self>) {
        let receiver = match self.queue_rx.lock() {
            Ok(mut guard) => guard.take(),
            Err(_) => None,
        };
        let Some(receiver) = receiver else {
            return;
        };
        let receiver = Arc::new(tokio::sync::Mutex::new(receiver));
        for index in 0..self.config.build_concurrency.max(1) {
            let engine = Arc::clone(self);
            let receiver = Arc::clone(&receiver);
            tokio::spawn(async move {
                tracing::debug!(worker = index, "deployment worker started");
                loop {
                    let next = { receiver.lock().await.recv().await };
                    let Some(deployment_id) = next else {
                        break;
                    };
                    let worker = Arc::clone(&engine);
                    let job_id = deployment_id.clone();
                    let result =
                        tokio::task::spawn_blocking(move || worker.execute_deployment(&job_id))
                            .await;
                    if let Ok(Err(err)) = result {
                        tracing::error!(%deployment_id, error = %err, "deployment execution failed internally");
                    }
                }
            });
        }
    }

    /// Mark deployments interrupted by a previous shutdown as failed.
    pub fn recover_after_restart(&self) -> Result<usize> {
        let interrupted = self
            .db
            .fail_interrupted_deployments("daemon restarted before the deployment finished")?;
        Ok(interrupted.len())
    }

    /// Queue a deployment for an application.
    pub fn enqueue(
        self: &Arc<Self>,
        app_id: &str,
        trigger: Trigger,
        actor: &str,
    ) -> Result<Deployment> {
        self.db.get_application(app_id)?;
        self.enqueue_inner(app_id, trigger, None, actor)
    }

    /// Queue a rollback to a specific successful deployment.
    pub fn rollback(
        self: &Arc<Self>,
        app_id: &str,
        target_deployment_id: &str,
        actor: &str,
    ) -> Result<Deployment> {
        self.db.get_application(app_id)?;
        let target = self.db.get_deployment(target_deployment_id)?;
        if target.app_id != app_id {
            return Err(LithiumError::NotFound(format!(
                "deployment '{target_deployment_id}' does not belong to application '{app_id}'"
            )));
        }
        if target.state != DeploymentState::Successful {
            return Err(LithiumError::Conflict(format!(
                "deployment '{target_deployment_id}' is not successful and cannot be restored"
            )));
        }
        if target.release_dir.is_none() && target.image.is_none() {
            return Err(LithiumError::Conflict(format!(
                "deployment '{target_deployment_id}' has no restorable artifacts"
            )));
        }
        if let Some(release) = &target.release_dir {
            if !Path::new(release).is_dir() {
                return Err(LithiumError::Conflict(format!(
                    "deployment '{target_deployment_id}' release is no longer on disk (old releases are pruned)"
                )));
            }
        }
        self.enqueue_inner(app_id, Trigger::Rollback, Some(target_deployment_id), actor)
    }

    fn enqueue_inner(
        self: &Arc<Self>,
        app_id: &str,
        trigger: Trigger,
        previous_override: Option<&str>,
        actor: &str,
    ) -> Result<Deployment> {
        // Serialize the active-deployment check and insert so two concurrent
        // requests cannot both create an active deployment for one app.
        let _enqueue_guard = self
            .enqueue_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(active) = self.db.active_deployment_for(app_id)? {
            return Err(LithiumError::Conflict(format!(
                "deployment {} is already in progress for this application",
                active.id
            )));
        }
        let previous = match previous_override {
            Some(id) => Some(id.to_string()),
            None => self
                .db
                .latest_successful_deployment(app_id, None)?
                .map(|d| d.id),
        };
        let deployment = self
            .db
            .create_deployment(app_id, trigger, previous.as_deref())?;
        let token = Arc::new(CancelToken::new());
        if let Ok(mut tokens) = self.cancel_tokens.lock() {
            tokens.insert(deployment.id.clone(), token);
        }
        if let Err(error) = self.queue_tx.try_send(deployment.id.clone()) {
            if let Ok(mut tokens) = self.cancel_tokens.lock() {
                tokens.remove(&deployment.id);
            }
            let message = match error {
                mpsc::error::TrySendError::Full(_) => "build queue is full; try again later",
                mpsc::error::TrySendError::Closed(_) => "build queue is not running",
            };
            self.db
                .finish_deployment(&deployment.id, DeploymentState::Failed, Some(message))?;
            return Err(LithiumError::Conflict(message.into()));
        }
        self.db.add_audit(
            actor,
            "deployment.queued",
            &format!(
                "app={} deployment={} trigger={}",
                app_id,
                deployment.id,
                trigger.as_str()
            ),
        )?;
        Ok(deployment)
    }

    /// Cancel an active deployment. The worker terminates child processes and
    /// records the deployment as cancelled.
    pub fn cancel_deployment(&self, deployment_id: &str) -> Result<()> {
        let deployment = self.db.get_deployment(deployment_id)?;
        if !deployment.state.is_active() {
            return Err(LithiumError::Conflict(format!(
                "deployment '{deployment_id}' is not active"
            )));
        }
        let token = self.token(deployment_id);
        token.cancel();
        token.terminate_children();
        Ok(())
    }

    fn token(&self, deployment_id: &str) -> Arc<CancelToken> {
        if let Ok(mut tokens) = self.cancel_tokens.lock() {
            return tokens
                .entry(deployment_id.to_string())
                .or_insert_with(|| Arc::new(CancelToken::new()))
                .clone();
        }
        Arc::new(CancelToken::new())
    }

    /// Execute one deployment to completion. All failures are recorded on the
    /// deployment record; `Err` is returned only for internal setup failures.
    pub fn execute_deployment(&self, deployment_id: &str) -> Result<()> {
        let mut deployment = self.db.get_deployment(deployment_id)?;
        let app = self.db.get_application(&deployment.app_id)?;
        let logs = LogSink::create(
            &self.paths.deployment_log(deployment_id),
            DEFAULT_MAX_LOG_BYTES,
        )?;
        let token = self.token(deployment_id);
        logs.state(format!(
            "Deployment {} started for application '{}'",
            deployment_id, app.id
        ));
        logs.info(format!(
            "Strategy: {}, runtime: {}, trigger: {}",
            app.build_strategy.label(),
            app.runtime.label(),
            deployment.trigger.as_str()
        ));
        let result = if token.is_cancelled() {
            Err(Failure::cancelled())
        } else {
            self.execute_inner(&app, &mut deployment, &logs, &token)
        };

        match result {
            Ok(()) => {
                logs.state("Deployment finished successfully");
            }
            Err(failure) => {
                if token.is_cancelled() || failure.cancelled {
                    logs.warn("Deployment cancelled by user");
                    if let Err(e) = self.finish_terminal(
                        &mut deployment,
                        DeploymentState::Cancelled,
                        Some("cancelled"),
                        &logs,
                    ) {
                        logs.error(format!("cannot record cancellation: {e}"));
                        let _ = self.db.finish_deployment(
                            &deployment.id,
                            DeploymentState::Cancelled,
                            Some("cancelled"),
                        );
                    }
                } else if failure.rollback {
                    logs.error(format!("Deployment failed: {}", failure.message));
                    if state::can_transition(deployment.state, DeploymentState::RollingBack) {
                        if let Err(e) =
                            self.advance(&mut deployment, DeploymentState::RollingBack, &logs)
                        {
                            logs.error(format!("cannot mark rolling back: {e}"));
                        }
                    }
                    let target = deployment.previous_deployment_id.clone();
                    // A failed manual rollback must restore whichever successful
                    // deployment was live before it, not the broken target.
                    let restore_deployment = if deployment.trigger == Trigger::Rollback {
                        self.db
                            .latest_successful_deployment(&app.id, None)
                            .ok()
                            .flatten()
                    } else {
                        target
                            .as_deref()
                            .and_then(|id| self.db.get_deployment(id).ok())
                    };
                    let restore_target_id = restore_deployment.as_ref().map(|d| d.id.clone());
                    let restore_result = match &restore_deployment {
                        Some(previous) => self.restore_previous(&app, previous, &logs),
                        None => Err("no previous successful deployment is available".into()),
                    };
                    let restore_ok = restore_result.is_ok();
                    let message = match restore_result {
                        Ok(()) => match &restore_target_id {
                            Some(target_id) => format!(
                                "{}; rolled back to deployment {target_id}",
                                failure.message
                            ),
                            None => format!(
                                "{}; no previous deployment was available to restore",
                                failure.message
                            ),
                        },
                        Err(e) => {
                            format!("{}; rollback failed or unavailable: {e}", failure.message)
                        }
                    };
                    if restore_ok && target.is_some() {
                        logs.state(message.clone());
                    } else {
                        logs.error(message.clone());
                    }
                    if let Err(e) = self.finish_terminal(
                        &mut deployment,
                        DeploymentState::Failed,
                        Some(&message),
                        &logs,
                    ) {
                        logs.error(format!("cannot record failure: {e}"));
                        let _ = self.db.finish_deployment(
                            &deployment.id,
                            DeploymentState::Failed,
                            Some(&message),
                        );
                    }
                } else {
                    logs.error(format!("Deployment failed: {}", failure.message));
                    if let Err(e) = self.finish_terminal(
                        &mut deployment,
                        DeploymentState::Failed,
                        Some(&failure.message),
                        &logs,
                    ) {
                        logs.error(format!("cannot record failure: {e}"));
                        let _ = self.db.finish_deployment(
                            &deployment.id,
                            DeploymentState::Failed,
                            Some(&failure.message),
                        );
                    }
                }
            }
        }

        // Always clean temporary build checkouts.
        let work_dir = self.paths.builds_dir().join(deployment_id);
        if work_dir.exists() {
            let _ = remove_release(&work_dir);
        }
        if let Ok(mut tokens) = self.cancel_tokens.lock() {
            tokens.remove(deployment_id);
        }
        Ok(())
    }

    fn advance(
        &self,
        deployment: &mut Deployment,
        next: DeploymentState,
        logs: &LogSink,
    ) -> StepResult<()> {
        let validated = state::transition(deployment.state, next).map_err(Failure::from)?;
        self.db
            .set_deployment_state(&deployment.id, validated)
            .map_err(Failure::from)?;
        logs.state(format!(
            "State: {} -> {}",
            deployment.state.label(),
            validated.label()
        ));
        deployment.state = validated;
        Ok(())
    }

    fn finish_terminal(
        &self,
        deployment: &mut Deployment,
        next: DeploymentState,
        error: Option<&str>,
        logs: &LogSink,
    ) -> StepResult<()> {
        let validated = state::transition(deployment.state, next).map_err(Failure::from)?;
        self.db
            .finish_deployment(&deployment.id, validated, error)
            .map_err(Failure::from)?;
        if validated == DeploymentState::Successful {
            let now = Utc::now();
            self.db
                .set_last_deployed(&deployment.app_id, now)
                .map_err(Failure::from)?;
            deployment.finished_at = Some(now);
        } else {
            deployment.finished_at = Some(Utc::now());
        }
        deployment.state = validated;
        deployment.error = error.map(str::to_string);
        match error {
            Some(message) => logs.state(format!("State: {} (error: {message})", validated.label())),
            None => logs.state(format!("State: {}", validated.label())),
        }
        Ok(())
    }

    fn execute_inner(
        &self,
        app: &Application,
        deployment: &mut Deployment,
        logs: &LogSink,
        cancel: &CancelToken,
    ) -> StepResult<()> {
        self.advance(deployment, DeploymentState::Preparing, logs)?;
        let work_dir = self.paths.builds_dir().join(&deployment.id);
        if work_dir.exists() {
            remove_release(&work_dir).map_err(Failure::from)?;
        }
        std::fs::create_dir_all(&work_dir).map_err(Failure::from)?;

        let mut release_dir: Option<PathBuf> = deployment.release_dir.as_ref().map(PathBuf::from);
        let mut image: Option<String> = deployment.image.clone();
        let strategy = app.build_strategy;

        if deployment.trigger == Trigger::Rollback {
            let target_id = deployment
                .previous_deployment_id
                .clone()
                .ok_or_else(|| Failure::error("rollback has no target deployment"))?;
            let target = self.db.get_deployment(&target_id).map_err(Failure::from)?;
            if target.app_id != app.id || target.state != DeploymentState::Successful {
                return Err(Failure::error(
                    "rollback target is not a successful deployment of this application",
                ));
            }
            logs.info(format!("Rolling back to deployment {target_id}"));
            release_dir = target.release_dir.as_ref().map(PathBuf::from);
            image = target.image.clone();
            deployment.commit_sha = target.commit_sha.clone();
            deployment.build_metadata = target.build_metadata.clone();
            self.db
                .update_deployment_execution(
                    &deployment.id,
                    target.commit_sha.as_deref(),
                    target.release_dir.as_deref(),
                    target.image.as_deref(),
                    None,
                )
                .map_err(Failure::from)?;
            self.advance(deployment, DeploymentState::Deploying, logs)?;
        } else {
            // 1. Clone repository when configured.
            let repo_dir: Option<PathBuf>;
            if let Some(url) = &app.repo_url {
                self.advance(deployment, DeploymentState::Cloning, logs)?;
                let checkout = work_dir.join("repo");
                let git = GitClient::new(&self.config.git_path);
                let sha = git
                    .clone(
                        url,
                        &app.branch,
                        app.commit_sha.as_deref(),
                        &checkout,
                        cancel,
                        logs,
                    )
                    .map_err(Failure::from)?;
                self.db
                    .update_deployment_execution(&deployment.id, Some(&sha), None, None, None)
                    .map_err(Failure::from)?;
                deployment.commit_sha = Some(sha);
                repo_dir = Some(checkout);
            } else {
                repo_dir = None;
            }
            if cancel.is_cancelled() {
                return Err(Failure::cancelled());
            }

            // 2. Detect the project and plan the deployment.
            self.advance(deployment, DeploymentState::Detecting, logs)?;
            let plan =
                plan_deployment(app, repo_dir.as_deref(), &deployment.id).map_err(Failure::from)?;
            logs.info(format!(
                "Plan: {} — {}",
                plan.strategy.label(),
                plan.detected
            ));
            let mut metadata = json!({
                "strategy": plan.strategy.as_str(),
                "detected": plan.detected,
                "start_command": plan.start_command,
                "image": plan.image,
                "builder": Value::Null,
            });

            let needs_build = match strategy {
                BuildStrategy::Compose => false,
                BuildStrategy::Native if repo_dir.is_none() && plan.build_command.is_none() => {
                    false
                }
                _ => true,
            };

            if needs_build {
                // 3. Build.
                self.advance(deployment, DeploymentState::Building, logs)?;
                self.check_build_resources(logs)?;
                let build_env = self.env_pairs(&app.id, true).map_err(Failure::from)?;
                let cache_dir = self.paths.builds_dir().join("cache").join(&app.id);
                let release = self.paths.app_release_dir(&app.id, &deployment.id);
                let memory_mb = app
                    .build
                    .build_memory_mb
                    .unwrap_or(self.config.build_memory_mb);
                let cpu_quota = app
                    .build
                    .build_cpu_quota_percent
                    .unwrap_or(self.config.build_cpu_quota_percent);
                let timeout = app
                    .build
                    .build_timeout_secs
                    .unwrap_or(self.config.build_timeout_secs);
                let request = BuildRequest {
                    app,
                    deployment_id: &deployment.id,
                    plan: &plan,
                    repo_dir: repo_dir.as_deref(),
                    work_dir: &work_dir,
                    release_dir: &release,
                    build_env: &build_env,
                    cache_dir: &cache_dir,
                    railpack_path: &self.config.railpack_path,
                    logs,
                    cancel,
                    memory_mb,
                    cpu_quota_percent: cpu_quota,
                    timeout_secs: timeout,
                    use_systemd_scope: systemd_user_scope_available(),
                };
                let artifacts = builder::build(&request).map_err(Failure::from)?;
                if let Some(rd) = &artifacts.release_dir {
                    self.db
                        .update_deployment_execution(
                            &deployment.id,
                            None,
                            Some(&rd.display().to_string()),
                            None,
                            None,
                        )
                        .map_err(Failure::from)?;
                    deployment.release_dir = Some(rd.display().to_string());
                    release_dir = Some(rd.clone());
                }
                if let Some(img) = &artifacts.image {
                    self.db
                        .update_deployment_execution(&deployment.id, None, None, Some(img), None)
                        .map_err(Failure::from)?;
                    deployment.image = Some(img.clone());
                    image = Some(img.clone());
                    metadata["image"] = json!(img);
                }
                if let Value::Object(built) = artifacts.metadata {
                    for (key, value) in built {
                        metadata[key] = value;
                    }
                }
                for warning in &artifacts.warnings {
                    logs.warn(warning);
                }
            } else if matches!(strategy, BuildStrategy::Native | BuildStrategy::Static) {
                // Release without a build command: copy sources or create an empty release.
                let release = self.paths.app_release_dir(&app.id, &deployment.id);
                if release.exists() {
                    remove_release(&release).map_err(Failure::from)?;
                }
                if let Some(repo) = &repo_dir {
                    let base = resolve_base_dir(repo, &app.build.base_dir)
                        .map_err(Failure::from)?
                        .ok_or_else(|| Failure::error("base directory could not be resolved"))?;
                    if strategy == BuildStrategy::Static {
                        let output_dir = plan.output_dir.as_deref().ok_or_else(|| {
                            Failure::error("static deployments require an output directory")
                        })?;
                        let output = safe_join(&base, output_dir).map_err(Failure::from)?;
                        if !output.is_dir() {
                            return Err(Failure::error(format!(
                                "static output directory '{output_dir}' does not exist"
                            )));
                        }
                        copy_tree(&output, &release).map_err(Failure::from)?;
                    } else {
                        copy_tree(&base, &release).map_err(Failure::from)?;
                    }
                } else {
                    std::fs::create_dir_all(&release).map_err(Failure::from)?;
                }
                self.db
                    .update_deployment_execution(
                        &deployment.id,
                        None,
                        Some(&release.display().to_string()),
                        None,
                        None,
                    )
                    .map_err(Failure::from)?;
                deployment.release_dir = Some(release.display().to_string());
                release_dir = Some(release);
            }

            if strategy == BuildStrategy::Compose {
                let repo = repo_dir
                    .as_ref()
                    .ok_or_else(|| Failure::error("Compose deployments require a repository"))?;
                let base = resolve_base_dir(repo, &app.build.base_dir)
                    .map_err(Failure::from)?
                    .ok_or_else(|| Failure::error("base directory could not be resolved"))?;
                let release = self.paths.app_release_dir(&app.id, &deployment.id);
                if release.exists() {
                    remove_release(&release).map_err(Failure::from)?;
                }
                copy_tree(&base, &release).map_err(Failure::from)?;
                let (file, summary) =
                    compose::load_compose_file(&release).map_err(Failure::from)?;
                logs.info(format!(
                    "Compose project validated: {} service(s): {}",
                    summary.services.len(),
                    summary.services.join(", ")
                ));
                if let Some(name) = file.file_name().and_then(|n| n.to_str()) {
                    metadata["compose_file"] = json!(name);
                }
                self.db
                    .update_deployment_execution(
                        &deployment.id,
                        None,
                        Some(&release.display().to_string()),
                        None,
                        None,
                    )
                    .map_err(Failure::from)?;
                deployment.release_dir = Some(release.display().to_string());
                release_dir = Some(release);
            }

            let metadata_value = metadata.clone();
            self.db
                .set_deployment_metadata(&deployment.id, &metadata_value)
                .map_err(Failure::from)?;
            deployment.build_metadata = metadata_value;

            if matches!(
                deployment.state,
                DeploymentState::Detecting | DeploymentState::Building
            ) {
                self.advance(deployment, DeploymentState::Deploying, logs)?;
            }
        }

        if cancel.is_cancelled() {
            return Err(Failure::cancelled());
        }

        // Prepare persistent data links and freeze native/static releases.
        if deployment.trigger != Trigger::Rollback
            && matches!(strategy, BuildStrategy::Native | BuildStrategy::Static)
        {
            if let Some(release) = &release_dir {
                self.link_persistent_dirs(app, release, logs)
                    .map_err(Failure::from)?;
                for warning in freeze_tree(release) {
                    logs.warn(warning);
                }
            }
        }

        match strategy {
            BuildStrategy::Static => {
                let release = release_dir
                    .ok_or_else(|| Failure::error("static deployment has no release directory"))?;
                self.verify_static_release(app, &release)
                    .map_err(Failure::from)?;
                switch_current(&self.paths.app_current(&app.id), &release)
                    .map_err(Failure::from)?;
                self.apply_proxy(app, logs)
                    .map_err(|e| Failure::from(e).with_rollback())?;
                self.finish_terminal(deployment, DeploymentState::Successful, None, logs)?;
                self.prune(app, logs);
                return Ok(());
            }
            BuildStrategy::Compose => {
                let release = release_dir
                    .ok_or_else(|| Failure::error("Compose deployment has no project directory"))?;
                self.deploy_compose(app, deployment, &release, logs, cancel)?;
                self.prune(app, logs);
                return Ok(());
            }
            _ => {}
        }

        // Native or container deployment.
        self.write_env_files(app, logs).map_err(Failure::from)?;
        let config = self
            .runtime_config(app, deployment, &release_dir, &image)
            .map_err(Failure::from)?;
        let provider = self.runtimes.provider(app.runtime);
        let availability = provider.detect();
        if !availability.available {
            return Err(Failure::error(format!(
                "runtime {} is not available: {}",
                app.runtime.label(),
                availability.detail
            )));
        }
        provider
            .prepare(&config)
            .map_err(|e| Failure::error(format!("cannot prepare runtime: {e}")))?;
        self.advance(deployment, DeploymentState::Starting, logs)?;
        if app.runtime == RuntimeKind::Systemd && !app.enabled {
            logs.info("Application is disabled; unit is installed, disabled and was not started");
        } else {
            let status = provider.status(&app.id).unwrap_or_default();
            if status.is_running() {
                if app.runtime == RuntimeKind::Systemd {
                    // The unit file now points at the new release, but the old
                    // process keeps serving until systemd restarts it.
                    logs.info("Application is running; restarting it to activate the new release");
                    provider.restart(&config).map_err(|e| {
                        Failure::error(format!("cannot restart application: {e}")).with_rollback()
                    })?;
                    let status = self
                        .wait_until_running(app, provider.as_ref(), logs, cancel)
                        .map_err(Failure::with_rollback)?;
                    logs.info(format!(
                        "Runtime reports the application as running{}",
                        status
                            .pid
                            .map(|p| format!(" (pid {p})"))
                            .unwrap_or_default()
                    ));
                } else {
                    logs.info("Application is already running after preparation");
                }
            } else {
                provider
                    .start(&config)
                    .map_err(|e| Failure::error(format!("cannot start application: {e}")))?;
                let status = self
                    .wait_until_running(app, provider.as_ref(), logs, cancel)
                    .map_err(Failure::with_rollback)?;
                logs.info(format!(
                    "Runtime reports the application as running{}",
                    status
                        .pid
                        .map(|p| format!(" (pid {p})"))
                        .unwrap_or_default()
                ));
            }
            if app.health.is_enabled() {
                self.advance(deployment, DeploymentState::HealthChecking, logs)?;
                self.wait_for_health(app, logs, cancel)
                    .map_err(Failure::with_rollback)?;
            } else {
                logs.info("No health check configured; runtime status was verified");
            }
        }
        if app.runtime == RuntimeKind::Systemd {
            let release = release_dir
                .ok_or_else(|| Failure::error("native deployment has no release directory"))?;
            switch_current(&self.paths.app_current(&app.id), &release)
                .map_err(|e| Failure::from(e).with_rollback())?;
        }
        self.apply_proxy(app, logs)
            .map_err(|e| Failure::from(e).with_rollback())?;
        self.finish_terminal(deployment, DeploymentState::Successful, None, logs)?;
        self.prune(app, logs);
        Ok(())
    }

    fn check_build_resources(&self, logs: &LogSink) -> StepResult<()> {
        match free_disk_mb(&self.paths.data_dir) {
            Some(free) if free < self.config.build_min_free_disk_mb => {
                return Err(Failure::error(format!(
                    "insufficient disk space: {free} MiB free, at least {} MiB required",
                    self.config.build_min_free_disk_mb
                )));
            }
            Some(free) => logs.info(format!("Free disk space before build: {free} MiB")),
            None => logs.warn("Free disk space could not be determined on this host"),
        }
        match available_memory_mb() {
            Some(available) if available < self.config.build_min_free_memory_mb => {
                return Err(Failure::error(format!(
                    "insufficient available memory: {available} MiB available, at least {} MiB required for a build",
                    self.config.build_min_free_memory_mb
                )));
            }
            Some(available) => logs.info(format!(
                "Available host memory before build: {available} MiB"
            )),
            None => logs.warn("Available host memory could not be determined on this host"),
        }
        Ok(())
    }

    fn link_persistent_dirs(
        &self,
        app: &Application,
        release: &Path,
        logs: &LogSink,
    ) -> Result<()> {
        let data_root = self.paths.app_data(&app.id);
        std::fs::create_dir_all(&data_root)?;
        let mut names: HashSet<String> = app.build.persistent_dirs.iter().cloned().collect();
        for volume in self.db.list_volumes(&app.id)? {
            if !volume.mount_path.starts_with('/') {
                names.insert(volume.mount_path.clone());
            }
        }
        for name in names {
            crate::fsutil::validate_relative(&name)?;
            let data_dir = data_root.join(&name);
            crate::fsutil::link_persistent(release, &name, &data_dir)?;
            logs.info(format!(
                "Persistent data '{name}' linked to {}",
                data_dir.display()
            ));
        }
        Ok(())
    }

    fn verify_static_release(&self, app: &Application, release: &Path) -> Result<()> {
        if !release.is_dir() {
            return Err(LithiumError::Invalid(
                "static release directory does not exist".into(),
            ));
        }
        let has_index = release.join("index.html").exists();
        let has_files = std::fs::read_dir(release)?.next().is_some();
        if !has_files {
            return Err(LithiumError::Invalid(
                "static release is empty; check the build output directory".into(),
            ));
        }
        if !has_index {
            tracing::warn!(app = %app.id, "static release has no index.html at its root");
        }
        Ok(())
    }

    fn env_pairs(&self, app_id: &str, for_build: bool) -> Result<Vec<(String, String)>> {
        let vars = self.db.list_env_vars(app_id)?;
        Ok(vars
            .into_iter()
            .filter(|v| {
                if for_build {
                    v.scope.in_build()
                } else {
                    v.scope.in_runtime()
                }
            })
            .map(|v| (v.key, v.value))
            .collect())
    }

    fn write_env_files(&self, app: &Application, logs: &LogSink) -> Result<()> {
        let vars = self.env_pairs(&app.id, false)?;
        let config_dir = self.paths.app_config(&app.id);
        std::fs::create_dir_all(&config_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&config_dir, std::fs::Permissions::from_mode(0o700));
        }
        // Native environment file (systemd EnvironmentFile syntax).
        let mut native = String::from("# Managed by Lithium. Do not edit.\n");
        for (key, value) in &vars {
            native.push_str(&format!("{key}=\"{}\"\n", escape_systemd_value(value)));
        }
        write_secret_file(&self.paths.app_env_file(&app.id), &native)?;
        // Container environment file (raw KEY=VALUE).
        let mut container = String::new();
        for (key, value) in &vars {
            let single_line = value.replace(['\r', '\n'], " ");
            container.push_str(&format!("{key}={single_line}\n"));
        }
        let container_path = config_dir.join("environment.container");
        write_secret_file(&container_path, &container)?;
        logs.info(format!(
            "Prepared {} runtime environment variable(s)",
            vars.len()
        ));
        Ok(())
    }

    fn runtime_config(
        &self,
        app: &Application,
        deployment: &Deployment,
        release_dir: &Option<PathBuf>,
        image: &Option<String>,
    ) -> Result<RuntimeConfig> {
        let metadata_start = deployment
            .build_metadata
            .get("start_command")
            .and_then(Value::as_str)
            .map(str::to_string);
        let metadata_image = deployment
            .build_metadata
            .get("image")
            .and_then(Value::as_str)
            .map(str::to_string);
        let env_file = match app.runtime {
            RuntimeKind::Systemd => self.paths.app_env_file(&app.id),
            _ => self.paths.app_config(&app.id).join("environment.container"),
        };
        let mut volumes: Vec<RuntimeVolume> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for volume in self.db.list_volumes(&app.id)? {
            if seen.insert(volume.mount_path.clone()) {
                volumes.push(RuntimeVolume {
                    host_path: self.paths.app_data(&app.id).join(&volume.name),
                    mount_path: volume.mount_path,
                });
            }
        }
        if app.runtime == RuntimeKind::Systemd {
            for name in &app.build.persistent_dirs {
                if seen.insert(name.clone()) {
                    volumes.push(RuntimeVolume {
                        host_path: self.paths.app_data(&app.id).join(name),
                        mount_path: name.clone(),
                    });
                }
            }
        }
        match app.runtime {
            RuntimeKind::Systemd => {
                let release = release_dir.clone().ok_or_else(|| {
                    LithiumError::Invalid("native deployment has no release directory".into())
                })?;
                let command = metadata_start
                    .or_else(|| app.build.start_command.clone())
                    .filter(|c| !c.trim().is_empty())
                    .ok_or_else(|| {
                        LithiumError::Invalid(
                            "native application has no start command configured or detected".into(),
                        )
                    })?;
                Ok(RuntimeConfig {
                    app_id: app.id.clone(),
                    runtime: app.runtime,
                    image: None,
                    command: Some(command),
                    port: app.port,
                    resources: app.resources.clone(),
                    release_dir: release,
                    env_file,
                    volumes,
                    restart_policy: app.restart_policy.clone(),
                    startup_timeout_secs: app.startup_timeout_secs,
                    shutdown_timeout_secs: app.shutdown_timeout_secs,
                    enabled: app.enabled,
                })
            }
            RuntimeKind::Podman | RuntimeKind::Docker => {
                let image = image.clone().or(metadata_image).ok_or_else(|| {
                    LithiumError::Invalid(
                        "container deployment has no image (deployment metadata is missing)".into(),
                    )
                })?;
                let command = app
                    .build
                    .start_command
                    .clone()
                    .or(metadata_start)
                    .filter(|c| !c.trim().is_empty());
                Ok(RuntimeConfig {
                    app_id: app.id.clone(),
                    runtime: app.runtime,
                    image: Some(image),
                    command,
                    port: app.port,
                    resources: app.resources.clone(),
                    release_dir: self.paths.app_current(&app.id),
                    env_file,
                    volumes,
                    restart_policy: app.restart_policy.clone(),
                    startup_timeout_secs: app.startup_timeout_secs,
                    shutdown_timeout_secs: app.shutdown_timeout_secs,
                    enabled: app.enabled,
                })
            }
        }
    }

    fn wait_until_running(
        &self,
        app: &Application,
        provider: &dyn lithium_runtime::RuntimeProvider,
        logs: &LogSink,
        cancel: &CancelToken,
    ) -> StepResult<RuntimeStatus> {
        let timeout = Duration::from_secs(app.startup_timeout_secs.max(1));
        let deadline = Instant::now() + timeout;
        loop {
            if cancel.is_cancelled() {
                return Err(Failure::cancelled());
            }
            let last_detail: String = match provider.status(&app.id) {
                Ok(status) => {
                    if status.is_running() {
                        return Ok(status);
                    }
                    if status.oom_killed {
                        return Err(Failure::error(
                            "application was terminated by the out-of-memory killer",
                        ));
                    }
                    if status.state == Some(RuntimeState::Failed) {
                        return Err(Failure::error(format!(
                            "runtime reported a failed state{}",
                            status.detail.map(|d| format!(": {d}")).unwrap_or_default()
                        )));
                    }
                    format!("{:?}", status.state.unwrap_or(RuntimeState::Unknown))
                }
                Err(error) => error.to_string(),
            };
            if Instant::now() >= deadline {
                logs.error(format!("Last runtime state: {last_detail}"));
                return Err(Failure::error(format!(
                    "application did not become running within {} seconds",
                    app.startup_timeout_secs
                )));
            }
            sleep_cancellable(cancel, Duration::from_millis(200));
        }
    }

    fn wait_for_health(
        &self,
        app: &Application,
        logs: &LogSink,
        cancel: &CancelToken,
    ) -> StepResult<()> {
        let health = &app.health;
        let port = health.tcp_port.or(app.port);
        if health.http_path.is_some() && port.is_none() {
            return Err(Failure::error(
                "HTTP health check requires an application port or health.tcp_port",
            ));
        }
        if health.start_period_secs > 0 {
            logs.info(format!(
                "Waiting {} second(s) health start period",
                health.start_period_secs
            ));
            sleep_cancellable(cancel, Duration::from_secs(health.start_period_secs));
        }
        let timeout = Duration::from_secs(health.timeout_secs.max(1));
        let attempts = health.retries.max(1);
        for attempt in 1..=attempts {
            if cancel.is_cancelled() {
                return Err(Failure::cancelled());
            }
            let ok = if let (Some(path), Some(port)) = (&health.http_path, port) {
                probe_http(port, path, timeout)
            } else if let Some(port) = port {
                probe_tcp(port, timeout)
            } else {
                true
            };
            if ok {
                logs.info(format!(
                    "Health check passed on attempt {attempt}/{attempts}"
                ));
                return Ok(());
            }
            logs.warn(format!("Health check attempt {attempt}/{attempts} failed"));
            if attempt < attempts {
                sleep_cancellable(cancel, Duration::from_secs(health.interval_secs.max(1)));
            }
        }
        Err(Failure::error(format!(
            "health check failed after {attempts} attempt(s)"
        )))
    }

    /// Assemble and apply the proxy configuration for every configured domain.
    fn apply_proxy(&self, app: &Application, logs: &LogSink) -> Result<Option<String>> {
        let domains = self.db.list_domains(Some(&app.id))?;
        if domains.is_empty() {
            return Ok(None);
        }
        if !self.caddy.enabled() {
            let message =
                "domains are configured but the Caddy integration is disabled; no route was activated";
            logs.warn(message);
            return Ok(Some(message.to_string()));
        }
        let sites = self.collect_sites()?;
        let result = self.caddy.apply(&sites)?;
        logs.info(result.message.clone());
        Ok(Some(result.message))
    }

    fn collect_sites(&self) -> Result<Vec<CaddySite>> {
        let apps = self.db.list_applications()?;
        let mut sites = Vec::new();
        for app in &apps {
            let domains: Vec<Domain> = self.db.list_domains(Some(&app.id))?;
            for domain in domains {
                sites.push(CaddySite {
                    hostname: domain.hostname,
                    https: domain.https,
                    port: domain.port,
                    static_root: if app.build_strategy == lithium_core::model::BuildStrategy::Static
                    {
                        Some(self.paths.app_current(&app.id))
                    } else {
                        None
                    },
                });
            }
        }
        sites.sort_by(|a, b| a.hostname.cmp(&b.hostname));
        Ok(sites)
    }

    /// Re-render and reload the proxy configuration from the database.
    /// Used after domain changes made through the API.
    pub fn refresh_proxy(&self) -> Result<String> {
        if !self.caddy.enabled() {
            return Ok("Caddy integration is disabled".into());
        }
        let sites = self.collect_sites()?;
        let result = self.caddy.apply(&sites)?;
        Ok(result.message)
    }

    fn deploy_compose(
        &self,
        app: &Application,
        deployment: &mut Deployment,
        release_dir: &Path,
        logs: &LogSink,
        cancel: &CancelToken,
    ) -> StepResult<()> {
        if !matches!(app.runtime, RuntimeKind::Podman | RuntimeKind::Docker) {
            return Err(Failure::error(
                "Compose deployments require the podman or docker runtime",
            ));
        }
        let (file, _summary) = compose::load_compose_file(release_dir).map_err(Failure::from)?;
        let envs = self.env_pairs(&app.id, false).map_err(Failure::from)?;
        let project = format!("lithium-{}", app.id);
        let timeout = Duration::from_secs(
            app.build
                .build_timeout_secs
                .unwrap_or(self.config.build_timeout_secs),
        );
        logs.info(format!("Starting Compose project '{project}'"));
        let outcome = compose::compose_up(
            app.runtime,
            release_dir,
            &file,
            &project,
            &envs,
            timeout,
            cancel,
            logs,
        )
        .map_err(Failure::from)?;
        if outcome.cancelled || cancel.is_cancelled() {
            return Err(Failure::cancelled());
        }
        if outcome.timed_out {
            return Err(Failure::error("compose up timed out"));
        }
        if !outcome.success {
            return Err(Failure::rollback(format!(
                "compose up failed with exit code {:?}",
                outcome.exit_code
            )));
        }
        self.advance(deployment, DeploymentState::Starting, logs)?;
        let deadline = Instant::now() + Duration::from_secs(app.startup_timeout_secs.max(5));
        let mut running = false;
        let last = loop {
            if cancel.is_cancelled() {
                return Err(Failure::cancelled());
            }
            let detail = match compose::compose_status(app.runtime, release_dir, &file, &project) {
                Ok((state, run, total)) => {
                    let desc = format!("{state} ({run}/{total} services running)");
                    if state == "running" {
                        running = true;
                        break desc;
                    }
                    desc
                }
                Err(error) => error.to_string(),
            };
            if Instant::now() >= deadline {
                break detail;
            }
            sleep_cancellable(cancel, Duration::from_millis(500));
        };
        if !running {
            logs.error(format!("Last Compose state: {last}"));
            return Err(Failure::rollback(format!(
                "Compose services did not reach a running state: {last}"
            )));
        }
        logs.info(format!("Compose status verified: {last}"));
        if app.health.is_enabled() {
            self.advance(deployment, DeploymentState::HealthChecking, logs)?;
            self.wait_for_health(app, logs, cancel)
                .map_err(Failure::with_rollback)?;
        } else {
            logs.info("No application health check configured; Compose service state was verified");
        }
        self.apply_proxy(app, logs)
            .map_err(|e| Failure::from(e).with_rollback())?;
        self.finish_terminal(deployment, DeploymentState::Successful, None, logs)?;
        Ok(())
    }

    fn restore_previous(
        &self,
        app: &Application,
        previous: &Deployment,
        logs: &LogSink,
    ) -> std::result::Result<(), String> {
        logs.warn(format!("Restoring previous deployment {}", previous.id));
        let release_dir = previous.release_dir.as_ref().map(PathBuf::from);
        let image = previous.image.clone();
        let cancel = CancelToken::new();
        match app.build_strategy {
            lithium_core::model::BuildStrategy::Static => {
                let release = release_dir.ok_or("previous deployment has no release directory")?;
                if !release.is_dir() {
                    return Err(format!("previous release {} is missing", release.display()));
                }
                switch_current(&self.paths.app_current(&app.id), &release)
                    .map_err(|e| e.to_string())?;
                self.apply_proxy(app, logs).map_err(|e| e.to_string())?;
                Ok(())
            }
            lithium_core::model::BuildStrategy::Compose => {
                let release = release_dir.ok_or("previous deployment has no project directory")?;
                let (file, _) = compose::load_compose_file(&release).map_err(|e| e.to_string())?;
                let envs = self.env_pairs(&app.id, false).map_err(|e| e.to_string())?;
                let project = format!("lithium-{}", app.id);
                let outcome = compose::compose_up(
                    app.runtime,
                    &release,
                    &file,
                    &project,
                    &envs,
                    Duration::from_secs(300),
                    &cancel,
                    logs,
                )
                .map_err(|e| e.to_string())?;
                if outcome.success {
                    self.apply_proxy(app, logs).map_err(|e| e.to_string())?;
                    Ok(())
                } else {
                    Err("compose up failed while restoring the previous deployment".into())
                }
            }
            _ => {
                self.write_env_files(app, logs).map_err(|e| e.to_string())?;
                let config = self
                    .runtime_config(app, previous, &release_dir, &image)
                    .map_err(|e| e.to_string())?;
                let provider = self.runtimes.provider(app.runtime);
                if !provider.detect().available {
                    return Err("runtime is not available".into());
                }
                provider.prepare(&config).map_err(|e| e.to_string())?;
                let status = provider.status(&app.id).unwrap_or_default();
                if !status.is_running() {
                    provider.start(&config).map_err(|e| e.to_string())?;
                    self.wait_until_running(app, provider.as_ref(), logs, &cancel)
                        .map_err(|f| f.message)?;
                } else if app.runtime == RuntimeKind::Systemd {
                    // Restore the previous release into a process that is still
                    // running the failed release.
                    provider.restart(&config).map_err(|e| e.to_string())?;
                    self.wait_until_running(app, provider.as_ref(), logs, &cancel)
                        .map_err(|f| f.message)?;
                }
                if app.runtime == RuntimeKind::Systemd {
                    let release =
                        release_dir.ok_or("previous deployment has no release directory")?;
                    switch_current(&self.paths.app_current(&app.id), &release)
                        .map_err(|e| e.to_string())?;
                }
                self.apply_proxy(app, logs).map_err(|e| e.to_string())?;
                Ok(())
            }
        }
    }

    fn prune(&self, app: &Application, logs: &LogSink) {
        match self.db.prune_deployments(&app.id, DEPLOYMENTS_KEPT) {
            Ok(removed) => {
                for id in removed {
                    let _ = std::fs::remove_file(self.paths.deployment_log(&id));
                }
            }
            Err(error) => logs.warn(format!("cannot prune deployment records: {error}")),
        }
        let Ok(deployments) = self.db.list_deployments(Some(&app.id), 100, 0) else {
            return;
        };
        let mut keep: HashSet<PathBuf> = HashSet::new();
        for deployment in &deployments {
            let keep_release =
                deployment.state == DeploymentState::Successful && keep.len() < RELEASES_KEPT;
            if keep_release {
                if let Some(release) = &deployment.release_dir {
                    keep.insert(PathBuf::from(release));
                }
                continue;
            }
            // Keep artifacts of the latest deployment and any active deployment.
            if deployment.state.is_active()
                || deployments
                    .first()
                    .map(|d| d.id == deployment.id)
                    .unwrap_or(false)
            {
                if let Some(release) = &deployment.release_dir {
                    keep.insert(PathBuf::from(release));
                }
            }
        }
        let releases_dir = self.paths.app_releases_dir(&app.id);
        let Ok(entries) = std::fs::read_dir(&releases_dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() && !keep.contains(&path) {
                match remove_release(&path) {
                    Ok(()) => logs.info(format!(
                        "Removed old release {}",
                        path.file_name().and_then(|n| n.to_str()).unwrap_or("?")
                    )),
                    Err(error) => logs.warn(format!("cannot remove old release: {error}")),
                }
            }
        }
    }

    /// Latest successful deployment of an application, if any.
    fn latest_successful(&self, app_id: &str) -> Result<Deployment> {
        self.db
            .latest_successful_deployment(app_id, None)?
            .ok_or_else(|| {
                LithiumError::Conflict(format!(
                    "application '{app_id}' has no successful deployment"
                ))
            })
    }

    fn operation_log(&self, app_id: &str) -> Result<LogSink> {
        LogSink::create(&self.paths.app_log(app_id), DEFAULT_MAX_LOG_BYTES)
    }

    /// Start a deployed application.
    pub fn start_application(&self, app_id: &str) -> Result<RuntimeStatus> {
        let app = self.db.get_application(app_id)?;
        let deployment = self.latest_successful(app_id)?;
        self.lifecycle(&app, &deployment, LifecycleAction::Start)
    }

    /// Stop a deployed application. Persistent data is never touched.
    pub fn stop_application(&self, app_id: &str) -> Result<RuntimeStatus> {
        let app = self.db.get_application(app_id)?;
        let deployment = self.latest_successful(app_id)?;
        self.lifecycle(&app, &deployment, LifecycleAction::Stop)
    }

    /// Restart a deployed application.
    pub fn restart_application(&self, app_id: &str) -> Result<RuntimeStatus> {
        let app = self.db.get_application(app_id)?;
        let deployment = self.latest_successful(app_id)?;
        self.lifecycle(&app, &deployment, LifecycleAction::Restart)
    }

    fn lifecycle(
        &self,
        app: &Application,
        deployment: &Deployment,
        action: LifecycleAction,
    ) -> Result<RuntimeStatus> {
        let logs = self.operation_log(&app.id)?;
        if !app.enabled && matches!(action, LifecycleAction::Start | LifecycleAction::Restart) {
            return Err(LithiumError::Conflict(
                "application is disabled; enable it before starting".into(),
            ));
        }
        if app.build_strategy == lithium_core::model::BuildStrategy::Static {
            return Err(LithiumError::Invalid(format!(
                "static applications have no process to {}; deploy a new release instead",
                action.verb()
            )));
        }
        if app.build_strategy == lithium_core::model::BuildStrategy::Compose {
            let release = deployment
                .release_dir
                .as_ref()
                .map(PathBuf::from)
                .ok_or_else(|| {
                    LithiumError::Conflict("deployment has no Compose project directory".into())
                })?;
            let (file, _) = compose::load_compose_file(&release)?;
            let envs = self.env_pairs(&app.id, false)?;
            let project = format!("lithium-{}", app.id);
            let cancel = CancelToken::new();
            let timeout = Duration::from_secs(300);
            let outcome = match action {
                LifecycleAction::Start => compose::compose_up(
                    app.runtime,
                    &release,
                    &file,
                    &project,
                    &envs,
                    timeout,
                    &cancel,
                    &logs,
                )?,
                LifecycleAction::Stop => compose::compose_down(
                    app.runtime,
                    &release,
                    &file,
                    &project,
                    &envs,
                    timeout,
                    &cancel,
                    &logs,
                )?,
                LifecycleAction::Restart => compose::compose_restart(
                    app.runtime,
                    &release,
                    &file,
                    &project,
                    &envs,
                    timeout,
                    &cancel,
                    &logs,
                )?,
            };
            if !outcome.success {
                return Err(LithiumError::Runtime(format!(
                    "compose {} failed with exit code {:?}",
                    action.verb(),
                    outcome.exit_code
                )));
            }
            let (state, run, total) =
                compose::compose_status(app.runtime, &release, &file, &project)?;
            return Ok(RuntimeStatus {
                state: Some(match state.as_str() {
                    "running" => RuntimeState::Running,
                    "degraded" => RuntimeState::Failed,
                    _ => RuntimeState::Stopped,
                }),
                detail: Some(format!("{run}/{total} services running")),
                ..Default::default()
            });
        }

        let release_dir = deployment.release_dir.as_ref().map(PathBuf::from);
        let image = deployment.image.clone();
        self.write_env_files(app, &logs)?;
        let config = self.runtime_config(app, deployment, &release_dir, &image)?;
        let provider = self.runtimes.provider(app.runtime);
        let availability = provider.detect();
        if !availability.available {
            return Err(LithiumError::Runtime(format!(
                "runtime {} is not available: {}",
                app.runtime.label(),
                availability.detail
            )));
        }
        let cancel = CancelToken::new();
        match action {
            LifecycleAction::Start => {
                let status = provider.status(&app.id).unwrap_or_default();
                if !status.is_running() {
                    provider.start(&config)?;
                    self.wait_until_running(app, provider.as_ref(), &logs, &cancel)
                        .map_err(|f| LithiumError::Runtime(f.message))?;
                }
            }
            LifecycleAction::Stop => {
                provider.stop(&app.id)?;
            }
            LifecycleAction::Restart => {
                provider.restart(&config)?;
                self.wait_until_running(app, provider.as_ref(), &logs, &cancel)
                    .map_err(|f| LithiumError::Runtime(f.message))?;
            }
        }
        provider.status(&app.id).map_err(LithiumError::from)
    }

    /// Query the runtime status of an application.
    pub fn status_for_application(&self, app_id: &str) -> Result<RuntimeStatus> {
        let app = self.db.get_application(app_id)?;
        if app.build_strategy == lithium_core::model::BuildStrategy::Static {
            let deployed = self
                .db
                .latest_successful_deployment(app_id, None)?
                .is_some();
            return Ok(RuntimeStatus {
                state: Some(if deployed {
                    RuntimeState::Running
                } else {
                    RuntimeState::Stopped
                }),
                detail: Some("static release served by the reverse proxy".into()),
                ..Default::default()
            });
        }
        if app.build_strategy == lithium_core::model::BuildStrategy::Compose {
            let Some(deployment) = self.db.latest_successful_deployment(app_id, None)? else {
                return Ok(RuntimeStatus {
                    state: Some(RuntimeState::Stopped),
                    detail: Some("not deployed".into()),
                    ..Default::default()
                });
            };
            let Some(release) = deployment.release_dir.as_ref().map(PathBuf::from) else {
                return Ok(RuntimeStatus {
                    state: Some(RuntimeState::Unknown),
                    ..Default::default()
                });
            };
            let (file, _) = compose::load_compose_file(&release)?;
            let project = format!("lithium-{app_id}");
            let (state, run, total) =
                compose::compose_status(app.runtime, &release, &file, &project)?;
            return Ok(RuntimeStatus {
                state: Some(match state.as_str() {
                    "running" => RuntimeState::Running,
                    "degraded" => RuntimeState::Failed,
                    _ => RuntimeState::Stopped,
                }),
                detail: Some(format!("{run}/{total} services running")),
                ..Default::default()
            });
        }
        let provider = self.runtimes.provider(app.runtime);
        provider.status(app_id).map_err(LithiumError::from)
    }

    /// Read app logs through the selected runtime.
    pub fn app_logs(&self, app_id: &str, lines: u32) -> Result<String> {
        let app = self.db.get_application(app_id)?;
        if app.build_strategy == lithium_core::model::BuildStrategy::Compose {
            let deployment = self.latest_successful(app_id)?;
            let release = deployment
                .release_dir
                .as_ref()
                .map(PathBuf::from)
                .ok_or_else(|| LithiumError::Conflict("no Compose project directory".into()))?;
            let (file, _) = compose::load_compose_file(&release)?;
            return compose::compose_logs(
                app.runtime,
                &release,
                &file,
                &format!("lithium-{app_id}"),
                lines,
            );
        }
        let provider = self.runtimes.provider(app.runtime);
        provider.logs(app_id, lines).map_err(LithiumError::from)
    }

    /// Access the runtime registry for status and capability queries.
    pub fn runtimes(&self) -> &Arc<RuntimeRegistry> {
        &self.runtimes
    }

    /// True when the Caddy integration is enabled.
    pub fn caddy_enabled(&self) -> bool {
        self.caddy.enabled()
    }

    /// Re-render and reload the proxy configuration from the database.
    pub fn caddy_config_path(&self) -> &Path {
        &self.caddy.config.config_path
    }

    /// Enable or disable an application. Disabling stops the running workload
    /// and removes boot autostart; enabling restores boot autostart without
    /// starting it immediately. Static sites have no process to manage.
    pub fn set_application_enabled(&self, app_id: &str, enabled: bool) -> Result<()> {
        let app = self.db.get_application(app_id)?;
        if app.build_strategy == BuildStrategy::Static {
            return Ok(());
        }
        let has_deployment = self
            .db
            .latest_successful_deployment(app_id, None)?
            .is_some();
        if !enabled {
            match app.build_strategy {
                BuildStrategy::Compose => {
                    if has_deployment {
                        let deployment = self.latest_successful(app_id)?;
                        let logs = self.operation_log(app_id)?;
                        if let Some(release) = deployment.release_dir.as_ref().map(PathBuf::from) {
                            if let Ok((file, _)) = compose::load_compose_file(&release) {
                                let envs = self.env_pairs(app_id, false)?;
                                let cancel = CancelToken::new();
                                let _ = compose::compose_down(
                                    app.runtime,
                                    &release,
                                    &file,
                                    &format!("lithium-{app_id}"),
                                    &envs,
                                    Duration::from_secs(120),
                                    &cancel,
                                    &logs,
                                );
                            }
                        }
                    }
                }
                _ => {
                    if has_deployment {
                        let provider = self.runtimes.provider(app.runtime);
                        let _ = provider.stop(app_id);
                    }
                    if app.runtime == RuntimeKind::Systemd {
                        let _ = self.runtimes.ops().unit_action(app_id, UnitAction::Disable);
                    }
                }
            }
        } else if app.runtime == RuntimeKind::Systemd && has_deployment {
            let _ = self.runtimes.ops().unit_action(app_id, UnitAction::Enable);
        }
        Ok(())
    }

    /// Delete an application record after stopping its runtime and refreshing
    /// the reverse proxy. Persistent data directories are never touched.
    pub fn delete_application(&self, app_id: &str) -> Result<()> {
        self.db.get_application(app_id)?;
        if let Some(active) = self.db.active_deployment_for(app_id)? {
            return Err(LithiumError::Conflict(format!(
                "cannot delete application while deployment {} is active",
                active.id
            )));
        }
        self.remove_application_resources(app_id)?;
        self.db.delete_application(app_id)?;
        if self.caddy.enabled() {
            self.refresh_proxy().map_err(|error| {
                LithiumError::Runtime(format!(
                    "application was deleted, but Caddy could not be updated: {error}"
                ))
            })?;
        }
        Ok(())
    }

    /// Stop and remove the runtime resources of an application before its
    /// record is deleted. Persistent data directories are never touched.
    pub fn remove_application_resources(&self, app_id: &str) -> Result<()> {
        let app = self.db.get_application(app_id)?;
        if let Some(active) = self.db.active_deployment_for(app_id)? {
            return Err(LithiumError::Conflict(format!(
                "cannot modify application resources while deployment {} is active",
                active.id
            )));
        }
        let logs = self.operation_log(app_id)?;
        match app.build_strategy {
            BuildStrategy::Static => {}
            BuildStrategy::Compose => {
                if let Some(deployment) = self.db.latest_successful_deployment(app_id, None)? {
                    if let Some(release) = deployment.release_dir.as_ref().map(PathBuf::from) {
                        if let Ok((file, _)) = compose::load_compose_file(&release) {
                            let envs = self.env_pairs(app_id, false)?;
                            let cancel = CancelToken::new();
                            let _ = compose::compose_down(
                                app.runtime,
                                &release,
                                &file,
                                &format!("lithium-{app_id}"),
                                &envs,
                                Duration::from_secs(120),
                                &cancel,
                                &logs,
                            );
                        }
                    }
                }
            }
            _ => {
                let provider = self.runtimes.provider(app.runtime);
                provider.remove(app_id).map_err(LithiumError::from)?;
            }
        }
        if app.runtime == RuntimeKind::Systemd {
            let ops = self.runtimes.ops();
            if let Err(error) = ops.remove_app_env(app_id) {
                logs.warn(format!("cannot remove environment file: {error}"));
            }
            if let Err(error) = ops.remove_app_user(app_id) {
                logs.warn(format!("cannot remove application user: {error}"));
            }
        }
        Ok(())
    }

    /// Read a bounded tail of a deployment log.
    pub fn deployment_log_tail(&self, deployment_id: &str, max_bytes: u64) -> Result<String> {
        self.db.get_deployment(deployment_id)?;
        read_log_tail(&self.paths.deployment_log(deployment_id), max_bytes)
    }

    /// Build runtime configuration for a stored application without deploying.
    pub fn describe_plan(
        &self,
        app: &Application,
        repo_dir: Option<&Path>,
        deployment_id: &str,
    ) -> Result<DeploymentPlan> {
        plan_deployment(app, repo_dir, deployment_id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LifecycleAction {
    Start,
    Stop,
    Restart,
}

impl LifecycleAction {
    fn verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
        }
    }
}

fn escape_systemd_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out
}

fn write_secret_file(path: &Path, content: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&temp, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
    }
    std::fs::rename(&temp, path)?;
    Ok(())
}

fn systemd_user_scope_available() -> bool {
    if !cfg!(target_os = "linux") {
        return false;
    }
    let has_binary =
        Path::new("/usr/bin/systemd-run").exists() || Path::new("/bin/systemd-run").exists();
    if !has_binary {
        return false;
    }
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => Path::new(&dir).join("systemd").exists(),
        None => false,
    }
}

fn sleep_cancellable(cancel: &CancelToken, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        if cancel.is_cancelled() {
            return;
        }
        std::thread::sleep(
            Duration::from_millis(50).min(deadline.saturating_duration_since(Instant::now())),
        );
    }
}

fn probe_tcp(port: u16, timeout: Duration) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    TcpStream::connect_timeout(&addr, timeout).is_ok()
}

fn probe_http(port: u16, path: &str, timeout: Duration) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, timeout) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nUser-Agent: lithium-healthcheck\r\n\r\n"
    );
    if std::io::Write::write_all(&mut stream, request.as_bytes()).is_err() {
        return false;
    }
    let mut first_line = String::new();
    let mut buf = [0u8; 128];
    let mut read = 0usize;
    while read < buf.len() {
        match stream.read(&mut buf[read..]) {
            Ok(0) => break,
            Ok(n) => {
                read += n;
                if buf[..read].contains(&b'\n') {
                    break;
                }
            }
            Err(_) => return false,
        }
    }
    first_line.push_str(&String::from_utf8_lossy(&buf[..read]));
    let Some(line) = first_line.lines().next() else {
        return false;
    };
    let Some(code) = line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
    else {
        return false;
    };
    (200..400).contains(&code)
}

/// Read deployment log file path helper for callers that need it.
pub fn deployment_log_path(paths: &LithiumPaths, deployment_id: &str) -> PathBuf {
    paths.deployment_log(deployment_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lithium_core::model::{ApplicationInput, EnvScope};
    use lithium_privd::MockOps;

    struct TestEnv {
        root: PathBuf,
        engine: Arc<DeploymentEngine>,
        ops: Arc<MockOps>,
        paths: LithiumPaths,
    }

    impl TestEnv {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("lithium-engine-{}", uuid::Uuid::new_v4()));
            let paths = LithiumPaths::new(root.join("data"), root.join("etc"), root.join("run"));
            paths.ensure_base_dirs().unwrap();
            let db = Arc::new(Database::open(paths.database_file()).unwrap());
            let ops = Arc::new(MockOps::new());
            let runtimes = Arc::new(RuntimeRegistry::new(ops.clone()));
            let caddy = CaddyManager::new(
                lithium_core::config::CaddyConfig::default(),
                ops.clone(),
                paths.run_dir.clone(),
            );
            let config = EngineConfig {
                git_path: "git".into(),
                railpack_path: "railpack".into(),
                build_concurrency: 1,
                build_memory_mb: 512,
                build_cpu_quota_percent: 100,
                build_timeout_secs: 60,
                build_min_free_memory_mb: 0,
                build_min_free_disk_mb: 0,
            };
            let engine = DeploymentEngine::new(db, paths.clone(), config, runtimes, caddy);
            Self {
                root,
                engine,
                ops,
                paths,
            }
        }

        fn create_native_app(&self, id: &str, input: &ApplicationInput) -> Application {
            let app = self.engine.db.create_application(id, input).unwrap();
            for var in self.engine.db.list_env_vars(id).unwrap() {
                assert!(var.key.len() < 128);
            }
            app
        }
    }

    impl Drop for TestEnv {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn native_input(command: &str) -> ApplicationInput {
        ApplicationInput {
            name: "Demo".into(),
            repo_url: None,
            build: lithium_core::model::BuildConfig {
                start_command: Some(command.into()),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn started_workers_process_queued_deployments() {
        let env = TestEnv::new();
        env.create_native_app("demo", &native_input("sleep 3600"));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime");
        runtime.block_on(async {
            env.engine.start_workers();
            let deployment = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
            let deadline = std::time::Instant::now() + Duration::from_secs(15);
            loop {
                let stored = env.engine.db.get_deployment(&deployment.id).unwrap();
                if matches!(
                    stored.state,
                    DeploymentState::Successful
                        | DeploymentState::Failed
                        | DeploymentState::Cancelled
                ) {
                    assert_eq!(
                        stored.state,
                        DeploymentState::Successful,
                        "{:?}",
                        stored.error
                    );
                    break;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "deployment worker did not process the queued deployment"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
    }

    #[test]
    fn native_deployment_succeeds_and_switches_current() {
        let env = TestEnv::new();
        env.create_native_app("demo", &native_input("sleep 3600"));
        let deployment = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        env.engine.execute_deployment(&deployment.id).unwrap();
        let stored = env.engine.db.get_deployment(&deployment.id).unwrap();
        assert_eq!(
            stored.state,
            DeploymentState::Successful,
            "{:?}",
            stored.error
        );
        assert!(env
            .ops
            .installed_unit("demo")
            .unwrap()
            .contains("ExecStart=/bin/sh -c \"sleep 3600\""));
        assert!(env.paths.app_current("demo").exists());
        let log = env
            .engine
            .deployment_log_tail(&deployment.id, 64 * 1024)
            .unwrap();
        assert!(log.contains("State: Successful"));
        assert!(log.contains("No health check configured"));
        let app = env.engine.db.get_application("demo").unwrap();
        assert!(app.last_deployed_at.is_some());
    }

    #[test]
    fn redeploy_restarts_running_native_application() {
        let env = TestEnv::new();
        env.create_native_app("demo", &native_input("sleep 1"));
        let first = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        env.engine.execute_deployment(&first.id).unwrap();
        assert_eq!(env.ops.restart_count("demo"), 0);

        let input = native_input("sleep 2");
        env.engine.db.update_application("demo", &input).unwrap();
        let second = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        env.engine.execute_deployment(&second.id).unwrap();
        let stored = env.engine.db.get_deployment(&second.id).unwrap();
        assert_eq!(
            stored.state,
            DeploymentState::Successful,
            "{:?}",
            stored.error
        );
        assert_eq!(
            env.ops.restart_count("demo"),
            1,
            "a redeployed running native application must be restarted to activate the new release"
        );
    }

    #[test]
    fn concurrent_deployment_for_same_app_is_rejected() {
        let env = TestEnv::new();
        env.create_native_app("demo", &native_input("sleep 1"));
        let first = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        assert!(matches!(
            env.engine.enqueue("demo", Trigger::Manual, "test"),
            Err(LithiumError::Conflict(_))
        ));
        env.engine.execute_deployment(&first.id).unwrap();
        // After completion a new deployment is accepted.
        let second = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        env.engine.execute_deployment(&second.id).unwrap();
        assert_eq!(
            env.engine.db.get_deployment(&second.id).unwrap().state,
            DeploymentState::Successful
        );
    }

    #[test]
    fn failed_start_marks_deployment_failed_and_keeps_previous() {
        let env = TestEnv::new();
        env.create_native_app("demo", &native_input("sleep 1"));
        let first = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        env.engine.execute_deployment(&first.id).unwrap();
        assert_eq!(
            env.engine.db.get_deployment(&first.id).unwrap().state,
            DeploymentState::Successful
        );

        // Simulate the next deployment failing to become active.
        let deployment = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        // Mark the mock unit as failed before execution by removing it from the mock? Instead
        // use a health check that cannot pass by pointing at an unused port.
        let app = env.engine.db.get_application("demo").unwrap();
        let mut input = native_input("sleep 1");
        input.port = Some(1);
        input.health = lithium_core::model::HealthConfig {
            http_path: Some("/health".into()),
            tcp_port: Some(1),
            timeout_secs: 1,
            interval_secs: 1,
            retries: 1,
            start_period_secs: 0,
        };
        let _ = app;
        env.engine.db.update_application("demo", &input).unwrap();
        env.engine.execute_deployment(&deployment.id).unwrap();
        let stored = env.engine.db.get_deployment(&deployment.id).unwrap();
        assert_eq!(stored.state, DeploymentState::Failed);
        let error = stored.error.unwrap_or_default();
        assert!(error.contains("health check failed"), "{error}");
        assert!(
            error.contains(&format!("rolled back to deployment {}", first.id)),
            "{error}"
        );
        // Previous release remains current and was restarted into the running app.
        let latest_ok = env
            .engine
            .db
            .latest_successful_deployment("demo", None)
            .unwrap()
            .unwrap();
        assert_eq!(latest_ok.id, first.id);
        assert_eq!(
            env.ops.restart_count("demo"),
            2,
            "the failed deployment and the rollback must each restart the native app"
        );
    }

    #[test]
    fn rollback_creates_new_successful_deployment() {
        let env = TestEnv::new();
        env.create_native_app("demo", &native_input("sleep 1"));
        let first = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        env.engine.execute_deployment(&first.id).unwrap();

        let mut input = native_input("sleep 2");
        env.engine.db.update_application("demo", &input).unwrap();
        let second = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        env.engine.execute_deployment(&second.id).unwrap();
        assert_eq!(
            env.engine.db.get_deployment(&second.id).unwrap().state,
            DeploymentState::Successful
        );

        // Change the app config again but roll back to the first successful deployment.
        input.build.start_command = Some("sleep 3".into());
        env.engine.db.update_application("demo", &input).unwrap();
        let rollback = env.engine.rollback("demo", &first.id, "test").unwrap();
        env.engine.execute_deployment(&rollback.id).unwrap();
        let stored = env.engine.db.get_deployment(&rollback.id).unwrap();
        assert_eq!(
            stored.state,
            DeploymentState::Successful,
            "{:?}",
            stored.error
        );
        assert_eq!(
            stored.previous_deployment_id.as_deref(),
            Some(first.id.as_str())
        );
        let unit = env.ops.installed_unit("demo").unwrap();
        assert!(unit.contains("ExecStart=/bin/sh -c \"sleep 1\""), "{unit}");
        assert_eq!(
            env.ops.restart_count("demo"),
            2,
            "the second deployment and the rollback must each restart the native app"
        );
    }

    #[test]
    fn static_deployment_serves_release_without_process() {
        let env = TestEnv::new();
        let root = env.root.join("static-repo");
        std::fs::create_dir_all(root.join("dist")).unwrap();
        std::fs::write(root.join("dist").join("index.html"), "<h1>Static</h1>").unwrap();
        let mut input = ApplicationInput {
            name: "Site".into(),
            repo_url: Some("https://github.com/example/site.git".into()),
            build_strategy: lithium_core::model::BuildStrategy::Static,
            ..Default::default()
        };
        input.build.output_dir = Some("dist".into());
        // Create the application and simulate a deployment whose checkout is present.
        env.create_native_app("site", &input);
        let deployment = env
            .engine
            .db
            .create_deployment("site", Trigger::Manual, None)
            .unwrap();
        // Prepare a release directly from the static directory.
        let release = env.paths.app_release_dir("site", &deployment.id);
        copy_tree(&root.join("dist"), &release).unwrap();
        env.engine
            .db
            .update_deployment_execution(
                &deployment.id,
                None,
                Some(&release.display().to_string()),
                None,
                None,
            )
            .unwrap();
        env.engine
            .db
            .set_deployment_state(&deployment.id, DeploymentState::Deploying)
            .unwrap();
        // Execute only the deploy tail by using a fresh synthetic deployment path.
        let app = env.engine.db.get_application("site").unwrap();
        let logs = LogSink::create(&env.root.join("op.log"), 1024 * 1024).unwrap();
        let mut dep = env.engine.db.get_deployment(&deployment.id).unwrap();
        env.engine.verify_static_release(&app, &release).unwrap();
        switch_current(&env.paths.app_current("site"), &release).unwrap();
        env.engine
            .finish_terminal(&mut dep, DeploymentState::Successful, None, &logs)
            .unwrap();
        assert!(env.paths.app_current("site").join("index.html").exists());
        assert!(!env.ops.installed_unit("site").is_some());
        assert_eq!(
            env.engine.status_for_application("site").unwrap().state,
            Some(RuntimeState::Running)
        );
    }

    #[test]
    fn stop_start_restart_lifecycle_uses_runtime() {
        let env = TestEnv::new();
        env.create_native_app("demo", &native_input("sleep 1"));
        let deployment = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        env.engine.execute_deployment(&deployment.id).unwrap();
        let status = env.engine.stop_application("demo").unwrap();
        assert_eq!(status.state, Some(RuntimeState::Stopped));
        let status = env.engine.start_application("demo").unwrap();
        assert_eq!(status.state, Some(RuntimeState::Running));
        let status = env.engine.restart_application("demo").unwrap();
        assert_eq!(status.state, Some(RuntimeState::Running));
    }

    #[test]
    fn environment_variables_are_written_without_logging_values() {
        let env = TestEnv::new();
        env.create_native_app("demo", &native_input("sleep 1"));
        env.engine
            .db
            .upsert_env_var(
                "demo",
                "DATABASE_URL",
                "postgres://user:secret@db/app",
                true,
                EnvScope::Both,
            )
            .unwrap();
        let deployment = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        env.engine.execute_deployment(&deployment.id).unwrap();
        let content = std::fs::read_to_string(env.paths.app_env_file("demo")).unwrap();
        assert!(content.contains("DATABASE_URL=\"postgres://user:secret@db/app\""));
        let logged = env.ops.env_content("demo").unwrap();
        assert!(logged.contains("DATABASE_URL"));
        let log = env
            .engine
            .deployment_log_tail(&deployment.id, 64 * 1024)
            .unwrap();
        assert!(!log.contains("secret@db"));
    }

    #[test]
    fn cancel_marks_queued_deployment_cancelled() {
        let env = TestEnv::new();
        env.create_native_app("demo", &native_input("sleep 1"));
        let deployment = env.engine.enqueue("demo", Trigger::Manual, "test").unwrap();
        env.engine.cancel_deployment(&deployment.id).unwrap();
        env.engine.execute_deployment(&deployment.id).unwrap();
        let stored = env.engine.db.get_deployment(&deployment.id).unwrap();
        assert_eq!(stored.state, DeploymentState::Cancelled);
    }

    #[test]
    fn interrupted_deployments_are_recovered_on_restart() {
        let env = TestEnv::new();
        env.create_native_app("demo", &native_input("sleep 1"));
        let deployment = env
            .engine
            .db
            .create_deployment("demo", Trigger::Manual, None)
            .unwrap();
        env.engine
            .db
            .set_deployment_state(&deployment.id, DeploymentState::Building)
            .unwrap();
        let recovered = env.engine.recover_after_restart().unwrap();
        assert_eq!(recovered, 1);
        let stored = env.engine.db.get_deployment(&deployment.id).unwrap();
        assert_eq!(stored.state, DeploymentState::Failed);
        assert!(stored.finished_at.is_some());
    }

    #[test]
    fn native_build_command_runs_and_release_contains_output() {
        let env = TestEnv::new();
        let repo = env.root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("source.txt"), "source").unwrap();
        let mut input = native_input("./server");
        input.repo_url = Some("https://github.com/example/app.git".into());
        // Configure an explicit build command that generates an artifact in the
        // build source directory. Build commands run through the shell.
        input.build.build_command = Some("echo built > app.bin".to_string());
        env.create_native_app("demo", &input);
        // Simulate an already checked-out repository by using the engine's git checkout
        // would require network, so run a deployment with a local bare repo through the
        // GitClient is covered in the git module tests. Here we verify the build phase
        // releases work through a normal deploy with no repository.
        let app = env.engine.db.get_application("demo").unwrap();
        let plan = env.engine.describe_plan(&app, None, "dep").unwrap();
        assert_eq!(plan.start_command.as_deref(), Some("./server"));
        let logs = LogSink::create(&env.root.join("build.log"), 1024 * 1024).unwrap();
        let cancel = CancelToken::new();
        let release = env.root.join("manual-release");
        let request = BuildRequest {
            app: &app,
            deployment_id: "dep",
            plan: &plan,
            repo_dir: Some(&repo),
            work_dir: &env.root.join("work"),
            release_dir: &release,
            build_env: &[],
            cache_dir: &env.root.join("cache"),
            railpack_path: "railpack",
            logs: &logs,
            cancel: &cancel,
            memory_mb: 512,
            cpu_quota_percent: 100,
            timeout_secs: 30,
            use_systemd_scope: false,
        };
        // No repository means the plan has a start command but no build command; the
        // builder creates an empty release.
        let artifacts = builder::build(&request).unwrap();
        let release = artifacts.release_dir.unwrap();
        assert!(release.exists());
        assert!(release.join("app.bin").exists());
    }
}

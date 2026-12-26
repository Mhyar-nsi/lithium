//! lithiumd: Lithium control-plane daemon.
//!
//! One lightweight process serves the dashboard, exposes the JSON API, manages
//! deployments and coordinates runtime adapters through a restricted helper.

pub mod api;
pub mod auth;
pub mod forms;
pub mod state;
pub mod views;
pub mod views_pages;
pub mod web;
pub mod webhooks;

use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::DefaultBodyLimit;
use axum::extract::Request;
use axum::http::{header, HeaderValue};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use lithium_build::DeploymentEngine;
use lithium_core::config::DaemonConfig;
use lithium_core::{LithiumError, Result};
use lithium_db::Database;
use lithium_privd::SharedOps;
#[cfg(unix)]
use tracing_subscriber::EnvFilter;

use crate::state::{AppState, LoginLimiter};

/// Build the shared application state for a configuration and database.
pub fn build_state(
    config: DaemonConfig,
    db: Arc<Database>,
    ops: SharedOps,
    cli_token: String,
) -> Result<AppState> {
    let paths = config.paths();
    let engine = DeploymentEngine::from_config(&config, db.clone(), ops.clone());
    Ok(AppState {
        db,
        engine,
        config: Arc::new(config),
        ops,
        paths,
        login_limiter: Arc::new(LoginLimiter::new()),
        cli_token: Arc::new(cli_token),
        started_at: Instant::now(),
        request_counter: Arc::new(AtomicU64::new(0)),
    })
}

/// Security headers applied to every response.
async fn security_headers(request: Request, next: Next) -> Response {
    let is_https = request
        .headers()
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.eq_ignore_ascii_case("https"))
        .unwrap_or(false);
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; connect-src 'self'; font-src 'self'; object-src 'none'; base-uri 'self'; form-action 'self'; frame-ancestors 'none'",
        ),
    );
    headers.insert(
        header::HeaderName::from_static("permissions-policy"),
        HeaderValue::from_static("camera=(), microphone=(), geolocation=()"),
    );
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    if is_https {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000; includeSubDomains"),
        );
    }
    response
}

/// Build the complete HTTP router.
pub fn build_router(state: AppState) -> Router {
    let body_limit = state.config.max_body_bytes;
    Router::new()
        .route("/healthz", get(web::healthz))
        .route("/static/css/app.css", get(web::css_asset))
        .route("/static/js/app.js", get(web::js_asset))
        .route("/setup", get(web::setup_page).post(web::setup_submit))
        .route("/login", get(web::login_page).post(web::login_submit))
        .route("/logout", post(web::logout))
        .route("/", get(web::overview))
        .route("/apps", get(web::apps).post(web::app_create))
        .route("/apps/new", get(web::app_new_page))
        .route("/apps/{id}", get(web::app_detail))
        .route(
            "/apps/{id}/edit",
            get(web::app_edit_page).post(web::app_edit_submit),
        )
        .route("/apps/{id}/delete", post(web::app_delete))
        .route("/apps/{id}/deploy", post(web::app_deploy))
        .route("/apps/{id}/start", post(web::app_start))
        .route("/apps/{id}/stop", post(web::app_stop))
        .route("/apps/{id}/restart", post(web::app_restart))
        .route("/apps/{id}/rollback", post(web::app_rollback))
        .route("/apps/{id}/env", post(web::env_add))
        .route("/apps/{id}/env/delete", post(web::env_delete))
        .route("/apps/{id}/domains", post(web::domain_add))
        .route("/domains/{id}/delete", post(web::domain_delete))
        .route("/apps/{id}/volumes", post(web::volume_add))
        .route(
            "/apps/{id}/volumes/{volume_id}/delete",
            post(web::volume_delete),
        )
        .route("/apps/{id}/webhook/rotate", post(web::webhook_rotate))
        .route("/deployments", get(web::deployments_page))
        .route("/deployments/{id}", get(web::deployment_detail))
        .route(
            "/deployments/{id}/logs/download",
            get(web::deployment_log_download),
        )
        .route("/deployments/{id}/cancel", post(web::deployment_cancel_web))
        .route("/deployments/{id}/stream", get(web::deployment_stream))
        .route("/servers", get(web::servers))
        .route("/domains", get(web::domains))
        .route("/guide", get(web::guide))
        .route("/settings", get(web::settings))
        .route("/settings/password", post(web::password_change))
        .route("/settings/backup", post(web::backup_create))
        .route("/webhooks/{app_id}", post(webhooks::receive))
        .merge(api::routes())
        .layer(DefaultBodyLimit::max(body_limit))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

#[cfg(unix)]
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

/// Run the daemon with the given optional configuration file path.
pub fn run(config_path: Option<PathBuf>) -> Result<()> {
    #[cfg(unix)]
    {
        run_unix(config_path)
    }
    #[cfg(not(unix))]
    {
        let _ = config_path;
        Err(LithiumError::Config(
            "lithiumd targets Linux with systemd; this platform is not supported".into(),
        ))
    }
}

#[cfg(unix)]
fn run_unix(config_path: Option<PathBuf>) -> Result<()> {
    let config = DaemonConfig::load(config_path.as_deref())?;
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(config.log.clone()));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .compact()
        .try_init();

    let paths = config.paths();
    paths.ensure_base_dirs()?;
    let db = Arc::new(Database::open_from_config(&config)?);
    db.integrity_check()?;
    tracing::info!(
        backend = db.backend_name(),
        target = %db.target(),
        "control-plane database ready"
    );
    let cli_token = auth::load_or_create_cli_token(&paths)?;
    let ops: SharedOps = Arc::new(lithium_privd::UnixClient::new(config.privd_socket()));

    web::cleanup_expired_sessions(&db);

    let address = config.socket_addr()?;
    let worker_threads = config.worker_threads;
    // Build the state once and use its engine everywhere. Creating a second
    // engine for recovery/workers would leave the engine in AppState (which
    // API requests enqueue on) without a receiver for its build queue.
    let state = build_state(config, db.clone(), ops, cli_token)?;
    let interrupted = state.engine.recover_after_restart()?;
    if interrupted > 0 {
        tracing::warn!(
            interrupted,
            "deployments interrupted by the previous shutdown were marked as failed"
        );
    }

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(worker_threads)
        .enable_all()
        .thread_name("lithiumd")
        .build()
        .map_err(|e| LithiumError::Internal(format!("cannot start runtime: {e}")))?;

    runtime.block_on(async move {
        state.engine.start_workers();
        let listener = tokio::net::TcpListener::bind(address)
            .await
            .map_err(|e| LithiumError::Config(format!("cannot listen on {address}: {e}")))?;
        tracing::info!(
            %address,
            version = env!("CARGO_PKG_VERSION"),
            "lithiumd is listening"
        );
        let app = build_router(state);
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
            .map_err(|e| LithiumError::Internal(format!("server error: {e}")))?;
        tracing::info!("shutting down; checkpointing database");
        if let Err(error) = db.checkpoint() {
            tracing::warn!(%error, "database checkpoint failed during shutdown");
        }
        db.close_readers();
        Ok(())
    })
}

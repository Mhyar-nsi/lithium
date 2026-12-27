//! JSON management API (`/api/v1`).

use std::collections::HashMap;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use lithium_core::model::{ApplicationInput, EnvScope, Trigger};
use lithium_core::resource::host_snapshot;
use lithium_core::validation::{
    validate_app_id, validate_application_input, validate_env_key, validate_env_value,
    validate_hostname, validate_mount_path, validate_volume_name,
};
use lithium_core::{LithiumError, Result};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::auth::{self, AuthContext};
use crate::forms::{JsonDomainInput, JsonEnvInput, JsonRollbackInput, JsonVolumeInput};
use crate::state::AppState;

/// API error wrapper with safe JSON error responses.
pub struct ApiError(pub LithiumError);

impl From<LithiumError> for ApiError {
    fn from(error: LithiumError) -> Self {
        Self(error)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status =
            StatusCode::from_u16(self.0.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let message = match &self.0 {
            LithiumError::Internal(_) => "internal server error".to_string(),
            other => other.to_string(),
        };
        (
            status,
            Json(json!({
                "error": {
                    "code": self.0.code(),
                    "message": message,
                }
            })),
        )
            .into_response()
    }
}

fn api_auth(state: &AppState, headers: &HeaderMap) -> std::result::Result<AuthContext, ApiError> {
    let ctx = auth::authenticate(state, headers)?;
    auth::verify_csrf(&ctx, auth::csrf_from_headers(headers).as_deref())?;
    Ok(ctx)
}

fn audit(state: &AppState, ctx: &AuthContext, action: &str, detail: &str) {
    if let Err(error) = state.db.add_audit(&ctx.actor, action, detail) {
        tracing::warn!(%error, "cannot write audit event");
    }
}

async fn blocking<T, F>(f: F) -> std::result::Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T> + Send + 'static,
{
    match tokio::task::spawn_blocking(f).await {
        Ok(result) => result.map_err(ApiError::from),
        Err(error) => Err(ApiError(LithiumError::Internal(error.to_string()))),
    }
}

fn generate_app_id(state: &AppState, name: &str) -> Result<String> {
    let base = lithium_core::validation::slugify(name);
    let mut candidate = base.clone();
    for attempt in 1..=100 {
        if !state.db.application_exists(&candidate)? {
            validate_app_id(&candidate)?;
            return Ok(candidate);
        }
        candidate = format!("{base}-{attempt}");
        if candidate.len() > 40 {
            candidate.truncate(40);
            while candidate.ends_with('-') {
                candidate.pop();
            }
        }
    }
    Err(LithiumError::Conflict(
        "could not generate a unique application identifier".into(),
    ))
}

fn mask_env(var: &lithium_core::model::EnvVar) -> Value {
    json!({
        "id": var.id,
        "app_id": var.app_id,
        "key": var.key,
        "value": if var.is_secret { Value::Null } else { json!(var.value) },
        "is_secret": var.is_secret,
        "scope": var.scope.as_str(),
    })
}

// ---------------------------------------------------------------------------
// System
// ---------------------------------------------------------------------------

async fn system(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    let st = state.clone();
    let value = blocking(move || -> Result<Value> {
        let snapshot = host_snapshot();
        let runtimes = st.engine.runtimes().detect_all();
        let privd = st
            .ops
            .ping()
            .map(|version| json!({"ok": true, "version": version}))
            .unwrap_or_else(|e| json!({"ok": false, "error": e.to_string()}));
        let memory = json!({
            "total_kb": snapshot.total_memory_kb,
            "available_kb": snapshot.available_memory_kb,
            "used_kb": snapshot.memory_used_kb,
        });
        Ok(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "host": {
                "hostname": snapshot.hostname,
                "os": snapshot.os,
                "kernel": snapshot.kernel,
                "arch": snapshot.arch,
                "cpus": snapshot.cpu_count,
                "cgroup": snapshot.cgroup.map(|c| c.label()),
                "load_average": snapshot.load_average,
                "uptime_secs": snapshot.uptime_secs,
                "memory": memory,
                "data_free_mb": lithium_core::resource::free_disk_mb(&st.paths.data_dir),
            },
            "runtimes": runtimes,
            "caddy": {"enabled": st.engine.caddy_enabled()},
            "privileged_helper": privd,
            "config": {
                "bind": st.config.bind,
                "worker_threads": st.config.worker_threads,
                "build_concurrency": st.config.build_concurrency,
                "build_memory_mb": st.config.build_memory_mb,
                "build_cpu_quota_percent": st.config.build_cpu_quota_percent,
                "build_timeout_secs": st.config.build_timeout_secs,
            },
        }))
    })
    .await?;
    Ok(Json(value))
}

// ---------------------------------------------------------------------------
// Applications
// ---------------------------------------------------------------------------

async fn list_apps(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    let apps = state.db.list_applications()?;
    Ok(Json(json!({ "applications": apps })))
}

async fn create_app(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(input): Json<ApplicationInput>,
) -> std::result::Result<Response, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    validate_application_input(&input)?;
    let id = generate_app_id(&state, &input.name)?;
    let app = state.db.create_application(&id, &input)?;
    let webhook_secret = state.db.ensure_webhook_secret(&app.id)?;
    audit(&state, &ctx, "app.create", &format!("app={}", app.id));
    Ok((
        StatusCode::CREATED,
        Json(json!({ "application": app, "webhook_secret": webhook_secret })),
    )
        .into_response())
}

async fn get_app(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    let app = state.db.get_application(&id)?;
    let domains = state.db.list_domains(Some(&id))?;
    let volumes = state.db.list_volumes(&id)?;
    let latest = state.db.latest_deployment(&id)?;
    let env: Vec<Value> = state.db.list_env_vars(&id)?.iter().map(mask_env).collect();
    let webhook_secret = state.db.ensure_webhook_secret(&id)?;
    Ok(Json(json!({
        "application": app,
        "domains": domains,
        "volumes": volumes,
        "env": env,
        "latest_deployment": latest,
        "webhook_secret": webhook_secret,
    })))
}

async fn update_app(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(input): Json<ApplicationInput>,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    validate_application_input(&input)?;
    let app = state.db.update_application(&id, &input)?;
    if let Err(error) = state.engine.set_application_enabled(&id, app.enabled) {
        tracing::warn!(%error, app = %id, "cannot apply enabled state to application runtime");
    }
    audit(&state, &ctx, "app.update", &format!("app={id}"));
    Ok(Json(json!({ "application": app })))
}

async fn delete_app(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    let st = state.clone();
    let app_id = id.clone();
    blocking(move || st.engine.delete_application(&app_id)).await?;
    audit(
        &state,
        &ctx,
        "app.delete",
        &format!("app={id} (persistent data kept)"),
    );
    Ok(Json(
        json!({ "deleted": id, "persistent_data_preserved": true }),
    ))
}

async fn deploy_app(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Response, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    let deployment = state.engine.enqueue(&id, Trigger::Manual, &ctx.actor)?;
    audit(
        &state,
        &ctx,
        "deployment.queued",
        &format!("app={id} deployment={}", deployment.id),
    );
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "deployment": deployment })),
    )
        .into_response())
}

async fn rollback_app(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(input): Json<JsonRollbackInput>,
) -> std::result::Result<Response, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    let deployment = state
        .engine
        .rollback(&id, &input.deployment_id, &ctx.actor)?;
    audit(
        &state,
        &ctx,
        "app.rollback",
        &format!("app={id} target={}", input.deployment_id),
    );
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({ "deployment": deployment })),
    )
        .into_response())
}

async fn app_action(
    state: &AppState,
    ctx: &AuthContext,
    id: &str,
    action: &str,
) -> std::result::Result<Json<Value>, ApiError> {
    let st = state.clone();
    let app_id = id.to_string();
    let action_owned = action.to_string();
    let status = blocking(move || match action_owned.as_str() {
        "start" => st.engine.start_application(&app_id),
        "stop" => st.engine.stop_application(&app_id),
        "restart" => st.engine.restart_application(&app_id),
        _ => Err(LithiumError::Invalid("unknown action".into())),
    })
    .await?;
    audit(state, ctx, &format!("app.{action}"), &format!("app={id}"));
    Ok(Json(json!({ "status": status })))
}

async fn start_app(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    app_action(&state, &ctx, &id, "start").await
}

async fn stop_app(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    app_action(&state, &ctx, &id, "stop").await
}

async fn restart_app(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    app_action(&state, &ctx, &id, "restart").await
}

async fn app_status(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    let st = state.clone();
    let app_id = id.clone();
    let status = blocking(move || st.engine.status_for_application(&app_id)).await?;
    Ok(Json(json!({ "app_id": id, "status": status })))
}

async fn app_logs(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    let lines = query
        .get("lines")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(200)
        .clamp(1, 2000);
    let st = state.clone();
    let app_id = id.clone();
    let logs = blocking(move || st.engine.app_logs(&app_id, lines)).await?;
    Ok(Json(json!({ "app_id": id, "lines": lines, "logs": logs })))
}

// ---------------------------------------------------------------------------
// Environment variables
// ---------------------------------------------------------------------------

async fn list_env(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    state.db.get_application(&id)?;
    let vars: Vec<Value> = state.db.list_env_vars(&id)?.iter().map(mask_env).collect();
    Ok(Json(json!({ "env": vars })))
}

async fn upsert_env(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(input): Json<JsonEnvInput>,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    state.db.get_application(&id)?;
    let key = input.key.trim().to_string();
    validate_env_key(&key)?;
    validate_env_value(&input.value)?;
    let scope = EnvScope::parse(input.scope.trim()).unwrap_or_default();
    let var = state
        .db
        .upsert_env_var(&id, &key, &input.value, input.is_secret, scope)?;
    audit(&state, &ctx, "env.set", &format!("app={id} key={key}"));
    Ok(Json(json!({ "env": mask_env(&var) })))
}

async fn delete_env(
    State(state): State<AppState>,
    AxumPath((id, key)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    state.db.delete_env_var(&id, &key)?;
    audit(&state, &ctx, "env.delete", &format!("app={id} key={key}"));
    Ok(Json(json!({ "deleted": key })))
}

// ---------------------------------------------------------------------------
// Domains
// ---------------------------------------------------------------------------

async fn list_domains(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    state.db.get_application(&id)?;
    Ok(Json(
        json!({ "domains": state.db.list_domains(Some(&id))? }),
    ))
}

async fn add_domain(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(input): Json<JsonDomainInput>,
) -> std::result::Result<Response, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    let app = state.db.get_application(&id)?;
    let hostname = validate_hostname(&input.hostname)?;
    let port = input.port.unwrap_or_else(|| app.port.unwrap_or(80));
    if port == 0 {
        return Err(ApiError(LithiumError::Invalid(
            "port must be between 1 and 65535".into(),
        )));
    }
    let https = input.https.unwrap_or(true);
    let st = state.clone();
    let app_id = id.clone();
    let domain = blocking(move || -> Result<lithium_core::model::Domain> {
        let domain = st.db.create_domain(&app_id, &hostname, port, https)?;
        if st.engine.caddy_enabled() {
            if let Err(error) = st.engine.refresh_proxy() {
                let _ = st.db.delete_domain(&domain.id);
                return Err(LithiumError::Invalid(format!(
                    "Caddy rejected the new configuration; the domain was not added: {error}"
                )));
            }
        }
        Ok(domain)
    })
    .await?;
    audit(
        &state,
        &ctx,
        "domain.add",
        &format!("app={id} host={}", domain.hostname),
    );
    Ok((StatusCode::CREATED, Json(json!({ "domain": domain }))).into_response())
}

async fn delete_domain(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    let st = state.clone();
    let domain = blocking(move || -> Result<lithium_core::model::Domain> {
        let domain = st.db.delete_domain(&id)?;
        if st.engine.caddy_enabled() {
            st.engine.refresh_proxy().map_err(|e| {
                LithiumError::Runtime(format!("domain removed, but Caddy reload failed: {e}"))
            })?;
        }
        Ok(domain)
    })
    .await?;
    audit(
        &state,
        &ctx,
        "domain.delete",
        &format!("host={}", domain.hostname),
    );
    Ok(Json(json!({ "deleted": domain.hostname })))
}

// ---------------------------------------------------------------------------
// Volumes
// ---------------------------------------------------------------------------

async fn list_volumes(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    state.db.get_application(&id)?;
    Ok(Json(json!({ "volumes": state.db.list_volumes(&id)? })))
}

async fn add_volume(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Json(input): Json<JsonVolumeInput>,
) -> std::result::Result<Response, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    state.db.get_application(&id)?;
    validate_volume_name(input.name.trim())?;
    validate_mount_path(input.mount_path.trim())?;
    let volume = state
        .db
        .create_volume(&id, input.name.trim(), input.mount_path.trim())?;
    audit(
        &state,
        &ctx,
        "volume.add",
        &format!("app={id} name={}", volume.name),
    );
    Ok((StatusCode::CREATED, Json(json!({ "volume": volume }))).into_response())
}

async fn delete_volume(
    State(state): State<AppState>,
    AxumPath((id, volume_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    let volume = state.db.delete_volume(&id, &volume_id)?;
    audit(
        &state,
        &ctx,
        "volume.delete",
        &format!("app={id} name={}", volume.name),
    );
    Ok(Json(
        json!({ "deleted": volume.name, "data_preserved": true }),
    ))
}

// ---------------------------------------------------------------------------
// Deployments
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct DeploymentQuery {
    app_id: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

async fn list_deployments(
    State(state): State<AppState>,
    Query(query): Query<DeploymentQuery>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    let limit = query.limit.unwrap_or(25).clamp(1, 200);
    let offset = query.offset.unwrap_or(0);
    let deployments = state
        .db
        .list_deployments(query.app_id.as_deref(), limit, offset)?;
    let total = state.db.count_deployments(query.app_id.as_deref())?;
    Ok(Json(
        json!({ "deployments": deployments, "total": total, "limit": limit, "offset": offset }),
    ))
}

async fn get_deployment(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    let deployment = state.db.get_deployment(&id)?;
    let log = state
        .engine
        .deployment_log_tail(&id, 128 * 1024)
        .unwrap_or_default();
    Ok(Json(json!({ "deployment": deployment, "log": log })))
}

async fn cancel_deployment(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    state.engine.cancel_deployment(&id)?;
    audit(
        &state,
        &ctx,
        "deployment.cancel",
        &format!("deployment={id}"),
    );
    Ok(Json(
        json!({ "status": "cancellation_requested", "deployment_id": id }),
    ))
}

async fn deployment_logs(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    let tail = query
        .get("tail")
        .and_then(|v| v.parse::<u64>().ok())
        .unwrap_or(128 * 1024)
        .clamp(1024, 8 * 1024 * 1024);
    let text = state.engine.deployment_log_tail(&id, tail)?;
    Ok(Json(json!({ "deployment_id": id, "log": text })))
}

// ---------------------------------------------------------------------------
// Backups, audit, webhooks
// ---------------------------------------------------------------------------

async fn create_backup(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> std::result::Result<Response, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    let st = state.clone();
    let path = blocking(move || -> Result<String> {
        std::fs::create_dir_all(st.paths.backups_dir())?;
        let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S%.3f");
        let destination = st
            .paths
            .backups_dir()
            .join(format!("lithium-{stamp}.{}", st.db.backup_extension()));
        st.db.backup_to(&destination)?;
        Ok(destination.display().to_string())
    })
    .await?;
    audit(&state, &ctx, "backup.create", &path);
    Ok((StatusCode::CREATED, Json(json!({ "path": path }))).into_response())
}

async fn list_audit(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    let limit = query
        .get("limit")
        .and_then(|v| v.parse::<u32>().ok())
        .unwrap_or(100)
        .clamp(1, 500);
    let entries: Vec<Value> = state
        .db
        .list_audit(limit)?
        .into_iter()
        .map(|e| {
            json!({
                "id": e.id,
                "at": e.at,
                "actor": e.actor,
                "action": e.action,
                "detail": e.detail,
            })
        })
        .collect();
    Ok(Json(json!({ "events": entries })))
}

async fn get_webhook(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    api_auth(&state, &headers)?;
    state.db.get_application(&id)?;
    let secret = state.db.ensure_webhook_secret(&id)?;
    let url = match &state.config.public_url {
        Some(base) => format!("{}/webhooks/{}", base.trim_end_matches('/'), id),
        None => format!("/webhooks/{}", id),
    };
    Ok(Json(json!({ "url": url, "secret": secret })))
}

async fn rotate_webhook(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> std::result::Result<Json<Value>, ApiError> {
    let ctx = api_auth(&state, &headers)?;
    state.db.get_application(&id)?;
    let secret = state.db.rotate_webhook_secret(&id)?;
    audit(&state, &ctx, "webhook.rotate", &format!("app={id}"));
    Ok(Json(json!({ "secret": secret })))
}

/// Build the API router.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/v1/system", get(system))
        .route("/api/v1/apps", get(list_apps).post(create_app))
        .route(
            "/api/v1/apps/{id}",
            get(get_app).put(update_app).delete(delete_app),
        )
        .route("/api/v1/apps/{id}/deploy", post(deploy_app))
        .route("/api/v1/apps/{id}/start", post(start_app))
        .route("/api/v1/apps/{id}/stop", post(stop_app))
        .route("/api/v1/apps/{id}/restart", post(restart_app))
        .route("/api/v1/apps/{id}/rollback", post(rollback_app))
        .route("/api/v1/apps/{id}/status", get(app_status))
        .route("/api/v1/apps/{id}/logs", get(app_logs))
        .route("/api/v1/apps/{id}/env", get(list_env).post(upsert_env))
        .route("/api/v1/apps/{id}/env/{key}", delete(delete_env))
        .route(
            "/api/v1/apps/{id}/domains",
            get(list_domains).post(add_domain),
        )
        .route("/api/v1/domains/{id}", delete(delete_domain))
        .route(
            "/api/v1/apps/{id}/volumes",
            get(list_volumes).post(add_volume),
        )
        .route(
            "/api/v1/apps/{id}/volumes/{volume_id}",
            delete(delete_volume),
        )
        .route("/api/v1/apps/{id}/webhook", get(get_webhook))
        .route("/api/v1/apps/{id}/webhook/rotate", post(rotate_webhook))
        .route("/api/v1/deployments", get(list_deployments))
        .route("/api/v1/deployments/{id}", get(get_deployment))
        .route("/api/v1/deployments/{id}/cancel", post(cancel_deployment))
        .route("/api/v1/deployments/{id}/logs", get(deployment_logs))
        .route("/api/v1/backups", post(create_backup))
        .route("/api/v1/audit", get(list_audit))
        .route("/health", get(health))
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

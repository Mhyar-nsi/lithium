//! HTML dashboard handlers.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use axum::extract::{Form, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Redirect, Response};
use chrono::Utc;
use lithium_core::model::{Application, Deployment, DeploymentState, Domain, Trigger, User};
use lithium_core::resource::{free_disk_mb, host_snapshot};
use lithium_core::validation::{
    validate_app_id, validate_env_key, validate_env_value, validate_hostname, validate_mount_path,
    validate_volume_name,
};
use lithium_core::{LithiumError, Result};
use lithium_runtime::types::{RuntimeState, RuntimeStatus};
use maud::Html as MaudHtml;
use tokio_stream::wrappers::ReceiverStream;

use crate::auth::{self, create_session, verify_csrf, AuthContext};
use crate::forms::{
    AppForm, CsrfForm, DomainForm, EnvForm, KeyForm, LoginForm, PasswordForm, RollbackForm,
    SetupForm, VolumeForm,
};
use crate::state::AppState;
use crate::views::{self, AppDetailData, AppView, DeploymentRow, DomainRow};

/// Authenticated dashboard session.
pub struct WebSession {
    pub user: User,
    pub csrf: String,
}

fn html_response(markup: MaudHtml) -> Response {
    Html(markup.into_string()).into_response()
}

fn page(session: &WebSession, title: &str, active: &str, content: MaudHtml) -> Response {
    html_response(views::render_page(
        title,
        active,
        &session.user,
        &session.csrf,
        content,
    ))
}

fn redirect(to: &str) -> Response {
    Redirect::to(to).into_response()
}

fn internal_error_response(message: &str) -> Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Html(format!(
            "<!doctype html><meta charset=\"utf-8\"><title>Error</title><p>{}</p>",
            escape_html(message)
        )),
    )
        .into_response()
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn urlencode(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn web_error(session: &WebSession, error: &LithiumError, back: &str) -> Response {
    let status =
        StatusCode::from_u16(error.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let title = match error.status_code() {
        400 => "Invalid request",
        401 => "Authentication required",
        403 => "Permission denied",
        404 => "Not found",
        409 => "Conflict",
        _ => "Operation failed",
    };
    let confirm = matches!(
        error,
        LithiumError::Runtime(_) | LithiumError::Build(_) | LithiumError::Privileged(_)
    );
    let markup = views::error_page(
        title,
        &error.to_string(),
        back,
        Some(&session.user),
        &session.csrf,
    );
    let _ = confirm;
    (status, Html(markup.into_string())).into_response()
}

async fn require_web(
    state: &AppState,
    headers: &HeaderMap,
) -> std::result::Result<WebSession, Response> {
    match state.db.has_any_user() {
        Ok(false) => return Err(redirect("/setup")),
        Ok(true) => {}
        Err(error) => return Err(internal_error_response(&error.to_string())),
    }
    match auth::authenticate(state, headers) {
        Ok(AuthContext {
            user: Some(user),
            csrf: Some(csrf),
            ..
        }) => Ok(WebSession { user, csrf }),
        _ => Err(redirect("/login")),
    }
}

fn check_csrf(
    session: &WebSession,
    provided: &str,
    back: &str,
) -> std::result::Result<(), Response> {
    if auth::constant_time_eq(provided.as_bytes(), session.csrf.as_bytes()) {
        Ok(())
    } else {
        Err(web_error(
            session,
            &LithiumError::Forbidden("invalid CSRF token; reload the page and try again".into()),
            back,
        ))
    }
}

fn audit(state: &AppState, actor: &str, action: &str, detail: &str) {
    if let Err(error) = state.db.add_audit(actor, action, detail) {
        tracing::warn!(%error, "cannot write audit event");
    }
}

/// Collect application views including runtime status and measured CPU usage.
pub(crate) fn collect_app_views(state: &AppState) -> Result<Vec<AppView>> {
    let apps = state.db.list_applications()?;
    let mut rows: Vec<(Application, RuntimeStatus, Vec<Domain>, Option<Deployment>)> =
        Vec::with_capacity(apps.len());
    let mut baselines: HashMap<String, (u64, Instant)> = HashMap::new();
    let sampled_at = Instant::now();
    for app in apps {
        let status = state
            .engine
            .status_for_application(&app.id)
            .unwrap_or_else(|e| RuntimeStatus {
                state: Some(RuntimeState::Unknown),
                detail: Some(e.to_string()),
                ..Default::default()
            });
        if status.is_running() {
            if let Some(cpu) = status.cpu_usage_usec {
                baselines.insert(app.id.clone(), (cpu, sampled_at));
            }
        }
        let domains = state.db.list_domains(Some(&app.id))?;
        let latest = state.db.latest_deployment(&app.id)?;
        rows.push((app, status, domains, latest));
    }
    let mut cpu_percent: HashMap<String, f32> = HashMap::new();
    if !baselines.is_empty() {
        std::thread::sleep(Duration::from_millis(250));
        let elapsed_us = sampled_at.elapsed().as_micros().max(1) as f64;
        for (app_id, (baseline, _)) in &baselines {
            if let Ok(status) = state.engine.status_for_application(app_id) {
                if let Some(now) = status.cpu_usage_usec {
                    if now >= *baseline {
                        let pct = (now - baseline) as f64 / elapsed_us * 100.0;
                        cpu_percent.insert(app_id.clone(), pct as f32);
                    }
                }
            }
        }
    }
    Ok(rows
        .into_iter()
        .map(|(app, status, domains, latest)| {
            let cpu = cpu_percent.get(&app.id).copied();
            AppView {
                app,
                status,
                cpu_percent: cpu,
                domains,
                latest,
            }
        })
        .collect())
}

fn deployment_row(
    state: &AppState,
    deployment: Deployment,
    names: &HashMap<String, String>,
) -> DeploymentRow {
    let app_name = names
        .get(&deployment.app_id)
        .cloned()
        .unwrap_or_else(|| deployment.app_id.clone());
    let _ = state;
    DeploymentRow {
        deployment,
        app_name,
    }
}

fn app_name_map(state: &AppState) -> Result<HashMap<String, String>> {
    Ok(state
        .db
        .list_applications()?
        .into_iter()
        .map(|a| (a.id, a.name))
        .collect())
}

// ---------------------------------------------------------------------------
// Unauthenticated pages
// ---------------------------------------------------------------------------

pub async fn setup_page(State(state): State<AppState>) -> Response {
    match state.db.has_any_user() {
        Ok(true) => redirect("/login"),
        _ => html_response(views::setup_page(None)),
    }
}

pub async fn setup_submit(State(state): State<AppState>, Form(form): Form<SetupForm>) -> Response {
    match state.db.has_any_user() {
        Ok(true) => return redirect("/login"),
        Err(error) => return internal_error_response(&error.to_string()),
        Ok(false) => {}
    }
    let result = (|| -> Result<(User, String)> {
        auth::validate_username(form.username.trim())?;
        auth::validate_password(&form.password)?;
        if form.password != form.password_confirm {
            return Err(LithiumError::Invalid("passwords do not match".into()));
        }
        let hash = auth::hash_password(&form.password)?;
        let user = state.db.create_initial_admin(form.username.trim(), &hash)?;
        let (token, _csrf) = create_session(&state.db, &state.config, &user.id)?;
        Ok((user, token))
    })();
    match result {
        Ok((user, token)) => {
            audit(
                &state,
                &user.username,
                "auth.setup",
                "initial administrator created",
            );
            tracing::info!(user = %user.username, "initial administrator account created");
            let cookie = auth::session_cookie(&state.config, &token);
            let mut response = redirect("/");
            if let Ok(value) = HeaderValue::from_str(&cookie) {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
            response
        }
        Err(LithiumError::Conflict(_)) => redirect("/login"),
        Err(error) => html_response(views::setup_page(Some(&error.to_string()))),
    }
}

pub async fn login_page(State(state): State<AppState>) -> Response {
    match state.db.has_any_user() {
        Ok(false) => redirect("/setup"),
        _ => html_response(views::login_page(None)),
    }
}

pub async fn login_submit(State(state): State<AppState>, Form(form): Form<LoginForm>) -> Response {
    let username = form.username.trim().to_string();
    if let Err(seconds) = state.login_limiter.check(&username) {
        let message = format!("too many failed attempts; try again in {seconds} seconds");
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Html(views::login_page(Some(&message)).into_string()),
        )
            .into_response();
    }
    let valid_username = auth::validate_username(&username).is_ok();
    let record = if valid_username {
        match state.db.find_user_with_hash(&username) {
            Ok(record) => record,
            Err(error) => return internal_error_response(&error.to_string()),
        }
    } else {
        None
    };
    let Some(record) = record else {
        // Equalize timing with a real password check and avoid leaking whether
        // the username exists.
        auth::dummy_password_verify(&form.password);
        state.login_limiter.record_failure(&username);
        return html_response(views::login_page(Some("invalid username or password")));
    };
    if !auth::verify_password(&form.password, &record.password_hash) {
        state.login_limiter.record_failure(&username);
        audit(&state, &username, "auth.login_failed", "invalid password");
        return html_response(views::login_page(Some("invalid username or password")));
    }
    state.login_limiter.clear(&username);
    let _ = state.db.delete_expired_sessions();
    let token = match create_session(&state.db, &state.config, &record.user.id) {
        Ok((token, _)) => token,
        Err(error) => return internal_error_response(&error.to_string()),
    };
    audit(
        &state,
        &record.user.username,
        "auth.login",
        "session created",
    );
    let cookie = auth::session_cookie(&state.config, &token);
    let mut response = redirect("/");
    if let Ok(value) = HeaderValue::from_str(&cookie) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

pub async fn logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    if let Ok(AuthContext {
        user: Some(user),
        csrf: Some(csrf),
        session_token_hash: Some(token_hash),
        ..
    }) = auth::authenticate(&state, &headers)
    {
        if verify_csrf(
            &AuthContext {
                actor: user.username.clone(),
                user: Some(user.clone()),
                csrf: Some(csrf),
                session_token_hash: Some(token_hash.clone()),
            },
            Some(&form._csrf),
        )
        .is_ok()
        {
            let _ = state.db.delete_session(&token_hash);
            audit(&state, &user.username, "auth.logout", "session ended");
        }
    }
    let clear = auth::clear_cookie(&state.config);
    let mut response = redirect("/login");
    if let Ok(value) = HeaderValue::from_str(&clear) {
        response.headers_mut().append(header::SET_COOKIE, value);
    }
    response
}

pub async fn healthz() -> Response {
    axum::Json(serde_json::json!({
        "status": "ok",
        "service": "lithiumd",
        "version": env!("CARGO_PKG_VERSION"),
    }))
    .into_response()
}

pub async fn css_asset() -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        views::CSS,
    )
        .into_response()
}

pub async fn js_asset() -> Response {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "public, max-age=300"),
        ],
        views::JS,
    )
        .into_response()
}

// ---------------------------------------------------------------------------
// Overview and application pages
// ---------------------------------------------------------------------------

struct OverviewData {
    snapshot: lithium_core::resource::HostSnapshot,
    free_mb: Option<u64>,
    apps: Vec<AppView>,
    recent: Vec<DeploymentRow>,
    privd_status: String,
}

pub async fn overview(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let st = state.clone();
    let data = tokio::task::spawn_blocking(move || -> Result<OverviewData> {
        let snapshot = host_snapshot();
        let free_mb = free_disk_mb(&st.paths.data_dir);
        let apps = collect_app_views(&st)?;
        let names = app_name_map(&st)?;
        let deployments = st.db.list_deployments(None, 8, 0)?;
        let recent = deployments
            .into_iter()
            .map(|d| deployment_row(&st, d, &names))
            .collect();
        let privd_status = match st.ops.ping() {
            Ok(version) => format!("ok ({version})"),
            Err(error) => error.to_string(),
        };
        Ok(OverviewData {
            snapshot,
            free_mb,
            apps,
            recent,
            privd_status,
        })
    })
    .await;
    match data {
        Ok(Ok(data)) => html_response(views::overview_page(
            &session.user,
            &session.csrf,
            &data.snapshot,
            data.free_mb,
            &data.apps,
            &data.recent,
            &state.config,
            state.engine.caddy_enabled(),
            &data.privd_status,
        )),
        Ok(Err(error)) => web_error(&session, &error, "/"),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

pub async fn apps(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let st = state.clone();
    let result = tokio::task::spawn_blocking(move || collect_app_views(&st)).await;
    match result {
        Ok(Ok(views_list)) => page(
            &session,
            "Applications",
            "applications",
            views::apps_page(&views_list, &session.csrf),
        ),
        Ok(Err(error)) => web_error(&session, &error, "/"),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

pub async fn app_new_page(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let form = AppForm {
        branch: "main".into(),
        build_strategy: "native".into(),
        runtime: "systemd".into(),
        base_dir: ".".into(),
        restart_policy: "on-failure".into(),
        startup_timeout_secs: "30".into(),
        shutdown_timeout_secs: "15".into(),
        enabled: Some("on".into()),
        ..Default::default()
    };
    page(
        &session,
        "New application",
        "applications",
        views::app_new_page(&session.csrf, None, &form),
    )
}

fn generate_app_id(state: &AppState, name: &str) -> Result<String> {
    let base = lithium_core::validation::slugify(name);
    let mut candidate = base.clone();
    for attempt in 1..=100 {
        if !state.db.application_exists(&candidate)? {
            validate_app_id(&candidate)?;
            return Ok(candidate);
        }
        candidate = if attempt == 1 {
            format!("{base}-2")
        } else {
            format!("{base}-{}", attempt + 1)
        };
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

pub async fn app_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<AppForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, "/apps/new") {
        return response;
    }
    let input = match form.to_input() {
        Ok(input) => input,
        Err(error) => {
            return html_response(views::render_page(
                "New application",
                "applications",
                &session.user,
                &session.csrf,
                views::app_new_page(&session.csrf, Some(&error.to_string()), &form),
            ))
        }
    };
    let id = match generate_app_id(&state, &input.name) {
        Ok(id) => id,
        Err(error) => return web_error(&session, &error, "/apps/new"),
    };
    match state.db.create_application(&id, &input) {
        Ok(app) => {
            let _ = state.db.ensure_webhook_secret(&app.id);
            audit(
                &state,
                &session.user.username,
                "app.create",
                &format!("app={}", app.id),
            );
            redirect(&format!("/apps/{}", app.id))
        }
        Err(error) => html_response(views::render_page(
            "New application",
            "applications",
            &session.user,
            &session.csrf,
            views::app_new_page(&session.csrf, Some(&error.to_string()), &form),
        )),
    }
}

pub async fn app_detail(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let tab = query.get("tab").map(String::as_str).unwrap_or("overview");
    let page_no: u32 = query
        .get("page")
        .and_then(|p| p.parse().ok())
        .unwrap_or(1)
        .max(1);
    let app = match state.db.get_application(&id) {
        Ok(app) => app,
        Err(error) => return web_error(&session, &error, "/apps"),
    };
    let st = state.clone();
    let app_clone = app.clone();
    let csrf = session.csrf.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<(AppView, AppDetailData)> {
        let status = st
            .engine
            .status_for_application(&app_clone.id)
            .unwrap_or_else(|e| RuntimeStatus {
                state: Some(RuntimeState::Unknown),
                detail: Some(e.to_string()),
                ..Default::default()
            });
        let cpu_percent = None;
        let domains = st.db.list_domains(Some(&app_clone.id))?;
        let latest = st.db.latest_deployment(&app_clone.id)?;
        let page_size = 15u32;
        let deployments =
            st.db
                .list_deployments(Some(&app_clone.id), page_size, (page_no - 1) * page_size)?;
        let deployment_total = st.db.count_deployments(Some(&app_clone.id))?;
        let env_vars = st.db.list_env_vars(&app_clone.id)?;
        let volumes = st.db.list_volumes(&app_clone.id)?;
        let webhook_secret = st.db.ensure_webhook_secret(&app_clone.id).ok();
        let (app_logs, app_logs_error) = if app_clone.build_strategy
            != lithium_core::model::BuildStrategy::Static
            && latest
                .as_ref()
                .map(|d| d.state == DeploymentState::Successful)
                .unwrap_or(false)
        {
            match st.engine.app_logs(&app_clone.id, 300) {
                Ok(text) => (Some(text), None),
                Err(error) => (None, Some(error.to_string())),
            }
        } else {
            (
                None,
                Some("Runtime logs require a successful deployment.".into()),
            )
        };
        let (log_text, log_stream_id, log_active) = match &latest {
            Some(dep) => {
                let text = st
                    .engine
                    .deployment_log_tail(&dep.id, 128 * 1024)
                    .unwrap_or_default();
                (text, Some(dep.id.clone()), dep.state.is_active())
            }
            None => (String::new(), None, false),
        };
        let view = AppView {
            app: app_clone,
            status,
            cpu_percent,
            domains: domains.clone(),
            latest,
        };
        let data = AppDetailData {
            deployments,
            deployment_total,
            page: page_no,
            env_vars,
            volumes,
            webhook_secret,
            app_logs,
            app_logs_error,
            log_text,
            log_stream_id,
            log_active,
            caddy_enabled: st.engine.caddy_enabled(),
            public_url: st.config.public_url.clone(),
            domains,
        };
        let _ = csrf;
        Ok((view, data))
    })
    .await;
    match result {
        Ok(Ok((view, data))) => {
            let content = views::app_detail_page(&view, tab, &session.csrf, &data);
            page(&session, &view.app.name, "applications", content)
        }
        Ok(Err(error)) => web_error(&session, &error, "/apps"),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

pub async fn app_edit_page(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    match state.db.get_application(&id) {
        Ok(app) => {
            let form = AppForm::from_app(&app);
            page(
                &session,
                &format!("Edit {}", app.name),
                "applications",
                views::app_edit_page(&app, &session.csrf, None, &form),
            )
        }
        Err(error) => web_error(&session, &error, "/apps"),
    }
}

pub async fn app_edit_submit(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<AppForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let app = match state.db.get_application(&id) {
        Ok(app) => app,
        Err(error) => return web_error(&session, &error, "/apps"),
    };
    if let Err(response) = check_csrf(&session, &form._csrf, &format!("/apps/{id}")) {
        return response;
    }
    let input = match form.to_input() {
        Ok(input) => input,
        Err(error) => {
            return html_response(views::render_page(
                "Edit application",
                "applications",
                &session.user,
                &session.csrf,
                views::app_edit_page(&app, &session.csrf, Some(&error.to_string()), &form),
            ))
        }
    };
    match state.db.update_application(&id, &input) {
        Ok(updated) => {
            if let Err(error) = state
                .engine
                .set_application_enabled(&updated.id, updated.enabled)
            {
                tracing::warn!(%error, app = %updated.id, "cannot apply enabled state to application runtime");
            }
            audit(
                &state,
                &session.user.username,
                "app.update",
                &format!("app={}", updated.id),
            );
            redirect(&format!("/apps/{}?tab=settings", updated.id))
        }
        Err(error) => html_response(views::render_page(
            "Edit application",
            "applications",
            &session.user,
            &session.csrf,
            views::app_edit_page(&app, &session.csrf, Some(&error.to_string()), &form),
        )),
    }
}

pub async fn app_delete(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, &format!("/apps/{id}")) {
        return response;
    }
    let st = state.clone();
    let id_clone = id.clone();
    let result = tokio::task::spawn_blocking(move || st.engine.delete_application(&id_clone)).await;
    match result {
        Ok(Ok(())) => {
            audit(
                &state,
                &session.user.username,
                "app.delete",
                &format!("app={id} (persistent data kept)"),
            );
            redirect("/apps")
        }
        Ok(Err(error)) => web_error(&session, &error, &format!("/apps/{id}")),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

async fn app_action(
    state: &AppState,
    session: &WebSession,
    id: &str,
    action: &str,
    csrf: &str,
) -> Response {
    if let Err(response) = check_csrf(session, csrf, &format!("/apps/{id}")) {
        return response;
    }
    let st = state.clone();
    let id_owned = id.to_string();
    let action_owned = action.to_string();
    let result = tokio::task::spawn_blocking(move || -> Result<Option<String>> {
        match action_owned.as_str() {
            "deploy" => {
                let deployment = st.engine.enqueue(&id_owned, Trigger::Manual, "web")?;
                Ok(Some(deployment.id))
            }
            "start" => {
                st.engine.start_application(&id_owned)?;
                Ok(None)
            }
            "stop" => {
                st.engine.stop_application(&id_owned)?;
                Ok(None)
            }
            "restart" => {
                st.engine.restart_application(&id_owned)?;
                Ok(None)
            }
            _ => Err(LithiumError::Invalid("unknown action".into())),
        }
    })
    .await;
    match result {
        Ok(Ok(Some(deployment_id))) => {
            audit(
                state,
                &session.user.username,
                "app.deploy",
                &format!("app={id} deployment={deployment_id}"),
            );
            redirect(&format!("/deployments/{deployment_id}"))
        }
        Ok(Ok(None)) => {
            audit(
                state,
                &session.user.username,
                &format!("app.{action}"),
                &format!("app={id}"),
            );
            redirect(&format!("/apps/{id}"))
        }
        Ok(Err(error)) => web_error(session, &error, &format!("/apps/{id}")),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

pub async fn app_deploy(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    app_action(&state, &session, &id, "deploy", &form._csrf).await
}

pub async fn app_start(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    app_action(&state, &session, &id, "start", &form._csrf).await
}

pub async fn app_stop(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    app_action(&state, &session, &id, "stop", &form._csrf).await
}

pub async fn app_restart(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    app_action(&state, &session, &id, "restart", &form._csrf).await
}

pub async fn app_rollback(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<RollbackForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, &format!("/apps/{id}")) {
        return response;
    }
    let st = state.clone();
    let app_id = id.clone();
    let target = form.deployment_id.clone();
    let result =
        tokio::task::spawn_blocking(move || st.engine.rollback(&app_id, &target, "web")).await;
    match result {
        Ok(Ok(deployment)) => {
            audit(
                &state,
                &session.user.username,
                "app.rollback",
                &format!("app={id} target={}", form.deployment_id),
            );
            redirect(&format!("/deployments/{}", deployment.id))
        }
        Ok(Err(error)) => web_error(&session, &error, &format!("/apps/{id}")),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

pub async fn env_add(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<EnvForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, &format!("/apps/{id}?tab=env")) {
        return response;
    }
    let result = (|| -> Result<()> {
        state.db.get_application(&id)?;
        let (key, value, is_secret, scope) = crate::forms::env_from_form(&form)?;
        validate_env_key(&key)?;
        validate_env_value(&value)?;
        state
            .db
            .upsert_env_var(&id, &key, &value, is_secret, scope)?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            audit(
                &state,
                &session.user.username,
                "env.set",
                &format!("app={id} key={}", form.key.trim()),
            );
            redirect(&format!("/apps/{id}?tab=env"))
        }
        Err(error) => web_error(&session, &error, &format!("/apps/{id}?tab=env")),
    }
}

pub async fn env_delete(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<KeyForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, &format!("/apps/{id}?tab=env")) {
        return response;
    }
    match state.db.delete_env_var(&id, form.key.trim()) {
        Ok(()) => {
            audit(
                &state,
                &session.user.username,
                "env.delete",
                &format!("app={id} key={}", form.key.trim()),
            );
            redirect(&format!("/apps/{id}?tab=env"))
        }
        Err(error) => web_error(&session, &error, &format!("/apps/{id}?tab=env")),
    }
}

pub async fn domain_add(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<DomainForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, &format!("/apps/{id}?tab=domains")) {
        return response;
    }
    let st = state.clone();
    let app_id = id.clone();
    let hostname_input = form.hostname.clone();
    let port_input = form.port.clone();
    let https = form.https.is_some();
    let result = tokio::task::spawn_blocking(move || -> Result<Domain> {
        let app = st.db.get_application(&app_id)?;
        let hostname = validate_hostname(&hostname_input)?;
        let port = match port_input.trim() {
            "" => app.port.unwrap_or(80),
            value => value
                .parse::<u16>()
                .map_err(|_| LithiumError::Invalid("port must be between 1 and 65535".into()))?,
        };
        if port == 0 {
            return Err(LithiumError::Invalid(
                "port must be between 1 and 65535".into(),
            ));
        }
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
    .await;
    match result {
        Ok(Ok(domain)) => {
            audit(
                &state,
                &session.user.username,
                "domain.add",
                &format!("app={id} host={}", domain.hostname),
            );
            redirect(&format!("/apps/{id}?tab=domains"))
        }
        Ok(Err(error)) => web_error(&session, &error, &format!("/apps/{id}?tab=domains")),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

pub async fn domain_delete(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, "/domains") {
        return response;
    }
    let st = state.clone();
    let domain_id = id.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<Domain> {
        let domain = st.db.delete_domain(&domain_id)?;
        if st.engine.caddy_enabled() {
            st.engine.refresh_proxy().map_err(|e| {
                LithiumError::Runtime(format!("domain removed, but Caddy reload failed: {e}"))
            })?;
        }
        Ok(domain)
    })
    .await;
    match result {
        Ok(Ok(domain)) => {
            audit(
                &state,
                &session.user.username,
                "domain.delete",
                &format!("host={}", domain.hostname),
            );
            redirect(&format!("/apps/{}?tab=domains", domain.app_id))
        }
        Ok(Err(error)) => web_error(&session, &error, "/domains"),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

pub async fn volume_add(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<VolumeForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, &format!("/apps/{id}?tab=storage")) {
        return response;
    }
    let result = (|| -> Result<()> {
        state.db.get_application(&id)?;
        let name = form.name.trim();
        validate_volume_name(name)?;
        let mount = form.mount_path.trim();
        validate_mount_path(mount)?;
        state.db.create_volume(&id, name, mount)?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            audit(
                &state,
                &session.user.username,
                "volume.add",
                &format!("app={id} name={}", form.name.trim()),
            );
            redirect(&format!("/apps/{id}?tab=storage"))
        }
        Err(error) => web_error(&session, &error, &format!("/apps/{id}?tab=storage")),
    }
}

pub async fn volume_delete(
    State(state): State<AppState>,
    AxumPath((id, volume_id)): AxumPath<(String, String)>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, &format!("/apps/{id}?tab=storage")) {
        return response;
    }
    match state.db.delete_volume(&id, &volume_id) {
        Ok(volume) => {
            audit(
                &state,
                &session.user.username,
                "volume.delete",
                &format!("app={id} name={}", volume.name),
            );
            redirect(&format!("/apps/{id}?tab=storage"))
        }
        Err(error) => web_error(&session, &error, &format!("/apps/{id}?tab=storage")),
    }
}

pub async fn webhook_rotate(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, &format!("/apps/{id}")) {
        return response;
    }
    match state.db.rotate_webhook_secret(&id) {
        Ok(_) => {
            audit(
                &state,
                &session.user.username,
                "webhook.rotate",
                &format!("app={id}"),
            );
            redirect(&format!("/apps/{id}"))
        }
        Err(error) => web_error(&session, &error, &format!("/apps/{id}")),
    }
}

// ---------------------------------------------------------------------------
// Deployment pages
// ---------------------------------------------------------------------------

pub async fn deployments_page(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let page_no = query
        .get("page")
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(1)
        .max(1);
    let page_size = 25u32;
    let result = (|| -> Result<(Vec<DeploymentRow>, u64)> {
        let names = app_name_map(&state)?;
        let total = state.db.count_deployments(None)?;
        let deployments = state
            .db
            .list_deployments(None, page_size, (page_no - 1) * page_size)?;
        let rows = deployments
            .into_iter()
            .map(|d| deployment_row(&state, d, &names))
            .collect();
        Ok((rows, total))
    })();
    match result {
        Ok((rows, total)) => page(
            &session,
            "Deployments",
            "deployments",
            views::deployments_page(&rows, total, page_no, page_size as u64),
        ),
        Err(error) => web_error(&session, &error, "/"),
    }
}

pub async fn deployment_detail(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    match state.db.get_deployment(&id) {
        Ok(deployment) => {
            let app_name = state
                .db
                .get_application(&deployment.app_id)
                .map(|a| a.name)
                .unwrap_or_else(|_| deployment.app_id.clone());
            let log_text = state
                .engine
                .deployment_log_tail(&id, 128 * 1024)
                .unwrap_or_default();
            let row = DeploymentRow {
                deployment,
                app_name,
            };
            page(
                &session,
                "Deployment",
                "deployments",
                views::deployment_page(&row, &log_text, &session.csrf),
            )
        }
        Err(error) => web_error(&session, &error, "/deployments"),
    }
}

pub async fn deployment_log_download(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(response) = require_web(&state, &headers).await {
        return response;
    }
    if let Err(error) = state.db.get_deployment(&id) {
        return internal_error_response(&error.to_string());
    }
    match state.engine.deployment_log_tail(&id, 8 * 1024 * 1024) {
        Ok(text) => (
            [
                (
                    header::CONTENT_TYPE,
                    "text/plain; charset=utf-8".to_string(),
                ),
                (
                    header::CONTENT_DISPOSITION,
                    format!("attachment; filename=\"deployment-{id}.log\""),
                ),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            ],
            text,
        )
            .into_response(),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

pub async fn deployment_cancel_web(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, &format!("/deployments/{id}")) {
        return response;
    }
    match state.engine.cancel_deployment(&id) {
        Ok(()) => {
            audit(
                &state,
                &session.user.username,
                "deployment.cancel",
                &format!("deployment={id}"),
            );
            redirect(&format!("/deployments/{id}"))
        }
        Err(error) => web_error(&session, &error, &format!("/deployments/{id}")),
    }
}

pub async fn deployment_stream(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    headers: HeaderMap,
) -> Response {
    if auth::authenticate(&state, &headers).is_err() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if state.db.get_deployment(&id).is_err() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let (tx, rx) =
        tokio::sync::mpsc::channel::<std::result::Result<Event, std::convert::Infallible>>(32);
    let st = state.clone();
    let stream_id = id.clone();
    tokio::spawn(async move {
        let path = st.paths.deployment_log(&stream_id);
        let mut offset = tokio::fs::metadata(&path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        let mut ticker = tokio::time::interval(Duration::from_millis(350));
        loop {
            ticker.tick().await;
            let len = tokio::fs::metadata(&path)
                .await
                .map(|m| m.len())
                .unwrap_or(0);
            if len > offset {
                if let Ok(bytes) = tokio::fs::read(&path).await {
                    let start = offset.min(bytes.len() as u64) as usize;
                    if bytes.len() > start {
                        let chunk = String::from_utf8_lossy(&bytes[start..]).into_owned();
                        offset = bytes.len() as u64;
                        if tx.send(Ok(Event::default().data(chunk))).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let active = st
                .db
                .get_deployment(&stream_id)
                .map(|d| d.state.is_active())
                .unwrap_or(false);
            if !active {
                // Final flush of any bytes written since the last poll.
                if let Ok(bytes) = tokio::fs::read(&path).await {
                    let start = offset.min(bytes.len() as u64) as usize;
                    if bytes.len() > start {
                        let chunk = String::from_utf8_lossy(&bytes[start..]).into_owned();
                        let _ = tx.send(Ok(Event::default().data(chunk))).await;
                    }
                }
                let _ = tx.send(Ok(Event::default().event("end").data(""))).await;
                break;
            }
        }
    });
    Sse::new(ReceiverStream::new(rx))
        .keep_alive(KeepAlive::default())
        .into_response()
}

// ---------------------------------------------------------------------------
// Servers, domains and settings
// ---------------------------------------------------------------------------

struct ServerData {
    snapshot: lithium_core::resource::HostSnapshot,
    runtimes: Vec<lithium_runtime::types::RuntimeAvailability>,
    privd_status: String,
}

pub async fn servers(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let st = state.clone();
    let result = tokio::task::spawn_blocking(move || -> ServerData {
        let snapshot = host_snapshot();
        let runtimes = st.engine.runtimes().detect_all();
        let privd_status = match st.ops.ping() {
            Ok(version) => format!("ok ({version})"),
            Err(error) => error.to_string(),
        };
        ServerData {
            snapshot,
            runtimes,
            privd_status,
        }
    })
    .await;
    match result {
        Ok(data) => page(
            &session,
            "Servers",
            "servers",
            views::servers_page(
                &data.snapshot,
                &data.runtimes,
                &data.privd_status,
                state.engine.caddy_enabled(),
                &state.config,
                &state.paths,
            ),
        ),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

pub async fn domains(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let result = (|| -> Result<Vec<DomainRow>> {
        let names = app_name_map(&state)?;
        let rows = state
            .db
            .list_domains(None)?
            .into_iter()
            .map(|domain| {
                let app_name = names
                    .get(&domain.app_id)
                    .cloned()
                    .unwrap_or_else(|| domain.app_id.clone());
                DomainRow { domain, app_name }
            })
            .collect();
        Ok(rows)
    })();
    match result {
        Ok(rows) => page(
            &session,
            "Domains",
            "domains",
            views::domains_page(&rows, &session.csrf, state.engine.caddy_enabled()),
        ),
        Err(error) => web_error(&session, &error, "/"),
    }
}

pub async fn guide(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let privd_status = match state.ops.ping() {
        Ok(version) => format!("ok ({version})"),
        Err(error) => error.to_string(),
    };
    page(
        &session,
        "Guide",
        "guide",
        views::guide_page(
            &privd_status,
            state.engine.caddy_enabled(),
            state.config.public_url.as_deref(),
        ),
    )
}

pub async fn settings(
    State(state): State<AppState>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    let result = (|| -> Result<(Vec<lithium_db::AuditEntry>, Option<u64>, Vec<String>)> {
        let audit = state.db.list_audit(50)?;
        let db_size = match state.db.path() {
            Some(path) => std::fs::metadata(path).ok().map(|m| m.len()),
            None => None,
        };
        let mut backups: Vec<String> = std::fs::read_dir(state.paths.backups_dir())
            .map(|entries| {
                entries
                    .flatten()
                    .filter_map(|e| e.file_name().into_string().ok())
                    .filter(|name| name.ends_with(".db") || name.ends_with(".snapshot.json"))
                    .collect()
            })
            .unwrap_or_default();
        backups.sort();
        backups.reverse();
        Ok((audit, db_size, backups))
    })();
    match result {
        Ok((audit, db_size, backups)) => page(
            &session,
            "Settings",
            "settings",
            views::settings_page(
                &state.config,
                &session.csrf,
                query.get("msg").map(String::as_str),
                query.get("error").map(String::as_str),
                &audit,
                db_size,
                &backups,
            ),
        ),
        Err(error) => web_error(&session, &error, "/"),
    }
}

pub async fn password_change(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<PasswordForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, "/settings") {
        return response;
    }
    let limiter_key = format!("password-change:{}", session.user.username);
    if let Err(seconds) = state.login_limiter.check(&limiter_key) {
        return web_error(
            &session,
            &LithiumError::Invalid(format!(
                "too many failed attempts; try again in {seconds} seconds"
            )),
            "/settings",
        );
    }
    let result = (|| -> Result<()> {
        let record = state
            .db
            .find_user_with_hash(&session.user.username)?
            .ok_or_else(|| LithiumError::NotFound("user not found".into()))?;
        if !auth::verify_password(&form.current_password, &record.password_hash) {
            state.login_limiter.record_failure(&limiter_key);
            return Err(LithiumError::Invalid(
                "current password is incorrect".into(),
            ));
        }
        state.login_limiter.clear(&limiter_key);
        auth::validate_password(&form.new_password)?;
        if form.new_password != form.confirm_password {
            return Err(LithiumError::Invalid("new passwords do not match".into()));
        }
        let hash = auth::hash_password(&form.new_password)?;
        state.db.update_password(&session.user.id, &hash)?;
        Ok(())
    })();
    match result {
        Ok(()) => {
            audit(
                &state,
                &session.user.username,
                "auth.password_changed",
                "all sessions invalidated",
            );
            let clear = auth::clear_cookie(&state.config);
            let mut response = redirect("/login");
            if let Ok(value) = HeaderValue::from_str(&clear) {
                response.headers_mut().append(header::SET_COOKIE, value);
            }
            response
        }
        Err(error) => web_error(&session, &error, "/settings"),
    }
}

pub async fn backup_create(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<CsrfForm>,
) -> Response {
    let session = match require_web(&state, &headers).await {
        Ok(session) => session,
        Err(response) => return response,
    };
    if let Err(response) = check_csrf(&session, &form._csrf, "/settings") {
        return response;
    }
    let st = state.clone();
    let result = tokio::task::spawn_blocking(move || -> Result<String> {
        std::fs::create_dir_all(st.paths.backups_dir())?;
        let stamp = Utc::now().format("%Y%m%d-%H%M%S%.3f");
        let destination = st
            .paths
            .backups_dir()
            .join(format!("lithium-{stamp}.{}", st.db.backup_extension()));
        st.db.backup_to(&destination)?;
        Ok(destination.display().to_string())
    })
    .await;
    match result {
        Ok(Ok(path)) => {
            audit(&state, &session.user.username, "backup.create", &path);
            redirect(&format!(
                "/settings?msg={}",
                urlencode("Backup created successfully")
            ))
        }
        Ok(Err(error)) => web_error(&session, &error, "/settings"),
        Err(error) => internal_error_response(&error.to_string()),
    }
}

/// Session cleanup helper used by the daemon at startup.
pub fn cleanup_expired_sessions(db: &lithium_db::Database) {
    match db.delete_expired_sessions() {
        Ok(count) if count > 0 => tracing::info!(count, "removed expired sessions"),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "cannot clean expired sessions"),
    }
}

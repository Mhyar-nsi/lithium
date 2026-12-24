//! In-process HTTP tests for the daemon: API auth, sessions, CSRF, webhooks
//! and security headers. All privileged operations use the in-memory mock.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::{header, Method, Request, Response, StatusCode};
use axum::Router;
use hmac::{Hmac, Mac};
use lithium_core::config::DaemonConfig;
use lithium_db::Database;
use lithium_privd::{MockOps, SharedOps};
use lithiumd::build_router;
use lithiumd::state::AppState;
use sha2::Sha256;
use tower::ServiceExt;

const TOKEN: &str = "test-cli-token-0123456789abcdef0123456789abcdef";

struct TestEnv {
    dir: PathBuf,
    router: Router,
    db: Arc<Database>,
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn temp_dir(label: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let dir =
        std::env::temp_dir().join(format!("lithiumd-test-{label}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn test_env(label: &str) -> TestEnv {
    let dir = temp_dir(label);
    let config = DaemonConfig {
        data_dir: dir.join("data"),
        etc_dir: dir.join("etc"),
        run_dir: dir.join("run"),
        db_path: Some(dir.join("data").join("test.db")),
        bind: "127.0.0.1:0".into(),
        ..DaemonConfig::default()
    };
    config.validate().expect("test config valid");
    config.paths().ensure_base_dirs().expect("dirs");
    let db = Arc::new(Database::open(config.database_path()).expect("open db"));
    let ops: SharedOps = Arc::new(MockOps::new());
    let state: AppState =
        lithiumd::build_state(config, db.clone(), ops, TOKEN.to_string()).expect("state");
    let router = build_router(state);
    TestEnv { dir, router, db }
}

async fn body_text(response: Response<Body>) -> String {
    let bytes = to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("read body");
    String::from_utf8_lossy(&bytes).to_string()
}

async fn body_json(response: Response<Body>) -> serde_json::Value {
    let text = body_text(response).await;
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("invalid JSON ({e}): {text}"))
}

fn request(
    method: Method,
    uri: &str,
    body: Option<&str>,
    content_type: Option<&str>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(content_type) = content_type {
        builder = builder.header(header::CONTENT_TYPE, content_type);
    }
    builder
        .body(
            body.map(|b| Body::from(b.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .expect("request")
}

fn api_request(method: Method, uri: &str, body: Option<serde_json::Value>) -> Request<Body> {
    let payload = body.map(|v| v.to_string());
    let mut request = request(
        method,
        uri,
        payload.as_deref(),
        payload.as_ref().map(|_| "application/json"),
    );
    request.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {TOKEN}").parse().unwrap(),
    );
    request
}

fn with_cookie(mut request: Request<Body>, cookie: &str) -> Request<Body> {
    request
        .headers_mut()
        .insert(header::COOKIE, cookie.parse().unwrap());
    request
}

async fn send(router: &Router, request: Request<Body>) -> Response<Body> {
    router.clone().oneshot(request).await.expect("response")
}

fn session_cookie(response: &Response<Body>) -> String {
    let header = response
        .headers()
        .get(header::SET_COOKIE)
        .expect("set-cookie header")
        .to_str()
        .expect("cookie text");
    header.split(';').next().unwrap_or("").to_string()
}

fn extract_csrf(html: &str) -> String {
    let marker = "name=\"_csrf\" value=\"";
    let start = html.find(marker).expect("csrf field in page") + marker.len();
    let rest = &html[start..];
    let end = rest.find('"').expect("csrf value end");
    rest[..end].to_string()
}

fn hmac_hex(secret: &str, body: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).unwrap();
    mac.update(body);
    hex::encode(mac.finalize().into_bytes())
}

#[tokio::test]
async fn health_and_security_headers() {
    let env = test_env("health");
    let response = send(&env.router, request(Method::GET, "/healthz", None, None)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );
    assert_eq!(
        response.headers().get(header::X_FRAME_OPTIONS).unwrap(),
        "DENY"
    );
    let csp = response
        .headers()
        .get(header::CONTENT_SECURITY_POLICY)
        .unwrap()
        .to_str()
        .unwrap();
    assert!(csp.contains("default-src 'self'"));
    assert!(csp.contains("frame-ancestors 'none'"));
    let json = body_json(response).await;
    assert_eq!(json["status"], "ok");
    assert_eq!(json["service"], "lithiumd");
}

#[tokio::test]
async fn api_requires_auth_and_manages_applications() {
    let env = test_env("api");
    let response = send(
        &env.router,
        request(Method::GET, "/api/v1/system", None, None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let response = send(
        &env.router,
        api_request(Method::GET, "/api/v1/system", None),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    let system = body_json(response).await;
    assert_eq!(system["version"], env!("CARGO_PKG_VERSION"));
    assert!(system["runtimes"].is_array());
    assert_eq!(system["privileged_helper"]["ok"], true);

    let create = api_request(
        Method::POST,
        "/api/v1/apps",
        Some(serde_json::json!({
            "name": "Demo App",
            "description": "integration test",
            "build_strategy": "native",
            "runtime": "systemd",
            "port": 3000,
            "build": { "start_command": "./server" },
        })),
    );
    let response = send(&env.router, create).await;
    let status = response.status();
    let text = body_text(response).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let created: serde_json::Value = serde_json::from_str(&text).expect("created JSON");
    assert_eq!(created["application"]["id"], "demo-app");
    assert_eq!(created["application"]["name"], "Demo App");
    assert_eq!(created["application"]["port"], 3000);

    // Invalid input is rejected with a client error and a JSON error body.
    let bad = api_request(
        Method::POST,
        "/api/v1/apps",
        Some(serde_json::json!({ "name": "" })),
    );
    let response = send(&env.router, bad).await;
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let error = body_json(response).await;
    assert!(error["error"]["message"].is_string());

    // Secret environment values are masked in responses.
    let env_set = api_request(
        Method::POST,
        "/api/v1/apps/demo-app/env",
        Some(serde_json::json!({
            "key": "API_SECRET",
            "value": "super-secret",
            "is_secret": true,
            "scope": "runtime",
        })),
    );
    let response = send(&env.router, env_set).await;
    assert_eq!(response.status(), StatusCode::OK);
    let text = body_text(response).await;
    assert!(!text.contains("super-secret"));
    let set: serde_json::Value = serde_json::from_str(&text).expect("env JSON");
    assert!(set["env"]["value"].is_null());
    assert_eq!(set["env"]["is_secret"], true);

    let detail = send(
        &env.router,
        api_request(Method::GET, "/api/v1/apps/demo-app", None),
    )
    .await;
    let detail = body_json(detail).await;
    assert!(detail["env"][0]["value"].is_null());
    assert!(detail["webhook_secret"].as_str().unwrap().len() >= 32);

    // Domains can be added; Caddy is disabled so no reload is attempted.
    let domain = api_request(
        Method::POST,
        "/api/v1/apps/demo-app/domains",
        Some(serde_json::json!({ "hostname": "Demo.Example.com" })),
    );
    let response = send(&env.router, domain).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let domain = body_json(response).await;
    assert_eq!(domain["domain"]["hostname"], "demo.example.com");
    assert_eq!(domain["domain"]["port"], 3000);

    let list = send(&env.router, api_request(Method::GET, "/api/v1/apps", None)).await;
    let list = body_json(list).await;
    assert_eq!(list["applications"].as_array().unwrap().len(), 1);

    let delete = send(
        &env.router,
        api_request(Method::DELETE, "/api/v1/apps/demo-app", None),
    )
    .await;
    assert_eq!(delete.status(), StatusCode::OK);
    let deleted = body_json(delete).await;
    assert_eq!(deleted["deleted"], "demo-app");
    assert_eq!(deleted["persistent_data_preserved"], true);
    assert!(env
        .db
        .get_application("demo-app")
        .err()
        .map(|e| matches!(e, lithium_core::LithiumError::NotFound(_)))
        .unwrap_or(false));
}

#[tokio::test]
async fn web_setup_login_csrf_and_app_pages() {
    let env = test_env("web");
    let setup_page = send(&env.router, request(Method::GET, "/setup", None, None)).await;
    assert_eq!(setup_page.status(), StatusCode::OK);
    let html = body_text(setup_page).await;
    assert!(html.contains("name=\"username\""));

    let form = "username=admin&password=S3curePassw0rdx&password_confirm=S3curePassw0rdx";
    let response = send(
        &env.router,
        request(
            Method::POST,
            "/setup",
            Some(form),
            Some("application/x-www-form-urlencoded"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let cookie = session_cookie(&response);
    assert!(cookie.starts_with("lithium_session="));

    // Setup is closed once an administrator exists.
    let second_setup = send(&env.router, request(Method::GET, "/setup", None, None)).await;
    assert_eq!(second_setup.status(), StatusCode::SEE_OTHER);

    let overview = with_cookie(request(Method::GET, "/", None, None), &cookie);
    let response = send(&env.router, overview).await;
    assert_eq!(response.status(), StatusCode::OK);
    let overview_html = body_text(response).await;
    assert!(overview_html.contains("Overview"));

    let new_page = with_cookie(request(Method::GET, "/apps/new", None, None), &cookie);
    let response = send(&env.router, new_page).await;
    assert_eq!(response.status(), StatusCode::OK);
    let html = body_text(response).await;
    let csrf = extract_csrf(&html);

    // Creating without the CSRF token is rejected.
    let form = "name=Web+Demo&build_strategy=native&runtime=systemd&branch=main";
    let response = send(
        &env.router,
        with_cookie(
            request(
                Method::POST,
                "/apps",
                Some(form),
                Some("application/x-www-form-urlencoded"),
            ),
            &cookie,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    let form = format!(
        "_csrf={csrf}&name=Web+Demo&build_strategy=native&runtime=systemd&branch=main&port=8080&start_command=.%2Fserver&enabled=on"
    );
    let response = send(
        &env.router,
        with_cookie(
            request(
                Method::POST,
                "/apps",
                Some(&form),
                Some("application/x-www-form-urlencoded"),
            ),
            &cookie,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let location = response
        .headers()
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(location.starts_with("/apps/"));

    let app = env.db.list_applications().expect("list apps");
    assert_eq!(app.len(), 1);
    let app_id = app[0].id.clone();

    let detail = with_cookie(
        request(Method::GET, &format!("/apps/{app_id}"), None, None),
        &cookie,
    );
    let response = send(&env.router, detail).await;
    assert_eq!(response.status(), StatusCode::OK);
    let detail_html = body_text(response).await;
    assert!(detail_html.contains("Web Demo"));

    // Env form with a valid CSRF token.
    let env_form = format!("_csrf={csrf}&key=APP_ENV&value=production&scope=runtime");
    let response = send(
        &env.router,
        with_cookie(
            request(
                Method::POST,
                &format!("/apps/{app_id}/env"),
                Some(&env_form),
                Some("application/x-www-form-urlencoded"),
            ),
            &cookie,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let vars = env.db.list_env_vars(&app_id).expect("env vars");
    assert_eq!(vars.len(), 1);
    assert_eq!(vars[0].key, "APP_ENV");
    assert_eq!(vars[0].value, "production");

    // Logout requires a valid CSRF token and clears the session.
    let logout = format!("_csrf={csrf}");
    let response = send(
        &env.router,
        with_cookie(
            request(
                Method::POST,
                "/logout",
                Some(&logout),
                Some("application/x-www-form-urlencoded"),
            ),
            &cookie,
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    let overview = with_cookie(request(Method::GET, "/", None, None), &cookie);
    let response = send(&env.router, overview).await;
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn webhook_verifies_signature_branch_and_replays() {
    let env = test_env("webhook");
    let create = api_request(
        Method::POST,
        "/api/v1/apps",
        Some(serde_json::json!({
            "name": "Hook App",
            "branch": "main",
            "build_strategy": "static",
            "build": { "output_dir": "dist" },
        })),
    );
    let response = send(&env.router, create).await;
    let status = response.status();
    let text = body_text(response).await;
    assert_eq!(status, StatusCode::CREATED, "{text}");
    let created: serde_json::Value = serde_json::from_str(&text).expect("created JSON");
    let app_id = created["application"]["id"].as_str().unwrap().to_string();
    let secret = created["webhook_secret"].as_str().unwrap().to_string();

    let payload = r#"{"ref":"refs/heads/main","after":"abc123"}"#;

    // Missing signature.
    let response = send(
        &env.router,
        request(
            Method::POST,
            &format!("/webhooks/{app_id}"),
            Some(payload),
            Some("application/json"),
        ),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    // Wrong signature.
    let mut wrong = request(
        Method::POST,
        &format!("/webhooks/{app_id}"),
        Some(payload),
        Some("application/json"),
    );
    wrong
        .headers_mut()
        .insert("x-hub-signature-256", "sha256=deadbeef".parse().unwrap());
    wrong
        .headers_mut()
        .insert("x-github-event", "push".parse().unwrap());
    let response = send(&env.router, wrong).await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

    let signature = format!("sha256={}", hmac_hex(&secret, payload.as_bytes()));
    let signed = |delivery: &str, body: &'static str, event: &'static str| {
        let mut request = request(
            Method::POST,
            &format!("/webhooks/{app_id}"),
            Some(body),
            Some("application/json"),
        );
        request.headers_mut().insert(
            "x-hub-signature-256",
            format!("sha256={}", hmac_hex(&secret, body.as_bytes()))
                .parse()
                .unwrap(),
        );
        request
            .headers_mut()
            .insert("x-github-event", event.parse().unwrap());
        request
            .headers_mut()
            .insert("x-github-delivery", delivery.parse().unwrap());
        request
    };

    // Branch filter: another branch is ignored without queueing.
    let other_branch = r#"{"ref":"refs/heads/develop"}"#;
    let response = send(&env.router, signed("delivery-branch", other_branch, "push")).await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = body_json(response).await;
    assert_eq!(body["status"], "ignored");

    // Non-push events are ignored.
    let response = send(&env.router, signed("delivery-ping", payload, "ping")).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(body_json(response).await["status"], "ignored");

    // Valid push is accepted and queued.
    let _ = signature;
    let response = send(&env.router, signed("delivery-1", payload, "push")).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    let body = body_json(response).await;
    assert_eq!(body["status"], "queued");
    let deployment_id = body["deployment_id"].as_str().unwrap().to_string();

    // The same delivery id is not processed twice.
    let response = send(&env.router, signed("delivery-1", payload, "push")).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(body_json(response).await["status"], "duplicate");

    // A new delivery for the same branch is accepted; while the first
    // deployment is still active the daemon reports the running deployment.
    let response = send(&env.router, signed("delivery-2", payload, "push")).await;
    assert_eq!(response.status(), StatusCode::ACCEPTED);
    assert_eq!(body_json(response).await["status"], "already_deploying");

    let queued = env.db.get_deployment(&deployment_id).expect("deployment");
    assert_eq!(queued.app_id, app_id);
    assert_eq!(queued.trigger, lithium_core::model::Trigger::Webhook);

    // Deliveries are recorded for replay protection.
    assert!(!env
        .db
        .record_webhook_delivery(&app_id, "delivery-1")
        .expect("record delivery"));
}

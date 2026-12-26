//! Server-side HTML views rendered with Maud.

use chrono::{DateTime, Utc};
use lithium_core::config::DaemonConfig;
use lithium_core::model::{
    Application, BuildStrategy, Deployment, DeploymentState, Domain, EnvVar, User, Volume,
};
use lithium_core::resource::HostSnapshot;
use lithium_runtime::types::{RuntimeState, RuntimeStatus};
use maud::{html, Html, DOCTYPE};

use crate::forms::AppForm;

pub const CSS: &str = include_str!("../../../web/static/css/app.css");
pub const JS: &str = include_str!("../../../web/static/js/app.js");
// Bump the suffix when embedded CSS or JS changes so browsers pick up the new assets.
const CSS_URL: &str = concat!("/static/css/app.css?v=", env!("CARGO_PKG_VERSION"), "-4");
const JS_URL: &str = concat!("/static/js/app.js?v=", env!("CARGO_PKG_VERSION"), "-3");

/// Application row with runtime status for list and overview pages.
pub struct AppView {
    pub app: Application,
    pub status: RuntimeStatus,
    pub cpu_percent: Option<f32>,
    pub domains: Vec<Domain>,
    pub latest: Option<Deployment>,
}

/// Deployment row with the application name.
pub struct DeploymentRow {
    pub deployment: Deployment,
    pub app_name: String,
}

/// Domain row with the application name.
pub struct DomainRow {
    pub domain: Domain,
    pub app_name: String,
}

/// Extra data shown on the application detail page.
pub struct AppDetailData {
    pub deployments: Vec<Deployment>,
    pub deployment_total: u64,
    pub page: u32,
    pub env_vars: Vec<EnvVar>,
    pub volumes: Vec<Volume>,
    pub webhook_secret: Option<String>,
    pub app_logs: Option<String>,
    pub app_logs_error: Option<String>,
    pub log_text: String,
    pub log_stream_id: Option<String>,
    pub log_active: bool,
    pub caddy_enabled: bool,
    pub public_url: Option<String>,
    pub domains: Vec<Domain>,
}

pub(crate) fn fmt_time(dt: Option<DateTime<Utc>>) -> String {
    match dt {
        Some(dt) => dt.format("%Y-%m-%d %H:%M:%S UTC").to_string(),
        None => "—".to_string(),
    }
}

pub(crate) fn fmt_bytes(bytes: Option<u64>) -> String {
    match bytes {
        Some(bytes) if bytes < 1024 * 1024 => format!("{:.0} KiB", bytes as f64 / 1024.0),
        Some(bytes) => {
            let mib = bytes as f64 / 1024.0 / 1024.0;
            if mib >= 1024.0 {
                format!("{:.2} GiB", mib / 1024.0)
            } else {
                format!("{:.1} MiB", mib)
            }
        }
        None => "Unavailable".to_string(),
    }
}

fn fmt_mb(mb: u64) -> String {
    if mb >= 1024 {
        format!("{:.1} GiB", mb as f64 / 1024.0)
    } else {
        format!("{mb} MiB")
    }
}

/// Single-line value with an ellipsis. The full text appears in a tooltip on
/// hover or keyboard focus.
pub(crate) fn tip(value: &str) -> Html {
    if value.is_empty() {
        return html! { span class="muted" { "—" } };
    }
    html! { span class="tip" data-tip=(value) tabindex="0" { (value) } }
}

fn fmt_duration(start: DateTime<Utc>, end: Option<DateTime<Utc>>) -> String {
    let Some(end) = end else {
        return "running".to_string();
    };
    let secs = (end - start).num_seconds().max(0);
    if secs >= 3600 {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    } else if secs >= 60 {
        format!("{}m {}s", secs / 60, secs % 60)
    } else {
        format!("{secs}s")
    }
}

pub(crate) fn short_id(id: &str) -> &str {
    &id[..id.len().min(8)]
}

fn runtime_badge(state: Option<RuntimeState>) -> Html {
    let (class, label) = match state {
        Some(RuntimeState::Running) => ("ok", "Running"),
        Some(RuntimeState::Stopped) => ("", "Stopped"),
        Some(RuntimeState::Failed) => ("danger", "Failed"),
        Some(RuntimeState::Unknown) | None => ("warn", "Unknown"),
    };
    html! { span class={"badge " (class)} { span class="dot" {} (label) } }
}

fn deployment_badge(state: DeploymentState) -> Html {
    let class = match state {
        DeploymentState::Successful => "ok",
        DeploymentState::Failed => "danger",
        DeploymentState::Cancelled => "warn",
        _ => "info",
    };
    html! { span class={"badge " (class)} { span class="dot" {} (state.label()) } }
}

/// Inline SVG icon set (Lucide-style outlines, statically embedded).
fn icon(name: &str) -> Html {
    let body = match name {
        "overview" => {
            r#"<rect x="3" y="3" width="7" height="7" rx="1.5"/><rect x="14" y="3" width="7" height="7" rx="1.5"/><rect x="3" y="14" width="7" height="7" rx="1.5"/><rect x="14" y="14" width="7" height="7" rx="1.5"/>"#
        }
        "apps" => {
            r#"<path d="M21 8 12 3 3 8v8l9 5 9-5z"/><path d="m3 8 9 5 9-5"/><path d="M12 13v8"/>"#
        }
        "deployments" => r#"<path d="M5 12h14"/><path d="m13 6 6 6-6 6"/><path d="M5 5v14"/>"#,
        "servers" => {
            r#"<rect x="3" y="4" width="18" height="7" rx="2"/><rect x="3" y="13" width="18" height="7" rx="2"/><path d="M7 7.5h.01M7 16.5h.01"/>"#
        }
        "domains" => {
            r#"<circle cx="12" cy="12" r="9"/><path d="M3 12h18"/><path d="M12 3c3 3.2 3 14.8 0 18c-3-3.2-3-14.8 0-18z"/>"#
        }
        "guide" => {
            r#"<path d="M4 5.5A2.5 2.5 0 0 1 6.5 3H20v16H6.5A2.5 2.5 0 0 0 4 21.5z"/><path d="M4 19a2 2 0 0 1 2-2h14"/>"#
        }
        "settings" => {
            r#"<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2"/><circle cx="9" cy="17" r="2"/>"#
        }
        "logout" => {
            r#"<path d="M9 21H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h4"/><path d="m16 17 5-5-5-5"/><path d="M21 12H9"/>"#
        }
        "theme" => {
            r#"<circle cx="12" cy="12" r="9"/><path d="M12 3v18"/><path d="M12 3a9 9 0 0 1 0 18z" fill="currentColor" stroke="none"/>"#
        }
        "menu" => r#"<path d="M4 6h16M4 12h16M4 18h16"/>"#,
        "close" => r#"<path d="M6 6l12 12M18 6 6 18"/>"#,
        "panel" => r#"<rect x="3" y="4" width="18" height="16" rx="2"/><path d="M9 4v16"/>"#,
        "cpu" => {
            r#"<rect x="5" y="5" width="14" height="14" rx="2"/><rect x="9" y="9" width="6" height="6"/><path d="M9 2v3M15 2v3M9 19v3M15 19v3M2 9h3M2 15h3M19 9h3M19 15h3"/>"#
        }
        "memory" => {
            r#"<rect x="3" y="7" width="18" height="10" rx="2"/><path d="M7 7v10M11 7v10M15 7v10"/>"#
        }
        "disk" => {
            r#"<ellipse cx="12" cy="6" rx="8" ry="3"/><path d="M4 6v12c0 1.7 3.6 3 8 3s8-1.3 8-3V6"/><path d="M4 12c0 1.7 3.6 3 8 3s8-1.3 8-3"/>"#
        }
        "activity" => r#"<path d="M3 12h4l3-8 4 16 3-8h4"/>"#,
        "check" => r#"<path d="m5 12 5 5L20 6"/>"#,
        "alert" => r#"<path d="M12 3 2 20h20z"/><path d="M12 10v4M12 17h.01"/>"#,
        "host" => {
            r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M7 8h10M7 12h6"/><circle cx="17" cy="16" r="1"/>"#
        }
        "shield" => {
            r#"<path d="M12 3 4 6v6c0 5 3.4 8 8 9 4.6-1 8-4 8-9V6z"/><path d="m9 12 2 2 4-4"/>"#
        }
        "layers" => r#"<path d="m12 3 9 5-9 5-9-5z"/><path d="m3 13 9 5 9-5"/>"#,
        "clock" => r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/>"#,
        "arrow" => r#"<path d="M5 12h14M13 6l6 6-6 6"/>"#,
        _ => r#"<circle cx="12" cy="12" r="4"/>"#,
    };
    Html::from_already_escaped(format!(
        r#"<svg class="icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">{body}</svg>"#
    ))
}

fn nav_item(active: &str, key: &str, href: &str, label: &str, icon_name: &str) -> Html {
    html! {
        a class={"nav-link" (if active == key { " active" } else { "" }
            )} href=(href) aria-current=[if active == key { Some("page") } else { None }] {
            (icon(icon_name))
            span class="nav-text" { (label) }
        }
    }
}

/// Layered L mark that matches the Lithium brand artwork (silver on graphite).
const BRAND_SVG: &str = r##"<svg class="brand-logo" viewBox="0 0 40 40" aria-hidden="true" focusable="false"><defs><linearGradient id="li-grad" x1="0" y1="0" x2="1" y2="1"><stop offset="0%" stop-color="#fbfbfc"/><stop offset="55%" stop-color="#cfd2d8"/><stop offset="100%" stop-color="#84888f"/></linearGradient></defs><path fill="url(#li-grad)" d="M8 5h6v16.5l11-6v6.2L8 29z"/><path fill="url(#li-grad)" opacity=".72" d="M8 29l17-9.3v4.1L8 33z"/><path fill="url(#li-grad)" opacity=".42" d="M8 33l17-9.3v4.1L8 37z"/></svg>"##;

fn brand_mark() -> Html {
    Html::from_already_escaped(BRAND_SVG.to_string())
}

fn theme_button(class: &str) -> Html {
    html! {
        button type="button" class=(class) data-theme-toggle data-tip="Theme" {
            (icon("theme")) span class="nav-text" { "Theme" }
        }
    }
}

fn layout(title: &str, active: &str, user: Option<&User>, csrf: &str, content: Html) -> Html {
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="color-scheme" content="dark light";
                meta name="csrf-token" content=(csrf);
                title { (title) " · Lithium" }
                link rel="stylesheet" href=(CSS_URL);
                link rel="icon" href="data:image/svg+xml,%3Csvg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 32 32'%3E%3Crect width='32' height='32' rx='8' fill='%230d0e11'/%3E%3Cpath d='M9 7h4v12l10-5.4v4L9 23z' fill='%23e4e6ea'/%3E%3Cpath d='M9 23l14-7.6v2.6L9 25.6z' fill='%23b9bdc4'/%3E%3C/svg%3E";
                script src=(JS_URL) defer {}
            }
            body {
                @if let Some(user) = user {
                    div class="layout" {
                        header class="mobile-bar" {
                            button type="button" class="icon-btn" data-nav-open aria-controls="sidebar" aria-expanded="false" aria-label="Open navigation" { (icon("menu")) }
                            a class="brand" href="/" { (brand_mark()) span { "Lithium" } }
                            button type="button" class="icon-btn" data-theme-toggle aria-label="Switch theme" { (icon("theme")) }
                        }
                        div class="backdrop" {}
                        nav class="sidebar" id="sidebar" aria-label="Main navigation" {
                            div class="sidebar-head" {
                                a class="brand" href="/" { (brand_mark()) span class="brand-word" { "Lithium" small { "Control plane" } } }
                                button type="button" class="sidebar-toggle" data-sidebar-collapse aria-controls="sidebar" aria-expanded="true" aria-label="Collapse sidebar" data-tip="Collapse sidebar" { (icon("panel")) }
                                button type="button" class="icon-btn sidebar-close" data-nav-close aria-label="Close navigation" { (icon("close")) }
                            }
                            div class="nav-group" {
                                div class="nav-label" { "Workspace" }
                                (nav_item(active, "overview", "/", "Overview", "overview"))
                                (nav_item(active, "applications", "/apps", "Applications", "apps"))
                                (nav_item(active, "deployments", "/deployments", "Deployments", "deployments"))
                            }
                            div class="nav-group" {
                                div class="nav-label" { "Infrastructure" }
                                (nav_item(active, "servers", "/servers", "Servers", "servers"))
                                (nav_item(active, "domains", "/domains", "Domains", "domains"))
                            }
                            div class="nav-group" {
                                div class="nav-label" { "Resources" }
                                (nav_item(active, "guide", "/guide", "Guide", "guide"))
                                (nav_item(active, "settings", "/settings", "Settings", "settings"))
                            }
                            div class="sidebar-spacer" {}
                            div class="side-status" role="status" {
                                div class="side-status-row" { span { "Daemon" } span class="badge ok" { span class="dot" {} "Online" } }
                                div class="side-status-row" { span { "Signed in" } (tip(&user.username)) }
                            }
                            div class="sidebar-footer" {
                                div class="user-chip" {
                                    div class="avatar" aria-hidden="true" { (user.username.chars().next().unwrap_or('L').to_ascii_uppercase()) }
                                    div class="user-meta" { strong { (user.username) } span { "Administrator" } }
                                }
                                div class="footer-actions" {
                                    (theme_button("btn small"))
                                    form method="post" action="/logout" class="inline" {
                                        input type="hidden" name="_csrf" value=(csrf);
                                        button type="submit" class="btn small" { (icon("logout")) "Sign out" }
                                    }
                                }
                            }
                        }
                        main class="main" id="main" { div class="main-inner" { (content) } }
                    }
                } @else {
                    div class="auth-shell" {
                        aside class="auth-brand" aria-hidden="true" {
                            div class="brand" { (brand_mark()) span class="brand-word" { "Lithium" small { "Control plane" } } }
                            div class="auth-pitch" {
                                h2 { "Lightweight infrastructure, engineered for control." }
                                p { "Deploy, isolate and operate applications on your own Linux server from one compact control plane." }
                                div class="auth-points" {
                                    div class="auth-point" { (icon("layers")) "Native, static and container deployments" }
                                    div class="auth-point" { (icon("shield")) "Isolated runtimes with enforced limits" }
                                    div class="auth-point" { (icon("activity")) "Live deployment logs and instant rollback" }
                                }
                            }
                            div class="auth-foot" { "SELF-HOSTED " span { "·" } " RUST " span { "·" } " SQLITE OR POSTGRESQL" }
                        }
                        main class="auth-form" { div class="auth-card card auth-panel" { (content) } }
                    }
                }
            }
        }
    }
}

/// Wrap page content with the authenticated layout.
pub fn render_page(title: &str, active: &str, user: &User, csrf: &str, content: Html) -> Html {
    layout(title, active, Some(user), csrf, content)
}

pub fn setup_page(error: Option<&str>) -> Html {
    let content = html! {
        div class="brand" { (brand_mark()) span { "Lithium" } }
        h1 { "Initial setup" }
        p class="lead" { "Create the administrator account for this server." }
        @if let Some(error) = error {
            div class="notice danger" role="alert" { (error) }
        }
        form method="post" action="/setup" {
            div class="field" {
                label for="username" { "Username" }
                input id="username" name="username" type="text" required minlength="3" maxlength="32" autocomplete="username" autofocus;
            }
            div class="field" {
                label for="password" { "Password" }
                input id="password" name="password" type="password" required minlength="12" maxlength="128" autocomplete="new-password";
                div class="hint" { "At least 12 characters." }
            }
            div class="field" {
                label for="password_confirm" { "Confirm password" }
                input id="password_confirm" name="password_confirm" type="password" required minlength="12" maxlength="128" autocomplete="new-password";
            }
            button type="submit" class="btn primary block" { "Create administrator" }
        }
        p class="auth-note" {
            "This page is available only until the first administrator exists."
        }
    };
    layout("Initial setup", "", None, "", content)
}

pub fn login_page(error: Option<&str>) -> Html {
    let content = html! {
        div class="brand" { (brand_mark()) span { "Lithium" } }
        h1 { "Sign in" }
        p class="lead" { "Sign in to the management dashboard." }
        @if let Some(error) = error {
            div class="notice danger" role="alert" { (error) }
        }
        form method="post" action="/login" {
            div class="field" {
                label for="username" { "Username" }
                input id="username" name="username" type="text" required autocomplete="username" autofocus;
            }
            div class="field" {
                label for="password" { "Password" }
                input id="password" name="password" type="password" required autocomplete="current-password";
            }
            button type="submit" class="btn primary block" { (icon("arrow")) "Sign in" }
        }
        p class="auth-note" { "Access is limited to the administrator account configured on this server." }
    };
    layout("Sign in", "", None, "", content)
}

pub fn error_page(
    title: &str,
    message: &str,
    back_href: &str,
    user: Option<&User>,
    csrf: &str,
) -> Html {
    let content = html! {
        div class="topbar" { div { h1 { (title) } } }
        div class="card" {
            div class="notice danger" { (message) }
            a class="btn" href=(back_href) { "Go back" }
        }
    };
    let active = if back_href.starts_with("/apps") {
        "applications"
    } else {
        ""
    };
    layout(title, active, user, csrf, content)
}

#[allow(clippy::too_many_arguments)]
pub fn overview_page(
    user: &User,
    csrf: &str,
    snapshot: &HostSnapshot,
    data_dir_free_mb: Option<u64>,
    apps: &[AppView],
    recent: &[DeploymentRow],
    config: &DaemonConfig,
    caddy_enabled: bool,
    privd_status: &str,
) -> Html {
    let running = apps
        .iter()
        .filter(|a| a.status.state == Some(RuntimeState::Running))
        .count();
    let failed = apps
        .iter()
        .filter(|a| {
            a.status.state == Some(RuntimeState::Failed)
                || a.status.oom_killed
                || a.latest
                    .as_ref()
                    .map(|d| d.state == DeploymentState::Failed)
                    .unwrap_or(false)
        })
        .count();
    let memory_used = snapshot.memory_used_kb.map(|kb| kb / 1024);
    let memory_total = snapshot.total_memory_kb.map(|kb| kb / 1024);
    let memory_ratio = match (memory_used, memory_total) {
        (Some(used), Some(total)) if total > 0 => {
            Some((used as f64 * 100.0 / total as f64).clamp(0.0, 100.0))
        }
        _ => None,
    };
    let memory_pct = match (memory_ratio, memory_used, memory_total) {
        (Some(ratio), Some(used), Some(total)) => {
            format!("{ratio:.1}% of {total} MiB ({used} MiB used)")
        }
        _ => "Unavailable".to_string(),
    };
    let memory_meter = match memory_ratio {
        Some(r) if r >= 90.0 => "meter danger",
        Some(r) if r >= 75.0 => "meter warn",
        _ => "meter",
    };
    let helper_label = format!("Privileged helper: {privd_status}");
    let content = html! {
        div class="topbar" {
            div {
                h1 { "Overview" }
                div class="subtitle" { "Host status and recent deployment activity" }
            }
            div class="btn-row" {
                a class="btn primary" href="/apps/new" { "New application" }
            }
        }
        div class="grid cols-4" {
            div class="card stat-card" {
                div class="stat-head" { div class="card-title" { "Hostname" } span class="stat-icon" { (icon("host")) } }
                div class="stat mono" style="font-size:15px" { (snapshot.hostname.as_deref().unwrap_or("Unavailable")) }
                div class="stat-note" { (snapshot.arch) " · " (snapshot.cgroup.map(|c| c.label()).unwrap_or("cgroups unavailable")) }
                div class="stat-note" { (snapshot.os.as_deref().unwrap_or("Unavailable")) " · " (snapshot.kernel.as_deref().unwrap_or("kernel unavailable")) }
            }
            div class="card stat-card" {
                div class="stat-head" { div class="card-title" { "CPU" } span class="stat-icon" { (icon("cpu")) } }
                div class="stat" { (snapshot.cpu_count) " " small { "cores" } }
                div class="stat-note" {
                    @if let Some(load) = snapshot.load_average {
                        "Load average " (format!("{:.2} {:.2} {:.2}", load[0], load[1], load[2]))
                    } @else { "Load average unavailable" }
                }
            }
            div class="card stat-card" {
                div class="stat-head" { div class="card-title" { "Memory" } span class="stat-icon" { (icon("memory")) } }
                div class="stat" { (memory_used.map(|m| format!("{m} MiB")).unwrap_or_else(|| "Unavailable".into())) }
                @if let Some(ratio) = memory_ratio {
                    div class=(memory_meter) role="meter" aria-label="Memory utilization" aria-valuemin="0" aria-valuemax="100" aria-valuenow=(format!("{ratio:.0}")) {
                        span style=(format!("width:{ratio:.1}%")) {}
                    }
                }
                div class="stat-note" { (memory_pct) }
            }
            div class="card stat-card" {
                div class="stat-head" { div class="card-title" { "Data filesystem free" } span class="stat-icon" { (icon("disk")) } }
                div class="stat" { (data_dir_free_mb.map(fmt_mb).unwrap_or_else(|| "Unavailable".into())) }
                div class="stat-note" { "Checked on demand" }
            }
        }
        div class="grid cols-4" style="margin-top:14px" {
            div class="card stat-card" {
                div class="stat-head" { div class="card-title" { "Running applications" } span class="stat-icon" { (icon("activity")) } }
                div class="stat" { (running) }
                div class="stat-note" { "of " (apps.len()) " managed" }
            }
            div class="card stat-card" {
                div class="stat-head" { div class="card-title" { "Failed applications" } span class="stat-icon" { (icon("alert")) } }
                div class="stat" { (failed) }
                div class="stat-note" { "Runtime or deployment failure" }
            }
            div class="card stat-card" {
                div class="stat-head" { div class="card-title" { "Privileged helper" } span class="stat-icon" { (icon("shield")) } }
                div style="margin-top:4px" {
                    span class={"badge " (if privd_status.starts_with("ok") { "ok" } else { "warn" })} { span class="dot" {} (tip(&helper_label)) }
                }
                div class="stat-note" { "Required for deployments and service control" }
            }
            div class="card stat-card" {
                div class="stat-head" { div class="card-title" { "Caddy integration" } span class="stat-icon" { (icon("domains")) } }
                div style="margin-top:4px" {
                    span class={"badge " (if caddy_enabled { "ok" } else { "" })} { span class="dot" {} (if caddy_enabled { "Enabled" } else { "Disabled" }) }
                }
                div class="stat-note" { "Reverse proxy and automatic HTTPS" }
            }
        }
        div class="section" {
            div class="section-head" { h2 { "Applications" } a href="/apps" { "View all" } }
            div class="card tight" {
                @if apps.is_empty() {
                    div class="muted" style="padding:14px" { "No applications yet. Create one to start deploying." }
                } @else {
                    table {
                        thead { tr { th { "Application" } th { "Runtime" } th { "Status" } th { "CPU" } th { "Memory" } th { "Domains" } th { "Last deployment" } } }
                        tbody {
                            @for view in apps.iter().take(8) {
                                tr {
                                    td { a href={"/apps/" (view.app.id)} { (tip(&view.app.name)) } }
                                    td { (view.app.runtime.label()) }
                                    td { (runtime_badge(view.status.state)) }
                                    td class="num" { (view.cpu_percent.map(|c| format!("{c:.1}%")).unwrap_or_else(|| "—".into())) }
                                    td class="num" { (fmt_bytes(view.status.memory_bytes)) }
                                    td class="small" { (tip(&format_domains(&view.domains))) }
                                    td class="small muted" { (fmt_time(view.app.last_deployed_at)) }
                                }
                            }
                        }
                    }
                }
            }
        }
        div class="two-col section" {
            div {
                div class="section-head" { h2 { "Recent deployments" } a href="/deployments" { "View all" } }
                div class="card tight" {
                    @if recent.is_empty() {
                        div class="muted" style="padding:14px" { "No deployments yet." }
                    } @else {
                        table {
                            thead { tr { th { "Deployment" } th { "Application" } th { "State" } th { "Started" } } }
                            tbody {
                                @for row in recent.iter().take(8) {
                                    tr {
                                        td class="mono" { a href={"/deployments/" (row.deployment.id)} { (short_id(&row.deployment.id)) } }
                                        td { (row.app_name) }
                                        td { (deployment_badge(row.deployment.state)) }
                                        td class="small muted" { (fmt_time(Some(row.deployment.started_at))) }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            div class="card" {
                div class="card-title" { "Current resource limits" }
                dl class="kv" style="grid-template-columns: 1fr auto" {
                    dt { "Build concurrency" } dd { (config.build_concurrency) }
                    dt { "Build memory limit" } dd { (config.build_memory_mb) " MiB" }
                    dt { "Build CPU quota" } dd { (config.build_cpu_quota_percent) "%" }
                    dt { "Build timeout" } dd { (config.build_timeout_secs) " s" }
                    dt { "Worker threads" } dd { (config.worker_threads) }
                    dt { "Listen address" } dd class="mono" { (config.bind) }
                }
                a class="btn small" style="margin-top:10px" href="/settings" { "Manage settings" }
            }
        }
    };
    layout("Overview", "overview", Some(user), csrf, content)
}

fn format_domains(domains: &[Domain]) -> String {
    if domains.is_empty() {
        "—".to_string()
    } else {
        domains
            .iter()
            .map(|d| d.hostname.clone())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

pub fn apps_page(apps: &[AppView], _csrf: &str) -> Html {
    html! {
        div class="topbar" {
            div {
                h1 { "Applications" }
                div class="subtitle" { (apps.len()) " managed application(s)" }
            }
            div class="btn-row" { a class="btn primary" href="/apps/new" { "New application" } }
        }
        div class="card tight" {
            @if apps.is_empty() {
                div style="padding:24px;text-align:center" {
                    p { "No applications yet." }
                    a class="btn primary" href="/apps/new" { "Create your first application" }
                }
            } @else {
                table {
                    thead { tr { th { "Application" } th { "Runtime" } th { "Status" } th { "Domains" } th { "Memory" } th { "Last deployment" } th { "Actions" } } }
                    tbody {
                        @for view in apps {
                            tr {
                                td {
                                    a href={"/apps/" (view.app.id)} { strong { (tip(&view.app.name)) } }
                                    div class="small muted mono" { (view.app.id) }
                                }
                                td { (view.app.runtime.label()) span class="small muted" { " · " (view.app.build_strategy.label()) } }
                                td { (runtime_badge(view.status.state)) }
                                td class="small" { (tip(&format_domains(&view.domains))) }
                                td class="num" { (fmt_bytes(view.status.memory_bytes)) }
                                td class="small muted" { (fmt_time(view.app.last_deployed_at)) }
                                td {
                                    div class="btn-row" {
                                        a class="btn small" href={"/apps/" (view.app.id)} { "Open" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Render the application form used for creating and editing applications.
pub fn app_form_fields(form: &AppForm, csrf: &str, submit_label: &str) -> Html {
    html! {
        input type="hidden" name="_csrf" value=(csrf);
        h3 { "General" }
        div class="form-grid" style="margin-top:8px" {
            div class="field" {
                label for="name" { "Name" }
                input id="name" name="name" type="text" required maxlength="120" value=(form.name);
            }
            div class="field" {
                label for="description" { "Description" }
                input id="description" name="description" type="text" maxlength="2000" value=(form.description);
            }
            div class="field" {
                label for="repo_url" { "Repository URL" }
                input id="repo_url" name="repo_url" type="text" placeholder="https://github.com/owner/repo.git" value=(form.repo_url);
                div class="hint" { "HTTPS or SSH URL. Do not embed credentials." }
            }
            div class="field" {
                label for="branch" { "Branch" }
                input id="branch" name="branch" type="text" value=(if form.branch.is_empty() { "main" } else { &form.branch });
            }
            div class="field" {
                label for="commit_sha" { "Commit SHA (optional)" }
                input id="commit_sha" name="commit_sha" type="text" value=(form.commit_sha);
                div class="hint" { "Leave empty to deploy the branch head." }
            }
            div class="field" {
                label for="port" { "Application port" }
                input id="port" name="port" type="number" min="1" max="65535" value=(form.port);
            }
            div class="field" {
                label for="build_strategy" { "Build strategy" }
                select id="build_strategy" name="build_strategy" {
                    @for (value, label) in [("native", "Native (systemd)"), ("static", "Static website"), ("railpack", "Railpack"), ("dockerfile", "Dockerfile"), ("compose", "Docker Compose")] {
                        option value=(value) selected[form.build_strategy == value || (form.build_strategy.is_empty() && value == "native")] { (label) }
                    }
                }
            }
            div class="field" {
                label for="runtime" { "Runtime" }
                select id="runtime" name="runtime" {
                    @for (value, label) in [("systemd", "systemd (native)"), ("podman", "Podman"), ("docker", "Docker")] {
                        option value=(value) selected[form.runtime == value || (form.runtime.is_empty() && value == "systemd")] { (label) }
                    }
                }
            }
        }

        div class="section" { h3 { "Build and start" } }
        div class="form-grid" style="margin-top:8px" {
            div class="field full" {
                label for="build_command" { "Build command" }
                input id="build_command" name="build_command" type="text" placeholder="npm ci && npm run build" value=(form.build_command);
                div class="hint" { "Runs as the unprivileged lithiumd user. Leave empty to use detected defaults." }
            }
            div class="field full" {
                label for="start_command" { "Start command" }
                input id="start_command" name="start_command" type="text" placeholder="node server.js" value=(form.start_command);
                div class="hint" { "Required for native applications unless it can be detected." }
            }
            div class="field" {
                label for="base_dir" { "Base directory" }
                input id="base_dir" name="base_dir" type="text" placeholder="." value=(form.base_dir);
            }
            div class="field" {
                label for="output_dir" { "Static output directory" }
                input id="output_dir" name="output_dir" type="text" placeholder="dist" value=(form.output_dir);
            }
            div class="field" {
                label for="dockerfile" { "Dockerfile path" }
                input id="dockerfile" name="dockerfile" type="text" placeholder="Dockerfile" value=(form.dockerfile);
            }
            div class="field" {
                label for="build_context" { "Build context" }
                input id="build_context" name="build_context" type="text" placeholder="." value=(form.build_context);
            }
            div class="field" {
                label for="target_stage" { "Multi-stage target" }
                input id="target_stage" name="target_stage" type="text" value=(form.target_stage);
            }
            div class="field" {
                label for="build_args" { "Build arguments (one KEY=VALUE per line)" }
                textarea id="build_args" name="build_args" rows="2" { (form.build_args) }
            }
        }
        div class="form-grid" {
            div class="field" {
                label for="persistent_dirs" { "Persistent directories" }
                textarea id="persistent_dirs" name="persistent_dirs" rows="2" { (form.persistent_dirs) }
                div class="hint" { "Relative paths linked to the application data directory in every release." }
            }
            div class="field" {
                label { "Build limits" }
                div class="form-grid" {
                    div { input aria-label="Build memory MiB" name="build_memory_mb" type="number" min="64" placeholder="Memory MiB" value=(form.build_memory_mb); }
                    div { input aria-label="Build CPU quota percent" name="build_cpu_quota_percent" type="number" min="1" placeholder="CPU quota %" value=(form.build_cpu_quota_percent); }
                    div { input aria-label="Build timeout seconds" name="build_timeout_secs" type="number" min="10" placeholder="Timeout seconds" value=(form.build_timeout_secs); }
                }
            }
        }
        label class="checkbox" {
            input type="checkbox" name="cache" checked[form.cache.is_some()];
            "Keep dependency caches between builds"
        }

        div class="section" { h3 { "Runtime and resources" } }
        div class="form-grid" style="margin-top:8px" {
            div class="field" {
                label for="restart_policy" { "Restart policy" }
                select id="restart_policy" name="restart_policy" {
                    @for (value, label) in [("on-failure", "On failure"), ("always", "Always"), ("never", "Never")] {
                        option value=(value) selected[form.restart_policy == value || (form.restart_policy.is_empty() && value == "on-failure")] { (label) }
                    }
                }
            }
            div class="field" {
                label for="startup_timeout_secs" { "Startup timeout (seconds)" }
                input id="startup_timeout_secs" name="startup_timeout_secs" type="number" min="1" max="600" value=(form.startup_timeout_secs);
            }
            div class="field" {
                label for="shutdown_timeout_secs" { "Shutdown timeout (seconds)" }
                input id="shutdown_timeout_secs" name="shutdown_timeout_secs" type="number" min="1" max="600" value=(form.shutdown_timeout_secs);
            }
            div class="field" {
                label for="tasks_max" { "Task limit (TasksMax / pids)" }
                input id="tasks_max" name="tasks_max" type="number" min="1" value=(form.tasks_max);
            }
            div class="field" {
                label for="memory_high_mb" { "MemoryHigh (MiB)" }
                input id="memory_high_mb" name="memory_high_mb" type="number" min="16" value=(form.memory_high_mb);
            }
            div class="field" {
                label for="memory_max_mb" { "MemoryMax (MiB)" }
                input id="memory_max_mb" name="memory_max_mb" type="number" min="16" value=(form.memory_max_mb);
            }
            div class="field" {
                label for="cpu_quota_percent" { "CPUQuota (% of one core)" }
                input id="cpu_quota_percent" name="cpu_quota_percent" type="number" min="1" max="6400" value=(form.cpu_quota_percent);
            }
            div class="field" {
                label for="cpu_weight" { "CPUWeight (1-10000)" }
                input id="cpu_weight" name="cpu_weight" type="number" min="1" max="10000" value=(form.cpu_weight);
            }
        }

        div class="section" { h3 { "Health check" } }
        div class="form-grid" style="margin-top:8px" {
            div class="field" {
                label for="health_http_path" { "HTTP path" }
                input id="health_http_path" name="health_http_path" type="text" placeholder="/health" value=(form.health_http_path);
            }
            div class="field" {
                label for="health_tcp_port" { "TCP port" }
                input id="health_tcp_port" name="health_tcp_port" type="number" min="1" max="65535" value=(form.health_tcp_port);
                div class="hint" { "The application port is used when this is empty." }
            }
            div class="field" {
                label for="health_timeout_secs" { "Probe timeout (seconds)" }
                input id="health_timeout_secs" name="health_timeout_secs" type="number" min="1" value=(if form.health_timeout_secs.is_empty() { "5" } else { &form.health_timeout_secs });
            }
            div class="field" {
                label for="health_interval_secs" { "Probe interval (seconds)" }
                input id="health_interval_secs" name="health_interval_secs" type="number" min="1" value=(if form.health_interval_secs.is_empty() { "2" } else { &form.health_interval_secs });
            }
            div class="field" {
                label for="health_retries" { "Attempts" }
                input id="health_retries" name="health_retries" type="number" min="1" max="100" value=(if form.health_retries.is_empty() { "5" } else { &form.health_retries });
            }
            div class="field" {
                label for="health_start_period_secs" { "Start period (seconds)" }
                input id="health_start_period_secs" name="health_start_period_secs" type="number" min="0" value=(form.health_start_period_secs);
            }
        }
        label class="checkbox" {
            input type="checkbox" name="enabled" checked[form.enabled.is_some()];
            "Application enabled"
        }
        div class="btn-row" style="margin-top:12px" {
            button type="submit" class="btn primary" { (submit_label) }
        }
    }
}

pub fn app_new_page(csrf: &str, error: Option<&str>, form: &AppForm) -> Html {
    html! {
        div class="topbar" {
            div {
                h1 { "New application" }
                div class="subtitle" { "Configure how Lithium builds and runs this application" }
            }
            a class="btn" href="/apps" { "Cancel" }
        }
        @if let Some(error) = error {
            div class="notice danger" role="alert" { (error) }
        }
        div class="notice" {
            "Native execution runs each application as its own unprivileged Linux user with systemd resource limits and filesystem restrictions. This isolates processes and resources, but it is not equivalent to a container security boundary."
        }
        form method="post" action="/apps" class="card" {
            (app_form_fields(form, csrf, "Create application"))
        }
    }
}

pub fn app_edit_page(app: &Application, csrf: &str, error: Option<&str>, form: &AppForm) -> Html {
    html! {
        div class="topbar" {
            div {
                h1 { "Edit " (app.name) }
                div class="subtitle mono" { (app.id) }
            }
            a class="btn" href={"/apps/" (app.id)} { "Cancel" }
        }
        @if let Some(error) = error {
            div class="notice danger" role="alert" { (error) }
        }
        div class="notice warn" {
            "Changes to build, runtime, or resource settings take effect on the next deployment. Use Deploy after saving."
        }
        form method="post" action={"/apps/" (app.id) "/edit"} class="card" {
            (app_form_fields(form, csrf, "Save changes"))
        }
    }
}

pub fn app_detail_page(view: &AppView, tab: &str, csrf: &str, data: &AppDetailData) -> Html {
    let app = &view.app;
    let tabs = [
        ("overview", "Overview"),
        ("deployments", "Deployments"),
        ("logs", "Logs"),
        ("env", "Environment"),
        ("domains", "Domains"),
        ("storage", "Storage"),
        ("resources", "Resources"),
        ("settings", "Settings"),
    ];
    let latest_active = view
        .latest
        .as_ref()
        .map(|d| d.state.is_active())
        .unwrap_or(false);
    html! {
        div class="topbar" {
            div {
                h1 { (app.name) }
                div class="subtitle" { span class="mono" { (app.id) } " · " (app.build_strategy.label()) " on " (app.runtime.label()) }
            }
            div class="btn-row" {
                form method="post" action={"/apps/" (app.id) "/deploy"} class="inline" {
                    input type="hidden" name="_csrf" value=(csrf);
                    button type="submit" class="btn primary" { "Deploy" }
                }
                @if view.status.state == Some(RuntimeState::Running) {
                    form method="post" action={"/apps/" (app.id) "/restart"} class="inline" {
                        input type="hidden" name="_csrf" value=(csrf);
                        button type="submit" class="btn" { "Restart" }
                    }
                    form method="post" action={"/apps/" (app.id) "/stop"} class="inline" {
                        input type="hidden" name="_csrf" value=(csrf);
                        button type="submit" class="btn" { "Stop" }
                    }
                } @else {
                    form method="post" action={"/apps/" (app.id) "/start"} class="inline" {
                        input type="hidden" name="_csrf" value=(csrf);
                        button type="submit" class="btn" disabled[app.build_strategy == BuildStrategy::Static] { "Start" }
                    }
                }
                a class="btn" href={"/apps/" (app.id) "/edit"} { "Edit" }
            }
        }
        div class="tabs" {
            @for (key, label) in tabs {
                a class={"tab" (if tab == key { " active" } else { "" })} href={"/apps/" (app.id) "?tab=" (key)} { (label) }
            }
        }
        @if app.build_strategy == BuildStrategy::Native {
            div class="notice" {
                "This application runs natively as user " code { "lithium-" (app.id) } " with systemd resource limits and filesystem hardening. Native execution is process and resource isolation, not a container security boundary."
            }
        }
        @if app.build_strategy == BuildStrategy::Static && !data.caddy_enabled {
            div class="notice warn" {
                "Static applications are served by Caddy. The Caddy integration is disabled, so no domain route is active."
            }
        }
        @match tab {
            "deployments" => (app_deployments_tab(app, csrf, data)),
            "logs" => (app_logs_tab(view, data)),
            "env" => (app_env_tab(app, csrf, data)),
            "domains" => (app_domains_tab(app, csrf, data)),
            "storage" => (app_storage_tab(app, csrf, data)),
            "resources" => (app_resources_tab(app)),
            "settings" => (app_settings_tab(app, csrf)),
            _ => (app_overview_tab(view, csrf, data, latest_active)),
        }
    }
}

fn app_overview_tab(view: &AppView, csrf: &str, data: &AppDetailData, latest_active: bool) -> Html {
    let app = &view.app;
    let webhook_url = match &data.public_url {
        Some(base) => format!("{}/webhooks/{}", base.trim_end_matches('/'), app.id),
        None => format!("/webhooks/{}", app.id),
    };
    html! {
        div class="two-col" {
            div {
                div class="card" {
                    div class="card-title" { "Runtime status" }
                    div class="btn-row" {
                        (runtime_badge(view.status.state))
                        span class="muted small" { (tip(&view.status.detail.clone().unwrap_or_default())) }
                    }
                    dl class="kv" style="margin-top:12px" {
                        dt { "Process ID" } dd class="mono" { (view.status.pid.map(|p| p.to_string()).unwrap_or_else(|| "—".into())) }
                        dt { "Memory usage" } dd { (fmt_bytes(view.status.memory_bytes)) }
                        dt { "CPU usage" } dd { (view.cpu_percent.map(|c| format!("{c:.1}%")).unwrap_or_else(|| "Unavailable".into())) }
                        dt { "Out-of-memory kill" } dd { (if view.status.oom_killed { "Detected" } else { "No" }) }
                        dt { "Repository" } dd class="mono small" { (tip(app.repo_url.as_deref().unwrap_or(""))) }
                        dt { "Branch" } dd class="mono" { (app.branch) }
                        dt { "Port" } dd { (app.port.map(|p| p.to_string()).unwrap_or_else(|| "—".into())) }
                        dt { "Last deployment" } dd { (fmt_time(app.last_deployed_at)) }
                    }
                }
                div class="card section" {
                    div class="card-title" { "Configured limits" }
                    @if app.resources == Default::default() {
                        div class="muted" { "No resource limits are configured. The application can use all host resources." }
                    } @else {
                        dl class="kv" {
                            @if let Some(v) = app.resources.memory_high_mb { dt { "MemoryHigh" } dd { (v) " MiB" } }
                            @if let Some(v) = app.resources.memory_max_mb { dt { "MemoryMax" } dd { (v) " MiB" } }
                            @if let Some(v) = app.resources.cpu_quota_percent { dt { "CPUQuota" } dd { (v) "%" } }
                            @if let Some(v) = app.resources.cpu_weight { dt { "CPUWeight" } dd { (v) } }
                            @if let Some(v) = app.resources.tasks_max { dt { "TasksMax" } dd { (v) } }
                        }
                    }
                }
                @if let Some(latest) = &view.latest {
                    div class="card section" {
                        div class="card-title" { "Latest deployment" }
                        div class="btn-row" {
                            a class="mono" href={"/deployments/" (latest.id)} { (short_id(&latest.id)) }
                            (deployment_badge(latest.state))
                            @if latest_active {
                                form method="post" action={"/deployments/" (latest.id) "/cancel"} class="inline" {
                                    input type="hidden" name="_csrf" value=(csrf);
                                    button type="submit" class="btn small danger" { "Cancel deployment" }
                                }
                            }
                        }
                        @if let Some(error) = &latest.error {
                            div class="notice danger small" style="margin-top:8px" { (error) }
                        }
                    }
                }
            }
            div {
                div class="card" {
                    div class="card-title" { "Webhook" }
                    p class="small muted" { "Send repository push events to this URL. Requests are verified with the HMAC-SHA256 signature of the secret below." }
                    div class="small mono" style="margin-bottom:8px" { (tip(&webhook_url)) }
                    @if let Some(secret) = &data.webhook_secret {
                        div class="small muted" { "Signing secret" }
                        div class="mono small" style="margin-bottom:8px" { (tip(secret)) }
                        div class="btn-row" {
                            button type="button" class="btn small" data-copy=(secret) { "Copy secret" }
                            form method="post" action={"/apps/" (app.id) "/webhook/rotate"} class="inline" data-confirm="Rotate the webhook secret? The old secret stops working immediately." {
                                input type="hidden" name="_csrf" value=(csrf);
                                button type="submit" class="btn small" { "Rotate secret" }
                            }
                        }
                    }
                }
                div class="card section" {
                    div class="card-title" { "Domains" }
                    @if view.domains.is_empty() {
                        div class="small muted" { "No domains configured." }
                    } @else {
                        @for domain in &view.domains {
                            div class="small" { span class="mono" { (tip(&domain.hostname)) } " → port " (domain.port) }
                        }
                    }
                    a class="btn small" style="margin-top:8px" href={"/apps/" (app.id) "?tab=domains"} { "Manage domains" }
                }
            }
        }
    }
}

fn app_deployments_tab(app: &Application, csrf: &str, data: &AppDetailData) -> Html {
    let page = data.page.max(1);
    let page_size = 15u64;
    let current_success = app.last_deployed_at;
    html! {
        div class="card tight" {
            @if data.deployments.is_empty() {
                div class="muted" style="padding:16px" { "No deployments yet. Use Deploy to start the first deployment." }
            } @else {
                table {
                    thead { tr { th { "Deployment" } th { "State" } th { "Commit" } th { "Trigger" } th { "Started" } th { "Duration" } th { "Actions" } } }
                    tbody {
                        @for dep in &data.deployments {
                            tr {
                                td class="mono" { a href={"/deployments/" (dep.id)} { (short_id(&dep.id)) } }
                                td { (deployment_badge(dep.state)) }
                                td class="mono small" { (dep.commit_sha.as_deref().map(|s| s[..s.len().min(10)].to_string()).unwrap_or_else(|| "—".into())) }
                                td class="small" { (dep.trigger.as_str()) }
                                td class="small muted" { (fmt_time(Some(dep.started_at))) }
                                td class="small" { (fmt_duration(dep.started_at, dep.finished_at)) }
                                td {
                                    div class="btn-row" {
                                        a class="btn small" href={"/deployments/" (dep.id)} { "Logs" }
                                        @if dep.state == DeploymentState::Successful {
                                            @if current_success.map(|t| t > dep.started_at).unwrap_or(false) {
                                                form method="post" action={"/apps/" (app.id) "/rollback"} class="inline" data-confirm="Roll back to this deployment? A new deployment record is created and the current release is replaced." {
                                                    input type="hidden" name="_csrf" value=(csrf);
                                                    input type="hidden" name="deployment_id" value=(dep.id);
                                                    button type="submit" class="btn small" { "Roll back" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        div class="pagination" {
            div { "Page " (page) " · " (data.deployment_total) " deployment(s)" }
            div class="btn-row" {
                @if page > 1 { a class="btn small" href={"/apps/" (app.id) "?tab=deployments&page=" (page - 1)} { "Previous" } }
                @if (page as u64) * page_size < data.deployment_total { a class="btn small" href={"/apps/" (app.id) "?tab=deployments&page=" (page + 1)} { "Next" } }
            }
        }
    }
}

fn app_logs_tab(_view: &AppView, data: &AppDetailData) -> Html {
    html! {
        div class="card" {
            div class="section-head" {
                h2 { "Latest deployment log" }
                @if let Some(id) = &data.log_stream_id {
                    div class="btn-row" {
                        a class="btn small" href={"/deployments/" (id)} { "Open deployment" }
                        a class="btn small" href={"/deployments/" (id) "/logs/download"} { "Download log" }
                    }
                }
            }
            @if data.log_text.is_empty() {
                div class="empty" { span class="empty-icon" { (icon("deployments")) } "No deployment logs yet." }
            } @else {
                div class="log-shell" {
                    div class="log-head" {
                        span class="log-title" { span class="log-dots" { i {} i {} i {} } "deployment.log" }
                        span class="log-tools" {
                            span class="log-live" data-log-status role="status" { span class="dot" {} span data-log-status-text { "Loading" } }
                            label class="log-toggle" { input type="checkbox" data-log-autoscroll checked; "Follow output" }
                        }
                    }
                    pre class="log" data-log-active=(if data.log_active { "true" } else { "false" })
                        data-log-live=(if data.log_active { "true" } else { "false" })
                        data-log-stream=(data.log_stream_id.as_ref().map(|id| format!("/deployments/{id}/stream")).unwrap_or_default()) { (data.log_text) }
                }
            }
        }
        div class="card section" {
            div class="section-head" { h2 { "Application runtime logs" } span class="small muted" { "Last 300 lines" } }
            @if let Some(error) = &data.app_logs_error {
                div class="notice warn" { (error) }
            } @else if let Some(logs) = &data.app_logs {
                @if logs.trim().is_empty() {
                    div class="muted" { "No runtime log output is available." }
                } @else {
                    pre class="log" { (logs) }
                }
            } @else {
                div class="muted" { "Runtime logs are not available for this application." }
            }
        }
    }
}

fn app_env_tab(app: &Application, csrf: &str, data: &AppDetailData) -> Html {
    html! {
        div class="card" {
            div class="section-head" { h2 { "Environment variables" } span class="small muted" { "Secret values are never shown again after saving." } }
            @if data.env_vars.is_empty() {
                div class="muted" { "No environment variables configured." }
            } @else {
                table {
                    thead { tr { th { "Key" } th { "Value" } th { "Scope" } th { "Type" } th {} } }
                    tbody {
                        @for var in &data.env_vars {
                            tr {
                                td class="mono" { (var.key) }
                                td class="mono small" {
                                    @if var.is_secret { span class="badge" { "••••••••" } } @else { (tip(&var.value)) }
                                }
                                td class="small" { (var.scope.as_str()) }
                                td class="small" { (if var.is_secret { "Secret" } else { "Plain" }) }
                                td {
                                    form method="post" action={"/apps/" (app.id) "/env/delete"} class="inline" data-confirm=(format!("Delete environment variable {}?", var.key)) {
                                        input type="hidden" name="_csrf" value=(csrf);
                                        input type="hidden" name="key" value=(var.key);
                                        button type="submit" class="btn small danger" { "Delete" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        div class="card section" {
            h2 { "Add or update variable" }
            form method="post" action={"/apps/" (app.id) "/env"} style="margin-top:10px" {
                input type="hidden" name="_csrf" value=(csrf);
                div class="form-grid" {
                    div class="field" {
                        label for="key" { "Key" }
                        input id="key" name="key" type="text" required pattern="[A-Za-z_][A-Za-z0-9_]*" maxlength="128";
                    }
                    div class="field" {
                        label for="scope" { "Scope" }
                        select id="scope" name="scope" {
                            option value="both" { "Build and runtime" }
                            option value="runtime" { "Runtime only" }
                            option value="build" { "Build only" }
                        }
                    }
                    div class="field full" {
                        label for="value" { "Value" }
                        textarea id="value" name="value" rows="2" {}
                    }
                    div class="field full" {
                        label class="checkbox" {
                            input type="checkbox" name="is_secret" value="on";
                            "Secret value (masked after saving)"
                        }
                    }
                }
                button type="submit" class="btn primary" { "Save variable" }
            }
        }
    }
}

fn app_domains_tab(app: &Application, csrf: &str, data: &AppDetailData) -> Html {
    let default_port = app.port.unwrap_or(80);
    html! {
        @if !data.caddy_enabled {
            div class="notice warn" {
                "The Caddy integration is disabled in the Lithium configuration. Domains can be stored now, but no route or TLS certificate is provisioned until Caddy is enabled."
            }
        }
        div class="card" {
            div class="section-head" { h2 { "Domains" } }
            @if data.domains.is_empty() {
                div class="muted" { "No domains configured for this application." }
            } @else {
                table {
                    thead { tr { th { "Domain" } th { "Backend port" } th { "HTTPS" } th { "Added" } th {} } }
                    tbody {
                        @for domain in &data.domains {
                            tr {
                                td class="mono" { (tip(&domain.hostname)) }
                                td class="num" { (domain.port) }
                                td { span class={"badge " (if domain.https { "ok" } else { "" })} { (if domain.https { "Automatic HTTPS" } else { "HTTP only" }) } }
                                td class="small muted" { (fmt_time(Some(domain.created_at))) }
                                td {
                                    form method="post" action={"/domains/" (domain.id) "/delete"} class="inline" data-confirm=(format!("Delete domain {}?", domain.hostname)) {
                                        input type="hidden" name="_csrf" value=(csrf);
                                        button type="submit" class="btn small danger" { "Delete" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        div class="card section" {
            h2 { "Add domain" }
            form method="post" action={"/apps/" (app.id) "/domains"} style="margin-top:10px" {
                input type="hidden" name="_csrf" value=(csrf);
                div class="form-grid" {
                    div class="field" {
                        label for="hostname" { "Domain name" }
                        input id="hostname" name="hostname" type="text" required placeholder="app.example.com";
                        div class="hint" { "Point an A or AAAA record for this name to this server before enabling HTTPS." }
                    }
                    div class="field" {
                        label for="port" { "Backend port" }
                        input id="port" name="port" type="number" min="1" max="65535" value=(default_port);
                    }
                }
                label class="checkbox" {
                    input type="checkbox" name="https" value="on" checked;
                    "Provision HTTPS automatically through Caddy"
                }
                button type="submit" class="btn primary" { "Add domain" }
            }
        }
        div class="card section" {
            h2 { "DNS guidance" }
            p class="small muted" style="margin-top:8px" {
                "Create a DNS record for the domain that points to this server's public IP address. For automatic HTTPS, Caddy obtains a certificate through ACME after the DNS record resolves to this server and ports 80 and 443 are reachable. Certificate issuance is performed by Caddy; Lithium reports configuration success only after Caddy accepts and reloads the configuration."
            }
        }
    }
}

fn app_storage_tab(app: &Application, csrf: &str, data: &AppDetailData) -> Html {
    html! {
        div class="card" {
            div class="section-head" { h2 { "Persistent storage" } }
            p class="small muted" {
                "Persistent data lives in " code { "/var/lib/lithium/apps/" (app.id) "/data" } " and survives deployments, rollbacks and application deletion."
            }
            @if data.volumes.is_empty() && app.build.persistent_dirs.is_empty() {
                div class="muted" { "No persistent volumes configured." }
            } @else {
                table {
                    thead { tr { th { "Name" } th { "Mount path" } th { "Kind" } th {} } }
                    tbody {
                        @for volume in &data.volumes {
                            tr {
                                td class="mono" { (tip(&volume.name)) }
                                td class="mono" { (tip(&volume.mount_path)) }
                                td class="small" { "Volume" }
                                td {
                                    form method="post" action={"/apps/" (app.id) "/volumes/" (volume.id) "/delete"} class="inline" data-confirm=(format!("Remove volume {} from this application? The data directory is kept.", volume.name)) {
                                        input type="hidden" name="_csrf" value=(csrf);
                                        button type="submit" class="btn small danger" { "Remove" }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            @if !app.build.persistent_dirs.is_empty() {
                div class="small muted" style="margin-top:10px" {
                    "Native persistent directories: " (tip(&app.build.persistent_dirs.join(", ")))
                }
            }
        }
        div class="card section" {
            h2 { "Add volume" }
            form method="post" action={"/apps/" (app.id) "/volumes"} style="margin-top:10px" {
                input type="hidden" name="_csrf" value=(csrf);
                div class="form-grid" {
                    div class="field" {
                        label for="name" { "Volume name" }
                        input id="name" name="name" type="text" required pattern="[a-z0-9][a-z0-9_-]{0,63}";
                        div class="hint" { "Lowercase letters, digits, '-' or '_'." }
                    }
                    div class="field" {
                        label for="mount_path" { "Mount path" }
                        input id="mount_path" name="mount_path" type="text" required placeholder="/app/uploads";
                        div class="hint" { "Absolute path for containers, relative path inside the release for native applications." }
                    }
                }
                button type="submit" class="btn primary" { "Add volume" }
            }
        }
    }
}

fn app_resources_tab(app: &Application) -> Html {
    let form = AppForm::from_app(app);
    html! {
        div class="card" {
            div class="section-head" {
                h2 { "Resource limits and runtime settings" }
                a class="btn small" href={"/apps/" (app.id) "/edit"} { "Edit in full form" }
            }
            p class="small muted" {
                "Limits are enforced by the operating system: systemd cgroup controls for native applications and the container runtime for OCI images. Unsupported limits are not silently dropped; deployments report an error when they cannot be applied."
            }
        }
        div class="card section" {
            h3 { "Effective limits" }
            dl class="kv" style="margin-top:8px" {
                dt { "MemoryHigh" } dd { (app.resources.memory_high_mb.map(|v| format!("{v} MiB")).unwrap_or_else(|| "Not set".into())) }
                dt { "MemoryMax" } dd { (app.resources.memory_max_mb.map(|v| format!("{v} MiB")).unwrap_or_else(|| "Not set".into())) }
                dt { "CPUQuota" } dd { (app.resources.cpu_quota_percent.map(|v| format!("{v}%")).unwrap_or_else(|| "Not set".into())) }
                dt { "CPUWeight" } dd { (app.resources.cpu_weight.map(|v| v.to_string()).unwrap_or_else(|| "Not set".into())) }
                dt { "TasksMax" } dd { (app.resources.tasks_max.map(|v| v.to_string()).unwrap_or_else(|| "Not set".into())) }
                dt { "Build memory" } dd { (if form.build_memory_mb.is_empty() { "Daemon default".to_string() } else { format!("{} MiB", form.build_memory_mb) }) }
                dt { "Build CPU quota" } dd { (if form.build_cpu_quota_percent.is_empty() { "Daemon default".to_string() } else { format!("{}%", form.build_cpu_quota_percent) }) }
                dt { "Build timeout" } dd { (if form.build_timeout_secs.is_empty() { "Daemon default".to_string() } else { format!("{} s", form.build_timeout_secs) }) }
                dt { "Health check" } dd {
                    @if let Some(path) = &app.health.http_path {
                        "HTTP " code { (path) } @if let Some(port) = app.health.tcp_port.or(app.port) { " on port " (port) }
                    } @else if let Some(port) = app.health.tcp_port {
                        "TCP port " (port)
                    } @else { "Not configured (runtime status only)" }
                }
            }
            a class="btn primary" style="margin-top:12px" href={"/apps/" (app.id) "/edit"} { "Change resource settings" }
        }
    }
}

fn app_settings_tab(app: &Application, csrf: &str) -> Html {
    html! {
        div class="card" {
            div class="section-head" { h2 { "Application settings" } a class="btn small" href={"/apps/" (app.id) "/edit"} { "Edit configuration" } }
            dl class="kv" {
                dt { "Identifier" } dd class="mono" { (app.id) }
                dt { "Description" } dd { (tip(&app.description)) }
                dt { "Created" } dd { (fmt_time(Some(app.created_at))) }
                dt { "Updated" } dd { (fmt_time(Some(app.updated_at))) }
                dt { "Enabled" } dd { (if app.enabled { "Yes" } else { "No" }) }
            }
        }
        div class="card section" style="border-color: var(--danger)" {
            h2 { "Delete application" }
            p class="small muted" style="margin-top:8px" {
                "Deleting the application removes its configuration, deployment history and runtime unit or container. Persistent data in the application data directory and the repository are never deleted automatically."
            }
            form method="post" action={"/apps/" (app.id) "/delete"} data-confirm=(format!("Delete application '{}'? Persistent data is kept on disk.", app.name)) {
                input type="hidden" name="_csrf" value=(csrf);
                button type="submit" class="btn danger" { "Delete application" }
            }
        }
    }
}

pub fn deployments_page(rows: &[DeploymentRow], total: u64, page: u32, page_size: u64) -> Html {
    html! {
        div class="topbar" {
            div {
                h1 { "Deployments" }
                div class="subtitle" { (total) " deployment record(s)" }
            }
        }
        div class="card tight" {
            @if rows.is_empty() {
                div class="muted" style="padding:16px" { "No deployments yet." }
            } @else {
                table {
                    thead { tr { th { "Deployment" } th { "Application" } th { "State" } th { "Trigger" } th { "Commit" } th { "Started" } th { "Duration" } th {} } }
                    tbody {
                        @for row in rows {
                            tr {
                                td class="mono" { a href={"/deployments/" (row.deployment.id)} { (short_id(&row.deployment.id)) } }
                                td { a href={"/apps/" (row.deployment.app_id)} { (tip(&row.app_name)) } }
                                td { (deployment_badge(row.deployment.state)) }
                                td class="small" { (row.deployment.trigger.as_str()) }
                                td class="mono small" { (row.deployment.commit_sha.as_deref().map(|s| s[..s.len().min(10)].to_string()).unwrap_or_else(|| "—".into())) }
                                td class="small muted" { (fmt_time(Some(row.deployment.started_at))) }
                                td class="small" { (fmt_duration(row.deployment.started_at, row.deployment.finished_at)) }
                                td { a class="btn small" href={"/deployments/" (row.deployment.id)} { "Logs" } }
                            }
                        }
                    }
                }
            }
        }
        div class="pagination" {
            div { "Page " (page) }
            div class="btn-row" {
                @if page > 1 { a class="btn small" href={"/deployments?page=" (page - 1)} { "Previous" } }
                @if (page as u64) * page_size < total { a class="btn small" href={"/deployments?page=" (page + 1)} { "Next" } }
            }
        }
    }
}

pub fn deployment_page(row: &DeploymentRow, log_text: &str, csrf: &str) -> Html {
    let dep = &row.deployment;
    let active = dep.state.is_active();
    let can_rollback = dep.state == DeploymentState::Successful;
    html! {
        div class="topbar" {
            div {
                h1 { "Deployment " span class="mono" { (short_id(&dep.id)) } }
                div class="subtitle" { "Application " a href={"/apps/" (dep.app_id)} { (row.app_name) } }
            }
            div class="btn-row" {
                a class="btn" href={"/apps/" (dep.app_id) "?tab=deployments"} { "All deployments" }
                a class="btn" href={"/deployments/" (dep.id) "/logs/download"} { "Download log" }
                @if active {
                    form method="post" action={"/deployments/" (dep.id) "/cancel"} class="inline" data-confirm="Cancel this deployment? Child processes are terminated." {
                        input type="hidden" name="_csrf" value=(csrf);
                        button type="submit" class="btn danger" { "Cancel deployment" }
                    }
                }
                @if can_rollback {
                    @if !row.deployment.app_id.is_empty() {
                        form method="post" action={"/apps/" (dep.app_id) "/rollback"} class="inline" data-confirm="Roll back to this deployment?" {
                            input type="hidden" name="_csrf" value=(csrf);
                            input type="hidden" name="deployment_id" value=(dep.id);
                            button type="submit" class="btn" { "Roll back to this" }
                        }
                    }
                }
            }
        }
        @if let Some(error) = &dep.error {
            div class="notice danger" { (error) }
        }
        div class="card" {
            dl class="kv" {
                dt { "State" } dd { (deployment_badge(dep.state)) }
                dt { "Trigger" } dd { (dep.trigger.as_str()) }
                dt { "Commit" } dd class="mono small" { (tip(dep.commit_sha.as_deref().unwrap_or(""))) }
                dt { "Started" } dd { (fmt_time(Some(dep.started_at))) }
                dt { "Finished" } dd { (fmt_time(dep.finished_at)) }
                dt { "Duration" } dd { (fmt_duration(dep.started_at, dep.finished_at)) }
                dt { "Previous deployment" } dd class="mono small" {
                    @if let Some(previous) = &dep.previous_deployment_id {
                        a href={"/deployments/" (previous)} { (short_id(previous)) }
                    } @else { "—" }
                }
                dt { "Release directory" } dd class="mono small" { (tip(dep.release_dir.as_deref().unwrap_or(""))) }
                dt { "Image" } dd class="mono small" { (tip(dep.image.as_deref().unwrap_or(""))) }
            }
        }
        div class="section" {
            div class="section-head" {
                h2 { "Deployment log" }
                @if active { span class="badge info" data-refresh-seconds="5" { "Live · state refreshes automatically" } }
            }
            div class="log-shell" {
                div class="log-head" {
                    span class="log-title" { span class="log-dots" { i {} i {} i {} } "deployment.log" }
                    span class="log-tools" {
                        span class="log-live" data-log-status role="status" { span class="dot" {} span data-log-status-text { "Loading" } }
                        label class="log-toggle" { input type="checkbox" data-log-autoscroll checked; "Follow output" }
                    }
                }
                pre class="log" data-log-active=(if active { "true" } else { "false" }) data-log-live=(if active { "true" } else { "false" }) data-log-stream={"/deployments/" (dep.id) "/stream"} { (log_text) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::CSS;

    #[test]
    fn sidebar_close_is_only_shown_in_the_mobile_layout() {
        assert!(CSS.contains(".icon-btn.sidebar-close { display: none; }"));
        let mobile = CSS
            .split("@media (max-width: 900px)")
            .nth(1)
            .expect("mobile media query");
        assert!(mobile.contains(".icon-btn.sidebar-close { display: inline-flex; }"));
    }
}

pub use crate::views_pages::{domains_page, guide_page, servers_page, settings_page};

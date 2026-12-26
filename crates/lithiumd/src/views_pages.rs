//! Servers, domains and settings pages.

use lithium_core::config::DaemonConfig;
use lithium_core::paths::LithiumPaths;
use lithium_core::resource::HostSnapshot;
use lithium_db::AuditEntry;
use lithium_runtime::types::RuntimeAvailability;
use maud::{html, Html};

use crate::views::{fmt_bytes, fmt_time, tip, DomainRow};

/// Built-in walkthrough for new operators.
pub fn guide_page(privd_status: &str, caddy_enabled: bool, public_url: Option<&str>) -> Html {
    let helper_ok = privd_status.starts_with("ok");
    let base_url = public_url.unwrap_or("http://127.0.0.1:8080");
    html! {
        div class="topbar" {
            div {
                h1 { "Guide" }
                div class="subtitle" { "Learn Lithium in a few minutes: install, deploy, connect a domain and recover" }
            }
            div class="btn-row" {
                a class="btn primary" href="/apps/new" { "Create your first application" }
            }
        }
        @if !helper_ok {
            div class="notice warn" {
                "The privileged helper is not reachable (" (privd_status) "). You can browse the dashboard, but deployments and start/stop need Lithium installed on a Linux host with systemd (" code { "sudo lithium install" } ")."
            }
        }
        div class="card" {
            h2 { "Your first deployment" }
            p class="small muted" style="margin:6px 0 14px" {
                "Follow the steps in order. Each step links to the page where you do the work."
            }
            div class="guide-steps" {
                div class="guide-step" {
                    div class="step-num" { "1" }
                    div {
                        h2 { "Install Lithium on the server" }
                        p { "On a Linux host with systemd, build the workspace and run the installer once as root. It creates the service user, directories, configuration file and systemd units." }
                        pre class="snippet" { "cargo build --workspace --release\nsudo ./target/release/lithium install\nlithium doctor" }
                        p { "The dashboard listens on 127.0.0.1:8080. Use an SSH tunnel for access: " code { "ssh -L 8080:127.0.0.1:8080 user@server" } "." }
                    }
                }
                div class="guide-step" {
                    div class="step-num" { "2" }
                    div {
                        h2 { "Add an application" }
                        p { "Open " a href="/apps/new" { "Applications → New application" } ". Give the Git repository URL, branch, start command and the port your process listens on. Pick the build strategy that matches the project: " code { "native" } " for a normal long-running process, " code { "static" } " for a plain website, or " code { "dockerfile" } "/" code { "compose" } "/" code { "railpack" } " when a container runtime is available." }
                        p { "The same is possible from the CLI:" }
                        pre class="snippet" { "lithium app create --name \"My API\" \\\n  --repo https://github.com/you/api.git --branch main \\\n  --strategy native --start-command \"./server --port \\$PORT\" \\\n  --port 3000 --health-path /healthz" }
                    }
                }
                div class="guide-step" {
                    div class="step-num" { "3" }
                    div {
                        h2 { "Deploy and watch the log" }
                        p { "Press " strong { "Deploy" } " on the application page. Lithium queues the deployment, clones the repository, builds, copies an immutable release, starts it and waits for the health check. The deployment page streams the log live and you can cancel at any time." }
                        pre class="snippet" { "lithium app deploy <app-id> --watch" }
                        p { "If the health check fails, Lithium restores the previous release automatically and the error is shown on the deployment." }
                    }
                }
                div class="guide-step" {
                    div class="step-num" { "4" }
                    div {
                        h2 { "Configure environment variables" }
                        p { "Open the " strong { "Environment" } " tab. Mark passwords and API keys as secret: the value is stored and masked, and it is never returned by the API or the HTML again. Choose whether a variable is used at build time, runtime, or both." }
                        pre class="snippet" { "lithium app env set <app-id> DATABASE_URL postgres://... --secret --scope runtime" }
                    }
                }
                div class="guide-step" {
                    div class="step-num" { "5" }
                    div {
                        h2 { "Serve a domain with HTTPS" }
                        p { "Point an A/AAAA DNS record at the server, open the " strong { "Domains" } " tab and add the hostname. Caddy obtains and renews the certificate when the Caddy integration is enabled." }
                        @if caddy_enabled {
                            p { span class="badge ok" { "Caddy integration is enabled on this server" } }
                        } @else {
                            p { span class="badge warn" { "Caddy integration is disabled" } " Set " code { "[caddy] enabled = true" } " in " code { "/etc/lithium/config.toml" } " and restart " code { "lithiumd" } " to route domains. Until then, domains are stored but not served." }
                        }
                        pre class="snippet" { "lithium app domains add <app-id> app.example.com" }
                    }
                }
                div class="guide-step" {
                    div class="step-num" { "6" }
                    div {
                        h2 { "Deploy on every push" }
                        p { "The application overview shows the webhook URL and signing secret. Add them in GitHub, Gitea or GitLab with " code { "Content type: application/json" } " and push events. Requests are verified with HMAC-SHA256 and replays are ignored. Rotate the secret if it leaks." }
                        div class="small mono muted" style="margin-bottom:6px" { (base_url.trim_end_matches('/')) "/webhooks/<app-id>" }
                        pre class="snippet" { "lithium app webhook <app-id>\nlithium app webhook-rotate <app-id>" }
                    }
                }
                div class="guide-step" {
                    div class="step-num" { "7" }
                    div {
                        h2 { "Roll back and keep data" }
                        p { "Every successful deployment stays available. Use " strong { "Roll back" } " on the Deployments tab to start an earlier release. Persistent directories are linked into each release, so uploads and databases survive deploys and rollbacks." }
                        pre class="snippet" { "lithium deployments list --app <app-id>\nlithium app rollback <app-id> <deployment-id>\nlithium app logs <app-id> --lines 200" }
                    }
                }
                div class="guide-step" {
                    div class="step-num" { "8" }
                    div {
                        h2 { "Back up and restore" }
                        p { "Take a consistent SQLite backup from " a href="/settings" { "Settings" } " or the CLI. Backups live in the data directory with owner-only permissions." }
                        pre class="snippet" { "lithium backup create\nsudo systemctl stop lithiumd\nlithium backup restore <file> --yes\nsudo systemctl start lithiumd" }
                    }
                }
            }
        }
        div class="section guide-grid" {
            div class="card" {
                h2 { "Build strategies at a glance" }
                table style="margin-top:10px" {
                    thead { tr { th { "Strategy" } th { "Use it for" } th { "Needs" } } }
                    tbody {
                        tr { td class="nowrap" { code { "native" } } td class="small" { "Long-running processes started by systemd" } td class="small" { "systemd" } }
                        tr { td class="nowrap" { code { "static" } } td class="small" { "Pre-built HTML/JS assets in an output folder" } td class="small" { "Caddy for HTTP" } }
                        tr { td class="nowrap" { code { "dockerfile" } } td class="small" { "Projects that already ship a Dockerfile" } td class="small" { "Podman or Docker" } }
                        tr { td class="nowrap" { code { "compose" } } td class="small" { "A supported Compose file with services" } td class="small" { "Podman or Docker" } }
                        tr { td class="nowrap" { code { "railpack" } } td class="small" { "Automatic detection of common frameworks" } td class="small" { "Railpack 0.x" } }
                    }
                }
            }
            div class="card" {
                h2 { "Useful CLI commands" }
                pre class="snippet" { "lithium status                 # daemon, helper, database\nlithium doctor                 # full environment check\nlithium config validate\nlithium app list\nlithium app show <app-id>\nlithium app restart <app-id>\nlithium backup create" }
                p class="small muted" { "The CLI uses the token in " code { "/run/lithium/cli.token" } " and must run as root or as the " code { "lithium" } " service user." }
            }
        }
        div class="card section" {
            h2 { "Troubleshooting" }
            dl class="kv" style="margin-top:10px" {
                dt { "Deployment failed" } dd { "Open the deployment log. Most failures come from a missing build command, a wrong start command, or the application not listening on the configured port. Check the health path too." }
                dt { "Helper unreachable" } dd { "Confirm " code { "lithium-privd.socket" } " and " code { "lithium-privd.service" } " are active and that the daemon user is allowed by the helper. Run " code { "lithium doctor" } "." }
                dt { "Static app returns no page" } dd { "Static applications are served by Caddy. Enable the Caddy integration and confirm the domain points at this server." }
                dt { "Cannot reach the dashboard" } dd { "The dashboard binds to 127.0.0.1 by default. Use an SSH tunnel, or place a TLS reverse proxy in front and enable " code { "allow_public_bind" } " and " code { "cookie_secure" } "." }
            }
        }
        div class="notice" style="margin-top:16px" {
            "More detail: " a href="https://github.com/Mhyar-nsi/lithium/blob/main/docs/guide/tutorial.md" { "full tutorial" } ", " a href="https://github.com/Mhyar-nsi/lithium/blob/main/docs/operations/runbook.md" { "operations runbook" } ", and " a href="https://github.com/Mhyar-nsi/lithium/blob/main/docs/architecture/security.md" { "security model" } "."
        }
    }
}

pub fn servers_page(
    snapshot: &HostSnapshot,
    runtimes: &[RuntimeAvailability],
    privd_status: &str,
    caddy_enabled: bool,
    config: &DaemonConfig,
    paths: &LithiumPaths,
) -> Html {
    let uptime = snapshot
        .uptime_secs
        .map(|s| format!("{}h {}m", s / 3600, (s % 3600) / 60))
        .unwrap_or_else(|| "Unavailable".to_string());
    html! {
        div class="topbar" {
            div {
                h1 { "Servers" }
                div class="subtitle" { "Host capabilities, runtime providers and platform services" }
            }
        }
        div class="grid cols-3" {
            div class="card" {
                div class="card-title" { "Host" }
                dl class="kv" style="grid-template-columns: 120px 1fr" {
                    dt { "Hostname" } dd { (snapshot.hostname.as_deref().unwrap_or("Unavailable")) }
                    dt { "OS" } dd { (snapshot.os.as_deref().unwrap_or("Unavailable")) }
                    dt { "Kernel" } dd { (snapshot.kernel.as_deref().unwrap_or("Unavailable")) }
                    dt { "Architecture" } dd { (snapshot.arch) }
                    dt { "CPU cores" } dd { (snapshot.cpu_count) }
                    dt { "cgroups" } dd { (snapshot.cgroup.map(|c| c.label()).unwrap_or("Unavailable")) }
                    dt { "Uptime" } dd { (uptime) }
                }
            }
            div class="card" {
                div class="card-title" { "Platform services" }
                dl class="kv" style="grid-template-columns: 140px 1fr" {
                    dt { "Privileged helper" } dd { span class={"badge " (if privd_status.starts_with("ok") { "ok" } else { "warn" })} { (tip(privd_status)) } }
                    dt { "Caddy integration" } dd { span class={"badge " (if caddy_enabled { "ok" } else { "" })} { (if caddy_enabled { "Enabled" } else { "Disabled" }) } }
                    dt { "Database" } dd class="mono small" { (tip(&config.database_summary())) }
                    dt { "Data directory" } dd class="mono small" { (tip(&paths.data_dir.display().to_string())) }
                    dt { "Config directory" } dd class="mono small" { (tip(&paths.etc_dir.display().to_string())) }
                    dt { "Runtime directory" } dd class="mono small" { (tip(&paths.run_dir.display().to_string())) }
                }
            }
            div class="card" {
                div class="card-title" { "Build scheduler" }
                dl class="kv" style="grid-template-columns: 150px 1fr" {
                    dt { "Concurrency" } dd { (config.build_concurrency) " build(s)" }
                    dt { "Build memory limit" } dd { (config.build_memory_mb) " MiB" }
                    dt { "Build CPU quota" } dd { (config.build_cpu_quota_percent) "%" }
                    dt { "Build timeout" } dd { (config.build_timeout_secs) " s" }
                    dt { "Minimum free memory" } dd { (config.build_min_free_memory_mb) " MiB" }
                    dt { "Minimum free disk" } dd { (config.build_min_free_disk_mb) " MiB" }
                }
            }
        }
        div class="section" {
            div class="section-head" {
                h2 { "Runtime providers" }
                span class="small muted" { "Detected on demand" }
            }
            div class="grid cols-3" {
                @for runtime in runtimes {
                    div class="card" {
                        div class="btn-row" style="justify-content:space-between" {
                            strong { (runtime.name) }
                            span class={"badge " (if runtime.available { "ok" } else { "" })} { (if runtime.available { "Available" } else { "Unavailable" }) }
                        }
                        div class="small muted" style="margin-top:6px" { (runtime.detail) }
                        dl class="kv" style="grid-template-columns: 1fr auto;margin-top:10px;font-size:12px" {
                            dt { "Resource limits" } dd { (if runtime.capabilities.resource_limits { "Yes" } else { "No" }) }
                            dt { "Persistent volumes" } dd { (if runtime.capabilities.persistent_volumes { "Yes" } else { "No" }) }
                            dt { "Logs" } dd { (if runtime.capabilities.logs { "Yes" } else { "No" }) }
                            dt { "Zero-downtime switch" } dd { (if runtime.capabilities.zero_downtime { "Yes" } else { "No" }) }
                        }
                        @for note in &runtime.capabilities.notes {
                            div class="small muted" style="margin-top:6px" { "• " (note) }
                        }
                    }
                }
            }
        }
    }
}

pub fn domains_page(rows: &[DomainRow], csrf: &str, caddy_enabled: bool) -> Html {
    html! {
        div class="topbar" {
            div {
                h1 { "Domains" }
                div class="subtitle" { "Reverse proxy routes managed through Caddy" }
            }
        }
        @if !caddy_enabled {
            div class="notice warn" {
                "The Caddy integration is disabled. Set " code { "[caddy] enabled = true" } " in the Lithium configuration and install Caddy to route domains and provision HTTPS."
            }
        }
        div class="card tight" {
            @if rows.is_empty() {
                div class="muted" style="padding:16px" { "No domains configured. Add a domain from an application's Domains tab." }
            } @else {
                table {
                    thead {
                        tr { th { "Domain" } th { "Application" } th { "Backend port" } th { "TLS" } th {} }
                    }
                    tbody {
                        @for row in rows {
                            tr {
                                td class="mono" { (tip(&row.domain.hostname)) }
                                td { a href={"/apps/" (row.domain.app_id) "?tab=domains"} { (tip(&row.app_name)) } }
                                td class="num" { (row.domain.port) }
                                td {
                                    span class={"badge " (if row.domain.https { "ok" } else { "" })} {
                                        (if row.domain.https { "HTTPS" } else { "HTTP" })
                                    }
                                }
                                td {
                                    form method="post" action={"/domains/" (row.domain.id) "/delete"} class="inline" data-confirm=(format!("Delete domain {}?", row.domain.hostname)) {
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
            h2 { "Domain verification guidance" }
            p class="small muted" style="margin-top:8px" {
                "1. Create an A or AAAA DNS record for the domain that points to this server's public IP address."
            }
            p class="small muted" {
                "2. Allow inbound TCP ports 80 and 443 through the host firewall."
            }
            p class="small muted" {
                "3. Deploy the application (or save the domain). Lithium validates the generated Caddy configuration, writes it atomically and reloads Caddy through its loopback admin API."
            }
            p class="small muted" {
                "4. Caddy obtains and renews TLS certificates automatically. Certificate issuance is visible in the Caddy logs; Lithium does not report a certificate as issued when DNS or ACME validation fails."
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn settings_page(
    config: &DaemonConfig,
    csrf: &str,
    message: Option<&str>,
    error: Option<&str>,
    audit: &[AuditEntry],
    db_size_bytes: Option<u64>,
    backup_files: &[String],
) -> Html {
    html! {
        div class="topbar" {
            div {
                h1 { "Settings" }
                div class="subtitle" { "Administrator account, daemon configuration, backups and audit log" }
            }
        }
        @if let Some(message) = message {
            div class="notice ok" role="status" { (message) }
        }
        @if let Some(error) = error {
            div class="notice danger" role="alert" { (error) }
        }
        div class="two-col" {
            div {
                div class="card" {
                    h2 { "Daemon configuration" }
                    p class="small muted" style="margin:6px 0 10px" {
                        "Configuration is read from the configuration file and " code { "LITHIUM_*" } " environment variables at startup. Edit the file and restart lithiumd to change these values."
                    }
                    dl class="kv" {
                        dt { "Listen address" } dd class="mono" { (config.bind) }
                        dt { "Data directory" } dd class="mono small" { (tip(&config.data_dir.display().to_string())) }
                        dt { "Configuration directory" } dd class="mono small" { (tip(&config.etc_dir.display().to_string())) }
                        dt { "Runtime directory" } dd class="mono small" { (tip(&config.run_dir.display().to_string())) }
                        dt { "Database" } dd class="mono small" { (tip(&config.database_summary())) }
                        dt { "Worker threads" } dd { (config.worker_threads) }
                        dt { "Build concurrency" } dd { (config.build_concurrency) }
                        dt { "Build memory limit" } dd { (config.build_memory_mb) " MiB" }
                        dt { "Build CPU quota" } dd { (config.build_cpu_quota_percent) "%" }
                        dt { "Build timeout" } dd { (config.build_timeout_secs) " s" }
                        dt { "Secure cookies" } dd { (if config.cookie_secure { "Enabled" } else { "Disabled (enable with HTTPS)" }) }
                        dt { "Caddy integration" } dd { (if config.caddy.enabled { "Enabled" } else { "Disabled" }) }
                        dt { "Session lifetime" } dd { (config.session_hours) " h" }
                        dt { "Maximum request body" } dd { (config.max_body_bytes / 1024) " KiB" }
                    }
                }

                div class="card section" {
                    h2 { "Backups" }
                    p class="small muted" style="margin:8px 0 10px" {
                        "SQLite backups are consistent copies; PostgreSQL backups are verified logical snapshots. Both are written to the backup directory with owner-only permissions."
                    }
                    form method="post" action="/settings/backup" class="inline" {
                        input type="hidden" name="_csrf" value=(csrf);
                        button type="submit" class="btn primary" { "Create backup now" }
                    }
                    @if let Some(size) = db_size_bytes {
                        span class="small muted" style="margin-left:8px" { "Database size: " (fmt_bytes(Some(size))) }
                    }
                    @if !backup_files.is_empty() {
                        table style="margin-top:12px" {
                            thead { tr { th { "Backup file" } } }
                            tbody {
                                @for file in backup_files.iter().take(10) {
                                    tr { td class="mono small" { (tip(file)) } }
                                }
                            }
                        }
                    }
                }

                div class="card section" {
                    h2 { "Recent audit events" }
                    @if audit.is_empty() {
                        div class="muted" style="margin-top:8px" { "No audit events recorded yet." }
                    } @else {
                        table style="margin-top:8px" {
                            thead { tr { th { "Time" } th { "Actor" } th { "Action" } th { "Detail" } } }
                            tbody {
                                @for entry in audit {
                                    tr {
                                        td class="small muted nowrap" { (fmt_time(Some(entry.at))) }
                                        td class="small" { (entry.actor) }
                                        td class="mono small" { (entry.action) }
                                        td class="small muted" { (tip(&entry.detail)) }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            div {
                div class="card" {
                    h2 { "Change password" }
                    p class="small muted" style="margin:8px 0 10px" {
                        "Changing the password signs out every active session."
                    }
                    form method="post" action="/settings/password" {
                        input type="hidden" name="_csrf" value=(csrf);
                        div class="field" {
                            label for="current_password" { "Current password" }
                            input id="current_password" name="current_password" type="password" required autocomplete="current-password";
                        }
                        div class="field" {
                            label for="new_password" { "New password" }
                            input id="new_password" name="new_password" type="password" required minlength="12" maxlength="128" autocomplete="new-password";
                        }
                        div class="field" {
                            label for="confirm_password" { "Confirm new password" }
                            input id="confirm_password" name="confirm_password" type="password" required minlength="12" maxlength="128" autocomplete="new-password";
                        }
                        button type="submit" class="btn primary" style="width:100%" { "Change password" }
                    }
                }
                div class="card section" {
                    h2 { "CLI access" }
                    p class="small muted" style="margin-top:8px" {
                        "The " code { "lithium" } " CLI authenticates to the local daemon with a token stored in " code { "/run/lithium/cli.token" } " (mode 0600). The token never leaves the server and is not displayed here."
                    }
                }
                div class="card section" {
                    h2 { "API" }
                    p class="small muted" style="margin-top:8px" {
                        "Management API: " code { "GET /api/v1/system" }
                    }
                    p class="small muted" {
                        "Webhook endpoint: " code { "POST /webhooks/<application-id>" }
                    }
                }
            }
        }
    }
}

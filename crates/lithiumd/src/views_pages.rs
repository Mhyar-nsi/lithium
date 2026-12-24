//! Servers, domains and settings pages.

use lithium_core::config::DaemonConfig;
use lithium_core::paths::LithiumPaths;
use lithium_core::resource::HostSnapshot;
use lithium_db::AuditEntry;
use lithium_runtime::types::RuntimeAvailability;
use maud::{html, Html};

use crate::views::{fmt_bytes, fmt_time, DomainRow};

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
                    dt { "Privileged helper" } dd { span class={"badge " (if privd_status.starts_with("ok") { "ok" } else { "warn" })} { (privd_status) } }
                    dt { "Caddy integration" } dd { span class={"badge " (if caddy_enabled { "ok" } else { "" })} { (if caddy_enabled { "Enabled" } else { "Disabled" }) } }
                    dt { "Database" } dd class="mono small" { (config.database_path().display()) }
                    dt { "Data directory" } dd class="mono small" { (paths.data_dir.display()) }
                    dt { "Config directory" } dd class="mono small" { (paths.etc_dir.display()) }
                    dt { "Runtime directory" } dd class="mono small" { (paths.run_dir.display()) }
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
                                td class="mono" { (row.domain.hostname) }
                                td { a href={"/apps/" (row.domain.app_id) "?tab=domains"} { (row.app_name) } }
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
                        dt { "Data directory" } dd class="mono small" { (config.data_dir.display()) }
                        dt { "Configuration directory" } dd class="mono small" { (config.etc_dir.display()) }
                        dt { "Runtime directory" } dd class="mono small" { (config.run_dir.display()) }
                        dt { "Database" } dd class="mono small" { (config.database_path().display()) }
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
                        "Backups are consistent SQLite copies written to the backup directory with owner-only permissions."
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
                                    tr { td class="mono small" { (file) } }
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
                                        td class="small muted" { (entry.detail) }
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

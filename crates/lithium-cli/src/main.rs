//! `lithium` command-line interface.

mod client;
mod dbcmd;
mod ops;

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use clap::{Parser, Subcommand};
use lithium_core::config::DaemonConfig;
use lithium_core::model::{BuildStrategy, RuntimeKind};
use lithium_core::{LithiumError, Result};
use serde_json::{json, Value};

use crate::client::{check_env_key, check_path_id, Client};

#[derive(Parser, Debug)]
#[command(
    name = "lithium",
    version,
    about = "Lithium: lightweight self-hosted deployment and server management",
    disable_help_subcommand = true
)]
struct Cli {
    /// Path to the configuration file (default: /etc/lithium/config.toml when present)
    #[arg(long, global = true, value_name = "PATH")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Print the CLI version
    Version,
    /// Show daemon, host and runtime status
    Status,
    /// Check host prerequisites and daemon health
    Doctor,
    /// Detect project languages, frameworks and build commands
    Build {
        #[command(subcommand)]
        command: BuildCmd,
    },
    /// Install the systemd units, directories and configuration (Linux, root)
    Install {
        /// Install but do not enable or start the services
        #[arg(long)]
        no_start: bool,
        /// Control-plane database backend: sqlite or postgres.
        /// Ask interactively when omitted on a terminal.
        #[arg(long, value_name = "BACKEND")]
        database: Option<String>,
        /// SQLite database file (used with --database sqlite)
        #[arg(long, value_name = "PATH")]
        db_path: Option<PathBuf>,
        /// File containing the PostgreSQL URL (used with --database postgres)
        #[arg(long, value_name = "PATH")]
        database_url_file: Option<PathBuf>,
    },
    /// Remove services and binaries but keep application data (Linux, root)
    Uninstall {
        /// Also delete /var/lib/lithium, /etc/lithium and the lithium user
        #[arg(long)]
        purge: bool,
        /// Do not ask for confirmation when purging
        #[arg(long)]
        yes: bool,
    },
    /// Configuration helpers
    Config {
        #[command(subcommand)]
        command: ConfigCmd,
    },
    /// Database backup helpers
    Backup {
        #[command(subcommand)]
        command: BackupCmd,
    },
    /// Internal database status and backend migration
    Db {
        #[command(subcommand)]
        command: DatabaseCmd,
    },
    /// Manage applications
    App {
        #[command(subcommand)]
        command: AppCmd,
    },
    /// Inspect deployments
    Deployments {
        #[command(subcommand)]
        command: DeploymentsCmd,
    },
}

#[derive(Subcommand, Debug)]
enum ConfigCmd {
    /// Validate the daemon configuration and print effective values
    Validate,
}

#[derive(Subcommand, Debug)]
enum BuildCmd {
    /// Detect the language, framework and commands of a project directory
    Detect {
        /// Project directory (default: current directory)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Print the result as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show the effective build plan (lithium.toml + automatic detection)
    Plan {
        /// Project directory (default: current directory)
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Application directory inside the repository (monorepos)
        #[arg(long, value_name = "DIR")]
        working_directory: Option<String>,
        /// Print a starter lithium.toml for the detected project
        #[arg(long)]
        generate: bool,
        /// Print the result as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
enum DatabaseCmd {
    /// Show the configured backend, schema version and data counts
    Status,
    /// Copy all data to the other backend (SQLite <-> PostgreSQL)
    Migrate {
        /// Target backend: sqlite or postgres
        #[arg(long, value_name = "BACKEND")]
        to: String,
        /// File containing the PostgreSQL URL (--to postgres)
        #[arg(long, value_name = "PATH")]
        url_file: Option<PathBuf>,
        /// Target SQLite database file (--to sqlite)
        #[arg(long, value_name = "PATH")]
        sqlite_path: Option<PathBuf>,
        /// Replace data that already exists in the target database
        #[arg(long)]
        replace: bool,
        /// Update the configuration file to use the target backend
        #[arg(long)]
        switch: bool,
        /// Skip the confirmation prompt
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
enum BackupCmd {
    /// Create a consistent database backup in the backups directory
    Create,
    /// Restore a backup while the daemon is stopped
    Restore {
        /// Backup file to restore
        file: PathBuf,
        /// Skip the confirmation prompt
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
enum AppCmd {
    /// List applications
    List,
    /// Create an application
    Create(Box<CreateArgs>),
    /// Show one application
    Show { id: String },
    /// Queue a deployment
    Deploy {
        id: String,
        /// Wait until the deployment finishes
        #[arg(long)]
        watch: bool,
    },
    /// Start a deployed application
    Start { id: String },
    /// Stop a running application
    Stop { id: String },
    /// Restart a running application
    Restart { id: String },
    /// Show recent runtime logs
    Logs {
        id: String,
        /// Number of trailing lines (1-2000)
        #[arg(long, default_value_t = 200)]
        lines: u32,
    },
    /// Roll back to a previous deployment
    Rollback { id: String, deployment_id: String },
    /// Delete an application record and runtime resources (data is kept)
    Delete {
        id: String,
        #[arg(long)]
        yes: bool,
    },
    /// Manage environment variables
    Env {
        #[command(subcommand)]
        command: EnvCmd,
    },
    /// Show the repository webhook URL and secret
    Webhook { id: String },
    /// Rotate the repository webhook secret
    WebhookRotate { id: String },
    /// Manage domains
    Domains {
        #[command(subcommand)]
        command: DomainsCmd,
    },
}

#[derive(Subcommand, Debug)]
enum EnvCmd {
    /// List environment variables (secret values are hidden)
    List { id: String },
    /// Set or update a variable
    Set {
        id: String,
        key: String,
        value: String,
        /// Mark the value as secret
        #[arg(long)]
        secret: bool,
        /// both, build or runtime
        #[arg(long, default_value = "both")]
        scope: String,
    },
    /// Delete a variable
    Unset { id: String, key: String },
}

#[derive(Subcommand, Debug)]
enum DomainsCmd {
    /// List domains
    List { id: String },
    /// Route a hostname to an application
    Add {
        id: String,
        hostname: String,
        /// Backend port (defaults to the application port)
        #[arg(long)]
        port: Option<u16>,
        /// Disable automatic HTTPS
        #[arg(long)]
        no_https: bool,
    },
    /// Delete a domain by its identifier
    Delete { domain_id: String },
}

#[derive(Subcommand, Debug)]
enum DeploymentsCmd {
    /// List recent deployments
    List {
        #[arg(long)]
        app: Option<String>,
        #[arg(long, default_value_t = 25)]
        limit: u32,
    },
    /// Show a deployment and its log tail
    Show { id: String },
    /// Cancel an active deployment
    Cancel { id: String },
    /// Print the deployment log
    Logs { id: String },
}

#[derive(clap::Args, Debug)]
struct CreateArgs {
    #[arg(long)]
    name: String,
    #[arg(long, default_value = "")]
    description: String,
    #[arg(long)]
    repo: Option<String>,
    #[arg(long, default_value = "main")]
    branch: String,
    #[arg(long)]
    commit: Option<String>,
    /// native, static, railpack, dockerfile or compose
    #[arg(long, default_value = "native")]
    strategy: String,
    /// systemd, podman or docker
    #[arg(long, default_value = "systemd")]
    runtime: String,
    #[arg(long)]
    port: Option<u16>,
    #[arg(long)]
    build_command: Option<String>,
    #[arg(long)]
    start_command: Option<String>,
    #[arg(long, default_value = ".")]
    base_dir: String,
    #[arg(long)]
    output_dir: Option<String>,
    #[arg(long)]
    dockerfile: Option<String>,
    #[arg(long)]
    build_context: Option<String>,
    #[arg(long)]
    target_stage: Option<String>,
    #[arg(long)]
    health_path: Option<String>,
    #[arg(long)]
    health_port: Option<u16>,
    #[arg(long)]
    memory_max_mb: Option<u64>,
    #[arg(long)]
    memory_high_mb: Option<u64>,
    #[arg(long)]
    cpu_quota_percent: Option<u32>,
    #[arg(long)]
    tasks_max: Option<u32>,
    /// on-failure, always or never
    #[arg(long, default_value = "on-failure")]
    restart_policy: String,
    #[arg(long, default_value_t = 30)]
    startup_timeout: u64,
    #[arg(long, default_value_t = 15)]
    shutdown_timeout: u64,
    /// Persistent data subdirectory relative to the application data directory (repeatable)
    #[arg(long = "persistent-dir")]
    persistent_dirs: Vec<String>,
    /// Create the application without enabling automatic start
    #[arg(long)]
    disabled: bool,
}

fn resolve_config_path(explicit: Option<&PathBuf>) -> Option<PathBuf> {
    if let Some(path) = explicit {
        return Some(path.clone());
    }
    let system = PathBuf::from("/etc/lithium/config.toml");
    if system.exists() {
        Some(system)
    } else {
        None
    }
}

fn load_config(explicit: Option<&PathBuf>) -> Result<DaemonConfig> {
    let path = resolve_config_path(explicit);
    DaemonConfig::load(path.as_deref())
}

fn client(config_arg: Option<&PathBuf>) -> Result<Client> {
    let config = load_config(config_arg)?;
    // Environment overrides are already applied by load; keep clippy quiet about mutability.
    config.validate()?;
    Client::from_config(&config)
}

fn status_error(message: impl std::fmt::Display) -> ExitCode {
    eprintln!("lithium: {message}");
    ExitCode::from(1)
}

fn print_json(value: &Value) {
    match serde_json::to_string_pretty(value) {
        Ok(text) => println!("{text}"),
        Err(_) => println!("{value}"),
    }
}

fn app_id(id: &str) -> Result<String> {
    check_path_id("application id", id)?;
    Ok(id.to_string())
}

fn create_input(args: &CreateArgs) -> Result<Value> {
    let strategy = BuildStrategy::parse(&args.strategy).ok_or_else(|| {
        LithiumError::Invalid(format!(
            "unknown build strategy '{}'; use native, static, railpack, dockerfile or compose",
            args.strategy
        ))
    })?;
    let runtime = RuntimeKind::parse(&args.runtime).ok_or_else(|| {
        LithiumError::Invalid(format!(
            "unknown runtime '{}'; use systemd, podman or docker",
            args.runtime
        ))
    })?;
    for dir in &args.persistent_dirs {
        check_env_key(dir)?;
    }
    Ok(json!({
        "name": args.name,
        "description": args.description,
        "repo_url": args.repo,
        "branch": args.branch,
        "commit_sha": args.commit,
        "build_strategy": strategy,
        "runtime": runtime,
        "port": args.port,
        "restart_policy": args.restart_policy,
        "startup_timeout_secs": args.startup_timeout,
        "shutdown_timeout_secs": args.shutdown_timeout,
        "enabled": !args.disabled,
        "build": {
            "build_command": args.build_command,
            "start_command": args.start_command,
            "base_dir": args.base_dir,
            "output_dir": args.output_dir,
            "dockerfile": args.dockerfile,
            "build_context": args.build_context,
            "target_stage": args.target_stage,
            "persistent_dirs": args.persistent_dirs,
        },
        "health": {
            "http_path": args.health_path,
            "tcp_port": args.health_port,
        },
        "resources": {
            "memory_high_mb": args.memory_high_mb,
            "memory_max_mb": args.memory_max_mb,
            "cpu_quota_percent": args.cpu_quota_percent,
            "tasks_max": args.tasks_max,
        },
    }))
}

fn watch_deployment(client: &Client, deployment_id: &str) -> Result<bool> {
    let mut last_state = String::new();
    loop {
        let response = client.get(&format!("/api/v1/deployments/{}", app_id(deployment_id)?))?;
        let deployment = &response.body["deployment"];
        let state = deployment["state"]
            .as_str()
            .unwrap_or("unknown")
            .to_string();
        if state != last_state {
            println!("deployment {deployment_id}: {state}");
            last_state = state.clone();
        }
        if let Some(error) = deployment["error"].as_str() {
            if !error.is_empty() && state == "failed" {
                eprintln!("error: {error}");
            }
        }
        if matches!(state.as_str(), "successful" | "failed" | "cancelled") {
            return Ok(state == "successful");
        }
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Commands::Version => {
            println!("lithium {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        Commands::Status => {
            let client = client(cli.config.as_ref())?;
            let system = client.get("/api/v1/system")?;
            let apps = client.get("/api/v1/apps")?;
            let mut combined = system.body;
            combined["applications"] = apps.body["applications"].clone();
            print_json(&combined);
            Ok(ExitCode::SUCCESS)
        }
        Commands::Doctor => ops::doctor(cli.config.as_ref()),
        Commands::Install {
            no_start,
            database,
            db_path,
            database_url_file,
        } => {
            let database = match database {
                Some(value) => Some(
                    lithium_core::config::DatabaseBackend::parse(&value).ok_or_else(|| {
                        LithiumError::Invalid(format!(
                            "unknown database backend '{value}'; use sqlite or postgres"
                        ))
                    })?,
                ),
                None => None,
            };
            ops::install(
                cli.config.as_ref(),
                ops::InstallOptions {
                    no_start,
                    database,
                    db_path,
                    database_url_file,
                },
            )
        }
        Commands::Uninstall { purge, yes } => ops::uninstall(cli.config.as_ref(), purge, yes),
        Commands::Config { command } => match command {
            ConfigCmd::Validate => {
                let config = load_config(cli.config.as_ref())?;
                println!("configuration is valid");
                println!("bind: {}", config.bind);
                println!("data_dir: {}", config.data_dir.display());
                println!("etc_dir: {}", config.etc_dir.display());
                println!("run_dir: {}", config.run_dir.display());
                println!("database: {}", config.database_summary());
                println!("worker_threads: {}", config.worker_threads);
                println!("build_concurrency: {}", config.build_concurrency);
                println!("caddy enabled: {}", config.caddy.enabled);
                println!("cookie_secure: {}", config.cookie_secure);
                Ok(ExitCode::SUCCESS)
            }
        },
        Commands::Build { command } => handle_build(command),
        Commands::Backup { command } => handle_backup(cli.config.as_ref(), command),
        Commands::Db { command } => {
            let config = load_config(cli.config.as_ref())?;
            dbcmd::run(&config, cli.config.as_ref(), command)
        }
        Commands::App { command } => handle_app(cli.config.as_ref(), command),
        Commands::Deployments { command } => handle_deployments(cli.config.as_ref(), command),
    }
}

fn handle_build(command: BuildCmd) -> Result<ExitCode> {
    use lithium_core::project;
    match command {
        BuildCmd::Detect { path, json } => {
            if !path.is_dir() {
                eprintln!("error: {} is not a directory", path.display());
                return Ok(ExitCode::from(2));
            }
            let detection = lithium_core::detect::detect(&path);
            if json {
                print_json(&serde_json::json!(detection));
            } else if detection.candidates.is_empty() {
                println!("No supported project detected in {}", path.display());
            } else {
                for (index, c) in detection.candidates.iter().enumerate() {
                    let label = if index == 0 {
                        "recommended"
                    } else {
                        "alternative"
                    };
                    let framework = c.framework.as_deref().unwrap_or("none");
                    let runtime = match c.runtime {
                        lithium_core::detect::RuntimeKind::Server => "server",
                        lithium_core::detect::RuntimeKind::Static => "static",
                    };
                    println!(
                        "{label}: {} · {} · {} · {runtime} (confidence {})",
                        c.language,
                        framework,
                        c.package_manager.as_deref().unwrap_or("-"),
                        c.confidence
                    );
                    if let Some(version) = &c.runtime_version {
                        println!("  runtime version: {version}");
                    }
                    for (name, value) in [
                        ("install", &c.install_command),
                        ("build", &c.build_command),
                        ("start", &c.start_command),
                        ("output", &c.output_directory),
                    ] {
                        if let Some(value) = value {
                            println!("  {name}: {value}");
                        }
                    }
                    if let Some(port) = c.port {
                        println!("  port: {port}");
                    }
                    for warning in &c.warnings {
                        println!("  warning: {warning}");
                    }
                }
                for note in &detection.notes {
                    println!("note: {note}");
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        BuildCmd::Plan {
            path,
            working_directory,
            generate,
            json,
        } => {
            if !path.is_dir() {
                eprintln!("error: {} is not a directory", path.display());
                return Ok(ExitCode::from(2));
            }
            let plan = project::plan(&path, working_directory.as_deref());
            if json {
                print_json(&serde_json::json!(plan));
            } else if generate {
                if plan.config_error.is_some() {
                    eprintln!(
                        "error: {} is invalid; fix it before generating.",
                        project::CONFIG_FILE
                    );
                    return Ok(ExitCode::from(2));
                }
                print!("{}", plan.render_toml());
            } else {
                for note in &plan.source_notes {
                    println!("source: {note}");
                }
                match &plan.effective {
                    Some(c) => {
                        println!("language: {}", c.language);
                        println!(
                            "framework: {}",
                            c.framework.as_deref().unwrap_or("not detected")
                        );
                        println!(
                            "package manager: {}",
                            c.package_manager.as_deref().unwrap_or("none")
                        );
                        if let Some(version) = &c.runtime_version {
                            println!("runtime version: {version}");
                        }
                        println!(
                            "install: {}",
                            c.install_command.as_deref().unwrap_or("(none)")
                        );
                        println!("build: {}", c.build_command.as_deref().unwrap_or("(none)"));
                        println!(
                            "start: {}",
                            c.start_command.as_deref().unwrap_or("(static output)")
                        );
                        if let Some(dir) = &c.output_directory {
                            println!("output directory: {dir}");
                        }
                        if let Some(port) = c.port {
                            println!("port: {port}");
                        }
                        for warning in &c.warnings {
                            println!("warning: {warning}");
                        }
                    }
                    None => println!(
                        "No build plan could be produced. Set commands in {}",
                        project::CONFIG_FILE
                    ),
                }
            }
            if plan.config_error.is_some() {
                Ok(ExitCode::from(2))
            } else {
                Ok(ExitCode::SUCCESS)
            }
        }
    }
}

fn handle_backup(config_arg: Option<&PathBuf>, command: BackupCmd) -> Result<ExitCode> {
    let config = load_config(config_arg)?;
    match command {
        BackupCmd::Create => {
            let client = Client::from_config(&config)?;
            let response = client.post("/api/v1/backups", None)?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        BackupCmd::Restore { file, yes } => {
            if !file.exists() {
                return Err(LithiumError::NotFound(format!(
                    "backup file {} does not exist",
                    file.display()
                )));
            }
            if let Ok(client) = Client::from_config(&config) {
                if client.get("/health").is_ok() {
                    return Err(LithiumError::Conflict(
                        "stop lithiumd before restoring a backup (systemctl stop lithiumd)".into(),
                    ));
                }
            }
            if !yes {
                print!(
                    "Restore {} over the {} database? This replaces the current database. Type 'yes' to continue: ",
                    file.display(),
                    config.database_summary()
                );
                use std::io::Write;
                let _ = std::io::stdout().flush();
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer).ok();
                if answer.trim() != "yes" {
                    println!("aborted");
                    return Ok(ExitCode::from(1));
                }
            }
            let db = lithium_db::Database::open_from_config(&config)?;
            db.restore_from_backup(&file)?;
            println!("database restored from {}", file.display());
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn handle_app(config_arg: Option<&PathBuf>, command: AppCmd) -> Result<ExitCode> {
    let client = client(config_arg)?;
    match command {
        AppCmd::List => {
            let response = client.get("/api/v1/apps")?;
            let apps = response.body["applications"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if apps.is_empty() {
                println!("no applications");
                return Ok(ExitCode::SUCCESS);
            }
            println!(
                "{:<24} {:<28} {:<10} {:<8} {:<6} {:<7}",
                "ID", "NAME", "STRATEGY", "RUNTIME", "PORT", "ENABLED"
            );
            for app in apps {
                let port = app["port"]
                    .as_u64()
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "-".into());
                println!(
                    "{:<24} {:<28} {:<10} {:<8} {:<6} {:<7}",
                    app["id"].as_str().unwrap_or("-"),
                    truncate(app["name"].as_str().unwrap_or("-"), 28),
                    app["build_strategy"].as_str().unwrap_or("-"),
                    app["runtime"].as_str().unwrap_or("-"),
                    port,
                    app["enabled"].as_bool().unwrap_or(false)
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        AppCmd::Create(args) => {
            let input = create_input(&args)?;
            let response = client.post("/api/v1/apps", Some(&input))?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        AppCmd::Show { id } => {
            let response = client.get(&format!("/api/v1/apps/{}", app_id(&id)?))?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        AppCmd::Deploy { id, watch } => {
            let id = app_id(&id)?;
            let response = client.post(&format!("/api/v1/apps/{id}/deploy"), None)?;
            let deployment_id = response.body["deployment"]["id"]
                .as_str()
                .ok_or_else(|| {
                    LithiumError::Internal("daemon did not return a deployment id".into())
                })?
                .to_string();
            println!("queued deployment {deployment_id}");
            if watch {
                let ok = watch_deployment(&client, &deployment_id)?;
                if !ok {
                    return Ok(ExitCode::from(1));
                }
            }
            Ok(ExitCode::SUCCESS)
        }
        AppCmd::Start { id } => app_lifecycle(&client, &id, "start"),
        AppCmd::Stop { id } => app_lifecycle(&client, &id, "stop"),
        AppCmd::Restart { id } => app_lifecycle(&client, &id, "restart"),
        AppCmd::Logs { id, lines } => {
            let id = app_id(&id)?;
            let response = client.get(&format!(
                "/api/v1/apps/{id}/logs?lines={}",
                lines.clamp(1, 2000)
            ))?;
            print!("{}", response.body["logs"].as_str().unwrap_or(""));
            Ok(ExitCode::SUCCESS)
        }
        AppCmd::Rollback { id, deployment_id } => {
            let id = app_id(&id)?;
            check_path_id("deployment id", &deployment_id)?;
            let response = client.post(
                &format!("/api/v1/apps/{id}/rollback"),
                Some(&json!({ "deployment_id": deployment_id })),
            )?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        AppCmd::Delete { id, yes } => {
            let id = app_id(&id)?;
            if !yes {
                print!(
                    "Delete application '{id}'? Persistent data is kept. Type 'yes' to continue: "
                );
                use std::io::Write;
                let _ = std::io::stdout().flush();
                let mut answer = String::new();
                std::io::stdin().read_line(&mut answer).ok();
                if answer.trim() != "yes" {
                    println!("aborted");
                    return Ok(ExitCode::from(1));
                }
            }
            let response = client.delete(&format!("/api/v1/apps/{id}"))?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        AppCmd::Env { command } => handle_env(&client, command),
        AppCmd::Webhook { id } => {
            let response = client.get(&format!("/api/v1/apps/{}/webhook", app_id(&id)?))?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        AppCmd::WebhookRotate { id } => {
            let response = client.post(
                &format!("/api/v1/apps/{}/webhook/rotate", app_id(&id)?),
                None,
            )?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        AppCmd::Domains { command } => handle_domains(&client, command),
    }
}

fn app_lifecycle(client: &Client, id: &str, action: &str) -> Result<ExitCode> {
    let id = app_id(id)?;
    let response = client.post(&format!("/api/v1/apps/{id}/{action}"), None)?;
    print_json(&response.body);
    Ok(ExitCode::SUCCESS)
}

fn handle_env(client: &Client, command: EnvCmd) -> Result<ExitCode> {
    match command {
        EnvCmd::List { id } => {
            let response = client.get(&format!("/api/v1/apps/{}/env", app_id(&id)?))?;
            let vars = response.body["env"].as_array().cloned().unwrap_or_default();
            if vars.is_empty() {
                println!("no environment variables");
                return Ok(ExitCode::SUCCESS);
            }
            println!("{:<32} {:<8} {:<8} VALUE", "KEY", "SCOPE", "SECRET");
            for var in vars {
                let value = match var["value"].as_str() {
                    Some(v) => v.to_string(),
                    None => "(hidden)".to_string(),
                };
                println!(
                    "{:<32} {:<8} {:<8} {}",
                    var["key"].as_str().unwrap_or("-"),
                    var["scope"].as_str().unwrap_or("-"),
                    if var["is_secret"].as_bool().unwrap_or(false) {
                        "yes"
                    } else {
                        "no"
                    },
                    value
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        EnvCmd::Set {
            id,
            key,
            value,
            secret,
            scope,
        } => {
            if !matches!(scope.as_str(), "both" | "build" | "runtime") {
                return Err(LithiumError::Invalid(
                    "scope must be both, build or runtime".into(),
                ));
            }
            let response = client.post(
                &format!("/api/v1/apps/{}/env", app_id(&id)?),
                Some(&json!({
                    "key": key,
                    "value": value,
                    "is_secret": secret,
                    "scope": scope,
                })),
            )?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        EnvCmd::Unset { id, key } => {
            check_env_key(&key)?;
            let response = client.delete(&format!("/api/v1/apps/{}/env/{}", app_id(&id)?, key))?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn handle_domains(client: &Client, command: DomainsCmd) -> Result<ExitCode> {
    match command {
        DomainsCmd::List { id } => {
            let response = client.get(&format!("/api/v1/apps/{}/domains", app_id(&id)?))?;
            let domains = response.body["domains"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if domains.is_empty() {
                println!("no domains");
                return Ok(ExitCode::SUCCESS);
            }
            println!(
                "{:<24} {:<40} {:<6} {:<6}",
                "ID", "HOSTNAME", "PORT", "HTTPS"
            );
            for domain in domains {
                println!(
                    "{:<24} {:<40} {:<6} {:<6}",
                    domain["id"].as_str().unwrap_or("-"),
                    domain["hostname"].as_str().unwrap_or("-"),
                    domain["port"].as_u64().unwrap_or(0),
                    domain["https"].as_bool().unwrap_or(false)
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        DomainsCmd::Add {
            id,
            hostname,
            port,
            no_https,
        } => {
            let mut body = json!({
                "hostname": hostname,
                "https": !no_https,
            });
            if let Some(port) = port {
                body["port"] = json!(port);
            }
            let response = client.post(
                &format!("/api/v1/apps/{}/domains", app_id(&id)?),
                Some(&body),
            )?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        DomainsCmd::Delete { domain_id } => {
            check_path_id("domain id", &domain_id)?;
            let response = client.delete(&format!("/api/v1/domains/{domain_id}"))?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn handle_deployments(config_arg: Option<&PathBuf>, command: DeploymentsCmd) -> Result<ExitCode> {
    let client = client(config_arg)?;
    match command {
        DeploymentsCmd::List { app, limit } => {
            let mut path = format!("/api/v1/deployments?limit={}", limit.clamp(1, 200));
            if let Some(app) = app {
                path.push_str(&format!("&app_id={}", app_id(&app)?));
            }
            let response = client.get(&path)?;
            let deployments = response.body["deployments"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if deployments.is_empty() {
                println!("no deployments");
                return Ok(ExitCode::SUCCESS);
            }
            println!(
                "{:<40} {:<20} {:<14} {:<9} STARTED",
                "ID", "APP", "STATE", "TRIGGER"
            );
            for dep in deployments {
                println!(
                    "{:<40} {:<20} {:<14} {:<9} {}",
                    truncate(dep["id"].as_str().unwrap_or("-"), 40),
                    truncate(dep["app_id"].as_str().unwrap_or("-"), 20),
                    dep["state"].as_str().unwrap_or("-"),
                    dep["trigger"].as_str().unwrap_or("-"),
                    dep["started_at"].as_str().unwrap_or("-"),
                );
            }
            Ok(ExitCode::SUCCESS)
        }
        DeploymentsCmd::Show { id } => {
            let response = client.get(&format!("/api/v1/deployments/{}", app_id(&id)?))?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        DeploymentsCmd::Cancel { id } => {
            let response = client.post(
                &format!("/api/v1/deployments/{}/cancel", app_id(&id)?),
                None,
            )?;
            print_json(&response.body);
            Ok(ExitCode::SUCCESS)
        }
        DeploymentsCmd::Logs { id } => {
            let response = client.get(&format!("/api/v1/deployments/{}/logs", app_id(&id)?))?;
            print!("{}", response.body["log"].as_str().unwrap_or(""));
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(code) => code,
        Err(error) => status_error(error),
    }
}

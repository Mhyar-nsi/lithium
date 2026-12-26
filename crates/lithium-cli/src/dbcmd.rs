//! Database status, migration and backend switching helpers.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use lithium_core::config::{DaemonConfig, DatabaseBackend};
use lithium_core::{LithiumError, Result};

use crate::DatabaseCmd;

const SYSTEM_CONFIG_PATH: &str = "/etc/lithium/config.toml";

fn daemon_reachable(config: &DaemonConfig) -> bool {
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
    let Ok(mut addr) = config.socket_addr() else {
        return false;
    };
    if addr.ip().is_unspecified() {
        addr = SocketAddr::new(
            if addr.is_ipv4() {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            } else {
                IpAddr::V6(Ipv6Addr::LOCALHOST)
            },
            addr.port(),
        );
    }
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(1)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let request = "GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut buffer = [0u8; 128];
    match stream.read(&mut buffer) {
        Ok(read) => String::from_utf8_lossy(&buffer[..read])
            .lines()
            .next()
            .map(|line| line.contains(" 200 "))
            .unwrap_or(false),
        Err(_) => false,
    }
}

pub fn run(
    config: &DaemonConfig,
    config_arg: Option<&PathBuf>,
    command: DatabaseCmd,
) -> Result<ExitCode> {
    match command {
        DatabaseCmd::Status => status(config),
        DatabaseCmd::Migrate {
            to,
            url_file,
            sqlite_path,
            replace,
            switch,
            yes,
        } => migrate(
            config,
            config_arg,
            &to,
            url_file.as_deref(),
            sqlite_path.as_deref(),
            replace,
            switch,
            yes,
        ),
    }
}

fn status(config: &DaemonConfig) -> Result<ExitCode> {
    println!("backend: {}", config.database.backend.as_str());
    println!("target: {}", config.database_summary());
    let (backend, version) = lithium_db::probe_config_database(config)?;
    let latest = lithium_db::latest_version();
    println!("connection: reachable ({backend})");
    println!("schema version: {version} (supported: {latest})");
    if version == latest {
        let db = lithium_db::Database::open_from_config(config)?;
        println!("applications: {}", db.count_applications()?);
        println!("deployments: {}", db.count_deployments(None)?);
    } else if version < latest {
        println!("migrations are pending; start lithiumd or run a migration to apply them");
    }
    Ok(ExitCode::SUCCESS)
}

#[allow(clippy::too_many_arguments)]
fn migrate(
    config: &DaemonConfig,
    config_arg: Option<&PathBuf>,
    to: &str,
    url_file: Option<&Path>,
    sqlite_path: Option<&Path>,
    replace: bool,
    switch: bool,
    yes: bool,
) -> Result<ExitCode> {
    let target_backend = DatabaseBackend::parse(to).ok_or_else(|| {
        LithiumError::Invalid(format!("unknown backend '{to}'; use sqlite or postgres"))
    })?;
    let source_backend = config.database.backend;
    if source_backend == target_backend {
        return Err(LithiumError::Invalid(format!(
            "the configured backend is already {}",
            target_backend.as_str()
        )));
    }
    if switch && config_arg.is_none() && !Path::new(SYSTEM_CONFIG_PATH).exists() {
        return Err(LithiumError::Config(
            "--switch needs a configuration file (pass --config <path>)".into(),
        ));
    }
    let switch_path = if switch {
        Some(
            config_arg
                .cloned()
                .unwrap_or_else(|| PathBuf::from(SYSTEM_CONFIG_PATH)),
        )
    } else {
        None
    };

    if daemon_reachable(config) {
        return Err(LithiumError::Conflict(
            "lithiumd is running; stop it first (systemctl stop lithiumd) so the source \
             database is write-consistent"
                .into(),
        ));
    }

    // Export a consistent snapshot of the source database. This is also the
    // pre-migration backup, written before the target is touched.
    let source = lithium_db::Database::open_from_config(config)?;
    source.integrity_check()?;
    let latest = lithium_db::latest_version();
    let version = source.schema_version()?;
    if version != latest {
        return Err(LithiumError::Config(format!(
            "source schema version is {version}, expected {latest}; start lithiumd once \
             with the current version to apply migrations, then retry"
        )));
    }
    let snapshot = source.export_snapshot()?;
    let backups = config.paths().backups_dir();
    std::fs::create_dir_all(&backups)?;
    let stamp = chrono::Utc::now().format("%Y%m%d-%H%M%S%.3f");
    let backup_path = backups.join(format!("pre-migrate-{stamp}.snapshot.json"));
    lithium_db::write_snapshot_file(&snapshot, &backup_path)?;
    println!(
        "source snapshot: {} rows across {} tables",
        snapshot.counts.values().sum::<usize>(),
        snapshot.counts.len()
    );
    println!("pre-migration backup: {}", backup_path.display());

    // Open the target database. PostgreSQL needs an explicit URL file so the
    // password never appears in process arguments or logs.
    let target = match target_backend {
        DatabaseBackend::Postgres => {
            let url_file = url_file.ok_or_else(|| {
                LithiumError::Invalid("--url-file <path> is required for --to postgres".into())
            })?;
            let url = lithium_db::read_database_url_file(url_file)?;
            let settings = lithium_db::PostgresSettings::new(
                url,
                config.database.postgres_max_connections,
                Duration::from_secs(config.database.postgres_connect_timeout_secs),
                config.database.postgres_connect_retries,
            );
            lithium_db::Database::open_postgres(settings)?
        }
        DatabaseBackend::Sqlite => {
            let path = sqlite_path.ok_or_else(|| {
                LithiumError::Invalid("--sqlite-path <path> is required for --to sqlite".into())
            })?;
            if !path.is_absolute() {
                return Err(LithiumError::Invalid(
                    "the SQLite target path must be absolute".into(),
                ));
            }
            lithium_db::Database::open(path)?
        }
    };
    println!("target database: {}", target.target());

    let existing = target.export_snapshot()?;
    let existing_rows: usize = existing.counts.values().sum();
    if existing_rows > 0 && !replace {
        return Err(LithiumError::Conflict(format!(
            "target database already contains {existing_rows} row(s); pass --replace to \
             overwrite it or choose an empty target"
        )));
    }
    if !yes {
        print!(
            "Migrate {} row(s) from {} to {}? The source database is not modified. \
             Type 'yes' to continue: ",
            snapshot.counts.values().sum::<usize>(),
            source_backend.as_str(),
            target_backend.as_str()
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

    target.import_snapshot(&snapshot, replace)?;
    // Post-migration verification: schema, integrity, row counts and exact data.
    target.integrity_check()?;
    let verify = target.export_snapshot().map_err(|e| {
        LithiumError::Internal(format!(
            "post-migration verification failed: {e}. The source database is untouched."
        ))
    })?;
    if verify.counts != snapshot.counts {
        return Err(LithiumError::Internal(
            "post-migration verification failed: row counts differ from the source. \
             The source database is untouched."
                .into(),
        ));
    }
    if verify.checksum != snapshot.checksum {
        return Err(LithiumError::Internal(
            "post-migration verification failed: table data differs from the source. \
             The source database is untouched."
                .into(),
        ));
    }
    println!(
        "migrated and verified {} row(s); source database was not modified",
        snapshot.counts.values().sum::<usize>()
    );

    if let Some(path) = switch_path {
        let url_file = url_file.map(Path::to_path_buf);
        let sqlite_path = sqlite_path.map(Path::to_path_buf);
        update_config(
            &path,
            target_backend,
            url_file.as_deref(),
            sqlite_path.as_deref(),
        )?;
        println!(
            "updated {}: backend is now {}; start lithiumd (systemctl start lithiumd)",
            path.display(),
            target_backend.as_str()
        );
    } else {
        println!("configuration was not changed; to switch backends edit the configuration file:");
        match target_backend {
            DatabaseBackend::Postgres => {
                println!("  [database] backend = \"postgres\"");
                println!(
                    "  postgres_url_file = \"{}\"",
                    url_file
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "<path>".into())
                );
            }
            DatabaseBackend::Sqlite => {
                println!("  [database] backend = \"sqlite\"");
                println!(
                    "  db_path = \"{}\"",
                    sqlite_path
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "<path>".into())
                );
            }
        }
        println!("or re-run with --switch to apply it automatically");
    }
    Ok(ExitCode::SUCCESS)
}

fn update_config(
    path: &Path,
    backend: DatabaseBackend,
    url_file: Option<&Path>,
    sqlite_path: Option<&Path>,
) -> Result<()> {
    let text = std::fs::read_to_string(path).map_err(|source| LithiumError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut value: toml::Value = toml::from_str(&text)
        .map_err(|e| LithiumError::Config(format!("{}: {e}", path.display())))?;
    let table = value
        .as_table_mut()
        .ok_or_else(|| LithiumError::Config("configuration root must be a table".into()))?;
    {
        let database = table
            .entry("database".to_string())
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .ok_or_else(|| LithiumError::Config("[database] must be a table".into()))?;
        database.insert(
            "backend".to_string(),
            toml::Value::String(backend.as_str().to_string()),
        );
        match backend {
            DatabaseBackend::Postgres => {
                let url_file = url_file.ok_or_else(|| {
                    LithiumError::Invalid("missing PostgreSQL URL file for --switch".into())
                })?;
                database.insert(
                    "postgres_url_file".to_string(),
                    toml::Value::String(url_file.display().to_string()),
                );
            }
            DatabaseBackend::Sqlite => {
                database.remove("postgres_url_file");
            }
        }
    }
    match backend {
        DatabaseBackend::Postgres => {
            table.remove("db_path");
        }
        DatabaseBackend::Sqlite => {
            if let Some(sqlite_path) = sqlite_path {
                table.insert(
                    "db_path".to_string(),
                    toml::Value::String(sqlite_path.display().to_string()),
                );
            }
        }
    }
    let rendered = toml::to_string_pretty(&value)
        .map_err(|e| LithiumError::Internal(format!("cannot serialize configuration: {e}")))?;
    let temp = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&temp, rendered)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o640));
    }
    std::fs::rename(&temp, path)?;
    println!(
        "note: comments in {} were normalized while updating the database section",
        path.display()
    );
    Ok(())
}

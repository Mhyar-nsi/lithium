//! Integration tests against a real PostgreSQL server.
//!
//! These tests are `#[ignore]` so a plain `cargo test` never needs a database.
//! Run them with:
//!
//! ```text
//! LITHIUM_TEST_DATABASE_URL=postgres://user:password@host:5432/db cargo test -p lithium-db --test backends -- --ignored --test-threads=1
//! ```
//!
//! The URL database is a disposable test database: the tests wipe it.

use std::sync::Arc;
use std::time::Duration;

use lithium_core::model::{
    ApplicationInput, BuildStrategy, DeploymentState, EnvScope, RuntimeKind, Trigger,
};
use lithium_core::LithiumError;
use lithium_db::{Database, PostgresSettings};

fn pg_settings(max_connections: u32) -> PostgresSettings {
    let url = std::env::var("LITHIUM_TEST_DATABASE_URL")
        .expect("LITHIUM_TEST_DATABASE_URL must be set for PostgreSQL tests");
    PostgresSettings::new(url, max_connections, Duration::from_secs(5), 3)
}

fn wipe(db: &Database) {
    let empty = Database::open_in_memory()
        .unwrap()
        .export_snapshot()
        .unwrap();
    db.import_snapshot(&empty, true).unwrap();
}

fn app_input(name: &str) -> ApplicationInput {
    ApplicationInput {
        name: name.into(),
        repo_url: Some("https://github.com/example/app.git".into()),
        build_strategy: BuildStrategy::Native,
        runtime: RuntimeKind::Systemd,
        port: Some(3000),
        ..Default::default()
    }
}

#[test]
#[ignore = "requires LITHIUM_TEST_DATABASE_URL and a running PostgreSQL server"]
fn postgres_crud_constraints_and_concurrency() {
    let db = Arc::new(Database::open_postgres(pg_settings(4)).unwrap());
    assert_eq!(db.backend_name(), "postgres");
    db.migrate().unwrap();
    db.integrity_check().unwrap();
    assert_eq!(db.schema_version().unwrap(), lithium_db::latest_version());
    wipe(&db);

    // --- users and sessions ------------------------------------------------
    assert!(!db.has_any_user().unwrap());
    let admin = db.create_initial_admin("admin", "argon2-hash").unwrap();
    assert!(db.has_any_user().unwrap());
    assert!(matches!(
        db.create_initial_admin("second", "hash"),
        Err(LithiumError::Conflict(_))
    ));
    let record = db.find_user_with_hash("admin").unwrap().unwrap();
    assert_eq!(record.password_hash, "argon2-hash");
    assert_eq!(record.user.id, admin.id);

    let future = chrono::Utc::now() + chrono::Duration::hours(1);
    db.create_session(&admin.id, "token-1", "csrf-1", future)
        .unwrap();
    let (session, user) = db.find_session("token-1").unwrap().unwrap();
    assert_eq!(session.csrf_token, "csrf-1");
    assert_eq!(user.username, "admin");
    let past = chrono::Utc::now() - chrono::Duration::seconds(5);
    db.create_session(&admin.id, "token-old", "csrf-2", past)
        .unwrap();
    assert!(db.find_session("token-old").unwrap().is_none());
    assert_eq!(db.count_sessions(&admin.id).unwrap(), 2);
    db.delete_expired_sessions().unwrap();
    assert_eq!(db.count_sessions(&admin.id).unwrap(), 1);
    db.delete_session("token-1").unwrap();
    assert!(db.find_session("token-1").unwrap().is_none());
    db.create_session(&admin.id, "token-2", "csrf-3", future)
        .unwrap();
    db.update_password(&admin.id, "new-hash").unwrap();
    assert!(db.find_session("token-2").unwrap().is_none());
    assert_eq!(
        db.find_user_with_hash("admin")
            .unwrap()
            .unwrap()
            .password_hash,
        "new-hash"
    );

    // --- applications ------------------------------------------------------
    let app = db.create_application("demo", &app_input("Demo")).unwrap();
    assert_eq!(app.port, Some(3000));
    let duplicate = db.create_application("demo", &app_input("Again"));
    match duplicate {
        Err(LithiumError::Conflict(message)) => {
            assert!(message.contains("already exists"), "{message}")
        }
        other => panic!("expected conflict, got {other:?}"),
    }
    let mut updated = app_input("Renamed");
    updated.resources.memory_max_mb = Some(256);
    updated.enabled = false;
    let stored = db.update_application("demo", &updated).unwrap();
    assert_eq!(stored.name, "Renamed");
    assert_eq!(stored.resources.memory_max_mb, Some(256));
    assert!(!stored.enabled);
    assert!(matches!(
        db.update_application("nope", &updated),
        Err(LithiumError::NotFound(_))
    ));
    assert_eq!(db.list_applications().unwrap().len(), 1);
    assert_eq!(db.count_applications().unwrap(), 1);

    // --- deployments -------------------------------------------------------
    let first = db.create_deployment("demo", Trigger::Manual, None).unwrap();
    assert_eq!(first.state, DeploymentState::Queued);
    db.set_deployment_state(&first.id, DeploymentState::Building)
        .unwrap();
    db.update_deployment_execution(
        &first.id,
        Some("abc123"),
        Some("/var/lib/lithium/apps/demo/releases/abc123"),
        None,
        None,
    )
    .unwrap();
    db.set_deployment_metadata(&first.id, &serde_json::json!({"tool":"test"}))
        .unwrap();
    db.finish_deployment(&first.id, DeploymentState::Successful, None)
        .unwrap();
    let stored = db.get_deployment(&first.id).unwrap();
    assert_eq!(stored.commit_sha.as_deref(), Some("abc123"));
    assert_eq!(stored.build_metadata["tool"], "test");
    assert!(stored.finished_at.is_some());

    let second = db
        .create_deployment("demo", Trigger::Webhook, Some(&first.id))
        .unwrap();
    db.set_deployment_state(&second.id, DeploymentState::HealthChecking)
        .unwrap();
    assert_eq!(db.active_deployments().unwrap().len(), 1);
    assert_eq!(
        db.active_deployment_for("demo").unwrap().unwrap().id,
        second.id
    );
    let interrupted = db.fail_interrupted_deployments("daemon restart").unwrap();
    assert_eq!(interrupted.len(), 1);
    let failed = db.get_deployment(&second.id).unwrap();
    assert_eq!(failed.state, DeploymentState::Failed);
    assert_eq!(failed.error.as_deref(), Some("daemon restart"));
    assert!(db.active_deployments().unwrap().is_empty());

    let third = db
        .create_deployment("demo", Trigger::Cli, Some(&first.id))
        .unwrap();
    db.finish_deployment(&third.id, DeploymentState::Failed, Some("build failed"))
        .unwrap();
    let latest_good = db
        .latest_successful_deployment("demo", None)
        .unwrap()
        .unwrap();
    assert_eq!(latest_good.id, first.id);
    assert_eq!(db.latest_deployment("demo").unwrap().unwrap().id, third.id);
    assert_eq!(db.count_deployments(Some("demo")).unwrap(), 3);
    assert_eq!(db.list_deployments(Some("demo"), 2, 0).unwrap().len(), 2);
    let pruned = db.prune_deployments("demo", 1).unwrap();
    assert_eq!(pruned.len(), 2);
    assert_eq!(db.count_deployments(Some("demo")).unwrap(), 1);
    assert!(matches!(
        db.create_deployment("ghost", Trigger::Manual, None),
        Err(LithiumError::Database(_))
    ));
    assert!(matches!(
        db.finish_deployment("ghost", DeploymentState::Failed, None),
        Err(LithiumError::NotFound(_))
    ));
    assert!(matches!(
        db.finish_deployment(&first.id, DeploymentState::Building, None),
        Err(LithiumError::Invalid(_))
    ));

    // --- environment variables --------------------------------------------
    let env = db
        .upsert_env_var("demo", "API_KEY", "secret-1", true, EnvScope::Runtime)
        .unwrap();
    assert_eq!(env.display_value(), "••••••••");
    let env2 = db
        .upsert_env_var("demo", "API_KEY", "secret-2", true, EnvScope::Both)
        .unwrap();
    assert_eq!(env.id, env2.id, "upsert must keep the row id");
    db.upsert_env_var("demo", "PLAIN", "visible", false, EnvScope::Build)
        .unwrap();
    let vars = db.list_env_vars("demo").unwrap();
    assert_eq!(vars.len(), 2);
    assert_eq!(vars[0].key, "API_KEY");
    assert_eq!(vars[0].value, "secret-2");
    db.delete_env_var("demo", "PLAIN").unwrap();
    assert!(matches!(
        db.delete_env_var("demo", "PLAIN"),
        Err(LithiumError::NotFound(_))
    ));

    // --- domains and volumes ----------------------------------------------
    let domain = db
        .create_domain("demo", "app.example.com", 3000, true)
        .unwrap();
    match db.create_domain("demo", "app.example.com", 3000, true) {
        Err(LithiumError::Conflict(message)) => assert!(message.contains("already in use")),
        other => panic!("expected conflict, got {other:?}"),
    }
    assert_eq!(
        db.get_domain(&domain.id).unwrap().hostname,
        "app.example.com"
    );
    assert_eq!(db.list_domains(None).unwrap().len(), 1);
    assert!(matches!(
        db.create_domain("ghost", "x.example.com", 3000, true),
        Err(LithiumError::Database(_))
    ));

    let volume = db.create_volume("demo", "uploads", "/app/uploads").unwrap();
    match db.create_volume("demo", "uploads", "/other") {
        Err(LithiumError::Conflict(message)) => assert!(message.contains("already exists")),
        other => panic!("expected conflict, got {other:?}"),
    }
    assert_eq!(db.list_volumes("demo").unwrap().len(), 1);
    assert!(matches!(
        db.delete_volume("demo", "missing"),
        Err(LithiumError::NotFound(_))
    ));
    db.delete_volume("demo", &volume.id).unwrap();

    // --- webhooks, settings, audit ----------------------------------------
    let s1 = db.ensure_webhook_secret("demo").unwrap();
    assert_eq!(s1.len(), 64);
    assert_eq!(db.ensure_webhook_secret("demo").unwrap(), s1);
    let s2 = db.rotate_webhook_secret("demo").unwrap();
    assert_ne!(s1, s2);
    assert_eq!(
        db.get_webhook_secret("demo").unwrap().as_deref(),
        Some(s2.as_str())
    );
    assert!(db.record_webhook_delivery("demo", "delivery-1").unwrap());
    assert!(!db.record_webhook_delivery("demo", "delivery-1").unwrap());
    assert_eq!(
        db.prune_webhook_deliveries(chrono::Utc::now() + chrono::Duration::hours(1))
            .unwrap(),
        1
    );

    assert!(db.get_setting("theme").unwrap().is_none());
    db.set_setting("theme", "dark").unwrap();
    db.set_setting("theme", "light").unwrap();
    assert_eq!(db.get_setting("theme").unwrap().as_deref(), Some("light"));

    db.add_audit("admin", "app.create", "demo").unwrap();
    db.add_audit("admin", "deploy.manual", &first.id).unwrap();
    let audit = db.list_audit(10).unwrap();
    assert_eq!(audit[0].action, "deploy.manual");
    assert_eq!(audit[1].action, "app.create");

    // --- cascades ----------------------------------------------------------
    db.delete_application("demo").unwrap();
    assert!(db.list_deployments(None, 10, 0).unwrap().is_empty());
    assert!(db.list_domains(None).unwrap().is_empty());
    assert!(db.list_env_vars("demo").unwrap().is_empty());
    assert!(db.get_webhook_secret("demo").unwrap().is_none());
    assert!(matches!(
        db.record_webhook_delivery("demo", "delivery-1"),
        Err(LithiumError::Database(_))
    ));
    assert!(db.delete_application("demo").is_err());

    // --- concurrent access through the pool --------------------------------
    let mut handles = Vec::new();
    for worker in 0..4 {
        let db = db.clone();
        handles.push(std::thread::spawn(move || {
            for index in 0..10 {
                let id = format!("w{worker}-{index}");
                db.create_application(&id, &app_input(&id)).unwrap();
                assert!(db.application_exists(&id).unwrap());
                db.set_setting(&id, "value").unwrap();
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(db.count_applications().unwrap(), 40);

    // --- connection failure is reported and never retried forever ----------
    let bad = PostgresSettings::new(
        "postgres://lithium:wrong-password@127.0.0.1:1/none",
        1,
        Duration::from_millis(300),
        2,
    );
    let error = match Database::open_postgres(bad) {
        Ok(_) => panic!("connection to port 1 must fail"),
        Err(error) => error.to_string(),
    };
    assert!(!error.contains("wrong-password"), "{error}");
}

#[test]
#[ignore = "requires LITHIUM_TEST_DATABASE_URL and a running PostgreSQL server"]
fn sqlite_postgres_migration_backup_and_restore() {
    let dir = std::env::temp_dir().join(format!("lithium-migrate-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let sqlite_path = dir.join("lithium.db");
    let source = Database::open(&sqlite_path).unwrap();

    // Seed a rich dataset in SQLite.
    let admin = source.create_initial_admin("admin", "hash-value").unwrap();
    source
        .create_session(
            &admin.id,
            "session-hash",
            "csrf-token",
            chrono::Utc::now() + chrono::Duration::hours(2),
        )
        .unwrap();
    let app = source
        .create_application("billing", &app_input("Billing"))
        .unwrap();
    let dep = source
        .create_deployment("billing", Trigger::Manual, None)
        .unwrap();
    source
        .set_deployment_metadata(
            &dep.id,
            &serde_json::json!({"runtime":"node","version":"20"}),
        )
        .unwrap();
    source
        .finish_deployment(&dep.id, DeploymentState::Successful, None)
        .unwrap();
    source
        .upsert_env_var(
            "billing",
            "DB_PASSWORD",
            "top-secret",
            true,
            EnvScope::Runtime,
        )
        .unwrap();
    source
        .upsert_env_var("billing", "NODE_ENV", "production", false, EnvScope::Both)
        .unwrap();
    let domain = source
        .create_domain("billing", "billing.example.com", 3000, true)
        .unwrap();
    source
        .create_volume("billing", "uploads", "/data/uploads")
        .unwrap();
    let webhook_secret = source.ensure_webhook_secret("billing").unwrap();
    source
        .record_webhook_delivery("billing", "delivery-1")
        .unwrap();
    source.set_setting("installed", "yes").unwrap();
    source.add_audit("admin", "app.create", "billing").unwrap();
    let before = source.export_snapshot().unwrap();
    assert_eq!(before.backend, "sqlite");
    assert_eq!(before.counts["applications"], 1);
    assert_eq!(before.counts["env_vars"], 2);
    assert_eq!(before.counts["audit_log"], 1);

    // --- SQLite -> PostgreSQL ---------------------------------------------
    let postgres = Database::open_postgres(pg_settings(4)).unwrap();
    wipe(&postgres);
    postgres.import_snapshot(&before, false).unwrap();
    let imported = postgres.export_snapshot().unwrap();
    assert_eq!(imported.backend, "postgres");
    assert_eq!(imported.counts, before.counts);
    for (table, rows) in &before.tables {
        let other = &imported.tables[table];
        if other != rows {
            if other.len() != rows.len() {
                panic!(
                    "table {table}: {} rows in SQLite, {} in PostgreSQL",
                    rows.len(),
                    other.len()
                );
            }
            let index = rows.iter().zip(other).position(|(a, b)| a != b).unwrap();
            panic!(
                "table {table} row {index} differs:\n  sqlite:   {:?}\n  postgres: {:?}",
                rows[index], other[index]
            );
        }
    }
    assert_eq!(
        imported.checksum, before.checksum,
        "table data must be identical after migration"
    );
    // Identifiers, secrets, hashes and timestamps are preserved.
    assert_eq!(postgres.get_application("billing").unwrap().id, app.id);
    assert_eq!(
        postgres.get_deployment(&dep.id).unwrap().build_metadata["runtime"],
        "node"
    );
    assert_eq!(
        postgres
            .get_env_var("billing", "DB_PASSWORD")
            .unwrap()
            .unwrap()
            .value,
        "top-secret"
    );
    assert_eq!(
        postgres.get_domain(&domain.id).unwrap().hostname,
        "billing.example.com"
    );
    assert_eq!(
        postgres.get_webhook_secret("billing").unwrap().as_deref(),
        Some(webhook_secret.as_str())
    );
    assert_eq!(
        postgres
            .find_user_with_hash("admin")
            .unwrap()
            .unwrap()
            .password_hash,
        "hash-value"
    );
    let audit = postgres.list_audit(10).unwrap();
    assert_eq!(audit[0].detail, "billing");
    // The application is fully usable on PostgreSQL after the import.
    let env = postgres
        .upsert_env_var("billing", "NEW_KEY", "new-value", false, EnvScope::Runtime)
        .unwrap();
    postgres.delete_env_var("billing", &env.key).unwrap();
    assert_eq!(postgres.count_applications().unwrap(), 1);
    // Importing into a populated database without replace is refused.
    assert!(matches!(
        postgres.import_snapshot(&before, false),
        Err(LithiumError::Conflict(_))
    ));

    // --- PostgreSQL logical backup and restore -----------------------------
    let backup_file = dir.join("pg-backup.snapshot.json");
    postgres.backup_to(&backup_file).unwrap();
    let backup = lithium_db::read_snapshot_file(&backup_file).unwrap();
    assert_eq!(backup.backend, "postgres");
    postgres
        .upsert_env_var("billing", "EXTRA", "x", false, EnvScope::Runtime)
        .unwrap();
    postgres.restore_from_backup(&backup_file).unwrap();
    assert!(postgres.get_env_var("billing", "EXTRA").unwrap().is_none());
    assert_eq!(
        postgres.export_snapshot().unwrap().checksum,
        backup.checksum
    );

    // The PostgreSQL snapshot also restores into SQLite directly.
    let snapshot_restore_path = dir.join("snapshot-restore.db");
    let snapshot_restore = Database::open(&snapshot_restore_path).unwrap();
    snapshot_restore.restore_from_backup(&backup_file).unwrap();
    assert_eq!(
        snapshot_restore.export_snapshot().unwrap().checksum,
        backup.checksum
    );

    // Tampered backups are rejected before any data changes.
    let mut tampered = backup.clone();
    tampered
        .tables
        .get_mut("applications")
        .unwrap()
        .push(vec![Some("injected".into()); 14]);
    let tampered_path = dir.join("tampered.snapshot.json");
    std::fs::write(&tampered_path, serde_json::to_vec(&tampered).unwrap()).unwrap();
    assert!(lithium_db::read_snapshot_file(&tampered_path).is_err());
    assert!(postgres.restore_from_backup(&tampered_path).is_err());
    assert_eq!(
        postgres.export_snapshot().unwrap().checksum,
        backup.checksum,
        "a failed restore must not modify data"
    );

    // --- PostgreSQL -> SQLite ---------------------------------------------
    let roundtrip_path = dir.join("roundtrip.db");
    let roundtrip = Database::open(&roundtrip_path).unwrap();
    let snapshot = postgres.export_snapshot().unwrap();
    roundtrip.import_snapshot(&snapshot, false).unwrap();
    let restored = roundtrip.export_snapshot().unwrap();
    assert_eq!(restored.checksum, snapshot.checksum);
    assert_eq!(
        roundtrip
            .get_env_var("billing", "DB_PASSWORD")
            .unwrap()
            .unwrap()
            .value,
        "top-secret"
    );
    // SQLite constraints still hold after the import.
    assert!(matches!(
        roundtrip.create_domain("billing", "billing.example.com", 3000, true),
        Err(LithiumError::Conflict(_))
    ));

    wipe(&postgres);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "requires LITHIUM_TEST_DATABASE_URL and a running PostgreSQL server"]
fn postgres_pool_limits_connections_and_recovers() {
    let db = Arc::new(Database::open_postgres(pg_settings(1)).unwrap());
    wipe(&db);
    // With one pooled connection, concurrent callers queue instead of failing.
    let mut handles = Vec::new();
    for worker in 0..4 {
        let db = db.clone();
        handles.push(std::thread::spawn(move || {
            for index in 0..5 {
                let id = format!("pool-{worker}-{index}");
                db.create_application(&id, &app_input(&id)).unwrap();
                assert!(db.get_application(&id).is_ok());
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(db.count_applications().unwrap(), 20);
    wipe(&db);

    // Retry policy is bounded: a single attempt against a closed port fails fast.
    let bad = PostgresSettings::new(
        "postgres://lithium:secret@127.0.0.1:1/none",
        1,
        Duration::from_millis(200),
        1,
    );
    let started = std::time::Instant::now();
    assert!(Database::open_postgres(bad).is_err());
    assert!(started.elapsed() < Duration::from_secs(10));
}

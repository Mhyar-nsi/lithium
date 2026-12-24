//! Embedded schema migrations. Each migration runs once inside a transaction.

pub const MIGRATIONS: &[(i64, &str)] = &[
    (
        1,
        r#"
        CREATE TABLE users (
            id TEXT PRIMARY KEY,
            username TEXT NOT NULL UNIQUE,
            password_hash TEXT NOT NULL,
            created_at TEXT NOT NULL,
            password_changed_at TEXT NOT NULL
        );

        CREATE TABLE sessions (
            token_hash TEXT PRIMARY KEY,
            user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
            csrf_token TEXT NOT NULL,
            created_at TEXT NOT NULL,
            expires_at TEXT NOT NULL
        );
        CREATE INDEX idx_sessions_expires ON sessions(expires_at);

        CREATE TABLE settings (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
        );

        CREATE TABLE applications (
            id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            description TEXT NOT NULL DEFAULT '',
            repo_url TEXT,
            branch TEXT NOT NULL DEFAULT 'main',
            commit_sha TEXT,
            build_strategy TEXT NOT NULL DEFAULT 'native',
            runtime TEXT NOT NULL DEFAULT 'systemd',
            config_json TEXT NOT NULL DEFAULT '{}',
            port INTEGER,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL,
            last_deployed_at TEXT
        );

        CREATE TABLE deployments (
            id TEXT PRIMARY KEY,
            app_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
            commit_sha TEXT,
            previous_deployment_id TEXT,
            state TEXT NOT NULL,
            trigger TEXT NOT NULL DEFAULT 'manual',
            started_at TEXT NOT NULL,
            finished_at TEXT,
            error TEXT,
            release_dir TEXT,
            image TEXT,
            build_metadata TEXT NOT NULL DEFAULT '{}'
        );
        CREATE INDEX idx_deployments_app ON deployments(app_id, started_at DESC);
        CREATE INDEX idx_deployments_state ON deployments(state);

        CREATE TABLE domains (
            id TEXT PRIMARY KEY,
            app_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
            hostname TEXT NOT NULL UNIQUE,
            port INTEGER NOT NULL,
            https INTEGER NOT NULL DEFAULT 1,
            created_at TEXT NOT NULL
        );
        CREATE INDEX idx_domains_app ON domains(app_id);

        CREATE TABLE env_vars (
            id TEXT PRIMARY KEY,
            app_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
            key TEXT NOT NULL,
            value TEXT NOT NULL,
            is_secret INTEGER NOT NULL DEFAULT 0,
            scope TEXT NOT NULL DEFAULT 'both',
            UNIQUE(app_id, key)
        );

        CREATE TABLE volumes (
            id TEXT PRIMARY KEY,
            app_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
            name TEXT NOT NULL,
            mount_path TEXT NOT NULL,
            created_at TEXT NOT NULL,
            UNIQUE(app_id, name)
        );

        CREATE TABLE webhooks (
            app_id TEXT PRIMARY KEY REFERENCES applications(id) ON DELETE CASCADE,
            secret TEXT NOT NULL
        );

        CREATE TABLE webhook_deliveries (
            app_id TEXT NOT NULL REFERENCES applications(id) ON DELETE CASCADE,
            delivery_id TEXT NOT NULL,
            received_at TEXT NOT NULL,
            PRIMARY KEY (app_id, delivery_id)
        );

        CREATE TABLE audit_log (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            at TEXT NOT NULL,
            actor TEXT NOT NULL,
            action TEXT NOT NULL,
            detail TEXT NOT NULL DEFAULT ''
        );
        CREATE INDEX idx_audit_at ON audit_log(at DESC);
        "#,
    ),
    (
        2,
        r#"
        CREATE INDEX idx_env_vars_app ON env_vars(app_id);
        CREATE INDEX idx_volumes_app ON volumes(app_id);
        "#,
    ),
];

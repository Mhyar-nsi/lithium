//! Backend-neutral logical snapshots.
//!
//! A snapshot is a JSON document with every control-plane table. It is used
//! for PostgreSQL logical backups, for moving data between SQLite and
//! PostgreSQL, and for restore verification. Values are stored in a canonical
//! text form so the same snapshot can be imported into either backend without
//! losing identifiers, timestamps, password hashes, webhook secrets or
//! environment variables.

use std::collections::BTreeMap;
use std::path::Path;

use chrono::SecondsFormat;
use lithium_core::{LithiumError, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::postgres::PostgresDb;
use crate::sqlite::SqliteDb;

/// Snapshot format version.
pub const SNAPSHOT_FORMAT: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColType {
    Text,
    /// 32-bit integer column (`int4` on PostgreSQL).
    Int,
    /// 64-bit integer column (`bigserial` on PostgreSQL).
    BigInt,
    Bool,
}

struct Column {
    name: &'static str,
    ty: ColType,
}

struct TableSpec {
    name: &'static str,
    columns: &'static [Column],
    /// Columns used for deterministic ordering during export.
    order_by: &'static str,
}

macro_rules! cols {
    ($(($name:literal, $ty:ident)),+ $(,)?) => {
        &[$(Column { name: $name, ty: ColType::$ty }),+]
    };
}

/// Tables in dependency (insert) order.
const TABLES: &[TableSpec] = &[
    TableSpec {
        name: "users",
        columns: cols![
            ("id", Text),
            ("username", Text),
            ("password_hash", Text),
            ("created_at", Text),
            ("password_changed_at", Text),
        ],
        order_by: "id",
    },
    TableSpec {
        name: "applications",
        columns: cols![
            ("id", Text),
            ("name", Text),
            ("description", Text),
            ("repo_url", Text),
            ("branch", Text),
            ("commit_sha", Text),
            ("build_strategy", Text),
            ("runtime", Text),
            ("config_json", Text),
            ("port", Int),
            ("enabled", Bool),
            ("created_at", Text),
            ("updated_at", Text),
            ("last_deployed_at", Text),
        ],
        order_by: "id",
    },
    TableSpec {
        name: "deployments",
        columns: cols![
            ("id", Text),
            ("app_id", Text),
            ("commit_sha", Text),
            ("previous_deployment_id", Text),
            ("state", Text),
            ("trigger", Text),
            ("started_at", Text),
            ("finished_at", Text),
            ("error", Text),
            ("release_dir", Text),
            ("image", Text),
            ("build_metadata", Text),
        ],
        order_by: "id",
    },
    TableSpec {
        name: "domains",
        columns: cols![
            ("id", Text),
            ("app_id", Text),
            ("hostname", Text),
            ("port", Int),
            ("https", Bool),
            ("created_at", Text),
        ],
        order_by: "id",
    },
    TableSpec {
        name: "env_vars",
        columns: cols![
            ("id", Text),
            ("app_id", Text),
            ("key", Text),
            ("value", Text),
            ("is_secret", Bool),
            ("scope", Text),
        ],
        order_by: "id",
    },
    TableSpec {
        name: "volumes",
        columns: cols![
            ("id", Text),
            ("app_id", Text),
            ("name", Text),
            ("mount_path", Text),
            ("created_at", Text),
        ],
        order_by: "id",
    },
    TableSpec {
        name: "webhooks",
        columns: cols![("app_id", Text), ("secret", Text)],
        order_by: "app_id",
    },
    TableSpec {
        name: "webhook_deliveries",
        columns: cols![
            ("app_id", Text),
            ("delivery_id", Text),
            ("received_at", Text),
        ],
        order_by: "app_id, delivery_id",
    },
    TableSpec {
        name: "settings",
        columns: cols![("key", Text), ("value", Text)],
        order_by: "key",
    },
    TableSpec {
        name: "sessions",
        columns: cols![
            ("token_hash", Text),
            ("user_id", Text),
            ("csrf_token", Text),
            ("created_at", Text),
            ("expires_at", Text),
        ],
        order_by: "token_hash",
    },
    TableSpec {
        name: "audit_log",
        columns: cols![
            ("id", BigInt),
            ("at", Text),
            ("actor", Text),
            ("action", Text),
            ("detail", Text),
        ],
        order_by: "id",
    },
];

/// Logical snapshot of the whole control plane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub format: u32,
    /// Backend the snapshot was exported from (`sqlite` or `postgres`).
    pub backend: String,
    pub created_at: String,
    pub schema_version: i64,
    /// Rows per table in [`TABLES`] order; each row has one value per column.
    /// Every non-null value is a string (`"1"`, `"true"`, `"text"`).
    pub tables: BTreeMap<String, Vec<Vec<Option<String>>>>,
    pub counts: BTreeMap<String, usize>,
    /// SHA-256 over format, schema version and table data.
    pub checksum: String,
}

#[derive(Serialize)]
struct ChecksumInput<'a> {
    format: u32,
    schema_version: i64,
    tables: &'a BTreeMap<String, Vec<Vec<Option<String>>>>,
}

fn checksum(
    format: u32,
    schema_version: i64,
    tables: &BTreeMap<String, Vec<Vec<Option<String>>>>,
) -> String {
    let input = ChecksumInput {
        format,
        schema_version,
        tables,
    };
    let bytes = serde_json::to_vec(&input).unwrap_or_default();
    hex::encode(Sha256::digest(&bytes))
}

impl Snapshot {
    fn build(
        backend: &str,
        schema_version: i64,
        tables: BTreeMap<String, Vec<Vec<Option<String>>>>,
    ) -> Self {
        let counts = tables
            .iter()
            .map(|(name, rows)| (name.clone(), rows.len()))
            .collect();
        let checksum = checksum(SNAPSHOT_FORMAT, schema_version, &tables);
        Self {
            format: SNAPSHOT_FORMAT,
            backend: backend.to_string(),
            created_at: chrono::Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            schema_version,
            tables,
            counts,
            checksum,
        }
    }

    /// Verify format, checksum, table set and row shape.
    pub fn verify(&self) -> Result<()> {
        if self.format != SNAPSHOT_FORMAT {
            return Err(LithiumError::Invalid(format!(
                "unsupported snapshot format {}",
                self.format
            )));
        }
        let latest = crate::migrations::latest_version();
        if self.schema_version != latest {
            return Err(LithiumError::Invalid(format!(
                "snapshot schema version {} does not match supported version {latest}",
                self.schema_version
            )));
        }
        let expected = checksum(self.format, self.schema_version, &self.tables);
        if expected != self.checksum {
            return Err(LithiumError::Invalid(
                "snapshot checksum mismatch; the file is corrupted or was modified".into(),
            ));
        }
        for spec in TABLES {
            let rows = self.tables.get(spec.name).ok_or_else(|| {
                LithiumError::Invalid(format!("snapshot is missing table '{}'", spec.name))
            })?;
            for row in rows {
                if row.len() != spec.columns.len() {
                    return Err(LithiumError::Invalid(format!(
                        "snapshot table '{}' has a row with {} values, expected {}",
                        spec.name,
                        row.len(),
                        spec.columns.len()
                    )));
                }
                for (value, column) in row.iter().zip(spec.columns) {
                    if let Some(text) = value {
                        decode_value(text, column.ty, spec.name, column.name)?;
                    }
                }
            }
        }
        for name in self.tables.keys() {
            if !TABLES.iter().any(|spec| spec.name == name) {
                return Err(LithiumError::Invalid(format!(
                    "snapshot contains unknown table '{name}'"
                )));
            }
        }
        if self.counts.len() != self.tables.len()
            || self
                .counts
                .iter()
                .any(|(name, count)| self.tables.get(name).map(|rows| rows.len()) != Some(*count))
        {
            return Err(LithiumError::Invalid(
                "snapshot row counts do not match its data".into(),
            ));
        }
        Ok(())
    }

    /// Short human-readable summary for CLI output.
    pub fn summary(&self) -> String {
        let mut out = format!(
            "snapshot from {} at {} (schema version {})",
            self.backend, self.created_at, self.schema_version
        );
        for spec in TABLES {
            let count = self.counts.get(spec.name).copied().unwrap_or(0);
            out.push_str(&format!("\n  {:<20} {} row(s)", spec.name, count));
        }
        out
    }
}

#[derive(Debug, Clone)]
enum SqlValue {
    Null,
    Text(String),
    Int(i64),
    Bool(bool),
}

impl SqlValue {
    fn into_text(self) -> Option<String> {
        match self {
            SqlValue::Null => None,
            SqlValue::Text(s) => Some(s),
            SqlValue::Int(i) => Some(i.to_string()),
            SqlValue::Bool(b) => Some(b.to_string()),
        }
    }
}

fn decode_value(text: &str, ty: ColType, table: &str, column: &str) -> Result<SqlValue> {
    match ty {
        ColType::Text => Ok(SqlValue::Text(text.to_string())),
        ColType::Int | ColType::BigInt => text.parse::<i64>().map(SqlValue::Int).map_err(|_| {
            LithiumError::Invalid(format!(
                "snapshot value '{text}' in {table}.{column} is not an integer"
            ))
        }),
        ColType::Bool => match text {
            "true" => Ok(SqlValue::Bool(true)),
            "false" => Ok(SqlValue::Bool(false)),
            other => Err(LithiumError::Invalid(format!(
                "snapshot value '{other}' in {table}.{column} is not a boolean"
            ))),
        },
    }
}

fn decode_row(spec: &TableSpec, row: &[Option<String>]) -> Result<Vec<SqlValue>> {
    row.iter()
        .zip(spec.columns)
        .map(|(value, column)| match value {
            None => Ok(SqlValue::Null),
            Some(text) => decode_value(text, column.ty, spec.name, column.name),
        })
        .collect()
}

/// Write a snapshot to a file atomically with owner-only permissions.
pub fn write_snapshot_file(snapshot: &Snapshot, destination: &Path) -> Result<()> {
    if destination.exists() {
        return Err(LithiumError::Conflict(format!(
            "backup destination already exists: {}",
            destination.display()
        )));
    }
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let body = serde_json::to_vec_pretty(snapshot)?;
    let temp = destination.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&temp, body)?;
    crate::sqlite::restrict_file(&temp);
    std::fs::rename(&temp, destination)?;
    Ok(())
}

/// Read and verify a snapshot file.
pub fn read_snapshot_file(path: &Path) -> Result<Snapshot> {
    let text = std::fs::read_to_string(path).map_err(|source| LithiumError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let snapshot: Snapshot = serde_json::from_str(&text).map_err(|e| {
        LithiumError::Invalid(format!(
            "{} is not a valid Lithium snapshot: {e}",
            path.display()
        ))
    })?;
    snapshot.verify()?;
    Ok(snapshot)
}

fn select_columns(spec: &TableSpec) -> String {
    spec.columns
        .iter()
        .map(|c| c.name)
        .collect::<Vec<_>>()
        .join(", ")
}

impl SqliteDb {
    pub(crate) fn export_snapshot_inner(&self) -> Result<Snapshot> {
        self.with_write(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Deferred)?;
            let mut tables = BTreeMap::new();
            for spec in TABLES {
                let sql = format!(
                    "SELECT {} FROM {} ORDER BY {}",
                    select_columns(spec),
                    spec.name,
                    spec.order_by
                );
                let mut stmt = tx.prepare(&sql)?;
                let mut rows_out: Vec<Vec<Option<String>>> = Vec::new();
                let mut rows = stmt.query([])?;
                while let Some(row) = rows.next()? {
                    let mut values = Vec::with_capacity(spec.columns.len());
                    for (index, column) in spec.columns.iter().enumerate() {
                        let value = match row.get_ref(index)? {
                            rusqlite::types::ValueRef::Null => SqlValue::Null,
                            rusqlite::types::ValueRef::Integer(i) => match column.ty {
                                ColType::Bool => SqlValue::Bool(i != 0),
                                ColType::Int | ColType::BigInt | ColType::Text => SqlValue::Int(i),
                            },
                            rusqlite::types::ValueRef::Text(bytes) => {
                                SqlValue::Text(String::from_utf8_lossy(bytes).into_owned())
                            }
                            rusqlite::types::ValueRef::Real(f) => SqlValue::Text(f.to_string()),
                            rusqlite::types::ValueRef::Blob(_) => {
                                return Err(LithiumError::Database(format!(
                                    "unexpected binary value in {}.{}",
                                    spec.name, column.name
                                )))
                            }
                        };
                        values.push(value.into_text());
                    }
                    rows_out.push(values);
                }
                tables.insert(spec.name.to_string(), rows_out);
            }
            tx.commit()?;
            let version = tx_schema_version_sqlite(conn)?;
            Ok(Snapshot::build("sqlite", version, tables))
        })
    }

    pub(crate) fn import_snapshot_inner(&self, snapshot: &Snapshot, replace: bool) -> Result<()> {
        snapshot.verify()?;
        let decoded: Vec<(&TableSpec, Vec<Vec<SqlValue>>)> = TABLES
            .iter()
            .map(|spec| {
                let rows = snapshot.tables.get(spec.name).cloned().unwrap_or_default();
                let parsed = rows
                    .iter()
                    .map(|row| decode_row(spec, row))
                    .collect::<Result<Vec<_>>>()?;
                Ok((spec, parsed))
            })
            .collect::<Result<Vec<_>>>()?;
        self.with_write(|conn| {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if replace {
                for spec in TABLES.iter().rev() {
                    tx.execute(&format!("DELETE FROM {}", spec.name), [])?;
                }
            } else {
                for spec in TABLES {
                    let existing: i64 =
                        tx.query_row(&format!("SELECT COUNT(*) FROM {}", spec.name), [], |r| {
                            r.get(0)
                        })?;
                    if existing > 0 && decoded.iter().any(|(s, _)| s.name == spec.name) {
                        return Err(LithiumError::Conflict(format!(
                            "target database already contains data in table '{}'; \
                             restore with replace or migrate into an empty database",
                            spec.name
                        )));
                    }
                }
            }
            for (spec, rows) in &decoded {
                let placeholders = (1..=spec.columns.len())
                    .map(|i| format!("?{i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let column_names = spec
                    .columns
                    .iter()
                    .map(|c| c.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql = format!(
                    "INSERT INTO {} ({column_names}) VALUES ({placeholders})",
                    spec.name
                );
                let mut stmt = tx.prepare(&sql)?;
                for row in rows {
                    let params: Vec<rusqlite::types::Value> = row
                        .iter()
                        .map(|value| match value {
                            SqlValue::Null => rusqlite::types::Value::Null,
                            SqlValue::Text(s) => rusqlite::types::Value::Text(s.clone()),
                            SqlValue::Int(i) => rusqlite::types::Value::Integer(*i),
                            SqlValue::Bool(b) => rusqlite::types::Value::Integer(i64::from(*b)),
                        })
                        .collect();
                    stmt.execute(rusqlite::params_from_iter(params))?;
                }
            }
            // Verify foreign keys and row counts before committing.
            let mut fk = tx.prepare("PRAGMA foreign_key_check")?;
            let violations = fk.query_map([], |_| Ok(()))?.count();
            if violations > 0 {
                return Err(LithiumError::Invalid(format!(
                    "snapshot has {violations} referential integrity violation(s)"
                )));
            }
            drop(fk);
            for (spec, rows) in &decoded {
                let count: i64 =
                    tx.query_row(&format!("SELECT COUNT(*) FROM {}", spec.name), [], |r| {
                        r.get(0)
                    })?;
                if count as usize != rows.len() {
                    return Err(LithiumError::Database(format!(
                        "row count mismatch in '{}': expected {}, found {count}",
                        spec.name,
                        rows.len()
                    )));
                }
            }
            tx.commit()?;
            Ok(())
        })
    }
}

fn tx_schema_version_sqlite(conn: &rusqlite::Connection) -> Result<i64> {
    let version: Option<i64> =
        conn.query_row("SELECT MAX(version) FROM schema_migrations", [], |row| {
            row.get(0)
        })?;
    Ok(version.unwrap_or(0))
}

/// PostgreSQL parameter value that borrows as a `ToSql` reference.
enum PgValue {
    Null,
    Text(String),
    Int(i32),
    Big(i64),
    Bool(bool),
}

impl PgValue {
    fn as_param(&self) -> &(dyn postgres::types::ToSql + Sync) {
        static NULL: Option<String> = None;
        match self {
            PgValue::Null => &NULL,
            PgValue::Text(s) => s,
            PgValue::Int(i) => i,
            PgValue::Big(i) => i,
            PgValue::Bool(b) => b,
        }
    }
}

fn to_pg_value(value: SqlValue, ty: ColType) -> PgValue {
    match (value, ty) {
        (SqlValue::Null, _) => PgValue::Null,
        (SqlValue::Text(s), _) => PgValue::Text(s),
        (SqlValue::Int(i), ColType::Int) => PgValue::Int(i32::try_from(i).unwrap_or(i32::MAX)),
        (SqlValue::Int(i), _) => PgValue::Big(i),
        (SqlValue::Bool(b), _) => PgValue::Bool(b),
    }
}

impl PostgresDb {
    pub(crate) fn export_snapshot_inner(&self) -> Result<Snapshot> {
        self.with_transaction(|tx| {
            let mut tables = BTreeMap::new();
            for spec in TABLES {
                let sql = format!(
                    "SELECT {} FROM {} ORDER BY {}",
                    select_columns(spec),
                    spec.name,
                    spec.order_by
                );
                let rows = tx.query(&sql, &[]).map_err(crate::postgres::pg_err)?;
                let mut rows_out: Vec<Vec<Option<String>>> = Vec::with_capacity(rows.len());
                for row in &rows {
                    let mut values = Vec::with_capacity(spec.columns.len());
                    for (index, column) in spec.columns.iter().enumerate() {
                        let value = match column.ty {
                            ColType::Text => match row.get::<_, Option<String>>(index) {
                                Some(text) => SqlValue::Text(text),
                                None => SqlValue::Null,
                            },
                            ColType::Int => match row.get::<_, Option<i32>>(index) {
                                Some(i) => SqlValue::Int(i64::from(i)),
                                None => SqlValue::Null,
                            },
                            ColType::BigInt => match row.get::<_, Option<i64>>(index) {
                                Some(i) => SqlValue::Int(i),
                                None => SqlValue::Null,
                            },
                            ColType::Bool => match row.get::<_, Option<bool>>(index) {
                                Some(b) => SqlValue::Bool(b),
                                None => SqlValue::Null,
                            },
                        };
                        values.push(value.into_text());
                    }
                    rows_out.push(values);
                }
                tables.insert(spec.name.to_string(), rows_out);
            }
            let version: i64 = tx
                .query_one(
                    "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                    &[],
                )
                .map_err(crate::postgres::pg_err)?
                .get(0);
            Ok(Snapshot::build("postgres", version, tables))
        })
    }

    pub(crate) fn import_snapshot_inner(&self, snapshot: &Snapshot, replace: bool) -> Result<()> {
        snapshot.verify()?;
        let decoded: Vec<(&TableSpec, Vec<Vec<SqlValue>>)> = TABLES
            .iter()
            .map(|spec| {
                let rows = snapshot.tables.get(spec.name).cloned().unwrap_or_default();
                let parsed = rows
                    .iter()
                    .map(|row| decode_row(spec, row))
                    .collect::<Result<Vec<_>>>()?;
                Ok((spec, parsed))
            })
            .collect::<Result<Vec<_>>>()?;
        self.with_conn(|client| {
            let mut tx = client.transaction().map_err(crate::postgres::pg_err)?;
            if replace {
                for spec in TABLES.iter().rev() {
                    tx.execute(&format!("DELETE FROM {}", spec.name), &[])
                        .map_err(crate::postgres::pg_err)?;
                }
            } else {
                for spec in TABLES {
                    let row = tx
                        .query_one(&format!("SELECT COUNT(*) FROM {}", spec.name), &[])
                        .map_err(crate::postgres::pg_err)?;
                    let existing: i64 = row.get(0);
                    if existing > 0 {
                        return Err(LithiumError::Conflict(format!(
                            "target database already contains data in table '{}'; \
                             restore with replace or migrate into an empty database",
                            spec.name
                        )));
                    }
                }
            }
            for (spec, rows) in &decoded {
                let placeholders = (1..=spec.columns.len())
                    .map(|i| format!("${i}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let column_names = spec
                    .columns
                    .iter()
                    .map(|c| c.name)
                    .collect::<Vec<_>>()
                    .join(", ");
                let sql = format!(
                    "INSERT INTO {} ({column_names}) VALUES ({placeholders})",
                    spec.name
                );
                let statement = tx.prepare(&sql).map_err(crate::postgres::pg_err)?;
                for row in rows {
                    let values: Vec<PgValue> = row
                        .iter()
                        .zip(spec.columns)
                        .map(|(v, column)| to_pg_value(v.clone(), column.ty))
                        .collect();
                    let params: Vec<&(dyn postgres::types::ToSql + Sync)> =
                        values.iter().map(PgValue::as_param).collect();
                    tx.execute(&statement, &params)
                        .map_err(crate::postgres::pg_err)?;
                }
            }
            // Keep the audit sequence ahead of restored explicit ids.
            tx.execute(
                "SELECT setval(pg_get_serial_sequence('audit_log', 'id'), \
                 COALESCE((SELECT MAX(id) FROM audit_log), 1), \
                 (SELECT MAX(id) IS NOT NULL FROM audit_log))",
                &[],
            )
            .map_err(crate::postgres::pg_err)?;
            for (spec, rows) in &decoded {
                let row = tx
                    .query_one(&format!("SELECT COUNT(*) FROM {}", spec.name), &[])
                    .map_err(crate::postgres::pg_err)?;
                let count: i64 = row.get(0);
                if count as usize != rows.len() {
                    return Err(LithiumError::Database(format!(
                        "row count mismatch in '{}': expected {}, found {count}",
                        spec.name,
                        rows.len()
                    )));
                }
            }
            tx.commit().map_err(crate::postgres::pg_err)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_roundtrip_and_checksum_detection() {
        let db = SqliteDb::open_in_memory().unwrap();
        let app = db
            .create_application(
                "demo",
                &lithium_core::model::ApplicationInput {
                    name: "Demo".into(),
                    ..Default::default()
                },
            )
            .unwrap();
        db.upsert_env_var(
            &app.id,
            "SECRET",
            "value",
            true,
            lithium_core::model::EnvScope::Both,
        )
        .unwrap();
        let snapshot = db.export_snapshot_inner().unwrap();
        snapshot.verify().unwrap();
        assert_eq!(snapshot.counts["applications"], 1);
        assert_eq!(snapshot.counts["env_vars"], 1);

        let mut tampered = snapshot.clone();
        tampered
            .tables
            .get_mut("applications")
            .unwrap()
            .push(vec![Some("evil".into()); 14]);
        assert!(tampered.verify().is_err());

        let target = SqliteDb::open_in_memory().unwrap();
        target.import_snapshot_inner(&snapshot, false).unwrap();
        let restored = target.get_application("demo").unwrap();
        assert_eq!(restored.name, "Demo");
        assert_eq!(target.list_env_vars("demo").unwrap()[0].value, "value");
        // A second import into a populated database needs replace = true.
        assert!(target.import_snapshot_inner(&snapshot, false).is_err());
        target.import_snapshot_inner(&snapshot, true).unwrap();
        assert_eq!(target.count_applications().unwrap(), 1);
    }
}

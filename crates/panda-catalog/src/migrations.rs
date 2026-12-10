//! Migrações versionadas do esquema do catálogo.
//!
//! - Cada migração é um arquivo SQL imutável embutido no binário.
//! - `schema_migrations` registra versão, nome, checksum BLAKE3 do SQL,
//!   data (UTC) e versão do aplicativo que aplicou.
//! - Ao abrir, o histórico gravado precisa ser um prefixo exato (1..=n) da
//!   lista conhecida, com nomes e checksums idênticos. Qualquer divergência
//!   é erro e nada é alterado.
//! - Catálogo de versão mais nova que o aplicativo é recusado (sem downgrade).
//! - Cada migração roda em transação `IMMEDIATE` própria; em falha, rollback
//!   completo daquela migração (DDL do SQLite é transacional).

use crate::{CatalogError, now_utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

impl Migration {
    /// BLAKE3 do SQL com quebras de linha normalizadas para LF, para que o
    /// checksum não dependa da configuração de fim de linha do checkout.
    pub fn checksum(&self) -> String {
        let normalized = self.sql.replace("\r\n", "\n");
        blake3::hash(normalized.as_bytes()).to_hex().to_string()
    }
}

/// Lista oficial, em ordem. Só cresce; itens publicados nunca mudam.
pub const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "init",
        sql: include_str!("../migrations/0001_init.sql"),
    },
    Migration {
        version: 2,
        name: "repositories_snapshots",
        sql: include_str!("../migrations/0002_repositories_snapshots.sql"),
    },
    Migration {
        version: 3,
        name: "snapshot_source",
        sql: include_str!("../migrations/0003_snapshot_source.sql"),
    },
    Migration {
        version: 4,
        name: "monitor",
        sql: include_str!("../migrations/0004_monitor.sql"),
    },
    Migration {
        version: 5,
        name: "history",
        sql: include_str!("../migrations/0005_history.sql"),
    },
    Migration {
        version: 6,
        name: "chunks",
        sql: include_str!("../migrations/0006_chunks.sql"),
    },
    Migration {
        version: 7,
        name: "destinations",
        sql: include_str!("../migrations/0007_destinations.sql"),
    },
    Migration {
        version: 8,
        name: "destination_sftp",
        sql: include_str!("../migrations/0008_destination_sftp.sql"),
    },
    Migration {
        version: 9,
        name: "destination_s3",
        sql: include_str!("../migrations/0009_destination_s3.sql"),
    },
    Migration {
        version: 10,
        name: "retention",
        sql: include_str!("../migrations/0010_retention.sql"),
    },
    Migration {
        version: 11,
        name: "security",
        sql: include_str!("../migrations/0011_security.sql"),
    },
    Migration {
        version: 12,
        name: "destination_lock",
        sql: include_str!("../migrations/0012_destination_lock.sql"),
    },
    Migration {
        version: 13,
        name: "schedules",
        sql: include_str!("../migrations/0013_schedules.sql"),
    },
    Migration {
        version: 14,
        name: "monitor_journal",
        sql: include_str!("../migrations/0014_monitor_journal.sql"),
    },
];

/// Versão de esquema que esta build do aplicativo produz.
pub fn latest_version(list: &[Migration]) -> u32 {
    list.last().map_or(0, |m| m.version)
}

const BOOTSTRAP_SQL: &str = "CREATE TABLE IF NOT EXISTS schema_migrations (
    version     INTEGER PRIMARY KEY CHECK (version > 0),
    name        TEXT NOT NULL,
    checksum    TEXT NOT NULL CHECK (length(checksum) = 64),
    applied_at  TEXT NOT NULL,
    app_version TEXT NOT NULL
) STRICT;";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedMigration {
    pub version: u32,
    pub name: String,
    pub checksum: String,
}

/// Valida que a própria lista embutida é consistente (versões 1..n
/// contíguas, nomes não vazios). Erro aqui é bug de build.
pub(crate) fn validate_list(list: &[Migration]) -> Result<(), CatalogError> {
    for (i, m) in list.iter().enumerate() {
        let expected = u32::try_from(i + 1).unwrap_or(u32::MAX);
        if m.version != expected || m.name.is_empty() || m.sql.trim().is_empty() {
            return Err(CatalogError::InvalidMigrationList);
        }
    }
    Ok(())
}

/// Histórico gravado. Vazio se a tabela ainda não existe.
pub fn applied(conn: &Connection) -> Result<Vec<AppliedMigration>, CatalogError> {
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations'",
            [],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Ok(Vec::new());
    }
    let mut stmt =
        conn.prepare("SELECT version, name, checksum FROM schema_migrations ORDER BY version")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(AppliedMigration {
                version: r.get(0)?,
                name: r.get(1)?,
                checksum: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Compara o histórico com a lista conhecida e devolve as pendentes.
pub fn plan<'a>(
    applied: &[AppliedMigration],
    list: &'a [Migration],
) -> Result<Vec<&'a Migration>, CatalogError> {
    let latest = latest_version(list);
    if let Some(max) = applied.iter().map(|a| a.version).max()
        && max > latest
    {
        return Err(CatalogError::NewerThanApp {
            catalog_version: max,
            app_version: latest,
        });
    }
    for (i, a) in applied.iter().enumerate() {
        let expected = u32::try_from(i + 1).unwrap_or(u32::MAX);
        if a.version != expected {
            return Err(CatalogError::MigrationHistoryGap { version: expected });
        }
        let known = list
            .iter()
            .find(|m| m.version == a.version)
            .ok_or(CatalogError::MigrationHistoryGap { version: a.version })?;
        if known.name != a.name || known.checksum() != a.checksum {
            return Err(CatalogError::MigrationChecksumMismatch { version: a.version });
        }
    }
    let done = u32::try_from(applied.len()).unwrap_or(u32::MAX);
    Ok(list.iter().filter(|m| m.version > done).collect())
}

/// Aplica as migrações pendentes, uma transação por migração. Reavalia o
/// plano dentro de cada transação (outro processo pode ter migrado antes).
/// Devolve as versões efetivamente aplicadas por esta chamada.
pub fn apply_pending(
    conn: &mut Connection,
    list: &[Migration],
    app_version: &str,
) -> Result<Vec<u32>, CatalogError> {
    validate_list(list)?;
    let mut done = Vec::new();
    loop {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(BOOTSTRAP_SQL)?;
        let pending = plan(&applied(&tx)?, list)?;
        let Some(m) = pending.first().copied() else {
            tx.commit()?;
            return Ok(done);
        };
        tx.execute_batch(m.sql)
            .map_err(|e| CatalogError::MigrationFailed {
                version: m.version,
                name: m.name,
                reason: crate::sanitize_sqlite_error(&e),
            })?;
        tx.execute(
            "INSERT INTO schema_migrations (version, name, checksum, applied_at, app_version)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![m.version, m.name, m.checksum(), now_utc(), app_version],
        )?;
        tx.pragma_update(None, "user_version", m.version)?;
        tx.commit()?;
        tracing::info!(version = m.version, name = m.name, "migração aplicada");
        done.push(m.version);
    }
}

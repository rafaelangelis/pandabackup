//! Repositórios e snapshots no catálogo (migrações 0002 e 0003).
//!
//! O catálogo é índice: estas linhas espelham o que o repositório diz e são
//! corrigidas a partir dele na sincronização (ADR-002).

use crate::{Catalog, CatalogError, now_utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum SnapshotStatus {
    Pending,
    Committed,
    Failed,
    Degraded,
}

impl SnapshotStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Committed => "committed",
            Self::Failed => "failed",
            Self::Degraded => "degraded",
        }
    }

    pub(crate) fn parse(s: &str) -> Result<Self, CatalogError> {
        Ok(match s {
            "pending" => Self::Pending,
            "committed" => Self::Committed,
            "failed" => Self::Failed,
            "degraded" => Self::Degraded,
            other => {
                return Err(CatalogError::Sqlite(format!(
                    "estado de snapshot desconhecido: {other}"
                )));
            }
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryRecord {
    pub id: String,
    pub location: String,
    pub format_version: u32,
    pub created_at: String,
    pub registered_at: String,
    pub last_opened_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotRecord {
    pub id: String,
    pub repository_id: String,
    pub status: SnapshotStatus,
    pub started_at: Option<String>,
    pub committed_at: Option<String>,
    pub manifest_id: Option<String>,
    pub entry_count: Option<u64>,
    pub logical_bytes: Option<u64>,
    pub status_detail: Option<String>,
    /// Pasta de origem (só no catálogo; o repositório guarda o nome dela).
    pub source_path: Option<String>,
    /// Itens da origem que não foram copiados (lista no manifest).
    pub skipped_count: Option<u64>,
}

fn to_i64(v: Option<u64>) -> Result<Option<i64>, CatalogError> {
    v.map(|x| i64::try_from(x).map_err(|_| CatalogError::Sqlite("valor grande demais".into())))
        .transpose()
}

fn snapshot_from_row(r: &Row<'_>) -> rusqlite::Result<(SnapshotRecord, String)> {
    let entry_count: Option<i64> = r.get(6)?;
    let logical_bytes: Option<i64> = r.get(7)?;
    let skipped_count: Option<i64> = r.get(10)?;
    Ok((
        SnapshotRecord {
            id: r.get(0)?,
            repository_id: r.get(1)?,
            status: SnapshotStatus::Pending, // substituído abaixo
            started_at: r.get(3)?,
            committed_at: r.get(4)?,
            manifest_id: r.get(5)?,
            entry_count: entry_count.and_then(|v| u64::try_from(v).ok()),
            logical_bytes: logical_bytes.and_then(|v| u64::try_from(v).ok()),
            status_detail: r.get(8)?,
            source_path: r.get(9)?,
            skipped_count: skipped_count.and_then(|v| u64::try_from(v).ok()),
        },
        r.get(2)?,
    ))
}

const SNAPSHOT_COLUMNS: &str = "id, repository_id, status, started_at, committed_at, manifest_id, entry_count, logical_bytes, status_detail, source_path, skipped_count";

impl Catalog {
    /// Registra o repositório ou atualiza local e último acesso. Devolve
    /// `true` se é novo no catálogo.
    pub fn upsert_repository(
        &self,
        id: &str,
        location: &str,
        format_version: u32,
        created_at: &str,
    ) -> Result<bool, CatalogError> {
        let now = now_utc();
        let existed: Option<i64> = self
            .conn
            .query_row("SELECT 1 FROM repositories WHERE id = ?1", [id], |r| {
                r.get(0)
            })
            .optional()?;
        self.conn.execute(
            "INSERT INTO repositories (id, location, format_version, created_at, registered_at, last_opened_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5)
             ON CONFLICT (id) DO UPDATE SET location = excluded.location,
                                            last_opened_at = excluded.last_opened_at",
            params![id, location, format_version, created_at, now],
        )?;
        Ok(existed.is_none())
    }

    pub fn repositories(&self) -> Result<Vec<RepositoryRecord>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, location, format_version, created_at, registered_at, last_opened_at
             FROM repositories ORDER BY registered_at",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(RepositoryRecord {
                    id: r.get(0)?,
                    location: r.get(1)?,
                    format_version: r.get(2)?,
                    created_at: r.get(3)?,
                    registered_at: r.get(4)?,
                    last_opened_at: r.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Registra um snapshot que vai começar (`pending`).
    pub fn insert_pending_snapshot(
        &self,
        id: &str,
        repository_id: &str,
        started_at: &str,
        source_path: Option<&str>,
    ) -> Result<(), CatalogError> {
        self.conn.execute(
            "INSERT INTO snapshots (id, repository_id, status, started_at, updated_at, source_path)
             VALUES (?1, ?2, 'pending', ?3, ?4, ?5)",
            params![id, repository_id, started_at, now_utc(), source_path],
        )?;
        Ok(())
    }

    pub fn snapshot(&self, id: &str) -> Result<Option<SnapshotRecord>, CatalogError> {
        let row = self
            .conn
            .query_row(
                &format!("SELECT {SNAPSHOT_COLUMNS} FROM snapshots WHERE id = ?1"),
                [id],
                snapshot_from_row,
            )
            .optional()?;
        row.map(|(mut rec, status)| {
            rec.status = SnapshotStatus::parse(&status)?;
            Ok(rec)
        })
        .transpose()
    }

    /// Snapshots de um repositório, do mais recente ao mais antigo.
    pub fn snapshots(&self, repository_id: &str) -> Result<Vec<SnapshotRecord>, CatalogError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM snapshots WHERE repository_id = ?1
             ORDER BY started_at IS NULL, started_at DESC, id"
        ))?;
        let rows = stmt
            .query_map([repository_id], snapshot_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(mut rec, status)| {
                rec.status = SnapshotStatus::parse(&status)?;
                Ok(rec)
            })
            .collect()
    }

    /// Grava (insere ou substitui) vários snapshots numa única transação.
    /// O gatilho do esquema impede que um concluído volte a pendente/falhou.
    /// `source_path` nulo não apaga o já registrado (o repositório não o
    /// conhece, então a sincronização não pode perdê-lo).
    pub fn put_snapshots(&self, records: &[SnapshotRecord]) -> Result<(), CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        let now = now_utc();
        for r in records {
            tx.execute(
                "INSERT INTO snapshots (id, repository_id, status, started_at, committed_at,
                                        manifest_id, entry_count, logical_bytes, status_detail, updated_at,
                                        source_path, skipped_count)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT (id) DO UPDATE SET
                    repository_id = excluded.repository_id,
                    status = excluded.status,
                    started_at = COALESCE(excluded.started_at, snapshots.started_at),
                    committed_at = excluded.committed_at,
                    manifest_id = excluded.manifest_id,
                    entry_count = excluded.entry_count,
                    logical_bytes = excluded.logical_bytes,
                    status_detail = excluded.status_detail,
                    updated_at = excluded.updated_at,
                    source_path = COALESCE(excluded.source_path, snapshots.source_path),
                    skipped_count = excluded.skipped_count",
                params![
                    r.id,
                    r.repository_id,
                    r.status.as_str(),
                    r.started_at,
                    r.committed_at,
                    r.manifest_id,
                    to_i64(r.entry_count)?,
                    to_i64(r.logical_bytes)?,
                    r.status_detail
                        .as_ref()
                        .map(|d| d.chars().take(1024).collect::<String>()),
                    now,
                    r.source_path,
                    to_i64(r.skipped_count)?,
                ],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

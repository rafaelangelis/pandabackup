//! Pedaços conhecidos por repositório e medidas de gravação (migração 0006).
//!
//! O índice de pedaços é só índice: refeito a partir dos manifests e nunca
//! usado para concluir que um objeto existe no repositório (quem grava
//! sempre confere o próprio repositório). As medidas são as do momento do
//! backup e não são recalculadas.

use crate::{Catalog, CatalogError, now_utc};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

/// Medidas reais da gravação de um snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotMetrics {
    pub bytes_read: u64,
    pub new_objects: u64,
    pub new_object_bytes: u64,
    pub reused_objects: u64,
    pub reused_object_bytes: u64,
    pub carried_entries: u64,
    pub duration_ms: u64,
}

/// Snapshot ainda sem índice de pedaços.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChunkPending {
    pub id: String,
    pub committed_at: Option<String>,
}

/// Uma linha do índice de pedaços.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkRow {
    pub object_id: String,
    pub len: u32,
    pub first_snapshot_id: String,
}

/// Totais do índice de pedaços de um repositório.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkSummary {
    pub chunks: u64,
    pub chunk_bytes: u64,
    pub indexed_snapshots: u64,
    pub unreadable_snapshots: u64,
    pub pending_snapshots: u64,
}

fn i64_of(v: u64) -> Result<i64, CatalogError> {
    i64::try_from(v).map_err(|_| CatalogError::Sqlite("valor grande demais".into()))
}

fn u64_of(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

impl Catalog {
    pub fn record_snapshot_metrics(
        &self,
        snapshot_id: &str,
        m: &SnapshotMetrics,
    ) -> Result<(), CatalogError> {
        self.conn.execute(
            "INSERT INTO snapshot_metrics (snapshot_id, bytes_read, new_objects, new_object_bytes,
                 reused_objects, reused_object_bytes, carried_entries, duration_ms, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                snapshot_id,
                i64_of(m.bytes_read)?,
                i64_of(m.new_objects)?,
                i64_of(m.new_object_bytes)?,
                i64_of(m.reused_objects)?,
                i64_of(m.reused_object_bytes)?,
                i64_of(m.carried_entries)?,
                i64_of(m.duration_ms)?,
                now_utc(),
            ],
        )?;
        Ok(())
    }

    pub fn snapshot_metrics(
        &self,
        snapshot_id: &str,
    ) -> Result<Option<SnapshotMetrics>, CatalogError> {
        let row = self
            .conn
            .query_row(
                "SELECT bytes_read, new_objects, new_object_bytes, reused_objects,
                        reused_object_bytes, carried_entries, duration_ms
                 FROM snapshot_metrics WHERE snapshot_id = ?1",
                [snapshot_id],
                |r| {
                    Ok(SnapshotMetrics {
                        bytes_read: u64_of(r.get(0)?),
                        new_objects: u64_of(r.get(1)?),
                        new_object_bytes: u64_of(r.get(2)?),
                        reused_objects: u64_of(r.get(3)?),
                        reused_object_bytes: u64_of(r.get(4)?),
                        carried_entries: u64_of(r.get(5)?),
                        duration_ms: u64_of(r.get(6)?),
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    /// Snapshots com registro de commit (concluídos ou degradados), em ordem
    /// de commit, com o estado do índice de pedaços.
    pub fn chunk_index_snapshots(
        &self,
        repository_id: &str,
    ) -> Result<Vec<(ChunkPending, Option<String>)>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, committed_at, chunks_state FROM snapshots
             WHERE repository_id = ?1 AND status IN ('committed', 'degraded')
               AND committed_at IS NOT NULL
             ORDER BY committed_at, id",
        )?;
        let rows = stmt
            .query_map([repository_id], |r| {
                Ok((
                    ChunkPending {
                        id: r.get(0)?,
                        committed_at: r.get(1)?,
                    },
                    r.get::<_, Option<String>>(2)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Grava os pedaços citados por um snapshot (os já conhecidos ficam como
    /// estão) e o marca como indexado, numa transação.
    pub fn record_snapshot_chunks(
        &self,
        repository_id: &str,
        snapshot_id: &str,
        chunks: &[(String, u32)],
    ) -> Result<(), CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut ins = tx.prepare(
                "INSERT INTO chunk_index (repository_id, object_id, len, first_snapshot_id)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (repository_id, object_id) DO NOTHING",
            )?;
            for (id, len) in chunks {
                ins.execute(params![repository_id, id, len, snapshot_id])?;
            }
        }
        tx.execute(
            "UPDATE snapshots SET chunks_state = 'indexed' WHERE id = ?1",
            [snapshot_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn mark_chunks_unreadable(&self, snapshot_id: &str) -> Result<(), CatalogError> {
        self.conn.execute(
            "UPDATE snapshots SET chunks_state = 'unreadable' WHERE id = ?1",
            [snapshot_id],
        )?;
        Ok(())
    }

    /// Apaga o índice de pedaços do repositório (para ser refeito dos
    /// manifests). Não toca no repositório nem nas medidas.
    pub fn clear_chunk_index(&self, repository_id: &str) -> Result<(), CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "DELETE FROM chunk_index WHERE repository_id = ?1",
            [repository_id],
        )?;
        tx.execute(
            "UPDATE snapshots SET chunks_state = NULL WHERE repository_id = ?1",
            [repository_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Linhas do índice de pedaços, ordenadas pelo identificador.
    pub fn chunk_rows(&self, repository_id: &str) -> Result<Vec<ChunkRow>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT object_id, len, first_snapshot_id FROM chunk_index
             WHERE repository_id = ?1 ORDER BY object_id",
        )?;
        let rows = stmt
            .query_map([repository_id], |r| {
                Ok(ChunkRow {
                    object_id: r.get(0)?,
                    len: r.get(1)?,
                    first_snapshot_id: r.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn chunk_summary(&self, repository_id: &str) -> Result<ChunkSummary, CatalogError> {
        let (chunks, bytes): (i64, i64) = self.conn.query_row(
            "SELECT count(*), coalesce(sum(len), 0) FROM chunk_index WHERE repository_id = ?1",
            [repository_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let mut s = ChunkSummary {
            chunks: u64_of(chunks),
            chunk_bytes: u64_of(bytes),
            ..ChunkSummary::default()
        };
        for (_, state) in self.chunk_index_snapshots(repository_id)? {
            match state.as_deref() {
                Some("indexed") => s.indexed_snapshots += 1,
                Some(_) => s.unreadable_snapshots += 1,
                None => s.pending_snapshots += 1,
            }
        }
        Ok(s)
    }
}

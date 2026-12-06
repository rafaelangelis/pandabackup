//! Retenção no catálogo (migração 0010, Fase 10): as regras de cada
//! repositório e os snapshots marcados para remoção.
//!
//! A marca só diz "pode ser removido a partir de tal data". Quem remove é a
//! coleta de lixo do motor, sob o lock do repositório: primeiro o commit
//! some do repositório, depois [`Catalog::finish_removals`] tira o snapshot
//! do catálogo e registra a remoção.

use crate::{Catalog, CatalogError, now_utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;

/// Regras de retenção de um repositório (`None` = regra não usada).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RetentionPolicy {
    pub keep_last: Option<u32>,
    pub keep_daily: Option<u32>,
    pub keep_weekly: Option<u32>,
    pub keep_monthly: Option<u32>,
    pub keep_yearly: Option<u32>,
    pub keep_within_days: Option<u32>,
    /// Dias entre a marca e a remoção de verdade.
    pub safety_days: u32,
}

/// Período de segurança quando o repositório não tem regras gravadas.
pub const DEFAULT_SAFETY_DAYS: u32 = 7;

impl Default for RetentionPolicy {
    fn default() -> Self {
        Self {
            keep_last: None,
            keep_daily: None,
            keep_weekly: None,
            keep_monthly: None,
            keep_yearly: None,
            keep_within_days: None,
            safety_days: DEFAULT_SAFETY_DAYS,
        }
    }
}

impl RetentionPolicy {
    /// Alguma regra de "manter" está em uso.
    pub fn has_rules(&self) -> bool {
        self.keep_last.is_some()
            || self.keep_daily.is_some()
            || self.keep_weekly.is_some()
            || self.keep_monthly.is_some()
            || self.keep_yearly.is_some()
            || self.keep_within_days.is_some()
    }
}

/// Por que um snapshot foi marcado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum RemovalReason {
    /// Pelas regras do repositório.
    Policy,
    /// Pedido pelo nome.
    Manual,
}

impl RemovalReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Policy => "policy",
            Self::Manual => "manual",
        }
    }

    fn parse(s: &str) -> Result<Self, CatalogError> {
        match s {
            "policy" => Ok(Self::Policy),
            "manual" => Ok(Self::Manual),
            other => Err(CatalogError::Sqlite(format!(
                "motivo de remoção desconhecido: {other}"
            ))),
        }
    }
}

/// Um snapshot marcado (`removed_at` nulo) ou já removido.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotRemoval {
    pub snapshot_id: String,
    pub repository_id: String,
    pub committed_at: Option<String>,
    pub source_label: Option<String>,
    pub reason: RemovalReason,
    pub marked_at: String,
    pub eligible_at: String,
    pub removed_at: Option<String>,
}

/// Nova marca.
#[derive(Debug, Clone)]
pub struct NewRemoval<'a> {
    pub snapshot_id: &'a str,
    pub reason: RemovalReason,
    pub marked_at: &'a str,
    pub eligible_at: &'a str,
}

fn to_u32(v: Option<i64>) -> Option<u32> {
    v.and_then(|n| u32::try_from(n).ok())
}

fn removal_row(r: &Row<'_>) -> rusqlite::Result<(SnapshotRemoval, String)> {
    Ok((
        SnapshotRemoval {
            snapshot_id: r.get(0)?,
            repository_id: r.get(1)?,
            committed_at: r.get(2)?,
            source_label: r.get(3)?,
            reason: RemovalReason::Manual,
            marked_at: r.get(5)?,
            eligible_at: r.get(6)?,
            removed_at: r.get(7)?,
        },
        r.get(4)?,
    ))
}

const REMOVAL_COLUMNS: &str = "snapshot_id, repository_id, committed_at, source_label, reason, \
                               marked_at, eligible_at, removed_at";

impl Catalog {
    /// Regras gravadas do repositório (`None` = nunca configuradas).
    pub fn retention_policy(
        &self,
        repository_id: &str,
    ) -> Result<Option<RetentionPolicy>, CatalogError> {
        self.conn
            .query_row(
                "SELECT keep_last, keep_daily, keep_weekly, keep_monthly, keep_yearly,
                        keep_within_days, safety_days
                 FROM retention_policies WHERE repository_id = ?1",
                [repository_id],
                |r| {
                    Ok(RetentionPolicy {
                        keep_last: to_u32(r.get(0)?),
                        keep_daily: to_u32(r.get(1)?),
                        keep_weekly: to_u32(r.get(2)?),
                        keep_monthly: to_u32(r.get(3)?),
                        keep_yearly: to_u32(r.get(4)?),
                        keep_within_days: to_u32(r.get(5)?),
                        safety_days: to_u32(r.get(6)?).unwrap_or(DEFAULT_SAFETY_DAYS),
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    /// Grava (substitui) as regras do repositório. Os limites são os do
    /// esquema: fora deles, erro e nada muda.
    pub fn set_retention_policy(
        &self,
        repository_id: &str,
        p: &RetentionPolicy,
    ) -> Result<(), CatalogError> {
        self.conn.execute(
            "INSERT INTO retention_policies (repository_id, keep_last, keep_daily, keep_weekly,
                    keep_monthly, keep_yearly, keep_within_days, safety_days, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT (repository_id) DO UPDATE SET
                keep_last = excluded.keep_last, keep_daily = excluded.keep_daily,
                keep_weekly = excluded.keep_weekly, keep_monthly = excluded.keep_monthly,
                keep_yearly = excluded.keep_yearly, keep_within_days = excluded.keep_within_days,
                safety_days = excluded.safety_days, updated_at = excluded.updated_at",
            params![
                repository_id,
                p.keep_last,
                p.keep_daily,
                p.keep_weekly,
                p.keep_monthly,
                p.keep_yearly,
                p.keep_within_days,
                p.safety_days,
                now_utc(),
            ],
        )?;
        Ok(())
    }

    /// Marca snapshots do repositório, numa transação. Um snapshot já
    /// marcado fica com a marca antiga (o prazo não recomeça nem encurta).
    /// Devolve quantos foram marcados agora. Snapshot que não está no
    /// catálogo (ou não é deste repositório) é erro e nada é marcado.
    pub fn mark_for_removal(
        &self,
        repository_id: &str,
        marks: &[NewRemoval<'_>],
    ) -> Result<u32, CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut added = 0;
        for m in marks {
            let snap: Option<(Option<String>, Option<String>)> = tx
                .query_row(
                    "SELECT committed_at, source_label FROM snapshots
                     WHERE id = ?1 AND repository_id = ?2",
                    params![m.snapshot_id, repository_id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((committed_at, label)) = snap else {
                return Err(CatalogError::Sqlite(format!(
                    "snapshot {} não está no catálogo deste repositório",
                    m.snapshot_id
                )));
            };
            added += tx.execute(
                "INSERT INTO snapshot_removals (snapshot_id, repository_id, committed_at,
                        source_label, reason, marked_at, eligible_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (snapshot_id) DO NOTHING",
                params![
                    m.snapshot_id,
                    repository_id,
                    committed_at,
                    label.map(|l| l.chars().take(1024).collect::<String>()),
                    m.reason.as_str(),
                    m.marked_at,
                    m.eligible_at,
                ],
            )?;
        }
        tx.commit()?;
        Ok(u32::try_from(added).unwrap_or(u32::MAX))
    }

    /// Tira a marca de um snapshot ainda não removido. `false` = não havia
    /// marca pendente.
    pub fn unmark_removal(
        &self,
        repository_id: &str,
        snapshot_id: &str,
    ) -> Result<bool, CatalogError> {
        let n = self.conn.execute(
            "DELETE FROM snapshot_removals
             WHERE repository_id = ?1 AND snapshot_id = ?2 AND removed_at IS NULL",
            [repository_id, snapshot_id],
        )?;
        Ok(n == 1)
    }

    /// Marcas e remoções do repositório (pendentes primeiro, depois as
    /// removidas, cada grupo por data de marca).
    pub fn removals(&self, repository_id: &str) -> Result<Vec<SnapshotRemoval>, CatalogError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {REMOVAL_COLUMNS} FROM snapshot_removals WHERE repository_id = ?1
             ORDER BY removed_at IS NOT NULL, marked_at, snapshot_id"
        ))?;
        let rows = stmt
            .query_map([repository_id], removal_row)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(mut r, reason)| {
                r.reason = RemovalReason::parse(&reason)?;
                Ok(r)
            })
            .collect()
    }

    /// Marcas ainda não removidas.
    pub fn pending_removals(
        &self,
        repository_id: &str,
    ) -> Result<Vec<SnapshotRemoval>, CatalogError> {
        Ok(self
            .removals(repository_id)?
            .into_iter()
            .filter(|r| r.removed_at.is_none())
            .collect())
    }

    /// O commit destes snapshots já saiu do repositório: registra a
    /// remoção e tira do catálogo o snapshot e tudo o que dependia dele,
    /// numa transação. O índice de versões e o de pedaços do repositório
    /// são apagados para serem refeitos dos manifests que ficaram (a linha
    /// do tempo guarda só diferenças entre vizinhos). Só snapshots com
    /// marca são aceitos.
    pub fn finish_removals(
        &self,
        repository_id: &str,
        snapshot_ids: &[String],
        removed_at: &str,
    ) -> Result<(), CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        for id in snapshot_ids {
            let n = tx.execute(
                "UPDATE snapshot_removals SET removed_at = COALESCE(removed_at, ?3)
                 WHERE snapshot_id = ?1 AND repository_id = ?2",
                params![id, repository_id, removed_at],
            )?;
            if n != 1 {
                return Err(CatalogError::Sqlite(format!(
                    "snapshot {id} removido sem marca no catálogo"
                )));
            }
        }
        // Índices derivados: refeitos depois pelo motor.
        tx.execute(
            "DELETE FROM file_changes WHERE snapshot_id IN
                (SELECT id FROM snapshots WHERE repository_id = ?1)",
            [repository_id],
        )?;
        tx.execute(
            "UPDATE snapshots SET history_state = NULL, history_line = NULL, history_previous = NULL,
                    history_indexed_at = NULL, chunks_state = NULL
             WHERE repository_id = ?1",
            [repository_id],
        )?;
        tx.execute(
            "DELETE FROM chunk_index WHERE repository_id = ?1",
            [repository_id],
        )?;
        for id in snapshot_ids {
            tx.execute(
                "UPDATE monitored_folders SET last_snapshot_id = NULL WHERE last_snapshot_id = ?1",
                [id],
            )?;
            tx.execute("DELETE FROM snapshot_metrics WHERE snapshot_id = ?1", [id])?;
            tx.execute(
                "DELETE FROM snapshots WHERE id = ?1 AND repository_id = ?2",
                params![id, repository_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
}

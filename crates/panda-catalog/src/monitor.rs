//! Monitoramento no catálogo (migração 0004): pastas monitoradas, fila
//! durável de eventos e lacunas.
//!
//! Regras:
//! - eventos são gravados **antes** de qualquer processamento;
//! - um evento só sai da fila em [`Catalog::finish_monitor_cycle`], depois
//!   que o snapshot que o inclui foi concluído (ou a conferência concluiu
//!   que nada mudou);
//! - fila cheia não descarta em silêncio: o chamador recebe quantos não
//!   couberam e registra a lacuna.

use crate::{Catalog, CatalogError, now_utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum MonitorState {
    Stopped,
    Active,
    Unavailable,
    VolumeMismatch,
}

impl MonitorState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Active => "active",
            Self::Unavailable => "unavailable",
            Self::VolumeMismatch => "volume_mismatch",
        }
    }

    fn parse(s: &str) -> Result<Self, CatalogError> {
        Ok(match s {
            "stopped" => Self::Stopped,
            "active" => Self::Active,
            "unavailable" => Self::Unavailable,
            "volume_mismatch" => Self::VolumeMismatch,
            other => {
                return Err(CatalogError::Sqlite(format!(
                    "estado de monitoramento desconhecido: {other}"
                )));
            }
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum GapReason {
    /// Monitor encerrado normalmente.
    Stopped,
    /// Monitor encerrado sem aviso (queda, desligamento).
    Interrupted,
    /// A pasta não estava acessível.
    Unavailable,
    /// No lugar da pasta havia outro disco/pasta.
    VolumeMismatch,
    /// O Windows descartou eventos (buffer cheio).
    Overflow,
    /// A fila do PANDA chegou ao limite.
    QueueFull,
    /// O vigia parou com erro.
    WatcherFailed,
}

impl GapReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Interrupted => "interrupted",
            Self::Unavailable => "unavailable",
            Self::VolumeMismatch => "volume_mismatch",
            Self::Overflow => "overflow",
            Self::QueueFull => "queue_full",
            Self::WatcherFailed => "watcher_failed",
        }
    }

    fn parse(s: &str) -> Result<Self, CatalogError> {
        Ok(match s {
            "stopped" => Self::Stopped,
            "interrupted" => Self::Interrupted,
            "unavailable" => Self::Unavailable,
            "volume_mismatch" => Self::VolumeMismatch,
            "overflow" => Self::Overflow,
            "queue_full" => Self::QueueFull,
            "watcher_failed" => Self::WatcherFailed,
            other => {
                return Err(CatalogError::Sqlite(format!(
                    "motivo de lacuna desconhecido: {other}"
                )));
            }
        })
    }

    /// Texto para o usuário.
    pub const fn describe(self) -> &'static str {
        match self {
            Self::Stopped => "monitoramento parado",
            Self::Interrupted => "monitoramento interrompido sem aviso (queda ou desligamento)",
            Self::Unavailable => "pasta indisponível",
            Self::VolumeMismatch => "outro disco ou outra pasta no lugar da monitorada",
            Self::Overflow => "o Windows descartou avisos de alteração (excesso de alterações)",
            Self::QueueFull => "fila de alterações cheia",
            Self::WatcherFailed => "o vigia da pasta parou com erro",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitoredFolder {
    pub id: String,
    pub repository_id: String,
    pub source_path: String,
    pub root_identity: String,
    pub stability_ms: u64,
    pub max_wait_ms: u64,
    pub reconcile_interval_s: u64,
    pub state: MonitorState,
    pub state_detail: Option<String>,
    pub last_snapshot_id: Option<String>,
    pub last_reconciled_at: Option<String>,
    pub last_alive_at: Option<String>,
    pub stopped_cleanly: bool,
    pub created_at: String,
    /// Itens na fila agora.
    pub pending_events: u64,
}

/// Dados para cadastrar uma pasta.
#[derive(Debug, Clone)]
pub struct NewMonitoredFolder<'a> {
    pub repository_id: &'a str,
    pub source_path: &'a str,
    pub root_identity: &'a str,
    pub stability_ms: u64,
    pub max_wait_ms: u64,
    pub reconcile_interval_s: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedEvent {
    pub id: i64,
    /// Caminho relativo à pasta (UTF-16).
    pub path: Vec<u16>,
    pub action: String,
    pub observed_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gap {
    pub id: i64,
    pub folder_id: String,
    pub started_at: String,
    pub ended_at: Option<String>,
    pub reason: GapReason,
    pub reason_text: &'static str,
}

/// Posição no USN Journal e último ciclo de uma pasta (migração 0014,
/// ADR-033). Só um atalho: sem ela, o ciclo confere a pasta inteira.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JournalState {
    /// `(id do journal, próxima posição)`; `None` = volume sem journal.
    #[serde(skip)]
    pub position: Option<(u64, i64)>,
    /// Snapshot com o qual a posição vale.
    pub base_snapshot_id: Option<String>,
    /// Último ciclo só pelo que mudou (`true`) ou pela pasta inteira.
    pub last_by_journal: bool,
    /// Motivo da conferência completa (código estável).
    pub last_reason: Option<String>,
    pub last_records: u64,
    pub last_listed_dirs: u64,
    pub updated_at: String,
}

/// Como terminou um ciclo, para gravar com ele.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JournalCycle {
    /// Posição lida antes do ciclo; `None` = volume sem journal.
    pub position: Option<(u64, i64)>,
    pub by_journal: bool,
    pub reason: Option<String>,
    pub records: u64,
    pub listed_dirs: u64,
}

/// Resultado de gravar eventos na fila.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EnqueueOutcome {
    pub stored: u64,
    /// Caminhos novos que não couberam (fila no limite).
    pub rejected: u64,
}

/// O que foi apagado junto com uma pasta descadastrada.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RemovedFolder {
    pub pending_events: u64,
    pub gaps: u64,
}

fn to_i64(v: u64) -> Result<i64, CatalogError> {
    i64::try_from(v).map_err(|_| CatalogError::Sqlite("valor grande demais".into()))
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn path_blob(path: &[u16]) -> Vec<u8> {
    path.iter().flat_map(|u| u.to_le_bytes()).collect()
}

fn blob_path(b: &[u8]) -> Vec<u16> {
    b.as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect()
}

const FOLDER_COLUMNS: &str =
    "f.id, f.repository_id, f.source_path, f.root_identity, f.stability_ms,
    f.max_wait_ms, f.reconcile_interval_s, f.state, f.state_detail, f.last_snapshot_id,
    f.last_reconciled_at, f.last_alive_at, f.stopped_cleanly, f.created_at,
    (SELECT count(*) FROM monitor_events e WHERE e.folder_id = f.id)";

fn folder_from_row(r: &Row<'_>) -> rusqlite::Result<(MonitoredFolder, String)> {
    Ok((
        MonitoredFolder {
            id: r.get(0)?,
            repository_id: r.get(1)?,
            source_path: r.get(2)?,
            root_identity: r.get(3)?,
            stability_ms: to_u64(r.get(4)?),
            max_wait_ms: to_u64(r.get(5)?),
            reconcile_interval_s: to_u64(r.get(6)?),
            state: MonitorState::Stopped, // substituído abaixo
            state_detail: r.get(8)?,
            last_snapshot_id: r.get(9)?,
            last_reconciled_at: r.get(10)?,
            last_alive_at: r.get(11)?,
            stopped_cleanly: r.get::<_, i64>(12)? != 0,
            created_at: r.get(13)?,
            pending_events: to_u64(r.get(14)?),
        },
        r.get(7)?,
    ))
}

impl Catalog {
    /// Cadastra uma pasta (estado `stopped`). Devolve o id novo.
    pub fn add_monitored_folder(&self, f: &NewMonitoredFolder<'_>) -> Result<String, CatalogError> {
        let id = uuid::Uuid::new_v4().to_string();
        let r = self.conn.execute(
            "INSERT INTO monitored_folders (id, repository_id, source_path, root_identity,
                 stability_ms, max_wait_ms, reconcile_interval_s, state, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'stopped', ?8)",
            params![
                id,
                f.repository_id,
                f.source_path,
                f.root_identity,
                to_i64(f.stability_ms)?,
                to_i64(f.max_wait_ms)?,
                to_i64(f.reconcile_interval_s)?,
                now_utc()
            ],
        );
        match r {
            Ok(_) => Ok(id),
            Err(e)
                if e.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
                    && e.to_string().contains("UNIQUE") =>
            {
                Err(CatalogError::Duplicate(
                    "esta pasta já é monitorada neste repositório",
                ))
            }
            Err(e) => Err(e.into()),
        }
    }

    pub fn monitored_folders(&self) -> Result<Vec<MonitoredFolder>, CatalogError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {FOLDER_COLUMNS} FROM monitored_folders f ORDER BY f.created_at, f.id"
        ))?;
        let rows = stmt
            .query_map([], folder_from_row)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(mut f, s)| {
                f.state = MonitorState::parse(&s)?;
                Ok(f)
            })
            .collect()
    }

    pub fn monitored_folder(&self, id: &str) -> Result<Option<MonitoredFolder>, CatalogError> {
        let row = self
            .conn
            .query_row(
                &format!("SELECT {FOLDER_COLUMNS} FROM monitored_folders f WHERE f.id = ?1"),
                [id],
                folder_from_row,
            )
            .optional()?;
        row.map(|(mut f, s)| {
            f.state = MonitorState::parse(&s)?;
            Ok(f)
        })
        .transpose()
    }

    /// Descadastra a pasta. Os snapshots dela continuam no repositório e no
    /// catálogo; a fila pendente e as lacunas dela são apagadas (contadas no
    /// retorno e na auditoria). `None` se não existe.
    pub fn remove_monitored_folder(&self, id: &str) -> Result<Option<RemovedFolder>, CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        let events = tx.execute("DELETE FROM monitor_events WHERE folder_id = ?1", [id])?;
        let gaps = tx.execute("DELETE FROM monitor_gaps WHERE folder_id = ?1", [id])?;
        // Pausa e configuração da detecção vão junto; os alertas ficam no
        // histórico (sem chave estrangeira para a pasta).
        tx.execute("DELETE FROM monitor_pauses WHERE folder_id = ?1", [id])?;
        tx.execute("DELETE FROM monitor_journal WHERE folder_id = ?1", [id])?;
        tx.execute("DELETE FROM security_settings WHERE folder_id = ?1", [id])?;
        tx.execute("DELETE FROM security_exclusions WHERE folder_id = ?1", [id])?;
        let n = tx.execute("DELETE FROM monitored_folders WHERE id = ?1", [id])?;
        if n == 0 {
            return Ok(None);
        }
        tx.commit()?;
        let removed = RemovedFolder {
            pending_events: events as u64,
            gaps: gaps as u64,
        };
        let detail = format!(
            "pasta={id} eventos_pendentes={} lacunas={}",
            removed.pending_events, removed.gaps
        );
        self.record_audit("monitor.folder_removed", true, Some(&detail))?;
        Ok(Some(removed))
    }

    pub fn set_monitor_state(
        &self,
        id: &str,
        state: MonitorState,
        detail: Option<&str>,
    ) -> Result<(), CatalogError> {
        self.conn.execute(
            "UPDATE monitored_folders SET state = ?2, state_detail = ?3 WHERE id = ?1",
            params![
                id,
                state.as_str(),
                detail.map(|d| d.chars().take(1024).collect::<String>())
            ],
        )?;
        Ok(())
    }

    /// Batimento: o monitor está rodando agora (e não parou limpo).
    pub fn monitor_heartbeat(&self, id: &str) -> Result<(), CatalogError> {
        self.conn.execute(
            "UPDATE monitored_folders SET last_alive_at = ?2, stopped_cleanly = 0 WHERE id = ?1",
            params![id, now_utc()],
        )?;
        Ok(())
    }

    /// Encerramento ordenado.
    pub fn mark_monitor_stopped(&self, id: &str) -> Result<(), CatalogError> {
        self.conn.execute(
            "UPDATE monitored_folders
             SET last_alive_at = ?2, stopped_cleanly = 1, state = 'stopped', state_detail = NULL
             WHERE id = ?1",
            params![id, now_utc()],
        )?;
        Ok(())
    }

    /// Grava eventos na fila numa transação. O mesmo caminho substitui o
    /// item anterior (com id novo, maior). Caminhos novos além de `limit`
    /// itens não são gravados e são contados em `rejected`.
    pub fn enqueue_monitor_events(
        &self,
        folder_id: &str,
        events: &[(Vec<u16>, &str)],
        limit: u64,
    ) -> Result<EnqueueOutcome, CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        let mut count: i64 = tx.query_row(
            "SELECT count(*) FROM monitor_events WHERE folder_id = ?1",
            [folder_id],
            |r| r.get(0),
        )?;
        let limit = to_i64(limit)?;
        let now = now_utc();
        let mut out = EnqueueOutcome::default();
        {
            let mut exists =
                tx.prepare("SELECT 1 FROM monitor_events WHERE folder_id = ?1 AND path = ?2")?;
            let mut put = tx.prepare(
                "INSERT OR REPLACE INTO monitor_events (folder_id, path, action, observed_at)
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (path, action) in events {
                let blob = path_blob(path);
                let present = exists
                    .query_row(params![folder_id, blob], |_| Ok(()))
                    .optional()?
                    .is_some();
                if !present {
                    if count >= limit {
                        out.rejected += 1;
                        continue;
                    }
                    count += 1;
                }
                put.execute(params![folder_id, blob, action, now])?;
                out.stored += 1;
            }
        }
        tx.commit()?;
        Ok(out)
    }

    /// Maior id na fila da pasta (marca d'água de um ciclo).
    pub fn monitor_event_watermark(&self, folder_id: &str) -> Result<Option<i64>, CatalogError> {
        Ok(self.conn.query_row(
            "SELECT max(id) FROM monitor_events WHERE folder_id = ?1",
            [folder_id],
            |r| r.get(0),
        )?)
    }

    /// Itens da fila até `up_to` (inclusive), em ordem.
    pub fn monitor_events_up_to(
        &self,
        folder_id: &str,
        up_to: i64,
    ) -> Result<Vec<QueuedEvent>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, path, action, observed_at FROM monitor_events
             WHERE folder_id = ?1 AND id <= ?2 ORDER BY id",
        )?;
        let rows = stmt
            .query_map(params![folder_id, up_to], |r| {
                let blob: Vec<u8> = r.get(1)?;
                Ok(QueuedEvent {
                    id: r.get(0)?,
                    path: blob_path(&blob),
                    action: r.get(2)?,
                    observed_at: r.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Fecha um ciclo numa transação: tira da fila os itens até
    /// `watermark` (já incluídos em `snapshot`, ou conferidos sem
    /// alteração) e registra o snapshot como base do próximo.
    pub fn finish_monitor_cycle(
        &self,
        folder_id: &str,
        snapshot: Option<&str>,
        watermark: Option<i64>,
        journal: Option<&JournalCycle>,
    ) -> Result<u64, CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        let removed = match watermark {
            Some(w) => tx.execute(
                "DELETE FROM monitor_events WHERE folder_id = ?1 AND id <= ?2",
                params![folder_id, w],
            )?,
            None => 0,
        };
        tx.execute(
            "UPDATE monitored_folders
             SET last_snapshot_id = COALESCE(?2, last_snapshot_id), last_reconciled_at = ?3
             WHERE id = ?1",
            params![folder_id, snapshot, now_utc()],
        )?;
        // A posição vale junto com o snapshot-base que fica valendo agora.
        if let Some(j) = journal {
            let base: Option<String> = tx.query_row(
                "SELECT last_snapshot_id FROM monitored_folders WHERE id = ?1",
                [folder_id],
                |r| r.get(0),
            )?;
            let (id, usn) = match j.position {
                Some((id, usn)) if usn >= 0 => (Some(format!("{id:016x}")), Some(usn)),
                _ => (None, None),
            };
            tx.execute(
                "INSERT INTO monitor_journal (folder_id, journal_id, next_usn, base_snapshot_id,
                    last_mode, last_reason, last_records, last_listed_dirs, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT (folder_id) DO UPDATE SET
                    journal_id = excluded.journal_id, next_usn = excluded.next_usn,
                    base_snapshot_id = excluded.base_snapshot_id, last_mode = excluded.last_mode,
                    last_reason = excluded.last_reason, last_records = excluded.last_records,
                    last_listed_dirs = excluded.last_listed_dirs, updated_at = excluded.updated_at",
                params![
                    folder_id,
                    id,
                    usn,
                    base,
                    if j.by_journal { "journal" } else { "full" },
                    j.reason
                        .as_deref()
                        .map(|r| r.chars().take(64).collect::<String>()),
                    i64::try_from(j.records).unwrap_or(i64::MAX),
                    i64::try_from(j.listed_dirs).unwrap_or(i64::MAX),
                    now_utc()
                ],
            )?;
        }
        tx.commit()?;
        Ok(removed as u64)
    }

    /// Posição no journal e último ciclo da pasta (`None`: nenhum ciclo
    /// desde a migração 0014).
    pub fn monitor_journal(&self, folder_id: &str) -> Result<Option<JournalState>, CatalogError> {
        let row = self
            .conn
            .query_row(
                "SELECT journal_id, next_usn, base_snapshot_id, last_mode, last_reason,
                        last_records, last_listed_dirs, updated_at
                 FROM monitor_journal WHERE folder_id = ?1",
                [folder_id],
                |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, Option<i64>>(1)?,
                        JournalState {
                            position: None,
                            base_snapshot_id: r.get(2)?,
                            last_by_journal: r.get::<_, String>(3)? == "journal",
                            last_reason: r.get(4)?,
                            last_records: to_u64(r.get(5)?),
                            last_listed_dirs: to_u64(r.get(6)?),
                            updated_at: r.get(7)?,
                        },
                    ))
                },
            )
            .optional()?;
        Ok(row.map(|(id, usn, mut st)| {
            st.position = match (id.and_then(|i| u64::from_str_radix(&i, 16).ok()), usn) {
                (Some(i), Some(u)) => Some((i, u)),
                _ => None,
            };
            st
        }))
    }

    /// Registra uma lacuna de `started_at` a `ended_at`; `None` = ainda
    /// aberta (fechada depois por [`close_monitor_gaps`](Self::close_monitor_gaps)).
    /// Também vai para a auditoria.
    pub fn record_monitor_gap(
        &self,
        folder_id: &str,
        started_at: &str,
        ended_at: Option<&str>,
        reason: GapReason,
    ) -> Result<i64, CatalogError> {
        let ended = ended_at;
        self.conn.execute(
            "INSERT INTO monitor_gaps (folder_id, started_at, ended_at, reason)
             VALUES (?1, ?2, ?3, ?4)",
            params![folder_id, started_at, ended, reason.as_str()],
        )?;
        let id = self.conn.last_insert_rowid();
        let detail = format!("pasta={folder_id} motivo={}", reason.as_str());
        self.record_audit("monitor.gap", false, Some(&detail))?;
        Ok(id)
    }

    /// Fecha as lacunas abertas da pasta.
    pub fn close_monitor_gaps(&self, folder_id: &str) -> Result<u64, CatalogError> {
        let n = self.conn.execute(
            "UPDATE monitor_gaps SET ended_at = ?2 WHERE folder_id = ?1 AND ended_at IS NULL",
            params![folder_id, now_utc()],
        )?;
        Ok(n as u64)
    }

    /// Lacunas da pasta, da mais recente para a mais antiga.
    pub fn monitor_gaps(&self, folder_id: &str, limit: u32) -> Result<Vec<Gap>, CatalogError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, folder_id, started_at, ended_at, reason FROM monitor_gaps
             WHERE folder_id = ?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt
            .query_map(params![folder_id, limit], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter()
            .map(|(id, folder_id, started_at, ended_at, reason)| {
                let reason = GapReason::parse(&reason)?;
                Ok(Gap {
                    id,
                    folder_id,
                    started_at,
                    ended_at,
                    reason,
                    reason_text: reason.describe(),
                })
            })
            .collect()
    }
}

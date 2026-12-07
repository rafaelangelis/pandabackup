//! Segurança no catálogo (migração 0011, Fase 11): alertas com as
//! evidências, pausas do monitor, congelamento das exclusões e a
//! configuração da detecção por pasta.
//!
//! Um alerta **aberto** congela as exclusões do repositório (retenção e
//! coleta); os snapshots dos alertas de atividade abertos ou confirmados
//! ficam fora da contagem da retenção. Quem decide (falso positivo ou
//! ataque) é o usuário.

use crate::{Catalog, CatalogError, now_utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;
use std::collections::HashSet;

/// Exemplos guardados por sinal, no máximo.
pub const MAX_EVIDENCE_PER_SIGNAL: usize = 20;

macro_rules! text_enum {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $v:ident = $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
        #[serde(rename_all = "camelCase")]
        pub enum $name { $($(#[$vm])* $v),+ }

        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$v => $s),+ }
            }

            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some(Self::$v),)+ _ => None }
            }
        }
    };
}

text_enum!(
    /// Origem do alerta.
    AlertKind {
        /// Sinais medidos no backup de uma pasta.
        Activity = "activity",
        /// Arquivos do repositório sumiram ou mudaram.
        Repository = "repository",
    }
);

text_enum!(
    /// Situação do alerta.
    AlertStatus {
        Open = "open",
        /// O usuário disse que foi ele (ou que já sabia).
        FalsePositive = "false_positive",
        /// O usuário confirmou o ataque.
        Confirmed = "confirmed",
    }
);

text_enum!(
    /// Sinal de uma evidência.
    Signal {
        /// Conteúdo que não bate com o tipo da extensão.
        TypeMismatch = "type_mismatch",
        /// Arquivo de texto com conteúdo aleatório.
        TextRandom = "text_random",
        /// Extensão nova em massa (ex.: `.jpg` → `.jpg.locked`).
        NewExtension = "new_extension",
        /// O mesmo arquivo pequeno criado em várias pastas.
        RansomNote = "ransom_note",
        /// Snapshot que passou a ter problema.
        RepositoryDamage = "repository_damage",
        /// Arquivo do repositório alterado.
        RepositoryFile = "repository_file",
    }
);

text_enum!(
    /// Sensibilidade da detecção.
    Sensitivity {
        Low = "low",
        Medium = "medium",
        High = "high",
    }
);

text_enum!(
    PauseReason {
        Manual = "manual",
        /// Pausada por um alerta de atividade.
        Alert = "alert",
    }
);

text_enum!(
    ExclusionKind {
        Extension = "extension",
        Subfolder = "subfolder",
    }
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityAlert {
    pub id: String,
    pub repository_id: String,
    pub kind: AlertKind,
    pub folder_id: Option<String>,
    pub folder_path: Option<String>,
    pub snapshot_id: Option<String>,
    pub opened_at: String,
    /// Contagens e limites (JSON).
    pub summary: String,
    pub status: AlertStatus,
    pub resolved_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub signal: Signal,
    pub item: String,
    pub detail: Option<String>,
}

/// Alerta novo. Com `pause_folder`, a pasta fica pausada pelo alerta na
/// mesma transação; com `close_cycle`, o ciclo do monitor também é fechado
/// nela (fila até `watermark` limpa, snapshot vira o último da pasta): uma
/// queda nunca deixa o alerta sem o ciclo fechado, nem o contrário.
#[derive(Debug, Clone)]
pub struct NewAlert<'a> {
    pub repository_id: &'a str,
    pub kind: AlertKind,
    pub folder_id: Option<&'a str>,
    pub folder_path: Option<&'a str>,
    pub snapshot_id: Option<&'a str>,
    pub summary: &'a str,
    pub evidence: &'a [Evidence],
    pub pause_folder: bool,
    pub close_cycle: bool,
    pub watermark: Option<i64>,
}

/// Resultado de [`Catalog::open_alert`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenedAlert {
    pub id: String,
    /// `false` = evidências somadas a um alerta de repositório já aberto.
    pub new: bool,
    /// Evidências gravadas agora (as já conhecidas não contam).
    pub added: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorPause {
    pub folder_id: String,
    pub reason: PauseReason,
    pub alert_id: Option<String>,
    pub since: String,
}

/// Por que as exclusões de um repositório estão congeladas.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FreezeState {
    /// Congelamento manual, desde quando.
    pub manual_since: Option<String>,
    /// Alertas abertos do repositório.
    pub open_alerts: Vec<String>,
}

impl FreezeState {
    pub fn is_frozen(&self) -> bool {
        self.manual_since.is_some() || !self.open_alerts.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderSecurity {
    pub sensitivity: Sensitivity,
    pub excluded_extensions: Vec<String>,
    pub excluded_subfolders: Vec<String>,
}

fn bad(what: &str, v: &str) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        0,
        rusqlite::types::Type::Text,
        format!("{what} desconhecido: {v}").into(),
    )
}

const ALERT_COLUMNS: &str = "id, repository_id, kind, folder_id, folder_path, snapshot_id, \
                             opened_at, summary, status, resolved_at";

fn alert_row(r: &Row<'_>) -> rusqlite::Result<SecurityAlert> {
    let kind: String = r.get(2)?;
    let status: String = r.get(8)?;
    Ok(SecurityAlert {
        id: r.get(0)?,
        repository_id: r.get(1)?,
        kind: AlertKind::parse(&kind).ok_or_else(|| bad("tipo de alerta", &kind))?,
        folder_id: r.get(3)?,
        folder_path: r.get(4)?,
        snapshot_id: r.get(5)?,
        opened_at: r.get(6)?,
        summary: r.get(7)?,
        status: AlertStatus::parse(&status).ok_or_else(|| bad("estado de alerta", &status))?,
        resolved_at: r.get(9)?,
    })
}

fn pause_row(r: &Row<'_>) -> rusqlite::Result<MonitorPause> {
    let reason: String = r.get(1)?;
    Ok(MonitorPause {
        folder_id: r.get(0)?,
        reason: PauseReason::parse(&reason).ok_or_else(|| bad("motivo de pausa", &reason))?,
        alert_id: r.get(2)?,
        since: r.get(3)?,
    })
}

/// Guarda até [`MAX_EVIDENCE_PER_SIGNAL`] exemplos de cada sinal.
fn limited<'a>(evidence: impl Iterator<Item = &'a Evidence>) -> Vec<&'a Evidence> {
    let mut per: std::collections::HashMap<Signal, usize> = std::collections::HashMap::new();
    evidence
        .filter(|e| {
            let n = per.entry(e.signal).or_insert(0);
            *n += 1;
            *n <= MAX_EVIDENCE_PER_SIGNAL
        })
        .collect()
}

impl Catalog {
    /// Abre um alerta (com as evidências e, se pedido, a pausa da pasta)
    /// numa transação. Um alerta de **repositório** com outro já aberto no
    /// mesmo repositório soma as evidências novas a ele.
    pub fn open_alert(&self, a: &NewAlert<'_>) -> Result<OpenedAlert, CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        let existing: Option<String> = if a.kind == AlertKind::Repository {
            tx.query_row(
                "SELECT id FROM security_alerts
                 WHERE repository_id = ?1 AND kind = 'repository' AND status = 'open'
                 ORDER BY opened_at LIMIT 1",
                [a.repository_id],
                |r| r.get(0),
            )
            .optional()?
        } else {
            None
        };
        let (id, new) = match existing {
            Some(id) => (id, false),
            None => {
                let id = uuid::Uuid::new_v4().to_string();
                tx.execute(
                    "INSERT INTO security_alerts (id, repository_id, kind, folder_id, folder_path,
                            snapshot_id, opened_at, summary, status)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'open')",
                    params![
                        id,
                        a.repository_id,
                        a.kind.as_str(),
                        a.folder_id,
                        a.folder_path,
                        a.snapshot_id,
                        now_utc(),
                        a.summary,
                    ],
                )?;
                (id, true)
            }
        };
        let known: HashSet<(String, String)> = if new {
            HashSet::new()
        } else {
            let mut st =
                tx.prepare("SELECT signal, item FROM security_evidence WHERE alert_id = ?1")?;
            st.query_map([&id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<_, _>>()?
        };
        let mut added = 0u64;
        let fresh = a
            .evidence
            .iter()
            .filter(|e| !known.contains(&(e.signal.as_str().to_owned(), e.item.clone())));
        for e in limited(fresh) {
            tx.execute(
                "INSERT INTO security_evidence (alert_id, signal, item, detail)
                 VALUES (?1, ?2, ?3, ?4)",
                params![id, e.signal.as_str(), e.item, e.detail],
            )?;
            added += 1;
        }
        if !new && a.kind == AlertKind::Repository {
            // O resumo conta tudo o que o alerta juntou.
            tx.execute(
                "UPDATE security_alerts SET summary = json_object(
                    'damagedSnapshots',
                    (SELECT count(*) FROM security_evidence
                     WHERE alert_id = ?1 AND signal = 'repository_damage'),
                    'changedFiles',
                    (SELECT count(*) FROM security_evidence
                     WHERE alert_id = ?1 AND signal = 'repository_file'))
                 WHERE id = ?1",
                [&id],
            )?;
        }
        if a.close_cycle
            && let (Some(folder), Some(snapshot)) = (a.folder_id, a.snapshot_id)
        {
            if let Some(w) = a.watermark {
                tx.execute(
                    "DELETE FROM monitor_events WHERE folder_id = ?1 AND id <= ?2",
                    params![folder, w],
                )?;
            }
            tx.execute(
                "UPDATE monitored_folders SET last_snapshot_id = ?2, last_reconciled_at = ?3
                 WHERE id = ?1",
                params![folder, snapshot, now_utc()],
            )?;
        }
        if a.pause_folder
            && let Some(folder) = a.folder_id
        {
            tx.execute(
                "INSERT INTO monitor_pauses (folder_id, reason, alert_id, since)
                 VALUES (?1, 'alert', ?2, ?3)
                 ON CONFLICT (folder_id) DO UPDATE SET
                    reason = 'alert', alert_id = excluded.alert_id, since = excluded.since",
                params![folder, id, now_utc()],
            )?;
        }
        let detail = format!(
            "alerta={id} tipo={} repositorio={} novo={new} evidencias={added}",
            a.kind.as_str(),
            a.repository_id
        );
        crate::record_audit(&tx, "security.alert_opened", true, Some(&detail))?;
        tx.commit()?;
        Ok(OpenedAlert { id, new, added })
    }

    /// Alertas, mais recentes primeiro; `repository_id` filtra, e
    /// `only_open` deixa só os abertos.
    pub fn security_alerts(
        &self,
        repository_id: Option<&str>,
        only_open: bool,
    ) -> Result<Vec<SecurityAlert>, CatalogError> {
        let sql = format!(
            "SELECT {ALERT_COLUMNS} FROM security_alerts
             WHERE (?1 IS NULL OR repository_id = ?1) AND (?2 = 0 OR status = 'open')
             ORDER BY opened_at DESC, id"
        );
        let mut st = self.conn.prepare(&sql)?;
        let rows = st
            .query_map(params![repository_id, only_open], alert_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn security_alert(&self, id: &str) -> Result<Option<SecurityAlert>, CatalogError> {
        let sql = format!("SELECT {ALERT_COLUMNS} FROM security_alerts WHERE id = ?1");
        self.conn
            .query_row(&sql, [id], alert_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn alert_evidence(&self, alert_id: &str) -> Result<Vec<Evidence>, CatalogError> {
        let mut st = self.conn.prepare(
            "SELECT signal, item, detail FROM security_evidence WHERE alert_id = ?1 ORDER BY id",
        )?;
        let rows = st
            .query_map([alert_id], |r| {
                let s: String = r.get(0)?;
                Ok(Evidence {
                    signal: Signal::parse(&s).ok_or_else(|| bad("sinal", &s))?,
                    item: r.get(1)?,
                    detail: r.get(2)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Fecha um alerta aberto. Falso positivo tira as pausas feitas por
    /// ele; ataque confirmado as mantém (a retomada é pedida à parte).
    /// Devolve as pastas retomadas, ou `None` se o alerta não está aberto.
    pub fn resolve_alert(
        &self,
        id: &str,
        status: AlertStatus,
    ) -> Result<Option<Vec<String>>, CatalogError> {
        if status == AlertStatus::Open {
            return Err(CatalogError::Sqlite(
                "um alerta só pode ser resolvido como falso positivo ou ataque".into(),
            ));
        }
        let tx = self.conn.unchecked_transaction()?;
        let n = tx.execute(
            "UPDATE security_alerts SET status = ?2, resolved_at = ?3
             WHERE id = ?1 AND status = 'open'",
            params![id, status.as_str(), now_utc()],
        )?;
        if n == 0 {
            return Ok(None);
        }
        let mut resumed = Vec::new();
        if status == AlertStatus::FalsePositive {
            let mut st = tx.prepare("SELECT folder_id FROM monitor_pauses WHERE alert_id = ?1")?;
            resumed = st
                .query_map([id], |r| r.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            drop(st);
            tx.execute("DELETE FROM monitor_pauses WHERE alert_id = ?1", [id])?;
        }
        let detail = format!(
            "alerta={id} resultado={} pastas_retomadas={}",
            status.as_str(),
            resumed.len()
        );
        crate::record_audit(&tx, "security.alert_resolved", true, Some(&detail))?;
        tx.commit()?;
        Ok(Some(resumed))
    }

    /// Snapshots de alertas de atividade abertos ou confirmados: ficam fora
    /// da contagem da retenção.
    pub fn suspect_snapshots(&self, repository_id: &str) -> Result<HashSet<String>, CatalogError> {
        // O snapshot do alerta e os da mesma pasta gravados depois do
        // snapshot-base dele e antes dele (ciclo que caiu entre o commit e o
        // alerta: o mesmo estado atacado, sem marca).
        let mut st = self.conn.prepare(
            "SELECT snapshot_id FROM security_alerts
             WHERE repository_id = ?1 AND kind = 'activity'
               AND status IN ('open', 'confirmed') AND snapshot_id IS NOT NULL
             UNION
             SELECT s.id FROM snapshots s
             JOIN security_alerts a ON a.repository_id = s.repository_id
             JOIN snapshots alerted ON alerted.id = a.snapshot_id
             WHERE a.repository_id = ?1 AND a.kind = 'activity'
               AND a.status IN ('open', 'confirmed')
               AND json_extract(a.summary, '$.baseCommittedAt') IS NOT NULL
               AND s.source_path = a.folder_path COLLATE NOCASE
               AND s.committed_at > json_extract(a.summary, '$.baseCommittedAt')
               AND s.committed_at < alerted.committed_at",
        )?;
        let rows = st
            .query_map([repository_id], |r| r.get(0))?
            .collect::<Result<HashSet<String>, _>>()?;
        Ok(rows)
    }

    pub fn freeze_state(&self, repository_id: &str) -> Result<FreezeState, CatalogError> {
        let manual_since = self
            .conn
            .query_row(
                "SELECT since FROM repository_freezes WHERE repository_id = ?1",
                [repository_id],
                |r| r.get(0),
            )
            .optional()?;
        let mut st = self.conn.prepare(
            "SELECT id FROM security_alerts WHERE repository_id = ?1 AND status = 'open'
             ORDER BY opened_at",
        )?;
        let open_alerts = st
            .query_map([repository_id], |r| r.get(0))?
            .collect::<Result<Vec<String>, _>>()?;
        Ok(FreezeState {
            manual_since,
            open_alerts,
        })
    }

    /// Liga ou desliga o congelamento manual. Devolve se algo mudou.
    pub fn set_manual_freeze(&self, repository_id: &str, on: bool) -> Result<bool, CatalogError> {
        let n = if on {
            self.conn.execute(
                "INSERT INTO repository_freezes (repository_id, since) VALUES (?1, ?2)
                 ON CONFLICT (repository_id) DO NOTHING",
                params![repository_id, now_utc()],
            )?
        } else {
            self.conn.execute(
                "DELETE FROM repository_freezes WHERE repository_id = ?1",
                [repository_id],
            )?
        };
        if n > 0 {
            let kind = if on {
                "security.frozen"
            } else {
                "security.unfrozen"
            };
            self.record_audit(kind, true, Some(&format!("repositorio={repository_id}")))?;
        }
        Ok(n > 0)
    }

    pub fn folder_pause(&self, folder_id: &str) -> Result<Option<MonitorPause>, CatalogError> {
        self.conn
            .query_row(
                "SELECT folder_id, reason, alert_id, since FROM monitor_pauses WHERE folder_id = ?1",
                [folder_id],
                pause_row,
            )
            .optional()
            .map_err(Into::into)
    }

    pub fn monitor_pauses(&self) -> Result<Vec<MonitorPause>, CatalogError> {
        let mut st = self.conn.prepare(
            "SELECT folder_id, reason, alert_id, since FROM monitor_pauses ORDER BY since",
        )?;
        let rows = st
            .query_map([], pause_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// Pausa manual. Uma pausa já existente (inclusive por alerta) fica
    /// como está. Devolve se a pausa foi criada agora.
    pub fn pause_folder(&self, folder_id: &str) -> Result<bool, CatalogError> {
        let n = self.conn.execute(
            "INSERT INTO monitor_pauses (folder_id, reason, alert_id, since)
             VALUES (?1, 'manual', NULL, ?2) ON CONFLICT (folder_id) DO NOTHING",
            params![folder_id, now_utc()],
        )?;
        if n > 0 {
            self.record_audit("monitor.paused", true, Some(&format!("pasta={folder_id}")))?;
        }
        Ok(n > 0)
    }

    /// Tira a pausa (de qualquer motivo; quem chama confere antes se pode).
    /// Retoma a pasta **se** a pausa ainda for a lida em `expected` (mesmo
    /// motivo e alerta): uma pausa por alerta gravada nesse meio-tempo não
    /// é desfeita por quem só conferiu uma pausa manual.
    pub fn resume_folder(&self, expected: &MonitorPause) -> Result<bool, CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        let folder_id = expected.folder_id.as_str();
        let n = tx.execute(
            "DELETE FROM monitor_pauses
             WHERE folder_id = ?1 AND reason = ?2 AND alert_id IS ?3",
            params![folder_id, expected.reason.as_str(), expected.alert_id],
        )?;
        if n > 0 {
            crate::record_audit(
                &tx,
                "monitor.resumed",
                true,
                Some(&format!("pasta={folder_id}")),
            )?;
        }
        tx.commit()?;
        Ok(n > 0)
    }

    pub fn folder_security(&self, folder_id: &str) -> Result<FolderSecurity, CatalogError> {
        let sensitivity: Option<String> = self
            .conn
            .query_row(
                "SELECT sensitivity FROM security_settings WHERE folder_id = ?1",
                [folder_id],
                |r| r.get(0),
            )
            .optional()?;
        let sensitivity = match sensitivity {
            Some(s) => Sensitivity::parse(&s)
                .ok_or_else(|| CatalogError::Sqlite(format!("sensibilidade desconhecida: {s}")))?,
            None => Sensitivity::Medium,
        };
        let mut st = self.conn.prepare(
            "SELECT kind, value FROM security_exclusions WHERE folder_id = ?1 ORDER BY kind, value",
        )?;
        let mut out = FolderSecurity {
            sensitivity,
            excluded_extensions: Vec::new(),
            excluded_subfolders: Vec::new(),
        };
        let rows = st
            .query_map([folder_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        for (k, v) in rows {
            match ExclusionKind::parse(&k) {
                Some(ExclusionKind::Extension) => out.excluded_extensions.push(v),
                Some(ExclusionKind::Subfolder) => out.excluded_subfolders.push(v),
                None => return Err(CatalogError::Sqlite(format!("exceção desconhecida: {k}"))),
            }
        }
        Ok(out)
    }

    pub fn set_sensitivity(&self, folder_id: &str, s: Sensitivity) -> Result<(), CatalogError> {
        self.conn.execute(
            "INSERT INTO security_settings (folder_id, sensitivity, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (folder_id) DO UPDATE SET
                sensitivity = excluded.sensitivity, updated_at = excluded.updated_at",
            params![folder_id, s.as_str(), now_utc()],
        )?;
        self.record_audit(
            "security.settings_changed",
            true,
            Some(&format!("pasta={folder_id} sensibilidade={}", s.as_str())),
        )?;
        Ok(())
    }

    /// Acrescenta (`add`) ou tira uma exceção. Devolve se algo mudou.
    pub fn set_exclusion(
        &self,
        folder_id: &str,
        kind: ExclusionKind,
        value: &str,
        add: bool,
    ) -> Result<bool, CatalogError> {
        let n = if add {
            self.conn.execute(
                "INSERT INTO security_exclusions (folder_id, kind, value) VALUES (?1, ?2, ?3)
                 ON CONFLICT DO NOTHING",
                params![folder_id, kind.as_str(), value],
            )?
        } else {
            self.conn.execute(
                "DELETE FROM security_exclusions WHERE folder_id = ?1 AND kind = ?2 AND value = ?3",
                params![folder_id, kind.as_str(), value],
            )?
        };
        if n > 0 {
            // Sem o valor: subpastas são caminhos.
            self.record_audit(
                "security.settings_changed",
                true,
                Some(&format!(
                    "pasta={folder_id} excecao={} {}",
                    kind.as_str(),
                    if add { "acrescentada" } else { "retirada" }
                )),
            )?;
        }
        Ok(n > 0)
    }
}

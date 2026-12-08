//! Agendas das tarefas automáticas (migração 0013, fase Agente B,
//! ADR-026): o que roda sozinho dentro do serviço e como foi a última vez.
//!
//! Quem decide **quando** rodar é o agendador (`panda_agent::agenda`); aqui
//! ficam só a configuração e o estado. Sem linha em `schedules`, vale o
//! padrão de [`TaskKind`].

use crate::{Catalog, CatalogError, now_utc};
use rusqlite::{OptionalExtension, Row, params};
use serde::Serialize;

/// Tarefa automática.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskKind {
    /// Envio às cópias (destinos) do repositório.
    Send,
    /// Conferência da cópia sem senha (relê e confere cada arquivo).
    CopyCheck,
    /// Conferência da cópia decifrando tudo (só cópia em pasta; precisa
    /// da chave lembrada).
    CopyCheckFull,
    /// Verificação do repositório.
    RepoCheck,
    /// Aplicar as regras de retenção e coletar.
    Retention,
}

/// Minutos num dia.
pub const DAY_MINUTES: u32 = 24 * 60;

impl TaskKind {
    pub const ALL: [Self; 5] = [
        Self::Send,
        Self::CopyCheck,
        Self::CopyCheckFull,
        Self::RepoCheck,
        Self::Retention,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Send => "send",
            Self::CopyCheck => "copy_check",
            Self::CopyCheckFull => "copy_check_full",
            Self::RepoCheck => "repo_check",
            Self::Retention => "retention",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == s)
    }

    /// A tarefa roda para cada destino do repositório (e não uma vez para
    /// o repositório).
    pub const fn per_destination(self) -> bool {
        matches!(self, Self::Send | Self::CopyCheck | Self::CopyCheckFull)
    }

    /// Ligada sem configuração. Retenção e coleta automáticas nunca: só um
    /// administrador liga (reduzem o histórico).
    pub const fn default_enabled(self) -> bool {
        !matches!(self, Self::Retention)
    }

    /// Intervalo padrão, em minutos.
    pub const fn default_every_minutes(self) -> u32 {
        match self {
            Self::Send | Self::Retention => DAY_MINUTES,
            Self::CopyCheck | Self::RepoCheck => 7 * DAY_MINUTES,
            Self::CopyCheckFull => 30 * DAY_MINUTES,
        }
    }
}

/// Agenda de uma tarefa num repositório.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Schedule {
    pub repository_id: String,
    pub task: TaskKind,
    pub enabled: bool,
    pub every_minutes: u32,
    /// `None` = padrão (nunca configurada).
    pub updated_at: Option<String>,
}

/// Como terminou uma execução.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskOutcome {
    Ok,
    /// Rodou e encontrou problema (ex.: cópia com arquivo corrompido).
    Problems,
    /// Não conseguiu rodar (ex.: disco da cópia ausente).
    Failed,
    /// Esperando uma condição (usuário entrar, tomada, chave lembrada,
    /// fim do congelamento).
    Skipped,
    /// Primeira retenção depois de ligar: só prévia.
    Preview,
}

impl TaskOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Problems => "problems",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Preview => "preview",
        }
    }

    fn parse(s: &str) -> Result<Self, CatalogError> {
        Ok(match s {
            "ok" => Self::Ok,
            "problems" => Self::Problems,
            "failed" => Self::Failed,
            "skipped" => Self::Skipped,
            "preview" => Self::Preview,
            other => {
                return Err(CatalogError::Sqlite(format!(
                    "resultado de tarefa desconhecido: {other}"
                )));
            }
        })
    }

    /// A execução terminou (conta como "feita" para o intervalo).
    pub const fn done(self) -> bool {
        matches!(self, Self::Ok | Self::Problems | Self::Preview)
    }
}

/// Estado de uma tarefa (num repositório ou num destino).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskState {
    pub repository_id: String,
    pub task: TaskKind,
    /// Id do destino, ou vazio para tarefas do repositório.
    pub target: String,
    pub since: String,
    pub last_attempt_at: Option<String>,
    pub last_outcome: Option<TaskOutcome>,
    pub last_code: Option<String>,
    pub last_done_at: Option<String>,
    pub failures: u32,
}

fn bad_task(s: &str) -> CatalogError {
    CatalogError::Sqlite(format!("tarefa desconhecida: {s}"))
}

const STATE_COLUMNS: &str = "repository_id, task, target, since, last_attempt_at, last_outcome, \
                             last_code, last_done_at, failures";

type RawState = (TaskState, String, Option<String>);

fn state_row(r: &Row<'_>) -> rusqlite::Result<RawState> {
    let failures: i64 = r.get(8)?;
    Ok((
        TaskState {
            repository_id: r.get(0)?,
            task: TaskKind::Send,
            target: r.get(2)?,
            since: r.get(3)?,
            last_attempt_at: r.get(4)?,
            last_outcome: None,
            last_code: r.get(6)?,
            last_done_at: r.get(7)?,
            failures: u32::try_from(failures).unwrap_or(u32::MAX),
        },
        r.get(1)?,
        r.get(5)?,
    ))
}

fn finish_state((mut s, task, outcome): RawState) -> Result<TaskState, CatalogError> {
    s.task = TaskKind::parse(&task).ok_or_else(|| bad_task(&task))?;
    s.last_outcome = outcome.as_deref().map(TaskOutcome::parse).transpose()?;
    Ok(s)
}

impl Catalog {
    /// Agendas de todos os repositórios registrados (ou de um), com o
    /// padrão onde não há configuração. Ordem: repositório, tarefa.
    pub fn schedules(&self, repository_id: Option<&str>) -> Result<Vec<Schedule>, CatalogError> {
        let mut out = Vec::new();
        for repo in self.repositories()? {
            if repository_id.is_some_and(|r| r != repo.id) {
                continue;
            }
            for task in TaskKind::ALL {
                out.push(self.schedule(&repo.id, task)?);
            }
        }
        Ok(out)
    }

    /// Agenda de uma tarefa (o padrão, se nunca configurada).
    pub fn schedule(&self, repository_id: &str, task: TaskKind) -> Result<Schedule, CatalogError> {
        let row: Option<(i64, i64, String)> = self
            .conn
            .query_row(
                "SELECT enabled, every_minutes, updated_at FROM schedules
                 WHERE repository_id = ?1 AND task = ?2",
                params![repository_id, task.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        Ok(match row {
            Some((enabled, every, at)) => Schedule {
                repository_id: repository_id.to_owned(),
                task,
                enabled: enabled != 0,
                every_minutes: u32::try_from(every).unwrap_or(u32::MAX),
                updated_at: Some(at),
            },
            None => Schedule {
                repository_id: repository_id.to_owned(),
                task,
                enabled: task.default_enabled(),
                every_minutes: task.default_every_minutes(),
                updated_at: None,
            },
        })
    }

    /// Grava a agenda de uma tarefa. Ligar a retenção apaga o estado dela:
    /// a próxima execução automática é só prévia (ADR-026). Limites do
    /// esquema: fora deles, erro e nada muda.
    pub fn set_schedule(
        &self,
        repository_id: &str,
        task: TaskKind,
        enabled: bool,
        every_minutes: u32,
    ) -> Result<(), CatalogError> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO schedules (repository_id, task, enabled, every_minutes, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (repository_id, task) DO UPDATE SET
                enabled = excluded.enabled, every_minutes = excluded.every_minutes,
                updated_at = excluded.updated_at",
            params![
                repository_id,
                task.as_str(),
                i64::from(enabled),
                every_minutes,
                now_utc()
            ],
        )?;
        if task == TaskKind::Retention && enabled {
            tx.execute(
                "DELETE FROM task_state WHERE repository_id = ?1 AND task = 'retention'",
                [repository_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Estados gravados (de um repositório ou de todos).
    pub fn task_states(&self, repository_id: Option<&str>) -> Result<Vec<TaskState>, CatalogError> {
        let sql = format!(
            "SELECT {STATE_COLUMNS} FROM task_state
             WHERE ?1 IS NULL OR repository_id = ?1
             ORDER BY repository_id, task, target"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt
            .query_map([repository_id], state_row)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.into_iter().map(finish_state).collect()
    }

    /// Estado de uma tarefa; cria (com `since = now`) se ainda não existe.
    pub fn task_state(
        &self,
        repository_id: &str,
        task: TaskKind,
        target: &str,
        now: &str,
    ) -> Result<TaskState, CatalogError> {
        self.conn.execute(
            "INSERT INTO task_state (repository_id, task, target, since)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (repository_id, task, target) DO NOTHING",
            params![repository_id, task.as_str(), target, now],
        )?;
        let sql = format!(
            "SELECT {STATE_COLUMNS} FROM task_state
             WHERE repository_id = ?1 AND task = ?2 AND target = ?3"
        );
        let raw = self.conn.query_row(
            &sql,
            params![repository_id, task.as_str(), target],
            state_row,
        )?;
        finish_state(raw)
    }

    /// Data do commit mais recente do repositório (snapshots concluídos ou
    /// com problema; `None` se não há).
    pub fn latest_commit_at(&self, repository_id: &str) -> Result<Option<String>, CatalogError> {
        Ok(self.conn.query_row(
            "SELECT MAX(committed_at) FROM snapshots
             WHERE repository_id = ?1 AND status IN ('committed', 'degraded')",
            [repository_id],
            |r| r.get(0),
        )?)
    }

    /// Registra como terminou uma execução. `failed` conta mais uma falha
    /// seguida; `skipped` não muda a contagem; o resto zera.
    pub fn record_task_run(
        &self,
        repository_id: &str,
        task: TaskKind,
        target: &str,
        outcome: TaskOutcome,
        code: Option<&str>,
        at: &str,
    ) -> Result<(), CatalogError> {
        let n = self.conn.execute(
            "UPDATE task_state SET
                last_attempt_at = ?4, last_outcome = ?5, last_code = ?6,
                last_done_at = CASE WHEN ?7 THEN ?4 ELSE last_done_at END,
                failures = CASE ?5 WHEN 'failed' THEN failures + 1
                                   WHEN 'skipped' THEN failures ELSE 0 END
             WHERE repository_id = ?1 AND task = ?2 AND target = ?3",
            params![
                repository_id,
                task.as_str(),
                target,
                at,
                outcome.as_str(),
                code,
                outcome.done()
            ],
        )?;
        if n == 0 {
            return Err(CatalogError::Sqlite(format!(
                "estado da tarefa {} não existe",
                task.as_str()
            )));
        }
        Ok(())
    }
}

//! Pontos de falha injetáveis (somente testes / feature `fault-injection`).
//!
//! Cada ponto marca um instante do protocolo de commit. Os testes provocam
//! um erro (ou encerram o processo de verdade) em cada um e verificam que
//! nenhum snapshot falso aparece como concluído.

use crate::RepoError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FaultPoint {
    /// Journal do snapshot publicado.
    JournalWritten,
    /// Objeto gravado no temporário, antes do flush.
    ObjectTempWritten,
    /// Objeto com flush, antes de ser promovido.
    ObjectBeforePublish,
    /// Objeto promovido, antes da verificação por releitura.
    ObjectPublished,
    ManifestTempWritten,
    ManifestBeforePublish,
    ManifestPublished,
    CommitTempWritten,
    CommitBeforePublish,
    /// Registro de commit publicado; journal ainda presente.
    CommitPublished,
    /// Journal removido; o chamador ainda não atualizou o catálogo.
    JournalCleared,
}

impl FaultPoint {
    pub const ALL: [Self; 11] = [
        Self::JournalWritten,
        Self::ObjectTempWritten,
        Self::ObjectBeforePublish,
        Self::ObjectPublished,
        Self::ManifestTempWritten,
        Self::ManifestBeforePublish,
        Self::ManifestPublished,
        Self::CommitTempWritten,
        Self::CommitBeforePublish,
        Self::CommitPublished,
        Self::JournalCleared,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::JournalWritten => "journal_written",
            Self::ObjectTempWritten => "object_temp_written",
            Self::ObjectBeforePublish => "object_before_publish",
            Self::ObjectPublished => "object_published",
            Self::ManifestTempWritten => "manifest_temp_written",
            Self::ManifestBeforePublish => "manifest_before_publish",
            Self::ManifestPublished => "manifest_published",
            Self::CommitTempWritten => "commit_temp_written",
            Self::CommitBeforePublish => "commit_before_publish",
            Self::CommitPublished => "commit_published",
            Self::JournalCleared => "journal_cleared",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == s)
    }

    /// Depois deste ponto o snapshot já está concluído no repositório.
    pub const fn is_after_commit(self) -> bool {
        matches!(self, Self::CommitPublished | Self::JournalCleared)
    }
}

/// Código de saída de um processo encerrado por [`FaultAction::Crash`].
#[cfg(any(test, feature = "fault-injection"))]
pub const CRASH_EXIT_CODE: i32 = 86;

#[cfg(any(test, feature = "fault-injection"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultAction {
    /// Retorna erro (falha "limpa" dentro do processo).
    Error,
    /// Encerra o processo na hora com [`CRASH_EXIT_CODE`], sem rodar
    /// destrutores nem fechar nada de forma ordenada (simula uma queda).
    /// Usa `exit` e não `abort` para não abrir o relatório de erro do Windows.
    Crash,
}

#[cfg(any(test, feature = "fault-injection"))]
#[derive(Debug, Clone, Copy)]
pub struct FaultPlan {
    pub point: FaultPoint,
    /// Quantas passagens pelo ponto ignorar antes de falhar.
    pub skip: u32,
    pub action: FaultAction,
}

#[derive(Debug, Default)]
pub(crate) struct Faults {
    #[cfg(any(test, feature = "fault-injection"))]
    plan: Option<FaultPlan>,
}

impl Faults {
    #[cfg(any(test, feature = "fault-injection"))]
    pub(crate) fn set(&mut self, plan: Option<FaultPlan>) {
        self.plan = plan;
    }

    #[cfg_attr(
        not(any(test, feature = "fault-injection")),
        allow(clippy::unused_self, clippy::unnecessary_wraps)
    )]
    pub(crate) fn hit(&mut self, point: FaultPoint) -> Result<(), RepoError> {
        #[cfg(any(test, feature = "fault-injection"))]
        if let Some(plan) = &mut self.plan
            && plan.point == point
        {
            if plan.skip > 0 {
                plan.skip -= 1;
            } else {
                match plan.action {
                    FaultAction::Error => {
                        self.plan = None;
                        return Err(RepoError::FaultInjected(point.name()));
                    }
                    FaultAction::Crash => std::process::exit(CRASH_EXIT_CODE),
                }
            }
        }
        let _ = point;
        Ok(())
    }
}

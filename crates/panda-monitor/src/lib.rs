//! Monitoramento contínuo de pastas (Fase 4, WINDOWS_MONITORING.md).
//!
//! Fluxo de cada pasta:
//! 1. o vigia do Windows ([`panda_fs_windows::watch`]) avisa que algo
//!    mudou;
//! 2. o aviso é gravado na fila do catálogo **antes** de qualquer outra
//!    coisa;
//! 3. depois de um tempo sem novas alterações (estabilidade), ou no máximo
//!    depois do teto de espera, roda um ciclo: a pasta inteira é conferida
//!    contra o último snapshot (reconciliação), os arquivos que mudaram ou
//!    que o vigia marcou são relidos, o resto é reaproveitado, e um
//!    snapshot novo é gravado se algo mudou;
//! 4. só então os avisos incluídos saem da fila.
//!
//! A reconciliação também roda ao iniciar, depois de perda de eventos ou
//! de fila cheia, quando a pasta volta a ficar disponível e a cada
//! intervalo configurado. Pasta sumida nunca é tratada como "tudo foi
//! apagado": o estado vira "indisponível" e nenhum snapshot é gravado.
//! Períodos sem monitoramento ficam registrados como lacunas.
//!
//! Limite (ADR-001): o snapshot guarda o estado observado depois da
//! estabilização, não cada gravação intermediária.

mod runner;

#[cfg(feature = "fault-injection")]
pub use runner::CrashPoint;
pub use runner::{CRASH_EXIT_CODE, MonitorOptions, Notice, RunSummary, run};

use panda_catalog::{Catalog, CatalogError, MonitoredFolder, NewMonitoredFolder};
use panda_engine::EngineError;
use panda_fs_windows::identity::identity_of;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, thiserror::Error)]
pub enum MonitorError {
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("{path}: {reason}")]
    Folder { path: String, reason: String },
    #[error("configuração inválida: {0}")]
    Settings(String),
    #[error("o repositório desta pasta não está registrado no catálogo")]
    RepositoryUnknown,
}

impl MonitorError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Engine(e) => e.code(),
            Self::Catalog(e) => e.code(),
            Self::Folder { .. } => "monitor.folder",
            Self::Settings(_) => "monitor.settings",
            Self::RepositoryUnknown => "monitor.repository_unknown",
        }
    }
}

/// Tempos de uma pasta monitorada.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderSettings {
    /// Tempo sem novas alterações antes do backup.
    pub stability: Duration,
    /// Teto de espera para uma pasta que não para de mudar.
    pub max_wait: Duration,
    /// Conferência completa periódica.
    pub reconcile_interval: Duration,
}

impl Default for FolderSettings {
    fn default() -> Self {
        Self {
            stability: Duration::from_secs(10),
            max_wait: Duration::from_secs(5 * 60),
            reconcile_interval: Duration::from_secs(60 * 60),
        }
    }
}

impl FolderSettings {
    /// Mesmos limites do esquema do catálogo (migração 0004).
    pub fn validate(&self) -> Result<(), MonitorError> {
        let s = self.stability.as_millis();
        let m = self.max_wait.as_millis();
        let r = self.reconcile_interval.as_secs();
        if !(100..=3_600_000).contains(&s) {
            return Err(MonitorError::Settings(
                "estabilidade deve ficar entre 100 ms e 1 h".into(),
            ));
        }
        if !(1_000..=86_400_000).contains(&m) || m < s {
            return Err(MonitorError::Settings(
                "o teto de espera deve ficar entre 1 s e 24 h e não ser menor que a estabilidade"
                    .into(),
            ));
        }
        if !(10..=604_800).contains(&r) {
            return Err(MonitorError::Settings(
                "a conferência periódica deve ficar entre 10 s e 7 dias".into(),
            ));
        }
        Ok(())
    }
}

fn folder_err(path: &Path, reason: impl Into<String>) -> MonitorError {
    MonitorError::Folder {
        path: path.display().to_string(),
        reason: reason.into(),
    }
}

/// Cadastra uma pasta para monitoramento no repositório `repo_path`.
///
/// Recusa: pasta inexistente, link/junction, arquivo, a pasta dentro do
/// repositório, e pastas que contêm (ou ficam dentro de) `app_data`, a
/// pasta de dados do próprio aplicativo (o catálogo muda o tempo todo e o
/// monitor ficaria disparando a si mesmo).
pub fn add_folder(
    catalog: &Catalog,
    repo_path: &Path,
    folder: &Path,
    settings: FolderSettings,
    app_data: Option<&Path>,
) -> Result<MonitoredFolder, MonitorError> {
    add_folder_with(
        catalog,
        repo_path,
        folder,
        settings,
        app_data,
        &panda_repository::Credentials::None,
    )
}

/// Como [`add_folder`], com as credenciais de um repositório cifrado.
pub fn add_folder_with(
    catalog: &Catalog,
    repo_path: &Path,
    folder: &Path,
    settings: FolderSettings,
    app_data: Option<&Path>,
    creds: &panda_repository::Credentials,
) -> Result<MonitoredFolder, MonitorError> {
    settings.validate()?;
    let opened = panda_engine::open_repository_with(catalog, repo_path, creds)?;
    let meta = std::fs::symlink_metadata(folder).map_err(|e| folder_err(folder, e.to_string()))?;
    if meta.file_type().is_symlink()
        || panda_fs_windows::reparse::reparse_tag(folder)
            .ok()
            .flatten()
            .is_some_and(panda_fs_windows::reparse::is_name_surrogate)
    {
        return Err(folder_err(
            folder,
            "a pasta é um link ou junction; escolha a pasta real",
        ));
    }
    if !meta.is_dir() {
        return Err(folder_err(folder, "não é uma pasta"));
    }
    let real = std::fs::canonicalize(folder).map_err(|e| folder_err(folder, e.to_string()))?;
    let repo_real =
        std::fs::canonicalize(repo_path).map_err(|e| folder_err(repo_path, e.to_string()))?;
    if real.starts_with(&repo_real) {
        return Err(folder_err(folder, "a pasta fica dentro do repositório"));
    }
    if let Some(app) = app_data
        && let Ok(app_real) = std::fs::canonicalize(app)
        && (app_real.starts_with(&real) || real.starts_with(&app_real))
    {
        return Err(folder_err(
            folder,
            "a pasta contém (ou fica dentro de) a pasta de dados do PANDA BACKUP",
        ));
    }
    let identity = identity_of(folder).map_err(|e| folder_err(folder, e.to_string()))?;
    let path = absolute_text(folder)?;
    let id = catalog.add_monitored_folder(&NewMonitoredFolder {
        repository_id: opened.repo.id(),
        source_path: &path,
        root_identity: &identity.to_text(),
        stability_ms: u64::try_from(settings.stability.as_millis()).unwrap_or(u64::MAX),
        max_wait_ms: u64::try_from(settings.max_wait.as_millis()).unwrap_or(u64::MAX),
        reconcile_interval_s: settings.reconcile_interval.as_secs(),
    })?;
    catalog.record_audit("monitor.folder_added", true, Some(&id))?;
    catalog
        .monitored_folder(&id)?
        .ok_or(MonitorError::RepositoryUnknown)
}

/// Caminho absoluto (sem `\\?\`), como o usuário o reconhece.
fn absolute_text(folder: &Path) -> Result<String, MonitorError> {
    let abs: PathBuf =
        std::path::absolute(folder).map_err(|e| folder_err(folder, e.to_string()))?;
    abs.to_str().map(str::to_owned).ok_or_else(|| {
        folder_err(
            folder,
            "o caminho tem caracteres que não podem ser registrados",
        )
    })
}

/// Interpreta durações como `500ms`, `10s`, `5m`, `1h`, `2d`.
pub fn parse_duration(s: &str) -> Option<Duration> {
    let s = s.trim();
    let split = s.find(|c: char| !c.is_ascii_digit())?;
    let (n, unit) = s.split_at(split);
    let n: u64 = n.parse().ok()?;
    Some(match unit {
        "ms" => Duration::from_millis(n),
        "s" => Duration::from_secs(n),
        "m" | "min" => Duration::from_secs(n.checked_mul(60)?),
        "h" => Duration::from_secs(n.checked_mul(3600)?),
        "d" => Duration::from_secs(n.checked_mul(86_400)?),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_and_limits() {
        assert_eq!(parse_duration("500ms"), Some(Duration::from_millis(500)));
        assert_eq!(parse_duration("10s"), Some(Duration::from_secs(10)));
        assert_eq!(parse_duration("5m"), Some(Duration::from_secs(300)));
        assert_eq!(parse_duration("1h"), Some(Duration::from_secs(3600)));
        assert_eq!(parse_duration("2d"), Some(Duration::from_secs(172_800)));
        assert_eq!(parse_duration("10"), None);
        assert_eq!(parse_duration("s"), None);
        assert_eq!(parse_duration("3x"), None);
        assert!(FolderSettings::default().validate().is_ok());
        let bad = FolderSettings {
            stability: Duration::from_secs(20),
            max_wait: Duration::from_secs(10),
            ..FolderSettings::default()
        };
        assert!(bad.validate().is_err());
        let bad = FolderSettings {
            stability: Duration::from_millis(50),
            ..FolderSettings::default()
        };
        assert!(bad.validate().is_err());
    }
}

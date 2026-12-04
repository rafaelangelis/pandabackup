//! Comandos Tauri. Entradas são tipadas (serde rejeita valores inválidos
//! antes de chegar aqui); erros voltam com código estável e mensagem em
//! português, sem segredos.

use crate::SharedState;
use crate::state::{CatalogDiag, ConfigDiag};
use panda_catalog::VerifyReport;
use panda_config::Theme;
use serde::Serialize;
use tauri::State;
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CommandError {
    pub code: String,
    pub message: String,
}

impl From<(String, String)> for CommandError {
    fn from((code, message): (String, String)) -> Self {
        Self { code, message }
    }
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct Diagnostics {
    pub app_version: String,
    pub target_os: String,
    pub target_arch: String,
    pub debug_build: bool,
    /// Pasta de dados do app (local; exibida só nesta máquina).
    pub data_dir: Option<String>,
    pub log_dir: Option<String>,
    pub config: ConfigDiag,
    pub catalog: CatalogDiag,
}

#[tauri::command]
pub fn get_diagnostics(state: State<'_, SharedState>) -> Diagnostics {
    Diagnostics {
        app_version: crate::APP_VERSION.into(),
        target_os: std::env::consts::OS.into(),
        target_arch: std::env::consts::ARCH.into(),
        debug_build: cfg!(debug_assertions),
        data_dir: state
            .dirs
            .as_ref()
            .ok()
            .map(|d| d.root.display().to_string()),
        log_dir: state.log_dir.clone(),
        config: state.config_diag(),
        catalog: state.catalog_diag(),
    }
}

#[tauri::command]
pub fn set_theme(state: State<'_, SharedState>, theme: Theme) -> Result<ConfigDiag, CommandError> {
    state.set_theme(theme).map_err(CommandError::from)
}

/// Verificação completa do catálogo (integridade, HMAC de páginas, chaves
/// estrangeiras, histórico de migrações). Roda fora da thread da interface.
#[tauri::command]
pub async fn verify_catalog(state: State<'_, SharedState>) -> Result<VerifyReport, CommandError> {
    let state = SharedState::clone(&state);
    tauri::async_runtime::spawn_blocking(move || {
        state
            .with_catalog(|cat| {
                let report = cat.verify();
                if let Ok(r) = &report {
                    let _ = cat.record_audit("catalog.verified", r.is_ok(), None);
                }
                report
            })
            .ok_or_else(|| CommandError {
                code: "catalog.not_ready".into(),
                message: "o catálogo ainda não está aberto".into(),
            })?
            .map_err(|e| CommandError {
                code: e.code().into(),
                message: e.to_string(),
            })
    })
    .await
    .map_err(|e| CommandError {
        code: "internal.task_failed".into(),
        message: e.to_string(),
    })?
}

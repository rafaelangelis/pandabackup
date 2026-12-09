//! Comandos Tauri. Entradas são tipadas (serde rejeita valores inválidos
//! antes de chegar aqui); erros voltam com código estável e mensagem em
//! português, sem segredos.

use crate::SharedState;
use crate::bridge::{self, BridgeError, CliRequest};
use crate::state::ConfigDiag;
use panda_config::Theme;
use serde::Serialize;
use serde_json::Value;
use tauri::State;
use tauri::ipc::Channel;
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

impl From<BridgeError> for CommandError {
    fn from(e: BridgeError) -> Self {
        Self {
            code: e.code,
            message: e.message,
        }
    }
}

#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AppInfo {
    pub app_version: String,
    pub debug_build: bool,
    /// Pasta de dados do app (local; exibida só nesta máquina).
    pub data_dir: Option<String>,
    pub log_dir: Option<String>,
    pub config: ConfigDiag,
    /// A CLI está ao lado do app (sem ela, nada funciona).
    pub cli_found: bool,
}

#[tauri::command]
pub fn get_app_info(state: State<'_, SharedState>) -> AppInfo {
    AppInfo {
        app_version: crate::APP_VERSION.into(),
        debug_build: cfg!(debug_assertions),
        data_dir: state
            .dirs
            .as_ref()
            .ok()
            .map(|d| d.root.display().to_string()),
        log_dir: state.log_dir.clone(),
        config: state.config_diag(),
        cli_found: bridge::cli_path().is_ok(),
    }
}

#[tauri::command]
pub fn set_theme(state: State<'_, SharedState>, theme: Theme) -> Result<ConfigDiag, CommandError> {
    state.set_theme(theme).map_err(CommandError::from)
}

/// Resultado de um pedido à CLI.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct CliResult {
    #[ts(type = "unknown")]
    pub data: Value,
    /// Terminou com "problemas encontrados" (verificação, conferência).
    pub problems: bool,
}

/// Roda um pedido da lista fechada ([`CliRequest`]) fora da thread da
/// interface; o progresso chega pelo canal enquanto roda.
#[tauri::command]
pub async fn cli(
    request: CliRequest,
    on_progress: Channel<Value>,
) -> Result<CliResult, CommandError> {
    // Só o nome da operação vai para o log (nunca os campos: senhas).
    let op = request.name();
    let plan = request.plan()?;
    let exe = bridge::cli_path()?;
    let out = tauri::async_runtime::spawn_blocking(move || {
        bridge::run(&exe, plan, |p| {
            let _ = on_progress.send(p);
        })
    })
    .await
    .map_err(|e| CommandError {
        code: "internal.task_failed".into(),
        message: e.to_string(),
    })?;
    match &out {
        Ok(o) => tracing::info!(op, problems = o.problems, "pedido à CLI"),
        Err(e) => tracing::warn!(op, code = %e.code, "pedido à CLI falhou"),
    }
    let out = out?;
    Ok(CliResult {
        data: out.data,
        problems: out.problems,
    })
}

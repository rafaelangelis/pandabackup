//! Aplicativo desktop. Camada fina: inicializa pastas, logs e configuração,
//! e expõe comandos tipados (ADR-009). Tudo o que mexe em catálogo e
//! repositórios passa pela CLI ([`bridge`], Fase 12a). Nenhuma lógica
//! crítica de backup vive aqui (CLAUDE.md §6).

mod admin;
mod bridge;
mod commands;
mod state;

use state::AppState;
use std::sync::Arc;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn run() {
    let (state, log_guard) = state::bootstrap();
    let state = Arc::new(state);

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .invoke_handler(tauri::generate_handler![
            commands::get_app_info,
            commands::set_theme,
            commands::cli,
        ])
        .build(tauri::generate_context!());

    let app = match app {
        Ok(app) => app,
        Err(e) => {
            tracing::error!(error = %e, "falha ao iniciar a interface");
            drop(log_guard);
            std::process::exit(1);
        }
    };

    // O laço de eventos do Tauri encerra o processo ao terminar; por isso a
    // fila de logs é esvaziada no evento Exit.
    let mut log_guard = log_guard;
    app.run(move |_handle, event| {
        if let tauri::RunEvent::Exit = event {
            tracing::info!("aplicativo encerrado");
            drop(log_guard.take());
        }
    });
}

/// Tipo usado pelos comandos para acessar o estado.
pub(crate) type SharedState = Arc<AppState>;

//! Aplicativo desktop. Camada fina: inicializa pastas, logs, configuração e
//! o catálogo, e expõe comandos tipados (ADR-009). Nenhuma lógica crítica de
//! backup vive aqui (CLAUDE.md §6).

mod commands;
mod state;

use state::AppState;
use std::sync::Arc;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn run() {
    let (state, log_guard) = state::bootstrap();
    let state = Arc::new(state);
    let opener = Arc::clone(&state);
    let on_exit = Arc::clone(&state);

    let app = tauri::Builder::default()
        .manage(state)
        .setup(move |_app| {
            // O catálogo abre fora da thread da interface: a janela aparece
            // imediatamente com o estado "abrindo".
            std::thread::Builder::new()
                .name("panda-catalog-open".into())
                .spawn(move || opener.open_catalog())
                .map_err(|e| Box::new(e) as Box<dyn std::error::Error>)?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_diagnostics,
            commands::set_theme,
            commands::verify_catalog,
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

    // O laço de eventos do Tauri encerra o processo ao terminar; por isso o
    // fechamento ordenado acontece no evento Exit: fecha o catálogo (faz o
    // checkpoint do WAL) e esvazia a fila de logs antes de sair.
    let mut log_guard = log_guard;
    app.run(move |_handle, event| {
        if let tauri::RunEvent::Exit = event {
            on_exit.close_catalog();
            tracing::info!("aplicativo encerrado");
            drop(log_guard.take());
        }
    });
}

/// Tipo usado pelos comandos para acessar o estado.
pub(crate) type SharedState = Arc<AppState>;

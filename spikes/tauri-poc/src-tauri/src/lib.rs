//! Spike da Fase 0: prova de build Tauri 2 + Rust + React no Windows (MSVC).
//! Não contém lógica de backup.

use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BuildInfo {
    app_version: &'static str,
    target_os: &'static str,
    target_arch: &'static str,
    debug_build: bool,
}

#[tauri::command]
fn build_info() -> BuildInfo {
    BuildInfo {
        app_version: env!("CARGO_PKG_VERSION"),
        target_os: std::env::consts::OS,
        target_arch: std::env::consts::ARCH,
        debug_build: cfg!(debug_assertions),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![build_info])
        .run(tauri::generate_context!())
        .expect("falha ao iniciar a aplicação Tauri");
}

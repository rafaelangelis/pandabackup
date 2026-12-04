//! Estado do aplicativo e inicialização.

use crate::APP_VERSION;
use panda_catalog::{Catalog, CatalogPaths, OpenReport};
use panda_config::{Config, Theme};
use panda_fs_windows::AppDirs;
use serde::Serialize;
use std::sync::{Mutex, MutexGuard};
use ts_rs::TS;

/// Estado do catálogo exposto à interface.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(tag = "state", rename_all = "camelCase")]
#[ts(export)]
pub enum CatalogDiag {
    Opening,
    #[serde(rename_all = "camelCase")]
    Ready {
        catalog_id: String,
        created_at: String,
        schema_version: u32,
        report: OpenReport,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        code: String,
        message: String,
    },
}

/// Estado da configuração exposto à interface.
#[derive(Debug, Clone, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConfigDiag {
    pub theme: Theme,
    /// `false` quando o arquivo existente é inválido: o app usa padrões em
    /// memória e **não** sobrescreve o arquivo.
    pub writable: bool,
    pub problem: Option<String>,
}

#[derive(Debug)]
pub struct AppState {
    pub dirs: Result<AppDirs, String>,
    config: Mutex<(Config, ConfigDiag)>,
    /// Estado exibido; separado da conexão para que uma verificação longa
    /// não bloqueie a consulta de diagnóstico.
    catalog_diag: Mutex<CatalogDiag>,
    catalog: Mutex<Option<Catalog>>,
    pub log_dir: Option<String>,
}

/// Bloqueia o mutex mesmo se outra thread entrou em pânico segurando-o
/// (o estado guardado continua coerente: só é trocado por inteiro).
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Resolve pastas, carrega configuração e inicia os logs.
pub fn bootstrap() -> (AppState, Option<panda_logging::LogGuard>) {
    let dirs = AppDirs::for_current_user()
        .and_then(|d| d.ensure().map(|()| d))
        .map_err(|e| e.to_string());

    let (config, config_diag) = match &dirs {
        Ok(d) => match panda_config::load(&d.config_file()) {
            Ok(Some(cfg)) => {
                let diag = ConfigDiag {
                    theme: cfg.ui.theme,
                    writable: true,
                    problem: None,
                };
                (cfg, diag)
            }
            Ok(None) => (Config::default(), default_diag(true, None)),
            Err(e) => (Config::default(), default_diag(false, Some(e.to_string()))),
        },
        Err(e) => (
            Config::default(),
            default_diag(
                false,
                Some(format!("pastas do aplicativo indisponíveis: {e}")),
            ),
        ),
    };

    let log_guard = dirs.as_ref().ok().and_then(|d| {
        panda_logging::init(&panda_logging::LogOptions {
            dir: d.logs.clone(),
            file_prefix: "desktop".into(),
            level: to_level(config.logging.level),
            max_files: usize::from(config.logging.max_files),
            also_stderr: cfg!(debug_assertions),
        })
        .ok()
    });
    panda_logging::install_panic_hook();
    tracing::info!(version = APP_VERSION, "aplicativo iniciado");
    if let Some(problem) = &config_diag.problem {
        tracing::warn!(%problem, "configuração inválida; usando padrões em memória sem gravar");
    }

    let catalog_diag = match &dirs {
        Ok(_) => CatalogDiag::Opening,
        Err(e) => CatalogDiag::Failed {
            code: "fs.app_dirs".into(),
            message: e.clone(),
        },
    };
    let log_dir = dirs.as_ref().ok().map(|d| d.logs.display().to_string());
    (
        AppState {
            dirs,
            config: Mutex::new((config, config_diag)),
            catalog_diag: Mutex::new(catalog_diag),
            catalog: Mutex::new(None),
            log_dir,
        },
        log_guard,
    )
}

fn default_diag(writable: bool, problem: Option<String>) -> ConfigDiag {
    ConfigDiag {
        theme: Theme::default(),
        writable,
        problem,
    }
}

fn to_level(l: panda_config::LogLevel) -> panda_logging::Level {
    use panda_config::LogLevel as L;
    match l {
        L::Error => panda_logging::Level::ERROR,
        L::Warn => panda_logging::Level::WARN,
        L::Info => panda_logging::Level::INFO,
        L::Debug => panda_logging::Level::DEBUG,
        L::Trace => panda_logging::Level::TRACE,
    }
}

impl AppState {
    /// Abre (cria/migra) o catálogo. Executado em thread própria.
    pub fn open_catalog(&self) {
        let Ok(dirs) = &self.dirs else {
            return;
        };
        let paths = CatalogPaths::in_dir(&dirs.catalog);
        let diag = match Catalog::open_or_create(&paths, APP_VERSION) {
            Ok((cat, report)) => {
                let info = cat.info().clone();
                *lock(&self.catalog) = Some(cat);
                CatalogDiag::Ready {
                    catalog_id: info.catalog_id,
                    created_at: info.created_at,
                    schema_version: report.schema_version,
                    report,
                }
            }
            Err(e) => {
                tracing::error!(code = e.code(), error = %e, "falha ao abrir o catálogo");
                CatalogDiag::Failed {
                    code: e.code().into(),
                    message: e.to_string(),
                }
            }
        };
        // Publica o estado só depois que a conexão está disponível.
        *lock(&self.catalog_diag) = diag;
    }

    /// Fecha a conexão do catálogo (o SQLite faz checkpoint do WAL ao fechar
    /// a última conexão). Chamado no encerramento do aplicativo.
    pub fn close_catalog(&self) {
        let taken = lock(&self.catalog).take();
        if let Some(cat) = taken {
            match cat.close() {
                Ok(()) => tracing::info!("catálogo fechado"),
                Err(e) => {
                    tracing::error!(code = e.code(), error = %e, "falha ao fechar o catálogo")
                }
            }
        }
    }

    pub fn catalog_diag(&self) -> CatalogDiag {
        lock(&self.catalog_diag).clone()
    }

    pub fn config_diag(&self) -> ConfigDiag {
        lock(&self.config).1.clone()
    }

    /// Executa `f` com o catálogo aberto, se houver.
    pub fn with_catalog<R>(&self, f: impl FnOnce(&Catalog) -> R) -> Option<R> {
        lock(&self.catalog).as_ref().map(f)
    }

    /// Altera o tema e grava a configuração atomicamente. Recusa gravar se o
    /// arquivo existente estava inválido (nunca sobrescreve sem o usuário
    /// corrigir ou decidir).
    pub fn set_theme(&self, theme: Theme) -> Result<ConfigDiag, (String, String)> {
        let dirs = self
            .dirs
            .as_ref()
            .map_err(|e| ("fs.app_dirs".to_owned(), e.clone()))?;
        let mut guard = lock(&self.config);
        if !guard.1.writable {
            return Err((
                "config.read_only".into(),
                "o arquivo de configuração atual é inválido e não será sobrescrito; corrija-o ou remova-o manualmente".into(),
            ));
        }
        let mut next = guard.0.clone();
        next.ui.theme = theme;
        panda_config::save(&dirs.config_file(), &next)
            .map_err(|e| ("config.save_failed".to_owned(), e.to_string()))?;
        guard.0 = next;
        guard.1.theme = theme;
        tracing::info!(?theme, "tema alterado");
        Ok(guard.1.clone())
    }
}

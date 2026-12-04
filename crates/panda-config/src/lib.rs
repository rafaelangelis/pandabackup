//! Configuração do aplicativo em TOML.
//!
//! Regras:
//! - **Nunca contém segredos** (senhas, chaves, tokens): esses ficam em
//!   DPAPI/Credential Manager (SECURITY.md §4).
//! - Versionada (`schema_version`); versão futura é recusada sem sobrescrever.
//! - Campos desconhecidos são erro (evita erro de digitação silencioso).
//! - Arquivo inválido gera erro claro e **não é sobrescrito**: quem chama
//!   decide seguir com padrões em memória, sem gravar.
//! - Gravação atômica (temp → flush → rename).

use serde::{Deserialize, Serialize};
use std::path::Path;
use ts_rs::TS;

pub const CONFIG_SCHEMA_VERSION: u32 = 1;
/// Limite de tamanho do arquivo lido (protege contra arquivo gigante).
pub const MAX_CONFIG_BYTES: u64 = 64 * 1024;
pub const MAX_LOG_FILES_RANGE: std::ops::RangeInclusive<u16> = 1..=365;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub schema_version: u32,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub logging: LoggingConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    #[serde(default)]
    pub theme: Theme,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LoggingConfig {
    #[serde(default)]
    pub level: LogLevel,
    /// Quantos arquivos de log diários manter.
    #[serde(default = "default_max_files")]
    pub max_files: u16,
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: LogLevel::default(),
            max_files: default_max_files(),
        }
    }
}

fn default_max_files() -> u16 {
    14
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    #[default]
    Info,
    Debug,
    Trace,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            ui: UiConfig::default(),
            logging: LoggingConfig::default(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("o arquivo de configuração não é UTF-8 válido")]
    NotUtf8,
    #[error("o arquivo de configuração é inválido: {0}")]
    Parse(String),
    #[error(
        "a configuração foi criada por uma versão mais nova do aplicativo (esquema {found}; esta versão entende até {supported})"
    )]
    NewerSchema { found: u32, supported: u32 },
    #[error("versão de esquema da configuração inválida: {0}")]
    InvalidSchema(u32),
    #[error("valor inválido em {field}: {reason}")]
    InvalidValue { field: &'static str, reason: String },
    #[error(transparent)]
    Fs(#[from] panda_fs_windows::FsError),
}

impl Config {
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.schema_version > CONFIG_SCHEMA_VERSION {
            return Err(ConfigError::NewerSchema {
                found: self.schema_version,
                supported: CONFIG_SCHEMA_VERSION,
            });
        }
        if self.schema_version == 0 {
            return Err(ConfigError::InvalidSchema(0));
        }
        if !MAX_LOG_FILES_RANGE.contains(&self.logging.max_files) {
            return Err(ConfigError::InvalidValue {
                field: "logging.max_files",
                reason: format!(
                    "deve estar entre {} e {}",
                    MAX_LOG_FILES_RANGE.start(),
                    MAX_LOG_FILES_RANGE.end()
                ),
            });
        }
        Ok(())
    }

    pub fn from_toml(text: &str) -> Result<Self, ConfigError> {
        let cfg: Config = toml::from_str(text).map_err(|e| ConfigError::Parse(e.to_string()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn to_toml(&self) -> Result<String, ConfigError> {
        self.validate()?;
        toml::to_string_pretty(self).map_err(|e| ConfigError::Parse(e.to_string()))
    }
}

/// Lê a configuração. `Ok(None)` se o arquivo não existe.
pub fn load(path: &Path) -> Result<Option<Config>, ConfigError> {
    if !path.exists() {
        return Ok(None);
    }
    let bytes = panda_fs_windows::atomic::read_limited(path, MAX_CONFIG_BYTES)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| ConfigError::NotUtf8)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    Config::from_toml(text).map(Some)
}

/// Valida e grava atomicamente.
pub fn save(path: &Path, cfg: &Config) -> Result<(), ConfigError> {
    let text = cfg.to_toml()?;
    let header = "# PANDA BACKUP - configuração. Não coloque senhas ou chaves aqui.\n";
    panda_fs_windows::atomic::write_replace(path, format!("{header}{text}").as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(&dir.path().join("config.toml")).unwrap().is_none());
    }

    #[test]
    fn save_then_load_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        let mut cfg = Config::default();
        cfg.ui.theme = Theme::Dark;
        cfg.logging.level = LogLevel::Debug;
        save(&p, &cfg).unwrap();
        assert_eq!(load(&p).unwrap().unwrap(), cfg);
    }

    #[test]
    fn minimal_file_uses_defaults() {
        let cfg = Config::from_toml("schema_version = 1\n").unwrap();
        assert_eq!(cfg, Config::default());
    }

    #[test]
    fn utf8_bom_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        std::fs::write(&p, "\u{feff}schema_version = 1\n[ui]\ntheme = \"light\"\n").unwrap();
        assert_eq!(load(&p).unwrap().unwrap().ui.theme, Theme::Light);
    }

    #[test]
    fn invalid_files_error_and_are_not_modified() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        type Check = fn(&ConfigError) -> bool;
        let cases: &[(&[u8], Check)] = &[
            (b"schema_version = ", |e| matches!(e, ConfigError::Parse(_))),
            (b"schema_version = 1\nsenha = \"x\"\n", |e| {
                matches!(e, ConfigError::Parse(_))
            }),
            (b"schema_version = 1\n[ui]\ntheme = \"roxo\"\n", |e| {
                matches!(e, ConfigError::Parse(_))
            }),
            (b"schema_version = 7\n", |e| {
                matches!(e, ConfigError::NewerSchema { found: 7, .. })
            }),
            (b"schema_version = 0\n", |e| {
                matches!(e, ConfigError::InvalidSchema(0))
            }),
            (b"schema_version = 1\n[logging]\nmax_files = 0\n", |e| {
                matches!(e, ConfigError::InvalidValue { .. })
            }),
            (b"\xff\xfe\x00lixo", |e| matches!(e, ConfigError::NotUtf8)),
        ];
        for (bytes, check) in cases {
            std::fs::write(&p, bytes).unwrap();
            let err = load(&p).unwrap_err();
            assert!(
                check(&err),
                "caso {:?}: {err:?}",
                String::from_utf8_lossy(bytes)
            );
            assert_eq!(&std::fs::read(&p).unwrap(), bytes, "arquivo foi modificado");
        }
    }

    #[test]
    fn oversized_file_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        let mut big = b"schema_version = 1\n".to_vec();
        big.extend(std::iter::repeat_n(b'#', MAX_CONFIG_BYTES as usize));
        std::fs::write(&p, &big).unwrap();
        assert!(matches!(
            load(&p),
            Err(ConfigError::Fs(panda_fs_windows::FsError::TooLarge { .. }))
        ));
    }

    #[test]
    fn save_refuses_invalid_config() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("config.toml");
        let mut cfg = Config::default();
        cfg.logging.max_files = 0;
        assert!(save(&p, &cfg).is_err());
        assert!(!p.exists());
    }
}

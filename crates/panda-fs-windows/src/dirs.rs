//! Pastas de dados do aplicativo.
//!
//! Padrão: `%LOCALAPPDATA%\PandaBackup\` (dados locais da máquina; não usa
//! o perfil móvel, porque o catálogo é protegido por DPAPI desta máquina).
//!
//! ```text
//! PandaBackup\
//!   catalog\   catálogo SQLCipher, arquivo de chave, backups pré-migração
//!   config\    config.toml
//!   logs\      logs JSON rotativos
//!   keys\      chaves de repositório lembradas (DPAPI; Fase 7)
//! ```
//!
//! A raiz recebe DACL protegida (usuário + SYSTEM), herdada pelas subpastas.

use crate::{FsError, acl, reparse, wide};
use std::path::{Path, PathBuf};

pub const APP_DIR_NAME: &str = "PandaBackup";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppDirs {
    /// Pasta acima da raiz do app, considerada confiável (ex.: %LOCALAPPDATA%).
    base: PathBuf,
    pub root: PathBuf,
    pub catalog: PathBuf,
    pub config: PathBuf,
    pub logs: PathBuf,
    /// Chaves de repositórios lembradas neste computador (DPAPI).
    pub keys: PathBuf,
}

impl AppDirs {
    /// Pastas padrão do usuário atual (`%LOCALAPPDATA%\PandaBackup`).
    pub fn for_current_user() -> Result<Self, FsError> {
        Ok(Self::under(local_app_data()?))
    }

    /// Pastas sob uma base explícita: `<base>\PandaBackup\...`.
    /// Usado por testes e pela opção `--data-dir` da CLI.
    pub fn under(base: impl Into<PathBuf>) -> Self {
        let base = base.into();
        let root = base.join(APP_DIR_NAME);
        Self {
            catalog: root.join("catalog"),
            config: root.join("config"),
            logs: root.join("logs"),
            keys: root.join("keys"),
            root,
            base,
        }
    }

    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }

    /// Cria as pastas que faltarem, recusa reparse points abaixo da base e
    /// aplica a DACL restrita na raiz. Idempotente.
    pub fn ensure(&self) -> Result<(), FsError> {
        if !self.base.is_dir() {
            return Err(FsError::InvalidPath("a pasta base não existe"));
        }
        for dir in [
            &self.root,
            &self.catalog,
            &self.config,
            &self.logs,
            &self.keys,
        ] {
            reparse::ensure_no_reparse_below(&self.base, dir)?;
            match std::fs::create_dir(dir) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if !dir.is_dir() {
                        return Err(FsError::InvalidPath("existe um arquivo no lugar da pasta"));
                    }
                }
                Err(e) => return Err(FsError::io("criar pasta do aplicativo", e)),
            }
            // Recheca após criar (janela entre verificação e criação).
            reparse::ensure_no_reparse_below(&self.base, dir)?;
            if dir == &self.root {
                acl::restrict_to_current_user(&self.root)?;
            }
        }
        Ok(())
    }

    pub fn base(&self) -> &Path {
        &self.base
    }
}

/// `%LOCALAPPDATA%` via `SHGetKnownFolderPath` (não confia na variável de
/// ambiente, que pode ser alterada pelo processo pai).
fn local_app_data() -> Result<PathBuf, FsError> {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData)
}

/// `%ProgramData%` (dados do serviço do agente), sem confiar na variável
/// de ambiente.
pub fn program_data() -> Result<PathBuf, FsError> {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_ProgramData)
}

/// `%ProgramFiles%` (executável do serviço: só administradores gravam).
pub fn program_files() -> Result<PathBuf, FsError> {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_ProgramFiles)
}

/// Pastas do sistema que nunca podem ter as permissões trocadas por uma
/// adoção (revisão R45): Windows, Arquivos de Programas (64 e 32 bits) e
/// ProgramData. As que não existirem nesta máquina ficam de fora.
pub fn system_folders() -> Vec<PathBuf> {
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_ProgramData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_Windows,
    };
    [
        &FOLDERID_Windows,
        &FOLDERID_ProgramFiles,
        &FOLDERID_ProgramFilesX86,
        &FOLDERID_ProgramData,
    ]
    .into_iter()
    .filter_map(|id| known_folder(id).ok())
    .collect()
}

/// A pasta dos perfis (`C:\Users`), sem confiar em variável de ambiente.
pub fn user_profiles() -> Result<PathBuf, FsError> {
    known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_UserProfiles)
}

#[allow(unsafe_code)]
fn known_folder(id: &windows_sys::core::GUID) -> Result<PathBuf, FsError> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};

    let mut out: *mut u16 = std::ptr::null_mut();
    // SAFETY: GUID válido; `out` recebe memória CoTaskMemAlloc.
    let hr =
        unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut out) };
    if hr < 0 || out.is_null() {
        if !out.is_null() {
            // SAFETY: liberar mesmo em falha, conforme a documentação.
            unsafe { CoTaskMemFree(out.cast()) };
        }
        return Err(FsError::Win32 {
            op: "SHGetKnownFolderPath",
            code: hr as u32,
        });
    }
    // SAFETY: string terminada em NUL devolvida pelo sistema.
    let s = unsafe { wide::from_wide_ptr(out) };
    // SAFETY: memória alocada pelo sistema com CoTaskMemAlloc.
    unsafe { CoTaskMemFree(out.cast()) };
    Ok(PathBuf::from(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_app_data_resolves_to_existing_dir() {
        let p = local_app_data().unwrap();
        assert!(p.is_dir(), "{}", p.display());
    }

    #[test]
    fn ensure_creates_tree_with_restricted_acl_and_is_idempotent() {
        let base = tempfile::tempdir().unwrap();
        let dirs = AppDirs::under(base.path());
        dirs.ensure().unwrap();
        dirs.ensure().unwrap();
        for d in [&dirs.root, &dirs.catalog, &dirs.config, &dirs.logs] {
            assert!(d.is_dir());
        }
        let sddl = acl::dacl_sddl(&dirs.catalog).unwrap();
        assert_eq!(sddl.matches("(A;").count(), 2, "{sddl}");
    }

    #[test]
    fn ensure_refuses_junction_in_place_of_app_dir() {
        let base = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let link = base.path().join(APP_DIR_NAME);
        let ok = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(elsewhere.path())
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok);
        let err = AppDirs::under(base.path()).ensure().unwrap_err();
        assert!(matches!(err, FsError::ReparsePoint), "{err:?}");
        // Nada foi criado do outro lado da junction.
        assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    }

    #[test]
    fn ensure_fails_when_base_missing() {
        let base = tempfile::tempdir().unwrap();
        let dirs = AppDirs::under(base.path().join("nao-existe"));
        assert!(dirs.ensure().is_err());
    }
}

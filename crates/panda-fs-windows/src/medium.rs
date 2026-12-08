//! Tipo de mídia de uma pasta: disco fixo, removível ou rede.
//!
//! Decide regras de segurança dos destinos (Fase 9): repositório sem
//! criptografia não vai para a rede; disco removível ausente aparece como
//! "desconectado". Discos USB grandes costumam se apresentar ao Windows
//! como **fixos**, não removíveis: o tipo é o que o Windows informa.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetVolumePathNameW};

/// Tipo de mídia segundo o Windows (`GetDriveTypeW`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Medium {
    /// Disco fixo (inclui muitos discos USB externos).
    Fixed,
    /// Mídia removível (pendrive, cartão).
    Removable,
    /// Pasta de rede (`\\servidor\pasta` ou unidade mapeada).
    Network,
    /// CD/DVD, disco em RAM ou tipo desconhecido.
    Other,
    /// A unidade não existe agora (letra sem disco, disco desconectado).
    Unavailable,
}

impl Medium {
    /// Nome estável (catálogo, JSON).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Removable => "removable",
            Self::Network => "network",
            Self::Other => "other",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Some(match s {
            "fixed" => Self::Fixed,
            "removable" => Self::Removable,
            "network" => Self::Network,
            "other" => Self::Other,
            "unavailable" => Self::Unavailable,
            _ => return None,
        })
    }

    /// Texto para o usuário.
    pub fn label(self) -> &'static str {
        match self {
            Self::Fixed => "disco local",
            Self::Removable => "disco removível",
            Self::Network => "pasta de rede",
            Self::Other => "outra mídia",
            Self::Unavailable => "indisponível",
        }
    }
}

const DRIVE_NO_ROOT_DIR: u32 = 1;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;

fn is_unc(units: &[u16]) -> bool {
    let s: String = String::from_utf16_lossy(&units[..units.len().min(8)]);
    let upper = s.to_ascii_uppercase();
    if upper.starts_with(r"\\?\UNC\") {
        return true;
    }
    // \\servidor\... (mas não \\?\ nem \\.\, que são caminhos locais).
    upper.starts_with(r"\\") && !upper.starts_with(r"\\?\") && !upper.starts_with(r"\\.\")
}

/// Tipo de mídia da pasta `path` (não precisa existir: vale o volume).
///
/// A parte que existe é resolvida antes (links simbólicos e junções acima
/// da pasta): `C:\atalho\copia`, com `C:\atalho` apontando para um
/// compartilhamento, é rede.
pub fn medium_of(path: &Path) -> Medium {
    let resolved = resolved(path);
    let units: Vec<u16> = resolved.as_os_str().encode_wide().collect();
    if is_unc(&units) {
        return Medium::Network;
    }
    let mut input = units;
    input.push(0);
    let mut root = vec![0u16; 32 * 1024];
    // SAFETY: entrada terminada em NUL; saída com o tamanho informado.
    #[allow(unsafe_code)]
    let ok = unsafe { GetVolumePathNameW(input.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
    if ok == 0 {
        return Medium::Unavailable;
    }
    let end = root.iter().position(|&c| c == 0).unwrap_or(root.len());
    root.truncate(end);
    if is_unc(&root) {
        return Medium::Network;
    }
    root.push(0);
    // SAFETY: raiz terminada em NUL (com barra final), como a API pede.
    #[allow(unsafe_code)]
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    match kind {
        DRIVE_FIXED => Medium::Fixed,
        DRIVE_REMOVABLE => Medium::Removable,
        DRIVE_REMOTE => Medium::Network,
        DRIVE_NO_ROOT_DIR => Medium::Unavailable,
        _ => Medium::Other,
    }
}

/// Caminho canônico da parte existente de `path` + o resto; sem nada
/// existente (unidade ausente), o próprio `path`.
fn resolved(path: &Path) -> std::path::PathBuf {
    let mut existing = path.to_path_buf();
    let mut rest = Vec::new();
    loop {
        if std::fs::symlink_metadata(&existing).is_ok() {
            break;
        }
        match (
            existing.file_name().map(std::ffi::OsStr::to_os_string),
            existing.parent(),
        ) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent.to_path_buf();
            }
            _ => return path.to_path_buf(),
        }
    }
    let Ok(mut out) = std::fs::canonicalize(&existing) else {
        return path.to_path_buf();
    };
    for name in rest.into_iter().rev() {
        out.push(name);
    }
    out
}

/// Atalho: o caminho é de rede?
pub fn is_network(path: &Path) -> bool {
    medium_of(path) == Medium::Network
}

#[doc(hidden)]
pub fn unc_for_tests(s: &str) -> bool {
    let units: Vec<u16> = OsStr::new(s).encode_wide().collect();
    is_unc(&units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unc_paths_are_network_and_verbatim_local_paths_are_not() {
        assert!(unc_for_tests(r"\\servidor\pasta"));
        assert!(unc_for_tests(r"\\?\UNC\servidor\pasta"));
        assert!(unc_for_tests(r"\\?\unc\servidor\pasta"));
        assert!(!unc_for_tests(r"\\?\C:\pasta"));
        assert!(!unc_for_tests(r"\\.\C:\pasta"));
        assert!(!unc_for_tests(r"C:\pasta"));
        assert!(!unc_for_tests(r"\pasta"));
    }

    #[test]
    fn local_temp_folder_is_a_fixed_disk_and_unc_is_network() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(medium_of(dir.path()), Medium::Fixed);
        // Não precisa existir: o tipo vem do volume.
        assert_eq!(medium_of(&dir.path().join("nao-existe")), Medium::Fixed);
        assert_eq!(medium_of(Path::new(r"\\localhost\C$\x")), Medium::Network);
        assert!(is_network(Path::new(r"\\servidor-que-nao-existe\pasta")));
    }

    #[test]
    fn a_drive_letter_without_a_disk_is_unavailable() {
        // Procura uma letra livre (sem volume) para o teste.
        let free = ('D'..='Z').rev().map(|c| format!("{c}:\\")).find(|r| {
            std::fs::metadata(r).is_err() && medium_of(Path::new(r)) == Medium::Unavailable
        });
        let Some(root) = free else {
            eprintln!("nenhuma letra de unidade livre nesta máquina; teste sem objeto");
            return;
        };
        assert_eq!(
            medium_of(&Path::new(&root).join("pasta")),
            Medium::Unavailable
        );
    }

    #[test]
    fn names_round_trip() {
        for m in [
            Medium::Fixed,
            Medium::Removable,
            Medium::Network,
            Medium::Other,
            Medium::Unavailable,
        ] {
            assert_eq!(Medium::from_name(m.as_str()), Some(m));
        }
        assert_eq!(Medium::from_name("x"), None);
    }
}

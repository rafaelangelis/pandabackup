//! Identidade de uma pasta: número de série do volume + ID do arquivo.
//!
//! Serve para saber se a pasta monitorada que "voltou" é a mesma de antes
//! (e não outro pendrive com a mesma letra, ou outra pasta criada com o
//! mesmo nome). Não depende do caminho nem da letra da unidade.

use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_READ_ATTRIBUTES, FileIdInfo, GetFileInformationByHandle,
    GetFileInformationByHandleEx,
};

/// Volume (número de série) e arquivo (ID de 128 bits; NTFS usa só 64).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileIdentity {
    pub volume_serial: u64,
    pub file_id: u128,
}

impl FileIdentity {
    /// Forma textual estável, gravada no catálogo: `<volume>:<arquivo>`.
    pub fn to_text(self) -> String {
        format!("{:016x}:{:032x}", self.volume_serial, self.file_id)
    }

    pub fn parse(s: &str) -> Option<Self> {
        let (v, f) = s.split_once(':')?;
        if v.len() != 16 || f.len() != 32 {
            return None;
        }
        Some(Self {
            volume_serial: u64::from_str_radix(v, 16).ok()?,
            file_id: u128::from_str_radix(f, 16).ok()?,
        })
    }
}

/// Identidade do próprio caminho, sem seguir links. Só lê atributos (não
/// conflita com quem tem o arquivo aberto, mesmo sem compartilhar).
pub fn identity_of(path: &Path) -> std::io::Result<FileIdentity> {
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(0x7)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    identity_of_file(&file)
}

/// Identidade de um arquivo já aberto.
pub fn identity_of_file(file: &std::fs::File) -> std::io::Result<FileIdentity> {
    let h = file.as_raw_handle();
    // FileIdInfo: ID de 128 bits (NTFS e ReFS, Windows 8+).
    // SAFETY: estrutura zerada é válida (inteiros e arrays de bytes).
    #[allow(unsafe_code)]
    let mut info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: handle válido enquanto `file` vive; buffer = a estrutura
    // pedida, com o tamanho dela.
    #[allow(unsafe_code)]
    let ok = unsafe {
        GetFileInformationByHandleEx(
            h,
            FileIdInfo,
            (&raw mut info).cast(),
            u32::try_from(size_of::<FILE_ID_INFO>()).unwrap_or(u32::MAX),
        )
    };
    if ok != 0 {
        return Ok(FileIdentity {
            volume_serial: info.VolumeSerialNumber,
            file_id: u128::from_le_bytes(info.FileId.Identifier),
        });
    }
    // Sistemas de arquivos sem FileIdInfo (ex.: FAT): índice de 64 bits.
    // SAFETY: estrutura zerada é válida.
    #[allow(unsafe_code)]
    let mut basic: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: handle válido; ponteiro para a estrutura pedida.
    #[allow(unsafe_code)]
    let ok = unsafe { GetFileInformationByHandle(h, &raw mut basic) };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(FileIdentity {
        volume_serial: u64::from(basic.dwVolumeSerialNumber),
        file_id: (u128::from(basic.nFileIndexHigh) << 32) | u128::from(basic.nFileIndexLow),
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn identity_survives_rename_and_differs_between_folders() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a");
        let b = dir.path().join("b");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let ia = identity_of(&a).unwrap();
        assert_ne!(ia, identity_of(&b).unwrap());
        let moved = dir.path().join("renomeada");
        std::fs::rename(&a, &moved).unwrap();
        assert_eq!(identity_of(&moved).unwrap(), ia);
        // Pasta nova no mesmo lugar: outra identidade.
        std::fs::create_dir(&a).unwrap();
        assert_ne!(identity_of(&a).unwrap(), ia);
        assert_eq!(FileIdentity::parse(&ia.to_text()), Some(ia));
        assert_eq!(FileIdentity::parse("x"), None);
        assert!(identity_of(&dir.path().join("nao-existe")).is_err());
    }
}

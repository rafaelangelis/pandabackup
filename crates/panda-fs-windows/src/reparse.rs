//! Detecção de reparse points (symlinks, junctions, mount points etc.).

use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FileAttributeTagInfo, GetFileInformationByHandleEx,
};

pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// Tag do reparse point do próprio caminho (sem seguir links), ou `None`
/// se não for reparse point. Só lê atributos: não dispara download de
/// arquivos de nuvem.
pub fn reparse_tag(path: &Path) -> std::io::Result<Option<u32>> {
    use std::os::windows::io::AsRawHandle;
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(0x7)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let mut info = FILE_ATTRIBUTE_TAG_INFO {
        FileAttributes: 0,
        ReparseTag: 0,
    };
    // SAFETY: handle válido enquanto `file` vive; o buffer é a estrutura
    // pedida, com o tamanho dela.
    #[allow(unsafe_code)]
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&raw mut info).cast(),
            u32::try_from(size_of::<FILE_ATTRIBUTE_TAG_INFO>()).unwrap_or(u32::MAX),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok((info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0).then_some(info.ReparseTag))
}

/// Tags "substitutas de nome" apontam para outro lugar (symlink, junction,
/// ponto de montagem...): segui-las sairia da pasta escolhida. As demais
/// (nuvem, compactação do Windows, deduplicação) guardam o próprio arquivo.
pub const fn is_name_surrogate(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

/// `Ok(true)` se o próprio caminho (sem seguir links) é um reparse point.
/// `Ok(false)` se não é ou se não existe.
pub fn is_reparse_point(path: &Path) -> std::io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(m) => Ok(m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Falha se o caminho ou qualquer ancestral **existente** for reparse
/// point, exceto ancestrais em `trusted_root` e acima (ex.: o próprio
/// `%LOCALAPPDATA%`, que o usuário pode ter redirecionado de propósito).
pub fn ensure_no_reparse_below(trusted_root: &Path, path: &Path) -> Result<(), crate::FsError> {
    let rel = path
        .strip_prefix(trusted_root)
        .map_err(|_| crate::FsError::InvalidPath("fora da raiz confiável"))?;
    let mut current = trusted_root.to_path_buf();
    for part in rel.components() {
        current.push(part);
        if is_reparse_point(&current)
            .map_err(|e| crate::FsError::io("verificar reparse point", e))?
        {
            return Err(crate::FsError::ReparsePoint);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regular_dir_and_missing_path_are_not_reparse_points() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!is_reparse_point(dir.path()).unwrap());
        assert!(!is_reparse_point(&dir.path().join("nao-existe")).unwrap());
    }

    #[test]
    fn junction_is_detected() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("alvo");
        let link = dir.path().join("link");
        std::fs::create_dir(&target).unwrap();
        // Junction não exige privilégio de administrador (symlink exige).
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .unwrap();
        assert!(status.status.success(), "mklink /J falhou");
        assert!(is_reparse_point(&link).unwrap());
        let tag = reparse_tag(&link).unwrap().unwrap();
        assert_eq!(tag, 0xA000_0003, "IO_REPARSE_TAG_MOUNT_POINT");
        assert!(is_name_surrogate(tag));
        assert_eq!(reparse_tag(&target).unwrap(), None);
        let inner = link.join("sub");
        assert!(matches!(
            ensure_no_reparse_below(dir.path(), &inner),
            Err(crate::FsError::ReparsePoint)
        ));
        ensure_no_reparse_below(dir.path(), &target.join("sub")).unwrap();
    }
}

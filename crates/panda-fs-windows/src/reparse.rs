//! Detecção de reparse points (symlinks, junctions, mount points etc.).

use std::os::windows::fs::MetadataExt;
use std::path::Path;

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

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
        let inner = link.join("sub");
        assert!(matches!(
            ensure_no_reparse_below(dir.path(), &inner),
            Err(crate::FsError::ReparsePoint)
        ));
        ensure_no_reparse_below(dir.path(), &target.join("sub")).unwrap();
    }
}

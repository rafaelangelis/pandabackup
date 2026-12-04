//! Atributos básicos de arquivo (somente leitura, oculto, sistema).

use crate::{FsError, wide};
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_NORMAL, GetFileAttributesW, INVALID_FILE_ATTRIBUTES, SetFileAttributesW,
};

/// Somente leitura | oculto | sistema.
pub const BASIC_MASK: u32 = 0x1 | 0x2 | 0x4;

/// Atributos atuais do caminho (sem seguir links).
pub fn get(path: &Path) -> Result<u32, FsError> {
    let w = wide::path_to_wide(path)?;
    // SAFETY: string UTF-16 terminada em NUL viva durante a chamada.
    #[allow(unsafe_code)]
    let a = unsafe { GetFileAttributesW(w.as_ptr()) };
    if a == INVALID_FILE_ATTRIBUTES {
        return Err(FsError::last_win32("GetFileAttributesW"));
    }
    Ok(a)
}

/// Troca só os bits de [`BASIC_MASK`] pelos de `attrs`; os demais ficam
/// como estão.
pub fn set_basic(path: &Path, attrs: u32) -> Result<(), FsError> {
    let current = get(path)?;
    let mut new = (current & !BASIC_MASK) | (attrs & BASIC_MASK);
    if new == 0 {
        new = FILE_ATTRIBUTE_NORMAL;
    }
    if new == current {
        return Ok(());
    }
    let w = wide::path_to_wide(path)?;
    // SAFETY: string UTF-16 terminada em NUL viva durante a chamada.
    #[allow(unsafe_code)]
    let ok = unsafe { SetFileAttributesW(w.as_ptr(), new) };
    if ok == 0 {
        return Err(FsError::last_win32("SetFileAttributesW"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn basic_bits_are_set_and_cleared_without_touching_others() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("a.txt");
        std::fs::write(&f, b"x").unwrap();
        set_basic(&f, 0x1 | 0x2 | 0x4).unwrap();
        assert_eq!(get(&f).unwrap() & BASIC_MASK, 0x7);
        set_basic(&f, 0x2).unwrap();
        assert_eq!(get(&f).unwrap() & BASIC_MASK, 0x2);
        set_basic(&f, 0).unwrap();
        assert_eq!(get(&f).unwrap() & BASIC_MASK, 0);
        // Pasta: o bit de diretório continua lá.
        set_basic(dir.path(), 0x2).unwrap();
        let a = get(dir.path()).unwrap();
        assert_eq!(a & 0x10, 0x10);
        assert_eq!(a & BASIC_MASK, 0x2);
        set_basic(dir.path(), 0).unwrap();
    }

    #[test]
    fn works_on_paths_longer_than_260_characters() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = dir.path().to_path_buf();
        for i in 0..4 {
            p.push(format!("{i}-{}", "p".repeat(80)));
        }
        std::fs::create_dir_all(&p).unwrap();
        let f = p.join("arquivo.txt");
        std::fs::write(&f, b"x").unwrap();
        assert!(f.as_os_str().len() > 300);
        set_basic(&f, 0x1).unwrap();
        assert_eq!(get(&f).unwrap() & BASIC_MASK, 0x1);
        set_basic(&f, 0).unwrap();
    }
}

//! Escrita atômica e durável de arquivos pequenos (configuração, chaves).
//!
//! Sequência: cria um temporário exclusivo na **mesma pasta** do destino →
//! grava → `FlushFileBuffers` (`sync_all`) → `MoveFileExW` com
//! `MOVEFILE_WRITE_THROUGH`. Em NTFS local o rename é atômico: o destino tem
//! o conteúdo antigo completo ou o novo completo, nunca parcial.
//! (Destinos de rede/nuvem terão protocolo próprio; ver REPOSITORY_FORMAT.md §8.)

use crate::{FsError, reparse, wide};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use windows_sys::Win32::Storage::FileSystem::{
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
};

/// Substitui (ou cria) `dest` atomicamente.
pub fn write_replace(dest: &Path, data: &[u8]) -> Result<(), FsError> {
    write_impl(dest, data, true)
}

/// Cria `dest` atomicamente; falha com [`FsError::AlreadyExists`] se ele já
/// existir (nunca sobrescreve).
pub fn write_new(dest: &Path, data: &[u8]) -> Result<(), FsError> {
    write_impl(dest, data, false)
}

/// Lê um arquivo inteiro recusando arquivos maiores que `limit` bytes e
/// reparse points.
pub fn read_limited(path: &Path, limit: u64) -> Result<Vec<u8>, FsError> {
    if reparse::is_reparse_point(path).map_err(|e| FsError::io("verificar reparse point", e))? {
        return Err(FsError::ReparsePoint);
    }
    let file = std::fs::File::open(path).map_err(|e| FsError::io("abrir arquivo", e))?;
    let len = file
        .metadata()
        .map_err(|e| FsError::io("ler metadados", e))?
        .len();
    if len > limit {
        return Err(FsError::TooLarge { limit });
    }
    let mut buf = Vec::with_capacity(usize::try_from(len).unwrap_or(0));
    // `take` protege também contra crescimento do arquivo durante a leitura.
    file.take(limit + 1)
        .read_to_end(&mut buf)
        .map_err(|e| FsError::io("ler arquivo", e))?;
    if buf.len() as u64 > limit {
        return Err(FsError::TooLarge { limit });
    }
    Ok(buf)
}

/// Renomeia `src` para `dest` na mesma pasta, com write-through, sem nunca
/// sobrescrever `dest` ([`FsError::AlreadyExists`] se existir).
pub fn rename_no_replace(src: &Path, dest: &Path) -> Result<(), FsError> {
    let src_w = wide::path_to_wide(src)?;
    let dst_w = wide::path_to_wide(dest)?;
    // SAFETY: strings UTF-16 terminadas em NUL vivas durante a chamada.
    #[allow(unsafe_code)]
    let ok = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    if ok == 0 {
        return match FsError::last_win32("MoveFileExW") {
            FsError::Win32 { code: 80 | 183, .. } => Err(FsError::AlreadyExists),
            e => Err(e),
        };
    }
    Ok(())
}

/// Renomeia `src` para `dest` **substituindo** `dest` se existir, com
/// write-through (atômico em NTFS local; em rede, conforme o servidor).
pub fn rename_replace(src: &Path, dest: &Path) -> Result<(), FsError> {
    let src_w = wide::path_to_wide(src)?;
    let dst_w = wide::path_to_wide(dest)?;
    // SAFETY: strings UTF-16 terminadas em NUL vivas durante a chamada.
    #[allow(unsafe_code)]
    let ok = unsafe {
        MoveFileExW(
            src_w.as_ptr(),
            dst_w.as_ptr(),
            MOVEFILE_WRITE_THROUGH | MOVEFILE_REPLACE_EXISTING,
        )
    };
    if ok == 0 {
        return Err(FsError::last_win32("MoveFileExW"));
    }
    Ok(())
}

fn write_impl(dest: &Path, data: &[u8], replace: bool) -> Result<(), FsError> {
    let dir = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or(FsError::InvalidPath("destino sem pasta"))?;
    let name = dest
        .file_name()
        .ok_or(FsError::InvalidPath("destino sem nome de arquivo"))?;
    if reparse::is_reparse_point(dest).map_err(|e| FsError::io("verificar reparse point", e))? {
        return Err(FsError::ReparsePoint);
    }
    if !replace && dest.exists() {
        return Err(FsError::AlreadyExists);
    }

    let tmp = TempFile::create(dir, name)?;
    {
        let mut f = &tmp.file;
        f.write_all(data)
            .map_err(|e| FsError::io("gravar temporário", e))?;
        tmp.file
            .sync_all()
            .map_err(|e| FsError::io("flush do temporário", e))?;
    }
    let src_w = wide::path_to_wide(&tmp.path)?;
    let dst_w = wide::path_to_wide(dest)?;
    let mut flags = MOVEFILE_WRITE_THROUGH;
    if replace {
        flags |= MOVEFILE_REPLACE_EXISTING;
    }
    // O handle precisa estar fechado antes do rename.
    let tmp = tmp.close();
    // SAFETY: ambos os ponteiros são strings UTF-16 terminadas em NUL que
    // vivem até o fim da chamada.
    #[allow(unsafe_code)]
    let ok = unsafe { MoveFileExW(src_w.as_ptr(), dst_w.as_ptr(), flags) };
    if ok == 0 {
        let err = FsError::last_win32("MoveFileExW");
        let _ = std::fs::remove_file(&tmp);
        // ERROR_ALREADY_EXISTS (183) / ERROR_FILE_EXISTS (80)
        if let FsError::Win32 { code: 80 | 183, .. } = err {
            return Err(FsError::AlreadyExists);
        }
        return Err(err);
    }
    Ok(())
}

/// Temporário que se remove sozinho se a operação não chegar ao rename.
struct TempFile {
    path: PathBuf,
    file: std::fs::File,
    armed: bool,
}

impl TempFile {
    fn create(dir: &Path, name: &std::ffi::OsStr) -> Result<Self, FsError> {
        let pid = std::process::id();
        for attempt in 0u32..64 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0);
            let mut tmp_name = std::ffi::OsString::from(".");
            tmp_name.push(name);
            tmp_name.push(format!(".{pid}.{nanos:08x}.{attempt}.tmp"));
            let path = dir.join(tmp_name);
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file,
                        armed: true,
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(FsError::io("criar temporário", e)),
            }
        }
        Err(FsError::InvalidPath(
            "não foi possível criar nome temporário único",
        ))
    }

    /// Fecha o handle e devolve o caminho; daqui em diante quem chama
    /// é responsável pelo arquivo.
    fn close(mut self) -> PathBuf {
        self.armed = false;
        let path = std::mem::take(&mut self.path);
        drop(self);
        path
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leftovers(dir: &Path) -> Vec<String> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect()
    }

    #[test]
    fn replace_creates_then_overwrites_without_leftovers() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("config.toml");
        write_replace(&f, b"v1").unwrap();
        write_replace(&f, b"versao 2").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"versao 2");
        assert!(leftovers(dir.path()).is_empty());
    }

    #[test]
    fn write_new_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("catalog.key");
        write_new(&f, b"original").unwrap();
        assert!(matches!(
            write_new(&f, b"outro"),
            Err(FsError::AlreadyExists)
        ));
        assert_eq!(std::fs::read(&f).unwrap(), b"original");
        assert!(leftovers(dir.path()).is_empty());
    }

    #[test]
    fn unicode_and_long_names_work() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir
            .path()
            .join(format!("configuração-ção-日本語-{}.toml", "x".repeat(150)));
        write_replace(&f, "conteúdo".as_bytes()).unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "conteúdo");
    }

    #[test]
    fn read_limited_rejects_large_files() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("grande");
        std::fs::write(&f, vec![b'a'; 101]).unwrap();
        assert!(matches!(
            read_limited(&f, 100),
            Err(FsError::TooLarge { limit: 100 })
        ));
        assert_eq!(read_limited(&f, 101).unwrap().len(), 101);
    }

    #[test]
    fn missing_parent_dir_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("nao-existe").join("x.toml");
        assert!(write_replace(&f, b"x").is_err());
    }
}

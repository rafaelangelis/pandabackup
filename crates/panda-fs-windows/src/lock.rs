//! Lock exclusivo entre processos baseado em arquivo aberto sem
//! compartilhamento (`share_mode(0)`). O Windows libera o lock quando o
//! handle fecha, inclusive se o processo morrer. O arquivo de lock nunca é
//! apagado (apagá-lo abriria uma janela de corrida).

use crate::{FsError, reparse};
use std::fs::{File, OpenOptions};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ERROR_SHARING_VIOLATION: i32 = 32;
const ERROR_LOCK_VIOLATION: i32 = 33;
const ERROR_ACCESS_DENIED: i32 = 5;

#[derive(Debug)]
pub struct FileLock {
    _file: File,
    path: PathBuf,
}

impl FileLock {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("outro processo do PANDA BACKUP está usando o catálogo; tempo de espera esgotado")]
    Timeout,
    #[error(transparent)]
    Fs(#[from] FsError),
}

/// Adquire o lock, tentando até `timeout`.
pub fn acquire(path: &Path, timeout: Duration) -> Result<FileLock, LockError> {
    if reparse::is_reparse_point(path).map_err(|e| FsError::io("verificar reparse point", e))? {
        return Err(FsError::ReparsePoint.into());
    }
    let start = Instant::now();
    let mut wait = Duration::from_millis(10);
    loop {
        match OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(path)
        {
            Ok(file) => {
                return Ok(FileLock {
                    _file: file,
                    path: path.to_path_buf(),
                });
            }
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION | ERROR_ACCESS_DENIED)
                ) =>
            {
                if start.elapsed() >= timeout {
                    return Err(LockError::Timeout);
                }
                std::thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_millis(200));
            }
            Err(e) => return Err(FsError::io("abrir arquivo de lock", e).into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_holder_times_out_until_first_releases() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.lock");
        let first = acquire(&p, Duration::from_secs(1)).unwrap();
        assert!(matches!(
            acquire(&p, Duration::from_millis(100)),
            Err(LockError::Timeout)
        ));
        drop(first);
        acquire(&p, Duration::from_millis(100)).unwrap();
        assert!(p.exists(), "arquivo de lock não deve ser apagado");
    }
}

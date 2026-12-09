//! Destino "pasta": disco local, disco removível ou pasta de rede (SMB),
//! pelo sistema de arquivos do Windows.
//!
//! Gravação de um arquivo novo: temporário em `tmp\<uuid>.panda-envio.tmp`
//! (na pasta de rede, aberto com write-through) → `FlushFileBuffers` →
//! releitura e comparação com o que foi enviado → rename **sem
//! sobrescrever** para o nome final. Em pasta de rede, o rename atômico e
//! o flush dependem do servidor (REPOSITORY_FORMAT.md §8): a releitura
//! confere o que o servidor devolve, mas um NAS que confirma gravações que
//! não fez não é detectado aqui (R54). A releitura pode vir do cache do
//! Windows; a verificação completa do destino (`destino verificar
//! --completo`) relê tudo depois.

use crate::{Entry, Key, Medium, PutOutcome, StorageError, StorageLock, StorageProvider};
use panda_fs_windows::FsError;
use panda_fs_windows::token::{as_client, as_client_io};
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;
use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_WRITE_THROUGH;

/// Sufixo dos temporários do envio: só estes são apagados por
/// [`StorageProvider::clean_temp`].
pub const TEMP_SUFFIX: &str = ".panda-envio.tmp";
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// Códigos Win32 de "disco/rede não está lá agora".
const UNAVAILABLE_CODES: [i32; 15] = [
    15,   // ERROR_INVALID_DRIVE
    21,   // ERROR_NOT_READY
    53,   // ERROR_BAD_NETPATH
    59,   // ERROR_UNEXP_NET_ERR
    64,   // ERROR_NETNAME_DELETED
    67,   // ERROR_BAD_NET_NAME
    121,  // ERROR_SEM_TIMEOUT
    1006, // ERROR_FILE_INVALID (volume desmontado)
    1167, // ERROR_DEVICE_NOT_CONNECTED
    1222, // ERROR_NO_NETWORK
    1231, // ERROR_NETWORK_UNREACHABLE
    1232, // ERROR_HOST_UNREACHABLE
    1236, // ERROR_CONNECTION_ABORTED
    1311, // ERROR_NO_LOGON_SERVERS
    2250, // ERROR_NOT_CONNECTED
];

fn io_err(op: &'static str, e: &std::io::Error) -> StorageError {
    if e.raw_os_error()
        .is_some_and(|c| UNAVAILABLE_CODES.contains(&c))
    {
        StorageError::Unavailable(format!("{op}: {e}"))
    } else {
        StorageError::Io {
            op,
            detail: e.to_string(),
        }
    }
}

fn fs_err(op: &'static str, key: &Key, e: FsError) -> StorageError {
    match e {
        FsError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
            StorageError::NotFound(key.to_string())
        }
        FsError::Io { op, source } => io_err(op, &source),
        FsError::Win32 { code, .. } if UNAVAILABLE_CODES.contains(&(code as i32)) => {
            StorageError::Unavailable(format!("{op}: código Win32 {code}"))
        }
        FsError::ReparsePoint => StorageError::ReparsePoint(key.to_string()),
        FsError::TooLarge { limit } => StorageError::TooLarge(key.to_string(), limit),
        other => StorageError::Io {
            op,
            detail: other.to_string(),
        },
    }
}

#[cfg(feature = "fault-injection")]
pub use crate::PutFault;

#[derive(Debug)]
pub struct FolderProvider {
    root: PathBuf,
    temp_dir: Key,
    #[cfg(feature = "fault-injection")]
    faults: std::sync::Mutex<(Option<PutFault>, u32)>,
}

impl FolderProvider {
    /// Destino na pasta `root`; temporários em `root\<temp_dir>`.
    pub fn new(root: impl Into<PathBuf>, temp_dir: &str) -> Result<Self, StorageError> {
        Ok(Self {
            root: root.into(),
            temp_dir: Key::new(temp_dir)?,
            #[cfg(feature = "fault-injection")]
            faults: std::sync::Mutex::new((None, 0)),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path_of(&self, key: &Key) -> PathBuf {
        let mut p = self.root.clone();
        for seg in key.segments() {
            p.push(seg);
        }
        p
    }

    /// Pastas intermediárias de `key` (criadas se faltarem), recusando
    /// links/junções: um link plantado na cópia desviaria a gravação.
    fn ensure_parent(&self, key: &Key) -> Result<PathBuf, StorageError> {
        let mut dir = self.root.clone();
        let segs: Vec<&str> = key.segments().collect();
        for seg in &segs[..segs.len() - 1] {
            dir.push(seg);
            match std::fs::symlink_metadata(&dir) {
                Ok(m) if is_reparse(&m) => {
                    return Err(StorageError::ReparsePoint(dir.display().to_string()));
                }
                Ok(m) if m.is_dir() => {}
                Ok(_) => {
                    return Err(StorageError::Io {
                        op: "criar pasta no destino",
                        detail: format!("{} existe e não é pasta", dir.display()),
                    });
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    match std::fs::create_dir(&dir) {
                        Ok(()) => {}
                        // Outro envio criou ao mesmo tempo.
                        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(e) => return Err(io_err("criar pasta no destino", &e)),
                    }
                }
                Err(e) => return Err(io_err("ler pasta no destino", &e)),
            }
        }
        let path = self.path_of(key);
        match std::fs::symlink_metadata(&path) {
            Ok(m) if is_reparse(&m) => Err(StorageError::ReparsePoint(key.to_string())),
            _ => Ok(path),
        }
    }

    fn write_through(&self) -> bool {
        Local::medium(self) == Medium::Network
    }

    /// Grava `data` num temporário novo, com flush, e confere relendo.
    fn write_temp(&self, data: &[u8]) -> Result<TempFile, StorageError> {
        let tmp_key = self
            .temp_dir
            .join(&format!("{}{TEMP_SUFFIX}", uuid::Uuid::new_v4()))?;
        let path = self.ensure_parent(&tmp_key)?;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        if self.write_through() {
            opts.custom_flags(FILE_FLAG_WRITE_THROUGH);
        }
        let mut file = opts
            .open(&path)
            .map_err(|e| io_err("criar temporário no destino", &e))?;
        let tmp = TempFile { path, armed: true };
        #[cfg(feature = "fault-injection")]
        let n = self.next_put();
        #[cfg(feature = "fault-injection")]
        if self.fault() == Some(PutFault::DisconnectAt(n)) {
            let _ = file.write_all(&data[..data.len() / 2]);
            let _ = file.sync_all();
            // Como numa queda de conexão: o temporário parcial fica.
            std::mem::forget(tmp);
            return Err(StorageError::Unavailable(
                "falha injetada: conexão interrompida".into(),
            ));
        }
        file.write_all(data)
            .map_err(|e| io_err("gravar no destino", &e))?;
        file.sync_all()
            .map_err(|e| io_err("flush no destino", &e))?;
        drop(file);
        #[cfg(feature = "fault-injection")]
        if self.fault() == Some(PutFault::CorruptAt(n)) {
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .open(&tmp.path)
                .and_then(|mut f| f.write_all(b"X"));
        }
        let back = std::fs::read(&tmp.path).map_err(|e| io_err("reler do destino", &e))?;
        if blake3::hash(&back) != blake3::hash(data) {
            return Err(StorageError::VerifyFailed("temporário".into()));
        }
        Ok(tmp)
    }

    /// Compara com um arquivo que já existe no destino.
    fn compare_existing(
        &self,
        key: &Key,
        path: &Path,
        data: &[u8],
    ) -> Result<Option<PutOutcome>, StorageError> {
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err("ler arquivo no destino", &e)),
            Ok(m) if is_reparse(&m) || !m.is_file() => Err(StorageError::Conflict(key.to_string())),
            Ok(m) if m.len() != data.len() as u64 => Err(StorageError::Conflict(key.to_string())),
            Ok(_) => {
                let have = std::fs::read(path).map_err(|e| io_err("ler arquivo no destino", &e))?;
                if have == data {
                    Ok(Some(PutOutcome::AlreadyIdentical))
                } else {
                    Err(StorageError::Conflict(key.to_string()))
                }
            }
        }
    }

    #[cfg(feature = "fault-injection")]
    fn next_put(&self) -> u32 {
        match self.faults.lock() {
            Ok(mut f) => {
                f.1 += 1;
                f.1
            }
            Err(_) => 0,
        }
    }

    #[cfg(feature = "fault-injection")]
    fn puts_done(&self) -> u32 {
        self.faults.lock().map_or(0, |f| f.1)
    }

    #[cfg(feature = "fault-injection")]
    fn fault(&self) -> Option<PutFault> {
        self.faults.lock().ok().and_then(|f| f.0)
    }

    #[cfg(feature = "fault-injection")]
    fn after_put(&self) {
        if let Ok(f) = self.faults.lock()
            && let (Some(PutFault::CrashAfter(n)), done) = *f
            && done >= n
        {
            std::process::exit(86);
        }
    }
}

fn is_reparse(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Temporário apagado se o envio não chegar ao nome final.
struct TempFile {
    path: PathBuf,
    armed: bool,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if self.armed {
            if panda_fs_windows::netuse::served_by_connection(&self.path) {
                let _ = std::fs::remove_file(&self.path);
            } else {
                let _ = as_client_io(|| std::fs::remove_file(&self.path));
            }
        }
    }
}

impl Local for FolderProvider {
    fn location(&self) -> String {
        self.root.display().to_string()
    }

    fn medium(&self) -> Medium {
        panda_fs_windows::medium::medium_of(&self.root)
    }

    fn check(&self) -> Result<(), StorageError> {
        match std::fs::symlink_metadata(&self.root) {
            Ok(m) if is_reparse(&m) => Err(StorageError::ReparsePoint(Local::location(self))),
            Ok(m) if m.is_dir() => Ok(()),
            Ok(_) => Err(StorageError::RootMissing),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if Local::medium(self) == Medium::Unavailable {
                    Err(StorageError::Unavailable("unidade não encontrada".into()))
                } else {
                    Err(StorageError::RootMissing)
                }
            }
            Err(e) => Err(io_err("abrir pasta do destino", &e)),
        }
    }

    fn create_root(&self) -> Result<(), StorageError> {
        match Local::check(self) {
            Err(StorageError::RootMissing) => {}
            other => return other,
        }
        let parent_ok = self
            .root
            .parent()
            .is_some_and(|p| std::fs::metadata(p).is_ok_and(|m| m.is_dir()));
        if !parent_ok {
            return Err(StorageError::Io {
                op: "criar pasta do destino",
                detail: "a pasta onde ela ficaria não existe".into(),
            });
        }
        std::fs::create_dir(&self.root).map_err(|e| io_err("criar pasta do destino", &e))
    }

    fn lock(&self, key: &Key) -> Result<StorageLock, StorageError> {
        let path = self.ensure_parent(key)?;
        match panda_fs_windows::lock::acquire(&path, LOCK_TIMEOUT) {
            Ok(l) => Ok(Box::new(l)),
            Err(panda_fs_windows::lock::LockError::Timeout) => Err(StorageError::Busy),
            Err(panda_fs_windows::lock::LockError::Fs(e)) => {
                Err(fs_err("reservar destino", key, e))
            }
        }
    }

    fn list(&self, dir: &Key) -> Result<Vec<Entry>, StorageError> {
        list_impl(&self.path_of(dir), |m| m.is_file()).map(|v| {
            v.into_iter()
                .map(|(name, size)| Entry { name, size })
                .collect()
        })
    }

    fn list_root(&self) -> Result<(Vec<Entry>, Vec<String>), StorageError> {
        let files = list_impl(&self.root, |m| m.is_file())?
            .into_iter()
            .map(|(name, size)| Entry { name, size })
            .collect();
        // Links e junções entram como pastas: quem decide se a pasta está
        // vazia precisa vê-los.
        let dirs = list_impl_with_links(&self.root)?;
        Ok((files, dirs))
    }

    fn ensure_dir(&self, dir: &Key) -> Result<(), StorageError> {
        // `ensure_parent` cria as pastas acima do último segmento.
        let probe = dir.join("x")?;
        self.ensure_parent(&probe).map(|_| ())
    }

    fn list_dirs(&self, dir: &Key) -> Result<Vec<String>, StorageError> {
        list_impl(&self.path_of(dir), |m| m.is_dir())
            .map(|v| v.into_iter().map(|(name, _)| name).collect())
    }

    fn head(&self, key: &Key) -> Result<Option<u64>, StorageError> {
        match std::fs::symlink_metadata(self.path_of(key)) {
            Ok(m) if is_reparse(&m) => Err(StorageError::ReparsePoint(key.to_string())),
            Ok(m) if m.is_file() => Ok(Some(m.len())),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err("ler arquivo no destino", &e)),
        }
    }

    fn get(&self, key: &Key, limit: u64) -> Result<Vec<u8>, StorageError> {
        panda_fs_windows::atomic::read_limited(&self.path_of(key), limit)
            .map_err(|e| fs_err("ler arquivo no destino", key, e))
    }

    fn put_new(&self, key: &Key, data: &[u8]) -> Result<PutOutcome, StorageError> {
        let dest = self.ensure_parent(key)?;
        if let Some(outcome) = self.compare_existing(key, &dest, data)? {
            return Ok(outcome);
        }
        let mut tmp = self.write_temp(data)?;
        #[cfg(feature = "fault-injection")]
        let n = self.puts_done();
        #[cfg(feature = "fault-injection")]
        if self.fault() == Some(PutFault::PlantBeforePublish(n)) {
            let mut other = data.to_vec();
            other.push(0xff);
            let _ = std::fs::write(&dest, &other);
        }
        match panda_fs_windows::atomic::rename_no_replace(&tmp.path, &dest) {
            Ok(()) => tmp.armed = false,
            Err(FsError::AlreadyExists) => {
                // Outro envio publicou no meio: vale o que está lá, se igual.
                drop(tmp);
                return self
                    .compare_existing(key, &dest, data)?
                    .ok_or_else(|| StorageError::Conflict(key.to_string()));
            }
            Err(e) => return Err(fs_err("publicar no destino", key, e)),
        }
        #[cfg(feature = "fault-injection")]
        if self.fault() == Some(PutFault::ShrinkAfterPublish(n)) {
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .open(&dest)
                .and_then(|f| f.set_len(0));
        }
        // O nome final aponta para o conteúdo conferido?
        match Local::head(self, key)? {
            Some(n) if n == data.len() as u64 => {}
            _ => return Err(StorageError::VerifyFailed(key.to_string())),
        }
        #[cfg(feature = "fault-injection")]
        self.after_put();
        Ok(PutOutcome::Created)
    }

    fn put_replace(&self, key: &Key, data: &[u8]) -> Result<(), StorageError> {
        let dest = self.ensure_parent(key)?;
        let mut tmp = self.write_temp(data)?;
        panda_fs_windows::atomic::rename_replace(&tmp.path, &dest)
            .map_err(|e| fs_err("substituir no destino", key, e))?;
        tmp.armed = false;
        let back = std::fs::read(&dest).map_err(|e| io_err("reler do destino", &e))?;
        if back != data {
            return Err(StorageError::VerifyFailed(key.to_string()));
        }
        #[cfg(feature = "fault-injection")]
        self.after_put();
        Ok(())
    }

    fn clean_temp(&self) -> Result<u32, StorageError> {
        let dir = self.path_of(&self.temp_dir);
        // Uma junção no lugar de `tmp` levaria a limpeza para fora da cópia.
        if let Ok(m) = std::fs::symlink_metadata(&dir)
            && is_reparse(&m)
        {
            return Err(StorageError::ReparsePoint(self.temp_dir.to_string()));
        }
        let names = list_impl(&dir, |m| m.is_file())?;
        let mut removed = 0;
        for (name, _) in names {
            if !name.ends_with(TEMP_SUFFIX) {
                continue;
            }
            match std::fs::remove_file(dir.join(&name)) {
                Ok(()) => removed += 1,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(io_err("apagar temporário no destino", &e)),
            }
        }
        if removed > 0 {
            tracing::info!(
                removed,
                "temporários de envio interrompido apagados no destino"
            );
        }
        Ok(removed)
    }

    fn marker_seen(&self, name: &str, ancestors: bool) -> Result<Option<usize>, StorageError> {
        let places: Vec<&Path> = if ancestors {
            self.root
                .ancestors()
                .filter(|a| !a.as_os_str().is_empty())
                .collect()
        } else {
            vec![self.root.as_path()]
        };
        let tmp = self.temp_dir.as_str();
        Ok(places
            .iter()
            .position(|p| std::fs::symlink_metadata(p.join(tmp).join(name)).is_ok()))
    }

    #[cfg(feature = "fault-injection")]
    fn set_fault(&self, fault: Option<PutFault>) {
        if let Ok(mut f) = self.faults.lock() {
            *f = (fault, 0);
        }
    }
}

/// Pastas e links (de qualquer tipo) de `dir`. Pasta inexistente → vazio.
fn list_impl_with_links(dir: &Path) -> Result<Vec<String>, StorageError> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_err("listar pasta no destino", &e)),
    };
    let mut out = Vec::new();
    for entry in rd {
        let entry = entry.map_err(|e| io_err("listar pasta no destino", &e))?;
        let m = std::fs::symlink_metadata(entry.path())
            .map_err(|e| io_err("ler item no destino", &e))?;
        if is_reparse(&m) || m.is_dir() {
            out.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    out.sort();
    Ok(out)
}

/// Nomes (e tamanhos) dos itens de `dir` aceitos por `keep`, sem seguir
/// links. Pasta inexistente → vazio.
fn list_impl(
    dir: &Path,
    keep: impl Fn(&std::fs::Metadata) -> bool,
) -> Result<Vec<(String, u64)>, StorageError> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(io_err("listar pasta no destino", &e)),
    };
    let mut out = Vec::new();
    for entry in rd {
        let entry = entry.map_err(|e| io_err("listar pasta no destino", &e))?;
        let m = std::fs::symlink_metadata(entry.path())
            .map_err(|e| io_err("ler item no destino", &e))?;
        if is_reparse(&m) || !keep(&m) {
            continue;
        }
        out.push((entry.file_name().to_string_lossy().into_owned(), m.len()));
    }
    out.sort();
    Ok(out)
}

/// As operações de verdade na pasta. A pasta de destino é do usuário: no
/// serviço do agente, tudo nela é feito **como o usuário que pediu**
/// ([`as_client`]) — o serviço não grava onde ele não poderia, e lê a
/// cópia com os direitos dele.
trait Local {
    fn location(&self) -> String;
    fn medium(&self) -> Medium;
    fn check(&self) -> Result<(), StorageError>;
    fn create_root(&self) -> Result<(), StorageError>;
    fn lock(&self, key: &Key) -> Result<StorageLock, StorageError>;
    fn list(&self, dir: &Key) -> Result<Vec<Entry>, StorageError>;
    fn list_root(&self) -> Result<(Vec<Entry>, Vec<String>), StorageError>;
    fn ensure_dir(&self, dir: &Key) -> Result<(), StorageError>;
    fn list_dirs(&self, dir: &Key) -> Result<Vec<String>, StorageError>;
    fn head(&self, key: &Key) -> Result<Option<u64>, StorageError>;
    fn get(&self, key: &Key, limit: u64) -> Result<Vec<u8>, StorageError>;
    fn put_new(&self, key: &Key, data: &[u8]) -> Result<PutOutcome, StorageError>;
    fn put_replace(&self, key: &Key, data: &[u8]) -> Result<(), StorageError>;
    fn clean_temp(&self) -> Result<u32, StorageError>;
    fn marker_seen(&self, name: &str, ancestors: bool) -> Result<Option<usize>, StorageError>;
    #[cfg(feature = "fault-injection")]
    fn set_fault(&self, fault: Option<PutFault>);
}

/// Como o usuário que pediu; numa pasta de rede conectada pelo serviço com
/// o usuário cadastrado pelo administrador (Agente B2), como o serviço: a
/// identidade do dono não chega à rede.
fn as_user<T>(root: &Path, f: impl FnOnce() -> Result<T, StorageError>) -> Result<T, StorageError> {
    if panda_fs_windows::netuse::served_by_connection(root) {
        return f();
    }
    as_client(|e| io_err("agir como o usuário", &e), f)
}

impl StorageProvider for FolderProvider {
    fn location(&self) -> String {
        Local::location(self)
    }
    fn medium(&self) -> Medium {
        if panda_fs_windows::netuse::served_by_connection(&self.root) {
            return Local::medium(self);
        }
        as_client_io(|| Ok(Local::medium(self))).unwrap_or(Medium::Other)
    }
    fn check(&self) -> Result<(), StorageError> {
        as_user(&self.root, || Local::check(self))
    }
    fn create_root(&self) -> Result<(), StorageError> {
        as_user(&self.root, || Local::create_root(self))
    }
    fn lock(&self, key: &Key) -> Result<StorageLock, StorageError> {
        as_user(&self.root, || Local::lock(self, key))
    }
    fn list(&self, dir: &Key) -> Result<Vec<Entry>, StorageError> {
        as_user(&self.root, || Local::list(self, dir))
    }
    fn list_root(&self) -> Result<(Vec<Entry>, Vec<String>), StorageError> {
        as_user(&self.root, || Local::list_root(self))
    }
    fn ensure_dir(&self, dir: &Key) -> Result<(), StorageError> {
        as_user(&self.root, || Local::ensure_dir(self, dir))
    }
    fn list_dirs(&self, dir: &Key) -> Result<Vec<String>, StorageError> {
        as_user(&self.root, || Local::list_dirs(self, dir))
    }
    fn head(&self, key: &Key) -> Result<Option<u64>, StorageError> {
        as_user(&self.root, || Local::head(self, key))
    }
    fn get(&self, key: &Key, limit: u64) -> Result<Vec<u8>, StorageError> {
        as_user(&self.root, || Local::get(self, key, limit))
    }
    fn put_new(&self, key: &Key, data: &[u8]) -> Result<PutOutcome, StorageError> {
        as_user(&self.root, || Local::put_new(self, key, data))
    }
    fn put_replace(&self, key: &Key, data: &[u8]) -> Result<(), StorageError> {
        as_user(&self.root, || Local::put_replace(self, key, data))
    }
    fn clean_temp(&self) -> Result<u32, StorageError> {
        as_user(&self.root, || Local::clean_temp(self))
    }
    fn marker_seen(&self, name: &str, ancestors: bool) -> Result<Option<usize>, StorageError> {
        as_user(&self.root, || Local::marker_seen(self, name, ancestors))
    }
    #[cfg(feature = "fault-injection")]
    fn set_fault(&self, fault: Option<PutFault>) {
        Local::set_fault(self, fault)
    }
}

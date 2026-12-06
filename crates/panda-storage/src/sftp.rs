//! Destino SFTP (Fase 9b, ADR-020): um servidor SSH (OpenSSH no Linux, num
//! NAS ou no Windows).
//!
//! Mesmas regras da pasta (ver o [módulo raiz](crate)):
//!
//! - arquivo novo: temporário `tmp/<uuid>.panda-envio.tmp` criado com
//!   exclusividade → `fsync@openssh.com` no servidor → releitura e
//!   comparação (BLAKE3) → `rename` do protocolo para o nome final, que
//!   **não sobrescreve** (no OpenSSH, `link` + `unlink`) → tamanho do nome
//!   final conferido;
//! - fatias de chave: substituídas com `posix-rename@openssh.com` (troca
//!   atômica) e relidas.
//!
//! Ao conectar, o servidor precisa oferecer as duas extensões; o cadastro
//! testa de verdade (ver [`SftpProvider::check_capabilities`]). Como na
//! pasta de rede, um servidor que confirma gravações que não fez não é
//! detectado na hora (R54); `destino verificar` relê tudo depois.
//!
//! - **Chave do servidor**: conferida pela impressão digital SHA256
//!   confirmada no cadastro. Diferente → recusa antes de autenticar (pode
//!   ser outro servidor se passando pelo verdadeiro).
//! - **Autenticação**: chave SSH (com ou sem frase) ou senha. Os segredos
//!   chegam aqui já carregados e nunca entram em mensagens nem em logs.
//! - **Queda**: cada pedido tem prazo e o SSH manda sinais de vida; conexão
//!   perdida = destino indisponível, e o próximo envio retoma. Depois de
//!   uma queda este objeto não reconecta (o envio termina e é refeito).
//! - **Reserva**: arquivo com prazo renovado (ver [`SftpProvider`]
//!   `lock`).
//!
//! O cliente SSH (russh) é assíncrono; este módulo tem um runtime próprio
//! e oferece a mesma interface síncrona da pasta. Não chamar de dentro de
//! um runtime tokio (o aplicativo chama o motor em threads comuns).

use crate::folder::TEMP_SUFFIX;
use crate::{Entry, Key, Medium, PutOutcome, StorageError, StorageLock, StorageProvider};
use russh::client;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate, load_secret_key};
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::client::{RawSftpSession, SftpSession};
use russh_sftp::protocol::{FileAttributes, OpenFlags, StatusCode};
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use zeroize::Zeroizing;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
/// Prazo de resposta de cada pedido SFTP (um `fsync` de arquivo grande num
/// disco lento cabe com folga).
const REQUEST_TIMEOUT_SECS: u64 = 60;
/// Sinal de vida do SSH: 4 sem resposta (~1 min) = conexão perdida, mesmo
/// quando a rede some sem avisar.
const KEEPALIVE: Duration = Duration::from_secs(15);
const KEEPALIVE_MAX: usize = 4;
const CLOSE_TIMEOUT: Duration = Duration::from_secs(10);

/// Prazos da conexão (os testes usam prazos curtos para simular quedas
/// sem esperar).
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub connect: Duration,
    /// Prazo de resposta de cada pedido SFTP.
    pub request_secs: u64,
    pub keepalive: Duration,
    pub keepalive_max: usize,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            connect: CONNECT_TIMEOUT,
            request_secs: REQUEST_TIMEOUT_SECS,
            keepalive: KEEPALIVE,
            keepalive_max: KEEPALIVE_MAX,
        }
    }
}
/// Reserva: renovada a cada 30 s; abandonada depois de 10 min sem renovar.
pub const LEASE_RENEW: Duration = Duration::from_secs(30);
pub const LEASE_STALE: Duration = Duration::from_secs(600);
const LEASE_MAGIC: &str = "PANDA BACKUP reserva v1";
const FSYNC_EXT: &str = "fsync@openssh.com";
const POSIX_RENAME_EXT: &str = "posix-rename@openssh.com";

/// Onde fica a cópia: `usuario@servidor[:porta]/caminho`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SftpTarget {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// Caminho absoluto no servidor (`/srv/backup/panda`; no OpenSSH do
    /// Windows, `/C:/Backup/Panda`), sem barra no fim.
    pub root: String,
}

fn bad_location(why: &str) -> StorageError {
    StorageError::InvalidLocation(format!("{why} (formato: usuario@servidor[:porta]/caminho)"))
}

impl SftpTarget {
    /// Lê `usuario@servidor[:porta]/caminho` (aceita `sftp://` na frente e
    /// IPv6 entre colchetes).
    pub fn parse(s: &str) -> Result<Self, StorageError> {
        let s = s.strip_prefix("sftp://").unwrap_or(s);
        let (user, rest) = s
            .split_once('@')
            .ok_or_else(|| bad_location("falta o usuário"))?;
        let slash = rest
            .find('/')
            .ok_or_else(|| bad_location("falta o caminho no servidor"))?;
        let (hostport, root) = rest.split_at(slash);
        let port_of = |p: &str| {
            p.parse::<u16>()
                .ok()
                .filter(|p| *p != 0)
                .ok_or_else(|| bad_location("porta inválida"))
        };
        let (host, port) = if let Some(h) = hostport.strip_prefix('[') {
            let (h, after) = h
                .split_once(']')
                .ok_or_else(|| bad_location("endereço IPv6 sem \"]\""))?;
            let port = match after {
                "" => 22,
                p => port_of(
                    p.strip_prefix(':')
                        .ok_or_else(|| bad_location("porta inválida"))?,
                )?,
            };
            (h, port)
        } else {
            match hostport.split_once(':') {
                Some((h, p)) => (h, port_of(p)?),
                None => (hostport, 22),
            }
        };
        Self::new(user, host, port, root)
    }

    pub fn new(user: &str, host: &str, port: u16, root: &str) -> Result<Self, StorageError> {
        let user_ok = !user.is_empty()
            && user.len() <= 64
            && user
                .chars()
                .all(|c| !c.is_control() && !c.is_whitespace() && !"@:/\\".contains(c));
        if !user_ok {
            return Err(bad_location("usuário inválido"));
        }
        let host_ok = !host.is_empty()
            && host.len() <= 253
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c));
        if !host_ok {
            return Err(bad_location("nome do servidor inválido"));
        }
        if port == 0 {
            return Err(bad_location("porta inválida"));
        }
        let root = if root.len() > 1 {
            root.trim_end_matches('/')
        } else {
            root
        };
        let segments: Vec<&str> = root.split('/').skip(1).collect();
        let root_ok = root.starts_with('/')
            && root.len() <= 1024
            && !segments.is_empty()
            && segments
                .iter()
                .all(|s| !s.is_empty() && *s != "." && *s != "..")
            && root.chars().all(|c| !c.is_control() && c != '\\');
        if !root_ok {
            return Err(bad_location(
                "caminho no servidor inválido: precisa ser absoluto (começar com /), sem . nem .., e não pode ser a raiz /",
            ));
        }
        Ok(Self {
            user: user.to_owned(),
            host: host.to_owned(),
            port,
            root: root.to_owned(),
        })
    }

    /// Forma registrada: `sftp://usuario@servidor:porta/caminho`.
    pub fn location(&self) -> String {
        format!(
            "sftp://{}@{}:{}{}",
            self.user,
            self.host_for_display(),
            self.port,
            self.root
        )
    }

    fn host_for_display(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        }
    }

    fn address(&self) -> String {
        format!("{}:{}", self.host_for_display(), self.port)
    }

    fn path_of(&self, key: &Key) -> String {
        format!("{}/{}", self.root, key)
    }
}

/// Chave pública apresentada pelo servidor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKey {
    /// Ex.: `ssh-ed25519`.
    pub algorithm: String,
    /// `SHA256:<base64>` (a forma que o `ssh-keygen -lf` mostra).
    pub fingerprint: String,
}

impl HostKey {
    /// A impressão digital informada pelo usuário é esta? Aceita com ou sem
    /// o prefixo `SHA256:`; o resto é comparado exatamente.
    pub fn matches(&self, given: &str) -> bool {
        let given = given.trim();
        let given = given.strip_prefix("SHA256:").unwrap_or(given);
        self.fingerprint.strip_prefix("SHA256:") == Some(given)
    }
}

/// Como entrar no servidor. Os segredos ficam em memória que é zerada ao
/// liberar e não aparecem no `Debug`.
#[derive(Clone)]
pub enum SftpAuth {
    /// Chave SSH privada (arquivo OpenSSH/PEM), com a frase se tiver.
    Key {
        path: PathBuf,
        passphrase: Option<Zeroizing<String>>,
    },
    Password(Zeroizing<String>),
}

impl fmt::Debug for SftpAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key { path, passphrase } => f
                .debug_struct("Key")
                .field("path", path)
                .field("passphrase", &passphrase.as_ref().map(|_| "[REDACTED]"))
                .finish(),
            Self::Password(_) => f.write_str("Password([REDACTED])"),
        }
    }
}

/// Confere a chave do servidor durante o aperto de mão.
struct Handler {
    /// `None`: só lendo a chave (nada de autenticação depois).
    expected: Option<String>,
    seen: Arc<Mutex<Option<HostKey>>>,
}

impl client::Handler for Handler {
    type Error = russh::Error;

    async fn check_server_key(&mut self, k: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        // Certificados SSH (assinados por uma autoridade) não são aceitos:
        // a confiança aqui é a impressão digital confirmada pelo usuário.
        let PublicKeyOrCertificate::PublicKey { key, .. } = k else {
            return Ok(false);
        };
        let hk = HostKey {
            algorithm: key.algorithm().to_string(),
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        };
        let ok = self.expected.as_deref().is_none_or(|e| e == hk.fingerprint);
        if let Ok(mut s) = self.seen.lock() {
            *s = Some(hk);
        }
        Ok(ok)
    }
}

fn runtime() -> Result<Arc<tokio::runtime::Runtime>, StorageError> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .thread_name("panda-sftp")
        .enable_all()
        .build()
        .map(Arc::new)
        .map_err(|e| StorageError::Io {
            op: "preparar conexão SFTP",
            detail: e.to_string(),
        })
}

fn ssh_err(target: &SftpTarget, e: &russh::Error) -> StorageError {
    match e {
        russh::Error::IO(_)
        | russh::Error::Disconnect
        | russh::Error::ConnectionTimeout
        | russh::Error::KeepaliveTimeout
        | russh::Error::InactivityTimeout
        | russh::Error::SendError
        | russh::Error::Elapsed(_)
        | russh::Error::HUP => StorageError::Unavailable(format!("{}: {e}", target.address())),
        other => StorageError::Io {
            op: "conexão SSH",
            detail: format!("{}: {other}", target.address()),
        },
    }
}

/// Aperto de mão SSH com conferência da chave do servidor.
async fn handshake(
    target: &SftpTarget,
    expected: Option<&str>,
    t: Timeouts,
) -> Result<(client::Handle<Handler>, HostKey), StorageError> {
    let cfg = Arc::new(client::Config {
        keepalive_interval: Some(t.keepalive),
        keepalive_max: t.keepalive_max,
        inactivity_timeout: None,
        nodelay: true,
        ..Default::default()
    });
    let seen = Arc::new(Mutex::new(None));
    let handler = Handler {
        expected: expected.map(str::to_owned),
        seen: seen.clone(),
    };
    let r = tokio::time::timeout(
        t.connect,
        client::connect(cfg, (target.host.as_str(), target.port), handler),
    )
    .await;
    let seen = seen.lock().ok().and_then(|s| s.clone());
    match (r, seen) {
        (Err(_), _) => Err(StorageError::Unavailable(format!(
            "{}: sem resposta em {} s",
            target.address(),
            t.connect.as_secs()
        ))),
        (Ok(Ok(handle)), Some(hk)) => Ok((handle, hk)),
        (Ok(Ok(_)), None) => Err(StorageError::Io {
            op: "conexão SSH",
            detail: "o servidor não apresentou chave".into(),
        }),
        (Ok(Err(e)), seen) => match (seen, expected) {
            (Some(found), Some(exp)) if found.fingerprint != exp => {
                Err(StorageError::HostKeyMismatch {
                    expected: exp.to_owned(),
                    found: found.fingerprint,
                })
            }
            (None, _) if matches!(e, russh::Error::UnknownKey) => Err(StorageError::Unsupported(
                "o servidor apresentou um certificado SSH; só chave pública com impressão digital confirmada é aceita".into(),
            )),
            _ => Err(ssh_err(target, &e)),
        },
    }
}

async fn authenticate(
    handle: &mut client::Handle<Handler>,
    target: &SftpTarget,
    auth: &SftpAuth,
) -> Result<(), StorageError> {
    let result = match auth {
        SftpAuth::Password(pw) => {
            handle
                .authenticate_password(target.user.as_str(), pw.as_str())
                .await
        }
        SftpAuth::Key { path, passphrase } => {
            let key =
                load_secret_key(path, passphrase.as_ref().map(|p| p.as_str())).map_err(|e| {
                    StorageError::AuthFailed(format!(
                        "chave SSH {} ilegível, de tipo não suportado (use ed25519) ou frase incorreta ({e})",
                        path.display()
                    ))
                })?;
            let hash = handle
                .best_supported_rsa_hash()
                .await
                .map_err(|e| ssh_err(target, &e))?
                .flatten();
            handle
                .authenticate_publickey(
                    target.user.as_str(),
                    PrivateKeyWithHashAlg::new(Arc::new(key), hash),
                )
                .await
        }
    };
    match result {
        Ok(r) if r.success() => Ok(()),
        Ok(_) => Err(StorageError::AuthFailed(format!(
            "o servidor recusou o usuário \"{}\" com {}",
            target.user,
            match auth {
                SftpAuth::Password(_) => "esta senha",
                SftpAuth::Key { .. } => "esta chave",
            }
        ))),
        Err(e) => Err(ssh_err(target, &e)),
    }
}

/// O servidor oferece as extensões de que a gravação segura depende? A
/// biblioteca ignora em silêncio um `fsync` sem suporte, então a conferência
/// é feita aqui, num canal à parte, pela lista que o servidor anuncia.
async fn check_extensions(
    handle: &client::Handle<Handler>,
    target: &SftpTarget,
) -> Result<(), StorageError> {
    let ch = handle
        .channel_open_session()
        .await
        .map_err(|e| ssh_err(target, &e))?;
    ch.request_subsystem(true, "sftp")
        .await
        .map_err(|e| ssh_err(target, &e))?;
    let raw = RawSftpSession::new(ch.into_stream());
    let version = raw.init().await.map_err(|e| StorageError::Io {
        op: "iniciar SFTP",
        detail: e.to_string(),
    })?;
    let missing: Vec<&str> = [FSYNC_EXT, POSIX_RENAME_EXT]
        .into_iter()
        .filter(|ext| version.extensions.get(*ext).is_none_or(|v| v != "1"))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(StorageError::Unsupported(format!(
            "o servidor SFTP não oferece {}; sem isso não dá para garantir que o arquivo chegou ao disco nem trocar as chaves de uma vez (OpenSSH oferece)",
            missing.join(" nem ")
        )))
    }
}

/// A chave SSH do arquivo `path` é protegida por frase? (Para o aplicativo
/// pedir a frase no cadastro.) Arquivo ilegível ou que não é chave: erro.
pub fn key_needs_passphrase(path: &Path) -> Result<bool, StorageError> {
    match load_secret_key(path, None) {
        Ok(_) => Ok(false),
        Err(russh::keys::Error::KeyIsEncrypted) => Ok(true),
        Err(e) => Err(StorageError::AuthFailed(format!(
            "chave SSH {} ilegível ({e})",
            path.display()
        ))),
    }
}

/// Só lê a chave do servidor (para o usuário confirmar no cadastro). Nada
/// de autenticação: nenhum segredo é enviado.
pub fn probe_host_key(target: &SftpTarget) -> Result<HostKey, StorageError> {
    let rt = runtime()?;
    rt.block_on(async {
        let (handle, hk) = handshake(target, None, Timeouts::default()).await?;
        let _ = tokio::time::timeout(
            CLOSE_TIMEOUT,
            handle.disconnect(russh::Disconnect::ByApplication, "", "pt-BR"),
        )
        .await;
        Ok(hk)
    })
}

struct Conn {
    sftp: SftpSession,
    ssh: client::Handle<Handler>,
    /// Conexão perdida (pedido sem resposta, canal fechado): tudo daqui em
    /// diante falha como indisponível.
    broken: AtomicBool,
    /// A reserva foi perdida (outro processo assumiu ou a renovação
    /// falhou): nada mais é publicado.
    lease_lost: AtomicBool,
    /// Reserva atual (caminho, conteúdo), para conferir na hora antes de
    /// substituir arquivos.
    lease: Mutex<Option<(String, String)>>,
}

/// Destino SFTP conectado e autenticado.
pub struct SftpProvider {
    target: SftpTarget,
    host_key: HostKey,
    temp_dir: Key,
    rt: Arc<tokio::runtime::Runtime>,
    conn: Arc<Conn>,
    lease: (Duration, Duration),
    /// Pastas da cópia já conferidas nesta conexão (não são links).
    plain_dirs: Mutex<std::collections::HashSet<String>>,
    #[cfg(feature = "fault-injection")]
    faults: Mutex<(Option<crate::PutFault>, u32)>,
}

impl fmt::Debug for SftpProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SftpProvider")
            .field("location", &self.target.location())
            .field("host_key", &self.host_key)
            .finish_non_exhaustive()
    }
}

impl Drop for SftpProvider {
    fn drop(&mut self) {
        let ssh = &self.conn.ssh;
        // O prazo é criado dentro do runtime (fora dele não há relógio).
        self.rt.block_on(async {
            let _ = tokio::time::timeout(
                CLOSE_TIMEOUT,
                ssh.disconnect(russh::Disconnect::ByApplication, "", "pt-BR"),
            )
            .await;
        });
    }
}

fn is_missing(e: &SftpError) -> bool {
    matches!(e, SftpError::Status(s) if s.status_code == StatusCode::NoSuchFile)
}

/// Erro de leitura/gravação de arquivo remoto. A biblioteca embrulha o
/// erro do protocolo num `io::Error`; recuperá-lo mantém a diferença entre
/// "prazo esgotado" (conexão perdida) e erro do servidor.
fn io_to_sftp(e: &std::io::Error) -> SftpError {
    if let Some(inner) = e.get_ref().and_then(|i| i.downcast_ref::<SftpError>()) {
        return inner.clone();
    }
    if e.kind() == std::io::ErrorKind::TimedOut {
        return SftpError::Timeout;
    }
    SftpError::IO(e.to_string())
}

/// Reservas ativas neste processo (identificador de cada uma).
static ACTIVE_LEASES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Conteúdo do arquivo de reserva: identificador único, computador (nome
/// e identificador da instalação do Windows) e processo (para reconhecer
/// uma reserva deixada por um processo deste computador que já terminou).
fn lease_content(id: &str) -> String {
    format!(
        "{LEASE_MAGIC}\n{id}\n{}\n{}\n{}\n",
        panda_fs_windows::process::computer_name().unwrap_or_default(),
        panda_fs_windows::process::machine_id().unwrap_or_default(),
        std::process::id()
    )
}

/// A reserva `content` é deste computador e o dono já não a segura (o
/// processo terminou, ou é este processo e ela já foi liberada, por
/// exemplo depois de uma queda de conexão)? De outro computador não dá
/// para saber: vale o prazo.
fn owner_gone(content: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(content) else {
        return false;
    };
    let lines: Vec<&str> = text.lines().collect();
    let [magic, id, computer, machine, pid] = lines.as_slice() else {
        return false;
    };
    let (Some(here), Some(here_id)) = (
        panda_fs_windows::process::computer_name(),
        panda_fs_windows::process::machine_id(),
    ) else {
        return false;
    };
    if *magic != LEASE_MAGIC
        || !computer.eq_ignore_ascii_case(&here)
        || !machine.eq_ignore_ascii_case(&here_id)
    {
        return false;
    }
    let Ok(pid) = pid.parse::<u32>() else {
        return false;
    };
    if pid == std::process::id() {
        return !ACTIVE_LEASES
            .lock()
            .is_ok_and(|a| a.iter().any(|x| x == id));
    }
    !panda_fs_windows::process::is_running(pid)
}

async fn read_small(sftp: &SftpSession, path: &str, limit: u64) -> Result<Vec<u8>, SftpError> {
    let file = sftp.open(path).await?;
    let mut out = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut out)
        .await
        .map_err(|e| io_to_sftp(&e))?;
    Ok(out)
}

async fn write_exclusive(sftp: &SftpSession, path: &str, data: &[u8]) -> Result<(), SftpError> {
    let mut f = sftp
        .open_with_flags(
            path,
            OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
        )
        .await?;
    f.write_all(data).await.map_err(|e| io_to_sftp(&e))?;
    f.flush().await.map_err(|e| io_to_sftp(&e))?;
    // `fsync@openssh.com`: conferido em `check_extensions` ao conectar.
    f.sync_all().await?;
    f.shutdown().await.map_err(|e| io_to_sftp(&e))?;
    Ok(())
}

/// Hora do servidor: data de modificação de um arquivo recém-criado em
/// `probe_dir` (apagado em seguida).
async fn server_time(sftp: &SftpSession, probe_dir: &str) -> Result<u32, SftpError> {
    let probe = format!("{probe_dir}/{}{TEMP_SUFFIX}", uuid::Uuid::new_v4());
    write_exclusive(sftp, &probe, b"").await?;
    let m = sftp.symlink_metadata(probe.as_str()).await;
    let _ = sftp.remove_file(probe.as_str()).await;
    m?.mtime
        .ok_or_else(|| SftpError::UnexpectedBehavior("sem data".into()))
}

/// Renova a reserva, só se o arquivo ainda for deste processo: muda só a
/// data de modificação (para a hora do servidor). O conteúdo nunca é
/// reescrito: um arquivo de reserva nunca fica vazio nem pela metade, e
/// se outro processo assumir entre a leitura e a mudança da data, só a
/// data da reserva dele muda (inofensivo; ela é dele e está viva).
async fn renew_lease(sftp: &SftpSession, path: &str, content: &str, probe_dir: &str) -> bool {
    match read_small(sftp, path, 1024).await {
        Ok(c) if c == content.as_bytes() => {}
        _ => return false,
    }
    let Ok(now) = server_time(sftp, probe_dir).await else {
        return false;
    };
    let mut attrs = FileAttributes::empty();
    attrs.atime = Some(now);
    attrs.mtime = Some(now);
    sftp.set_metadata(path, attrs).await.is_ok()
}

/// Reserva SFTP: enquanto existir, renova o arquivo; ao liberar, apaga-o
/// se ainda for deste processo.
struct SftpLease {
    rt: Arc<tokio::runtime::Runtime>,
    conn: Arc<Conn>,
    id: String,
    path: String,
    content: String,
    task: tokio::task::JoinHandle<()>,
}

impl fmt::Debug for SftpLease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SftpLease")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl Drop for SftpLease {
    fn drop(&mut self) {
        self.task.abort();
        // A renovação pode estar no meio de um pedido: espera ela parar
        // antes de conferir e apagar.
        let task = &mut self.task;
        self.rt.block_on(async {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, task).await;
        });
        if let Ok(mut c) = self.conn.lease.lock() {
            *c = None;
        }
        if let Ok(mut a) = ACTIVE_LEASES.lock() {
            a.retain(|x| x != &self.id);
        }
        if self.conn.broken.load(Ordering::SeqCst) {
            // Sem conexão: a reserva vence sozinha (prazo).
            return;
        }
        let (sftp, path, content) = (&self.conn.sftp, &self.path, &self.content);
        self.rt.block_on(async {
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, async {
                if read_small(sftp, path, 1024)
                    .await
                    .is_ok_and(|c| c == content.as_bytes())
                {
                    let _ = sftp.remove_file(path.as_str()).await;
                }
            })
            .await;
        });
    }
}

impl SftpProvider {
    /// Conecta conferindo a chave do servidor (`host_key` = impressão
    /// digital `SHA256:...` confirmada no cadastro), autentica e confere as
    /// extensões exigidas. Temporários em `<raiz>/<temp_dir>`.
    pub fn connect(
        target: SftpTarget,
        host_key: &str,
        auth: &SftpAuth,
        temp_dir: &str,
    ) -> Result<Self, StorageError> {
        Self::connect_with(target, host_key, auth, temp_dir, Timeouts::default())
    }

    /// Como [`connect`](Self::connect), com prazos próprios.
    pub fn connect_with(
        target: SftpTarget,
        host_key: &str,
        auth: &SftpAuth,
        temp_dir: &str,
        t: Timeouts,
    ) -> Result<Self, StorageError> {
        let temp_dir = Key::new(temp_dir)?;
        let rt = runtime()?;
        let (ssh, sftp, hk) = rt.block_on(async {
            let (mut ssh, hk) = handshake(&target, Some(host_key), t).await?;
            authenticate(&mut ssh, &target, auth).await?;
            check_extensions(&ssh, &target).await?;
            let ch = ssh
                .channel_open_session()
                .await
                .map_err(|e| ssh_err(&target, &e))?;
            ch.request_subsystem(true, "sftp")
                .await
                .map_err(|e| ssh_err(&target, &e))?;
            let cfg = russh_sftp::client::Config {
                request_timeout_secs: t.request_secs,
                ..Default::default()
            };
            let sftp = SftpSession::new_with_config(ch.into_stream(), cfg)
                .await
                .map_err(|e| StorageError::Io {
                    op: "iniciar SFTP",
                    detail: e.to_string(),
                })?;
            Ok::<_, StorageError>((ssh, sftp, hk))
        })?;
        Ok(Self {
            target,
            host_key: hk,
            temp_dir,
            rt,
            conn: Arc::new(Conn {
                sftp,
                ssh,
                broken: AtomicBool::new(false),
                lease_lost: AtomicBool::new(false),
                lease: Mutex::new(None),
            }),
            lease: (LEASE_RENEW, LEASE_STALE),
            plain_dirs: Mutex::new(std::collections::HashSet::new()),
            #[cfg(feature = "fault-injection")]
            faults: Mutex::new((None, 0)),
        })
    }

    /// Prazos da reserva (testes usam prazos curtos).
    #[doc(hidden)]
    #[must_use]
    pub fn with_lease_times(mut self, renew: Duration, stale: Duration) -> Self {
        self.lease = (renew, stale);
        self
    }

    pub fn target(&self) -> &SftpTarget {
        &self.target
    }

    pub fn host_key(&self) -> &HostKey {
        &self.host_key
    }

    fn block<T>(&self, fut: impl Future<Output = T>) -> T {
        self.rt.block_on(fut)
    }

    fn alive(&self) -> Result<(), StorageError> {
        if self.conn.broken.load(Ordering::SeqCst) || self.conn.ssh.is_closed() {
            self.conn.broken.store(true, Ordering::SeqCst);
            return Err(StorageError::Unavailable(format!(
                "a conexão com {} caiu; envie de novo para continuar de onde parou",
                self.target.address()
            )));
        }
        Ok(())
    }

    /// Erro de um pedido SFTP. Sem resposta, canal fechado ou pacote fora
    /// do protocolo: a conexão é dada como perdida.
    fn sftp_err(&self, op: &'static str, e: &SftpError) -> StorageError {
        let lost = match e {
            SftpError::Status(s) => matches!(
                s.status_code,
                StatusCode::NoConnection | StatusCode::ConnectionLost
            ),
            SftpError::Limited(_) => false,
            SftpError::IO(_) => self.conn.ssh.is_closed(),
            // "no file": resposta do servidor sem nome (semântica); o resto
            // (envio/recebimento falhou, sessão fechada) é transporte.
            SftpError::UnexpectedBehavior(m) => m != "no file",
            SftpError::Timeout | SftpError::UnexpectedPacket => true,
        };
        if lost {
            self.conn.broken.store(true, Ordering::SeqCst);
            return StorageError::Unavailable(format!(
                "{op}: conexão com {} perdida ({e})",
                self.target.address()
            ));
        }
        match e {
            SftpError::Status(s) if s.status_code == StatusCode::PermissionDenied => {
                StorageError::Io {
                    op,
                    detail: "permissão negada no servidor".into(),
                }
            }
            SftpError::Status(s) if s.status_code == StatusCode::OpUnsupported => {
                StorageError::Unsupported(format!("{op}: operação não suportada pelo servidor"))
            }
            other => StorageError::Io {
                op,
                detail: other.to_string(),
            },
        }
    }

    /// Recusa ler através de link: cada pasta entre a raiz e `key` (e a
    /// própria `key`, se `include_last`) não pode ser link simbólico. Pastas
    /// conferidas ficam lembradas nesta conexão. Pasta que não existe:
    /// nada a recusar (a leitura dá "não existe").
    fn refuse_links_on_path(&self, key: &Key, include_last: bool) -> Result<(), StorageError> {
        let segs: Vec<&str> = key.segments().collect();
        let upto = if include_last {
            segs.len()
        } else {
            segs.len() - 1
        };
        let mut dir = self.target.root.clone();
        for seg in &segs[..upto] {
            dir.push('/');
            dir.push_str(seg);
            if self.plain_dirs.lock().is_ok_and(|d| d.contains(&dir)) {
                continue;
            }
            match self.lstat(&dir, "ler pasta no servidor")? {
                Some(m) if m.is_symlink() => return Err(StorageError::ReparsePoint(dir)),
                Some(m) if m.is_dir() => {
                    if let Ok(mut d) = self.plain_dirs.lock() {
                        d.insert(dir.clone());
                    }
                }
                _ => return Ok(()),
            }
        }
        Ok(())
    }

    /// Atributos sem seguir links (`None`: não existe).
    fn lstat(&self, path: &str, op: &'static str) -> Result<Option<FileAttributes>, StorageError> {
        self.alive()?;
        match self.block(self.conn.sftp.symlink_metadata(path)) {
            Ok(m) => Ok(Some(m)),
            Err(e) if is_missing(&e) => Ok(None),
            Err(e) => Err(self.sftp_err(op, &e)),
        }
    }

    fn read_path(&self, path: &str, limit: u64, op: &'static str) -> Result<Vec<u8>, StorageError> {
        self.alive()?;
        self.block(read_small(&self.conn.sftp, path, limit))
            .map_err(|e| self.sftp_err(op, &e))
    }

    fn remove_quietly(&self, path: &str) {
        if self.alive().is_ok() {
            let _ = self.block(self.conn.sftp.remove_file(path));
        }
    }

    /// Pastas intermediárias de `key` (criadas se faltarem), recusando
    /// links simbólicos: um link plantado na cópia desviaria a gravação.
    fn ensure_parent(&self, key: &Key) -> Result<String, StorageError> {
        let segs: Vec<&str> = key.segments().collect();
        let mut dir = self.target.root.clone();
        for seg in &segs[..segs.len() - 1] {
            dir.push('/');
            dir.push_str(seg);
            match self.lstat(&dir, "ler pasta no servidor")? {
                Some(m) if m.is_symlink() => return Err(StorageError::ReparsePoint(dir)),
                Some(m) if m.is_dir() => {}
                Some(_) => {
                    return Err(StorageError::Io {
                        op: "criar pasta no servidor",
                        detail: format!("{dir} existe e não é pasta"),
                    });
                }
                None => {
                    if let Err(e) = self.block(self.conn.sftp.create_dir(dir.as_str())) {
                        // Outro envio criou ao mesmo tempo?
                        match self.lstat(&dir, "ler pasta no servidor")? {
                            Some(m) if m.is_dir() && !m.is_symlink() => {}
                            _ => return Err(self.sftp_err("criar pasta no servidor", &e)),
                        }
                    }
                }
            }
        }
        let path = self.target.path_of(key);
        match self.lstat(&path, "ler arquivo no servidor")? {
            Some(m) if m.is_symlink() => Err(StorageError::ReparsePoint(key.to_string())),
            _ => Ok(path),
        }
    }

    /// Compara com um arquivo que já existe no servidor.
    fn compare_existing(
        &self,
        key: &Key,
        path: &str,
        data: &[u8],
    ) -> Result<Option<PutOutcome>, StorageError> {
        match self.lstat(path, "ler arquivo no servidor")? {
            None => Ok(None),
            Some(m) if !m.is_regular() || m.len() != data.len() as u64 => {
                Err(StorageError::Conflict(key.to_string()))
            }
            Some(_) => {
                let have = self.read_path(path, data.len() as u64, "ler arquivo no servidor")?;
                if have == data {
                    Ok(Some(PutOutcome::AlreadyIdentical))
                } else {
                    Err(StorageError::Conflict(key.to_string()))
                }
            }
        }
    }

    fn temp_path(&self) -> Result<(Key, String), StorageError> {
        let k = self
            .temp_dir
            .join(&format!("{}{TEMP_SUFFIX}", uuid::Uuid::new_v4()))?;
        let path = self.ensure_parent(&k)?;
        Ok((k, path))
    }

    /// Grava `data` num temporário novo, com `fsync` no servidor, e confere
    /// relendo. Devolve o caminho do temporário.
    fn write_temp(&self, data: &[u8]) -> Result<String, StorageError> {
        let (_, path) = self.temp_path()?;
        self.alive()?;
        #[cfg(feature = "fault-injection")]
        let n = self.next_put();
        #[cfg(feature = "fault-injection")]
        if self.fault() == Some(crate::PutFault::DisconnectAt(n)) {
            let _ = self.block(write_exclusive(
                &self.conn.sftp,
                &path,
                &data[..data.len() / 2],
            ));
            // Como numa queda: o temporário parcial fica e a conexão some.
            self.conn.broken.store(true, Ordering::SeqCst);
            return Err(StorageError::Unavailable(
                "falha injetada: conexão interrompida".into(),
            ));
        }
        if let Err(e) = self.block(write_exclusive(&self.conn.sftp, &path, data)) {
            let err = self.sftp_err("gravar no servidor", &e);
            self.remove_quietly(&path);
            return Err(err);
        }
        #[cfg(feature = "fault-injection")]
        if self.fault() == Some(crate::PutFault::CorruptAt(n)) {
            let _ = self.block(async {
                let mut f = self
                    .conn
                    .sftp
                    .open_with_flags(path.as_str(), OpenFlags::WRITE)
                    .await?;
                f.write_all(b"X").await.map_err(|e| io_to_sftp(&e))?;
                f.shutdown().await.map_err(|e| io_to_sftp(&e))
            });
        }
        let back = match self.read_path(&path, data.len() as u64, "reler do servidor") {
            Ok(b) => b,
            Err(e) => {
                self.remove_quietly(&path);
                return Err(e);
            }
        };
        if blake3::hash(&back) != blake3::hash(data) {
            self.remove_quietly(&path);
            return Err(StorageError::VerifyFailed("temporário".into()));
        }
        Ok(path)
    }

    /// A reserva continua deste processo? (Pela renovação.)
    fn lease_held(&self) -> Result<(), StorageError> {
        if self.conn.lease_lost.load(Ordering::SeqCst) {
            return Err(StorageError::Busy);
        }
        Ok(())
    }

    /// Como [`lease_held`](Self::lease_held), relendo a reserva agora: antes
    /// de substituir um arquivo (fatias de chave), em que um processo que
    /// perdeu a reserva trocaria o novo pelo velho.
    fn lease_confirmed(&self) -> Result<(), StorageError> {
        self.lease_held()?;
        let current = self.conn.lease.lock().ok().and_then(|l| l.clone());
        if let Some((path, content)) = current {
            let now = self.read_path(&path, 1024, "ler reserva no servidor");
            if !now.as_ref().is_ok_and(|c| c == content.as_bytes()) {
                if let Err(e @ StorageError::Unavailable(_)) = now {
                    return Err(e);
                }
                self.conn.lease_lost.store(true, Ordering::SeqCst);
                return Err(StorageError::Busy);
            }
        }
        Ok(())
    }

    /// Hora do servidor: data de modificação de um arquivo recém-criado
    /// (o prazo da reserva não depende do relógio deste computador).
    fn server_now(&self) -> Result<SystemTime, StorageError> {
        let (_, path) = self.temp_path()?;
        self.alive()?;
        self.block(write_exclusive(&self.conn.sftp, &path, b""))
            .map_err(|e| self.sftp_err("consultar hora do servidor", &e))?;
        let m = self.lstat(&path, "consultar hora do servidor");
        self.remove_quietly(&path);
        m?.and_then(|m| m.modified().ok())
            .ok_or_else(|| StorageError::Io {
                op: "consultar hora do servidor",
                detail: "o servidor não informou a data do arquivo".into(),
            })
    }

    /// Reserva existente abandonada? (O dono, neste computador, já não
    /// existe; ou ninguém a renova há mais que o prazo, pela hora do
    /// servidor.) Se sim, tira-a do caminho (para a pasta de temporários,
    /// que a limpeza apaga depois) e diz se pode tentar de novo.
    fn take_over_stale(&self, path: &str) -> Result<bool, StorageError> {
        let Some(m) = self.lstat(path, "ler reserva no servidor")? else {
            return Ok(true); // liberada no meio
        };
        let before = self.read_path(path, 1024, "ler reserva no servidor")?;
        if !owner_gone(&before) {
            let Ok(mtime) = m.modified() else {
                return Ok(false);
            };
            let now = self.server_now()?;
            if now.duration_since(mtime).unwrap_or_default() < self.lease.1 {
                return Ok(false);
            }
        }
        let (_, moved) = self.temp_path()?;
        if let Err(e) = self.block(self.conn.sftp.rename(path, moved.as_str())) {
            let err = self.sftp_err("assumir reserva no servidor", &e);
            if matches!(err, StorageError::Unavailable(_)) {
                return Err(err);
            }
            return Ok(false); // outro processo assumiu antes
        }
        let after = self.read_path(&moved, 1024, "ler reserva no servidor")?;
        if after != before {
            // Pegou uma reserva nova de outro processo (corrida): devolve
            // (o rename não sobrescreve; se o lugar já foi ocupado, quem
            // está lá é dono) e desiste.
            let _ = self.block(self.conn.sftp.rename(moved.as_str(), path));
            return Ok(false);
        }
        tracing::warn!(
            destino = %self.target.location(),
            "reserva abandonada (sem renovação) assumida"
        );
        Ok(true)
    }

    /// Confere de verdade o que a gravação segura exige, na pasta de
    /// temporários da cópia: `fsync`, rename comum que **recusa**
    /// sobrescrever e `posix-rename` que substitui. Usado no cadastro e a
    /// cada envio (o servidor pode ter mudado).
    pub fn check_capabilities(&self) -> Result<(), StorageError> {
        let a = self.write_temp(b"panda-teste-a")?;
        let b = match self.write_temp(b"panda-teste-b") {
            Ok(b) => b,
            Err(e) => {
                self.remove_quietly(&a);
                return Err(e);
            }
        };
        let result = (|| {
            let renamed = self.block(self.conn.sftp.rename(a.as_str(), b.as_str()));
            let b_now = self.read_path(&b, 64, "conferir servidor")?;
            if renamed.is_ok() || b_now != b"panda-teste-b" {
                return Err(StorageError::Unsupported(
                    "o rename comum do servidor substitui arquivos existentes; a cópia poderia ser sobrescrita".into(),
                ));
            }
            match self.block(self.conn.sftp.posix_rename(a.as_str(), b.as_str())) {
                Ok(true) => {}
                Ok(false) => {
                    return Err(StorageError::Unsupported(format!(
                        "o servidor não oferece {POSIX_RENAME_EXT}"
                    )));
                }
                Err(e) => return Err(self.sftp_err("conferir servidor", &e)),
            }
            if self.read_path(&b, 64, "conferir servidor")? != b"panda-teste-a" {
                return Err(StorageError::Unsupported(
                    "o posix-rename do servidor não substituiu o arquivo".into(),
                ));
            }
            Ok(())
        })();
        self.remove_quietly(&a);
        self.remove_quietly(&b);
        result
    }

    /// Caminho real da raiz no servidor (resolvendo links).
    pub fn canonical_root(&self) -> Result<String, StorageError> {
        self.alive()?;
        self.block(self.conn.sftp.canonicalize(self.target.root.as_str()))
            .map_err(|e| self.sftp_err("resolver caminho no servidor", &e))
    }

    /// Itens de `dir` aceitos por `keep` (nome, tamanho). Pasta inexistente
    /// → vazio.
    fn list_impl(
        &self,
        dir: &str,
        keep: impl Fn(&FileAttributes) -> bool,
    ) -> Result<Vec<(String, u64)>, StorageError> {
        self.alive()?;
        let rd = match self.block(self.conn.sftp.read_dir(dir)) {
            Ok(rd) => rd,
            Err(e) if is_missing(&e) => return Ok(Vec::new()),
            Err(e) => return Err(self.sftp_err("listar pasta no servidor", &e)),
        };
        let mut out: Vec<(String, u64)> = rd
            .filter_map(|e| {
                let name = e.file_name();
                let m = e.metadata();
                (name != "." && name != ".." && keep(&m)).then(|| (name, m.len()))
            })
            .collect();
        out.sort();
        Ok(out)
    }

    /// Apaga um arquivo no servidor (testes: arquivo que some da cópia).
    #[cfg(feature = "fault-injection")]
    #[doc(hidden)]
    pub fn delete_for_test(&self, key: &Key) -> Result<(), StorageError> {
        self.alive()?;
        self.block(self.conn.sftp.remove_file(self.target.path_of(key)))
            .map_err(|e| self.sftp_err("apagar arquivo no servidor", &e))
    }

    /// Cria um link simbólico no servidor (testes: links plantados na
    /// cópia).
    #[cfg(feature = "fault-injection")]
    #[doc(hidden)]
    pub fn plant_symlink(&self, link: &str, target: &str) -> Result<(), StorageError> {
        let link = format!("{}/{link}", self.target.root);
        // O OpenSSH inverte a ordem dos argumentos do SYMLINK em relação à
        // especificação; tenta as duas e confere.
        let is_link = |p: &Self| {
            p.lstat(&link, "ler link no servidor")
                .is_ok_and(|m| m.is_some_and(|m| m.is_symlink()))
        };
        let _ = self.block(self.conn.sftp.symlink(target, link.as_str()));
        if !is_link(self) {
            self.block(self.conn.sftp.symlink(link.as_str(), target))
                .map_err(|e| self.sftp_err("criar link no servidor", &e))?;
        }
        if is_link(self) {
            Ok(())
        } else {
            Err(StorageError::Io {
                op: "criar link no servidor",
                detail: "o link não apareceu".into(),
            })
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
    fn fault(&self) -> Option<crate::PutFault> {
        self.faults.lock().ok().and_then(|f| f.0)
    }

    #[cfg(feature = "fault-injection")]
    fn after_put(&self) {
        if let Ok(f) = self.faults.lock()
            && let (Some(crate::PutFault::CrashAfter(n)), done) = *f
            && done >= n
        {
            std::process::exit(86);
        }
    }
}

impl StorageProvider for SftpProvider {
    fn location(&self) -> String {
        self.target.location()
    }

    fn medium(&self) -> Medium {
        Medium::Network
    }

    fn check(&self) -> Result<(), StorageError> {
        match self.lstat(&self.target.root, "abrir pasta no servidor")? {
            Some(m) if m.is_symlink() => {
                // O `realpath` do OpenSSH do Windows não resolve links:
                // então o alvo vem do próprio link (`readlink`).
                let root = &self.target.root;
                let real = self
                    .canonical_root()
                    .ok()
                    .filter(|r| r != root)
                    .or_else(|| self.block(self.conn.sftp.read_link(root.as_str())).ok());
                Err(StorageError::ReparsePoint(match real {
                    Some(real) => format!("{root} é um link para {real}; cadastre o caminho real"),
                    None => format!("{root} é um link; cadastre o caminho real"),
                }))
            }
            Some(m) if m.is_dir() => Ok(()),
            _ => Err(StorageError::RootMissing),
        }
    }

    fn create_root(&self) -> Result<(), StorageError> {
        match self.check() {
            Err(StorageError::RootMissing) => {}
            other => return other,
        }
        let root = &self.target.root;
        let parent = match root.rfind('/') {
            Some(0) => "/",
            Some(i) => &root[..i],
            None => "/",
        };
        self.alive()?;
        let parent_ok = self
            .block(self.conn.sftp.metadata(parent))
            .is_ok_and(|m| m.is_dir());
        if !parent_ok {
            return Err(StorageError::Io {
                op: "criar pasta no servidor",
                detail: format!("a pasta onde ela ficaria ({parent}) não existe"),
            });
        }
        self.block(self.conn.sftp.create_dir(root.as_str()))
            .map_err(|e| self.sftp_err("criar pasta no servidor", &e))?;
        // Só o usuário do servidor acessa a cópia (o conteúdo já é
        // cifrado; servidores Windows ignoram).
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(0o700);
        if let Err(e) = self.block(self.conn.sftp.set_metadata(root.as_str(), attrs)) {
            tracing::info!(error = %e, "permissão restrita não aplicada na pasta do servidor");
        }
        Ok(())
    }

    /// Reserva com prazo: o arquivo `key` é criado com exclusividade e
    /// renovado a cada 30 s enquanto a reserva existir. Ele diz o
    /// computador e o processo donos: neste mesmo computador, uma reserva
    /// cujo processo terminou (ou que este processo já liberou, como depois
    /// de uma queda de conexão) é assumida na hora. De outro computador, a
    /// reserva é considerada abandonada 10 min depois da última renovação
    /// (pela hora do servidor). Se outro processo assumir (este ficou
    /// parado mais que o prazo), a renovação percebe e nada mais é
    /// publicado por este.
    fn lock(&self, key: &Key) -> Result<StorageLock, StorageError> {
        let path = self.ensure_parent(key)?;
        // Pasta dos arquivos de prova da hora do servidor (renovação).
        let (_, sample) = self.temp_path()?;
        let probe_dir = sample
            .rsplit_once('/')
            .map_or_else(|| self.target.root.clone(), |(d, _)| d.to_owned());
        let id = uuid::Uuid::new_v4().to_string();
        let content = lease_content(&id);
        for _ in 0..2 {
            self.alive()?;
            match self.block(write_exclusive(&self.conn.sftp, &path, content.as_bytes())) {
                Ok(()) => {
                    self.conn.lease_lost.store(false, Ordering::SeqCst);
                    if let Ok(mut a) = ACTIVE_LEASES.lock() {
                        a.push(id.clone());
                    }
                    if let Ok(mut l) = self.conn.lease.lock() {
                        *l = Some((path.clone(), content.clone()));
                    }
                    let (conn, p, c, renew, probe_dir) = (
                        self.conn.clone(),
                        path.clone(),
                        content.clone(),
                        self.lease.0,
                        probe_dir.clone(),
                    );
                    let task = self.rt.spawn(async move {
                        loop {
                            tokio::time::sleep(renew).await;
                            if !renew_lease(&conn.sftp, &p, &c, &probe_dir).await {
                                conn.lease_lost.store(true, Ordering::SeqCst);
                                tracing::warn!("reserva do destino SFTP perdida");
                                break;
                            }
                        }
                    });
                    return Ok(Box::new(SftpLease {
                        rt: self.rt.clone(),
                        conn: self.conn.clone(),
                        id,
                        path,
                        content,
                        task,
                    }));
                }
                Err(e) => {
                    // Já existe? (O protocolo devolve uma falha genérica.)
                    if self.lstat(&path, "ler reserva no servidor")?.is_none() {
                        return Err(self.sftp_err("reservar destino", &e));
                    }
                    if !self.take_over_stale(&path)? {
                        return Err(StorageError::Busy);
                    }
                }
            }
        }
        Err(StorageError::Busy)
    }

    fn list(&self, dir: &Key) -> Result<Vec<Entry>, StorageError> {
        self.refuse_links_on_path(dir, true)?;
        Ok(self
            .list_impl(&self.target.path_of(dir), FileAttributes::is_regular)?
            .into_iter()
            .map(|(name, size)| Entry { name, size })
            .collect())
    }

    fn list_root(&self) -> Result<(Vec<Entry>, Vec<String>), StorageError> {
        let all = self.list_impl(&self.target.root, |_| true)?;
        let files = self
            .list_impl(&self.target.root, FileAttributes::is_regular)?
            .into_iter()
            .map(|(name, size)| Entry { name, size })
            .collect::<Vec<_>>();
        // Pastas, links e o que não for arquivo comum entram como pastas:
        // quem decide se a pasta está vazia precisa vê-los.
        let dirs = all
            .into_iter()
            .filter(|(n, _)| !files.iter().any(|f| &f.name == n))
            .map(|(n, _)| n)
            .collect();
        Ok((files, dirs))
    }

    fn ensure_dir(&self, dir: &Key) -> Result<(), StorageError> {
        self.ensure_parent(&dir.join("x")?).map(|_| ())
    }

    fn list_dirs(&self, dir: &Key) -> Result<Vec<String>, StorageError> {
        self.refuse_links_on_path(dir, true)?;
        Ok(self
            .list_impl(&self.target.path_of(dir), |m| m.is_dir() && !m.is_symlink())?
            .into_iter()
            .map(|(n, _)| n)
            .collect())
    }

    fn head(&self, key: &Key) -> Result<Option<u64>, StorageError> {
        self.refuse_links_on_path(key, false)?;
        match self.lstat(&self.target.path_of(key), "ler arquivo no servidor")? {
            Some(m) if m.is_symlink() => Err(StorageError::ReparsePoint(key.to_string())),
            Some(m) if m.is_regular() => Ok(Some(m.len())),
            _ => Ok(None),
        }
    }

    fn get(&self, key: &Key, limit: u64) -> Result<Vec<u8>, StorageError> {
        self.refuse_links_on_path(key, false)?;
        let path = self.target.path_of(key);
        match self.lstat(&path, "ler arquivo no servidor")? {
            None => return Err(StorageError::NotFound(key.to_string())),
            Some(m) if m.is_symlink() => return Err(StorageError::ReparsePoint(key.to_string())),
            Some(m) if !m.is_regular() => return Err(StorageError::NotFound(key.to_string())),
            Some(m) if m.len() > limit => {
                return Err(StorageError::TooLarge(key.to_string(), limit));
            }
            Some(_) => {}
        }
        let data = self.read_path(&path, limit, "ler arquivo no servidor")?;
        if data.len() as u64 > limit {
            return Err(StorageError::TooLarge(key.to_string(), limit));
        }
        Ok(data)
    }

    fn put_new(&self, key: &Key, data: &[u8]) -> Result<PutOutcome, StorageError> {
        let dest = self.ensure_parent(key)?;
        if let Some(outcome) = self.compare_existing(key, &dest, data)? {
            return Ok(outcome);
        }
        let tmp = self.write_temp(data)?;
        if let Err(e) = self.lease_held() {
            self.remove_quietly(&tmp);
            return Err(e);
        }
        #[cfg(feature = "fault-injection")]
        let n = self.puts_done();
        #[cfg(feature = "fault-injection")]
        if self.fault() == Some(crate::PutFault::PlantBeforePublish(n)) {
            let mut other = data.to_vec();
            other.push(0xff);
            let _ = self.block(self.conn.sftp.write(dest.as_str(), &other));
        }
        // `rename` do protocolo: não sobrescreve.
        if let Err(e) = self.block(self.conn.sftp.rename(tmp.as_str(), dest.as_str())) {
            let err = self.sftp_err("publicar no servidor", &e);
            self.remove_quietly(&tmp);
            if matches!(err, StorageError::Unavailable(_)) {
                return Err(err);
            }
            // Outro envio publicou no meio: vale o que está lá, se igual.
            return match self.compare_existing(key, &dest, data)? {
                Some(outcome) => Ok(outcome),
                None => Err(err),
            };
        }
        #[cfg(feature = "fault-injection")]
        if self.fault() == Some(crate::PutFault::ShrinkAfterPublish(n)) {
            let _ = self.block(
                self.conn
                    .sftp
                    .open_with_flags(dest.as_str(), OpenFlags::WRITE | OpenFlags::TRUNCATE),
            );
        }
        // O nome final aponta para o conteúdo conferido?
        match self.head(key)? {
            Some(n) if n == data.len() as u64 => {}
            _ => return Err(StorageError::VerifyFailed(key.to_string())),
        }
        #[cfg(feature = "fault-injection")]
        self.after_put();
        Ok(PutOutcome::Created)
    }

    fn put_replace(&self, key: &Key, data: &[u8]) -> Result<(), StorageError> {
        let dest = self.ensure_parent(key)?;
        let tmp = self.write_temp(data)?;
        if let Err(e) = self.lease_confirmed() {
            self.remove_quietly(&tmp);
            return Err(e);
        }
        match self.block(self.conn.sftp.posix_rename(tmp.as_str(), dest.as_str())) {
            Ok(true) => {}
            Ok(false) => {
                self.remove_quietly(&tmp);
                return Err(StorageError::Unsupported(format!(
                    "o servidor não oferece {POSIX_RENAME_EXT}"
                )));
            }
            Err(e) => {
                let err = self.sftp_err("substituir no servidor", &e);
                self.remove_quietly(&tmp);
                return Err(err);
            }
        }
        let back = self.read_path(&dest, data.len() as u64, "reler do servidor")?;
        if back != data {
            return Err(StorageError::VerifyFailed(key.to_string()));
        }
        #[cfg(feature = "fault-injection")]
        self.after_put();
        Ok(())
    }

    fn clean_temp(&self) -> Result<u32, StorageError> {
        let dir = self.target.path_of(&self.temp_dir);
        // Um link no lugar de `tmp` levaria a limpeza para fora da cópia.
        if self
            .lstat(&dir, "ler pasta no servidor")?
            .is_some_and(|m| m.is_symlink())
        {
            return Err(StorageError::ReparsePoint(self.temp_dir.to_string()));
        }
        let mut removed = 0;
        for (name, _) in self.list_impl(&dir, FileAttributes::is_regular)? {
            if !name.ends_with(TEMP_SUFFIX) {
                continue;
            }
            let path = format!("{dir}/{name}");
            match self.block(self.conn.sftp.remove_file(path.as_str())) {
                Ok(()) => removed += 1,
                Err(e) if is_missing(&e) => {}
                Err(e) => return Err(self.sftp_err("apagar temporário no servidor", &e)),
            }
        }
        if removed > 0 {
            tracing::info!(
                removed,
                "temporários de envio interrompido apagados no servidor"
            );
        }
        Ok(removed)
    }

    fn marker_seen(&self, name: &str, ancestors: bool) -> Result<Option<usize>, StorageError> {
        let mut places = vec![self.target.root.clone()];
        if ancestors {
            let mut p = self.target.root.as_str();
            while let Some(i) = p.rfind('/') {
                p = &p[..i];
                if p.is_empty() {
                    break;
                }
                places.push(p.to_owned());
            }
        }
        for (i, place) in places.iter().enumerate() {
            let probe = format!("{place}/{}/{name}", self.temp_dir);
            if self.lstat(&probe, "procurar marca no servidor")?.is_some() {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    #[cfg(feature = "fault-injection")]
    fn set_fault(&self, fault: Option<crate::PutFault>) {
        if let Ok(mut f) = self.faults.lock() {
            *f = (fault, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations_are_parsed_and_rendered() {
        let t =
            SftpTarget::parse("ana@nas.local/srv/backup/panda/").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            (t.user.as_str(), t.host.as_str(), t.port, t.root.as_str()),
            ("ana", "nas.local", 22, "/srv/backup/panda")
        );
        assert_eq!(t.location(), "sftp://ana@nas.local:22/srv/backup/panda");
        let t =
            SftpTarget::parse("sftp://b@10.0.0.5:2222/C:/Backup").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((t.port, t.root.as_str()), (2222, "/C:/Backup"));
        let t = SftpTarget::parse("c@[::1]:22/x").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(t.host, "::1");
        assert_eq!(t.location(), "sftp://c@[::1]:22/x");
        assert_eq!(SftpTarget::parse(&t.location()).ok(), Some(t));
    }

    #[test]
    fn bad_locations_are_refused() {
        for bad in [
            "nas/x",
            "@nas/x",
            "a@nas",
            "a@nas:0/x",
            "a@nas:99999/x",
            "a@nas:x/x",
            "a@/x",
            "a@nas/",
            "a@nas//x",
            "a@nas/x/../y",
            "a@nas/x/./y",
            "a@nas/x\\y",
            "a b@nas/x",
            "a@na s/x",
            "a@[::1/x",
            "a@nas/x\ny",
        ] {
            assert!(
                matches!(
                    SftpTarget::parse(bad),
                    Err(StorageError::InvalidLocation(_))
                ),
                "{bad:?} deveria ser recusado"
            );
        }
    }

    #[test]
    fn fingerprints_match_with_or_without_prefix() {
        let hk = HostKey {
            algorithm: "ssh-ed25519".into(),
            fingerprint: "SHA256:abcDEF123".into(),
        };
        assert!(hk.matches("SHA256:abcDEF123"));
        assert!(hk.matches(" abcDEF123 "));
        assert!(!hk.matches("SHA256:abcdef123"));
        assert!(!hk.matches("abcDEF12"));
        assert!(!hk.matches(""));
    }

    /// Chave gerada pelo ssh-keygen do Windows (vem com o sistema).
    #[test]
    fn a_key_with_a_passphrase_is_recognized_and_opened_with_it() {
        let keygen = Path::new(r"C:\Windows\System32\OpenSSH\ssh-keygen.exe");
        if !keygen.is_file() {
            eprintln!("AVISO: ssh-keygen do Windows ausente; teste pulado");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let gen_key = |name: &str, phrase: &str| {
            let k = dir.path().join(name);
            let out = std::process::Command::new(keygen)
                .args(["-q", "-t", "ed25519", "-N", phrase, "-f"])
                .arg(&k)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            k
        };
        let plain = gen_key("simples", "");
        let locked = gen_key("com-frase", "frase-da-chave-789");
        assert!(!key_needs_passphrase(&plain).unwrap());
        assert!(key_needs_passphrase(&locked).unwrap());
        assert!(load_secret_key(&locked, Some("frase-da-chave-789")).is_ok());
        assert!(load_secret_key(&locked, Some("errada")).is_err());
        std::fs::write(dir.path().join("lixo"), b"nao sou chave").unwrap();
        assert!(key_needs_passphrase(&dir.path().join("lixo")).is_err());
    }

    #[test]
    fn secrets_never_show_in_debug() {
        let a = SftpAuth::Password(Zeroizing::new("segredo-123".into()));
        assert!(!format!("{a:?}").contains("segredo"));
        let k = SftpAuth::Key {
            path: "c:/k".into(),
            passphrase: Some(Zeroizing::new("frase-456".into())),
        };
        assert!(!format!("{k:?}").contains("frase"));
    }
}

//! Destinos de armazenamento (Fase 9, ADR-019; SFTP na Fase 9b, ADR-020).
//!
//! Um destino guarda uma **cópia** de um repositório (arquivos já cifrados
//! no formato 3). O contrato [`StorageProvider`] é pequeno de propósito:
//!
//! - [`put_new`](StorageProvider::put_new): grava um arquivo **imutável**
//!   que ainda não existe. Antes de dar o nome final, o conteúdo gravado é
//!   relido e comparado. Nunca sobrescreve: se já existir com o mesmo
//!   conteúdo, `AlreadyIdentical`; com conteúdo diferente, erro
//!   [`StorageError::Conflict`] e nada muda.
//! - [`put_replace`](StorageProvider::put_replace): substitui um arquivo
//!   pequeno **mutável** (só as fatias de chave do formato 3) de forma
//!   atômica, também relido depois.
//! - [`get`](StorageProvider::get), [`head`](StorageProvider::head),
//!   [`list`](StorageProvider::list): leitura.
//! - [`clean_temp`](StorageProvider::clean_temp): apaga **só** temporários
//!   deixados por envios interrompidos do próprio PANDA BACKUP.
//!
//! Não há "apagar arquivo" no contrato: a remoção de objetos é a Fase 10
//! (coleta de lixo), com cálculo de referências.
//!
//! Todo destino passa pela mesma suíte ([`conformance`]).

pub mod conformance;
pub mod folder;
#[doc(hidden)]
pub mod fuzzing;
mod lease;
pub mod s3;
pub mod sftp;

pub use folder::FolderProvider;
pub use panda_fs_windows::medium::Medium;
pub use s3::{Addressing, LockProof, S3Auth, S3Provider, S3Target, VersionEntry};
pub use sftp::{HostKey, SftpAuth, SftpProvider, SftpTarget, Timeouts};

/// Caminho relativo de um arquivo no destino: segmentos separados por `/`,
/// só `[A-Za-z0-9._-]`, sem `.` nem `..`, até 4 níveis. Recusa qualquer
/// coisa que pudesse sair da raiz do destino.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(String);

impl Key {
    pub const MAX_DEPTH: usize = 4;
    pub const MAX_SEGMENT: usize = 128;

    pub fn new(s: &str) -> Result<Self, StorageError> {
        let segments: Vec<&str> = s.split('/').collect();
        let ok = !s.is_empty()
            && segments.len() <= Self::MAX_DEPTH
            && segments.iter().all(|seg| {
                !seg.is_empty()
                    && seg.len() <= Self::MAX_SEGMENT
                    && *seg != "."
                    && *seg != ".."
                    && seg
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            });
        if ok {
            Ok(Self(s.to_owned()))
        } else {
            Err(StorageError::InvalidKey(s.chars().take(200).collect()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    /// `pasta/nome` a partir de uma pasta já válida.
    pub fn join(&self, name: &str) -> Result<Self, StorageError> {
        Self::new(&format!("{}/{name}", self.0))
    }

    /// Nome final (último segmento).
    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }
}

impl std::fmt::Display for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Arquivo listado no destino.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
}

/// Falhas injetáveis (testes), aceitas por todos os destinos.
#[cfg(feature = "fault-injection")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutFault {
    /// A gravação de número `n` (contando de 1) para no meio, como numa
    /// desconexão: o temporário parcial fica para trás.
    DisconnectAt(u32),
    /// A gravação `n` volta diferente na releitura (mídia corrompendo).
    CorruptAt(u32),
    /// O processo morre (código 86) logo depois da gravação `n` completa.
    CrashAfter(u32),
    /// Depois de a gravação `n` receber o nome final, o arquivo aparece
    /// truncado (servidor que confirma o que não gravou).
    ShrinkAfterPublish(u32),
    /// Logo antes de a gravação `n` receber o nome final, outro arquivo
    /// (conteúdo diferente) aparece com esse nome: corrida com outro envio
    /// ou outro programa. Nada pode ser sobrescrito.
    PlantBeforePublish(u32),
}

/// Resultado de [`StorageProvider::put_new`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PutOutcome {
    /// Gravado agora e conferido.
    Created,
    /// Já existia, byte a byte igual (envio retomado).
    AlreadyIdentical,
}

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// Destino desconectado ou inacessível (disco removido, rede fora).
    #[error("destino indisponível ({0})")]
    Unavailable(String),
    /// A pasta do destino não existe (outro disco na mesma letra, pasta
    /// apagada ou movida).
    #[error("a pasta do destino não existe")]
    RootMissing,
    /// Já existe um arquivo com o mesmo nome e conteúdo diferente.
    #[error("{0}: já existe no destino com conteúdo diferente; nada foi sobrescrito")]
    Conflict(String),
    /// O que foi relido do destino não é o que foi gravado.
    #[error("{0}: o conteúdo relido do destino não confere com o enviado")]
    VerifyFailed(String),
    #[error("{0}: não existe no destino")]
    NotFound(String),
    #[error("{0}: maior que o limite de {1} bytes")]
    TooLarge(String, u64),
    #[error("caminho inválido no destino: {0}")]
    InvalidKey(String),
    #[error("outro processo está usando o destino")]
    Busy,
    #[error("o destino passa por um link simbólico ou junção ({0}); recusado")]
    ReparsePoint(String),
    #[error("{op}: {detail}")]
    Io { op: &'static str, detail: String },
    /// Endereço do destino mal escrito.
    #[error("endereço do destino inválido: {0}")]
    InvalidLocation(String),
    /// A chave do servidor não é a confirmada no cadastro: pode ser outro
    /// servidor se passando pelo verdadeiro. Nada foi enviado.
    #[error(
        "a chave do servidor mudou (cadastrada {expected}, apresentada {found}); pode ser outro servidor se passando pelo verdadeiro. Nada foi enviado. Se a troca for legítima, confirme a nova com `destino confiar`"
    )]
    HostKeyMismatch { expected: String, found: String },
    /// Usuário, senha ou chave SSH recusados (ou chave ilegível).
    #[error("autenticação recusada: {0}")]
    AuthFailed(String),
    /// O servidor não oferece o que a gravação segura exige.
    #[error("servidor não suportado: {0}")]
    Unsupported(String),
    /// Destino imutável (Fase 11b) cujo objeto gravado não ficou bloqueado
    /// pelo prazo pedido: o envio para; nada do que já foi enviado muda.
    #[error("destino imutável: {0}")]
    NotLocked(String),
}

impl StorageError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unavailable(_) => "destination.unavailable",
            Self::RootMissing => "destination.root_missing",
            Self::Conflict(_) => "destination.conflict",
            Self::VerifyFailed(_) => "destination.verify_failed",
            Self::NotFound(_) => "destination.file_missing",
            Self::TooLarge(..) => "destination.too_large",
            Self::InvalidKey(_) => "destination.invalid_key",
            Self::Busy => "destination.busy",
            Self::ReparsePoint(_) => "destination.reparse_point",
            Self::Io { .. } => "destination.io",
            Self::InvalidLocation(_) => "destination.invalid_location",
            Self::HostKeyMismatch { .. } => "destination.host_key_changed",
            Self::AuthFailed(_) => "destination.auth_failed",
            Self::Unsupported(_) => "destination.server_unsupported",
            Self::NotLocked(_) => "destination.not_immutable",
        }
    }

    /// Faz sentido tentar de novo mais tarde (desconexão, outro processo).
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Unavailable(_) | Self::Busy)
    }
}

/// Mantém o destino reservado para um processo enquanto existir.
pub type StorageLock = Box<dyn std::fmt::Debug + Send>;

/// Contrato de um destino de armazenamento.
pub trait StorageProvider: std::fmt::Debug + Send {
    /// Onde fica (para mensagens; pode conter caminho do usuário).
    fn location(&self) -> String;

    /// Tipo de mídia, conferido agora.
    fn medium(&self) -> Medium;

    /// O destino tem pastas de verdade? No S3 não: uma "pasta" só existe
    /// enquanto tiver arquivos dentro, e [`ensure_dir`](Self::ensure_dir)
    /// não faz nada.
    fn has_directories(&self) -> bool {
        true
    }

    /// O destino está acessível e a pasta existe?
    fn check(&self) -> Result<(), StorageError>;

    /// Cria a pasta raiz do destino se ela não existir (o pai precisa
    /// existir: não cria caminhos inteiros por engano).
    fn create_root(&self) -> Result<(), StorageError>;

    /// Reserva o destino (exclusão mútua entre processos). `key` é o
    /// arquivo de reserva.
    fn lock(&self, key: &Key) -> Result<StorageLock, StorageError>;

    /// Arquivos (não pastas) de `dir`. Pasta inexistente → vazio.
    fn list(&self, dir: &Key) -> Result<Vec<Entry>, StorageError>;

    /// Arquivos e subpastas da raiz do destino (links e junções entram
    /// como subpastas).
    fn list_root(&self) -> Result<(Vec<Entry>, Vec<String>), StorageError>;

    /// Garante que a pasta `dir` exista (destinos sem pastas, como S3,
    /// não fazem nada).
    fn ensure_dir(&self, dir: &Key) -> Result<(), StorageError>;

    /// Subpastas de `dir`. Pasta inexistente → vazio.
    fn list_dirs(&self, dir: &Key) -> Result<Vec<String>, StorageError>;

    /// Tamanho do arquivo, se existir.
    fn head(&self, key: &Key) -> Result<Option<u64>, StorageError>;

    /// Conteúdo inteiro (recusa acima de `limit`).
    fn get(&self, key: &Key, limit: u64) -> Result<Vec<u8>, StorageError>;

    /// Grava um arquivo imutável novo (ver documentação do módulo).
    fn put_new(&self, key: &Key, data: &[u8]) -> Result<PutOutcome, StorageError>;

    /// Substitui um arquivo mutável pequeno, atomicamente.
    fn put_replace(&self, key: &Key, data: &[u8]) -> Result<(), StorageError>;

    /// Apaga temporários de envios interrompidos (só os do PANDA BACKUP).
    fn clean_temp(&self) -> Result<u32, StorageError>;

    /// O arquivo `<pasta de temporários>/<name>` aparece na raiz do destino
    /// (resposta `Some(0)`) ou, com `ancestors`, na pasta `i` níveis acima
    /// dela (`Some(i)`)? Serve para descobrir se o destino é o próprio
    /// repositório por outro nome: a marca é gravada no repositório e
    /// procurada aqui.
    fn marker_seen(&self, name: &str, ancestors: bool) -> Result<Option<usize>, StorageError>;

    /// Liga uma falha injetada (testes).
    #[cfg(feature = "fault-injection")]
    fn set_fault(&self, fault: Option<PutFault>);
}

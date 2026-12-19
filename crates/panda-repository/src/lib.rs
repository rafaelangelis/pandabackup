//! Repositório local do PANDA BACKUP, formatos 1, 2 e 3 (REPOSITORY_FORMAT.md
//! §10, §11 e §12).
//!
//! ```text
//! <repositório>\
//!   PANDA-REPOSITORY   cabeçalho (imutável)
//!   index.key          formato 2: chave do identificador de pedaço (imutável)
//!   keys\keyset        formato 3: chaves do repositório, cifradas pela chave mestra
//!   keys\password      formato 3: chave mestra cifrada pela senha (Argon2id)
//!   keys\recovery      formato 3: chave mestra cifrada pela chave de recuperação
//!   repo.lock          lock exclusivo entre processos (nunca apagado)
//!   objects\ab\<id>    pedaços de conteúdo (imutáveis)
//!   manifests\<id>     lista de arquivos e pastas de um snapshot (imutável)
//!   commits\<uuid>     registro de commit: o snapshot existe se e só se este é válido
//!   journal\<uuid>     snapshot em andamento
//!   tmp\               gravações temporárias
//! ```
//!
//! Formatos 1 e 2 são **experimentais, sem criptografia**. O formato 3
//! cifra conteúdo e metadados, mas continua experimental até a revisão de
//! segurança independente (ROADMAP, Fase 7): não guarde dados reais
//! importantes antes dela.
//!
//! Garantias:
//! - todo arquivo publicado foi gravado num temporário, recebeu flush, foi
//!   movido sem sobrescrever (`MoveFileExW` com write-through) e relido;
//! - o registro de commit só é gravado depois que todos os objetos e o
//!   manifest estão publicados e verificados;
//! - nada publicado é sobrescrito; só a coleta de lixo (Fase 10, `gc`)
//!   apaga, sob o lock: primeiro os commits que saem, depois o que nenhum
//!   commit restante usa (inclusive órfãos de snapshots interrompidos).

pub mod chunker;
mod codec;
pub mod envelope;
pub mod fault;
pub mod format;
#[doc(hidden)]
pub mod fuzzing;
mod gc;
pub mod inventory;
pub mod pack;
pub mod progress;
mod verify;
mod writer;

pub use chunker::{ChunkParams, Chunker, IndexKey};
pub use envelope::{EnvelopeError, Id};
pub use fault::FaultPoint;
#[cfg(any(test, feature = "fault-injection"))]
pub use fault::{CRASH_EXIT_CODE, FaultAction, FaultPlan};
pub use format::{
    CommitRecord, Entry, EntryKind, InvalidRecord, Manifest, Name, RepoHeader, SkipReason, Skipped,
    StreamEntry, Times,
};
pub use gc::GcRun;
pub use panda_crypto::{KdfParams, RecoveryKey, SecretKey};
pub use verify::{
    GcItem, GcPlan, NonceAudit, Problem, SnapshotCheck, SnapshotState, UNREADABLE_NOW, VerifyLevel,
    VerifyReport,
};
pub use writer::{AddedEntry, CapturedFile, CommitOutcome, EntryMeta, SnapshotWriter};

use envelope::Kind;
use fault::Faults;
use panda_fs_windows::{FsError, lock::FileLock, perf, reparse};
use serde::Serialize;
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const HEADER_FILE: &str = "PANDA-REPOSITORY";
pub const LOCK_FILE: &str = "repo.lock";
/// Formato 2: chave do identificador de pedaço. Sem proteção na Fase 6
/// (RISKS R38); a Fase 7 a coloca sob a senha.
pub const KEY_FILE: &str = "index.key";
pub const OBJECTS_DIR: &str = "objects";
pub const MANIFESTS_DIR: &str = "manifests";
pub const COMMITS_DIR: &str = "commits";
pub const JOURNAL_DIR: &str = "journal";
pub const TMP_DIR: &str = "tmp";
/// Formato 3: pasta das chaves.
pub const KEYS_DIR: &str = "keys";
pub const KEYSET_FILE: &str = "keyset";
pub const PASSWORD_FILE: &str = "password";
pub const RECOVERY_FILE: &str = "recovery";
/// Tamanho mínimo da senha (caracteres).
pub const MIN_PASSWORD_CHARS: usize = 10;
const MAX_KEY_FILE_BYTES: u64 = 1024 * 1024;
const DATA_DIRS: [&str; 5] = [
    OBJECTS_DIR,
    MANIFESTS_DIR,
    COMMITS_DIR,
    JOURNAL_DIR,
    TMP_DIR,
];
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, thiserror::Error)]
pub enum RepoError {
    #[error("a pasta não contém um repositório do PANDA BACKUP")]
    NotARepository,
    #[error(
        "a pasta de destino não está vazia; um repositório novo só é criado em pasta vazia ou inexistente"
    )]
    NotEmpty,
    #[error("a pasta onde o repositório seria criado não existe")]
    ParentMissing,
    #[error(transparent)]
    Envelope(#[from] EnvelopeError),
    #[error(transparent)]
    Invalid(#[from] InvalidRecord),
    #[error("{record} com JSON inválido: {detail}")]
    Json {
        record: &'static str,
        detail: String,
    },
    #[error("estrutura do repositório incompleta: falta a pasta {0}")]
    MissingDir(&'static str),
    #[error("{0} não encontrado no repositório")]
    FileMissing(&'static str),
    #[error("outro processo está usando este repositório; tente novamente")]
    Busy,
    #[error(transparent)]
    Fs(#[from] FsError),
    #[error("{op}: {source}")]
    Io {
        op: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("o objeto {0} já existe no repositório mas está corrompido; nada foi sobrescrito")]
    ObjectCorrupt(String),
    #[error("o objeto {0} não existe no repositório")]
    ObjectMissing(String),
    /// Formato 4: pacote (ou arquivo de índice) que não confere.
    #[error("pacote ou índice do repositório corrompido: {0}")]
    PackCorrupt(String),
    #[error("este repositório não guarda os pedaços em pacotes (formato {0})")]
    NotPacked(u16),
    #[error("a releitura após a gravação falhou ({0}); o snapshot não foi concluído")]
    VerifyAfterWrite(&'static str),
    #[error("caminho de entrada inválido: {0}")]
    InvalidEntryPath(String),
    #[error("caminho repetido no snapshot: {0}")]
    DuplicatePath(String),
    #[error("identificador de snapshot inválido")]
    InvalidSnapshotId,
    #[error("o snapshot {0} já existe neste repositório")]
    SnapshotExists(String),
    #[error("o snapshot {0} não existe neste repositório")]
    SnapshotNotFound(String),
    #[error("o manifest excede o limite de tamanho")]
    ManifestTooLarge,
    #[error("falha injetada para teste em {0}")]
    FaultInjected(&'static str),
    #[error(
        "{record} na versão {version}, que esta versão do aplicativo não conhece; atualize o aplicativo"
    )]
    UnsupportedRecordVersion { record: &'static str, version: u16 },
    #[error(
        "a chave do repositório ({KEY_FILE}) não foi encontrada; sem ela os pedaços não podem ser conferidos. Ela nunca é recriada: recupere o arquivo de uma cópia do repositório"
    )]
    IndexKeyMissing,
    #[error(
        "a chave do repositório ({KEY_FILE}) está corrompida ou não pertence a este repositório; ela nunca é recriada: recupere o arquivo de uma cópia do repositório"
    )]
    IndexKeyInvalid,
    #[error("não foi possível gerar uma chave aleatória segura")]
    Random,
    #[error("parâmetros de divisão em pedaços inválidos: {0}")]
    InvalidChunkParams(String),
    #[error("formato {0} não pode ser criado cifrado (use 3, 4 ou 5)")]
    UnsupportedNewFormat(u16),
    #[error("este repositório é protegido por senha; informe a senha ou a chave de recuperação")]
    Locked,
    #[error("senha incorreta (ou o arquivo da senha foi alterado)")]
    WrongPassword,
    #[error("chave de recuperação incorreta (ou o arquivo da chave de recuperação foi alterado)")]
    WrongRecoveryKey,
    #[error(
        "a chave lembrada neste computador não abre este repositório; use a senha ou a chave de recuperação"
    )]
    RememberedKeyRejected,
    #[error("chaves do repositório inválidas: {0}")]
    KeysInvalid(String),
    #[error(
        "falta o arquivo {0} das chaves do repositório; ele nunca é recriado: recupere-o de uma cópia do repositório"
    )]
    KeysMissing(&'static str),
    #[error("senha fraca: {0}")]
    WeakPassword(String),
    #[error("criptografia: {0}")]
    Crypto(String),
    #[error("este repositório não usa senha (formato {0})")]
    NotEncrypted(u16),
    #[error("{0}: conteúdo comprimido inválido ({1})")]
    Codec(&'static str, &'static str),
    #[error(
        "o cabeçalho diz que o repositório não é cifrado, mas a pasta tem {0} de um repositório cifrado (formato 3); o cabeçalho pode ter sido trocado. Nada foi lido nem gravado"
    )]
    EncryptedTraces(&'static str),
    #[error("coleta de lixo não feita, nada foi apagado: {0}")]
    GcBlocked(String),
    /// A coleta parou depois de começar a apagar. Os snapshots que ficam
    /// estão inteiros (commits saem antes dos dados); `removed` saíram.
    #[error(
        "coleta de lixo interrompida depois de remover {n} snapshot(s) do repositório ({cause}: {detail}); os que ficam estão inteiros e a próxima coleta termina o serviço",
        n = removed.len()
    )]
    GcInterrupted {
        removed: Vec<String>,
        cause: &'static str,
        detail: String,
    },
}

impl RepoError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotARepository => "repo.not_a_repository",
            Self::NotEmpty => "repo.not_empty",
            Self::ParentMissing => "repo.parent_missing",
            Self::Envelope(
                EnvelopeError::UnsupportedVersion { .. }
                | EnvelopeError::UnsupportedCodec { .. }
                | EnvelopeError::UnsupportedCrypto { .. },
            ) => "repo.unsupported_format",
            Self::Envelope(EnvelopeError::AuthFailed(_) | EnvelopeError::UnknownKey(_)) => {
                "repo.auth_failed"
            }
            Self::Envelope(_) => "repo.corrupt",
            Self::Invalid(_) | Self::Json { .. } => "repo.invalid_record",
            Self::MissingDir(_) => "repo.structure_missing",
            Self::FileMissing(_) => "repo.file_missing",
            Self::Busy => "repo.busy",
            Self::Fs(FsError::ReparsePoint) => "repo.reparse_point",
            Self::Fs(_) | Self::Io { .. } => "repo.io_error",
            Self::ObjectCorrupt(_) => "repo.object_corrupt",
            Self::ObjectMissing(_) => "repo.object_missing",
            Self::PackCorrupt(_) => "repo.pack_corrupt",
            Self::NotPacked(_) => "repo.not_packed",
            Self::VerifyAfterWrite(_) => "repo.verify_after_write_failed",
            Self::InvalidEntryPath(_) => "repo.invalid_entry_path",
            Self::DuplicatePath(_) => "repo.duplicate_path",
            Self::InvalidSnapshotId => "repo.invalid_snapshot_id",
            Self::SnapshotExists(_) => "repo.snapshot_exists",
            Self::SnapshotNotFound(_) => "repo.snapshot_not_found",
            Self::ManifestTooLarge => "repo.manifest_too_large",
            Self::FaultInjected(_) => "repo.fault_injected",
            Self::UnsupportedRecordVersion { .. } => "repo.unsupported_format",
            Self::IndexKeyMissing => "repo.key_missing",
            Self::IndexKeyInvalid => "repo.key_invalid",
            Self::Random => "repo.random_failed",
            Self::InvalidChunkParams(_) => "repo.invalid_chunk_params",
            Self::UnsupportedNewFormat(_) => "repo.unsupported_format",
            Self::Locked => "repo.locked",
            Self::WrongPassword => "repo.wrong_password",
            Self::WrongRecoveryKey => "repo.wrong_recovery_key",
            Self::RememberedKeyRejected => "repo.remembered_key_rejected",
            Self::KeysInvalid(_) => "repo.keys_invalid",
            Self::KeysMissing(_) => "repo.keys_missing",
            Self::WeakPassword(_) => "repo.weak_password",
            Self::Crypto(_) => "repo.crypto_error",
            Self::NotEncrypted(_) => "repo.not_encrypted",
            Self::Codec(..) => "repo.corrupt",
            Self::EncryptedTraces(_) => "repo.downgraded",
            Self::GcBlocked(_) => "repo.gc_blocked",
            Self::GcInterrupted { .. } => "repo.gc_interrupted",
        }
    }

    pub(crate) fn io(op: &'static str, source: std::io::Error) -> Self {
        Self::Io { op, source }
    }
}

/// Data/hora UTC, RFC 3339 com microssegundos, ordenável como texto.
pub fn now_utc() -> String {
    let fmt = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]Z"
    );
    time::OffsetDateTime::now_utc()
        .format(&fmt)
        .unwrap_or_else(|_| "1970-01-01T00:00:00.000000Z".to_owned())
}

#[derive(Debug, Clone)]
pub struct RepoPaths {
    pub root: PathBuf,
    pub header: PathBuf,
    pub key: PathBuf,
    pub lock: PathBuf,
    pub objects: PathBuf,
    pub manifests: PathBuf,
    pub commits: PathBuf,
    pub journal: PathBuf,
    pub tmp: PathBuf,
    pub keys: PathBuf,
    /// Formato 4: pacotes e índice do repositório.
    pub packs: PathBuf,
    pub index: PathBuf,
    pub keyset: PathBuf,
    pub password_slot: PathBuf,
    pub recovery_slot: PathBuf,
}

impl RepoPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            header: root.join(HEADER_FILE),
            key: root.join(KEY_FILE),
            lock: root.join(LOCK_FILE),
            objects: root.join(OBJECTS_DIR),
            manifests: root.join(MANIFESTS_DIR),
            commits: root.join(COMMITS_DIR),
            journal: root.join(JOURNAL_DIR),
            tmp: root.join(TMP_DIR),
            keys: root.join(KEYS_DIR),
            packs: root.join(pack::PACKS_DIR),
            index: root.join(pack::INDEX_DIR),
            keyset: root.join(KEYS_DIR).join(KEYSET_FILE),
            password_slot: root.join(KEYS_DIR).join(PASSWORD_FILE),
            recovery_slot: root.join(KEYS_DIR).join(RECOVERY_FILE),
            root,
        }
    }

    pub fn object(&self, id: Id) -> PathBuf {
        let hex = id.to_hex();
        self.objects.join(&hex[..2]).join(hex)
    }

    pub fn manifest(&self, id: Id) -> PathBuf {
        self.manifests.join(id.to_hex())
    }

    pub fn commit(&self, snapshot_id: &str) -> PathBuf {
        self.commits.join(snapshot_id)
    }

    pub fn journal_entry(&self, snapshot_id: &str) -> PathBuf {
        self.journal.join(snapshot_id)
    }
}

/// Resultado da criação de um repositório.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitOutcome {
    pub header: RepoHeader,
    /// `None` se a permissão restrita (usuário + SYSTEM) foi aplicada; senão
    /// o motivo (ex.: sistema de arquivos sem ACLs).
    pub acl_not_applied: Option<String>,
}

/// O que a recuperação fez ao abrir o repositório.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryReport {
    /// Snapshots com commit válido cujo journal ficou para trás (queda
    /// depois do commit): concluídos.
    pub completed: Vec<String>,
    /// Snapshots interrompidos antes do commit: abandonados. Seus objetos
    /// ficam como órfãos (nunca apagados nesta fase).
    pub abandoned: Vec<String>,
    /// Journals que não puderam ser resolvidos (mantidos intactos).
    pub unresolved: Vec<String>,
    pub temp_files_removed: u32,
}

impl RecoveryReport {
    pub fn is_empty(&self) -> bool {
        self.completed.is_empty()
            && self.abandoned.is_empty()
            && self.unresolved.is_empty()
            && self.temp_files_removed == 0
    }
}

pub(crate) enum Published {
    Created,
    AlreadyExisted,
}

/// Pontos de falha de cada etapa de uma publicação.
#[derive(Clone, Copy, Default)]
pub(crate) struct StagePoints {
    pub temp_written: Option<FaultPoint>,
    pub before_publish: Option<FaultPoint>,
    pub published: Option<FaultPoint>,
}

/// Repositório aberto. Mantém o lock exclusivo enquanto existir.
#[derive(Debug)]
pub struct Repository {
    paths: RepoPaths,
    header: RepoHeader,
    /// Formato 2: chave e divisor de pedaços.
    key: Option<IndexKey>,
    chunker: Option<Chunker>,
    /// Formato 3: chave mestra e chaves do repositório (só em memória,
    /// zeradas ao descartar).
    master: Option<SecretKey>,
    keyset: Option<panda_crypto::Keyset>,
    /// BLAKE3 do arquivo de cabeçalho (liga o keyset ao cabeçalho).
    header_hash: [u8; 32],
    /// Formato 4: índice dos pacotes e pacote em montagem.
    packs: Option<pack::PackStore>,
    _lock: FileLock,
    faults: Faults,
}

fn acquire_lock(paths: &RepoPaths) -> Result<FileLock, RepoError> {
    panda_fs_windows::lock::acquire(&paths.lock, LOCK_TIMEOUT).map_err(|e| match e {
        panda_fs_windows::lock::LockError::Timeout => RepoError::Busy,
        panda_fs_windows::lock::LockError::Fs(f) => RepoError::Fs(f),
    })
}

fn refuse_reparse(path: &Path) -> Result<(), RepoError> {
    if reparse::is_reparse_point(path).map_err(|e| RepoError::io("verificar reparse point", e))? {
        return Err(FsError::ReparsePoint.into());
    }
    Ok(())
}

/// Como abrir um repositório protegido por senha (formato 3). Ignorado
/// nos formatos 1 e 2.
#[derive(Debug, Default, Clone)]
pub enum Credentials {
    #[default]
    None,
    Password(zeroize::Zeroizing<Vec<u8>>),
    Recovery(RecoveryKey),
    /// Chave mestra lembrada neste computador (DPAPI, fora do repositório).
    Master(SecretKey),
}

impl Credentials {
    pub fn password(p: &str) -> Self {
        Self::Password(zeroize::Zeroizing::new(p.as_bytes().to_vec()))
    }
}

/// Confere a regra de senha (mínimo de caracteres; nada mais é exigido).
pub fn check_password(password: &[u8]) -> Result<(), RepoError> {
    let chars = std::str::from_utf8(password)
        .map(|s| s.chars().count())
        .map_err(|_| RepoError::WeakPassword("a senha precisa ser texto válido".into()))?;
    if chars < MIN_PASSWORD_CHARS {
        return Err(RepoError::WeakPassword(format!(
            "use pelo menos {MIN_PASSWORD_CHARS} caracteres"
        )));
    }
    Ok(())
}

fn crypto_err(e: panda_crypto::CryptoError) -> RepoError {
    RepoError::Crypto(e.to_string())
}

/// Contextos autenticados das chaves (formato 3).
fn slot_context(repository_id: &str, kind: Kind) -> Vec<u8> {
    envelope::context(kind, repository_id, "")
}

fn keyset_context(repository_id: &str, header_hash: &[u8; 32]) -> Vec<u8> {
    envelope::context(
        Kind::Keyset,
        repository_id,
        &blake3::Hash::from_bytes(*header_hash).to_hex(),
    )
}

/// Lê um arquivo de chave (formato 3): envelope v1 com o conteúdo selado.
fn read_key_file(path: &Path, kind: Kind, what: &'static str) -> Result<Vec<u8>, RepoError> {
    refuse_reparse(path)?;
    let bytes = match read_file(path, MAX_KEY_FILE_BYTES, what) {
        Ok(b) => b,
        Err(RepoError::FileMissing(_)) => return Err(RepoError::KeysMissing(what)),
        Err(e) => return Err(e),
    };
    let (payload, _) =
        envelope::open(kind, &bytes).map_err(|e| RepoError::KeysInvalid(format!("{what}: {e}")))?;
    Ok(payload.to_vec())
}

/// Grava um arquivo de chave substituindo o anterior de forma atômica
/// (temporário + flush + rename com write-through) e o relê.
fn write_key_file(
    path: &Path,
    kind: Kind,
    sealed: &[u8],
    what: &'static str,
) -> Result<(), RepoError> {
    let (bytes, _) = envelope::seal(kind, sealed);
    panda_fs_windows::atomic::write_replace(path, &bytes)?;
    if read_key_file(path, kind, what)? != sealed {
        return Err(RepoError::VerifyAfterWrite(what));
    }
    Ok(())
}

/// Formato de um repositório novo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewRepoFormat {
    /// Formato 1 (pedaços fixos). Só para testes de compatibilidade.
    V1,
    /// Formato 2 com os tamanhos dados.
    V2(ChunkParams),
}

impl NewRepoFormat {
    pub const DEFAULT: Self = Self::V2(ChunkParams {
        min: format::DEFAULT_CHUNK_MIN,
        avg: format::DEFAULT_CHUNK_AVG,
        max: format::DEFAULT_CHUNK_MAX,
    });
}

/// Lê e confere o arquivo de chave. `check` = valor do cabeçalho.
fn read_key(paths: &RepoPaths, check: Option<&str>) -> Result<IndexKey, RepoError> {
    refuse_reparse(&paths.key)?;
    if !paths.key.exists() {
        return Err(RepoError::IndexKeyMissing);
    }
    let limit = (chunker::KEY_LEN as u64) + envelope::OVERHEAD;
    let bytes = zeroize::Zeroizing::new(match read_file(&paths.key, limit, "chave") {
        Ok(b) => b,
        Err(RepoError::FileMissing(_)) => return Err(RepoError::IndexKeyMissing),
        Err(RepoError::Io { .. } | RepoError::Fs(_)) => {
            return Err(RepoError::IndexKeyInvalid);
        }
        Err(e) => return Err(e),
    });
    let key = match envelope::open(Kind::IndexKey, &bytes) {
        Ok((payload, _)) => IndexKey::from_bytes(payload).ok_or(RepoError::IndexKeyInvalid)?,
        Err(_) => return Err(RepoError::IndexKeyInvalid),
    };
    if let Some(c) = check
        && key.check_value() != c
    {
        return Err(RepoError::IndexKeyInvalid);
    }
    Ok(key)
}

impl Repository {
    /// Cria um repositório vazio **formato 2, sem senha** em `root`
    /// (inexistente ou vazia). Não sobrescreve nada: se a pasta já tem
    /// conteúdo, falha. Repositórios novos da CLI usam
    /// [`init_encrypted`](Self::init_encrypted) (formato 3).
    pub fn init(root: &Path, app_version: &str) -> Result<InitOutcome, RepoError> {
        Self::init_with(root, app_version, NewRepoFormat::DEFAULT)
    }

    /// Prepara uma pasta nova (ou de criação interrompida): lock, permissão
    /// restrita e pastas de dados.
    fn prepare_new(root: &Path) -> Result<(RepoPaths, FileLock, Option<String>), RepoError> {
        let paths = RepoPaths::new(root);
        refuse_reparse(root)?;
        if root.exists() {
            if !root.is_dir() {
                return Err(RepoError::NotEmpty);
            }
            if !is_empty_or_incomplete_init(&paths)? {
                return Err(RepoError::NotEmpty);
            }
        } else {
            match root.parent() {
                Some(p) if p.as_os_str().is_empty() || p.is_dir() => {}
                _ => return Err(RepoError::ParentMissing),
            }
            std::fs::create_dir(root)
                .map_err(|e| RepoError::io("criar pasta do repositório", e))?;
            refuse_reparse(root)?;
        }
        let lock = acquire_lock(&paths)?;
        // Revalida sob o lock (outro processo pode ter iniciado ao mesmo tempo).
        if !is_empty_or_incomplete_init(&paths)? {
            return Err(RepoError::NotEmpty);
        }

        let acl_not_applied = panda_fs_windows::acl::restrict_to_current_user(root)
            .err()
            .map(|e| e.to_string());
        if let Some(reason) = &acl_not_applied {
            tracing::warn!(%reason, "permissão restrita não aplicada à pasta do repositório");
        }
        for d in DATA_DIRS {
            let p = root.join(d);
            match std::fs::create_dir(&p) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(RepoError::io("criar pasta do repositório", e)),
            }
            refuse_reparse(&p)?;
        }
        Ok((paths, lock, acl_not_applied))
    }

    fn write_header(paths: &RepoPaths, header: &RepoHeader) -> Result<(), RepoError> {
        let json = to_json(header, "cabeçalho")?;
        let (bytes, _) = envelope::seal(Kind::RepoHeader, &json);
        // O cabeçalho é gravado por último: sua presença marca o repositório.
        panda_fs_windows::atomic::write_new(&paths.header, &bytes).map_err(|e| match e {
            FsError::AlreadyExists => RepoError::NotEmpty,
            other => other.into(),
        })
    }

    fn new_header(
        app_version: &str,
        format_version: u16,
        algorithms: format::Algorithms,
    ) -> RepoHeader {
        RepoHeader {
            format: format::FORMAT_NAME.into(),
            format_version,
            repository_id: uuid::Uuid::new_v4().to_string(),
            created_at: now_utc(),
            created_by_app_version: app_version.into(),
            stability: if format_version >= format::REPO_FORMAT_V3 {
                format::STABILITY_ENCRYPTED.into()
            } else {
                format::STABILITY_EXPERIMENTAL.into()
            },
            algorithms,
        }
    }

    /// Como [`init`](Self::init), escolhendo o formato (1 ou 2, sem senha).
    pub fn init_with(
        root: &Path,
        app_version: &str,
        new_format: NewRepoFormat,
    ) -> Result<InitOutcome, RepoError> {
        if let NewRepoFormat::V2(p) = new_format {
            p.validate().map_err(RepoError::InvalidChunkParams)?;
        }
        let (paths, _lock, acl_not_applied) = Self::prepare_new(root)?;

        let (format_version, algorithms) = match new_format {
            NewRepoFormat::V1 => {
                if paths.key.exists() {
                    return Err(RepoError::NotEmpty);
                }
                (format::REPO_FORMAT_V1, format::Algorithms::v1())
            }
            NewRepoFormat::V2(p) => {
                // Criação interrompida antes do cabeçalho pode ter deixado a
                // chave: ela é reaproveitada (nunca apagada nem trocada).
                let key = if paths.key.exists() {
                    read_key(&paths, None).map_err(|_| RepoError::NotEmpty)?
                } else {
                    let key = IndexKey::generate().map_err(|_| RepoError::Random)?;
                    let (bytes, _) = envelope::seal(Kind::IndexKey, key.bytes());
                    let bytes = zeroize::Zeroizing::new(bytes);
                    panda_fs_windows::atomic::write_new(&paths.key, &bytes).map_err(
                        |e| match e {
                            FsError::AlreadyExists => RepoError::NotEmpty,
                            other => other.into(),
                        },
                    )?;
                    // Releitura: a chave no disco é a que vai identificar
                    // todos os pedaços.
                    let back = read_key(&paths, None)?;
                    if back.bytes() != key.bytes() {
                        return Err(RepoError::VerifyAfterWrite("chave"));
                    }
                    key
                };
                (
                    format::REPO_FORMAT_V2,
                    format::Algorithms::v2(p.min, p.avg, p.max, key.check_value()),
                )
            }
        };
        let header = Self::new_header(app_version, format_version, algorithms);
        header.validate()?;
        Self::write_header(&paths, &header)?;
        tracing::info!(repository_id = %header.repository_id, "repositório criado");
        Ok(InitOutcome {
            header,
            acl_not_applied,
        })
    }

    /// Cria um repositório **formato 3** (cifrado) com a senha dada.
    /// Devolve a chave de recuperação, que deve ser mostrada ao usuário uma
    /// única vez: ela não fica guardada em lugar nenhum além do que ela
    /// mesma abre.
    ///
    /// Ordem: chaves (`keys\`) → releitura e conferência das três formas
    /// de abrir → cabeçalho por último. Uma criação interrompida não deixa
    /// cabeçalho; os arquivos de `keys\` dela não protegem nada e são
    /// substituídos por uma nova criação na mesma pasta.
    pub fn init_encrypted(
        root: &Path,
        app_version: &str,
        params: ChunkParams,
        password: &[u8],
        kdf: KdfParams,
    ) -> Result<(InitOutcome, RecoveryKey), RepoError> {
        Self::init_encrypted_format(
            root,
            app_version,
            params,
            password,
            kdf,
            format::REPO_FORMAT_V3,
        )
    }

    /// Como [`init_encrypted`](Self::init_encrypted), no formato cifrado
    /// pedido: 3 (um arquivo por pedaço), 4 (pacotes, Fase 14b) ou 5
    /// (pacotes, tabela da chave e preenchimento, R140).
    pub fn init_encrypted_format(
        root: &Path,
        app_version: &str,
        params: ChunkParams,
        password: &[u8],
        kdf: KdfParams,
        format_version: u16,
    ) -> Result<(InitOutcome, RecoveryKey), RepoError> {
        params.validate().map_err(RepoError::InvalidChunkParams)?;
        let algorithms = match format_version {
            format::REPO_FORMAT_V3 => format::Algorithms::v3(params.min, params.avg, params.max),
            format::REPO_FORMAT_V4 => format::Algorithms::v4(params.min, params.avg, params.max),
            format::REPO_FORMAT_V5 => format::Algorithms::v5(params.min, params.avg, params.max),
            other => return Err(RepoError::UnsupportedNewFormat(other)),
        };
        let packed = format_version >= format::REPO_FORMAT_V4;
        check_password(password)?;
        kdf.validate().map_err(crypto_err)?;
        let (paths, _lock, acl_not_applied) = Self::prepare_new(root)?;
        match std::fs::create_dir(&paths.keys) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(RepoError::io("criar pasta das chaves", e)),
        }
        refuse_reparse(&paths.keys)?;
        if packed {
            for dir in [&paths.packs, &paths.index] {
                match std::fs::create_dir(dir) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(RepoError::io("criar pasta de pacotes", e)),
                }
                refuse_reparse(dir)?;
            }
        }

        let header = Self::new_header(app_version, format_version, algorithms);
        header.validate()?;
        let json = to_json(&header, "cabeçalho")?;
        let (header_bytes, _) = envelope::seal(Kind::RepoHeader, &json);
        let header_hash = *blake3::hash(&header_bytes).as_bytes();
        let repo_id = header.repository_id.as_str();

        let master = SecretKey::generate().map_err(crypto_err)?;
        let keyset = panda_crypto::Keyset::generate().map_err(crypto_err)?;
        let recovery = RecoveryKey::generate().map_err(crypto_err)?;
        let sealed_keyset = keyset
            .seal(&master, &keyset_context(repo_id, &header_hash))
            .map_err(crypto_err)?;
        let pw_slot = panda_crypto::wrap_master(
            &master,
            &panda_crypto::Unlock::Password(password),
            kdf,
            &slot_context(repo_id, Kind::PasswordSlot),
        )
        .map_err(crypto_err)?;
        let rk_slot = panda_crypto::wrap_master(
            &master,
            &panda_crypto::Unlock::Recovery(&recovery),
            kdf,
            &slot_context(repo_id, Kind::RecoverySlot),
        )
        .map_err(crypto_err)?;
        write_key_file(&paths.keyset, Kind::Keyset, &sealed_keyset, "keyset")?;
        write_key_file(
            &paths.recovery_slot,
            Kind::RecoverySlot,
            &rk_slot,
            "chave de recuperação",
        )?;
        write_key_file(&paths.password_slot, Kind::PasswordSlot, &pw_slot, "senha")?;

        // Antes de existir o repositório: senha e chave de recuperação lidas
        // do disco precisam abrir a mesma chave mestra e o mesmo keyset.
        let by_pw = Self::unlock_master(
            &paths,
            repo_id,
            &Credentials::Password(zeroize::Zeroizing::new(password.to_vec())),
        )?;
        let by_rk = Self::unlock_master(&paths, repo_id, &Credentials::Recovery(recovery.clone()))?;
        if by_pw != master || by_rk != master {
            return Err(RepoError::VerifyAfterWrite("chaves"));
        }
        let back = Self::open_keyset(&paths, repo_id, &header_hash, &master)?;
        if back != keyset {
            return Err(RepoError::VerifyAfterWrite("chaves"));
        }

        panda_fs_windows::atomic::write_new(&paths.header, &header_bytes).map_err(|e| match e {
            FsError::AlreadyExists => RepoError::NotEmpty,
            other => other.into(),
        })?;
        tracing::info!(repository_id = %header.repository_id, "repositório cifrado criado");
        Ok((
            InitOutcome {
                header,
                acl_not_applied,
            },
            recovery,
        ))
    }

    /// Obtém a chave mestra a partir das credenciais.
    fn unlock_master(
        paths: &RepoPaths,
        repository_id: &str,
        creds: &Credentials,
    ) -> Result<SecretKey, RepoError> {
        match creds {
            Credentials::None => Err(RepoError::Locked),
            Credentials::Master(m) => Ok(m.clone()),
            Credentials::Password(pw) => {
                let slot = read_key_file(&paths.password_slot, Kind::PasswordSlot, "senha")?;
                panda_crypto::unwrap_master(
                    &slot,
                    &panda_crypto::Unlock::Password(pw),
                    &slot_context(repository_id, Kind::PasswordSlot),
                )
                .map_err(|e| match e {
                    panda_crypto::CryptoError::Auth => RepoError::WrongPassword,
                    other => RepoError::KeysInvalid(format!("senha: {other}")),
                })
            }
            Credentials::Recovery(rk) => {
                let slot = read_key_file(
                    &paths.recovery_slot,
                    Kind::RecoverySlot,
                    "chave de recuperação",
                )?;
                panda_crypto::unwrap_master(
                    &slot,
                    &panda_crypto::Unlock::Recovery(rk),
                    &slot_context(repository_id, Kind::RecoverySlot),
                )
                .map_err(|e| match e {
                    panda_crypto::CryptoError::Auth => RepoError::WrongRecoveryKey,
                    other => RepoError::KeysInvalid(format!("chave de recuperação: {other}")),
                })
            }
        }
    }

    fn open_keyset(
        paths: &RepoPaths,
        repository_id: &str,
        header_hash: &[u8; 32],
        master: &SecretKey,
    ) -> Result<panda_crypto::Keyset, RepoError> {
        let sealed = read_key_file(&paths.keyset, Kind::Keyset, "keyset")?;
        panda_crypto::Keyset::open(master, &sealed, &keyset_context(repository_id, header_hash))
            .map_err(|e| match e {
                panda_crypto::CryptoError::Auth => RepoError::KeysInvalid(
                    "o cabeçalho ou o arquivo de chaves foi alterado (a autenticação falhou)"
                        .into(),
                ),
                other => RepoError::KeysInvalid(other.to_string()),
            })
    }

    /// Lê o cabeçalho sem abrir o repositório (sem lock, sem recuperação):
    /// para saber se ele pede senha antes de pedi-la.
    pub fn probe(root: &Path) -> Result<RepoHeader, RepoError> {
        let paths = RepoPaths::new(root);
        refuse_reparse(root)?;
        if !root.is_dir() || !paths.header.is_file() {
            return Err(RepoError::NotARepository);
        }
        let (header, _) = read_record::<RepoHeader>(
            &paths.header,
            Kind::RepoHeader,
            format::MAX_HEADER_BYTES,
            "cabeçalho",
        )?;
        header.validate()?;
        Ok(header)
    }

    /// Cabeçalho a partir do conteúdo do arquivo (cópia remota: conferir de
    /// qual repositório é sem precisar do original).
    pub fn header_from_bytes(bytes: &[u8]) -> Result<RepoHeader, RepoError> {
        let (payload, _) = envelope::open(Kind::RepoHeader, bytes)?;
        let header: RepoHeader = parse_json(payload, "cabeçalho")?;
        header.validate()?;
        Ok(header)
    }

    /// Abre o repositório (lock exclusivo) e executa a recuperação de
    /// operações interrompidas. Formato 3 sem credenciais → [`RepoError::Locked`].
    pub fn open(root: &Path) -> Result<(Self, RecoveryReport), RepoError> {
        Self::open_with(root, &Credentials::None)
    }

    /// Como [`open`](Self::open), com as credenciais do formato 3.
    pub fn open_with(
        root: &Path,
        creds: &Credentials,
    ) -> Result<(Self, RecoveryReport), RepoError> {
        let paths = RepoPaths::new(root);
        refuse_reparse(root)?;
        if !root.is_dir() || !paths.header.is_file() {
            return Err(RepoError::NotARepository);
        }
        let lock = acquire_lock(&paths)?;
        let header_bytes = read_file(&paths.header, format::MAX_HEADER_BYTES, "cabeçalho")?;
        let header_hash = *blake3::hash(&header_bytes).as_bytes();
        let header = header_from_bytes(&header_bytes)?;
        let mut master = None;
        let mut keyset = None;
        let (key, chunker) = if header.is_encrypted() {
            refuse_reparse(&paths.keys)?;
            let m = Self::unlock_master(&paths, &header.repository_id, creds)?;
            let ks = match Self::open_keyset(&paths, &header.repository_id, &header_hash, &m) {
                Err(RepoError::KeysInvalid(_)) if matches!(creds, Credentials::Master(_)) => {
                    return Err(RepoError::RememberedKeyRejected);
                }
                other => other?,
            };
            let key = IndexKey::from_bytes(ks.index.bytes())
                .ok_or(RepoError::KeysInvalid("chave de índice".into()))?;
            let params = header
                .algorithms
                .chunk_params()
                .ok_or(RepoError::KeysInvalid("divisão em pedaços".into()))?;
            let chunker = if header.is_padded() {
                Chunker::with_gear(params, key.cdc_gear())
            } else {
                Chunker::new(params, key.cdc_seed())
            };
            master = Some(m);
            keyset = Some(ks);
            (Some(key), Some(chunker))
        } else {
            // Rebaixamento: cabeçalho "sem cifra" numa pasta com chaves ou
            // registros cifrados. Recusado aqui, sob o lock e antes de
            // qualquer recuperação ou gravação, sem depender do catálogo.
            refuse_encrypted_traces(&paths)?;
            match &header.algorithms.index_key {
                None => (None, None),
                Some(info) => {
                    let key = read_key(&paths, Some(&info.check))?;
                    let params = header
                        .algorithms
                        .chunk_params()
                        .ok_or(RepoError::IndexKeyInvalid)?;
                    let chunker = Chunker::new(params, key.cdc_seed());
                    (Some(key), Some(chunker))
                }
            }
        };
        for (dir, name) in [
            (&paths.objects, OBJECTS_DIR),
            (&paths.manifests, MANIFESTS_DIR),
            (&paths.commits, COMMITS_DIR),
            (&paths.journal, JOURNAL_DIR),
        ] {
            refuse_reparse(dir)?;
            if !dir.is_dir() {
                return Err(RepoError::MissingDir(name));
            }
        }
        if header.is_packed() {
            for (dir, name) in [
                (&paths.packs, pack::PACKS_DIR),
                (&paths.index, pack::INDEX_DIR),
            ] {
                refuse_reparse(dir)?;
                if !dir.is_dir() {
                    return Err(RepoError::MissingDir(name));
                }
            }
        }
        refuse_reparse(&paths.tmp)?;
        if !paths.tmp.is_dir() {
            std::fs::create_dir(&paths.tmp).map_err(|e| RepoError::io("recriar tmp", e))?;
        }
        let packed = header.is_packed();
        let mut repo = Self {
            paths,
            header,
            key,
            chunker,
            master,
            keyset,
            header_hash,
            packs: None,
            _lock: lock,
            faults: Faults::default(),
        };
        let report = repo.recover()?;
        if packed {
            let index = repo.load_index()?;
            if !index.problems.is_empty() {
                tracing::error!(
                    problems = index.problems.len(),
                    "arquivos do índice do repositório não puderam ser usados"
                );
            }
            repo.packs = Some(pack::PackStore::new(index));
        }
        Ok((repo, report))
    }

    /// Formato 3: chave mestra (para "lembrar neste computador").
    pub fn master_key(&self) -> Option<&SecretKey> {
        self.master.as_ref()
    }

    /// Formato 3: troca a senha. Só o arquivo da senha é regravado (de
    /// forma atômica); nenhum dado é cifrado de novo. Conferido relendo.
    pub fn change_password(
        &mut self,
        new_password: &[u8],
        kdf: KdfParams,
    ) -> Result<(), RepoError> {
        let Some(master) = self.master.clone() else {
            return Err(RepoError::NotEncrypted(self.format_version()));
        };
        check_password(new_password)?;
        kdf.validate().map_err(crypto_err)?;
        let slot = panda_crypto::wrap_master(
            &master,
            &panda_crypto::Unlock::Password(new_password),
            kdf,
            &slot_context(self.id(), Kind::PasswordSlot),
        )
        .map_err(crypto_err)?;
        write_key_file(
            &self.paths.password_slot,
            Kind::PasswordSlot,
            &slot,
            "senha",
        )?;
        let back = Self::unlock_master(
            &self.paths,
            self.id(),
            &Credentials::Password(zeroize::Zeroizing::new(new_password.to_vec())),
        )?;
        if back != master {
            return Err(RepoError::VerifyAfterWrite("senha"));
        }
        tracing::info!(repository_id = %self.id(), "senha do repositório trocada");
        Ok(())
    }

    /// Formato 3: troca a chave de recuperação pela `new` (gerada e
    /// mostrada ao usuário **antes**). Só `keys\recovery` é regravado (de
    /// forma atômica) e conferido; a anterior deixa de abrir este
    /// repositório (cópias antigas do arquivo continuam abrindo cópias
    /// antigas do repositório).
    pub fn replace_recovery_key(&mut self, new: &RecoveryKey) -> Result<(), RepoError> {
        let Some(master) = self.master.clone() else {
            return Err(RepoError::NotEncrypted(self.format_version()));
        };
        let slot = panda_crypto::wrap_master(
            &master,
            &panda_crypto::Unlock::Recovery(new),
            KdfParams::FLOOR,
            &slot_context(self.id(), Kind::RecoverySlot),
        )
        .map_err(crypto_err)?;
        write_key_file(
            &self.paths.recovery_slot,
            Kind::RecoverySlot,
            &slot,
            "chave de recuperação",
        )?;
        let back =
            Self::unlock_master(&self.paths, self.id(), &Credentials::Recovery(new.clone()))?;
        if back != master {
            return Err(RepoError::VerifyAfterWrite("chave de recuperação"));
        }
        tracing::info!(repository_id = %self.id(), "chave de recuperação trocada");
        Ok(())
    }

    /// Parâmetros do Argon2id gravados no arquivo da senha.
    pub fn password_kdf_params(&self) -> Result<KdfParams, RepoError> {
        let slot = read_key_file(&self.paths.password_slot, Kind::PasswordSlot, "senha")?;
        panda_crypto::slot_info(&slot)
            .map(|(_, p)| p)
            .map_err(|e| RepoError::KeysInvalid(e.to_string()))
    }

    /// Rotação da chave de dados (formato já preparado; ainda sem comando
    /// na CLI). Só para testes nesta fase.
    #[cfg(any(test, feature = "fault-injection"))]
    pub fn rotate_data_key_for_tests(&mut self) -> Result<u32, RepoError> {
        let (Some(master), Some(ks)) = (self.master.clone(), self.keyset.as_mut()) else {
            return Err(RepoError::NotEncrypted(self.header.format_version));
        };
        let id = ks.rotate_data_key().map_err(crypto_err)?;
        let sealed = ks
            .seal(
                &master,
                &keyset_context(&self.header.repository_id, &self.header_hash),
            )
            .map_err(crypto_err)?;
        write_key_file(&self.paths.keyset, Kind::Keyset, &sealed, "keyset")?;
        Ok(id)
    }

    /// Formato 3: cifra um registro (objeto, manifest, commit, journal)
    /// com a chave da finalidade; formatos 1 e 2: envelope sem cifra.
    /// `name` = nome lógico autenticado (id do objeto ou do snapshot).
    pub(crate) fn seal_record(
        &self,
        kind: Kind,
        name: &str,
        plain: &[u8],
    ) -> Result<(Vec<u8>, Id), RepoError> {
        let Some(ks) = &self.keyset else {
            return Ok(envelope::seal(kind, plain));
        };
        let (key_id, key) = if kind == Kind::Object {
            ks.current_data_key()
        } else {
            (0, &ks.metadata)
        };
        // Formato 5 (R140): objetos preenchidos até o tamanho Padmé.
        let (codec, stored) = if kind == Kind::Object && self.header.is_padded() {
            let (c, s) = codec::encode_padded(plain);
            (c, std::borrow::Cow::Owned(s))
        } else {
            codec::encode(plain)
        };
        envelope::seal_encrypted(
            kind,
            codec,
            key_id,
            key,
            &envelope::context(kind, self.id(), name),
            &stored,
        )
        .map_err(crypto_err)
    }

    /// Desfaz [`seal_record`](Self::seal_record): confere o envelope,
    /// autentica, descomprime (no máximo `max_plain` bytes).
    pub(crate) fn open_record(
        &self,
        kind: Kind,
        name: &str,
        bytes: &[u8],
        max_plain: usize,
    ) -> Result<(Vec<u8>, Id), RepoError> {
        let Some(ks) = &self.keyset else {
            let (payload, id) = envelope::open(kind, bytes)?;
            if payload.len() > max_plain {
                return Err(EnvelopeError::LengthMismatch(kind.name()).into());
            }
            return Ok((payload.to_vec(), id));
        };
        let view = envelope::parse_encrypted(kind, bytes)?;
        // Objetos: chaves de dados (id ≥ 1); demais registros: chave de
        // metadados (id 0). Qualquer outra combinação é recusada.
        let key = match (kind == Kind::Object, view.key_id) {
            (true, 0) | (false, 1..) => None,
            (true, id) => ks.data_key(id),
            (false, 0) => Some(&ks.metadata),
        }
        .ok_or(EnvelopeError::UnknownKey(kind.name()))?;
        // Preenchimento: em objetos do formato 5, sempre; em qualquer outro
        // caso, nunca (o codec está na AAD; aqui a regra do formato).
        let padded = matches!(
            view.codec,
            envelope::CODEC_NONE_PADME | envelope::CODEC_ZSTD_PADME
        );
        if padded != (kind == Kind::Object && self.header.is_padded()) {
            return Err(EnvelopeError::UnsupportedCodec {
                kind: kind.name(),
                codec: view.codec,
            }
            .into());
        }
        let stored = view.decrypt(kind, key, &envelope::context(kind, self.id(), name))?;
        let plain = codec::decode(view.codec, &stored, max_plain)
            .map_err(|r| RepoError::Codec(kind.name(), r))?;
        Ok((plain, view.id))
    }

    /// Maior arquivo possível para um objeto com `len` bytes de conteúdo.
    pub(crate) fn object_file_limit(&self, len: u32) -> u64 {
        if self.header.is_padded() {
            return codec::padme(u64::from(len) + 1) + envelope::ENC_OVERHEAD;
        }
        u64::from(len)
            + if self.keyset.is_some() {
                envelope::ENC_OVERHEAD
            } else {
                envelope::OVERHEAD
            }
    }

    /// Confere um objeto lido do disco e devolve o conteúdo.
    pub(crate) fn decode_object(
        &self,
        id: Id,
        len: u32,
        bytes: &[u8],
    ) -> Result<Vec<u8>, RepoError> {
        let (plain, envelope_id) =
            self.open_record(Kind::Object, &id.to_hex(), bytes, len as usize)?;
        if plain.len() != len as usize || self.chunk_id(&plain, envelope_id) != id {
            return Err(RepoError::ObjectCorrupt(id.to_hex()));
        }
        Ok(plain)
    }

    pub fn paths(&self) -> &RepoPaths {
        &self.paths
    }

    pub fn header(&self) -> &RepoHeader {
        &self.header
    }

    pub fn id(&self) -> &str {
        &self.header.repository_id
    }

    pub(crate) fn segment_rule(&self) -> format::SegmentRule {
        self.header.algorithms.segment_rule()
    }

    /// Versão do formato do repositório (1, 2 ou 3).
    pub fn format_version(&self) -> u16 {
        self.header.format_version
    }

    /// Divisor de pedaços (formato 2).
    pub(crate) fn chunker(&self) -> Option<&Chunker> {
        self.chunker.as_ref()
    }

    /// Identificador de um pedaço: formato 1 = BLAKE3 do envelope (já
    /// calculado em `envelope_id`); formato 2 = HMAC do conteúdo.
    pub(crate) fn chunk_id(&self, payload: &[u8], envelope_id: Id) -> Id {
        match &self.key {
            None => envelope_id,
            Some(k) => k.chunk_id(payload),
        }
    }

    /// Confere a chave no disco contra a carregada (verificação).
    pub(crate) fn recheck_key(&self) -> Option<Result<(), RepoError>> {
        if let (Some(master), Some(ks)) = (&self.master, &self.keyset) {
            let check = Self::open_keyset(&self.paths, self.id(), &self.header_hash, master)
                .and_then(|back| {
                    if back == *ks {
                        Ok(())
                    } else {
                        Err(RepoError::KeysInvalid(
                            "o keyset mudou desde a abertura".into(),
                        ))
                    }
                })
                .and_then(|()| {
                    for (path, kind, what) in [
                        (&self.paths.password_slot, Kind::PasswordSlot, "senha"),
                        (
                            &self.paths.recovery_slot,
                            Kind::RecoverySlot,
                            "chave de recuperação",
                        ),
                    ] {
                        let slot = read_key_file(path, kind, what)?;
                        panda_crypto::slot_info(&slot)
                            .map_err(|e| RepoError::KeysInvalid(format!("{what}: {e}")))?;
                    }
                    Ok(())
                });
            return Some(check);
        }
        let info = self.header.algorithms.index_key.as_ref()?;
        Some(read_key(&self.paths, Some(&info.check)).map(|_| ()))
    }

    #[cfg(any(test, feature = "fault-injection"))]
    pub fn set_fault_plan(&mut self, plan: Option<FaultPlan>) {
        self.faults.set(plan);
    }

    /// Resolve journals deixados por processos que caíram e limpa `tmp\`.
    /// Seguro apenas sob o lock (garantido por `&mut self`).
    pub fn recover(&mut self) -> Result<RecoveryReport, RepoError> {
        let mut report = RecoveryReport::default();
        for name in list_names(&self.paths.journal)? {
            if !format::is_canonical_uuid(&name) {
                report.unresolved.push(name);
                continue;
            }
            if self.paths.commit(&name).exists() {
                match self.read_commit(&name) {
                    Ok(_) => {
                        remove_file(&self.paths.journal_entry(&name))?;
                        report.completed.push(name);
                    }
                    Err(e) => {
                        tracing::error!(snapshot = %name, code = e.code(), "commit ilegível; journal mantido");
                        report.unresolved.push(name);
                    }
                }
            } else {
                remove_file(&self.paths.journal_entry(&name))?;
                tracing::warn!(snapshot = %name, "snapshot interrompido antes do commit; abandonado");
                report.abandoned.push(name);
            }
        }
        for entry in read_dir(&self.paths.tmp)? {
            let path = entry.path();
            let is_file = entry
                .file_type()
                .map_err(|e| RepoError::io("ler tmp", e))?
                .is_file();
            if is_file {
                remove_file(&path)?;
                report.temp_files_removed += 1;
            }
        }
        if !report.is_empty() {
            tracing::info!(
                completed = report.completed.len(),
                abandoned = report.abandoned.len(),
                unresolved = report.unresolved.len(),
                temp_files_removed = report.temp_files_removed,
                "recuperação do repositório"
            );
        }
        Ok(report)
    }

    /// Lê e valida o registro de commit de um snapshot.
    pub fn read_commit(&self, snapshot_id: &str) -> Result<CommitRecord, RepoError> {
        if !format::is_canonical_uuid(snapshot_id) {
            return Err(RepoError::InvalidSnapshotId);
        }
        let path = self.paths.commit(snapshot_id);
        if !path.exists() {
            return Err(RepoError::SnapshotNotFound(snapshot_id.into()));
        }
        let bytes = read_file(&path, format::MAX_RECORD_BYTES, "registro de commit")?;
        self.commit_from_bytes(snapshot_id, &bytes)
    }

    /// Registro de commit a partir do arquivo lido (envelope, JSON e
    /// conferências).
    pub(crate) fn commit_from_bytes(
        &self,
        snapshot_id: &str,
        bytes: &[u8],
    ) -> Result<CommitRecord, RepoError> {
        let (payload, _) = self.open_record(
            Kind::Commit,
            snapshot_id,
            bytes,
            format::MAX_RECORD_BYTES as usize,
        )?;
        let rec: CommitRecord = parse_json(&payload, "registro de commit")?;
        rec.validate(self.id(), snapshot_id)?;
        Ok(rec)
    }

    /// Lê o commit e o manifest de um snapshot, validando ambos.
    pub fn read_snapshot(&self, snapshot_id: &str) -> Result<(CommitRecord, Manifest), RepoError> {
        let commit = self.read_commit(snapshot_id)?;
        let mid = Id::parse(&commit.manifest_id).ok_or(InvalidRecord {
            record: "registro de commit",
            reason: "manifest inválido".into(),
        })?;
        let manifest = self.read_manifest(mid, snapshot_id)?;
        if manifest.entries.len() as u64 != commit.entry_count
            || manifest.logical_bytes() != commit.logical_bytes
        {
            return Err(InvalidRecord {
                record: "registro de commit",
                reason: "totais não conferem com o manifest".into(),
            }
            .into());
        }
        Ok((commit, manifest))
    }

    pub(crate) fn read_manifest(&self, id: Id, snapshot_id: &str) -> Result<Manifest, RepoError> {
        let path = self.paths.manifest(id);
        if !path.exists() {
            return Err(RepoError::FileMissing("manifest"));
        }
        let bytes = read_file(&path, format::MAX_MANIFEST_BYTES, "manifest")?;
        self.manifest_from_bytes(id, snapshot_id, &bytes)
    }

    /// Manifest a partir do arquivo lido (envelope, identificador, versão,
    /// JSON e conferências).
    pub(crate) fn manifest_from_bytes(
        &self,
        id: Id,
        snapshot_id: &str,
        bytes: &[u8],
    ) -> Result<Manifest, RepoError> {
        let (payload, actual) = self.open_record(
            Kind::Manifest,
            snapshot_id,
            bytes,
            format::MAX_MANIFEST_BYTES as usize,
        )?;
        let payload = payload.as_slice();
        if actual != id {
            return Err(EnvelopeError::HashMismatch("manifest").into());
        }
        // A versão é lida antes do resto: um manifest de versão futura pode
        // ter campos que esta build recusaria como desconhecidos, e o erro
        // certo é "versão não suportada", não "corrompido".
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct VersionProbe {
            format_version: u16,
        }
        let probe: VersionProbe = parse_json(payload, "manifest")?;
        if !format::manifest_version_supported(probe.format_version) {
            return Err(RepoError::UnsupportedRecordVersion {
                record: "manifest",
                version: probe.format_version,
            });
        }
        let m: Manifest = parse_json(payload, "manifest")?;
        m.validate(self.id(), snapshot_id, self.segment_rule())?;
        Ok(m)
    }

    /// Lê um objeto (pedaço de conteúdo) conferindo o envelope, o
    /// identificador e o tamanho esperado. Devolve só o conteúdo.
    pub fn read_object(&self, id: Id, len: u32) -> Result<Vec<u8>, RepoError> {
        if self.packs.is_some() {
            return self.read_packed(id, len);
        }
        let path = self.paths.object(id);
        let bytes = read_file(&path, self.object_file_limit(len), "objeto")?;
        self.decode_object(id, len, &bytes)
            .map_err(|_| RepoError::ObjectCorrupt(id.to_hex()))
    }

    /// Confere um arquivo de objeto pelo nome, sem saber o tamanho esperado
    /// (Fase 11: arquivo tocado no repositório enquanto o monitor vigia).
    /// Sumiu: `ObjectMissing`; não confere: `ObjectCorrupt`.
    pub fn check_object_file(&self, id: Id) -> Result<(), RepoError> {
        if self.packs.is_some() {
            return self.check_packed_chunk(id);
        }
        let max = self.segment_rule().max();
        let path = self.paths.object(id);
        // Outros erros de leitura (arquivo preso por outro programa) voltam
        // como estão: quem chama tenta de novo depois.
        let bytes = match read_file(&path, self.object_file_limit(max), "objeto") {
            Ok(b) => b,
            Err(RepoError::FileMissing(_)) => return Err(RepoError::ObjectMissing(id.to_hex())),
            Err(RepoError::Envelope(_)) => return Err(RepoError::ObjectCorrupt(id.to_hex())),
            Err(e) => return Err(e),
        };
        let (plain, envelope_id) = self
            .open_record(Kind::Object, &id.to_hex(), &bytes, max as usize)
            .map_err(|_| RepoError::ObjectCorrupt(id.to_hex()))?;
        if self.chunk_id(&plain, envelope_id) != id {
            return Err(RepoError::ObjectCorrupt(id.to_hex()));
        }
        Ok(())
    }

    /// Identificadores dos snapshots com registro de commit (nomes válidos),
    /// em ordem; nomes inesperados vão para o segundo vetor.
    pub fn commit_names(&self) -> Result<(Vec<String>, Vec<String>), RepoError> {
        let mut ok = Vec::new();
        let mut unexpected = Vec::new();
        for n in list_names(&self.paths.commits)? {
            if format::is_canonical_uuid(&n) {
                ok.push(n);
            } else {
                unexpected.push(format!("{COMMITS_DIR}\\{n}"));
            }
        }
        Ok((ok, unexpected))
    }

    /// Grava `bytes` como arquivo novo e imutável em `dest`: temporário em
    /// `tmp\` → flush → rename sem sobrescrever (write-through).
    pub(crate) fn publish_new(
        &mut self,
        dest: &Path,
        bytes: &[u8],
        points: StagePoints,
    ) -> Result<Published, RepoError> {
        let (staged, _) = self.stage_new(bytes, points, false)?;
        self.finish_publish(staged, dest, points)
    }

    /// Primeira metade de [`publish_new`](Self::publish_new): grava o
    /// temporário com flush. Com `read_back`, relê o temporário **pelo
    /// mesmo handle** depois do flush e devolve o que leu (Fase 13e, R124:
    /// reabrir um arquivo recém-gravado de conteúdo cifrado ou comprimido
    /// faz o antivírus examiná-lo antes de liberar a leitura, ~3–4 ms por
    /// objeto). Abandonar o [`Staged`] apaga o temporário.
    pub(crate) fn stage_new(
        &mut self,
        bytes: &[u8],
        points: StagePoints,
        read_back: bool,
    ) -> Result<(Staged, Option<Vec<u8>>), RepoError> {
        let tmp_path = self.paths.tmp.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        let guard = TmpGuard {
            path: tmp_path.clone(),
            armed: true,
        };
        let written = perf::span(perf::Stage::ObjTmpWrite);
        let mut f = std::fs::OpenOptions::new()
            .read(read_back)
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| RepoError::io("criar temporário", e))?;
        f.write_all(bytes)
            .map_err(|e| RepoError::io("gravar temporário", e))?;
        drop(written);
        if let Some(p) = points.temp_written {
            self.faults.hit(p)?;
        }
        {
            let _flush = perf::span(perf::Stage::ObjFlush);
            f.sync_all()
                .map_err(|e| RepoError::io("flush do temporário", e))?;
        }
        let back = if read_back {
            let _s = perf::span(perf::Stage::ObjReadBack);
            let mut back = Vec::with_capacity(bytes.len());
            f.seek(std::io::SeekFrom::Start(0))
                .and_then(|_| (&mut f).take(bytes.len() as u64 + 1).read_to_end(&mut back))
                .map_err(|e| RepoError::io("reler temporário", e))?;
            if let Some(p) = points.temp_written
                && self.faults.corrupt_read_back(p)
                && let Some(b) = back.last_mut()
            {
                *b ^= 0xFF;
            }
            Some(back)
        } else {
            None
        };
        // O handle fecha antes do rename.
        drop(f);
        Ok((Staged { guard }, back))
    }

    /// Segunda metade de [`publish_new`](Self::publish_new): publica o
    /// temporário com rename sem sobrescrever (write-through).
    pub(crate) fn finish_publish(
        &mut self,
        staged: Staged,
        dest: &Path,
        points: StagePoints,
    ) -> Result<Published, RepoError> {
        let mut guard = staged.guard;
        if let Some(p) = points.before_publish {
            self.faults.hit(p)?;
        }
        let renamed = perf::span(perf::Stage::ObjRename);
        let result = panda_fs_windows::atomic::rename_no_replace(&guard.path, dest);
        drop(renamed);
        match result {
            Ok(()) => guard.armed = false,
            Err(FsError::AlreadyExists) => return Ok(Published::AlreadyExisted),
            Err(e) => return Err(e.into()),
        }
        if let Some(p) = points.published {
            self.faults.hit(p)?;
        }
        Ok(Published::Created)
    }
}

/// Temporário gravado com flush, ainda não publicado.
pub(crate) struct Staged {
    guard: TmpGuard,
}

/// Remove o temporário se a publicação não chegou ao rename.
struct TmpGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for TmpGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn is_empty_or_incomplete_init(paths: &RepoPaths) -> Result<bool, RepoError> {
    if paths.header.exists() {
        return Ok(false);
    }
    for entry in read_dir(&paths.root)? {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let ft = entry
            .file_type()
            .map_err(|e| RepoError::io("ler pasta", e))?;
        if (name == LOCK_FILE || name == KEY_FILE) && ft.is_file() {
            continue;
        }
        // Formato 3: chaves de uma criação interrompida (sem cabeçalho, não
        // protegem nada; uma nova criação as substitui).
        if name == KEYS_DIR && ft.is_dir() {
            let only_keys = read_dir(&entry.path())?.iter().all(|k| {
                let n = k.file_name();
                [KEYSET_FILE, PASSWORD_FILE, RECOVERY_FILE].contains(&n.to_string_lossy().as_ref())
                    && k.file_type().is_ok_and(|t| t.is_file())
            });
            if only_keys {
                continue;
            }
            return Ok(false);
        }
        let known = DATA_DIRS.contains(&name.as_ref())
            || name == pack::PACKS_DIR
            || name == pack::INDEX_DIR;
        if !(known && ft.is_dir() && read_dir(&entry.path())?.is_empty()) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(crate) fn read_dir(dir: &Path) -> Result<Vec<std::fs::DirEntry>, RepoError> {
    std::fs::read_dir(dir)
        .map_err(|e| RepoError::io("listar pasta", e))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| RepoError::io("listar pasta", e))
}

/// Nomes (UTF-8) dos arquivos de uma pasta, ordenados. Nomes não UTF-8
/// aparecem com substituição, para nunca serem ignorados em silêncio.
pub(crate) fn list_names(dir: &Path) -> Result<Vec<String>, RepoError> {
    let mut names: Vec<String> = read_dir(dir)?
        .into_iter()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    Ok(names)
}

fn remove_file(path: &Path) -> Result<(), RepoError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(RepoError::io("remover arquivo", e)),
    }
}

pub(crate) fn to_json<T: Serialize>(v: &T, record: &'static str) -> Result<Vec<u8>, RepoError> {
    serde_json::to_vec(v).map_err(|e| RepoError::Json {
        record,
        detail: e.to_string(),
    })
}

/// Lê um arquivo do repositório, valida o envelope e desserializa o JSON.
pub(crate) fn read_record<T: serde::de::DeserializeOwned>(
    path: &Path,
    kind: Kind,
    limit: u64,
    record: &'static str,
) -> Result<(T, Id), RepoError> {
    let bytes = read_file(path, limit, record)?;
    let (payload, id) = envelope::open(kind, &bytes)?;
    Ok((parse_json(payload, record)?, id))
}

/// Cabeçalho do repositório a partir do arquivo lido.
pub(crate) fn header_from_bytes(bytes: &[u8]) -> Result<RepoHeader, RepoError> {
    let (payload, _) = envelope::open(Kind::RepoHeader, bytes)?;
    let header: RepoHeader = parse_json(payload, "cabeçalho")?;
    header.validate()?;
    Ok(header)
}

fn parse_json<T: serde::de::DeserializeOwned>(
    payload: &[u8],
    record: &'static str,
) -> Result<T, RepoError> {
    serde_json::from_slice(payload).map_err(|e| RepoError::Json {
        record,
        detail: e.to_string().chars().take(200).collect(),
    })
}

/// Procura sinais de formato 3 numa pasta cujo cabeçalho diz formato 1/2:
/// a pasta `keys` ou um commit/entrada do journal em envelope cifrado
/// (versão 2). Lê só os 6 primeiros bytes de cada registro.
fn refuse_encrypted_traces(paths: &RepoPaths) -> Result<(), RepoError> {
    if std::fs::symlink_metadata(&paths.keys).is_ok() {
        return Err(RepoError::EncryptedTraces("a pasta de chaves (keys)"));
    }
    // Revisão R45: pacotes e índices só existem no formato 4 (cifrado).
    for (dir, what) in [
        (&paths.packs, "a pasta de pacotes (packs)"),
        (&paths.index, "a pasta de índices (index)"),
    ] {
        if std::fs::symlink_metadata(dir).is_ok() {
            return Err(RepoError::EncryptedTraces(what));
        }
    }
    // Revisão R45: objetos cifrados também denunciam (amostra limitada,
    // para não ler o repositório inteiro a cada abertura).
    if objects_look_encrypted(&paths.objects, 64) {
        return Err(RepoError::EncryptedTraces("objetos cifrados"));
    }
    for (dir, kind, what) in [
        (&paths.commits, Kind::Commit, "registros de snapshot"),
        (&paths.journal, Kind::Journal, "registros do journal"),
        (&paths.manifests, Kind::Manifest, "manifests"),
    ] {
        // Pasta ou arquivo que não abre: não dá para afirmar que não é
        // cifrado, então recusa (a pasta ausente é tratada depois, como
        // antes). Arquivo curto demais não pode ser registro cifrado.
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err(RepoError::EncryptedTraces(what)),
        };
        for e in entries {
            let Ok(e) = e else {
                return Err(RepoError::EncryptedTraces(what));
            };
            let mut head = [0u8; 6];
            let Ok(mut f) = std::fs::File::open(e.path()) else {
                return Err(RepoError::EncryptedTraces(what));
            };
            if std::io::Read::read_exact(&mut f, &mut head).is_ok()
                && head[..4] == kind.magic()
                && u16::from_le_bytes([head[4], head[5]]) == envelope::ENCRYPTED_VERSION
            {
                return Err(RepoError::EncryptedTraces(what));
            }
        }
    }
    Ok(())
}

/// Algum dos primeiros `max` arquivos de `objects\xx\` começa como
/// objeto cifrado (magic e versão do envelope cifrado).
fn objects_look_encrypted(objects: &Path, max: usize) -> bool {
    let Ok(subs) = std::fs::read_dir(objects) else {
        return false;
    };
    let mut seen = 0;
    for sub in subs.flatten() {
        let Ok(files) = std::fs::read_dir(sub.path()) else {
            continue;
        };
        for f in files.flatten() {
            if seen >= max {
                return false;
            }
            seen += 1;
            let mut head = [0u8; 6];
            let Ok(mut file) = std::fs::File::open(f.path()) else {
                continue;
            };
            if std::io::Read::read_exact(&mut file, &mut head).is_ok()
                && head[..4] == Kind::Object.magic()
                && u16::from_le_bytes([head[4], head[5]]) == envelope::ENCRYPTED_VERSION
            {
                return true;
            }
        }
    }
    false
}

pub(crate) fn read_file(path: &Path, limit: u64, what: &'static str) -> Result<Vec<u8>, RepoError> {
    panda_fs_windows::atomic::read_limited(path, limit).map_err(|e| match e {
        FsError::Io { source, .. } if source.kind() == std::io::ErrorKind::NotFound => {
            RepoError::FileMissing(what)
        }
        FsError::TooLarge { .. } => EnvelopeError::LengthMismatch(what).into(),
        other => other.into(),
    })
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_cdc;
#[cfg(test)]
mod tests_crypto;
#[cfg(test)]
mod tests_gc;
#[cfg(test)]
mod tests_pack;

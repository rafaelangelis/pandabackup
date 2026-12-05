//! Repositório local do PANDA BACKUP, formatos 1 e 2 (REPOSITORY_FORMAT.md
//! §10 e §11).
//!
//! ```text
//! <repositório>\
//!   PANDA-REPOSITORY   cabeçalho (imutável)
//!   index.key          formato 2: chave do identificador de pedaço (imutável)
//!   repo.lock          lock exclusivo entre processos (nunca apagado)
//!   objects\ab\<id>    pedaços de conteúdo (imutáveis)
//!   manifests\<id>     lista de arquivos e pastas de um snapshot (imutável)
//!   commits\<uuid>     registro de commit: o snapshot existe se e só se este é válido
//!   journal\<uuid>     snapshot em andamento
//!   tmp\               gravações temporárias
//! ```
//!
//! **Formato experimental, sem criptografia.** Nenhum dado real deve ser
//! guardado aqui antes da Fase 7 (ROADMAP).
//!
//! Garantias:
//! - todo arquivo publicado foi gravado num temporário, recebeu flush, foi
//!   movido sem sobrescrever (`MoveFileExW` com write-through) e relido;
//! - o registro de commit só é gravado depois que todos os objetos e o
//!   manifest estão publicados e verificados;
//! - nada publicado é sobrescrito ou apagado; snapshots interrompidos
//!   deixam objetos órfãos, que apenas são contados (a coleta é da Fase 10).

pub mod chunker;
pub mod envelope;
pub mod fault;
pub mod format;
mod verify;
mod writer;

pub use chunker::{ChunkParams, Chunker, IndexKey};
pub use envelope::{EnvelopeError, Id};
pub use fault::FaultPoint;
#[cfg(any(test, feature = "fault-injection"))]
pub use fault::{CRASH_EXIT_CODE, FaultAction, FaultPlan};
pub use format::{
    CommitRecord, Entry, EntryKind, InvalidRecord, Manifest, Name, RepoHeader, SkipReason, Skipped,
    Times,
};
pub use verify::{
    GcItem, GcPlan, Problem, SnapshotCheck, SnapshotState, VerifyLevel, VerifyReport,
};
pub use writer::{AddedEntry, CapturedFile, CommitOutcome, SnapshotWriter};

use envelope::Kind;
use fault::Faults;
use panda_fs_windows::{FsError, lock::FileLock, reparse};
use serde::Serialize;
use std::io::Write;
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
            Self::Envelope(_) => "repo.corrupt",
            Self::Invalid(_) | Self::Json { .. } => "repo.invalid_record",
            Self::MissingDir(_) => "repo.structure_missing",
            Self::FileMissing(_) => "repo.file_missing",
            Self::Busy => "repo.busy",
            Self::Fs(FsError::ReparsePoint) => "repo.reparse_point",
            Self::Fs(_) | Self::Io { .. } => "repo.io_error",
            Self::ObjectCorrupt(_) => "repo.object_corrupt",
            Self::ObjectMissing(_) => "repo.object_missing",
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
    /// Cria um repositório vazio (formato atual) em `root` (inexistente ou
    /// vazia). Não sobrescreve nada: se a pasta já tem conteúdo, falha.
    pub fn init(root: &Path, app_version: &str) -> Result<InitOutcome, RepoError> {
        Self::init_with(root, app_version, NewRepoFormat::DEFAULT)
    }

    /// Como [`init`](Self::init), escolhendo o formato.
    pub fn init_with(
        root: &Path,
        app_version: &str,
        new_format: NewRepoFormat,
    ) -> Result<InitOutcome, RepoError> {
        if let NewRepoFormat::V2(p) = new_format {
            p.validate().map_err(RepoError::InvalidChunkParams)?;
        }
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
        let _lock = acquire_lock(&paths)?;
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
        let header = RepoHeader {
            format: format::FORMAT_NAME.into(),
            format_version,
            repository_id: uuid::Uuid::new_v4().to_string(),
            created_at: now_utc(),
            created_by_app_version: app_version.into(),
            stability: format::STABILITY_EXPERIMENTAL.into(),
            algorithms,
        };
        header.validate()?;
        let json = to_json(&header, "cabeçalho")?;
        let (bytes, _) = envelope::seal(Kind::RepoHeader, &json);
        // O cabeçalho é gravado por último: sua presença marca o repositório.
        panda_fs_windows::atomic::write_new(&paths.header, &bytes).map_err(|e| match e {
            FsError::AlreadyExists => RepoError::NotEmpty,
            other => other.into(),
        })?;
        tracing::info!(repository_id = %header.repository_id, "repositório criado");
        Ok(InitOutcome {
            header,
            acl_not_applied,
        })
    }

    /// Abre o repositório (lock exclusivo) e executa a recuperação de
    /// operações interrompidas.
    pub fn open(root: &Path) -> Result<(Self, RecoveryReport), RepoError> {
        let paths = RepoPaths::new(root);
        refuse_reparse(root)?;
        if !root.is_dir() || !paths.header.is_file() {
            return Err(RepoError::NotARepository);
        }
        let lock = acquire_lock(&paths)?;
        let (header, _) = read_record::<RepoHeader>(
            &paths.header,
            Kind::RepoHeader,
            format::MAX_HEADER_BYTES,
            "cabeçalho",
        )?;
        header.validate()?;
        let (key, chunker) = match &header.algorithms.index_key {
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
        refuse_reparse(&paths.tmp)?;
        if !paths.tmp.is_dir() {
            std::fs::create_dir(&paths.tmp).map_err(|e| RepoError::io("recriar tmp", e))?;
        }
        let mut repo = Self {
            paths,
            header,
            key,
            chunker,
            _lock: lock,
            faults: Faults::default(),
        };
        let report = repo.recover()?;
        Ok((repo, report))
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

    /// Versão do formato do repositório (1 ou 2).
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
        let (rec, _) = read_record::<CommitRecord>(
            &path,
            Kind::Commit,
            format::MAX_RECORD_BYTES,
            "registro de commit",
        )?;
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
        let (payload, actual) = envelope::open(Kind::Manifest, &bytes)?;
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
        let path = self.paths.object(id);
        let limit = u64::from(len) + envelope::OVERHEAD;
        let mut bytes = read_file(&path, limit, "objeto")?;
        match envelope::open(Kind::Object, &bytes) {
            Ok((payload, got))
                if payload.len() == len as usize && self.chunk_id(payload, got) == id => {}
            _ => return Err(RepoError::ObjectCorrupt(id.to_hex())),
        }
        let start = envelope::PREFIX_LEN;
        bytes.truncate(start + len as usize);
        bytes.drain(..start);
        Ok(bytes)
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
        let tmp_path = self.paths.tmp.join(format!("{}.tmp", uuid::Uuid::new_v4()));
        let mut guard = TmpGuard {
            path: tmp_path.clone(),
            armed: true,
        };
        {
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp_path)
                .map_err(|e| RepoError::io("criar temporário", e))?;
            f.write_all(bytes)
                .map_err(|e| RepoError::io("gravar temporário", e))?;
            if let Some(p) = points.temp_written {
                self.faults.hit(p)?;
            }
            f.sync_all()
                .map_err(|e| RepoError::io("flush do temporário", e))?;
        }
        if let Some(p) = points.before_publish {
            self.faults.hit(p)?;
        }
        match panda_fs_windows::atomic::rename_no_replace(&tmp_path, dest) {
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
        let known = DATA_DIRS.contains(&name.as_ref());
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

fn parse_json<T: serde::de::DeserializeOwned>(
    payload: &[u8],
    record: &'static str,
) -> Result<T, RepoError> {
    serde_json::from_slice(payload).map_err(|e| RepoError::Json {
        record,
        detail: e.to_string().chars().take(200).collect(),
    })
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

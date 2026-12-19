//! Orquestração do PANDA BACKUP: liga o repositório (fonte da verdade) ao
//! catálogo (índice reconstruível, ADR-002).
//!
//! - [`create_snapshot_from_folder`]: backup de uma pasta (Fase 3).
//! - [`restore_snapshot`]: restauração verificada em pasta nova.
//! - [`journal`]: o que um ciclo do monitor relista, pelo USN Journal.
//!
//! Ordem de um snapshot:
//! 1. catálogo: snapshot `pending`;
//! 2. repositório: journal → objetos → manifest → registro de commit;
//! 3. catálogo: `committed`.
//!
//! Se algo falhar ou o processo cair, a próxima abertura do repositório
//! recupera o journal e [`sync_catalog`] corrige o catálogo a partir do
//! que o repositório realmente tem: sem commit válido, o snapshot é
//! `failed`; com commit, `committed` (ou `degraded` se faltar algo).

pub mod activity;
mod backup;
pub mod chunks;
pub mod destination;
pub mod history;
pub mod journal;
pub mod retention;
pub mod security;

pub use backup::{
    FolderBackup, FolderBackupResult, FolderSnapshotOutcome, KEPT_PREVIOUS, SkippedItem, VssMode,
    VssReport, backup_folder, create_snapshot_from_folder, is_transient,
};

pub use chunks::{ChunkIndexReport, index_chunks};
pub use history::{IndexReport, index_history};
use panda_catalog::{Catalog, CatalogError, SnapshotMetrics, SnapshotRecord, SnapshotStatus};
use panda_repository::{
    AddedEntry, ChunkParams, CommitOutcome, Credentials, InitOutcome, KdfParams, Name, RecoveryKey,
    RecoveryReport, RepoError, Repository, SnapshotCheck, SnapshotState, VerifyLevel,
};
use panda_restore::{RestoreFailure, RestoreReport, RestoreRequest};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Aviso exibido em toda gravação num repositório sem criptografia
/// (formatos 1 e 2).
pub const EXPERIMENTAL_WARNING: &str = "AVISO: repositório experimental SEM criptografia. \
     Não guarde dados reais nele; crie um repositório novo (formato 3, com senha).";

/// Aviso exibido em toda gravação num repositório cifrado (formato 3):
/// a criptografia ainda não passou por revisão independente (ROADMAP,
/// bloqueio da Fase 7).
pub const ENCRYPTED_WARNING: &str = "AVISO: repositório cifrado, mas ainda EXPERIMENTAL: \
     a criptografia não passou por revisão de segurança independente. Não guarde \
     dados reais importantes só nele.";

/// Aviso adequado ao formato do repositório.
pub fn warning_for(format_version: u16) -> &'static str {
    if format_version >= 3 {
        ENCRYPTED_WARNING
    } else {
        EXPERIMENTAL_WARNING
    }
}

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error("o caminho do repositório contém caracteres que não podem ser registrados")]
    LocationNotUnicode,
    #[error("nenhum arquivo informado")]
    NoFiles,
    #[error("{path}: {reason}")]
    Source { path: String, reason: String },
    #[error(
        "o snapshot foi concluído no repositório, mas o catálogo não foi atualizado ({0}); rode `catalog sync`"
    )]
    CatalogAfterCommit(CatalogError),
    #[error(
        "a pasta de origem foi trocada durante o backup (outro disco ou outra pasta no mesmo lugar); nada foi gravado"
    )]
    SourceReplaced,
    #[error("backup interrompido a pedido; nada foi gravado")]
    Cancelled,
    #[error(
        "o repositório foi registrado como formato {stored} (cifrado) e agora se apresenta como formato {found}; o cabeçalho pode ter sido trocado. Nada foi lido nem gravado"
    )]
    Downgraded { stored: u32, found: u16 },
    /// Cópia de sombra pedida como obrigatória (`VssMode::Always`) e
    /// impossível agora. Nada foi gravado.
    #[error("{0}; nada foi gravado")]
    Vss(panda_fs_windows::vss::VssError),
    /// Erro do destino (cópia): desconectado, conflito, ocupado...
    #[error("destino: {0}")]
    Storage(#[from] panda_storage::StorageError),
    /// Recusa ou erro próprio dos destinos (código estável, mensagem).
    #[error("{1}")]
    Destination(&'static str, String),
    /// Recusa da retenção (código estável, mensagem). Nada foi marcado nem
    /// apagado.
    #[error("{1}")]
    Retention(&'static str, String),
    #[error("{1}")]
    Security(&'static str, String),
}

impl EngineError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Repo(e) => e.code(),
            Self::Catalog(e) => e.code(),
            Self::LocationNotUnicode => "engine.location_not_unicode",
            Self::NoFiles => "engine.no_files",
            Self::Source { .. } => "engine.source_file",
            Self::CatalogAfterCommit(_) => "engine.catalog_after_commit",
            Self::SourceReplaced => "engine.source_replaced",
            Self::Cancelled => "engine.cancelled",
            Self::Downgraded { .. } => "engine.repository_downgraded",
            Self::Vss(e) => e.code(),
            Self::Storage(e) => e.code(),
            Self::Destination(code, _) | Self::Retention(code, _) | Self::Security(code, _) => code,
        }
    }
}

/// O que a sincronização mudou no catálogo.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncReport {
    /// Snapshots que o catálogo não conhecia (ex.: catálogo reconstruído).
    pub discovered: u32,
    /// Snapshots cujo estado/dados mudaram.
    pub updated: u32,
    /// Pendentes sem commit no repositório → `failed`.
    pub marked_failed: u32,
    /// Concluídos cujo registro sumiu do repositório → `degraded`.
    pub marked_missing: u32,
    /// Marcados para remoção cujo registro já saiu do repositório (coleta
    /// interrompida antes de atualizar o catálogo) → removidos do catálogo.
    pub removals_finished: u32,
    /// Snapshots que estavam íntegros e passaram a ter problema (Fase 11):
    /// abrem um alerta de repositório.
    pub newly_damaged: Vec<String>,
    /// Alerta aberto (ou completado) por eles.
    pub alert_id: Option<String>,
    /// Snapshots que não puderam ser lidos agora (erro de leitura, não de
    /// conteúdo): estado registrado mantido.
    pub unreadable_now: u32,
}

#[derive(Debug)]
pub struct OpenedRepository {
    pub repo: Repository,
    pub recovery: RecoveryReport,
    pub sync: SyncReport,
    /// Índice de versões completado na abertura (Fase 5).
    pub history: IndexReport,
    /// Índice de pedaços completado na abertura (Fase 6).
    pub chunks: ChunkIndexReport,
    /// O repositório estava registrado em outro lugar e esta abertura mudou
    /// o local registrado (repositório movido, ou uma cópia aberta como se
    /// fosse ele). A coleta de lixo confere isso (Fase 10).
    pub moved_from: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotOutcome {
    pub snapshot_id: String,
    pub entries: Vec<AddedEntry>,
    pub commit: CommitOutcome,
}

fn location_of(path: &Path) -> Result<String, EngineError> {
    path.to_str()
        .map(str::to_owned)
        .ok_or(EngineError::LocationNotUnicode)
}

/// Cria um repositório novo e o registra no catálogo.
pub fn init_repository(
    catalog: &Catalog,
    path: &Path,
    app_version: &str,
) -> Result<InitOutcome, EngineError> {
    let location = location_of(path)?;
    let out = Repository::init(path, app_version)?;
    catalog.upsert_repository(
        &out.header.repository_id,
        &location,
        u32::from(out.header.format_version),
        &out.header.created_at,
    )?;
    catalog.record_audit("repository.created", true, Some(&out.header.repository_id))?;
    Ok(out)
}

/// Repositório cifrado criado. `catalog_error`: o repositório existe e
/// funciona, mas o registro no catálogo falhou (é refeito ao abrir); a
/// chave de recuperação nunca se perde por causa disso.
#[derive(Debug)]
pub struct EncryptedInit {
    pub outcome: InitOutcome,
    pub recovery_key: RecoveryKey,
    pub catalog_error: Option<EngineError>,
}

/// Cria um repositório **cifrado** (formato 3) e o registra no catálogo.
/// Devolve a chave de recuperação, para mostrar ao usuário uma única vez.
pub fn init_repository_encrypted(
    catalog: &Catalog,
    path: &Path,
    app_version: &str,
    password: &[u8],
    kdf: KdfParams,
) -> Result<EncryptedInit, EngineError> {
    init_repository_encrypted_format(
        catalog,
        path,
        app_version,
        password,
        kdf,
        panda_repository::format::REPO_FORMAT_V3,
    )
}

/// Como [`init_repository_encrypted`], no formato cifrado pedido (3, 4 ou
/// 5; o padrão da CLI é o 5, R140).
pub fn init_repository_encrypted_format(
    catalog: &Catalog,
    path: &Path,
    app_version: &str,
    password: &[u8],
    kdf: KdfParams,
    format_version: u16,
) -> Result<EncryptedInit, EngineError> {
    let location = location_of(path)?;
    let params = ChunkParams {
        min: panda_repository::format::DEFAULT_CHUNK_MIN,
        avg: panda_repository::format::DEFAULT_CHUNK_AVG,
        max: panda_repository::format::DEFAULT_CHUNK_MAX,
    };
    let (out, rk) = Repository::init_encrypted_format(
        path,
        app_version,
        params,
        password,
        kdf,
        format_version,
    )?;
    let registered = catalog
        .upsert_repository(
            &out.header.repository_id,
            &location,
            u32::from(out.header.format_version),
            &out.header.created_at,
        )
        .and_then(|_| {
            catalog.record_audit("repository.created", true, Some(&out.header.repository_id))
        });
    Ok(EncryptedInit {
        outcome: out,
        recovery_key: rk,
        catalog_error: registered.err().map(EngineError::from),
    })
}

/// Recusa um repositório que o catálogo conhece como cifrado (pelo id
/// **ou** pelo local) e que agora se apresenta sem criptografia
/// (cabeçalho trocado, inclusive por um com outro id).
fn refuse_downgrade(
    catalog: &Catalog,
    location: &str,
    header: &panda_repository::RepoHeader,
) -> Result<(), EngineError> {
    let stored = catalog
        .repositories()?
        .into_iter()
        .filter(|r| r.id == header.repository_id || r.location == location)
        .map(|r| r.format_version)
        .max();
    if let Some(stored) = stored
        && stored >= 3
        && u32::from(header.format_version) < stored
    {
        return Err(EngineError::Downgraded {
            stored,
            found: header.format_version,
        });
    }
    Ok(())
}

/// Abre o repositório (recuperando operações interrompidas), registra-o no
/// catálogo e sincroniza o catálogo com ele. Formato 3 pede credenciais:
/// ver [`open_repository_with`].
pub fn open_repository(catalog: &Catalog, path: &Path) -> Result<OpenedRepository, EngineError> {
    open_repository_with(catalog, path, &Credentials::None)
}

/// Como [`open_repository`], com a senha, a chave de recuperação ou a chave
/// lembrada (formato 3).
pub fn open_repository_with(
    catalog: &Catalog,
    path: &Path,
    creds: &Credentials,
) -> Result<OpenedRepository, EngineError> {
    let location = location_of(path)?;
    let probe = Repository::probe(path)?;
    // Uma cópia (destino) aberta como repositório mudaria o local registrado
    // do repositório para ela: backups seguintes iriam para a cópia.
    if let Some(d) = destination::registered_copy_at(catalog, path, &probe.repository_id)? {
        return Err(EngineError::Destination(
            "engine.repository_is_a_copy",
            format!(
                "esta pasta é a cópia (destino {}) de um repositório; para restaurar dela use `restore --copia`. Para usá-la como repositório principal (ex.: o original se perdeu), remova antes o cadastro do destino",
                d.id
            ),
        ));
    }
    // Antes de abrir (a abertura pode recuperar e gravar) e de novo com o
    // cabeçalho que de fato foi aberto, sob o lock.
    refuse_downgrade(catalog, &location, &probe)?;
    let (repo, recovery) = Repository::open_with(path, creds)?;
    let h = repo.header();
    refuse_downgrade(catalog, &location, h)?;
    let moved_from = catalog
        .repositories()?
        .into_iter()
        .find(|r| r.id == h.repository_id)
        .map(|r| r.location)
        .filter(|old| *old != location);
    catalog.upsert_repository(
        &h.repository_id,
        &location,
        u32::from(h.format_version),
        &h.created_at,
    )?;
    if !recovery.is_empty() {
        let detail = format!(
            "concluídos={} abandonados={} sem_resolução={} temporários={}",
            recovery.completed.len(),
            recovery.abandoned.len(),
            recovery.unresolved.len(),
            recovery.temp_files_removed
        );
        catalog.record_audit(
            "repository.recovered",
            recovery.unresolved.is_empty(),
            Some(&detail),
        )?;
    }
    let sync = sync_catalog(catalog, &repo)?;
    let history = index_history(catalog, &repo)?;
    let chunks = index_chunks(catalog, &repo)?;
    Ok(OpenedRepository {
        repo,
        recovery,
        sync,
        history,
        chunks,
        moved_from,
    })
}

fn summarize(check: &SnapshotCheck) -> Option<String> {
    if check.problems.is_empty() {
        return None;
    }
    let mut s = check
        .problems
        .iter()
        .take(3)
        .map(|p| format!("{}: {}", p.code, p.detail))
        .collect::<Vec<_>>()
        .join("; ");
    if check.problems.len() > 3 {
        s.push_str(&format!(" (+{} problemas)", check.problems.len() - 3));
    }
    Some(s)
}

/// Corrige o catálogo a partir do repositório (verificação rápida). Deve
/// ser chamada com o repositório aberto (lock), depois da recuperação.
pub fn sync_catalog(catalog: &Catalog, repo: &Repository) -> Result<SyncReport, EngineError> {
    let checks = repo.snapshots(VerifyLevel::Quick)?;
    sync_catalog_with(catalog, repo, &checks, VerifyLevel::Quick)
}

/// Corrige o catálogo a partir de conferências já feitas (ex.: o resultado
/// de uma verificação completa).
///
/// Regra conservadora: uma conferência **rápida** pode rebaixar um snapshot
/// para `degraded`, mas não promove de volta a `committed` um snapshot que
/// está `degraded` — ela não relê o conteúdo, e o problema pode ter sido
/// achado por uma verificação completa. Só uma conferência completa sem
/// problemas devolve o estado `committed`.
pub fn sync_catalog_with(
    catalog: &Catalog,
    repo: &Repository,
    checks: &[SnapshotCheck],
    level: VerifyLevel,
) -> Result<SyncReport, EngineError> {
    let repo_id = repo.id().to_owned();
    let existing: HashMap<String, SnapshotRecord> = catalog
        .snapshots(&repo_id)?
        .into_iter()
        .map(|r| (r.id.clone(), r))
        .collect();
    let mut report = SyncReport::default();
    let mut changes = Vec::new();
    let mut in_repo = HashSet::new();
    // Só marcas com prazo vencido: um snapshot marcado que some ANTES do
    // prazo não foi a coleta (que respeita o prazo); vira `degraded`.
    let now = panda_repository::now_utc();
    let marked: HashSet<String> = catalog
        .pending_removals(&repo_id)?
        .into_iter()
        .filter(|r| r.eligible_at <= now)
        .map(|r| r.snapshot_id)
        .collect();
    let mut finished = Vec::new();
    let mut damaged: Vec<(String, String)> = Vec::new();

    for c in checks {
        in_repo.insert(c.snapshot_id.clone());
        let old = existing.get(&c.snapshot_id);
        // Só "ilegível agora" (pasta de rede caiu, arquivo preso): o estado
        // registrado fica como está; nada é rebaixado nem vira alerta por
        // um problema que não é do repositório. A próxima abertura confere.
        if old.is_some()
            && !c.problems.is_empty()
            && c.problems
                .iter()
                .all(|p| p.code == panda_repository::UNREADABLE_NOW)
        {
            report.unreadable_now += 1;
            tracing::warn!(
                snapshot = %c.snapshot_id,
                "snapshot ilegível agora (erro de leitura); estado mantido"
            );
            continue;
        }
        let commit = c.commit.as_ref();
        let rec = SnapshotRecord {
            id: c.snapshot_id.clone(),
            repository_id: repo_id.clone(),
            status: match c.state {
                SnapshotState::Committed => SnapshotStatus::Committed,
                SnapshotState::Degraded => SnapshotStatus::Degraded,
            },
            started_at: commit
                .map(|c| c.started_at.clone())
                .or_else(|| old.and_then(|o| o.started_at.clone())),
            committed_at: commit.map(|c| c.committed_at.clone()),
            manifest_id: commit.map(|c| c.manifest_id.clone()),
            entry_count: commit.map(|c| c.entry_count),
            logical_bytes: commit.map(|c| c.logical_bytes),
            status_detail: summarize(c),
            // O repositório não guarda o caminho completo; o catálogo
            // mantém o que já tinha (ver `put_snapshots`).
            source_path: old.and_then(|o| o.source_path.clone()),
            skipped_count: c
                .skipped_count
                .or_else(|| old.and_then(|o| o.skipped_count)),
        };
        let keeps_degraded = level == VerifyLevel::Quick
            && rec.status == SnapshotStatus::Committed
            && old.is_some_and(|o| o.status == SnapshotStatus::Degraded);
        if keeps_degraded {
            continue;
        }
        if rec.status == SnapshotStatus::Degraded
            && old.is_some_and(|o| o.status == SnapshotStatus::Committed)
        {
            damaged.push((
                rec.id.clone(),
                rec.status_detail.clone().unwrap_or_default(),
            ));
        }
        match old {
            None => {
                report.discovered += 1;
                changes.push(rec);
            }
            Some(o) if *o != rec => {
                report.updated += 1;
                changes.push(rec);
            }
            Some(_) => {}
        }
    }
    for (id, old) in &existing {
        if in_repo.contains(id) {
            continue;
        }
        if marked.contains(id) && old.status != SnapshotStatus::Pending {
            finished.push(id.clone());
            continue;
        }
        let mut rec = old.clone();
        match old.status {
            SnapshotStatus::Pending => {
                rec.status = SnapshotStatus::Failed;
                rec.status_detail =
                    Some("interrompido antes do commit; nada foi publicado como concluído".into());
                report.marked_failed += 1;
            }
            SnapshotStatus::Committed => {
                rec.status = SnapshotStatus::Degraded;
                rec.status_detail = Some("registro de commit ausente no repositório".into());
                report.marked_missing += 1;
                damaged.push((
                    rec.id.clone(),
                    "registro de commit sumiu do repositório sem passar pela coleta".into(),
                ));
            }
            SnapshotStatus::Failed | SnapshotStatus::Degraded => continue,
        }
        changes.push(rec);
    }
    if !finished.is_empty() {
        finished.sort();
        catalog.finish_removals(&repo_id, &finished, &panda_repository::now_utc())?;
        report.removals_finished = u32::try_from(finished.len()).unwrap_or(u32::MAX);
        catalog.record_audit(
            "repository.gc_finished_on_open",
            true,
            Some(&format!(
                "{} snapshot(s) marcados já tinham saído do repositório",
                finished.len()
            )),
        )?;
    }
    // Snapshot íntegro que passou a ter problema: o alerta de repositório
    // (congela as exclusões até o usuário decidir) é gravado ANTES da
    // mudança de estado. Uma queda entre os dois deixa o snapshot
    // `committed`: a próxima sincronização acha o dano de novo e junta ao
    // alerta aberto. Na ordem inversa, o dano ficaria sem alerta para
    // sempre (já `degraded`).
    if !damaged.is_empty() {
        damaged.sort();
        report.newly_damaged = damaged.iter().map(|(id, _)| id.clone()).collect();
        report.alert_id =
            security::record_repository_alert(catalog, &repo_id, &damaged, &[])?.map(|a| a.id);
    }
    if !changes.is_empty() {
        catalog.put_snapshots(&changes)?;
        tracing::info!(
            discovered = report.discovered,
            updated = report.updated,
            marked_failed = report.marked_failed,
            marked_missing = report.marked_missing,
            "catálogo sincronizado com o repositório"
        );
    }
    Ok(report)
}

struct Source {
    path: PathBuf,
    name: Name,
    attrs: u32,
}

pub(crate) fn source_err(path: &Path, reason: impl Into<String>) -> EngineError {
    EngineError::Source {
        path: path.display().to_string(),
        reason: reason.into(),
    }
}

fn prepare_sources(files: &[PathBuf]) -> Result<Vec<Source>, EngineError> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    if files.is_empty() {
        return Err(EngineError::NoFiles);
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(files.len());
    for path in files {
        let meta = std::fs::symlink_metadata(path).map_err(|e| source_err(path, e.to_string()))?;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(source_err(path, "link simbólico/reparse point recusado"));
        }
        if !meta.is_file() {
            return Err(source_err(path, "não é um arquivo (para pastas use --dir)"));
        }
        let file_name = path
            .file_name()
            .ok_or_else(|| source_err(path, "sem nome de arquivo"))?;
        let name = Name::from_os(file_name);
        name.validate().map_err(|r| source_err(path, r))?;
        if !seen.insert(name.collision_key()) {
            return Err(source_err(path, "dois arquivos com o mesmo nome"));
        }
        out.push(Source {
            path: path.clone(),
            name,
            attrs: meta.file_attributes(),
        });
    }
    Ok(out)
}

/// Conclui um snapshot no catálogo: `committed` se o repositório concluiu;
/// senão resolve o que ficou no repositório (journal/temporários, como na
/// abertura), sincroniza (o repositório decide o que de fato aconteceu: sem
/// commit válido → `failed`) e registra a falha.
pub(crate) fn finish_snapshot<T>(
    catalog: &Catalog,
    repo: &mut Repository,
    snapshot_id: &str,
    written: Result<T, EngineError>,
    info: fn(&T) -> (&CommitOutcome, Option<u64>),
) -> Result<T, EngineError> {
    match written {
        Ok(w) => {
            let (commit, skipped_count) = info(&w);
            let c = &commit.commit;
            let rec = SnapshotRecord {
                id: snapshot_id.to_owned(),
                repository_id: repo.id().to_owned(),
                status: SnapshotStatus::Committed,
                started_at: Some(c.started_at.clone()),
                committed_at: Some(c.committed_at.clone()),
                manifest_id: Some(c.manifest_id.clone()),
                entry_count: Some(c.entry_count),
                logical_bytes: Some(c.logical_bytes),
                status_detail: None,
                source_path: None,
                skipped_count,
            };
            catalog
                .put_snapshots(&[rec])
                .map_err(EngineError::CatalogAfterCommit)?;
            catalog
                .record_snapshot_metrics(
                    snapshot_id,
                    &SnapshotMetrics {
                        bytes_read: commit.bytes_read,
                        new_objects: commit.new_objects,
                        new_object_bytes: commit.new_object_bytes,
                        reused_objects: commit.reused_objects,
                        reused_object_bytes: commit.reused_object_bytes,
                        carried_entries: commit.carried_entries,
                        duration_ms: commit.duration_ms,
                    },
                )
                .map_err(EngineError::CatalogAfterCommit)?;
            let _ = catalog.record_audit("snapshot.committed", true, Some(snapshot_id));
            Ok(w)
        }
        Err(e) => {
            // Seguro: o lock é nosso e o writer da operação já não existe.
            match repo.recover() {
                Ok(r) if !r.is_empty() => tracing::info!(
                    abandoned = r.abandoned.len(),
                    completed = r.completed.len(),
                    temp_files_removed = r.temp_files_removed,
                    "restos da operação que falhou resolvidos"
                ),
                Ok(_) => {}
                Err(re) => {
                    tracing::error!(code = re.code(), "recuperação após falha não concluída")
                }
            }
            if let Err(sync_err) = sync_catalog(catalog, repo) {
                tracing::error!(
                    code = sync_err.code(),
                    "sincronização após falha não concluída"
                );
            }
            let _ = catalog.record_audit("snapshot.failed", false, Some(e.code()));
            Err(e)
        }
    }
}

/// Cria um snapshot com os arquivos dados, cada um pelo nome (sem pastas).
/// Qualquer arquivo que não possa ser lido faz o snapshot falhar.
pub fn create_snapshot_from_files(
    catalog: &Catalog,
    repo: &mut Repository,
    files: &[PathBuf],
    app_version: &str,
) -> Result<SnapshotOutcome, EngineError> {
    let sources = prepare_sources(files)?;
    let snapshot_id = uuid::Uuid::new_v4().to_string();
    catalog.insert_pending_snapshot(&snapshot_id, repo.id(), &panda_repository::now_utc(), None)?;

    let written = (|| {
        let mut writer = repo.begin_snapshot(&snapshot_id, app_version)?;
        let mut entries = Vec::with_capacity(sources.len());
        for src in &sources {
            let result =
                match backup::capture(&mut writer, &src.path, vec![src.name.clone()], src.attrs) {
                    Ok(Ok(a)) => {
                        entries.push(a);
                        continue;
                    }
                    Ok(Err((reason, detail))) => Err(source_err(
                        &src.path,
                        match detail {
                            Some(d) => format!("{} ({d})", reason.describe()),
                            None => reason.describe().to_owned(),
                        },
                    )),
                    Err(e) => Err(e),
                };
            if let Err(ab) = writer.abandon() {
                tracing::warn!(
                    code = ab.code(),
                    "journal não removido; a recuperação resolve"
                );
            }
            return result;
        }
        Ok((entries, writer.commit()?))
    })();
    let (entries, commit) =
        finish_snapshot(catalog, repo, &snapshot_id, written, |w| (&w.1, Some(0)))?;
    history::index_after_commit(catalog, repo);
    Ok(SnapshotOutcome {
        snapshot_id,
        entries,
        commit,
    })
}

/// Restaura um snapshot (ou parte dele) numa pasta nova e registra a
/// operação na auditoria (sem caminhos).
pub fn restore_snapshot(
    catalog: &Catalog,
    repo: &Repository,
    req: &RestoreRequest<'_>,
) -> Result<RestoreReport, RestoreFailure> {
    let result = panda_restore::restore(repo, req);
    match &result {
        Ok(r) => {
            let detail = format!(
                "snapshot={} arquivos={} pastas={} bytes={} nao_copiados={} avisos={}",
                r.snapshot_id,
                r.files,
                r.directories,
                r.bytes_verified,
                r.not_in_backup.len(),
                r.metadata_warnings.len()
            );
            let _ = catalog.record_audit("restore.completed", true, Some(&detail));
        }
        Err(f) => {
            let detail = format!("snapshot={} erro={}", req.snapshot_id, f.error.code());
            let _ = catalog.record_audit("restore.failed", false, Some(&detail));
        }
    }
    result
}

/// Snapshots do repositório segundo o catálogo (sincronizado na abertura).
pub fn list_snapshots(
    catalog: &Catalog,
    repo: &Repository,
) -> Result<Vec<SnapshotRecord>, EngineError> {
    Ok(catalog.snapshots(repo.id())?)
}

//! Orquestração do PANDA BACKUP: liga o repositório (fonte da verdade) ao
//! catálogo (índice reconstruível, ADR-002).
//!
//! - [`create_snapshot_from_folder`]: backup de uma pasta (Fase 3).
//! - [`restore_snapshot`]: restauração verificada em pasta nova.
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

mod backup;
pub mod chunks;
pub mod history;

pub use backup::{
    FolderBackup, FolderBackupResult, FolderSnapshotOutcome, KEPT_PREVIOUS, SkippedItem,
    backup_folder, create_snapshot_from_folder, is_transient,
};

pub use chunks::{ChunkIndexReport, index_chunks};
pub use history::{IndexReport, index_history};
use panda_catalog::{Catalog, CatalogError, SnapshotMetrics, SnapshotRecord, SnapshotStatus};
use panda_repository::{
    AddedEntry, CommitOutcome, InitOutcome, Name, RecoveryReport, RepoError, Repository,
    SnapshotCheck, SnapshotState, VerifyLevel,
};
use panda_restore::{RestoreFailure, RestoreReport, RestoreRequest};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Aviso exibido em toda operação que grava no repositório nesta fase.
pub const EXPERIMENTAL_WARNING: &str = "AVISO: repositório experimental SEM criptografia.\
     Não guarde dados reais nele; a criptografia chega na Fase 7.";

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

/// Abre o repositório (recuperando operações interrompidas), registra-o no
/// catálogo e sincroniza o catálogo com ele.
pub fn open_repository(catalog: &Catalog, path: &Path) -> Result<OpenedRepository, EngineError> {
    let location = location_of(path)?;
    let (repo, recovery) = Repository::open(path)?;
    let h = repo.header();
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

    for c in checks {
        in_repo.insert(c.snapshot_id.clone());
        let old = existing.get(&c.snapshot_id);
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
            }
            SnapshotStatus::Failed | SnapshotStatus::Degraded => continue,
        }
        changes.push(rec);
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
                    Ok(Ok((a, _, _))) => {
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

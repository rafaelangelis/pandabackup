//! Orquestração do PANDA BACKUP: liga o repositório (fonte da verdade) ao
//! catálogo (índice reconstruível, ADR-002).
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

use panda_catalog::{Catalog, CatalogError, SnapshotRecord, SnapshotStatus};
use panda_repository::{
    AddedEntry, CommitOutcome, InitOutcome, Name, RecoveryReport, RepoError, Repository,
    SnapshotCheck, SnapshotState, VerifyLevel,
};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Aviso exibido em toda operação que grava no repositório nesta fase.
pub const EXPERIMENTAL_WARNING: &str = "AVISO: repositório experimental SEM criptografia (Fase 2). \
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
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotOutcome {
    pub snapshot_id: String,
    pub entries: Vec<AddedEntry>,
    pub commit: CommitOutcome,
    pub warnings: Vec<String>,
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
    Ok(OpenedRepository {
        repo,
        recovery,
        sync,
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
    size: u64,
}

fn source_err(path: &Path, reason: impl Into<String>) -> EngineError {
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
            return Err(source_err(
                path,
                "não é um arquivo (pastas entram na Fase 3)",
            ));
        }
        let file_name = path
            .file_name()
            .ok_or_else(|| source_err(path, "sem nome de arquivo"))?;
        let name = Name::from_os(file_name);
        name.validate().map_err(|r| source_err(path, r))?;
        if !seen.insert(name.collision_key()) {
            return Err(source_err(
                path,
                "dois arquivos com o mesmo nome (pastas entram na Fase 3)",
            ));
        }
        out.push(Source {
            path: path.clone(),
            name,
            size: meta.len(),
        });
    }
    Ok(out)
}

/// **Experimental (Fase 2).** Cria um snapshot com os arquivos dados, cada
/// um pelo nome, sem pastas nem metadados. Restauração: Fase 3.
pub fn create_snapshot_from_files(
    catalog: &Catalog,
    repo: &mut Repository,
    files: &[PathBuf],
    app_version: &str,
) -> Result<SnapshotOutcome, EngineError> {
    let sources = prepare_sources(files)?;
    let snapshot_id = uuid::Uuid::new_v4().to_string();
    catalog.insert_pending_snapshot(&snapshot_id, repo.id(), &panda_repository::now_utc())?;

    let result = write_snapshot(repo, &snapshot_id, &sources, app_version);
    match result {
        Ok((entries, commit, warnings)) => {
            let rec = SnapshotRecord {
                id: snapshot_id.clone(),
                repository_id: repo.id().to_owned(),
                status: SnapshotStatus::Committed,
                started_at: Some(commit.commit.started_at.clone()),
                committed_at: Some(commit.commit.committed_at.clone()),
                manifest_id: Some(commit.commit.manifest_id.clone()),
                entry_count: Some(commit.commit.entry_count),
                logical_bytes: Some(commit.commit.logical_bytes),
                status_detail: None,
            };
            catalog
                .put_snapshots(&[rec])
                .map_err(EngineError::CatalogAfterCommit)?;
            let _ = catalog.record_audit("snapshot.committed", true, Some(&snapshot_id));
            Ok(SnapshotOutcome {
                snapshot_id,
                entries,
                commit,
                warnings,
            })
        }
        Err(e) => {
            // O repositório decide o que de fato aconteceu: sem commit
            // válido → failed; com commit → committed.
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

type Written = (Vec<AddedEntry>, CommitOutcome, Vec<String>);

fn write_snapshot(
    repo: &mut Repository,
    snapshot_id: &str,
    sources: &[Source],
    app_version: &str,
) -> Result<Written, EngineError> {
    let mut writer = repo.begin_snapshot(snapshot_id, app_version)?;
    let mut entries = Vec::with_capacity(sources.len());
    let mut warnings = Vec::new();
    for src in sources {
        let added = std::fs::File::open(&src.path)
            .map_err(|e| source_err(&src.path, e.to_string()))
            .and_then(|mut f| {
                writer
                    .add_file(vec![src.name.clone()], &mut f)
                    .map_err(EngineError::from)
            });
        match added {
            Ok(a) => {
                if a.size != src.size {
                    warnings.push(format!(
                        "{}: o tamanho mudou durante a leitura ({} → {} bytes); foi guardado o que foi lido",
                        a.path, src.size, a.size
                    ));
                }
                entries.push(a);
            }
            Err(e) => {
                if let Err(ab) = writer.abandon() {
                    tracing::warn!(
                        code = ab.code(),
                        "journal não removido; a recuperação resolve"
                    );
                }
                return Err(e);
            }
        }
    }
    let commit = writer.commit()?;
    Ok((entries, commit, warnings))
}

/// Snapshots do repositório segundo o catálogo (sincronizado na abertura).
pub fn list_snapshots(
    catalog: &Catalog,
    repo: &Repository,
) -> Result<Vec<SnapshotRecord>, EngineError> {
    Ok(catalog.snapshots(repo.id())?)
}

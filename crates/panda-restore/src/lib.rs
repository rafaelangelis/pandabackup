//! Restauração verificada (RESTORE_AND_RETENTION.md §2).
//!
//! Fluxo:
//! 1. confere o snapshot (commit, manifest, presença e tamanho dos objetos);
//!    snapshot `degraded` é recusado;
//! 2. cria uma pasta **parcial** ao lado do destino
//!    (`<destino>.panda-parcial-<id>`), nunca o próprio destino;
//! 3. cada arquivo é montado a partir dos objetos (cada objeto conferido pelo
//!    envelope e pelo identificador), gravado, recebe flush, é **relido do
//!    arquivo** (pelo mesmo handle, depois do flush; Fase 13e, R124) e
//!    comparado com o BLAKE3 do manifest;
//! 4. manifest v4: fluxos alternativos (conferidos como o conteúdo) e
//!    hard links entre os itens restaurados juntos;
//! 5. datas e atributos suportados são aplicados (pastas por último);
//! 6. só se pedido, as permissões gravadas (só as explícitas; as herdadas
//!    vêm do destino), das pastas mais rasas para as mais fundas;
//! 7. só então a pasta parcial é renomeada para o destino (sem sobrescrever).
//!
//! O destino só aparece com tudo conferido. Se algo falhar, a pasta parcial
//! fica no disco (nunca é apagada automaticamente) e o erro informa onde.
//! Nada existente é sobrescrito: o destino não pode existir e cada arquivo
//! é criado com `create_new`.

use panda_fs_windows::ntfs::{self, SecurityApplied};
use panda_fs_windows::token::{as_client, as_client_io};
use panda_fs_windows::{FsError, perf};
use panda_repository::format::Segment;
use panda_repository::format::{self, display_path, path_key};
use panda_repository::{Entry, Id, Name, RepoError, Repository, SkipReason, Times, VerifyLevel};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, Write};
use std::path::{Path, PathBuf};

#[cfg(any(test, feature = "fault-injection"))]
pub use panda_repository::{CRASH_EXIT_CODE, FaultAction};

/// Sufixo da pasta parcial de uma restauração em andamento ou interrompida.
pub const PARTIAL_SUFFIX: &str = ".panda-parcial-";

#[derive(Debug, thiserror::Error)]
pub enum RestoreError {
    #[error(transparent)]
    Repo(#[from] RepoError),
    #[error("o snapshot está degradado e não pode ser restaurado com segurança: {0}")]
    SnapshotDegraded(String),
    #[error("o destino já existe; a restauração nunca sobrescreve (escolha uma pasta nova)")]
    DestinationExists,
    #[error("a pasta onde o destino seria criado não existe")]
    DestinationParentMissing,
    #[error("o destino não pode ficar dentro do repositório")]
    DestinationInsideRepository,
    #[error("{0} não existe neste snapshot")]
    NotInSnapshot(String),
    #[error("caminho dentro do snapshot inválido: {0}")]
    InvalidSelection(String),
    #[error("{op}: {source}")]
    Io {
        op: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Fs(#[from] FsError),
    #[error("{0}: o conteúdo restaurado não confere com o hash do backup")]
    ContentMismatch(String),
    #[error("falha injetada para teste em {0}")]
    FaultInjected(&'static str),
}

impl RestoreError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Repo(e) => e.code(),
            Self::SnapshotDegraded(_) => "restore.snapshot_degraded",
            Self::DestinationExists => "restore.destination_exists",
            Self::DestinationParentMissing => "restore.destination_parent_missing",
            Self::DestinationInsideRepository => "restore.destination_inside_repository",
            Self::NotInSnapshot(_) => "restore.not_in_snapshot",
            Self::InvalidSelection(_) => "restore.invalid_selection",
            Self::Fs(FsError::ReparsePoint) => "restore.reparse_point",
            Self::Io { .. } | Self::Fs(_) => "restore.io_error",
            Self::ContentMismatch(_) => "restore.content_mismatch",
            Self::FaultInjected(_) => "restore.fault_injected",
        }
    }

    fn io(op: &'static str, source: std::io::Error) -> Self {
        Self::Io { op, source }
    }
}

/// Erro de restauração com a pasta parcial que ficou no disco, se houver.
#[derive(Debug, thiserror::Error)]
#[error("{error}")]
pub struct RestoreFailure {
    pub error: RestoreError,
    /// Pasta parcial deixada para o usuário (nunca apagada automaticamente).
    pub partial_folder: Option<PathBuf>,
}

impl From<RestoreError> for RestoreFailure {
    fn from(error: RestoreError) -> Self {
        Self {
            error,
            partial_folder: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RestoreRequest<'a> {
    pub snapshot_id: &'a str,
    /// Pasta nova (não pode existir; a pasta acima dela precisa existir).
    pub destination: &'a Path,
    /// Só este arquivo/pasta do snapshot (com o que houver dentro). O item
    /// vai para dentro do destino com o próprio nome.
    pub selection: Option<Vec<Name>>,
    /// Manifest v4: aplicar também as permissões gravadas (só as entradas
    /// explícitas da DACL e o dono, quando o Windows deixa). Desligado por
    /// padrão: permissões de outra máquina ou de outro usuário podem
    /// trancar quem restaurou fora dos arquivos (ADR-032).
    pub permissions: bool,
}

/// Item que estava na origem mas não entrou no backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NotInBackup {
    pub path: String,
    pub reason: SkipReason,
    pub reason_text: &'static str,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreReport {
    pub snapshot_id: String,
    pub destination: String,
    pub manifest_version: u16,
    pub files: u64,
    pub directories: u64,
    /// Bytes gravados, relidos do disco e conferidos com o hash do backup.
    pub bytes_verified: u64,
    /// Itens da seleção que não estavam no backup (com o motivo).
    pub not_in_backup: Vec<NotInBackup>,
    /// Arquivos que não puderam ser lidos naquele backup (ex.: em uso) e
    /// por isso guardam a versão anterior; restaurados com essa versão.
    pub previous_version: Vec<NotInBackup>,
    /// Manifest v4: itens restaurados cujas permissões ou fluxos não
    /// puderam ser lidos naquele backup.
    pub metadata_missing: Vec<NotInBackup>,
    /// Datas/atributos/fluxos/permissões que não puderam ser aplicados (o
    /// conteúdo está certo).
    pub metadata_warnings: Vec<String>,
    /// Manifest v4: fluxos alternativos gravados e conferidos.
    pub streams: u64,
    /// Manifest v4: nomes recriados como hard link do arquivo já restaurado.
    pub hard_links: u64,
    /// O backup tem permissões gravadas para os itens restaurados.
    pub permissions_available: bool,
    /// Itens com as permissões aplicadas (só com o pedido).
    pub permissions_applied: u64,
    /// Desses, com o dono de quem restaurou (o Windows não deixou trocar).
    pub permissions_owner_kept: u64,
}

/// Pontos de falha da restauração (testes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RestorePoint {
    /// Pasta parcial criada.
    PartialCreated,
    /// Um arquivo gravado e conferido.
    FileWritten,
    /// Tudo conferido, antes de renomear a pasta parcial para o destino.
    BeforePublish,
    /// Destino publicado.
    Published,
}

impl RestorePoint {
    pub const ALL: [Self; 4] = [
        Self::PartialCreated,
        Self::FileWritten,
        Self::BeforePublish,
        Self::Published,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::PartialCreated => "partial_created",
            Self::FileWritten => "file_written",
            Self::BeforePublish => "before_publish",
            Self::Published => "published",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.name() == s)
    }
}

/// Plano de falha para testes.
#[cfg(any(test, feature = "fault-injection"))]
#[derive(Debug, Clone, Copy)]
pub struct RestoreFault {
    pub point: RestorePoint,
    pub skip: u32,
    pub action: FaultAction,
}

#[derive(Debug, Default)]
struct Faults {
    #[cfg(any(test, feature = "fault-injection"))]
    plan: Option<RestoreFault>,
}

impl Faults {
    #[cfg_attr(
        not(any(test, feature = "fault-injection")),
        allow(clippy::unused_self, clippy::unnecessary_wraps)
    )]
    fn hit(&mut self, point: RestorePoint) -> Result<(), RestoreError> {
        #[cfg(any(test, feature = "fault-injection"))]
        if let Some(plan) = &mut self.plan
            && plan.point == point
        {
            if plan.skip > 0 {
                plan.skip -= 1;
            } else {
                match plan.action {
                    FaultAction::Error => {
                        self.plan = None;
                        return Err(RestoreError::FaultInjected(point.name()));
                    }
                    FaultAction::Crash => std::process::exit(CRASH_EXIT_CODE),
                    // Só vale para objetos do repositório (gravação); aqui
                    // não há o que corromper: plano ignorado.
                    FaultAction::CorruptReadBack => self.plan = None,
                }
            }
        }
        let _ = point;
        Ok(())
    }
}

/// Restaura um snapshot (ou parte dele) numa pasta nova.
pub fn restore(
    repo: &Repository,
    req: &RestoreRequest<'_>,
) -> Result<RestoreReport, RestoreFailure> {
    run(repo, req, Faults::default())
}

/// [`restore`] com um ponto de falha injetado (testes).
#[cfg(any(test, feature = "fault-injection"))]
pub fn restore_with_fault(
    repo: &Repository,
    req: &RestoreRequest<'_>,
    fault: RestoreFault,
) -> Result<RestoreReport, RestoreFailure> {
    run(repo, req, Faults { plan: Some(fault) })
}

/// Pastas parciais deixadas por restaurações interrompidas ao lado de
/// `destination` (para avisar o usuário; nunca são apagadas aqui).
pub fn partial_folders_near(destination: &Path) -> Vec<PathBuf> {
    let (Some(parent), Some(name)) = (destination.parent(), destination.file_name()) else {
        return Vec::new();
    };
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let mut prefix = name.to_string_lossy().into_owned();
    prefix.push_str(PARTIAL_SUFFIX);
    let Ok(rd) = as_client_io(|| std::fs::read_dir(parent)) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

fn run(
    repo: &Repository,
    req: &RestoreRequest<'_>,
    mut faults: Faults,
) -> Result<RestoreReport, RestoreFailure> {
    // 1. Snapshot existe e está íntegro (nível rápido; o conteúdo de cada
    //    objeto é conferido durante a restauração).
    repo.read_commit(req.snapshot_id)
        .map_err(RestoreError::from)?;
    let check = repo.check_snapshot(
        req.snapshot_id,
        VerifyLevel::Quick,
        &mut HashSet::new(),
        &mut HashSet::new(),
    );
    if !check.problems.is_empty() {
        let summary = check
            .problems
            .iter()
            .take(3)
            .map(|p| format!("{}: {}", p.code, p.detail))
            .collect::<Vec<_>>()
            .join("; ");
        return Err(RestoreError::SnapshotDegraded(summary).into());
    }
    let (_, manifest) = repo
        .read_snapshot(req.snapshot_id)
        .map_err(RestoreError::from)?;

    // 2. Seleção.
    let (selected, strip, prefix) = select(&manifest.entries, req.selection.as_deref())?;
    let in_manifest: HashSet<Vec<Vec<u16>>> =
        manifest.entries.iter().map(|e| path_key(&e.path)).collect();
    // Manifest v4: permissões ou fluxos que não puderam ser lidos (o
    // conteúdo está no backup e é restaurado).
    let metadata_missing: Vec<NotInBackup> = manifest
        .skipped
        .iter()
        .filter(|s| s.reason == SkipReason::MetadataUnreadable)
        .filter(|s| path_key(&s.path).starts_with(&prefix))
        .map(|s| NotInBackup {
            path: s.display_path(),
            reason: s.reason,
            reason_text: s.reason.describe(),
            detail: s.detail.clone(),
        })
        .collect();
    let (previous_version, not_in_backup): (Vec<_>, Vec<_>) = manifest
        .skipped
        .iter()
        .filter(|s| s.reason != SkipReason::MetadataUnreadable)
        .filter(|s| path_key(&s.path).starts_with(&prefix))
        .map(|s| {
            (
                in_manifest.contains(&path_key(&s.path)),
                NotInBackup {
                    path: s.display_path(),
                    reason: s.reason,
                    reason_text: s.reason.describe(),
                    detail: s.detail.clone(),
                },
            )
        })
        .partition(|(kept, _)| *kept);
    let previous_version = previous_version.into_iter().map(|(_, n)| n).collect();
    let not_in_backup = not_in_backup.into_iter().map(|(_, n)| n).collect();

    // 3. Destino.
    let partial = prepare_destination(repo, req.destination)?;
    let mut job = Job {
        repo,
        partial: verbatim(&partial)?,
        created_dirs: HashSet::new(),
        report: RestoreReport {
            snapshot_id: req.snapshot_id.to_owned(),
            destination: req.destination.display().to_string(),
            manifest_version: manifest.format_version,
            files: 0,
            directories: 0,
            bytes_verified: 0,
            not_in_backup,
            previous_version,
            metadata_missing,
            metadata_warnings: Vec::new(),
            streams: 0,
            hard_links: 0,
            permissions_available: selected.iter().any(|e| e.security.is_some()),
            permissions_applied: 0,
            permissions_owner_kept: 0,
        },
        faults: &mut faults,
        restored: HashMap::new(),
    };
    let fail = |error: RestoreError| RestoreFailure {
        error,
        partial_folder: Some(partial.clone()),
    };
    job.faults.hit(RestorePoint::PartialCreated).map_err(fail)?;

    // 4. Conteúdo.
    let mut dirs: Vec<(PathBuf, &Entry)> = Vec::new();
    // Progresso real (Fase 12a): arquivos e bytes conferidos de um total
    // conhecido (o que foi selecionado).
    let total_files = selected.iter().filter(|e| !e.is_dir()).count() as u64;
    let total_bytes: u64 = selected
        .iter()
        .filter(|e| !e.is_dir())
        .map(|e| e.size)
        .sum();
    // Itens criados como hard link (dividem permissões e fluxos com o alvo).
    let mut linked: HashSet<Vec<Vec<u16>>> = HashSet::new();
    for entry in &selected {
        let rel = &entry.path[strip..];
        let target = job.ensure_parents(rel).map_err(fail)?;
        if entry.is_dir() {
            job.create_dir(&target, rel).map_err(fail)?;
            job.write_streams(&target, entry).map_err(fail)?;
            dirs.push((target, entry));
        } else {
            if job.link(&target, entry) {
                linked.insert(path_key(&entry.path));
                continue;
            }
            job.write_file(&target, entry).map_err(fail)?;
            job.faults.hit(RestorePoint::FileWritten).map_err(fail)?;
            panda_repository::progress::report(
                panda_repository::progress::Stage::Restore,
                job.report.files,
                Some(total_files),
                job.report.bytes_verified,
                Some(total_bytes),
            );
        }
    }
    panda_repository::progress::finish(
        panda_repository::progress::Stage::Restore,
        job.report.files,
        Some(total_files),
        job.report.bytes_verified,
        Some(total_bytes),
    );
    // 5. Metadados das pastas por último (gravar dentro delas muda as datas),
    //    das mais fundas para as mais rasas.
    for (path, entry) in dirs.iter().rev() {
        let _s = perf::span(perf::Stage::RestoreDirs);
        job.apply_metadata(path, entry);
    }
    // 6. Permissões, só com o pedido: das pastas mais rasas para as mais
    //    fundas (o manifest lista cada pasta antes do que está dentro), para
    //    a herança de cada item sair da pasta já pronta.
    if req.permissions {
        for entry in &selected {
            if linked.contains(&path_key(&entry.path)) {
                continue;
            }
            if let Some(sddl) = entry
                .security
                .and_then(|i| manifest.security_descriptors.get(i as usize))
            {
                let path = job.path_of(&entry.path[strip..]);
                job.apply_security(&path, entry, sddl);
            }
        }
    }

    // 6. Publicação.
    job.faults.hit(RestorePoint::BeforePublish).map_err(fail)?;
    match as_client(
        |e| FsError::Io {
            op: "agir como o usuário",
            source: e,
        },
        || panda_fs_windows::atomic::rename_no_replace(&partial, req.destination),
    ) {
        Ok(()) => {}
        Err(FsError::AlreadyExists) => return Err(fail(RestoreError::DestinationExists)),
        Err(e) => return Err(fail(e.into())),
    }
    let report = job.report;
    faults
        .hit(RestorePoint::Published)
        .map_err(RestoreFailure::from)?;
    tracing::info!(
        snapshot = %report.snapshot_id,
        files = report.files,
        directories = report.directories,
        bytes = report.bytes_verified,
        not_in_backup = report.not_in_backup.len(),
        "restauração concluída e conferida"
    );
    Ok(report)
}

type Selection<'m> = (Vec<&'m Entry>, usize, Vec<Vec<u16>>);

fn select<'m>(
    entries: &'m [Entry],
    selection: Option<&[Name]>,
) -> Result<Selection<'m>, RestoreError> {
    let Some(sel) = selection else {
        return Ok((entries.iter().collect(), 0, Vec::new()));
    };
    if sel.is_empty() || sel.len() > format::MAX_PATH_DEPTH {
        return Err(RestoreError::InvalidSelection("caminho vazio".into()));
    }
    for n in sel {
        n.validate()
            .map_err(|r| RestoreError::InvalidSelection(format!("{}: {r}", n.display())))?;
    }
    let key = path_key(sel);
    let chosen: Vec<&Entry> = entries
        .iter()
        .filter(|e| path_key(&e.path).starts_with(&key))
        .collect();
    if chosen.is_empty() {
        return Err(RestoreError::NotInSnapshot(display_path(sel)));
    }
    Ok((chosen, sel.len() - 1, key))
}

/// Valida o destino e cria a pasta parcial ao lado dele.
///
/// No serviço do agente, tudo do lado do destino é feito como o usuário
/// que pediu ([`as_client_io`]): ele não restaura onde não poderia gravar.
fn prepare_destination(repo: &Repository, dest: &Path) -> Result<PathBuf, RestoreError> {
    let repo_real = std::fs::canonicalize(&repo.paths().root)
        .map_err(|e| RestoreError::io("resolver repositório", e))?;
    match as_client_io(|| std::fs::symlink_metadata(dest)) {
        Ok(_) => return Err(RestoreError::DestinationExists),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(RestoreError::io("verificar destino", e)),
    }
    let name = dest
        .file_name()
        .ok_or(RestoreError::DestinationParentMissing)?;
    let parent = match dest.parent() {
        Some(p) if p.as_os_str().is_empty() => Path::new("."),
        Some(p) => p,
        None => return Err(RestoreError::DestinationParentMissing),
    };
    if !as_client_io(|| Ok(parent.is_dir())).unwrap_or(false) {
        return Err(RestoreError::DestinationParentMissing);
    }
    let parent_real = as_client_io(|| std::fs::canonicalize(parent))
        .map_err(|e| RestoreError::io("resolver destino", e))?;
    if parent_real.join(name).starts_with(&repo_real) {
        return Err(RestoreError::DestinationInsideRepository);
    }
    let mut partial_name = name.to_os_string();
    partial_name.push(PARTIAL_SUFFIX);
    partial_name.push(&uuid::Uuid::new_v4().simple().to_string()[..8]);
    let partial = parent.join(partial_name);
    as_client_io(|| std::fs::create_dir(&partial))
        .map_err(|e| RestoreError::io("criar pasta parcial", e))?;
    refuse_reparse(&partial)?;
    Ok(partial)
}

/// Caminho na forma `\\?\` (o Windows não interpreta nada): nomes do
/// manifest como `CON`, `NUL`, `COM1` ou terminados em ponto ou espaço
/// viram arquivos com esse nome, e não o console, o "nada" ou outro
/// arquivo (revisão de segurança 13c).
fn verbatim(path: &Path) -> Result<PathBuf, RestoreError> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let abs = std::path::absolute(path).map_err(|e| RestoreError::io("normalizar caminho", e))?;
    let units: Vec<u16> = abs.as_os_str().encode_wide().collect();
    let w = |s: &str| s.encode_utf16().collect::<Vec<u16>>();
    if units.starts_with(&w(r"\\?\")) {
        return Ok(abs);
    }
    let out = if let Some(unc) = units.strip_prefix(w(r"\\").as_slice()) {
        [w(r"\\?\UNC\"), unc.to_vec()].concat()
    } else {
        [w(r"\\?\"), units].concat()
    };
    Ok(PathBuf::from(std::ffi::OsString::from_wide(&out)))
}

fn refuse_reparse(path: &Path) -> Result<(), RestoreError> {
    if as_client_io(|| panda_fs_windows::reparse::is_reparse_point(path))
        .map_err(|e| RestoreError::io("verificar reparse point", e))?
    {
        return Err(FsError::ReparsePoint.into());
    }
    Ok(())
}

struct Job<'a> {
    repo: &'a Repository,
    partial: PathBuf,
    /// Pastas criadas por esta restauração (chave sem maiúsculas).
    created_dirs: HashSet<Vec<Vec<u16>>>,
    report: RestoreReport,
    faults: &'a mut Faults,
    /// Arquivos já gravados (caminho do manifest, sem maiúsculas → onde
    /// ficaram), para recriar os hard links.
    restored: HashMap<Vec<Vec<u16>>, PathBuf>,
}

/// Tamanho do buffer da releitura de conferência.
const REREAD_BUF: usize = 1024 * 1024;

impl Job<'_> {
    fn path_of(&self, rel: &[Name]) -> PathBuf {
        let mut p = self.partial.clone();
        for n in rel {
            p.push(n.to_os());
        }
        p
    }

    /// Cria as pastas acima de `rel` que ainda não existem (manifest v1
    /// não lista pastas) e devolve o caminho de `rel`.
    fn ensure_parents(&mut self, rel: &[Name]) -> Result<PathBuf, RestoreError> {
        for i in 1..rel.len() {
            if !self.created_dirs.contains(&path_key(&rel[..i])) {
                let p = self.path_of(&rel[..i]);
                self.create_dir(&p, &rel[..i])?;
            }
        }
        Ok(self.path_of(rel))
    }

    fn create_dir(&mut self, path: &Path, rel: &[Name]) -> Result<(), RestoreError> {
        as_client_io(|| std::fs::create_dir(path))
            .map_err(|e| RestoreError::io("criar pasta", e))?;
        refuse_reparse(path)?;
        self.created_dirs.insert(path_key(rel));
        self.report.directories += 1;
        Ok(())
    }

    fn write_file(&mut self, path: &Path, entry: &Entry) -> Result<(), RestoreError> {
        let display = entry.display_path();
        let expected = entry.content_hash.as_deref().unwrap_or_default();
        // O handle fecha no fim do bloco, antes de fluxos e datas.
        let size = {
            let created = perf::span(perf::Stage::RestoreCreate);
            let mut f = as_client_io(|| {
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(path)
            })
            .map_err(|e| RestoreError::io("criar arquivo", e))?;
            drop(created);
            let mut hasher = blake3::Hasher::new();
            let mut size: u64 = 0;
            for seg in &entry.segments {
                let id = Id::parse(&seg.object_id)
                    .ok_or_else(|| RestoreError::ContentMismatch(display.clone()))?;
                let read = perf::span(perf::Stage::RestoreObjRead);
                let data = self.repo.read_object(id, seg.len)?;
                drop(read);
                hasher.update(&data);
                size += data.len() as u64;
                let _w = perf::span(perf::Stage::RestoreWrite);
                f.write_all(&data)
                    .map_err(|e| RestoreError::io("gravar arquivo", e))?;
            }
            {
                let _flush = perf::span(perf::Stage::RestoreFlush);
                f.sync_all()
                    .map_err(|e| RestoreError::io("flush do arquivo", e))?;
            }
            if size != entry.size || hasher.finalize().to_hex().as_str() != expected {
                return Err(RestoreError::ContentMismatch(display));
            }
            // Releitura depois do flush (pode vir do cache do Windows):
            // confere o que de fato ficou no arquivo, não o que o programa
            // achou que gravou. Pelo mesmo handle: reabrir um arquivo
            // recém-gravado faz o antivírus examiná-lo antes (R124).
            let _reread = perf::span(perf::Stage::RestoreReread);
            let (size, hash) = reread(&mut f).map_err(|e| RestoreError::io("reler arquivo", e))?;
            if size != entry.size || hash.to_hex().as_str() != expected {
                return Err(RestoreError::ContentMismatch(display));
            }
            size
        };
        // Fluxos antes das datas: gravar um fluxo muda a data de modificação.
        let streams = perf::span(perf::Stage::RestoreStreams);
        self.write_streams(path, entry)?;
        drop(streams);
        let _meta = perf::span(perf::Stage::RestoreMeta);
        self.apply_metadata(path, entry);
        self.report.files += 1;
        self.report.bytes_verified += size;
        self.restored
            .insert(path_key(&entry.path), path.to_path_buf());
        Ok(())
    }

    /// Hard link (manifest v4): se o outro nome já foi restaurado agora,
    /// cria este como mais um nome dele. Devolve `false` quando não dá (o
    /// alvo ficou fora da seleção ou o Windows recusou): o arquivo é
    /// gravado normalmente.
    fn link(&mut self, path: &Path, entry: &Entry) -> bool {
        let Some(target) = entry
            .hard_link
            .as_ref()
            .and_then(|t| self.restored.get(&path_key(t)))
            .cloned()
        else {
            return false;
        };
        match as_client(
            |e| FsError::Io {
                op: "agir como o usuário",
                source: e,
            },
            || ntfs::create_hard_link(path, &target),
        ) {
            Ok(()) => {
                self.report.files += 1;
                self.report.hard_links += 1;
                self.restored
                    .insert(path_key(&entry.path), path.to_path_buf());
                true
            }
            Err(e) => {
                self.report.metadata_warnings.push(format!(
                    "{}: hard link não recriado, gravado como arquivo separado ({e})",
                    entry.display_path()
                ));
                false
            }
        }
    }

    /// Fluxos alternativos (manifest v4): cada um criado sem sobrescrever,
    /// gravado, relido e conferido como o conteúdo. Destino que não aceita
    /// fluxos (FAT, exFAT) vira aviso; conteúdo que não confere é erro.
    fn write_streams(&mut self, path: &Path, entry: &Entry) -> Result<(), RestoreError> {
        for st in &entry.streams {
            let shown = format!("{}:{}", entry.display_path(), st.name.display());
            let sp = ntfs::stream_path(path, &st.name.units());
            let created = as_client_io(|| {
                std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&sp)
            });
            let f = match created {
                Ok(f) => f,
                Err(e) => {
                    self.report
                        .metadata_warnings
                        .push(format!("{shown}: fluxo não restaurado ({e})"));
                    continue;
                }
            };
            self.write_verified(f, &st.segments, st.size, &st.content_hash, &shown)?;
            self.report.streams += 1;
        }
        Ok(())
    }

    /// Grava os pedaços num arquivo já criado (para leitura e escrita),
    /// confere, faz flush e relê pelo mesmo handle conferindo de novo.
    fn write_verified(
        &self,
        mut f: std::fs::File,
        segments: &[Segment],
        expected_size: u64,
        expected: &str,
        shown: &str,
    ) -> Result<(), RestoreError> {
        let mut hasher = blake3::Hasher::new();
        let mut size: u64 = 0;
        for seg in segments {
            let id = Id::parse(&seg.object_id)
                .ok_or_else(|| RestoreError::ContentMismatch(shown.to_owned()))?;
            let data = self.repo.read_object(id, seg.len)?;
            hasher.update(&data);
            size += data.len() as u64;
            f.write_all(&data)
                .map_err(|e| RestoreError::io("gravar fluxo", e))?;
        }
        f.sync_all()
            .map_err(|e| RestoreError::io("flush do fluxo", e))?;
        if size != expected_size || hasher.finalize().to_hex().as_str() != expected {
            return Err(RestoreError::ContentMismatch(shown.to_owned()));
        }
        let (size, hash) = reread(&mut f).map_err(|e| RestoreError::io("reler fluxo", e))?;
        if size != expected_size || hash.to_hex().as_str() != expected {
            return Err(RestoreError::ContentMismatch(shown.to_owned()));
        }
        Ok(())
    }

    /// Permissões gravadas (só com o pedido). Falha vira aviso: o conteúdo
    /// já foi conferido.
    fn apply_security(&mut self, path: &Path, entry: &Entry, sddl: &str) {
        match as_client(
            |e| FsError::Io {
                op: "agir como o usuário",
                source: e,
            },
            || ntfs::apply_security(path, sddl),
        ) {
            Ok(SecurityApplied::Full) => self.report.permissions_applied += 1,
            Ok(SecurityApplied::OwnerKept) => {
                self.report.permissions_applied += 1;
                self.report.permissions_owner_kept += 1;
            }
            Ok(SecurityApplied::NullDaclSkipped) => self.report.metadata_warnings.push(format!(
                "{}: permissões não aplicadas (no backup, todos podiam tudo; ficou a da pasta de destino)",
                entry.display_path()
            )),
            Err(e) => self.report.metadata_warnings.push(format!(
                "{}: permissões não aplicadas ({e})",
                entry.display_path()
            )),
        }
    }

    /// Datas e atributos. Falha aqui não invalida o conteúdo (já
    /// conferido): vira aviso no relatório, nunca é ignorada em silêncio.
    fn apply_metadata(&mut self, path: &Path, entry: &Entry) {
        if let Some(t) = entry.times
            && let Err(e) = as_client_io(|| apply_times(path, t))
        {
            self.report.metadata_warnings.push(format!(
                "{}: datas não aplicadas ({e})",
                entry.display_path()
            ));
        }
        if let Some(a) = entry.attributes
            && let Err(e) = as_client(
                |e| FsError::Io {
                    op: "agir como o usuário",
                    source: e,
                },
                || panda_fs_windows::attributes::set_basic(path, a),
            )
        {
            self.report.metadata_warnings.push(format!(
                "{}: atributos não aplicados ({e})",
                entry.display_path()
            ));
        }
    }
}

/// Relê do começo, pelo mesmo handle, um arquivo gravado e com flush:
/// tamanho e BLAKE3 do que ficou nele.
fn reread(f: &mut std::fs::File) -> std::io::Result<(u64, blake3::Hash)> {
    f.seek(std::io::SeekFrom::Start(0))?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; REREAD_BUF];
    let mut size: u64 = 0;
    loop {
        let n = match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buf[..n]);
        size += n as u64;
    }
    Ok((size, hasher.finalize()))
}

/// Diferença entre 1601-01-01 (FILETIME) e 1970-01-01, em 100 ns.
const FILETIME_UNIX_EPOCH: u64 = 116_444_736_000_000_000;

/// FILETIME → `SystemTime`. `None` para 0 (data desconhecida) ou fora do
/// intervalo representável.
pub fn filetime_to_system(ft: u64) -> Option<std::time::SystemTime> {
    if ft == 0 {
        return None;
    }
    let to_duration = |ticks: u64| {
        let nanos = u32::try_from(ticks % 10_000_000).ok()? * 100;
        Some(std::time::Duration::new(ticks / 10_000_000, nanos))
    };
    let unix = std::time::UNIX_EPOCH;
    if ft >= FILETIME_UNIX_EPOCH {
        to_duration(ft - FILETIME_UNIX_EPOCH).and_then(|d| unix.checked_add(d))
    } else {
        to_duration(FILETIME_UNIX_EPOCH - ft).and_then(|d| unix.checked_sub(d))
    }
}

fn apply_times(path: &Path, t: Times) -> std::io::Result<()> {
    use std::os::windows::fs::{FileTimesExt, OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_WRITE_ATTRIBUTES,
    };
    let f = std::fs::OpenOptions::new()
        .access_mode(FILE_WRITE_ATTRIBUTES)
        .share_mode(0x7)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let mut times = std::fs::FileTimes::new();
    if let Some(m) = filetime_to_system(t.modified) {
        times = times.set_modified(m);
    }
    if let Some(c) = filetime_to_system(t.created) {
        times = times.set_created(c);
    }
    f.set_times(times)
}

#[cfg(test)]
mod tests;

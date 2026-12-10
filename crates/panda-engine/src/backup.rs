//! Backup de uma pasta: enumera, captura e registra o snapshot. Completo
//! (Fase 3) ou incremental a partir de um snapshot anterior (Fase 4).
//!
//! Política de itens especiais (WINDOWS_MONITORING.md §7 e §9,
//! REPOSITORY_FORMAT.md §10). Nada é ignorado em silêncio: o que não é
//! copiado entra no manifest com o motivo.
//!
//! | Item | Tratamento |
//! |---|---|
//! | symlink, junction, ponto de montagem | não seguido; `link` |
//! | nuvem não baixada (OneDrive etc.) | não lido (seria rede); `cloudOnly` |
//! | nuvem baixada, compactação do Windows, deduplicação | lido normalmente |
//! | bloqueado por outro programa | `inUse` sem VSS; lido pela cópia de sombra com VSS |
//! | mudou durante a leitura | conteúdo descartado; `changedDuringRead` |
//! | nome inválido / repetido sem maiúsculas | `invalidName` / `nameCollision` |
//! | a pasta do próprio repositório | `repository` |
//!
//! Cada arquivo é aberto **sem** compartilhar escrita: enquanto é lido,
//! nenhum outro programa consegue abri-lo para escrever. Quem já o tinha
//! aberto para escrita faz a abertura falhar (`inUse`).
//!
//! **Incremental.** Com um snapshot-base, um arquivo com o mesmo tamanho e
//! as mesmas datas do backup anterior, e que o vigia não marcou como
//! alterado, é reaproveitado sem reler a origem. Um arquivo que existia no
//! backup anterior e agora não pode ser lido (em uso, acesso negado, mudou
//! durante a leitura) fica com a versão anterior, e o manifest registra o
//! motivo com "versão anterior mantida". O mesmo vale para uma pasta que
//! não pôde ser listada (o conteúdo anterior dela é mantido).
//!
//! **Cópia de sombra (VSS, Fase 8).** Com [`VssMode::Auto`] ou
//! [`VssMode::Always`], a pasta é listada e lida de uma cópia de sombra do
//! volume: tudo do mesmo instante, inclusive arquivos abertos para escrita
//! por outros programas. Os caminhos gravados são os da pasta original.
//! `Auto` sem VSS possível (sem administrador, disco sem suporte, outra
//! cópia em andamento) faz o backup normal e registra o motivo em
//! [`VssReport`]; `Always` recusa sem gravar nada.

use crate::activity::{
    ActivityExclusions, ActivityObserver, ActivitySignals, ContentSample, ObservedFile, Sampler,
    extension_of,
};
use crate::journal::{self, Scope};
use crate::{EngineError, finish_snapshot, source_err};
use panda_catalog::Catalog;
use panda_fs_windows::identity::{FileIdentity, identity_of, identity_of_file};
use panda_fs_windows::reparse::{FILE_ATTRIBUTE_REPARSE_POINT, is_name_surrogate, reparse_tag};
use panda_fs_windows::vss::{ShadowCopy, VssError};
use panda_fs_windows::{ntfs, perf};
use panda_repository::format::{self, ATTRIBUTE_MASK, Entry, Manifest};
use panda_repository::{
    AddedEntry, CapturedFile, CommitOutcome, EntryMeta, Name, RepoError, Repository, SkipReason,
    SnapshotWriter, StreamEntry, Times,
};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs::Metadata;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_DELETE: u32 = 0x4;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
/// Com o direito de backup ligado (serviço do agente), lê arquivos que a
/// conta do serviço não tem na DACL; sem ele, não muda nada.
const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
/// Detalhe gravado quando a versão anterior de um item é mantida.
pub const KEPT_PREVIOUS: &str = "versão anterior mantida";

/// Item não copiado, para exibição.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedItem {
    pub path: String,
    /// Chave do caminho (sem maiúsculas), para comparar com o snapshot-base.
    #[serde(skip)]
    pub(crate) key: Vec<Vec<u16>>,
    pub reason: SkipReason,
    pub reason_text: &'static str,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderSnapshotOutcome {
    pub snapshot_id: String,
    pub source: String,
    pub files: u64,
    pub directories: u64,
    pub logical_bytes: u64,
    pub skipped: Vec<SkippedItem>,
    /// Arquivos aproveitados do snapshot-base sem reler a origem.
    pub unchanged_files: u64,
    /// Arquivos/pastas com a versão anterior mantida (não puderam ser lidos).
    pub kept_previous: u64,
    /// Pastas listadas do disco (num ciclo pelo journal, só as que
    /// mudaram; as outras vieram do snapshot-base).
    pub listed_directories: u64,
    pub commit: CommitOutcome,
    pub vss: VssReport,
    /// Sinais de atividade suspeita (Fase 11): só num backup incremental
    /// pedido com [`FolderBackup::activity`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity: Option<ActivitySignals>,
}

/// Uso da cópia de sombra (VSS).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VssMode {
    /// Usa quando possível; senão, backup normal com o motivo registrado.
    Auto,
    /// Exige: sem cópia de sombra, nada é gravado.
    Always,
    /// Não usa (padrão da API do motor; a CLI usa `Auto`).
    #[default]
    Never,
}

/// O que aconteceu com a cópia de sombra neste backup.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VssReport {
    /// A pasta foi lida de uma cópia de sombra.
    pub used: bool,
    /// Código estável do motivo de não ter usado (`vss.not_elevated`...).
    /// `None` se usou ou se não foi pedida (`Never`).
    pub not_used_code: Option<&'static str>,
    pub not_used_reason: Option<String>,
    /// Writers (programas que participam do VSS) que relataram falha: os
    /// arquivos deles foram copiados, mas podem não estar num ponto
    /// consistente para aquele programa.
    pub writer_problems: Vec<String>,
}

/// Pedido de backup de pasta.
#[derive(Debug)]
pub struct FolderBackup<'a> {
    pub folder: &'a Path,
    /// Snapshot anterior desta pasta (incremental). `None` = completo.
    pub base: Option<&'a Manifest>,
    /// Caminhos (chave sem maiúsculas) que o vigia viu mudar: relidos mesmo
    /// com tamanho e datas iguais aos do snapshot-base.
    pub dirty: &'a HashSet<Vec<Vec<u16>>>,
    /// Identidade esperada da pasta: se mudar durante o backup (disco
    /// trocado, pasta substituída), nada é publicado.
    pub expected_root: Option<FileIdentity>,
    /// Sem alterações em relação ao snapshot-base, não grava snapshot.
    pub only_if_changed: bool,
    /// Pedido de parada (Ctrl+C): o snapshot em andamento é abandonado.
    pub stop: Option<&'a AtomicBool>,
    /// Cópia de sombra (VSS).
    pub vss: VssMode,
    /// Medir sinais de atividade suspeita (Fase 11), com estas exceções.
    /// Só vale com snapshot-base.
    pub activity: Option<&'a ActivityExclusions>,
    /// Só relistar estas pastas (USN Journal, ADR-033); o resto vem do
    /// snapshot-base sem tocar no disco. Só vale com snapshot-base e sem
    /// cópia de sombra; `None` = percorre tudo.
    pub scope: Option<&'a Scope>,
}

impl<'a> FolderBackup<'a> {
    /// Backup completo, sempre gravado (Fase 3), sem cópia de sombra.
    pub fn full(folder: &'a Path, empty: &'a HashSet<Vec<Vec<u16>>>) -> Self {
        Self {
            folder,
            base: None,
            dirty: empty,
            expected_root: None,
            only_if_changed: false,
            stop: None,
            vss: VssMode::Never,
            activity: None,
            scope: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "result")]
pub enum FolderBackupResult {
    Committed(Box<FolderSnapshotOutcome>),
    /// Nada mudou em relação ao snapshot-base; nada foi gravado.
    Unchanged {
        files: u64,
        skipped: Vec<SkippedItem>,
        kept_previous: u64,
        vss: VssReport,
        /// Pastas listadas do disco neste ciclo.
        listed_directories: u64,
    },
}

impl FolderBackupResult {
    /// Itens que podem dar certo numa nova tentativa (em uso, mudando).
    pub fn retry_suggested(&self) -> bool {
        let skipped = match self {
            Self::Committed(o) => &o.skipped,
            Self::Unchanged { skipped, .. } => skipped,
        };
        skipped.iter().any(|s| is_transient(s.reason))
    }

    /// Algum item não copiado seria lido por uma cópia de sombra?
    pub fn vss_would_help(&self) -> bool {
        let skipped = match self {
            Self::Committed(o) => &o.skipped,
            Self::Unchanged { skipped, .. } => skipped,
        };
        skipped.iter().any(SkippedItem::vss_would_help)
    }
}

impl SkippedItem {
    /// Em uso ou mudou durante a leitura, e não é um arquivo que o Windows
    /// exclui das cópias de sombra.
    pub fn vss_would_help(&self) -> bool {
        matches!(
            self.reason,
            SkipReason::InUse | SkipReason::ChangedDuringRead
        ) && !self
            .detail
            .as_deref()
            .is_some_and(|d| d.contains(EXCLUDED_FROM_SHADOW))
    }
}

/// Motivos que podem desaparecer sozinhos (nova tentativa faz sentido).
pub fn is_transient(reason: SkipReason) -> bool {
    matches!(
        reason,
        SkipReason::InUse
            | SkipReason::ChangedDuringRead
            | SkipReason::AccessDenied
            | SkipReason::ReadError
    )
}

/// Cria um snapshot com todo o conteúdo de `folder` (arquivos e pastas,
/// inclusive vazias), com datas e atributos básicos.
pub fn create_snapshot_from_folder(
    catalog: &Catalog,
    repo: &mut Repository,
    folder: &Path,
    app_version: &str,
) -> Result<FolderSnapshotOutcome, EngineError> {
    let empty = HashSet::new();
    match backup_folder(
        catalog,
        repo,
        &FolderBackup::full(folder, &empty),
        app_version,
    )? {
        FolderBackupResult::Committed(o) => Ok(*o),
        // `only_if_changed = false`: sempre grava.
        FolderBackupResult::Unchanged { .. } => Err(source_err(folder, "nada foi gravado")),
    }
}

struct Walked {
    files: u64,
    directories: u64,
    /// Pastas listadas do disco (as outras vieram do snapshot-base).
    listed_directories: u64,
    bytes: u64,
    unchanged: u64,
    kept_previous: u64,
    skipped: Vec<SkippedItem>,
    changed: bool,
    activity: Option<ActivitySignals>,
}

/// Backup de pasta, completo ou incremental (ver [`FolderBackup`]).
pub fn backup_folder(
    catalog: &Catalog,
    repo: &mut Repository,
    req: &FolderBackup<'_>,
    app_version: &str,
) -> Result<FolderBackupResult, EngineError> {
    let folder = req.folder;
    check_root(repo, folder)?;
    if let Some(expected) = req.expected_root {
        check_identity(folder, expected)?;
    }
    let live_identity = match req.expected_root {
        Some(id) => Some(id),
        None => identity_of(folder).ok(),
    };
    let repo_real = std::fs::canonicalize(&repo.paths().root)
        .map_err(|e| source_err(&repo.paths().root, e.to_string()))?;
    let (shadow, mut vss) = open_shadow(folder, req.vss)?;
    let (read_root, repo_match, live_root) = match &shadow {
        Some(sc) => {
            let root = sc.path_for(folder).ok_or_else(|| {
                source_err(folder, "a pasta não foi encontrada na cópia de sombra")
            })?;
            // A pasta na cópia é a mesma que foi conferida (não foi trocada
            // entre a conferência e a cópia)? O ID do arquivo se mantém na
            // cópia de sombra. Sem a identidade, não há como conferir: erro.
            let live = live_identity.ok_or_else(|| {
                source_err(
                    folder,
                    "identidade da pasta ilegível; a cópia de sombra não pode ser conferida",
                )
            })?;
            match identity_of(&root) {
                Ok(id) if id.file_id == live.file_id => {}
                Ok(_) => return Err(EngineError::SourceReplaced),
                Err(e) => return Err(source_err(folder, e.to_string())),
            }
            let repo_match = RepoMatch {
                live: Some(repo_real.clone()),
                // `None` = repositório em outro volume (não aparece na cópia).
                shadow: sc.path_for(&repo_real),
            };
            (root, repo_match, Some(folder.to_path_buf()))
        }
        None => (
            folder.to_path_buf(),
            RepoMatch {
                live: Some(repo_real.clone()),
                shadow: None,
            },
            None,
        ),
    };
    let lister = Lister {
        read_root: read_root.clone(),
        live_root,
    };
    let base = req.base.map(BaseIndex::new);
    // Relistar só o que o journal apontou: precisa do snapshot-base e
    // leitura direta da pasta (a cópia de sombra percorre tudo).
    let scope = match (req.scope, &base, &shadow) {
        (Some(s), Some(_), None) => Some(s),
        _ => None,
    };
    let root_from_base = scope.is_some_and(|s| !s.dirs.contains(&Vec::new()));
    let root_children = if root_from_base {
        Vec::new()
    } else {
        lister
            .list(&read_root, false)
            .map_err(|e| source_err(folder, e.to_string()))?
    };
    let root_listed = u64::from(!root_from_base);
    let snapshot_id = uuid::Uuid::new_v4().to_string();
    let repo_id = repo.id().to_owned();
    let started_at = panda_repository::now_utc();
    let source = folder.to_str();
    if !req.only_if_changed {
        catalog.insert_pending_snapshot(&snapshot_id, &repo_id, &started_at, source)?;
    }
    let label = folder
        .file_name()
        .map(Name::from_os)
        .filter(|n| n.validate().is_ok());
    // Manifest v3: identidade da pasta (liga os snapshots dela na linha do
    // tempo mesmo se o caminho mudar). Sem ela, o snapshot vale igual.
    let source_identity = live_identity.map(FileIdentity::to_text);

    enum Written {
        Committed(Box<CommitOutcome>, Walked),
        Unchanged(Walked),
    }
    let observer = match (req.activity, &base) {
        (Some(ex), Some(b)) => Some(ActivityObserver::new(ex.clone(), b.extensions())),
        _ => None,
    };
    let written = (|| {
        let mut writer = repo.begin_snapshot(&snapshot_id, app_version)?;
        let mut walk = Walk {
            writer: &mut writer,
            repo_match,
            lister,
            from_live: false,
            base: base.as_ref(),
            dirty: req.dirty,
            scoped: scope.map(|s| Scoped::new(s, req.dirty, base.as_ref())),
            stop: req.stop,
            seen_keys: HashSet::new(),
            links: HashMap::new(),
            observer,
            out: Walked {
                files: 0,
                directories: 0,
                listed_directories: root_listed,
                bytes: 0,
                unchanged: 0,
                kept_previous: 0,
                skipped: Vec::new(),
                changed: base.is_none(),
                activity: None,
            },
        };
        let walked = walk
            .writer
            .set_source_label(label)
            .and_then(|()| walk.writer.set_source_identity(source_identity))
            .map_err(EngineError::from)
            .and_then(|()| walk.run(root_children, root_from_base))
            .and_then(|()| shadow_still_valid(shadow.as_ref()))
            .and_then(|()| match req.expected_root {
                // A pasta lida até o fim é a mesma do começo?
                Some(expected) => check_identity(folder, expected),
                None => Ok(()),
            });
        let seen = std::mem::take(&mut walk.seen_keys);
        let observer = walk.observer.take();
        let mut out = walk.out;
        panda_repository::progress::finish(
            panda_repository::progress::Stage::Backup,
            out.files,
            None,
            out.bytes,
            None,
        );
        if walked.is_ok()
            && let Some(b) = &base
        {
            out.changed |= b.differs(&seen, &out.skipped);
            out.activity = observer.map(|o| {
                let gone = b.files_gone(&seen, |path| !o.excludes_path(path));
                o.finish(gone)
            });
        }
        match walked {
            Ok(()) if !out.changed && req.only_if_changed => {
                writer.abandon()?;
                Ok(Written::Unchanged(out))
            }
            Ok(()) => {
                if req.only_if_changed {
                    // Só agora: uma conferência sem alterações não deixa
                    // rastro no catálogo.
                    catalog.insert_pending_snapshot(&snapshot_id, &repo_id, &started_at, source)?;
                }
                Ok(Written::Committed(Box::new(writer.commit()?), out))
            }
            Err(e) => {
                if let Err(ab) = writer.abandon() {
                    tracing::warn!(
                        code = ab.code(),
                        "journal não removido; a recuperação resolve"
                    );
                }
                Err(e)
            }
        }
    })();
    // Leitura terminada: avisa os writers e apaga a cópia de sombra. Num
    // erro, a cópia é descartada do mesmo jeito (Drop).
    if let Some(sc) = shadow {
        vss.writer_problems = sc.finish().iter().map(ToString::to_string).collect();
        for w in &vss.writer_problems {
            tracing::warn!(writer = %w, "writer do VSS relatou falha");
        }
    }

    let written = match written {
        Ok(Written::Unchanged(out)) => {
            tracing::info!(
                files = out.files,
                "pasta conferida: nada mudou desde o último snapshot"
            );
            return Ok(FolderBackupResult::Unchanged {
                files: out.files,
                skipped: out.skipped,
                kept_previous: out.kept_previous,
                vss,
                listed_directories: out.listed_directories,
            });
        }
        Ok(Written::Committed(c, out)) => Ok((*c, out)),
        Err(e) => Err(e),
    };
    let catalog_time = perf::span(perf::Stage::Catalog);
    let (commit, out) = finish_snapshot(catalog, repo, &snapshot_id, written, |w| {
        (&w.0, Some(w.1.skipped.len() as u64))
    })?;
    crate::history::index_after_commit(catalog, repo);
    record_vss(catalog, &snapshot_id, req.vss, &vss);
    drop(catalog_time);
    tracing::info!(
        snapshot = %snapshot_id,
        files = out.files,
        directories = out.directories,
        unchanged = out.unchanged,
        kept_previous = out.kept_previous,
        skipped = out.skipped.len(),
        "backup da pasta concluído"
    );
    Ok(FolderBackupResult::Committed(Box::new(
        FolderSnapshotOutcome {
            snapshot_id,
            source: folder.display().to_string(),
            files: out.files,
            directories: out.directories,
            logical_bytes: out.bytes,
            skipped: out.skipped,
            unchanged_files: out.unchanged,
            kept_previous: out.kept_previous,
            listed_directories: out.listed_directories,
            commit,
            vss,
            activity: out.activity,
        },
    )))
}

/// Cria a cópia de sombra conforme o modo. `Auto` sem VSS possível segue
/// sem ela (motivo no relatório); `Always` recusa.
fn open_shadow(
    folder: &Path,
    mode: VssMode,
) -> Result<(Option<ShadowCopy>, VssReport), EngineError> {
    if mode == VssMode::Never {
        return Ok((None, VssReport::default()));
    }
    match ShadowCopy::create(folder) {
        Ok(sc) => {
            tracing::info!("pasta lida de uma cópia de sombra (VSS)");
            Ok((
                Some(sc),
                VssReport {
                    used: true,
                    ..VssReport::default()
                },
            ))
        }
        Err(e) if mode == VssMode::Always => Err(EngineError::Vss(e)),
        Err(e) => {
            tracing::warn!(code = e.code(), "cópia de sombra (VSS) não usada: {e}");
            Ok((
                None,
                VssReport {
                    used: false,
                    not_used_code: Some(e.code()),
                    not_used_reason: Some(e.to_string()),
                    writer_problems: Vec::new(),
                },
            ))
        }
    }
}

/// Registra na auditoria do catálogo (sem mudar o esquema nem o formato do
/// repositório) se o snapshot veio de uma cópia de sombra.
fn record_vss(catalog: &Catalog, snapshot_id: &str, mode: VssMode, vss: &VssReport) {
    if mode == VssMode::Never {
        return;
    }
    let mut detail = format!("snapshot={snapshot_id}; ");
    if vss.used {
        detail.push_str("lido de cópia de sombra");
        if !vss.writer_problems.is_empty() {
            detail.push_str("; writers com falha: ");
            detail.push_str(&vss.writer_problems.join(" | "));
        }
    } else {
        detail.push_str("sem cópia de sombra: ");
        detail.push_str(vss.not_used_code.unwrap_or("?"));
    }
    let detail: String = detail.chars().take(1000).collect();
    if let Err(e) = catalog.record_audit("snapshot.vss", vss.used, Some(&detail)) {
        tracing::warn!(code = e.code(), "uso do VSS não registrado na auditoria");
    }
}

/// Como reconhecer a pasta do próprio repositório dentro da origem.
struct RepoMatch {
    /// Caminho real do repositório (itens lidos da pasta original).
    live: Option<PathBuf>,
    /// O repositório dentro da cópia de sombra (`None` sem cópia ou se ele
    /// fica em outro volume e não pode aparecer lá).
    shadow: Option<PathBuf>,
}

impl RepoMatch {
    fn matches(&self, dir: &Path) -> bool {
        // Os caminhos da cópia não têm nome de unidade (a resolução
        // canônica falha); os dois saem da mesma raiz com a grafia real do
        // disco. Comparação sem maiúsculas, como o NTFS.
        if let Some(inside) = &self.shadow
            && dir.as_os_str().to_string_lossy().to_lowercase()
                == inside.as_os_str().to_string_lossy().to_lowercase()
        {
            return true;
        }
        self.live
            .as_ref()
            .is_some_and(|real| std::fs::canonicalize(dir).ok().as_ref() == Some(real))
    }
}

/// A cópia ainda existe? Se o Windows a apagou no meio (falta de espaço),
/// o que foi lido depois disso não vale (itens "sumidos"): nada é gravado.
fn shadow_still_valid(shadow: Option<&ShadowCopy>) -> Result<(), EngineError> {
    match shadow {
        Some(sc) if !sc.still_exists() => Err(EngineError::Vss(VssError::Lost)),
        _ => Ok(()),
    }
}

/// Detalhe de um item que o Windows tirou da cópia de sombra.
const EXCLUDED_FROM_SHADOW: &str =
    "fora da cópia de sombra (o Windows exclui este arquivo das cópias); lido da pasta original";

/// Lista pastas para o backup. Com cópia de sombra, junta à listagem da
/// cópia os itens que só existem na pasta original: o Windows apaga da
/// cópia os arquivos de `FilesNotToSnapshot` (ex.: `.ost` do Outlook) e os
/// que os writers excluem. Sem isso eles sumiriam do backup sem registro.
/// Esses itens são lidos da pasta original (se estiverem em uso, ficam
/// como `inUse`, com o motivo).
struct Lister {
    read_root: PathBuf,
    /// Pasta original, quando a leitura é pela cópia.
    live_root: Option<PathBuf>,
}

impl Lister {
    fn list(&self, dir: &Path, from_live: bool) -> std::io::Result<Vec<Child>> {
        let _s = perf::span(perf::Stage::ListDir);
        let mut children = list_dir(dir)?;
        if from_live {
            for c in &mut children {
                c.from_live = true;
            }
            return Ok(children);
        }
        let Some(live_root) = &self.live_root else {
            return Ok(children);
        };
        let Ok(rel) = dir.strip_prefix(&self.read_root) else {
            return Ok(children);
        };
        let live_dir = if rel.as_os_str().is_empty() {
            live_root.clone()
        } else {
            live_root.join(rel)
        };
        match list_dir(&live_dir) {
            Ok(live) => Ok(merge_live(children, live)),
            // A pasta original sumiu ou mudou depois da cópia: a listagem
            // da cópia vale pelo instante dela.
            Err(e) => {
                tracing::info!(error = %e, "pasta original não listada para conferir a cópia de sombra");
                Ok(children)
            }
        }
    }
}

/// Itens da pasta original que não estão na cópia entram, marcados.
fn merge_live(mut shadow: Vec<Child>, live: Vec<Child>) -> Vec<Child> {
    let have: HashSet<Vec<u16>> = shadow.iter().map(|c| c.name.collision_key()).collect();
    for mut c in live {
        if !have.contains(&c.name.collision_key()) {
            tracing::info!("item fora da cópia de sombra; lido da pasta original");
            c.from_live = true;
            shadow.push(c);
        }
    }
    shadow.sort_by_key(|c| c.name.units());
    shadow
}

fn check_identity(folder: &Path, expected: FileIdentity) -> Result<(), EngineError> {
    match identity_of(folder) {
        Ok(id) if id == expected => Ok(()),
        Ok(_) => Err(EngineError::SourceReplaced),
        Err(e) => Err(source_err(folder, e.to_string())),
    }
}

/// A pasta escolhida: existe, é pasta, não é link e não fica dentro do
/// repositório.
fn check_root(repo: &Repository, folder: &Path) -> Result<(), EngineError> {
    let meta = std::fs::symlink_metadata(folder).map_err(|e| source_err(folder, e.to_string()))?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        let tag = reparse_tag(folder).map_err(|e| source_err(folder, e.to_string()))?;
        if tag.is_some_and(is_name_surrogate) {
            return Err(source_err(
                folder,
                "a pasta escolhida é um link ou junction; escolha a pasta real",
            ));
        }
    }
    if !meta.is_dir() {
        return Err(source_err(folder, "não é uma pasta"));
    }
    let real = std::fs::canonicalize(folder).map_err(|e| source_err(folder, e.to_string()))?;
    let repo_real = std::fs::canonicalize(&repo.paths().root)
        .map_err(|e| source_err(&repo.paths().root, e.to_string()))?;
    if real.starts_with(&repo_real) {
        return Err(source_err(
            folder,
            "a pasta escolhida fica dentro do repositório de backup",
        ));
    }
    Ok(())
}

struct Child {
    path: PathBuf,
    name: Name,
    meta: std::io::Result<Metadata>,
    /// Lido da pasta original apesar da cópia de sombra (fora dela).
    from_live: bool,
}

/// Lista uma pasta, ordenada por nome. Erro em qualquer item = erro da
/// listagem inteira (nunca uma lista parcial em silêncio).
fn list_dir(dir: &Path) -> std::io::Result<Vec<Child>> {
    // No serviço do agente: só o que o dono da pasta pode listar.
    if !panda_fs_windows::authz::owner_may_read(dir)? {
        return Err(std::io::Error::from_raw_os_error(5));
    }
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        out.push(Child {
            path: e.path(),
            name: Name::from_os(&e.file_name()),
            // Sem seguir links: dados da própria listagem.
            meta: e.metadata(),
            from_live: false,
        });
    }
    out.sort_by_key(|c| c.name.units());
    Ok(out)
}

/// Snapshot-base indexado por caminho (sem maiúsculas).
struct BaseIndex<'m> {
    manifest: &'m Manifest,
    by_key: HashMap<Vec<Vec<u16>>, usize>,
}

impl<'m> BaseIndex<'m> {
    fn new(manifest: &'m Manifest) -> Self {
        let by_key = manifest
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (format::path_key(&e.path), i))
            .collect();
        Self { manifest, by_key }
    }

    fn get(&self, key: &[Vec<u16>]) -> Option<&'m Entry> {
        self.by_key.get(key).map(|&i| &self.manifest.entries[i])
    }

    /// Permissões (SDDL) gravadas para uma entrada do snapshot-base.
    fn security_of(&self, e: &Entry) -> Option<String> {
        e.security
            .and_then(|i| self.manifest.security_descriptors.get(i as usize))
            .cloned()
    }

    /// Extensões (minúsculas) dos arquivos do snapshot-base.
    fn extensions(&self) -> HashSet<String> {
        self.manifest
            .entries
            .iter()
            .filter(|e| !e.is_dir())
            .filter_map(|e| e.path.last().map(|n| extension_of(&n.display())))
            .filter(|e| !e.is_empty())
            .collect()
    }

    /// Arquivos do snapshot-base que não entraram neste backup (só os que
    /// `counts` aceita: as exceções da detecção ficam de fora).
    fn files_gone(&self, seen: &HashSet<Vec<Vec<u16>>>, counts: impl Fn(&[Name]) -> bool) -> u64 {
        self.by_key
            .iter()
            .filter(|(k, i)| {
                let e = &self.manifest.entries[**i];
                !e.is_dir() && !seen.contains(*k) && counts(&e.path)
            })
            .count() as u64
    }

    /// Existia um arquivo com este nome sem a última extensão, na mesma
    /// pasta? (`foto.jpg.locked` → `foto.jpg`)
    fn stem_existed(&self, rel: &[Name]) -> bool {
        let Some((last, dir)) = rel.split_last() else {
            return false;
        };
        let name = last.display();
        let Some((stem, ext)) = name.rsplit_once('.') else {
            return false;
        };
        if stem.is_empty() || ext.is_empty() {
            return false;
        }
        let mut p = dir.to_vec();
        p.push(Name::Text(stem.to_owned()));
        self.get(&format::path_key(&p)).is_some_and(|e| !e.is_dir())
    }

    /// Entradas dentro de `prefix` (sem ele), na ordem do manifest
    /// (pastas antes do conteúdo).
    fn inside(&self, prefix: &[Vec<u16>]) -> Vec<&'m Entry> {
        let n = prefix.len();
        self.manifest
            .entries
            .iter()
            .filter(|e| {
                e.path.len() > n
                    && e.path[..n]
                        .iter()
                        .zip(prefix)
                        .all(|(a, b)| a.collision_key() == *b)
            })
            .collect()
    }

    /// Algo do snapshot-base sumiu, ou a lista de itens não copiados mudou?
    fn differs(&self, seen: &HashSet<Vec<Vec<u16>>>, skipped: &[SkippedItem]) -> bool {
        if self.by_key.keys().any(|k| !seen.contains(k)) {
            return true;
        }
        let key = |p: &[Name], r: SkipReason| (format::path_key(p), r);
        let before: HashSet<_> = self
            .manifest
            .skipped
            .iter()
            .map(|s| key(&s.path, s.reason))
            .collect();
        let now: HashSet<_> = skipped.iter().map(|s| (s.key.clone(), s.reason)).collect();
        before != now
    }
}

struct Frame {
    rel: Vec<Name>,
    children: Vec<Child>,
    /// A lista de itens desta pasta não mudou (journal): os itens vêm do
    /// snapshot-base, sem listar a pasta.
    from_base: bool,
}

/// Ciclo guiado pelo journal: o que relistar e reler.
struct Scoped<'m> {
    scope: &'m Scope,
    /// Ancestrais de tudo o que mudou: percorridos (sem listar, se a lista
    /// deles não mudou) para chegar ao que mudou.
    need: HashSet<Vec<Vec<u16>>>,
    /// Pasta (chave) → entradas do snapshot-base diretamente dentro dela,
    /// na ordem do manifest.
    children: HashMap<Vec<Vec<u16>>, Vec<usize>>,
}

impl<'m> Scoped<'m> {
    fn new(scope: &'m Scope, dirty: &HashSet<Vec<Vec<u16>>>, base: Option<&BaseIndex<'_>>) -> Self {
        let need = journal::ancestors(scope.dirs.iter().chain(&scope.items).chain(dirty));
        let mut children: HashMap<Vec<Vec<u16>>, Vec<usize>> = HashMap::new();
        if let Some(b) = base {
            for (k, &i) in &b.by_key {
                if let Some((_, parent)) = k.split_last() {
                    children.entry(parent.to_vec()).or_default().push(i);
                }
            }
        }
        for v in children.values_mut() {
            v.sort_unstable();
        }
        Self {
            scope,
            need,
            children,
        }
    }

    /// O item precisa ser olhado no disco (mudou, ou está no caminho de
    /// algo que mudou)?
    fn touched(&self, key: &[Vec<u16>], dirty: &HashSet<Vec<Vec<u16>>>) -> bool {
        self.scope.dirs.contains(key)
            || self.scope.items.contains(key)
            || self.need.contains(key)
            || dirty.contains(key)
    }
}

struct Walk<'w, 'r, 'm> {
    writer: &'w mut SnapshotWriter<'r>,
    repo_match: RepoMatch,
    lister: Lister,
    /// O item em tratamento veio da pasta original (fora da cópia).
    from_live: bool,
    base: Option<&'m BaseIndex<'m>>,
    dirty: &'m HashSet<Vec<Vec<u16>>>,
    scoped: Option<Scoped<'m>>,
    stop: Option<&'m AtomicBool>,
    /// Caminhos que entraram no manifest.
    seen_keys: HashSet<Vec<Vec<u16>>>,
    /// Arquivos com mais de um nome já vistos neste snapshot (ID → primeiro
    /// caminho), para gravar os outros nomes como hard links.
    links: HashMap<u128, Vec<Name>>,
    /// Sinais de atividade suspeita (Fase 11).
    observer: Option<ActivityObserver>,
    out: Walked,
}

/// Motivo para um erro de abertura/leitura do Windows.
fn reason_for(e: &std::io::Error) -> SkipReason {
    match e.raw_os_error() {
        // ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION
        Some(32 | 33) => SkipReason::InUse,
        Some(5) => SkipReason::AccessDenied,
        // ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND
        Some(2 | 3) => SkipReason::Vanished,
        _ => SkipReason::ReadError,
    }
}

/// O arquivo mudou entre o início e o fim da leitura?
pub(crate) fn changed_during_read(before: (u64, u64), after: (u64, u64), bytes_read: u64) -> bool {
    before != after || bytes_read != before.0
}

/// Datas da listagem; a de mudança vem do item aberto ([`read_info`]).
fn times_of(meta: &Metadata) -> Times {
    Times {
        created: meta.creation_time(),
        modified: meta.last_write_time(),
        changed: None,
    }
}

/// Metadados do NTFS lidos de um item aberto (manifest v4, R24).
#[derive(Debug, Default)]
pub(crate) struct NtfsMeta {
    pub change_time: Option<u64>,
    pub links: u32,
    pub file_id: Option<u128>,
    pub security: Option<String>,
    pub streams: Vec<StreamEntry>,
    /// O que não pôde ser lido: vira `metadataUnreadable` (o conteúdo foi
    /// copiado), nunca some calado.
    pub gaps: Vec<String>,
}

/// Data de mudança, número de nomes e ID do item aberto.
fn read_info(file: &std::fs::File, m: &mut NtfsMeta) {
    if let Ok(i) = ntfs::info(file) {
        m.change_time = Some(i.change_time).filter(|&c| c != 0);
        m.links = i.links;
    }
    m.file_id = identity_of_file(file).ok().map(|i| i.file_id);
}

/// Dono, grupo e DACL do item aberto.
fn read_security(file: &std::fs::File, m: &mut NtfsMeta) {
    match ntfs::security_sddl(file) {
        Ok(s) if format::sddl_ok(&s) => m.security = Some(s),
        Ok(_) => m.gaps.push("permissões em formato não suportado".into()),
        Err(e) => m.gaps.push(format!("permissões: {e}")),
    }
}

/// Lê e grava os fluxos alternativos do item aberto (`path` é o caminho
/// pelo qual ele foi aberto). Erro externo = falha do repositório.
fn read_streams(
    writer: &mut SnapshotWriter<'_>,
    file: &std::fs::File,
    path: &Path,
    m: &mut NtfsMeta,
) -> Result<(), EngineError> {
    let (list, other) = match ntfs::streams(file) {
        Ok(x) => x,
        Err(e) => {
            m.gaps.push(format!("fluxos alternativos: {e}"));
            return Ok(());
        }
    };
    for kind in other {
        m.gaps.push(format!("fluxo do tipo {kind} não guardado"));
    }
    if list.len() > format::MAX_STREAMS {
        m.gaps.push(format!(
            "{} fluxos alternativos (o limite é {}); nenhum guardado",
            list.len(),
            format::MAX_STREAMS
        ));
        return Ok(());
    }
    for st in list {
        let name = Name::from_utf16(&st.name);
        let shown = name.display();
        if let Err(r) = name.validate() {
            m.gaps.push(format!("fluxo {shown}: {r}"));
            continue;
        }
        let mut f = match std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(ntfs::stream_path(path, &st.name))
        {
            Ok(f) => f,
            Err(e) => {
                m.gaps.push(format!("fluxo {shown}: {e}"));
                continue;
            }
        };
        // No serviço: só o que o dono da pasta pode ler (o fluxo tem as
        // permissões do arquivo).
        match panda_fs_windows::authz::owner_may_read_file(&f) {
            Ok(true) => {}
            Ok(false) => {
                m.gaps.push(format!(
                    "fluxo {shown}: o dono da pasta não tem permissão de leitura"
                ));
                continue;
            }
            Err(e) => {
                m.gaps.push(format!("fluxo {shown}: {e}"));
                continue;
            }
        }
        let before = f.metadata().map(|x| x.len()).ok();
        let captured = match writer.capture_stream(name, &mut f)? {
            Ok(c) => c,
            Err(e) => {
                m.gaps.push(format!("fluxo {shown}: {e}"));
                continue;
            }
        };
        let after = f.metadata().map(|x| x.len()).ok();
        if before != Some(captured.size) || after != Some(captured.size) {
            m.gaps
                .push(format!("fluxo {shown}: mudou durante a leitura"));
            continue;
        }
        m.streams.push(captured);
    }
    Ok(())
}

/// Mesmos fluxos (nome, tamanho e conteúdo), em qualquer ordem.
fn same_streams(a: &[StreamEntry], b: &[StreamEntry]) -> bool {
    let key = |v: &[StreamEntry]| {
        let mut k: Vec<_> = v
            .iter()
            .map(|s| (s.name.collision_key(), s.size, s.content_hash.clone()))
            .collect();
        k.sort();
        k
    };
    a.len() == b.len() && key(a) == key(b)
}

/// Metadados de uma entrada do snapshot-base, para mantê-la como estava.
fn base_meta(base: Option<&BaseIndex<'_>>, e: &Entry) -> EntryMeta {
    EntryMeta {
        times: e.times,
        attributes: e.attributes,
        file_id: base_id(e),
        security: base.and_then(|b| b.security_of(e)),
        streams: e.streams.clone(),
        hard_link: None,
    }
}

/// Permissões e fluxos iguais aos do snapshot-base?
fn same_extras(
    base: Option<&BaseIndex<'_>>,
    b: &Entry,
    security: Option<&String>,
    streams: &[StreamEntry],
) -> bool {
    base.and_then(|x| x.security_of(b)).as_ref() == security && same_streams(&b.streams, streams)
}

impl Walk<'_, '_, '_> {
    /// Progresso real (Fase 12a): arquivos e bytes já no snapshot; o total
    /// não é conhecido (a pasta é lida enquanto é percorrida).
    fn progress(&self) {
        panda_repository::progress::report(
            panda_repository::progress::Stage::Backup,
            self.out.files,
            None,
            self.out.bytes,
            None,
        );
    }

    fn skip(&mut self, path: Vec<Name>, reason: SkipReason, detail: Option<String>) {
        let detail: Option<String> =
            detail.map(|d| d.chars().take(format::MAX_SKIP_DETAIL_CHARS).collect());
        self.out.skipped.push(SkippedItem {
            path: format::display_path(&path),
            key: format::path_key(&path),
            reason,
            reason_text: reason.describe(),
            detail: detail.clone(),
        });
        tracing::warn!(reason = ?reason, "item não copiado");
        self.writer.add_skipped(path, reason, detail);
    }

    fn stopping(&self) -> bool {
        self.stop.is_some_and(|s| s.load(Ordering::SeqCst))
    }

    /// Permissões ou fluxos que não puderam ser lidos (conteúdo copiado).
    fn gaps(&mut self, rel: &[Name], gaps: &[String]) {
        if !gaps.is_empty() {
            self.skip(
                rel.to_vec(),
                SkipReason::MetadataUnreadable,
                Some(gaps.join("; ")),
            );
        }
    }

    /// Outro nome de um arquivo já gravado neste snapshot com o mesmo
    /// conteúdo (hard link)? O primeiro nome visto fica como alvo.
    fn hard_link_for(
        &mut self,
        rel: &[Name],
        id: Option<u128>,
        links: u32,
        hash: &str,
        size: u64,
    ) -> Option<Vec<Name>> {
        let id = id.filter(|_| links > 1)?;
        if let Some(target) = self.links.get(&id) {
            let same = self.writer.entry(target).is_some_and(|e| {
                !e.is_dir() && e.size == size && e.content_hash.as_deref() == Some(hash)
            });
            return same.then(|| target.clone());
        }
        self.links.insert(id, rel.to_vec());
        None
    }

    fn run(&mut self, root_children: Vec<Child>, root_from_base: bool) -> Result<(), EngineError> {
        let mut stack = vec![Frame {
            rel: Vec::new(),
            children: root_children,
            from_base: root_from_base,
        }];
        while let Some(frame) = stack.pop() {
            let mut subdirs = Vec::new();
            let mut seen = HashSet::new();
            if frame.from_base {
                self.run_from_base(&frame.rel, &mut subdirs, &mut seen)?;
            }
            for child in frame.children {
                if self.stopping() {
                    return Err(EngineError::Cancelled);
                }
                let mut rel = frame.rel.clone();
                rel.push(child.name.clone());
                if let Some(sub) = self.child(child, rel, &mut seen)? {
                    subdirs.push(sub);
                }
            }
            // Ordem alfabética na pilha (o último empilhado sai primeiro).
            stack.extend(subdirs.into_iter().rev());
        }
        Ok(())
    }

    /// Itens de uma pasta cuja lista não mudou: do snapshot-base, sem tocar
    /// no disco, exceto os que mudaram (ou levam ao que mudou).
    fn run_from_base(
        &mut self,
        rel: &[Name],
        subdirs: &mut Vec<Frame>,
        seen: &mut HashSet<Vec<u16>>,
    ) -> Result<(), EngineError> {
        let (Some(base), Some(scoped)) = (self.base, &self.scoped) else {
            return Ok(());
        };
        let list = scoped
            .children
            .get(&format::path_key(rel))
            .cloned()
            .unwrap_or_default();
        for i in list {
            if self.stopping() {
                return Err(EngineError::Cancelled);
            }
            let e = &base.manifest.entries[i];
            let key = format::path_key(&e.path);
            let touched = self
                .scoped
                .as_ref()
                .is_some_and(|s| s.touched(&key, self.dirty));
            let sub = if touched {
                self.stat_from_disk(e, seen)?
            } else {
                self.reuse(e, seen)?
            };
            if let Some(sub) = sub {
                subdirs.push(sub);
            }
        }
        Ok(())
    }

    /// Um item do snapshot-base olhado no disco (como se a pasta tivesse
    /// sido listada).
    fn stat_from_disk(
        &mut self,
        e: &Entry,
        seen: &mut HashSet<Vec<u16>>,
    ) -> Result<Option<Frame>, EngineError> {
        let Some(name) = e.path.last().cloned() else {
            return Ok(None);
        };
        let path = journal::join(&self.lister.read_root, &e.path);
        let child = Child {
            meta: std::fs::symlink_metadata(&path),
            path,
            name,
            from_live: false,
        };
        self.child(child, e.path.clone(), seen)
    }

    /// Mantém um item do snapshot-base como estava (o journal não viu
    /// mudança nele nem na pasta dele).
    fn reuse(
        &mut self,
        e: &Entry,
        seen: &mut HashSet<Vec<u16>>,
    ) -> Result<Option<Frame>, EngineError> {
        let key = format::path_key(&e.path);
        if let Some(n) = e.path.last() {
            seen.insert(n.collision_key());
        }
        if e.is_dir() {
            self.writer
                .add_directory(e.path.clone(), base_meta(self.base, e))?;
            self.seen_keys.insert(key);
            self.out.directories += 1;
            return Ok(Some(Frame {
                rel: e.path.clone(),
                children: Vec::new(),
                from_base: true,
            }));
        }
        let mut meta = base_meta(self.base, e);
        // O hard link vale se o alvo entrou neste snapshot com o mesmo
        // conteúdo.
        if let Some(t) = &e.hard_link
            && self.writer.entry(t).is_some_and(|x| {
                !x.is_dir() && x.size == e.size && x.content_hash == e.content_hash
            })
        {
            meta.hard_link = Some(t.clone());
        }
        match self.writer.push_existing(e, meta) {
            Ok(a) => {
                if let Some(id) = base_id(e) {
                    self.links.entry(id).or_insert_with(|| e.path.clone());
                }
                self.out.files += 1;
                self.out.bytes += a.size;
                self.out.unchanged += 1;
                self.progress();
                self.seen_keys.insert(key);
                Ok(None)
            }
            // Objeto do snapshot-base ausente: lê da origem.
            Err(RepoError::ObjectMissing(_)) => {
                if let Some(n) = e.path.last() {
                    seen.remove(&n.collision_key());
                }
                self.stat_from_disk(e, seen)
            }
            Err(err) => Err(err.into()),
        }
    }

    /// O vigia ou o journal viu este item mudar: relido mesmo com tamanho
    /// e datas iguais.
    fn must_reread(&self, key: &[Vec<u16>]) -> bool {
        self.dirty.contains(key)
            || self
                .scoped
                .as_ref()
                .is_some_and(|s| s.scope.items.contains(key))
    }

    fn base_entry(&self, key: &[Vec<u16>]) -> Option<&Entry> {
        self.base.and_then(|b| b.get(key))
    }

    /// Mantém a pasta e o conteúdo dela como estavam no snapshot-base.
    fn keep_previous_tree(&mut self, rel: &[Name], key: &[Vec<u16>]) -> Result<bool, EngineError> {
        let Some(base) = self.base else {
            return Ok(false);
        };
        let Some(dir) = base.get(key).filter(|e| e.is_dir()) else {
            return Ok(false);
        };
        // Um arquivo cujo objeto sumiu não é mantido (a verificação do
        // snapshot-base já acusa o problema).
        let inside = base.inside(key);
        self.writer
            .add_directory(rel.to_vec(), base_meta(Some(base), dir))?;
        self.seen_keys.insert(key.to_vec());
        self.out.directories += 1;
        for e in inside {
            let k = format::path_key(&e.path);
            if e.is_dir() {
                self.writer
                    .add_directory(e.path.clone(), base_meta(Some(base), e))?;
                self.out.directories += 1;
            } else {
                match self.writer.push_existing(e, base_meta(Some(base), e)) {
                    Ok(a) => {
                        self.out.files += 1;
                        self.out.bytes += a.size;
                        self.progress();
                    }
                    // Objeto ausente: este arquivo não é mantido (o
                    // snapshot-base já está degradado; a verificação acusa).
                    Err(RepoError::ObjectMissing(id)) => {
                        tracing::error!(object = %id, "objeto do snapshot-base ausente");
                        continue;
                    }
                    Err(err) => return Err(err.into()),
                }
            }
            self.seen_keys.insert(k);
        }
        self.out.kept_previous += 1;
        Ok(true)
    }

    /// Trata um item; devolve a pasta a percorrer depois, se for o caso.
    fn child(
        &mut self,
        child: Child,
        rel: Vec<Name>,
        seen: &mut HashSet<Vec<u16>>,
    ) -> Result<Option<Frame>, EngineError> {
        self.from_live = child.from_live;
        if let Err(r) = child.name.validate() {
            self.skip(rel, SkipReason::InvalidName, Some(r));
            return Ok(None);
        }
        if rel.len() > format::MAX_PATH_DEPTH {
            self.skip(rel, SkipReason::TooDeep, None);
            return Ok(None);
        }
        if !seen.insert(child.name.collision_key()) {
            self.skip(rel, SkipReason::NameCollision, None);
            return Ok(None);
        }
        let key = format::path_key(&rel);
        let meta = match child.meta {
            Ok(m) => m,
            Err(e) => {
                let reason = reason_for(&e);
                return self.unreadable(rel, &key, reason, e.to_string());
            }
        };
        let attrs = meta.file_attributes();
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            match reparse_tag(&child.path) {
                Ok(Some(tag)) if is_name_surrogate(tag) => {
                    self.skip(rel, SkipReason::Link, Some(format!("tag 0x{tag:08X}")));
                    return Ok(None);
                }
                Ok(_) => {}
                Err(e) => {
                    let reason = reason_for(&e);
                    return self.unreadable(rel, &key, reason, e.to_string());
                }
            }
        }
        // Datas e tamanho lidos do próprio item: os dados da listagem da
        // pasta-mãe são atualizados pelo NTFS com atraso (pastas e
        // arquivos abertos), e o incremental compara exatamente esses valores.
        let meta = if meta.is_dir() || self.base.is_some() {
            match std::fs::symlink_metadata(&child.path) {
                Ok(m) if m.is_dir() == meta.is_dir() => m,
                Ok(_) => {
                    return self.unreadable(
                        rel,
                        &key,
                        SkipReason::Vanished,
                        "mudou de tipo".into(),
                    );
                }
                Err(e) => {
                    let reason = reason_for(&e);
                    return self.unreadable(rel, &key, reason, e.to_string());
                }
            }
        } else {
            meta
        };
        let attrs = meta.file_attributes();
        if meta.is_dir() {
            if attrs & (FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_OFFLINE) != 0 {
                self.skip(rel, SkipReason::CloudOnly, None);
                return Ok(None);
            }
            if self.repo_match.matches(&child.path) {
                self.skip(rel, SkipReason::Repository, None);
                return Ok(None);
            }
            let base_dir = self.base_entry(&key).filter(|b| b.is_dir()).cloned();
            // Ciclo pelo journal: pasta que já existia e cuja lista de
            // itens não mudou não é listada.
            let from_base = base_dir.is_some()
                && self
                    .scoped
                    .as_ref()
                    .is_some_and(|s| !s.scope.dirs.contains(&key));
            let children = if from_base {
                Vec::new()
            } else {
                match self.lister.list(&child.path, child.from_live) {
                    Ok(c) => {
                        self.out.listed_directories += 1;
                        c
                    }
                    Err(e) => {
                        let reason = reason_for(&e);
                        return self.unreadable(rel, &key, reason, e.to_string());
                    }
                }
            };
            let a = attrs & ATTRIBUTE_MASK;
            let mut nt = NtfsMeta::default();
            let mut reused = false;
            match ntfs::open_for_metadata(&child.path) {
                Ok(h) => {
                    read_info(&h, &mut nt);
                    read_security(&h, &mut nt);
                    // Data de mudança igual à do snapshot-base: os fluxos são
                    // os mesmos (gravar um fluxo muda essa data).
                    match &base_dir {
                        Some(b)
                            if nt.change_time.is_some()
                                && b.times.and_then(|t| t.changed) == nt.change_time =>
                        {
                            nt.streams = b.streams.clone();
                            reused = true;
                        }
                        _ => read_streams(self.writer, &h, &child.path, &mut nt)?,
                    }
                }
                Err(e) => {
                    nt.file_id = identity_of(&child.path).ok().map(|i| i.file_id);
                    nt.gaps.push(format!("permissões e fluxos: {e}"));
                }
            }
            let times = Times {
                changed: nt.change_time,
                ..times_of(&meta)
            };
            let same = base_dir.as_ref().is_some_and(|b| {
                b.times.is_some_and(|t| t.same_content_times(&times))
                    && b.attributes == Some(a)
                    && same_extras(self.base, b, nt.security.as_ref(), &nt.streams)
            });
            if !same {
                self.out.changed = true;
            }
            let gaps = std::mem::take(&mut nt.gaps);
            let mut meta = EntryMeta {
                times: Some(times),
                attributes: Some(a),
                file_id: nt.file_id,
                security: nt.security,
                streams: nt.streams,
                hard_link: None,
            };
            match self.writer.add_directory(rel.clone(), meta.clone()) {
                Ok(()) => {}
                // Objeto de um fluxo do snapshot-base sumiu: relê os fluxos.
                Err(RepoError::ObjectMissing(_)) if reused => {
                    let mut fresh = NtfsMeta::default();
                    if let Ok(h) = ntfs::open_for_metadata(&child.path) {
                        read_streams(self.writer, &h, &child.path, &mut fresh)?;
                    }
                    meta.streams = fresh.streams;
                    self.out.changed = true;
                    self.writer.add_directory(rel.clone(), meta)?;
                    self.gaps(&rel, &fresh.gaps);
                }
                Err(e) => return Err(e.into()),
            }
            self.gaps(&rel, &gaps);
            self.seen_keys.insert(key);
            self.out.directories += 1;
            return Ok(Some(Frame {
                rel,
                children,
                from_base,
            }));
        }
        if !meta.is_file() {
            self.skip(rel, SkipReason::Unsupported, None);
            return Ok(None);
        }
        if attrs
            & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_OFFLINE)
            != 0
        {
            self.skip(rel, SkipReason::CloudOnly, None);
            return Ok(None);
        }
        let listed = times_of(&meta);
        let a = attrs & ATTRIBUTE_MASK;
        // Incremental: mesmo tamanho e datas, e o vigia não viu mudança. O
        // conteúdo é reaproveitado; com a data de mudança também igual,
        // permissões e fluxos também (senão são relidos, sem reler o
        // conteúdo).
        if let Some(b) = self.base_entry(&key).cloned()
            && !b.is_dir()
            && b.size == meta.len()
            && b.times.is_some_and(|t| t.same_content_times(&listed))
            && !self.must_reread(&key)
            && let Ok(h) = ntfs::open_for_metadata(&child.path)
        {
            let mut nt = NtfsMeta::default();
            read_info(&h, &mut nt);
            if nt.change_time.is_some() && b.times.and_then(|t| t.changed) == nt.change_time {
                nt.security = self.base.and_then(|x| x.security_of(&b));
                nt.streams = b.streams.clone();
            } else {
                read_security(&h, &mut nt);
                read_streams(self.writer, &h, &child.path, &mut nt)?;
            }
            drop(h);
            let hash = b.content_hash.clone().unwrap_or_default();
            let hard_link = self.hard_link_for(&rel, nt.file_id, nt.links, &hash, b.size);
            let same = b.attributes == Some(a)
                && same_extras(self.base, &b, nt.security.as_ref(), &nt.streams);
            let gaps = std::mem::take(&mut nt.gaps);
            let entry_meta = EntryMeta {
                times: Some(Times {
                    changed: nt.change_time,
                    ..listed
                }),
                attributes: Some(a),
                file_id: nt.file_id,
                security: nt.security,
                streams: nt.streams,
                hard_link,
            };
            match self.writer.push_existing(&b, entry_meta) {
                Ok(added) => {
                    if !same {
                        self.out.changed = true;
                    }
                    self.out.files += 1;
                    self.out.bytes += added.size;
                    self.progress();
                    self.out.unchanged += 1;
                    self.seen_keys.insert(key);
                    self.gaps(&rel, &gaps);
                    return Ok(None);
                }
                // Objeto do snapshot-base ausente: relê a origem.
                Err(RepoError::ObjectMissing(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        match capture_read(self.writer, &child.path, rel.clone(), attrs)? {
            Ok(mut c) => {
                let (added_hash, added_size) = (c.captured.content_hash.clone(), c.captured.size);
                // Conteúdo igual ao do snapshot-base (só as datas mudaram):
                // nada a medir.
                let same_content = self.base_entry(&key).is_some_and(|b| {
                    !b.is_dir() && b.content_hash.as_deref() == Some(added_hash.as_str())
                });
                if let Some(o) = &mut self.observer
                    && !same_content
                {
                    let base = self.base;
                    o.observe(&ObservedFile {
                        path: &rel,
                        is_new: base.and_then(|b| b.get(&key)).is_none(),
                        stem_existed: base.is_some_and(|b| b.stem_existed(&rel)),
                        size: added_size,
                        content_hash: &added_hash,
                        sample: &c.sample,
                    });
                }
                let same = self.base_entry(&key).is_some_and(|b| {
                    !b.is_dir()
                        && b.content_hash.as_deref() == Some(added_hash.as_str())
                        && b.times.is_some_and(|t| t.same_content_times(&c.times))
                        && b.attributes == Some(c.attrs)
                        && same_extras(self.base, b, c.ntfs.security.as_ref(), &c.ntfs.streams)
                });
                if !same {
                    self.out.changed = true;
                }
                let hard_link =
                    self.hard_link_for(&rel, c.ntfs.file_id, c.ntfs.links, &added_hash, added_size);
                let gaps = std::mem::take(&mut c.ntfs.gaps);
                let entry_meta = c.meta(hard_link);
                let added = self.writer.push_file(c.captured, entry_meta)?;
                self.gaps(&rel, &gaps);
                self.out.files += 1;
                self.out.bytes += added.size;
                self.progress();
                self.seen_keys.insert(key);
            }
            Err((reason, detail)) => {
                return self.unreadable(rel, &key, reason, detail.unwrap_or_default());
            }
        }
        Ok(None)
    }

    /// Item que não pôde ser lido agora. Se o motivo é passageiro e havia
    /// versão anterior, ela é mantida (com o motivo registrado).
    fn unreadable(
        &mut self,
        rel: Vec<Name>,
        key: &[Vec<u16>],
        reason: SkipReason,
        detail: String,
    ) -> Result<Option<Frame>, EngineError> {
        let detail = if self.from_live {
            if detail.is_empty() {
                EXCLUDED_FROM_SHADOW.to_owned()
            } else {
                format!("{EXCLUDED_FROM_SHADOW}: {detail}")
            }
        } else {
            detail
        };
        if is_transient(reason)
            && let Some(b) = self.base_entry(key).cloned()
        {
            let kept = if b.is_dir() {
                self.keep_previous_tree(&rel, key)?
            } else {
                match self.writer.push_existing(&b, base_meta(self.base, &b)) {
                    Ok(a) => {
                        self.out.files += 1;
                        self.out.bytes += a.size;
                        self.progress();
                        self.out.kept_previous += 1;
                        self.seen_keys.insert(key.to_vec());
                        true
                    }
                    Err(RepoError::ObjectMissing(_)) => false,
                    Err(e) => return Err(e.into()),
                }
            };
            if kept {
                let d = if detail.is_empty() {
                    KEPT_PREVIOUS.to_owned()
                } else {
                    format!("{KEPT_PREVIOUS}; {detail}")
                };
                self.skip(rel, reason, Some(d));
                return Ok(None);
            }
        }
        self.skip(rel, reason, (!detail.is_empty()).then_some(detail));
        Ok(None)
    }
}

/// ID gravado no snapshot-base (manifest v3), para manter numa pasta que
/// não pôde ser relida.
fn base_id(e: &Entry) -> Option<u128> {
    e.file_id
        .as_deref()
        .and_then(|s| u128::from_str_radix(s, 16).ok())
}

/// Arquivo lido para o snapshot, ainda fora do manifest.
pub(crate) struct CaptureOk {
    pub captured: CapturedFile,
    pub times: Times,
    pub attrs: u32,
    pub sample: ContentSample,
    pub ntfs: NtfsMeta,
}

impl CaptureOk {
    /// Metadados da entrada (o chamador decide o hard link).
    fn meta(&self, hard_link: Option<Vec<Name>>) -> EntryMeta {
        EntryMeta {
            times: Some(self.times),
            attributes: Some(self.attrs),
            file_id: self.ntfs.file_id,
            security: self.ntfs.security.clone(),
            streams: self.ntfs.streams.clone(),
            hard_link,
        }
    }
}

/// Resultado da leitura de um arquivo, ou motivo para não copiar (o
/// conteúdo eventualmente lido é descartado).
pub(crate) type Captured = Result<CaptureOk, (SkipReason, Option<String>)>;

/// Lê um arquivo e o põe no snapshot (backup de arquivos avulsos).
/// Permissões ou fluxos ilegíveis ficam registrados como
/// `metadataUnreadable`.
pub(crate) fn capture(
    writer: &mut SnapshotWriter<'_>,
    path: &Path,
    rel: Vec<Name>,
    listed_attrs: u32,
) -> Result<Result<AddedEntry, (SkipReason, Option<String>)>, EngineError> {
    match capture_read(writer, path, rel.clone(), listed_attrs)? {
        Err(x) => Ok(Err(x)),
        Ok(mut c) => {
            let gaps = std::mem::take(&mut c.ntfs.gaps);
            let meta = c.meta(None);
            let added = writer.push_file(c.captured, meta)?;
            if !gaps.is_empty() {
                writer.add_skipped(rel, SkipReason::MetadataUnreadable, Some(gaps.join("; ")));
            }
            Ok(Ok(added))
        }
    }
}

/// Lê um arquivo (conteúdo, permissões e fluxos) sem pô-lo no manifest.
/// Erro externo = falha do repositório.
pub(crate) fn capture_read(
    writer: &mut SnapshotWriter<'_>,
    path: &Path,
    rel: Vec<Name>,
    listed_attrs: u32,
) -> Result<Captured, EngineError> {
    let listed_reparse = listed_attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let opening = perf::span(perf::Stage::SourceOpen);
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
    if listed_reparse {
        opts.custom_flags(FILE_FLAG_BACKUP_SEMANTICS);
    } else {
        // Arquivo comum: se virou link depois da listagem, abre o próprio
        // link (e o recusa abaixo) em vez de segui-lo.
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    }
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(e) => return Ok(Err((reason_for(&e), Some(e.to_string())))),
    };
    // No serviço do agente: só o que o dono da pasta pode ler (o direito
    // de backup do serviço ignoraria as permissões). Conferido no arquivo
    // aberto, o mesmo que será lido.
    match panda_fs_windows::authz::owner_may_read_file(&file) {
        Ok(true) => {}
        Ok(false) => {
            return Ok(Err((
                SkipReason::AccessDenied,
                Some("o dono da pasta não tem permissão de leitura".into()),
            )));
        }
        Err(e) => return Ok(Err((reason_for(&e), Some(e.to_string())))),
    }
    let before = match file.metadata() {
        Ok(m) => m,
        Err(e) => return Ok(Err((reason_for(&e), Some(e.to_string())))),
    };
    if !before.is_file() {
        return Ok(Err((SkipReason::Vanished, Some("mudou de tipo".into()))));
    }
    if !listed_reparse && before.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Ok(Err((
            SkipReason::Link,
            Some("virou link durante o backup".into()),
        )));
    }
    // Data de mudança antes da leitura: o que mudar durante a leitura fica
    // com data mais nova e é relido no próximo backup.
    let mut nt = NtfsMeta::default();
    read_info(&file, &mut nt);
    drop(opening);
    // As amostras da detecção (Fase 11) saem desta mesma leitura.
    let mut sampler = Sampler::new(&mut file, before.len());
    let captured = match writer.capture_file(rel, &mut sampler)? {
        Ok(c) => c,
        Err(e) => return Ok(Err((reason_for(&e), Some(e.to_string())))),
    };
    let sample = sampler.finish();
    let after = match file.metadata() {
        Ok(m) => m,
        Err(e) => return Ok(Err((reason_for(&e), Some(e.to_string())))),
    };
    if changed_during_read(
        (before.len(), before.last_write_time()),
        (after.len(), after.last_write_time()),
        captured.size,
    ) {
        return Ok(Err((
            SkipReason::ChangedDuringRead,
            Some(format!(
                "{} bytes no início, {} lidos, {} no fim",
                before.len(),
                captured.size,
                after.len()
            )),
        )));
    }
    let attrs = before.file_attributes() & ATTRIBUTE_MASK;
    let times = Times {
        changed: nt.change_time,
        ..times_of(&before)
    };
    let meta = perf::span(perf::Stage::SourceMeta);
    read_security(&file, &mut nt);
    read_streams(writer, &file, path, &mut nt)?;
    drop(meta);
    Ok(Ok(CaptureOk {
        captured,
        times,
        attrs,
        sample,
        ntfs: nt,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn child(name: &str, dir: &str) -> Child {
        Child {
            path: Path::new(dir).join(name),
            name: Name::from_os(std::ffi::OsStr::new(name)),
            meta: Err(std::io::Error::other("teste")),
            from_live: false,
        }
    }

    #[test]
    fn items_missing_from_the_shadow_are_taken_from_the_original_folder() {
        let shadow = vec![child("a.txt", "S"), child("Pasta", "S")];
        let live = vec![
            child("A.TXT", "L"), // mesmo item (sem maiúsculas): fica o da cópia
            child("c.ost", "L"), // fora da cópia: entra, marcado
            child("pasta", "L"),
            child("b.txt", "L"),
        ];
        let merged = merge_live(shadow, live);
        let got: Vec<(String, bool)> = merged
            .iter()
            .map(|c| (c.path.display().to_string(), c.from_live))
            .collect();
        assert_eq!(
            got,
            vec![
                (r"S\Pasta".to_owned(), false),
                (r"S\a.txt".to_owned(), false),
                (r"L\b.txt".to_owned(), true),
                (r"L\c.ost".to_owned(), true),
            ]
        );
    }

    /// O teste de ponta a ponta exigiria apagar a cópia no meio da leitura
    /// (sem gancho no motor); aqui a conferência feita antes de gravar.
    #[test]
    fn a_shadow_copy_deleted_by_windows_invalidates_the_reading() {
        use panda_fs_windows::vss::test_support::{admin_or_skip, delete_now, serial};
        if !admin_or_skip("a_shadow_copy_deleted_by_windows_invalidates_the_reading") {
            return;
        }
        let _serial = serial();
        let dir = tempfile::tempdir().unwrap();
        let sc = ShadowCopy::create(dir.path()).unwrap();
        assert!(shadow_still_valid(None).is_ok());
        assert!(shadow_still_valid(Some(&sc)).is_ok());
        delete_now(&sc);
        let err = shadow_still_valid(Some(&sc)).unwrap_err();
        assert_eq!(err.code(), "vss.lost", "{err}");
        assert!(err.to_string().contains("nada foi gravado"), "{err}");
    }

    #[test]
    fn shadow_copy_helps_only_items_in_use_that_are_in_the_copy() {
        let item = |reason, detail: Option<&str>| SkippedItem {
            path: "x".into(),
            key: Vec::new(),
            reason,
            reason_text: "",
            detail: detail.map(str::to_owned),
        };
        assert!(item(SkipReason::InUse, None).vss_would_help());
        assert!(item(SkipReason::ChangedDuringRead, Some("x")).vss_would_help());
        assert!(!item(SkipReason::AccessDenied, None).vss_would_help());
        assert!(!item(SkipReason::ReadError, None).vss_would_help());
        let excluded = format!("{EXCLUDED_FROM_SHADOW}: em uso");
        assert!(!item(SkipReason::InUse, Some(&excluded)).vss_would_help());
    }

    #[test]
    fn change_detection_compares_size_time_and_bytes_read() {
        assert!(!changed_during_read((10, 5), (10, 5), 10));
        assert!(changed_during_read((10, 5), (11, 5), 10));
        assert!(changed_during_read((10, 5), (10, 6), 10));
        assert!(changed_during_read((10, 5), (10, 5), 9));
    }

    #[test]
    fn windows_errors_map_to_reasons() {
        let r = |c| reason_for(&std::io::Error::from_raw_os_error(c));
        assert_eq!(r(32), SkipReason::InUse);
        assert_eq!(r(33), SkipReason::InUse);
        assert_eq!(r(5), SkipReason::AccessDenied);
        assert_eq!(r(2), SkipReason::Vanished);
        assert_eq!(r(1), SkipReason::ReadError);
        assert!(is_transient(SkipReason::InUse));
        assert!(!is_transient(SkipReason::Link));
        assert!(!is_transient(SkipReason::Vanished));
    }
}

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
//! | bloqueado por outro programa | `inUse` (VSS: Fase 8) |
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

use crate::{EngineError, finish_snapshot, source_err};
use panda_catalog::Catalog;
use panda_fs_windows::identity::{FileIdentity, identity_of, identity_of_file};
use panda_fs_windows::reparse::{FILE_ATTRIBUTE_REPARSE_POINT, is_name_surrogate, reparse_tag};
use panda_repository::format::{self, ATTRIBUTE_MASK, Entry, Manifest};
use panda_repository::{
    AddedEntry, CommitOutcome, Name, RepoError, Repository, SkipReason, SnapshotWriter, Times,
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
    pub commit: CommitOutcome,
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
}

impl<'a> FolderBackup<'a> {
    /// Backup completo, sempre gravado (Fase 3).
    pub fn full(folder: &'a Path, empty: &'a HashSet<Vec<Vec<u16>>>) -> Self {
        Self {
            folder,
            base: None,
            dirty: empty,
            expected_root: None,
            only_if_changed: false,
            stop: None,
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
    bytes: u64,
    unchanged: u64,
    kept_previous: u64,
    skipped: Vec<SkippedItem>,
    changed: bool,
}

/// Backup de pasta, completo ou incremental (ver [`FolderBackup`]).
pub fn backup_folder(
    catalog: &Catalog,
    repo: &mut Repository,
    req: &FolderBackup<'_>,
    app_version: &str,
) -> Result<FolderBackupResult, EngineError> {
    let folder = req.folder;
    let root_children = check_root(repo, folder)?;
    if let Some(expected) = req.expected_root {
        check_identity(folder, expected)?;
    }
    let repo_real = std::fs::canonicalize(&repo.paths().root).ok();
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
    let base = req.base.map(BaseIndex::new);
    // Manifest v3: identidade da pasta (liga os snapshots dela na linha do
    // tempo mesmo se o caminho mudar). Sem ela, o snapshot vale igual.
    let source_identity = match req.expected_root {
        Some(id) => Some(id.to_text()),
        None => identity_of(folder).ok().map(FileIdentity::to_text),
    };

    enum Written {
        Committed(Box<CommitOutcome>, Walked),
        Unchanged(Walked),
    }
    let written = (|| {
        let mut writer = repo.begin_snapshot(&snapshot_id, app_version)?;
        let mut walk = Walk {
            writer: &mut writer,
            repo_real,
            base: base.as_ref(),
            dirty: req.dirty,
            stop: req.stop,
            seen_keys: HashSet::new(),
            out: Walked {
                files: 0,
                directories: 0,
                bytes: 0,
                unchanged: 0,
                kept_previous: 0,
                skipped: Vec::new(),
                changed: base.is_none(),
            },
        };
        let walked = walk
            .writer
            .set_source_label(label)
            .and_then(|()| walk.writer.set_source_identity(source_identity))
            .map_err(EngineError::from)
            .and_then(|()| walk.run(root_children))
            .and_then(|()| match req.expected_root {
                // A pasta lida até o fim é a mesma do começo?
                Some(expected) => check_identity(folder, expected),
                None => Ok(()),
            });
        let seen = std::mem::take(&mut walk.seen_keys);
        let mut out = walk.out;
        if walked.is_ok()
            && let Some(b) = &base
        {
            out.changed |= b.differs(&seen, &out.skipped);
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
            });
        }
        Ok(Written::Committed(c, out)) => Ok((*c, out)),
        Err(e) => Err(e),
    };
    let (commit, out) = finish_snapshot(catalog, repo, &snapshot_id, written, |w| {
        (&w.0, Some(w.1.skipped.len() as u64))
    })?;
    crate::history::index_after_commit(catalog, repo);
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
            commit,
        },
    )))
}

fn check_identity(folder: &Path, expected: FileIdentity) -> Result<(), EngineError> {
    match identity_of(folder) {
        Ok(id) if id == expected => Ok(()),
        Ok(_) => Err(EngineError::SourceReplaced),
        Err(e) => Err(source_err(folder, e.to_string())),
    }
}

/// A pasta escolhida: existe, é pasta, não é link e não fica dentro do
/// repositório. Devolve o conteúdo dela já listado.
fn check_root(repo: &Repository, folder: &Path) -> Result<Vec<Child>, EngineError> {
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
    list_dir(folder).map_err(|e| source_err(folder, e.to_string()))
}

struct Child {
    path: PathBuf,
    name: Name,
    meta: std::io::Result<Metadata>,
}

/// Lista uma pasta, ordenada por nome. Erro em qualquer item = erro da
/// listagem inteira (nunca uma lista parcial em silêncio).
fn list_dir(dir: &Path) -> std::io::Result<Vec<Child>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        out.push(Child {
            path: e.path(),
            name: Name::from_os(&e.file_name()),
            // Sem seguir links: dados da própria listagem.
            meta: e.metadata(),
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
}

struct Walk<'w, 'r, 'm> {
    writer: &'w mut SnapshotWriter<'r>,
    repo_real: Option<PathBuf>,
    base: Option<&'m BaseIndex<'m>>,
    dirty: &'m HashSet<Vec<Vec<u16>>>,
    stop: Option<&'m AtomicBool>,
    /// Caminhos que entraram no manifest.
    seen_keys: HashSet<Vec<Vec<u16>>>,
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

fn times_of(meta: &Metadata) -> Times {
    Times {
        created: meta.creation_time(),
        modified: meta.last_write_time(),
    }
}

impl Walk<'_, '_, '_> {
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

    fn run(&mut self, root_children: Vec<Child>) -> Result<(), EngineError> {
        let mut stack = vec![Frame {
            rel: Vec::new(),
            children: root_children,
        }];
        while let Some(frame) = stack.pop() {
            let mut subdirs = Vec::new();
            let mut seen = HashSet::new();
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
            .add_directory(rel.to_vec(), dir.times, dir.attributes, base_id(dir))?;
        self.seen_keys.insert(key.to_vec());
        self.out.directories += 1;
        for e in inside {
            let k = format::path_key(&e.path);
            if e.is_dir() {
                self.writer
                    .add_directory(e.path.clone(), e.times, e.attributes, base_id(e))?;
                self.out.directories += 1;
            } else {
                match self.writer.push_existing(e, e.times, e.attributes, None) {
                    Ok(a) => {
                        self.out.files += 1;
                        self.out.bytes += a.size;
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
            if self.repo_real.is_some() && std::fs::canonicalize(&child.path).ok() == self.repo_real
            {
                self.skip(rel, SkipReason::Repository, None);
                return Ok(None);
            }
            let children = match list_dir(&child.path) {
                Ok(c) => c,
                Err(e) => {
                    let reason = reason_for(&e);
                    return self.unreadable(rel, &key, reason, e.to_string());
                }
            };
            let times = times_of(&meta);
            let a = attrs & ATTRIBUTE_MASK;
            let same = self
                .base_entry(&key)
                .is_some_and(|b| b.is_dir() && b.times == Some(times) && b.attributes == Some(a));
            if !same {
                self.out.changed = true;
            }
            let id = identity_of(&child.path).ok().map(|i| i.file_id);
            self.writer
                .add_directory(rel.clone(), Some(times), Some(a), id)?;
            self.seen_keys.insert(key);
            self.out.directories += 1;
            return Ok(Some(Frame { rel, children }));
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
        let times = times_of(&meta);
        let a = attrs & ATTRIBUTE_MASK;
        // Incremental: mesmo tamanho e datas, e o vigia não viu mudança.
        if let Some(b) = self.base_entry(&key).cloned()
            && !b.is_dir()
            && b.size == meta.len()
            && b.times == Some(times)
            && !self.dirty.contains(&key)
        {
            // Só o ID (abertura sem ler conteúdo); sem ele, fica o anterior.
            let id = identity_of(&child.path).ok().map(|i| i.file_id);
            match self.writer.push_existing(&b, Some(times), Some(a), id) {
                Ok(added) => {
                    if b.attributes != Some(a) {
                        self.out.changed = true;
                    }
                    self.out.files += 1;
                    self.out.bytes += added.size;
                    self.out.unchanged += 1;
                    self.seen_keys.insert(key);
                    return Ok(None);
                }
                // Objeto do snapshot-base ausente: relê a origem.
                Err(RepoError::ObjectMissing(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        match capture(self.writer, &child.path, rel.clone(), attrs)? {
            Ok((added, times, a)) => {
                let same = self.base_entry(&key).is_some_and(|b| {
                    !b.is_dir()
                        && b.content_hash.as_deref() == Some(added.content_hash.as_str())
                        && b.times == Some(times)
                        && b.attributes == Some(a)
                });
                if !same {
                    self.out.changed = true;
                }
                self.out.files += 1;
                self.out.bytes += added.size;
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
        if is_transient(reason)
            && let Some(b) = self.base_entry(key).cloned()
        {
            let kept = if b.is_dir() {
                self.keep_previous_tree(&rel, key)?
            } else {
                match self.writer.push_existing(&b, b.times, b.attributes, None) {
                    Ok(a) => {
                        self.out.files += 1;
                        self.out.bytes += a.size;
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

/// Resultado da captura de um arquivo: entrada adicionada (com as datas e
/// atributos gravados), ou motivo para não copiar (o conteúdo eventualmente
/// lido é descartado).
pub(crate) type Captured = Result<(AddedEntry, Times, u32), (SkipReason, Option<String>)>;

/// Lê um arquivo para o snapshot. Erro externo = falha do repositório.
pub(crate) fn capture(
    writer: &mut SnapshotWriter<'_>,
    path: &Path,
    rel: Vec<Name>,
    listed_attrs: u32,
) -> Result<Captured, EngineError> {
    let listed_reparse = listed_attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE);
    if !listed_reparse {
        // Arquivo comum: se virou link depois da listagem, abre o próprio
        // link (e o recusa abaixo) em vez de segui-lo.
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let mut file = match opts.open(path) {
        Ok(f) => f,
        Err(e) => return Ok(Err((reason_for(&e), Some(e.to_string())))),
    };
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
    let captured = match writer.capture_file(rel, &mut file)? {
        Ok(c) => c,
        Err(e) => return Ok(Err((reason_for(&e), Some(e.to_string())))),
    };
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
    let times = times_of(&before);
    let id = identity_of_file(&file).ok().map(|i| i.file_id);
    let added = writer.push_file(captured, Some(times), Some(attrs), id)?;
    Ok(Ok((added, times, attrs)))
}

#[cfg(test)]
mod tests {
    use super::*;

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

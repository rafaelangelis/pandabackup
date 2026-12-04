//! Backup de uma pasta (Fase 3): enumera, captura e registra o snapshot.
//!
//! Política de itens especiais (WINDOWS_MONITORING.md §7, REPOSITORY_FORMAT.md
//! §10). Nada é ignorado em silêncio: o que não é copiado entra no manifest
//! com o motivo.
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

use crate::{EngineError, finish_snapshot, source_err};
use panda_catalog::Catalog;
use panda_fs_windows::reparse::{FILE_ATTRIBUTE_REPARSE_POINT, is_name_surrogate, reparse_tag};
use panda_repository::format::{self, ATTRIBUTE_MASK};
use panda_repository::{
    AddedEntry, CommitOutcome, Name, Repository, SkipReason, SnapshotWriter, Times,
};
use serde::Serialize;
use std::collections::HashSet;
use std::fs::Metadata;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
const FILE_SHARE_READ: u32 = 0x1;
const FILE_SHARE_DELETE: u32 = 0x4;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

/// Item não copiado, para exibição.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SkippedItem {
    pub path: String,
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
    pub commit: CommitOutcome,
}

/// Cria um snapshot com todo o conteúdo de `folder` (arquivos e pastas,
/// inclusive vazias), com datas e atributos básicos.
pub fn create_snapshot_from_folder(
    catalog: &Catalog,
    repo: &mut Repository,
    folder: &Path,
    app_version: &str,
) -> Result<FolderSnapshotOutcome, EngineError> {
    let root_children = check_root(repo, folder)?;
    let repo_real = std::fs::canonicalize(&repo.paths().root).ok();
    let snapshot_id = uuid::Uuid::new_v4().to_string();
    catalog.insert_pending_snapshot(
        &snapshot_id,
        repo.id(),
        &panda_repository::now_utc(),
        folder.to_str(),
    )?;
    let label = folder
        .file_name()
        .map(Name::from_os)
        .filter(|n| n.validate().is_ok());

    let written = (|| {
        let mut writer = repo.begin_snapshot(&snapshot_id, app_version)?;
        let mut walk = Walk {
            writer: &mut writer,
            repo_real,
            files: 0,
            directories: 0,
            bytes: 0,
            skipped: Vec::new(),
        };
        let walked = walk
            .writer
            .set_source_label(label)
            .map_err(EngineError::from)
            .and_then(|()| walk.run(root_children));
        let (files, directories, bytes, skipped) =
            (walk.files, walk.directories, walk.bytes, walk.skipped);
        match walked {
            Ok(()) => Ok((writer.commit()?, files, directories, bytes, skipped)),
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

    let (commit, files, directories, logical_bytes, skipped) =
        finish_snapshot(catalog, repo, &snapshot_id, written, |w| {
            (&w.0, Some(w.4.len() as u64))
        })?;
    tracing::info!(
        snapshot = %snapshot_id,
        files,
        directories,
        skipped = skipped.len(),
        "backup da pasta concluído"
    );
    Ok(FolderSnapshotOutcome {
        snapshot_id,
        source: folder.display().to_string(),
        files,
        directories,
        logical_bytes,
        skipped,
        commit,
    })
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

struct Frame {
    rel: Vec<Name>,
    children: Vec<Child>,
}

struct Walk<'w, 'r> {
    writer: &'w mut SnapshotWriter<'r>,
    repo_real: Option<PathBuf>,
    files: u64,
    directories: u64,
    bytes: u64,
    skipped: Vec<SkippedItem>,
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

impl Walk<'_, '_> {
    fn skip(&mut self, path: Vec<Name>, reason: SkipReason, detail: Option<String>) {
        let detail = detail.map(|d| d.chars().take(format::MAX_SKIP_DETAIL_CHARS).collect());
        self.skipped.push(SkippedItem {
            path: format::display_path(&path),
            reason,
            reason_text: reason.describe(),
            detail: detail.clone(),
        });
        tracing::warn!(reason = ?reason, "item não copiado");
        self.writer.add_skipped(path, reason, detail);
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
        let meta = match child.meta {
            Ok(m) => m,
            Err(e) => {
                self.skip(rel, reason_for(&e), Some(e.to_string()));
                return Ok(None);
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
                    self.skip(rel, reason_for(&e), Some(e.to_string()));
                    return Ok(None);
                }
            }
        }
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
                    self.skip(rel, reason_for(&e), Some(e.to_string()));
                    return Ok(None);
                }
            };
            self.writer.add_directory(
                rel.clone(),
                Some(times_of(&meta)),
                Some(attrs & ATTRIBUTE_MASK),
            )?;
            self.directories += 1;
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
        match capture(self.writer, &child.path, rel.clone(), attrs)? {
            Ok(added) => {
                self.files += 1;
                self.bytes += added.size;
            }
            Err((reason, detail)) => self.skip(rel, reason, detail),
        }
        Ok(None)
    }
}

/// Resultado da captura de um arquivo: entrada adicionada, ou motivo para
/// não copiar (o conteúdo eventualmente lido é descartado).
pub(crate) type Captured = Result<AddedEntry, (SkipReason, Option<String>)>;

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
    Ok(Ok(writer.push_file(
        captured,
        Some(times_of(&before)),
        Some(attrs),
    )?))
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
    }
}

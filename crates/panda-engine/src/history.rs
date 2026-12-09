//! Versões por arquivo e linha do tempo (Fase 5).
//!
//! O índice no catálogo é calculado dos manifests: cada snapshot é
//! comparado com o anterior **da mesma pasta de origem** (a "linha") e só
//! as mudanças são guardadas. Pode ser apagado e refeito a qualquer
//! momento; nada aqui altera o repositório.
//!
//! Regras (ADR-015):
//! - O caminho é o fio da linha do tempo. O ID do arquivo (manifest v3) só
//!   serve para reconhecer renomear/mover: um caminho novo cujo ID estava
//!   em outro caminho no snapshot anterior (e saiu de lá).
//! - "Excluído" = existia no snapshot anterior e não existe neste. Um item
//!   que passou a não ser copiado (link, só na nuvem, em uso sem versão
//!   anterior) é "não copiado", nunca "excluído".
//! - Mudança só de datas/atributos de **pastas** não é registrada (muda a
//!   cada arquivo criado dentro delas).

use crate::EngineError;
use panda_catalog::{
    Catalog, ChangeKind, ChangeRow, FileChange, Gap, HistoryLine, HistoryRecord, HistorySnapshot,
    SnapshotStatus,
};
use panda_fs_windows::identity::identity_of;
use panda_repository::format::{self, Entry, Manifest};
use panda_repository::{Name, Repository};
use panda_restore::{RestoreFailure, RestoreReport, RestoreRequest};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

const SEP: u16 = b'\\' as u16;
/// Limite de saltos ao seguir renomeações para trás.
const MAX_RENAME_HOPS: usize = 64;

/// O que a indexação fez.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexReport {
    pub indexed: u32,
    /// Snapshots cujo manifest não pôde ser lido (ficam fora da linha do tempo).
    pub unreadable: u32,
    /// O índice do repositório foi refeito do zero (apareceu um snapshot
    /// mais antigo que os já indexados).
    pub rebuilt: bool,
}

fn join(parts: impl Iterator<Item = Vec<u16>>) -> Vec<u16> {
    let mut out = Vec::new();
    for (i, p) in parts.enumerate() {
        if i > 0 {
            out.push(SEP);
        }
        out.extend(p);
    }
    out
}

/// Caminho de exibição (UTF-16, `\`).
pub fn path_units(path: &[Name]) -> Vec<u16> {
    join(path.iter().map(Name::units))
}

/// Chave do caminho (sem maiúsculas, `\`).
pub fn path_key_units(path: &[Name]) -> Vec<u16> {
    join(path.iter().map(Name::collision_key))
}

/// Caminho UTF-16 com `\` → componentes.
pub fn split_units(path: &[u16]) -> Vec<Name> {
    path.split(|&u| u == SEP)
        .filter(|p| !p.is_empty())
        .map(Name::from_utf16)
        .collect()
}

fn present(e: &Entry, kind: ChangeKind, other: Option<Vec<u16>>) -> FileChange {
    FileChange {
        path: path_units(&e.path),
        path_key: path_key_units(&e.path),
        change: kind,
        is_dir: e.is_dir(),
        size: (!e.is_dir()).then_some(e.size),
        content_hash: e.content_hash.clone(),
        created: e.times.map(|t| t.created),
        modified: e.times.map(|t| t.modified),
        attributes: e.attributes,
        file_id: e.file_id.clone(),
        other_path: other,
        reason: None,
        detail: None,
    }
}

fn absent(
    path: &[Name],
    is_dir: bool,
    kind: ChangeKind,
    other: Option<Vec<u16>>,
    reason: Option<(&'static str, Option<String>)>,
) -> FileChange {
    let (reason, detail) = match reason {
        Some((r, d)) => (Some(r.to_owned()), d),
        None => (None, None),
    };
    FileChange {
        path: path_units(path),
        path_key: path_key_units(path),
        change: kind,
        is_dir,
        size: None,
        content_hash: None,
        created: None,
        modified: None,
        attributes: None,
        file_id: None,
        other_path: other,
        reason,
        detail,
    }
}

/// Criação e modificação iguais. A data de mudança (manifest v4) fica de
/// fora: ela mexe também em renomeação, e um snapshot v3 não a tem (a
/// primeira cópia depois da atualização não pode marcar tudo como mudado).
fn same_times(a: &Entry, b: &Entry) -> bool {
    match (a.times, b.times) {
        (Some(x), Some(y)) => x.same_content_times(&y),
        (x, y) => x == y,
    }
}

/// Permissões ou fluxos alternativos diferentes, só quando os dois
/// snapshots os guardam (v4): o que mudou de fato, não a data de mudança.
fn extras_differ(pm: &Manifest, p: &Entry, cm: &Manifest, c: &Entry) -> bool {
    if pm.format_version < format::MANIFEST_V4 || cm.format_version < format::MANIFEST_V4 {
        return false;
    }
    let sd = |m: &'_ Manifest, e: &Entry| {
        e.security
            .and_then(|i| m.security_descriptors.get(i as usize).cloned())
    };
    let streams = |e: &Entry| {
        let mut v: Vec<(Vec<u16>, u64, String)> = e
            .streams
            .iter()
            .map(|s| (s.name.units(), s.size, s.content_hash.clone()))
            .collect();
        v.sort();
        v
    };
    sd(pm, p) != sd(cm, c) || streams(p) != streams(c)
}

/// Mudanças de `cur` em relação a `prev` (o snapshot anterior da mesma
/// linha; `None` = primeiro snapshot da linha).
pub fn diff(prev: Option<&Manifest>, cur: &Manifest) -> Vec<FileChange> {
    let key = |e: &Entry| format::path_key(&e.path);
    let prev_entries: HashMap<Vec<Vec<u16>>, &Entry> = prev
        .map(|m| m.entries.iter().map(|e| (key(e), e)).collect())
        .unwrap_or_default();
    let cur_entries: HashMap<Vec<Vec<u16>>, &Entry> =
        cur.entries.iter().map(|e| (key(e), e)).collect();
    // ID → caminho no snapshot anterior (IDs repetidos, como hard links,
    // são ambíguos e não servem para reconhecer renomeação).
    let mut prev_ids: HashMap<&str, Option<Vec<Vec<u16>>>> = HashMap::new();
    if let Some(m) = prev {
        for e in &m.entries {
            if let Some(id) = e.file_id.as_deref() {
                prev_ids
                    .entry(id)
                    .and_modify(|v| *v = None)
                    .or_insert_with(|| Some(key(e)));
            }
        }
    }
    let prev_skipped: HashSet<(Vec<Vec<u16>>, format::SkipReason)> = prev
        .map(|m| {
            m.skipped
                .iter()
                .map(|s| (format::path_key(&s.path), s.reason))
                .collect()
        })
        .unwrap_or_default();
    let cur_skipped: HashMap<Vec<Vec<u16>>, &format::Skipped> = cur
        .skipped
        .iter()
        .map(|s| (format::path_key(&s.path), s))
        .collect();

    let mut out = Vec::new();
    // Caminho antigo → caminho novo (renomeações reconhecidas).
    let mut moved: HashMap<Vec<Vec<u16>>, &Entry> = HashMap::new();
    for e in &cur.entries {
        let k = key(e);
        if let Some(p) = prev_entries.get(&k) {
            let kind = if p.is_dir() != e.is_dir() {
                Some(ChangeKind::Modified)
            } else if e.is_dir() {
                None
            } else if p.content_hash != e.content_hash {
                Some(ChangeKind::Modified)
            } else if !same_times(p, e)
                || p.attributes != e.attributes
                || prev.is_some_and(|pm| extras_differ(pm, p, cur, e))
            {
                Some(ChangeKind::Metadata)
            } else {
                None
            };
            if let Some(kind) = kind {
                out.push(present(e, kind, None));
            }
            continue;
        }
        // Caminho novo: veio de outro lugar?
        let from = e
            .file_id
            .as_deref()
            .and_then(|id| prev_ids.get(id).cloned().flatten())
            .filter(|old| {
                let old_e = prev_entries[old];
                // O ID saiu do caminho antigo (ele sumiu ou tem outro ID).
                old_e.is_dir() == e.is_dir()
                    && cur_entries
                        .get(old)
                        .is_none_or(|now| now.file_id != e.file_id)
            });
        match from {
            Some(old) => {
                out.push(present(
                    e,
                    ChangeKind::Renamed,
                    Some(path_units(&prev_entries[&old].path)),
                ));
                moved.insert(old, e);
            }
            None => out.push(present(e, ChangeKind::Added, None)),
        }
    }
    if let Some(m) = prev {
        for p in &m.entries {
            let k = key(p);
            if cur_entries.contains_key(&k) {
                continue;
            }
            if let Some(to) = moved.get(&k) {
                out.push(absent(
                    &p.path,
                    p.is_dir(),
                    ChangeKind::MovedOut,
                    Some(path_units(&to.path)),
                    None,
                ));
            } else if let Some(s) = cur_skipped.get(&k) {
                out.push(absent(
                    &p.path,
                    p.is_dir(),
                    ChangeKind::NotCopied,
                    None,
                    Some((s.reason.as_str(), s.detail.clone())),
                ));
            } else {
                out.push(absent(&p.path, p.is_dir(), ChangeKind::Deleted, None, None));
            }
        }
    }
    // Itens não copiados que não estavam no anterior (nem como entrada nem
    // com o mesmo motivo). Os com "versão anterior mantida" são entradas.
    for s in &cur.skipped {
        let k = format::path_key(&s.path);
        if cur_entries.contains_key(&k)
            || prev_entries.contains_key(&k)
            || prev_skipped.contains(&(k.clone(), s.reason))
        {
            continue;
        }
        out.push(absent(
            &s.path,
            false,
            ChangeKind::NotCopied,
            None,
            Some((s.reason.as_str(), s.detail.clone())),
        ));
    }
    // Não copiado antes e agora não existe mais (nem como entrada nem como
    // "não copiado"): foi excluído enquanto não era copiado.
    if let Some(m) = prev {
        for s in &m.skipped {
            let k = format::path_key(&s.path);
            if !cur_entries.contains_key(&k)
                && !cur_skipped.contains_key(&k)
                && !prev_entries.contains_key(&k)
            {
                out.push(absent(&s.path, false, ChangeKind::Deleted, None, None));
            }
        }
    }
    out
}

/// Origem de um snapshot, para decidir a linha do tempo.
#[derive(Debug, Clone)]
struct Origin {
    identity: Option<String>,
    path: Option<String>,
    label: Option<String>,
}

impl Origin {
    fn same_source(&self, other: &Self) -> bool {
        if let (Some(a), Some(b)) = (&self.identity, &other.identity) {
            return a == b;
        }
        if let (Some(a), Some(b)) = (&self.path, &other.path) {
            return a == b;
        }
        if let (Some(a), Some(b)) = (&self.label, &other.label) {
            return a == b;
        }
        false
    }

    fn own_line(&self, snapshot_id: &str) -> String {
        if let Some(i) = &self.identity {
            format!("id:{i}")
        } else if let Some(p) = &self.path {
            format!("path:{p}")
        } else if let Some(l) = &self.label {
            format!("label:{l}")
        } else {
            format!("snap:{snapshot_id}")
        }
    }
}

fn lower(s: &str) -> String {
    s.to_lowercase()
}

struct Indexed {
    id: String,
    line: String,
    origin: Origin,
}

/// Completa o índice de versões do repositório: indexa os snapshots que
/// ainda não estão no índice (em ordem de tempo). Se aparecer um snapshot
/// mais antigo que algum já indexado (ex.: catálogo reconstruído), o índice
/// do repositório inteiro é refeito.
pub fn index_history(catalog: &Catalog, repo: &Repository) -> Result<IndexReport, EngineError> {
    let mut report = IndexReport::default();
    let mut snaps = catalog.history_snapshots(repo.id())?;
    let newest_indexed = snaps
        .iter()
        .filter(|s| s.state.is_some())
        .filter_map(|s| s.committed_at.clone())
        .max();
    let out_of_order = snaps.iter().any(|s| {
        s.state.is_none()
            && newest_indexed
                .as_ref()
                .is_some_and(|n| s.committed_at.as_ref().is_some_and(|c| c < n))
    });
    if out_of_order {
        catalog.clear_history(repo.id())?;
        snaps = catalog.history_snapshots(repo.id())?;
        report.rebuilt = true;
    }
    if snaps.iter().all(|s| s.state.is_some()) {
        return Ok(report);
    }
    let mut done: Vec<Indexed> = Vec::new();
    // Último manifest lido de cada snapshot indexado nesta rodada (o
    // anterior de uma linha costuma ser o último indexado).
    let mut cache: HashMap<String, Manifest> = HashMap::new();
    for s in &snaps {
        match s.state.as_deref() {
            Some("indexed") => {
                if let Some(line) = &s.line {
                    done.push(Indexed {
                        id: s.id.clone(),
                        line: line.clone(),
                        origin: origin_of(s, None),
                    });
                }
                continue;
            }
            Some(_) => continue,
            None => {}
        }
        let manifest = match repo.read_snapshot(&s.id) {
            Ok((_, m)) => m,
            Err(e) => {
                tracing::warn!(snapshot = %s.id, code = e.code(), "manifest ilegível; fora da linha do tempo");
                catalog.mark_history_unreadable(&s.id)?;
                report.unreadable += 1;
                continue;
            }
        };
        let origin = origin_of(s, Some(&manifest));
        let prev = done.iter().rev().find(|d| d.origin.same_source(&origin));
        let line = prev.map_or_else(|| origin.own_line(&s.id), |p| p.line.clone());
        let prev_manifest = match prev {
            None => None,
            Some(p) => match cache.remove(&p.id) {
                Some(m) => Some(m),
                None => match repo.read_snapshot(&p.id) {
                    Ok((_, m)) => Some(m),
                    Err(e) => {
                        // O anterior ficou ilegível depois de indexado: este
                        // fica para depois (nunca "tudo novo" por engano).
                        tracing::warn!(snapshot = %p.id, code = e.code(), "snapshot anterior ilegível; índice adiado");
                        continue;
                    }
                },
            },
        };
        let mut changes = diff(prev_manifest.as_ref(), &manifest);
        if let Some(pm) = &prev_manifest {
            changes = returned_after_skip(catalog, repo.id(), &line, pm, changes)?;
        }
        let label = manifest.source_label.as_ref().map(Name::display);
        catalog.record_snapshot_history(
            &HistoryRecord {
                snapshot_id: &s.id,
                line: &line,
                previous: prev.map(|p| p.id.as_str()),
                source_identity: manifest.source_identity.as_deref(),
                source_label: label.as_deref(),
            },
            &changes,
        )?;
        report.indexed += 1;
        cache.clear();
        cache.insert(s.id.clone(), manifest);
        done.push(Indexed {
            id: s.id.clone(),
            line,
            origin,
        });
    }
    if report.indexed + report.unreadable > 0 || report.rebuilt {
        tracing::info!(
            indexed = report.indexed,
            unreadable = report.unreadable,
            rebuilt = report.rebuilt,
            "índice de versões atualizado"
        );
    }
    Ok(report)
}

/// Arquivo que volta depois de "não copiado" (em uso, sem acesso) não é
/// "criado": compara com a última versão guardada no índice da linha. Só
/// continua "criado" se nunca houve versão ou se o último fato foi a
/// exclusão/saída do caminho.
fn returned_after_skip(
    catalog: &Catalog,
    repository_id: &str,
    line: &str,
    prev: &Manifest,
    changes: Vec<FileChange>,
) -> Result<Vec<FileChange>, EngineError> {
    if prev.skipped.is_empty() {
        return Ok(changes);
    }
    let skipped: HashSet<Vec<u16>> = prev
        .skipped
        .iter()
        .map(|s| path_key_units(&s.path))
        .collect();
    let mut out = Vec::with_capacity(changes.len());
    for mut c in changes {
        if c.change == ChangeKind::Added && skipped.contains(&c.path_key) {
            let rows = catalog.changes_for_path(repository_id, line, &c.path_key)?;
            let last = rows
                .iter()
                .rev()
                .find(|r| r.change.change != ChangeKind::NotCopied);
            if let Some(last) = last.filter(|r| r.change.change.is_present()) {
                let l = &last.change;
                if l.is_dir != c.is_dir || l.content_hash != c.content_hash {
                    c.change = ChangeKind::Modified;
                } else if l.created != c.created
                    || l.modified != c.modified
                    || l.attributes != c.attributes
                {
                    c.change = ChangeKind::Metadata;
                } else {
                    c.change = ChangeKind::Returned;
                }
            }
        }
        out.push(c);
    }
    Ok(out)
}

fn origin_of(s: &HistorySnapshot, manifest: Option<&Manifest>) -> Origin {
    Origin {
        identity: manifest
            .and_then(|m| m.source_identity.clone())
            .or_else(|| s.source_identity.clone()),
        path: s.source_path.as_deref().map(lower),
        label: manifest
            .and_then(|m| m.source_label.as_ref().map(|l| lower(&l.display())))
            .or_else(|| s.source_label.as_deref().map(lower)),
    }
}

/// Indexa depois de um backup; falha aqui nunca desfaz o backup (o índice
/// é completado na próxima abertura do repositório).
pub(crate) fn index_after_commit(catalog: &Catalog, repo: &Repository) {
    if let Err(e) = index_history(catalog, repo) {
        tracing::warn!(
            code = e.code(),
            "índice de versões não atualizado agora; será completado na próxima abertura"
        );
    }
    if let Err(e) = crate::chunks::index_chunks(catalog, repo) {
        tracing::warn!(
            code = e.code(),
            "índice de pedaços não atualizado agora; será completado na próxima abertura"
        );
    }
}

/// Um caminho da origem dentro de uma linha do tempo.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedPath {
    pub line: HistoryLine,
    /// Caminho relativo à pasta de origem (vazio = a própria pasta).
    #[serde(skip)]
    pub rel: Vec<u16>,
    #[serde(skip)]
    pub rel_key: Vec<u16>,
    pub rel_text: String,
    /// Outras linhas que também contêm o caminho (pasta apagada e criada de
    /// novo no mesmo lugar, por exemplo). Mostra-se a mais recente; as
    /// outras continuam guardadas e restauráveis pelo snapshot.
    pub other_lines: Vec<HistoryLine>,
}

fn rel_of(components: &[std::ffi::OsString]) -> (Vec<u16>, Vec<u16>) {
    let names: Vec<Name> = components.iter().map(|c| Name::from_os(c)).collect();
    (path_units(&names), path_key_units(&names))
}

/// Acha a linha do tempo de um caminho da origem (arquivo ou pasta, que
/// pode nem existir mais): pelo caminho completo registrado no catálogo ou
/// pela identidade (volume + ID) de uma pasta acima dele. A pasta de origem
/// mais interna vence.
pub fn resolve_source_path(
    catalog: &Catalog,
    repository_id: &str,
    path: &Path,
) -> Result<Option<ResolvedPath>, EngineError> {
    let abs = std::path::absolute(path).map_err(|e| crate::source_err(path, e.to_string()))?;
    let lines = catalog.history_lines(repository_id)?;
    if lines.is_empty() {
        return Ok(None);
    }
    // Componentes (sem prefixo/raiz) para recortar o caminho relativo.
    let comps: Vec<std::ffi::OsString> = abs
        .components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_os_string()),
            _ => None,
        })
        .collect();
    let abs_lower = lower(&abs.to_string_lossy());
    // Identidades das pastas acima (só as que existem).
    let mut ancestors: Vec<(usize, String)> = Vec::new();
    for (depth, anc) in abs.ancestors().enumerate() {
        if let Ok(id) = identity_of(anc) {
            ancestors.push((comps.len().saturating_sub(depth), id.to_text()));
        }
    }
    let mut best: Option<(usize, &HistoryLine, usize)> = None; // (comps da raiz, linha, ordem)
    let mut matching: Vec<&HistoryLine> = Vec::new();
    for (order, l) in lines.iter().enumerate() {
        let mut root_len = None;
        if let Some(sp) = &l.source_path {
            let sp_l = lower(sp.trim_end_matches('\\'));
            if abs_lower == sp_l || abs_lower.starts_with(&format!("{sp_l}\\")) {
                let sp_comps = Path::new(sp)
                    .components()
                    .filter(|c| matches!(c, Component::Normal(_)))
                    .count();
                root_len = Some(sp_comps);
            }
        }
        if root_len.is_none()
            && let Some(id) = &l.source_identity
        {
            root_len = ancestors.iter().find(|(_, a)| a == id).map(|(n, _)| *n);
        }
        if let Some(n) = root_len {
            matching.push(l);
            let better =
                best.is_none_or(|(bn, bl, _)| n > bn || (n == bn && l.last_at > bl.last_at));
            if better {
                best = Some((n, l, order));
            }
        }
    }
    Ok(best.map(|(n, l, _)| {
        let (rel, rel_key) = rel_of(&comps[n.min(comps.len())..]);
        ResolvedPath {
            other_lines: matching
                .iter()
                .filter(|o| o.line != l.line)
                .map(|o| (*o).clone())
                .collect(),
            line: l.clone(),
            rel_text: String::from_utf16_lossy(&rel),
            rel,
            rel_key,
        }
    }))
}

/// Uma mudança da história de um item, pronta para exibir.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    /// Número da versão (1 = a mais antiga), só para entradas em que o item
    /// existe com conteúdo.
    pub number: Option<u32>,
    /// A versão pode ser restaurada (snapshot concluído e íntegro).
    pub restorable: bool,
    /// Caminho (relativo à origem) que o item tinha nesse snapshot.
    pub path: String,
    pub other_path: Option<String>,
    #[serde(flatten)]
    pub row: ChangeRow,
}

/// Histórico de um arquivo (seguindo renomeações para trás).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileHistory {
    pub resolved: ResolvedPath,
    pub entries: Vec<HistoryEntry>,
    /// O item existe no último snapshot da linha?
    pub exists_now: bool,
}

impl FileHistory {
    pub fn version(&self, number: u32) -> Option<&HistoryEntry> {
        self.entries.iter().find(|e| e.number == Some(number))
    }

    pub fn versions(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.entries.iter().filter(|e| e.number.is_some())
    }
}

fn key_of_units(path: &[u16]) -> Vec<u16> {
    path_key_units(&split_units(path))
}

fn entries_of(rows: Vec<ChangeRow>) -> Vec<HistoryEntry> {
    let mut n = 0;
    rows.into_iter()
        .map(|row| {
            let number = row.change.change.is_version().then(|| {
                n += 1;
                n
            });
            HistoryEntry {
                number,
                restorable: number.is_some() && row.status == SnapshotStatus::Committed,
                path: row.change.path_text(),
                other_path: row.change.other_path_text(),
                row,
            }
        })
        .collect()
}

/// História de um arquivo/pasta: todas as mudanças do caminho, mais as do
/// caminho de onde ele veio (renomeação), em ordem de tempo.
pub fn file_history(catalog: &Catalog, resolved: ResolvedPath) -> Result<FileHistory, EngineError> {
    let repo_id = resolved.line.repository_id.clone();
    let line = &resolved.line.line;
    let mut rows = catalog.changes_for_path(&repo_id, line, &resolved.rel_key)?;
    let mut seen_keys = HashSet::from([resolved.rel_key.clone()]);
    for _ in 0..MAX_RENAME_HOPS {
        let Some(first) = rows.first() else { break };
        if first.change.change != ChangeKind::Renamed {
            break;
        }
        let Some(from) = first.change.other_path.clone() else {
            break;
        };
        let from_key = key_of_units(&from);
        if !seen_keys.insert(from_key.clone()) {
            break;
        }
        let cutoff = (first.committed_at.clone(), first.snapshot_id.clone());
        let mut older: Vec<ChangeRow> = catalog
            .changes_for_path(&repo_id, line, &from_key)?
            .into_iter()
            .filter(|r| (r.committed_at.clone(), r.snapshot_id.clone()) < cutoff)
            .collect();
        if older.is_empty() {
            break;
        }
        older.extend(rows);
        rows = older;
    }
    let exists_now = exists_at_end(&resolved.rel_key, &rows);
    Ok(FileHistory {
        entries: entries_of(rows),
        exists_now,
        resolved,
    })
}

/// O item existe no snapshot mais recente da linha: a última mudança do
/// próprio caminho é uma versão (sem mudança depois, ele continua lá).
fn exists_at_end(key: &[u16], rows: &[ChangeRow]) -> bool {
    rows.iter()
        .rev()
        .find(|r| r.change.path_key == key)
        .is_some_and(|r| r.change.change.is_present())
}

/// `key` é `prefix` ou fica dentro dele (`prefix` vazio = tudo).
fn is_under(key: &[u16], prefix: &[u16]) -> bool {
    prefix.is_empty()
        || key == prefix
        || (key.len() > prefix.len() && key.starts_with(prefix) && key[prefix.len()] == SEP)
}

/// Linha do tempo de uma pasta (ou de toda a origem).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderTimeline {
    pub resolved: ResolvedPath,
    pub changes: Vec<HistoryEntry>,
    /// Havia mais mudanças que o limite pedido.
    pub truncated: bool,
    /// Períodos sem garantia de captura imediata (monitor).
    pub gaps: Vec<Gap>,
    /// Alterações detectadas pelo monitor e ainda não copiadas (não são
    /// versões e não podem ser restauradas).
    pub pending: Vec<String>,
}

/// Mudanças dentro de uma pasta entre `since` e `until` (UTC), mais as
/// lacunas e as alterações ainda na fila do monitor.
pub fn folder_timeline(
    catalog: &Catalog,
    resolved: ResolvedPath,
    since: Option<&str>,
    until: Option<&str>,
    limit: u32,
) -> Result<FolderTimeline, EngineError> {
    let repo_id = resolved.line.repository_id.clone();
    let mut rows = catalog.changes_under(
        &repo_id,
        &resolved.line.line,
        &resolved.rel_key,
        since,
        until,
        limit.saturating_add(1),
    )?;
    let truncated = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let changes = rows
        .into_iter()
        .map(|row| HistoryEntry {
            number: None,
            restorable: row.change.change.is_version() && row.status == SnapshotStatus::Committed,
            path: row.change.path_text(),
            other_path: row.change.other_path_text(),
            row,
        })
        .collect();
    let mut gaps = Vec::new();
    let mut pending = Vec::new();
    if let Some(sp) = &resolved.line.source_path {
        for f in catalog.monitored_folders()? {
            if f.repository_id != repo_id || lower(&f.source_path) != lower(sp) {
                continue;
            }
            gaps.extend(catalog.monitor_gaps(&f.id, 20)?);
            if let Some(mark) = catalog.monitor_event_watermark(&f.id)? {
                for e in catalog.monitor_events_up_to(&f.id, mark)? {
                    if is_under(&key_of_units(&e.path), &resolved.rel_key) {
                        pending.push(String::from_utf16_lossy(&e.path));
                    }
                }
            }
        }
    }
    Ok(FolderTimeline {
        resolved,
        changes,
        truncated,
        gaps,
        pending,
    })
}

/// Arquivo excluído (hoje ausente) e a última versão dele.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeletedFile {
    pub path: String,
    pub deleted_at: String,
    pub deleted_in_snapshot: String,
    pub last_version: Option<HistoryEntry>,
}

/// Arquivos dentro da pasta cuja última mudança é "excluído".
pub fn deleted_files(
    catalog: &Catalog,
    resolved: &ResolvedPath,
) -> Result<Vec<DeletedFile>, EngineError> {
    let repo_id = resolved.line.repository_id.clone();
    let rows = catalog.changes_under(
        &repo_id,
        &resolved.line.line,
        &resolved.rel_key,
        None,
        None,
        u32::MAX,
    )?;
    let mut by_key: HashMap<Vec<u16>, Vec<ChangeRow>> = HashMap::new();
    let mut order: Vec<Vec<u16>> = Vec::new();
    for r in rows {
        let k = r.change.path_key.clone();
        if !by_key.contains_key(&k) {
            order.push(k.clone());
        }
        by_key.entry(k).or_default().push(r);
    }
    let mut out = Vec::new();
    for k in order {
        let rows = &by_key[&k];
        let Some(last) = rows.last() else { continue };
        if last.change.change != ChangeKind::Deleted || last.change.is_dir {
            continue;
        }
        let last_version = rows
            .iter()
            .rev()
            .find(|r| r.change.change.is_version())
            .cloned()
            .map(|row| HistoryEntry {
                number: None,
                restorable: row.status == SnapshotStatus::Committed,
                path: row.change.path_text(),
                other_path: row.change.other_path_text(),
                row,
            });
        out.push(DeletedFile {
            path: last.change.path_text(),
            deleted_at: last.committed_at.clone(),
            deleted_in_snapshot: last.snapshot_id.clone(),
            last_version,
        });
    }
    out.sort_by(|a, b| b.deleted_at.cmp(&a.deleted_at).then(a.path.cmp(&b.path)));
    Ok(out)
}

/// Restaura uma versão de um arquivo numa pasta nova (o original nunca é
/// tocado). O arquivo vai para dentro do destino com o nome que tinha
/// naquela versão.
pub fn restore_version(
    catalog: &Catalog,
    repo: &Repository,
    entry: &HistoryEntry,
    destination: &Path,
) -> Result<RestoreReport, RestoreFailure> {
    let selection = split_units(&entry.row.change.path);
    crate::restore_snapshot(
        catalog,
        repo,
        &RestoreRequest {
            snapshot_id: &entry.row.snapshot_id,
            destination,
            selection: Some(selection),
            permissions: false,
        },
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use panda_repository::format::{EntryKind, PRESERVATION_V2, SkipReason, Skipped, Times};

    fn n(p: &str) -> Vec<Name> {
        p.split('/').map(|x| Name::Text(x.into())).collect()
    }

    fn file(p: &str, hash: char, id: Option<u128>) -> Entry {
        Entry {
            path: n(p),
            kind: EntryKind::File,
            size: 1,
            content_hash: Some(hash.to_string().repeat(64)),
            segments: Vec::new(),
            times: Some(Times {
                created: 1,
                modified: 2,
                changed: None,
            }),
            attributes: Some(0),
            file_id: id.map(format::file_id_text),
            security: None,
            streams: Vec::new(),
            hard_link: None,
        }
    }

    fn dir(p: &str, id: Option<u128>, modified: u64) -> Entry {
        Entry {
            path: n(p),
            kind: EntryKind::Directory,
            size: 0,
            content_hash: None,
            segments: Vec::new(),
            times: Some(Times {
                created: 1,
                modified,
                changed: None,
            }),
            attributes: Some(0),
            file_id: id.map(format::file_id_text),
            security: None,
            streams: Vec::new(),
            hard_link: None,
        }
    }

    #[test]
    fn version_4_metadata_changes_without_noise_after_the_upgrade() {
        let v4 = |mut e: Entry, sd: &str| {
            e.times = e.times.map(|t| Times {
                changed: Some(t.modified + 7),
                ..t
            });
            e.security = Some(0);
            let mut m = m(vec![e], vec![]);
            m.format_version = format::MANIFEST_V4;
            m.preservation = format::PRESERVATION_V4.into();
            m.security_descriptors = vec![sd.into()];
            m
        };
        let old = m(vec![file("a", '1', None)], vec![]);
        // v3 → v4 com o mesmo conteúdo e datas: nada mudou.
        let first = v4(file("a", '1', None), "D:(A;;FA;;;SY)");
        assert!(diff(Some(&old), &first).is_empty());
        // Só a data de mudança andou (ex.: renomeação ida e volta): nada.
        let mut again = first.clone();
        again.entries[0].times.as_mut().unwrap().changed = Some(99);
        assert!(diff(Some(&first), &again).is_empty());
        // Permissão mudou: metadados.
        let acl = v4(file("a", '1', None), "D:(A;;FA;;;SY)(A;;FR;;;BU)");
        let d = diff(Some(&first), &acl);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].change, ChangeKind::Metadata);
        // Fluxo novo: metadados.
        let mut ads = first.clone();
        ads.entries[0].streams = vec![panda_repository::StreamEntry {
            name: Name::Text("Zone.Identifier".into()),
            size: 0,
            content_hash: "0".repeat(64),
            segments: Vec::new(),
        }];
        let d = diff(Some(&first), &ads);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].change, ChangeKind::Metadata);
        // Conteúdo copiado com as permissões não lidas: continua presente
        // (não vira "não copiado").
        let mut gap = first.clone();
        gap.skipped.push(Skipped {
            path: n("a"),
            reason: SkipReason::MetadataUnreadable,
            detail: None,
        });
        assert!(diff(Some(&first), &gap).is_empty());
    }

    fn m(entries: Vec<Entry>, skipped: Vec<(&str, SkipReason)>) -> Manifest {
        Manifest {
            format_version: 3,
            repository_id: String::new(),
            snapshot_id: String::new(),
            created_at: String::new(),
            preservation: PRESERVATION_V2.into(),
            security_descriptors: Vec::new(),
            source_label: None,
            source_identity: None,
            entries,
            skipped: skipped
                .into_iter()
                .map(|(p, r)| Skipped {
                    path: n(p),
                    reason: r,
                    detail: None,
                })
                .collect(),
        }
    }

    fn summary(c: &[FileChange]) -> Vec<(String, ChangeKind, Option<String>)> {
        let mut v: Vec<_> = c
            .iter()
            .map(|x| (x.path_text(), x.change, x.other_path_text()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    fn s(p: &str, k: ChangeKind, o: Option<&str>) -> (String, ChangeKind, Option<String>) {
        (p.replace('/', "\\"), k, o.map(|x| x.replace('/', "\\")))
    }

    #[test]
    fn first_snapshot_adds_everything_and_lists_what_was_not_copied() {
        let cur = m(
            vec![dir("d", Some(1), 5), file("d/a", 'a', Some(2))],
            vec![("link", SkipReason::Link)],
        );
        assert_eq!(
            summary(&diff(None, &cur)),
            [
                s("d", ChangeKind::Added, None),
                s("d/a", ChangeKind::Added, None),
                s("link", ChangeKind::NotCopied, None)
            ]
        );
    }

    #[test]
    fn unchanged_items_and_folder_dates_produce_nothing() {
        let prev = m(
            vec![dir("d", Some(1), 5), file("d/a", 'a', Some(2))],
            vec![("link", SkipReason::Link)],
        );
        // Data da pasta mudou (algo foi criado e apagado dentro dela) e o
        // link continua não copiado pelo mesmo motivo.
        let cur = m(
            vec![dir("d", Some(1), 9), file("d/a", 'a', Some(2))],
            vec![("link", SkipReason::Link)],
        );
        assert!(diff(Some(&prev), &cur).is_empty());
    }

    #[test]
    fn id_that_moved_is_a_rename_even_if_the_old_path_was_recreated() {
        let prev = m(vec![file("a", 'a', Some(7))], vec![]);
        // "a" foi renomeado para "b" e um "a" novo (outro ID) foi criado.
        let cur = m(
            vec![file("a", 'n', Some(8)), file("b", 'a', Some(7))],
            vec![],
        );
        assert_eq!(
            summary(&diff(Some(&prev), &cur)),
            [
                s("a", ChangeKind::Modified, None),
                s("b", ChangeKind::Renamed, Some("a"))
            ]
        );
    }

    #[test]
    fn copies_and_hard_links_are_not_renames() {
        // Cópia: "a" continua com o mesmo ID; "b" é novo.
        let prev = m(vec![file("a", 'a', Some(7))], vec![]);
        let cur = m(
            vec![file("a", 'a', Some(7)), file("b", 'a', Some(9))],
            vec![],
        );
        assert_eq!(
            summary(&diff(Some(&prev), &cur)),
            [s("b", ChangeKind::Added, None)]
        );
        // Hard link novo: o ID continua no caminho antigo; não é renomeação.
        let cur = m(
            vec![file("a", 'a', Some(7)), file("link", 'a', Some(7))],
            vec![],
        );
        assert_eq!(
            summary(&diff(Some(&prev), &cur)),
            [s("link", ChangeKind::Added, None)]
        );
        // Hard links: dois caminhos com o mesmo ID antes = ambíguo.
        let prev = m(
            vec![file("h1", 'a', Some(5)), file("h2", 'a', Some(5))],
            vec![],
        );
        let cur = m(vec![file("novo", 'a', Some(5))], vec![]);
        assert_eq!(
            summary(&diff(Some(&prev), &cur)),
            [
                s("h1", ChangeKind::Deleted, None),
                s("h2", ChangeKind::Deleted, None),
                s("novo", ChangeKind::Added, None)
            ]
        );
    }

    #[test]
    fn without_ids_a_rename_is_deleted_plus_added() {
        let prev = m(vec![file("a", 'a', None)], vec![]);
        let cur = m(vec![file("b", 'a', None)], vec![]);
        assert_eq!(
            summary(&diff(Some(&prev), &cur)),
            [
                s("a", ChangeKind::Deleted, None),
                s("b", ChangeKind::Added, None)
            ]
        );
    }

    #[test]
    fn file_replaced_by_folder_and_items_that_stopped_being_copied() {
        let prev = m(
            vec![file("x", 'a', Some(1)), file("y", 'b', Some(2))],
            vec![],
        );
        let cur = m(vec![dir("x", Some(3), 1)], vec![("y", SkipReason::InUse)]);
        let d = diff(Some(&prev), &cur);
        assert_eq!(
            summary(&d),
            [
                s("x", ChangeKind::Modified, None),
                s("y", ChangeKind::NotCopied, None)
            ]
        );
        let y = d.iter().find(|c| c.path_text() == "y").unwrap();
        assert_eq!(y.reason.as_deref(), Some("inUse"));
        // Excluído enquanto não era copiado.
        let after = m(vec![dir("x", Some(3), 1)], vec![]);
        assert_eq!(
            summary(&diff(Some(&cur), &after)),
            [s("y", ChangeKind::Deleted, None)]
        );
        // Continua não copiado pelo mesmo motivo: nada.
        assert!(diff(Some(&cur), &cur).is_empty());
    }

    #[test]
    fn kept_previous_version_is_not_a_change() {
        // Em uso, mas a versão anterior foi mantida (é uma entrada).
        let prev = m(vec![file("a", 'a', Some(1))], vec![]);
        let cur = m(
            vec![file("a", 'a', Some(1))],
            vec![("a", SkipReason::InUse)],
        );
        assert!(diff(Some(&prev), &cur).is_empty());
    }

    fn o(id: Option<&str>, path: Option<&str>, label: Option<&str>) -> Origin {
        Origin {
            identity: id.map(str::to_owned),
            path: path.map(str::to_owned),
            label: label.map(str::to_owned),
        }
    }

    #[test]
    fn snapshots_join_a_line_by_identity_then_path_then_name() {
        // Mesma identidade, caminho diferente (pasta renomeada/letra mudou).
        assert!(o(Some("A"), Some("c:\\x"), None).same_source(&o(Some("A"), Some("d:\\y"), None)));
        // Pasta recriada no mesmo caminho: outra identidade, outra linha.
        assert!(!o(Some("A"), Some("c:\\x"), None).same_source(&o(Some("B"), Some("c:\\x"), None)));
        // Ponte v2 → v3: o anterior não tem identidade; vale o caminho.
        assert!(o(Some("A"), Some("c:\\x"), Some("x")).same_source(&o(
            None,
            Some("c:\\x"),
            Some("x")
        )));
        // Catálogo reconstruído (sem caminho): o nome da pasta liga v2 e v3.
        assert!(o(Some("A"), None, Some("x")).same_source(&o(None, None, Some("x"))));
        // Arquivos soltos: nada em comum.
        assert!(!o(None, None, None).same_source(&o(None, None, None)));
        assert_eq!(o(None, None, None).own_line("s1"), "snap:s1");
        assert_eq!(o(Some("A"), Some("p"), None).own_line("s1"), "id:A");
    }

    #[test]
    fn path_helpers_roundtrip_and_prefixes_respect_separators() {
        let p = n("Pasta/Sub/Ação.txt");
        assert_eq!(split_units(&path_units(&p)), p);
        let key = path_key_units(&p);
        assert!(is_under(&key, &path_key_units(&n("pasta"))));
        assert!(is_under(&key, &[]));
        assert!(!is_under(&key, &path_key_units(&n("pas"))));
        assert!(!is_under(
            &path_key_units(&n("pastas/x")),
            &path_key_units(&n("pasta"))
        ));
    }
}

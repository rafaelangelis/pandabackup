//! `snapshot explorar` (Fase 12b): uma pasta de um snapshot por vez, para
//! o explorador da interface. Um snapshot grande tem centenas de milhares de
//! itens; a tela pede só o nível que está mostrando.

use panda_repository::{CommitRecord, Entry, EntryKind, Manifest, Name};
use serde::Serialize;
use std::collections::HashMap;

/// O que está numa pasta do snapshot.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    pub snapshot_id: String,
    pub committed_at: String,
    pub source_label: Option<String>,
    /// Pasta mostrada, por partes (vazia = a raiz do snapshot).
    pub path: Vec<String>,
    /// Pastas primeiro, depois arquivos; cada grupo em ordem de nome.
    pub entries: Vec<Item>,
    /// Itens desta pasta que não foram copiados (e por quê).
    pub skipped: Vec<SkippedItem>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub name: String,
    /// "file" ou "directory".
    pub kind: &'static str,
    /// Tamanho do arquivo (pasta: 0).
    pub size: u64,
    /// Última modificação na origem (UTC, RFC 3339), se guardada.
    pub modified: Option<String>,
    /// Pasta: arquivos dentro dela (em qualquer nível).
    pub files: u64,
    /// Pasta: soma dos tamanhos desses arquivos.
    pub bytes: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SkippedItem {
    pub name: String,
    /// Código estável (o mesmo do manifest).
    pub reason: &'static str,
    pub reason_text: &'static str,
    pub detail: Option<String>,
}

/// Partes de um caminho dentro do snapshot ("Fotos\2024" ou "Fotos/2024").
pub fn split_path(p: &str) -> Vec<String> {
    p.split(['\\', '/'])
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// O NTFS não diferencia maiúsculas: "fotos" acha "Fotos".
fn same(a: &Name, b: &str) -> bool {
    a.display().to_lowercase() == b.to_lowercase()
}

fn starts_with(path: &[Name], prefix: &[String]) -> bool {
    path.len() >= prefix.len() && path.iter().zip(prefix).all(|(a, b)| same(a, b))
}

/// FILETIME (100 ns desde 1601, UTC) em RFC 3339.
pub fn filetime_rfc3339(ft: u64) -> Option<String> {
    const UNIX_EPOCH_FT: i128 = 116_444_736_000_000_000;
    let nanos = (i128::from(ft) - UNIX_EPOCH_FT) * 100;
    time::OffsetDateTime::from_unix_timestamp_nanos(nanos)
        .ok()?
        .format(&time::format_description::well_known::Rfc3339)
        .ok()
}

/// Lista a pasta `folder` do snapshot. `Err` com código se a pasta não
/// existe no snapshot ou é um arquivo.
pub fn list(
    commit: &CommitRecord,
    manifest: &Manifest,
    folder: &[String],
) -> Result<Listing, (&'static str, String)> {
    let depth = folder.len();
    if depth > 0 {
        let found = manifest
            .entries
            .iter()
            .find(|e| e.path.len() == depth && starts_with(&e.path, folder));
        match found {
            Some(e) if e.kind == EntryKind::Directory => {}
            Some(_) => {
                return Err((
                    "cli.not_a_folder",
                    format!("{} é um arquivo, não uma pasta", folder.join("\\")),
                ));
            }
            None => {
                return Err((
                    "cli.path_not_in_snapshot",
                    format!("{} não está neste snapshot", folder.join("\\")),
                ));
            }
        }
    }
    // Filhos diretos e, para as pastas, o que há dentro delas.
    let mut children: Vec<&Entry> = Vec::new();
    let mut totals: HashMap<String, (u64, u64)> = HashMap::new();
    for e in &manifest.entries {
        if e.path.len() <= depth || !starts_with(&e.path, folder) {
            continue;
        }
        if e.path.len() == depth + 1 {
            children.push(e);
        } else if e.kind == EntryKind::File {
            let key = e.path[depth].display().to_lowercase();
            let t = totals.entry(key).or_default();
            t.0 += 1;
            t.1 += e.size;
        }
    }
    let mut entries: Vec<Item> = children
        .into_iter()
        .map(|e| {
            let name = e.path[depth].display();
            let dir = e.kind == EntryKind::Directory;
            let (files, bytes) = if dir {
                totals
                    .get(&name.to_lowercase())
                    .copied()
                    .unwrap_or_default()
            } else {
                (0, 0)
            };
            Item {
                kind: if dir { "directory" } else { "file" },
                size: if dir { 0 } else { e.size },
                modified: e.times.as_ref().and_then(|t| filetime_rfc3339(t.modified)),
                files,
                bytes,
                name,
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        (a.kind != "directory")
            .cmp(&(b.kind != "directory"))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let skipped = manifest
        .skipped
        .iter()
        .filter(|s| s.path.len() == depth + 1 && starts_with(&s.path, folder))
        .map(|s| SkippedItem {
            name: s.path[depth].display(),
            reason: s.reason.as_str(),
            reason_text: s.reason.describe(),
            detail: s.detail.clone(),
        })
        .collect();
    // A pasta como está no snapshot (maiúsculas da origem).
    let path = manifest
        .entries
        .iter()
        .find(|e| e.path.len() == depth && starts_with(&e.path, folder))
        .map_or_else(Vec::new, |e| e.path.iter().map(Name::display).collect());
    Ok(Listing {
        snapshot_id: commit.snapshot_id.clone(),
        committed_at: commit.committed_at.clone(),
        source_label: manifest.source_label.as_ref().map(Name::display),
        path,
        entries,
        skipped,
    })
}

#[cfg(test)]
mod tests;

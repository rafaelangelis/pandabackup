//! Índice de pedaços no catálogo (Fase 6): quais objetos cada repositório
//! usa, refeito a partir dos manifests. Serve a relatórios; quem grava
//! sempre confere o próprio repositório, nunca este índice.

use crate::EngineError;
use panda_catalog::Catalog;
use panda_repository::Repository;
use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkIndexReport {
    /// Snapshots indexados agora.
    pub indexed: u32,
    /// Snapshots com manifest ilegível (fora do índice).
    pub unreadable: u32,
    /// O índice do repositório foi refeito do zero (snapshot fora de ordem).
    pub rebuilt: bool,
}

/// Completa o índice de pedaços: indexa, em ordem de commit, os snapshots
/// que ainda não estão nele. Se aparecer um snapshot mais antigo que algum
/// já indexado (ex.: catálogo refeito), refaz o índice do repositório
/// inteiro, para que "primeiro snapshot" de cada pedaço siga a ordem real.
pub fn index_chunks(catalog: &Catalog, repo: &Repository) -> Result<ChunkIndexReport, EngineError> {
    let mut report = ChunkIndexReport::default();
    let mut snaps = catalog.chunk_index_snapshots(repo.id())?;
    let newest_indexed = snaps
        .iter()
        .filter(|(_, st)| st.is_some())
        .filter_map(|(s, _)| s.committed_at.clone())
        .max();
    let out_of_order = snaps.iter().any(|(s, st)| {
        st.is_none()
            && newest_indexed
                .as_ref()
                .is_some_and(|n| s.committed_at.as_ref().is_some_and(|c| c < n))
    });
    if out_of_order {
        catalog.clear_chunk_index(repo.id())?;
        snaps = catalog.chunk_index_snapshots(repo.id())?;
        report.rebuilt = true;
    }
    for (s, state) in &snaps {
        if state.is_some() {
            continue;
        }
        let manifest = match repo.read_snapshot(&s.id) {
            Ok((_, m)) => m,
            Err(e) => {
                tracing::warn!(snapshot = %s.id, code = e.code(), "manifest ilegível; fora do índice de pedaços");
                catalog.mark_chunks_unreadable(&s.id)?;
                report.unreadable += 1;
                continue;
            }
        };
        let mut seen = HashSet::new();
        let chunks: Vec<(String, u32)> = manifest
            .entries
            .iter()
            .flat_map(|e| e.segments.iter())
            .filter(|seg| seen.insert(seg.object_id.clone()))
            .map(|seg| (seg.object_id.clone(), seg.len))
            .collect();
        catalog.record_snapshot_chunks(repo.id(), &s.id, &chunks)?;
        report.indexed += 1;
    }
    if report.indexed + report.unreadable > 0 || report.rebuilt {
        tracing::info!(
            indexed = report.indexed,
            unreadable = report.unreadable,
            rebuilt = report.rebuilt,
            "índice de pedaços atualizado"
        );
    }
    Ok(report)
}

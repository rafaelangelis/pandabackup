//! Tempo por etapa (Fase 13e, R124): onde vai o tempo de cada arquivo
//! pequeno no backup e na restauração.
//!
//! Desligado por padrão: só `PANDA_PERFIL=1` no ambiente liga (lido uma vez
//! por processo). Desligado, cada marca custa uma leitura de `OnceLock` e
//! nada é somado. Guarda só somas de tempo e contagens por etapa: nenhum
//! caminho, nome, conteúdo ou segredo.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

macro_rules! stages {
    ($($variant:ident => $name:literal),* $(,)?) => {
        /// Etapa medida. O nome (texto) é o que sai no relatório.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(usize)]
        pub enum Stage { $($variant),* }

        const NAMES: &[&str] = &[$($name),*];
    };
}

stages! {
    // Backup: origem.
    ListDir => "backup.listar_pasta",
    SourceOpen => "backup.abrir_origem",
    SourceMeta => "backup.metadados_origem",
    Capture => "backup.capturar_conteudo",
    // Backup: cada objeto (dentro de `Capture`).
    ObjPrepare => "objeto.preparar_pasta",
    ObjSeal => "objeto.comprimir_cifrar",
    ObjTmpWrite => "objeto.gravar_temporario",
    ObjFlush => "objeto.flush",
    ObjRename => "objeto.renomear",
    ObjReadBack => "objeto.reler_conferir",
    ObjExisting => "objeto.conferir_existente",
    // Backup: fim.
    Commit => "backup.commit",
    Catalog => "backup.catalogo",
    // Restauração.
    RestoreObjRead => "restauracao.ler_objeto",
    RestoreCreate => "restauracao.criar_arquivo",
    RestoreWrite => "restauracao.gravar",
    RestoreFlush => "restauracao.flush",
    RestoreReread => "restauracao.reler_conferir",
    RestoreStreams => "restauracao.fluxos",
    RestoreMeta => "restauracao.datas_atributos",
    RestoreDirs => "restauracao.pastas",
}

const N: usize = NAMES.len();
static NANOS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static COUNTS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static ENABLED: OnceLock<bool> = OnceLock::new();

/// `true` com `PANDA_PERFIL=1`.
pub fn enabled() -> bool {
    *ENABLED.get_or_init(|| std::env::var_os("PANDA_PERFIL").is_some_and(|v| v == "1"))
}

/// Marca em andamento: soma o tempo à etapa quando sai de escopo (também
/// em caminhos de erro).
#[derive(Debug)]
#[must_use = "a etapa é medida até a marca sair de escopo"]
pub struct Span {
    stage: Stage,
    start: Option<Instant>,
}

/// Começa a medir `stage`.
pub fn span(stage: Stage) -> Span {
    Span {
        stage,
        start: enabled().then(Instant::now),
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some(s) = self.start {
            add(self.stage, s.elapsed());
        }
    }
}

/// Soma um tempo já medido.
pub fn add(stage: Stage, d: Duration) {
    if !enabled() {
        return;
    }
    let i = stage as usize;
    let ns = u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
    NANOS[i].fetch_add(ns, Ordering::Relaxed);
    COUNTS[i].fetch_add(1, Ordering::Relaxed);
}

/// Soma de uma etapa.
#[derive(Debug, Clone, PartialEq)]
pub struct StageTotal {
    pub name: &'static str,
    pub count: u64,
    pub total_ms: f64,
}

/// Etapas com pelo menos uma marca, na ordem da declaração.
pub fn totals() -> Vec<StageTotal> {
    NAMES
        .iter()
        .enumerate()
        .filter_map(|(i, name)| {
            let count = COUNTS[i].load(Ordering::Relaxed);
            (count > 0).then(|| StageTotal {
                name,
                count,
                total_ms: NANOS[i].load(Ordering::Relaxed) as f64 / 1e6,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_stage_has_a_unique_name() {
        let mut seen = std::collections::HashSet::new();
        assert!(NAMES.iter().all(|n| seen.insert(*n)));
        assert_eq!(Stage::RestoreDirs as usize, N - 1);
    }

    #[test]
    fn disabled_by_default_adds_nothing() {
        // O teste roda sem PANDA_PERFIL (a CI nunca o define).
        if enabled() {
            return;
        }
        {
            let _s = span(Stage::ObjFlush);
        }
        add(Stage::ObjFlush, Duration::from_millis(5));
        assert!(totals().is_empty());
    }
}

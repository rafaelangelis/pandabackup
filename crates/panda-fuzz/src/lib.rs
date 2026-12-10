//! Fuzzing do PANDA BACKUP (Fase 13a, ADR-034).
//!
//! - [`targets`]: os alvos. Cada um recebe bytes quaisquer e só entra em
//!   pânico se achar um defeito.
//! - [`run`]: executor estável, usado por `cargo test -p panda-fuzz` em
//!   toda execução da suíte: roda cada alvo sobre as sementes, as
//!   regressões guardadas (`regressoes/<alvo>/`) e N mutações
//!   determinísticas ([`mutate`]).
//! - `fuzz/` (fora do workspace): os mesmos alvos no cargo-fuzz, guiado por
//!   cobertura, no job de robustez da CI.
//!
//! Variáveis: `PANDA_FUZZ_ITERS` (mutações por alvo), `PANDA_FUZZ_SEED`
//! (semente; sem ela, uma nova a cada execução, impressa na saída).

pub mod mutate;
pub mod targets;

use mutate::{Rng, mutate};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};

/// Mutações por alvo numa execução normal da suíte.
pub const DEFAULT_ITERATIONS: u64 = 2_000;

#[derive(Debug, Clone, Copy)]
pub struct Options {
    pub iterations: u64,
    pub seed: u64,
}

impl Options {
    /// Lê `PANDA_FUZZ_ITERS` e `PANDA_FUZZ_SEED`.
    pub fn from_env() -> Self {
        let num = |k: &str| {
            std::env::var(k)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
        };
        let seed = num("PANDA_FUZZ_SEED").unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos() as u64)
        });
        Self {
            iterations: num("PANDA_FUZZ_ITERS").unwrap_or(DEFAULT_ITERATIONS),
            seed,
        }
    }
}

/// Pasta das regressões do alvo (entradas que já acharam defeito; ficam
/// no repositório do código e rodam sempre).
pub fn regression_dir(target: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("regressoes")
        .join(target)
}

/// Onde uma entrada que derrubou um alvo é salva.
fn failure_dir() -> PathBuf {
    std::env::var_os("PANDA_FUZZ_OUT").map_or_else(
        || {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("..")
                .join("target")
                .join("fuzz-falhas")
        },
        PathBuf::from,
    )
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    })
}

/// Resultado de uma rodada.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub seeds: usize,
    pub regressions: usize,
    pub mutations: u64,
}

/// Roda `target` sobre as sementes, as regressões e `opts.iterations`
/// mutações. Um pânico vira falha com a entrada salva em
/// `target/fuzz-falhas/` e a semente da rodada na mensagem.
///
/// # Panics
/// Quando o alvo acha um defeito (é o objetivo), ou sem sementes.
pub fn run(name: &str, target: fn(&[u8]), opts: Options) -> Summary {
    let seeds = targets::seeds(name);
    assert!(!seeds.is_empty(), "alvo {name} sem sementes");
    let regressions: Vec<Vec<u8>> = std::fs::read_dir(regression_dir(name))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| std::fs::read(e.path()).ok())
        .collect();
    for (i, s) in seeds.iter().chain(&regressions).enumerate() {
        check(name, target, s, opts.seed, i as u64, "semente/regressão");
    }
    let mut rng = Rng::new(opts.seed ^ fnv(name));
    let pool: Vec<&Vec<u8>> = seeds.iter().chain(&regressions).collect();
    for i in 0..opts.iterations {
        let a = pool[rng.below(pool.len())];
        let b = pool[rng.below(pool.len())];
        let input = mutate(&mut rng, a, b);
        check(name, target, &input, opts.seed, i, "mutação");
    }
    Summary {
        seeds: seeds.len(),
        regressions: regressions.len(),
        mutations: opts.iterations,
    }
}

fn check(name: &str, target: fn(&[u8]), input: &[u8], seed: u64, i: u64, what: &str) {
    if let Err(e) = catch_unwind(AssertUnwindSafe(|| target(input))) {
        let msg = e
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| e.downcast_ref::<&str>().map(|s| (*s).to_owned()))
            .unwrap_or_default();
        let dir = failure_dir();
        let file = dir.join(format!("{name}-{seed}-{i}.bin"));
        let saved = std::fs::create_dir_all(&dir)
            .and_then(|()| std::fs::write(&file, input))
            .map_or_else(
                |e| format!("não foi possível salvar a entrada: {e}"),
                |()| format!("entrada salva em {}", file.display()),
            );
        panic!("fuzz {name}: defeito na {what} {i} (PANDA_FUZZ_SEED={seed}); {saved}; {msg}");
    }
}

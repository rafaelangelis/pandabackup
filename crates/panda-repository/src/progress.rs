//! Progresso real das operações longas (Fase 12a): backup de pasta,
//! verificação, envio e conferência de cópias, restauração.
//!
//! Os laços do motor chamam [`report`] com o que já fizeram de verdade
//! (arquivos, bytes) e, quando sabem, o total. Sem um receptor instalado
//! ([`set_sink`], uma vez por processo: a CLI com `--progresso`), a chamada
//! só lê um ponteiro e volta. Os avisos são espaçados (no máximo um a cada
//! [`MIN_INTERVAL`] por etapa); [`finish`] sempre avisa o estado final.
//!
//! Nunca leva caminhos nem nomes de arquivo: só contagens.

use serde::Serialize;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Intervalo mínimo entre dois avisos da mesma etapa.
pub const MIN_INTERVAL: Duration = Duration::from_millis(250);

/// Etapa que está rodando (o nome é o que o motor está fazendo de fato).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Stage {
    /// Lendo a pasta e gravando o conteúdo novo no repositório.
    Backup,
    /// Conferindo os objetos do repositório.
    Verify,
    /// Enviando para uma cópia (destino).
    Send,
    /// Conferindo uma cópia.
    CopyCheck,
    /// Restaurando arquivos.
    Restore,
}

/// Um aviso de progresso.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Progress {
    pub stage: Stage,
    /// Itens feitos (arquivos ou objetos, conforme a etapa).
    pub done: u64,
    /// Total de itens, se já se sabe.
    pub total: Option<u64>,
    /// Bytes feitos.
    pub bytes: u64,
    /// Total de bytes, se já se sabe.
    pub total_bytes: Option<u64>,
    /// `true` no último aviso da etapa.
    pub finished: bool,
}

type Sink = Box<dyn Fn(&Progress) + Send + Sync>;

static SINK: OnceLock<Sink> = OnceLock::new();
static LAST: Mutex<Option<(Stage, Instant)>> = Mutex::new(None);
/// Último estado de cada etapa, para [`add_bytes`] somar dentro dele.
static CURRENT: Mutex<[Option<Progress>; STAGES]> = Mutex::new([None; STAGES]);
const STAGES: usize = 5;

impl Stage {
    fn index(self) -> usize {
        self as usize
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Instala o receptor do processo. Só a primeira chamada vale.
pub fn set_sink(sink: impl Fn(&Progress) + Send + Sync + 'static) -> bool {
    SINK.set(Box::new(sink)).is_ok()
}

fn due(stage: Stage, now: Instant) -> bool {
    due_in(&LAST, stage, now)
}

fn due_in(last: &Mutex<Option<(Stage, Instant)>>, stage: Stage, now: Instant) -> bool {
    let mut last = lock(last);
    match *last {
        Some((s, t)) if s == stage && now.duration_since(t) < MIN_INTERVAL => false,
        _ => {
            *last = Some((stage, now));
            true
        }
    }
}

/// Avisa o progresso de `stage` (espaçado).
pub fn report(stage: Stage, done: u64, total: Option<u64>, bytes: u64, total_bytes: Option<u64>) {
    let Some(sink) = SINK.get() else {
        return;
    };
    let p = Progress {
        stage,
        done,
        total,
        bytes,
        total_bytes,
        finished: false,
    };
    lock(&CURRENT)[stage.index()] = Some(p);
    if due(stage, Instant::now()) {
        sink(&p);
    }
}

/// Soma `n` bytes ao último aviso de `stage` (trabalho dentro de um item
/// grande: um snapshot de muitos GB não deixa a barra parada). Sem aviso
/// anterior da mesma etapa, não faz nada.
pub fn add_bytes(stage: Stage, n: u64) {
    let Some(sink) = SINK.get() else {
        return;
    };
    let mut cur = lock(&CURRENT);
    let Some(p) = cur[stage.index()].as_mut() else {
        return;
    };
    p.bytes = p.bytes.saturating_add(n);
    let p = *p;
    drop(cur);
    if due(stage, Instant::now()) {
        sink(&p);
    }
}

/// Avisa o estado final de `stage` (sempre).
pub fn finish(stage: Stage, done: u64, total: Option<u64>, bytes: u64, total_bytes: Option<u64>) {
    let Some(sink) = SINK.get() else {
        return;
    };
    *lock(&LAST) = None;
    lock(&CURRENT)[stage.index()] = None;
    sink(&Progress {
        stage,
        done,
        total,
        bytes,
        total_bytes,
        finished: true,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_are_spaced_per_stage() {
        let t0 = Instant::now();
        let last = Mutex::new(None);
        assert!(due_in(&last, Stage::Backup, t0));
        assert!(!due_in(
            &last,
            Stage::Backup,
            t0 + Duration::from_millis(100)
        ));
        // Outra etapa avisa na hora.
        assert!(due_in(&last, Stage::Send, t0 + Duration::from_millis(100)));
        assert!(due_in(&last, Stage::Send, t0 + Duration::from_millis(400)));
    }

    #[test]
    fn bytes_inside_a_big_item_move_the_last_report() {
        static SEEN: Mutex<Vec<Progress>> = Mutex::new(Vec::new());
        // Um só receptor por processo; os outros testes deste binário não
        // usam a etapa de restauração.
        set_sink(|p| lock(&SEEN).push(*p));
        let restore = || {
            lock(&SEEN)
                .iter()
                .filter(|p| p.stage == Stage::Restore)
                .copied()
                .collect::<Vec<_>>()
        };
        report(Stage::Restore, 1, Some(4), 1000, Some(9000));
        std::thread::sleep(MIN_INTERVAL + Duration::from_millis(20));
        add_bytes(Stage::Restore, 500);
        // Outra etapa não mexe neste.
        add_bytes(Stage::Send, 7);
        let seen = restore();
        let last = seen.last().unwrap();
        assert_eq!((last.done, last.bytes, last.total), (1, 1500, Some(4)));
        finish(Stage::Restore, 4, Some(4), 9000, Some(9000));
        // Depois do fim, somar não avisa nada.
        add_bytes(Stage::Restore, 1);
        let seen = restore();
        assert!(seen.last().unwrap().finished);
        assert_eq!(seen.last().unwrap().bytes, 9000);
    }

    #[test]
    fn json_has_no_paths_and_camel_case() {
        let p = Progress {
            stage: Stage::CopyCheck,
            done: 3,
            total: Some(10),
            bytes: 2048,
            total_bytes: None,
            finished: false,
        };
        let j = serde_json::to_string(&p).unwrap();
        assert_eq!(
            j,
            r#"{"stage":"copyCheck","done":3,"total":10,"bytes":2048,"totalBytes":null,"finished":false}"#
        );
    }
}

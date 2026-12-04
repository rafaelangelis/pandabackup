//! Logs estruturados (JSON, um evento por linha) com redaction obrigatória.
//!
//! - Arquivo rotativo diário com número máximo de arquivos configurável.
//! - Escrita em thread separada **sem descarte**: se a fila encher, quem
//!   loga espera (backpressure) em vez de perder linhas.
//! - Toda linha passa por [`redact::Redactor`] antes de chegar ao disco.

pub mod redact;

use redact::Redactor;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tracing_appender::non_blocking::{NonBlockingBuilder, WorkerGuard};
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

pub use redact::Sensitive;
pub use tracing::Level;

/// Variável de ambiente que sobrepõe o filtro de nível (sintaxe EnvFilter).
pub const LOG_FILTER_ENV: &str = "PANDA_LOG";

#[derive(Debug, Clone)]
pub struct LogOptions {
    /// Diretório dos arquivos de log (deve existir).
    pub dir: PathBuf,
    /// Prefixo do nome dos arquivos, ex.: `desktop` → `desktop.2026-12-04.log`.
    pub file_prefix: String,
    pub level: Level,
    /// Quantos arquivos diários manter (mínimo 1).
    pub max_files: usize,
    /// Também escrever em stderr (texto legível, também com redaction).
    pub also_stderr: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum LogInitError {
    #[error("não foi possível criar o arquivo de log: {0}")]
    Appender(String),
    #[error("já existe um coletor de logs global instalado")]
    AlreadyInitialized,
}

/// Mantém a thread de escrita viva. Ao ser descartado, grava o que restou
/// na fila. Guarde-o até o fim do processo.
#[must_use = "descartar o guard encerra a gravação de logs"]
#[derive(Debug)]
pub struct LogGuard {
    _file: WorkerGuard,
}

/// Instala o coletor global de logs.
pub fn init(opts: &LogOptions) -> Result<LogGuard, LogInitError> {
    let appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(&opts.file_prefix)
        .filename_suffix("log")
        .max_log_files(opts.max_files.max(1))
        .build(&opts.dir)
        .map_err(|e| LogInitError::Appender(e.to_string()))?;
    let (file_writer, guard) = NonBlockingBuilder::default()
        .lossy(false)
        .thread_name("panda-log-writer")
        .finish(appender);

    let redactor = Arc::new(Redactor::for_current_user());
    let filter = EnvFilter::try_from_env(LOG_FILTER_ENV)
        .unwrap_or_else(|_| EnvFilter::new(opts.level.as_str().to_ascii_lowercase()));

    let file_layer = tracing_subscriber::fmt::layer()
        .json()
        .flatten_event(false)
        .with_current_span(true)
        .with_span_list(false)
        .with_ansi(false)
        .with_writer(RedactingMakeWriter::new(file_writer, Arc::clone(&redactor)));

    let stderr_layer = opts.also_stderr.then(|| {
        tracing_subscriber::fmt::layer()
            .with_ansi(false)
            .with_writer(RedactingMakeWriter::new(io::stderr, Arc::clone(&redactor)))
    });

    tracing_subscriber::registry()
        .with(filter)
        .with(file_layer)
        .with(stderr_layer)
        .try_init()
        .map_err(|_| LogInitError::AlreadyInitialized)?;

    Ok(LogGuard { _file: guard })
}

/// Registra panics no log (com redaction) antes do comportamento padrão.
pub fn install_panic_hook() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        tracing::error!(target: "panic", %location, %message, "pânico na aplicação");
        default(info);
    }));
}

/// `MakeWriter` que bufferiza cada evento e grava a versão com redaction.
#[derive(Debug, Clone)]
pub struct RedactingMakeWriter<M> {
    inner: M,
    redactor: Arc<Redactor>,
}

impl<M> RedactingMakeWriter<M> {
    pub fn new(inner: M, redactor: Arc<Redactor>) -> Self {
        Self { inner, redactor }
    }
}

impl<'a, M> MakeWriter<'a> for RedactingMakeWriter<M>
where
    M: MakeWriter<'a>,
{
    type Writer = RedactingWriter<M::Writer>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: self.inner.make_writer(),
            redactor: Arc::clone(&self.redactor),
            buf: Vec::with_capacity(256),
        }
    }
}

/// Writer de um único evento. O conteúdo só é gravado no `flush`/`drop`,
/// depois de passar pela redaction inteiro (evita vazar segredo partido
/// entre duas chamadas de `write`).
#[derive(Debug)]
pub struct RedactingWriter<W: Write> {
    inner: W,
    redactor: Arc<Redactor>,
    buf: Vec<u8>,
}

impl<W: Write> RedactingWriter<W> {
    fn emit(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8_lossy(&self.buf);
        let clean = self.redactor.redact(&text);
        self.inner.write_all(clean.as_bytes())?;
        self.buf.clear();
        self.inner.flush()
    }
}

impl<W: Write> Write for RedactingWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.emit()
    }
}

impl<W: Write> Drop for RedactingWriter<W> {
    fn drop(&mut self) {
        // Erros de gravação de log não podem derrubar o processo.
        let _ = self.emit();
    }
}

/// Caminho do arquivo de log mais recente com o prefixo dado, se existir.
pub fn latest_log_file(dir: &Path, prefix: &str) -> Option<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(prefix) && n.ends_with(".log"))
        })
        .collect();
    files.sort();
    files.pop()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);

    impl Write for Sink {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for Sink {
        type Writer = Sink;
        fn make_writer(&'a self) -> Sink {
            self.clone()
        }
    }

    #[test]
    fn events_are_redacted_before_reaching_the_sink() {
        let sink = Sink::default();
        let redactor = Arc::new(Redactor::new(Some(r"C:\Users\Fulano")));
        let layer = tracing_subscriber::fmt::layer()
            .json()
            .with_writer(RedactingMakeWriter::new(sink.clone(), redactor));
        let subscriber = tracing_subscriber::registry().with(layer);

        tracing::subscriber::with_default(subscriber, || {
            let secret = Sensitive::new("hunter2");
            tracing::info!(password = "abc-segredo-1", user_secret = %secret, "evento 1");
            tracing::warn!(
                dir = r"C:\Users\Fulano\AppData\Local\PandaBackup",
                "raw x'2b7e151628aed2a6abf7158809cf4f3c2b7e151628aed2a6abf7158809cf4f3c'"
            );
        });

        let out = String::from_utf8(sink.0.lock().unwrap().clone()).unwrap();
        assert_eq!(out.lines().count(), 2, "{out}");
        for leaked in [
            "abc-segredo-1",
            "hunter2",
            "Fulano",
            "2b7e151628aed2a6abf7158809cf4f3c",
        ] {
            assert!(!out.contains(leaked), "vazou {leaked:?}: {out}");
        }
        assert!(out.contains("evento 1"));
        assert!(out.contains("%USERPROFILE%"));
    }

    #[test]
    fn latest_log_file_picks_newest_with_prefix() {
        let dir = tempfile::tempdir().unwrap();
        for n in [
            "desktop.2026-12-01.log",
            "desktop.2026-12-03.log",
            "cli.2026-12-09.log",
        ] {
            std::fs::write(dir.path().join(n), b"").unwrap();
        }
        let got = latest_log_file(dir.path(), "desktop").unwrap();
        assert!(got.ends_with("desktop.2026-12-03.log"));
    }
}
